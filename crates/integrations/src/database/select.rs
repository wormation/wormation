use serde::Deserialize;
use serde_json::{Value, json};
use wormation_expr::{Scope, is_template, render_value};

use super::{Database, DbTransaction, Output, Statement, oracle};

const MAX_LIMIT: u64 = 1_000;
const MAX_OFFSET: u64 = 1_000_000;
const MAX_FILTER_PARAMS: usize = 1_024;
const MAX_FILTERS: usize = 64;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Filter {
    column: String,
    operator: Operator,
    #[serde(default)]
    value: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum Operator {
    Eq,
    Ne,
    Lt,
    Lte,
    Gt,
    Gte,
    In,
    IsNull,
    IsNotNull,
}

impl Operator {
    fn sql(&self) -> &'static str {
        match self {
            Self::Eq => "=",
            Self::Ne => "<>",
            Self::Lt => "<",
            Self::Lte => "<=",
            Self::Gt => ">",
            Self::Gte => ">=",
            Self::In => "IN",
            Self::IsNull => "IS NULL",
            Self::IsNotNull => "IS NOT NULL",
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Direction {
    Asc,
    Desc,
}

#[derive(Deserialize)]
struct Sort {
    column: String,
    direction: Direction,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum Match {
    All,
    Any,
}

enum Filters {
    Flat(Vec<Filter>),
    Group(Group),
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Combinator {
    And,
    Or,
}

struct Group {
    combinator: Combinator,
    children: Vec<Clause>,
}

enum Clause {
    Group(Group),
    Condition(Filter),
}

impl Filters {
    fn parse(value: Option<&Value>, db: Database) -> Result<Self, String> {
        let Some(value) = value else {
            return Ok(Self::Flat(Vec::new()));
        };
        if let Some(entries) = value.as_array() {
            if entries.len() > MAX_FILTERS {
                return Err("select up to 64 filters".into());
            }
            return entries
                .iter()
                .enumerate()
                .map(|(index, entry)| {
                    parse_leaf(entry, db, &format!("filters.{}", index + 1), false)
                })
                .collect::<Result<_, _>>()
                .map(Self::Flat);
        }
        if serde_json::to_vec(value).expect("JSON serializes").len() > 64 * 1024 {
            return Err("grouped filters allow at most 64 KiB".into());
        }
        Group::parse(value, db, "filters", 1, &mut 0, &mut 0).map(Self::Group)
    }
}

fn parse_leaf(value: &Value, db: Database, path: &str, grouped: bool) -> Result<Filter, String> {
    let filter: Filter =
        serde_json::from_value(value.clone()).map_err(|error| format!("{path}: {error}"))?;
    db.quote(&filter.column)
        .map_err(|error| format!("{path}: {error}"))?;
    if grouped
        && !matches!(filter.operator, Operator::IsNull | Operator::IsNotNull)
        && value.get("value").is_none()
    {
        return Err(format!("{path}: enter a filter value"));
    }
    Ok(filter)
}

impl Group {
    fn parse(
        value: &Value,
        db: Database,
        path: &str,
        depth: usize,
        groups: &mut usize,
        filters: &mut usize,
    ) -> Result<Self, String> {
        *groups += 1;
        if depth > 4 || *groups > 16 {
            return Err(format!(
                "{path}: use at most 16 groups and four group levels"
            ));
        }
        let combinator = value
            .get("combinator")
            .ok_or_else(|| format!("{path}: choose a combinator"))?;
        let combinator = serde_json::from_value(combinator.clone())
            .map_err(|error| format!("{path}: {error}"))?;
        let entries = value
            .get("children")
            .and_then(Value::as_array)
            .filter(|entries| !entries.is_empty())
            .ok_or_else(|| format!("{path}: add a condition or remove the empty group"))?;
        if value.as_object().is_some_and(|group| group.len() != 2) {
            return Err(format!(
                "{path}: a group accepts only combinator and children"
            ));
        }
        let mut children = Vec::new();
        for (index, entry) in entries.iter().enumerate() {
            let path = format!("{path}.{}", index + 1);
            if entry.get("combinator").is_some() || entry.get("children").is_some() {
                children.push(Clause::Group(Self::parse(
                    entry,
                    db,
                    &path,
                    depth + 1,
                    groups,
                    filters,
                )?));
            } else {
                *filters += 1;
                if *filters > MAX_FILTERS {
                    return Err(format!("{path}: select up to 64 filters"));
                }
                children.push(Clause::Condition(parse_leaf(entry, db, &path, true)?));
            }
        }
        Ok(Self {
            combinator,
            children,
        })
    }

    fn compile(
        &self,
        leaf: &mut impl FnMut(&Filter) -> Result<String, String>,
        path: &str,
    ) -> Result<String, String> {
        let conditions = self
            .children
            .iter()
            .enumerate()
            .map(|(index, clause)| {
                let path = format!("{path}.{}", index + 1);
                match clause {
                    Clause::Condition(filter) => {
                        leaf(filter).map_err(|error| format!("{path}: {error}"))
                    }
                    Clause::Group(group) => group.compile(leaf, &path),
                }
            })
            .collect::<Result<Vec<_>, _>>()?;
        let join = match self.combinator {
            Combinator::And => " AND ",
            Combinator::Or => " OR ",
        };
        Ok(format!("({})", conditions.join(join)))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Config {
    namespace: String,
    relation: String,
    #[serde(default)]
    columns: Vec<String>,
    filter_match: Option<Match>,
    #[serde(default)]
    sort: Vec<Sort>,
    limit: Option<u64>,
    #[serde(default)]
    pagination: bool,
    #[serde(default)]
    offset: Value,
    #[serde(default)]
    unique_sort: bool,
}

pub(super) struct Selection {
    pub(super) types: oracle::Columns,
    db: Database,
    config: Config,
    table: String,
    filters: Filters,
}

impl Selection {
    /// Predicate-only operations must not validate or use hidden projection and paging fields.
    pub(super) fn target(db: Database, config: &Value) -> Result<Self, String> {
        let mut target = json!({"namespace": config["namespace"], "relation": config["relation"]});
        for field in ["filters", "filterMatch"] {
            if let Some(value) = config.get(field) {
                target[field] = value.clone();
            }
        }
        let selection = Self::new(db, &target)?;
        if matches!(super::operation(config), "update" | "delete")
            && matches!(&selection.filters,Filters::Flat(v) if v.is_empty())
        {
            return Err("Update and Delete require at least one condition".into());
        }
        fn validate(value: &Value) -> Result<(), String> {
            if value.get("column").is_some()
                && (value.get("children").is_some() || value.get("combinator").is_some())
            {
                return Err("a filter cannot be both a group and a condition".into());
            }
            if let Some(children) = value.as_array().or_else(|| value["children"].as_array()) {
                return children.iter().try_for_each(validate);
            }
            if matches!(value["operator"].as_str(), Some("isNull" | "isNotNull")) {
                return Ok(());
            }
            let scalar = |v: &Value| match v {
                Value::Number(_) | Value::Bool(_) => Ok(()),
                Value::String(s) => super::routine::syntax(s),
                _ => Err("expected a scalar filter value".to_string()),
            };
            if value["operator"] == "in" {
                if let Some(values) = value["value"].as_array().filter(|v| !v.is_empty()) {
                    return values.iter().try_for_each(scalar);
                }
                if !value["value"].as_str().is_some_and(is_template) {
                    return Err("In needs a nonempty array".into());
                }
            }
            scalar(&value["value"])
        }
        if let Some(filters) = target.get("filters") {
            validate(filters)?;
        }
        if let Some(filters) = target["filters"].as_array() {
            for (index, leaf) in filters.iter().enumerate() {
                parse_leaf(leaf, db, &format!("filters.{}", index + 1), true)?;
            }
        }
        Ok(selection)
    }

    pub(super) fn probe(&self, scope: &Scope<'_>) -> Result<Statement, String> {
        let mut params = Vec::new();
        let predicate = self.predicate(scope, &mut params)?;
        Ok(Statement {
            oracle: oracle::Kind::Sql,
            sql: if matches!(self.db, Database::Mssql) {
                format!("SELECT TOP (1) 1 AS found FROM {}{predicate}", self.table)
            } else if matches!(self.db, Database::Oracle) {
                format!(
                    "SELECT 1 FROM {}{predicate} FETCH FIRST 1 ROW ONLY",
                    self.table
                )
            } else {
                format!("SELECT 1 FROM {}{predicate} LIMIT 1", self.table)
            },
            params,
            rows: true,
            legacy_pg_rows: false,
            modern: true,
            page_limit: None,
        })
    }

    pub(super) fn action(&self, config: &Value, scope: &Scope<'_>) -> Result<Statement, String> {
        let mut params = Vec::new();
        let op = super::operation(config);
        let prefix = match op {
            "count" if matches!(self.db, Database::Mssql) => {
                format!("SELECT COUNT_BIG(*) AS [count] FROM {}", self.table)
            }
            "count" if matches!(self.db, Database::Oracle) => {
                format!("SELECT COUNT(*) AS \"count\" FROM {}", self.table)
            }
            "count" => format!("SELECT COUNT(*) AS count FROM {}", self.table),
            "delete" => format!("DELETE FROM {}", self.table),
            "update" => {
                let values = super::write_fields(
                    self.db,
                    &json!({"writeFields":config["writeFields"]}),
                    Some(scope),
                )?;
                let mut assignments = Vec::new();
                for (name, value) in values {
                    let column = self.db.quote(&name)?;
                    let marker = self.db.marker(params.len() + 1);
                    if matches!(self.db, Database::Mssql) {
                        let marker = super::mssql_marker(&mut params, value);
                        assignments.push(format!("{column} = {marker}"));
                    } else if matches!(self.db, Database::Oracle) {
                        let marker = oracle::bind(&self.types, &mut params, &name, value)?;
                        assignments.push(format!("{column} = {marker}"));
                    } else if matches!(self.db, Database::Postgres) {
                        params.push(json!({name:value}));
                        assignments.push(format!("{column} = (jsonb_populate_record(NULL::{}, {marker}::jsonb)).{column}",self.table));
                    } else {
                        params.push(value);
                        assignments.push(format!("{column} = {marker}"));
                    }
                }
                format!("UPDATE {} SET {}", self.table, assignments.join(", "))
            }
            _ => return Err("unknown row operation".into()),
        };
        let predicate = self.predicate(scope, &mut params)?;
        if op != "count" && predicate.is_empty() {
            return Err("missing write condition".into());
        }
        Ok(Statement {
            oracle: oracle::Kind::Sql,
            sql: prefix + &predicate,
            params,
            rows: op == "count",
            legacy_pg_rows: false,
            modern: true,
            page_limit: None,
        })
    }

    pub(super) fn check_bound_filters(
        db: Database,
        config: &Value,
        bindings: &serde_json::Map<String, Value>,
    ) -> Result<(), String> {
        let filters = Filters::parse(config.get("filters"), db)?;
        if matches!(filters, Filters::Group(_))
            && !bindings.contains_key("filters")
            && (bindings.contains_key("filterMatch")
                || config
                    .get("filterMatch")
                    .is_some_and(|value| !value.is_null()))
        {
            return Err("filters: grouped filters already specify how conditions match".into());
        }
        Ok(())
    }

    pub(super) fn new(db: Database, config: &Value) -> Result<Self, String> {
        let filters = Filters::parse(config.get("filters"), db)?;
        let config: Config = serde_json::from_value(config.clone())
            .map_err(|error| format!("invalid Select Rows configuration: {error}"))?;
        let schema = db.quote(&config.namespace)?;
        let relation = db.quote(&config.relation)?;
        if matches!(filters, Filters::Group(_)) && config.filter_match.is_some() {
            return Err("filters: grouped filters already specify how conditions match".into());
        }
        if config.columns.len() > 256 || config.sort.len() > 32 {
            return Err("select up to 256 columns and 32 sort columns".into());
        }
        for column in config
            .columns
            .iter()
            .map(String::as_str)
            .chain(config.sort.iter().map(|sort| sort.column.as_str()))
        {
            db.quote(column)?;
        }
        if !(1..=MAX_LIMIT).contains(&config.limit.unwrap_or(100)) {
            return Err(format!("row limit must be between 1 and {MAX_LIMIT}"));
        }
        if config.pagination && !config.offset.as_str().is_some_and(is_template) {
            page_offset(&config.offset)?;
        }
        Ok(Self {
            types: oracle::Columns::default(),
            db,
            config,
            table: format!("{schema}.{relation}"),
            filters,
        })
    }

    fn bind(&self, params: &mut Vec<Value>, column: &str, value: Value) -> Result<String, String> {
        if params.len() >= MAX_FILTER_PARAMS {
            return Err("too many filter values".into());
        }
        if value.is_null() || value.is_array() || value.is_object() {
            return Err("use a scalar filter value, or use Is null / Is not null".into());
        }
        if matches!(self.db, Database::Oracle) {
            return oracle::bind(&self.types, params, column, value);
        }
        let marker = self.db.marker(params.len() + 1);
        if matches!(self.db, Database::Postgres) {
            // Let PostgreSQL coerce the JSON scalar to the actual column type (including domains).
            params.push(json!({ column: value }));
            let column = self.db.quote(column)?;
            Ok(format!(
                "(jsonb_populate_record(NULL::{}, {marker}::jsonb)).{column}",
                self.table
            ))
        } else {
            params.push(value);
            Ok(marker)
        }
    }

    fn statement(&self, scope: &Scope<'_>, keys: &[String]) -> Result<(Statement, u64), String> {
        let config = &self.config;
        let projection = if config.columns.is_empty() {
            "*".into()
        } else {
            config
                .columns
                .iter()
                .map(|column| self.db.quote(column))
                .collect::<Result<Vec<_>, _>>()?
                .join(", ")
        };
        // SQL Server pages only sorted rows.
        let top = if matches!(self.db, Database::Mssql) && !config.pagination {
            format!("TOP ({}) ", config.limit.unwrap_or(100))
        } else {
            String::new()
        };
        let mut sql = format!("SELECT {top}{projection} FROM {}", self.table);
        let mut params = Vec::new();
        sql.push_str(&self.predicate(scope, &mut params)?);
        self.page(sql, params, scope, keys)
    }

    fn predicate(&self, scope: &Scope<'_>, params: &mut Vec<Value>) -> Result<String, String> {
        let mut leaf = |filter: &Filter| {
            let column = self.db.quote(&filter.column)?;
            let operator = filter.operator.sql();
            match filter.operator {
                Operator::IsNull | Operator::IsNotNull => Ok(format!("{column} {operator}")),
                Operator::In => {
                    let values = render_value(&filter.value, scope).map_err(|e| e.to_string())?;
                    let values = values
                        .as_array()
                        .filter(|values| !values.is_empty())
                        .ok_or("In needs a nonempty array")?;
                    let markers = values
                        .iter()
                        .map(|value| self.bind(params, &filter.column, value.clone()))
                        .collect::<Result<Vec<_>, _>>()?;
                    if matches!(self.db, Database::Oracle) && markers.len() > 1000 {
                        let groups = markers
                            .chunks(1000)
                            .map(|part| format!("{column} IN ({})", part.join(", ")))
                            .collect::<Vec<_>>();
                        return Ok(format!("({})", groups.join(" OR ")));
                    }
                    Ok(format!("{column} {operator} ({})", markers.join(", ")))
                }
                _ => {
                    let value = render_value(&filter.value, scope).map_err(|e| e.to_string())?;
                    let marker = self.bind(params, &filter.column, value)?;
                    Ok(format!("{column} {operator} {marker}"))
                }
            }
        };
        let predicate = match &self.filters {
            Filters::Group(group) => group.compile(&mut leaf, "filters")?,
            Filters::Flat(filters) => {
                let join = match self.config.filter_match {
                    Some(Match::Any) => " OR ",
                    _ => " AND ",
                };
                filters
                    .iter()
                    .map(leaf)
                    .collect::<Result<Vec<_>, String>>()?
                    .join(join)
            }
        };
        Ok(if predicate.is_empty() {
            String::new()
        } else {
            format!(" WHERE {predicate}")
        })
    }

    fn page(
        &self,
        mut sql: String,
        mut params: Vec<Value>,
        scope: &Scope<'_>,
        keys: &[String],
    ) -> Result<(Statement, u64), String> {
        let config = &self.config;
        if config.pagination && keys.is_empty() && (!config.unique_sort || config.sort.is_empty()) {
            return Err("pagination needs a primary key or an explicitly unique sort order".into());
        }
        let mut sort = config
            .sort
            .iter()
            .map(|sort| {
                let column = self.db.quote(&sort.column)?;
                let direction = match sort.direction {
                    Direction::Asc => "ASC",
                    Direction::Desc => "DESC",
                };
                Ok(format!("{column} {direction}"))
            })
            .collect::<Result<Vec<_>, String>>()?;
        for key in keys {
            if !config.sort.iter().any(|sort| sort.column == *key) {
                sort.push(format!("{} ASC", self.db.quote(key)?));
            }
        }
        if !sort.is_empty() {
            sql.push_str(" ORDER BY ");
            sql.push_str(&sort.join(", "));
        }

        let limit = config.limit.unwrap_or(100);
        let offset = if config.pagination {
            let value = render_value(&config.offset, scope).map_err(|e| e.to_string())?;
            page_offset(&value)?
        } else {
            0
        };
        let limit_marker = self.db.marker(params.len() + 1);
        let offset_marker = self.db.marker(params.len() + 2);
        let page = match self.db {
            Database::Mssql if !config.pagination => None,
            Database::Mssql | Database::Oracle => Some(format!(
                " OFFSET {offset_marker} ROWS FETCH NEXT {limit_marker} ROWS ONLY"
            )),
            _ => Some(format!(" LIMIT {limit_marker} OFFSET {offset_marker}")),
        };
        if let Some(page) = page {
            sql.push_str(&page);
            params.extend([json!(limit + u64::from(config.pagination)), json!(offset)]);
        }
        Ok((
            Statement {
                oracle: oracle::Kind::Sql,
                sql,
                params,
                rows: true,
                legacy_pg_rows: false,
                modern: true,
                page_limit: config.pagination.then_some(limit as usize),
            },
            offset,
        ))
    }

    pub(super) async fn run(
        &self,
        tx: &mut DbTransaction<'_>,
        scope: &Scope<'_>,
        output: &mut Output,
    ) -> Result<Option<Value>, String> {
        let keys = if self.config.pagination {
            super::catalog::primary_key(tx, &self.config.namespace, &self.config.relation).await?
        } else {
            Vec::new()
        };
        let (statement, offset) = self.statement(scope, &keys)?;
        let more = tx.run(&statement, output).await?;
        let count = output.rows.len();
        let next = offset + count as u64;
        if more && next > MAX_OFFSET {
            return Err("next page exceeds the offset limit; narrow the filters".into());
        }
        Ok(self.config.pagination.then(
            || json!({"rowsReturned": count, "hasMore": more, "nextOffset": more.then_some(next)}),
        ))
    }
}

fn page_offset(value: &Value) -> Result<u64, String> {
    if value.is_null() || value.as_str() == Some("") {
        return Ok(0);
    }
    value
        .as_u64()
        .or_else(|| value.as_str()?.parse().ok())
        .filter(|offset| *offset <= MAX_OFFSET)
        .ok_or_else(|| format!("page offset must be an integer between 0 and {MAX_OFFSET}"))
}
