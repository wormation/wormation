use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{AssertSqlSafe, Row};
use wormation_credentials::Resolved;
use wormation_dashboards::{
    BucketSize, ChartConfig, DATABASE_QUERY_TIMEOUT_SECS, DimensionKind, FilterClause,
    FilterCondition, FilterGroup, MAX_CATEGORIES, MAX_PIE_SLICES, MAX_RESULT_BYTES,
    MAX_RESULT_POINTS, MAX_SERIES, MAX_TABLE_PAGE_SIZE, Measure, MeasureOp, Panel, PanelErrorKind,
    PanelSource, QueryResult, ResolvedRange, ResultColumn, ResultColumnRole, RowTableColumnRef,
    SeriesMeta, TimeBucket, build_buckets, check_result_budget,
    json_path::{
        display_label as json_path_label, parse_json_path, to_pg_text_array, to_sql_json_path,
    },
    offset_segments, parse_timezone, row_table_order,
};

use super::{Database, DbConnection, Response, Statement, oracle};

#[derive(Debug)]
pub struct DashboardQueryError {
    pub kind: PanelErrorKind,
    pub message: String,
}

impl std::fmt::Display for DashboardQueryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for DashboardQueryError {}

impl DashboardQueryError {
    fn new(kind: PanelErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

enum SqlParam {
    Json(Value),
    TextArray(Vec<String>),
}

struct SqlBuilder {
    db: Database,
    params: Vec<SqlParam>,
}

impl SqlBuilder {
    fn new(db: Database) -> Self {
        Self {
            db,
            params: Vec::new(),
        }
    }

    fn bind(&mut self, value: Value) -> String {
        self.params.push(SqlParam::Json(value));
        self.db.marker(self.params.len())
    }

    fn bind_text_array(&mut self, values: Vec<String>) -> String {
        self.params.push(SqlParam::TextArray(values));
        self.db.marker(self.params.len())
    }

    fn bind_str(&mut self, value: impl Into<String>) -> String {
        self.bind(Value::String(value.into()))
    }

    fn bind_time(&mut self, value: String) -> String {
        let marker = self.bind_str(value);
        match self.db {
            Database::Postgres => format!("{marker}::timestamptz"),
            _ => marker,
        }
    }

    // MySQL binds anonymous markers in statement order. The SELECT expressions
    // were compiled after WHERE so move their parameters to the front.
    fn order_params(&mut self, where_count: usize) {
        if matches!(self.db, Database::Mysql | Database::Mariadb) {
            self.params.rotate_left(where_count);
        }
    }

    fn quote_table(&self, schema: &str, table: &str) -> Result<String, DashboardQueryError> {
        let tbl = self
            .db
            .quote(table)
            .map_err(|e| DashboardQueryError::new(PanelErrorKind::InvalidQuery, e))?;
        let schema = schema.trim();
        if schema.is_empty() {
            Ok(tbl)
        } else {
            let ns = self
                .db
                .quote(schema)
                .map_err(|e| DashboardQueryError::new(PanelErrorKind::InvalidQuery, e))?;
            Ok(format!("{ns}.{tbl}"))
        }
    }

    fn quote_col(&self, name: &str) -> Result<String, DashboardQueryError> {
        self.db
            .quote(name)
            .map_err(|e| DashboardQueryError::new(PanelErrorKind::InvalidQuery, e))
    }

    fn compile_filter_group(&mut self, group: &FilterGroup) -> Result<String, DashboardQueryError> {
        let mut parts = Vec::with_capacity(group.children.len());
        for child in &group.children {
            match child {
                FilterClause::Group(nested) => parts.push(self.compile_filter_group(nested)?),
                FilterClause::Condition(cond) => parts.push(self.compile_condition(cond)?),
            }
        }
        let join = match group.combinator {
            wormation_dashboards::Combinator::And => " AND ",
            wormation_dashboards::Combinator::Or => " OR ",
        };
        Ok(format!("({})", parts.join(join)))
    }

    fn compile_condition(&mut self, cond: &FilterCondition) -> Result<String, DashboardQueryError> {
        let col = self.quote_col(&cond.column)?;
        match cond.operator.as_str() {
            "empty" | "isNull" => Ok(format!("{col} IS NULL")),
            "not_empty" | "isNotNull" => Ok(format!("{col} IS NOT NULL")),
            "is_true" => Ok(format!("{col} = {}", self.bind(Value::Bool(true)))),
            "is_false" => Ok(format!("{col} = {}", self.bind(Value::Bool(false)))),
            "equal" | "eq" => Ok(format!("{col} = {}", self.bind(cond.value.clone()))),
            "ne" => Ok(format!("{col} <> {}", self.bind(cond.value.clone()))),
            "less" | "lt" => Ok(format!("{col} < {}", self.bind(cond.value.clone()))),
            "lte" => Ok(format!("{col} <= {}", self.bind(cond.value.clone()))),
            "greater" | "gt" => Ok(format!("{col} > {}", self.bind(cond.value.clone()))),
            "gte" => Ok(format!("{col} >= {}", self.bind(cond.value.clone()))),
            "range" => {
                let lo = self.bind(cond.value.clone());
                let hi = self.bind(cond.upper.clone());
                Ok(format!("{col} BETWEEN {lo} AND {hi}"))
            }
            "contains" => {
                let pat = format!("%{}%", cond.value.as_str().unwrap_or_default());
                let p = self.bind_str(pat);
                Ok(match self.db {
                    Database::Postgres => format!("LOWER(CAST({col} AS TEXT)) LIKE LOWER({p})"),
                    Database::Mssql => {
                        format!("LOWER(CAST({col} AS NVARCHAR(MAX))) LIKE LOWER({p})")
                    }
                    _ => format!("LOWER(CAST({col} AS CHAR)) LIKE LOWER({p})"),
                })
            }
            "starts_with" => {
                let pat = format!("{}%", cond.value.as_str().unwrap_or_default());
                let p = self.bind_str(pat);
                Ok(match self.db {
                    Database::Postgres => format!("LOWER(CAST({col} AS TEXT)) LIKE LOWER({p})"),
                    Database::Mssql => {
                        format!("LOWER(CAST({col} AS NVARCHAR(MAX))) LIKE LOWER({p})")
                    }
                    _ => format!("LOWER(CAST({col} AS CHAR)) LIKE LOWER({p})"),
                })
            }
            "ends_with" => {
                let pat = format!("%{}", cond.value.as_str().unwrap_or_default());
                let p = self.bind_str(pat);
                Ok(match self.db {
                    Database::Postgres => format!("LOWER(CAST({col} AS TEXT)) LIKE LOWER({p})"),
                    Database::Mssql => {
                        format!("LOWER(CAST({col} AS NVARCHAR(MAX))) LIKE LOWER({p})")
                    }
                    _ => format!("LOWER(CAST({col} AS CHAR)) LIKE LOWER({p})"),
                })
            }
            "in" => {
                let list = cond
                    .value
                    .as_array()
                    .filter(|a| !a.is_empty() && a.len() <= 100)
                    .ok_or_else(|| {
                        DashboardQueryError::new(
                            PanelErrorKind::InvalidQuery,
                            "IN filter requires 1 to 100 values",
                        )
                    })?;
                let marks: Vec<String> = list.iter().map(|v| self.bind(v.clone())).collect();
                Ok(format!("{col} IN ({})", marks.join(", ")))
            }
            other => Err(DashboardQueryError::new(
                PanelErrorKind::InvalidQuery,
                format!("unsupported filter operator `{other}`"),
            )),
        }
    }

    fn text_cast(&self, expr: &str) -> String {
        match self.db {
            Database::Postgres => format!("CAST({expr} AS TEXT)"),
            Database::Mssql => format!("CAST({expr} AS NVARCHAR(MAX))"),
            _ => format!("CAST({expr} AS CHAR)"),
        }
    }

    fn json_extract_expr(
        &mut self,
        col_ident: &str,
        raw_path: &str,
    ) -> Result<(String, Vec<wormation_dashboards::JsonSegment>), DashboardQueryError> {
        let segs = parse_json_path(raw_path)
            .map_err(|e| DashboardQueryError::new(PanelErrorKind::InvalidQuery, e.to_string()))?;
        let expr = match self.db {
            Database::Postgres => {
                let p = self.bind_text_array(to_pg_text_array(&segs));
                format!("{col_ident} #>> {p}::text[]")
            }
            Database::Mysql | Database::Mariadb => {
                let p = self.bind_str(to_sql_json_path(&segs));
                format!("JSON_UNQUOTE(JSON_EXTRACT({col_ident}, {p}))")
            }
            Database::Mssql => {
                let p = self.bind_str(to_sql_json_path(&segs));
                format!("JSON_VALUE({col_ident}, {p})")
            }
            Database::Oracle => {
                return Err(DashboardQueryError::new(
                    PanelErrorKind::InvalidQuery,
                    "Oracle databases are not supported as dashboard sources",
                ));
            }
        };
        Ok((expr, segs))
    }

    fn json_numeric_expr(
        &mut self,
        col_ident: &str,
        raw_path: &str,
    ) -> Result<(String, Vec<wormation_dashboards::JsonSegment>), DashboardQueryError> {
        let (check_expr, segs) = self.json_extract_expr(col_ident, raw_path)?;
        let expr = match self.db {
            Database::Postgres => {
                let (cast_expr, _) = self.json_extract_expr(col_ident, raw_path)?;
                format!(
                    "CASE WHEN ({check_expr}) ~ '^-?[0-9]+(\\.[0-9]+)?$' THEN ({cast_expr})::numeric END"
                )
            }
            Database::Mysql | Database::Mariadb => {
                let (cast_expr, _) = self.json_extract_expr(col_ident, raw_path)?;
                format!(
                    "CASE WHEN ({check_expr}) REGEXP '^-?[0-9]+(\\.[0-9]+)?$' THEN CAST(({cast_expr}) AS DECIMAL(38, 10)) END"
                )
            }
            Database::Mssql => format!("TRY_CAST(({check_expr}) AS DECIMAL(38, 10))"),
            Database::Oracle => {
                return Err(DashboardQueryError::new(
                    PanelErrorKind::InvalidQuery,
                    "Oracle databases are not supported as dashboard sources",
                ));
            }
        };
        Ok((expr, segs))
    }

    fn measure_expr(
        &mut self,
        m: &Measure,
    ) -> Result<(String, Option<String>), DashboardQueryError> {
        let json_path = m
            .json_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        match m.op {
            MeasureOp::CountRows => Ok((self.text_cast("COUNT(*)"), None)),
            MeasureOp::CountDistinct => {
                let col_name = m.column.as_deref().unwrap_or_default();
                let col = self.quote_col(col_name)?;
                if let Some(p) = json_path {
                    let (jexpr, segs) = self.json_extract_expr(&col, p)?;
                    Ok((
                        self.text_cast(&format!("COUNT(DISTINCT {jexpr})")),
                        Some(format!("Distinct {}", json_path_label(col_name, &segs))),
                    ))
                } else {
                    Ok((self.text_cast(&format!("COUNT(DISTINCT {col})")), None))
                }
            }
            MeasureOp::Sum | MeasureOp::Avg => {
                let agg = if m.op == MeasureOp::Sum { "SUM" } else { "AVG" };
                let prefix = if m.op == MeasureOp::Sum {
                    "Sum of"
                } else {
                    "Avg of"
                };
                let col_name = m.column.as_deref().unwrap_or_default();
                let col = self.quote_col(col_name)?;
                if let Some(p) = json_path {
                    let (jexpr, segs) = self.json_numeric_expr(&col, p)?;
                    Ok((
                        self.text_cast(&format!("{agg}({jexpr})")),
                        Some(format!("{prefix} {}", json_path_label(col_name, &segs))),
                    ))
                } else {
                    Ok((self.text_cast(&format!("{agg}({col})")), None))
                }
            }
            MeasureOp::Min | MeasureOp::Max => {
                let agg = if m.op == MeasureOp::Min { "MIN" } else { "MAX" };
                let prefix = if m.op == MeasureOp::Min {
                    "Min of"
                } else {
                    "Max of"
                };
                let col_name = m.column.as_deref().unwrap_or_default();
                let col = self.quote_col(col_name)?;
                if let Some(p) = json_path {
                    let (jexpr, segs) = self.json_extract_expr(&col, p)?;
                    Ok((
                        self.text_cast(&format!("{agg}({jexpr})")),
                        Some(format!("{prefix} {}", json_path_label(col_name, &segs))),
                    ))
                } else {
                    Ok((self.text_cast(&format!("{agg}({col})")), None))
                }
            }
        }
    }

    /// Compile a server-computed CASE expression that maps a column value to its
    /// exact bucket index without relying on database timezone tables.
    fn bucket_case(
        &mut self,
        col_ident: &str,
        buckets: &[TimeBucket],
        is_date: bool,
        is_naive_local: bool,
    ) -> String {
        let mut expr = String::from("CASE");
        for b in buckets {
            let (start_val, end_val) = if is_date {
                (b.start_date.clone(), b.end_date_exclusive.clone())
            } else if is_naive_local {
                (
                    b.local_start.replace('T', " "),
                    b.local_end.replace('T', " "),
                )
            } else {
                (
                    format_db_utc(self.db, b.start),
                    format_db_utc(self.db, b.end),
                )
            };
            let s = self.bind_time(start_val);
            let e = self.bind_time(end_val);
            let idx = b.index;
            expr.push_str(&format!(
                " WHEN {col_ident} >= {s} AND {col_ident} < {e} THEN {idx}"
            ));
        }
        expr.push_str(" END");
        expr
    }
}

fn format_db_utc(db: Database, dt: DateTime<Utc>) -> String {
    match db {
        Database::Postgres => dt.to_rfc3339(),
        Database::Mssql => dt.format("%Y-%m-%dT%H:%M:%S%.6fZ").to_string(),
        _ => dt.format("%Y-%m-%d %H:%M:%S%.6f").to_string(),
    }
}

fn parse_sort_decimal(v: &Value) -> f64 {
    match v {
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        Value::String(s) => s.parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    }
}

fn safe_error_message(error: &str, kind: PanelErrorKind) -> String {
    match kind {
        PanelErrorKind::Timeout => "query timed out after 15 seconds".into(),
        PanelErrorKind::MissingSource => "database table is unavailable".into(),
        PanelErrorKind::MissingColumn => "a referenced column is unavailable".into(),
        PanelErrorKind::InvalidQuery => error.chars().take(200).collect(),
        _ => "database query failed; check the connection and permissions".into(),
    }
}

fn classify_db_error(raw: &str) -> PanelErrorKind {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("timeout")
        || lower.contains("statement_timeout")
        || lower.contains("max_execution_time")
        || lower.contains("max_statement_time")
        || lower.contains("57014")
    {
        PanelErrorKind::Timeout
    } else if lower.contains("does not exist")
        || lower.contains("doesn't exist")
        || lower.contains("invalid object name")
    {
        PanelErrorKind::MissingSource
    } else if lower.contains("column") && (lower.contains("unknown") || lower.contains("invalid")) {
        PanelErrorKind::MissingColumn
    } else {
        PanelErrorKind::Unavailable
    }
}

fn bind_pg<'q>(
    query: sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments>,
    param: &'q SqlParam,
) -> sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments> {
    match param {
        SqlParam::TextArray(items) => query.bind(items.as_slice()),
        SqlParam::Json(val) => match val {
            Value::Null => query.bind(Option::<String>::None),
            Value::Bool(b) => query.bind(*b),
            Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    query.bind(i)
                } else {
                    query.bind(n.as_f64().unwrap_or(0.0))
                }
            }
            Value::String(s) => query.bind(s.as_str()),
            other => query.bind(other.to_string()),
        },
    }
}

fn bind_mysql<'q>(
    query: sqlx::query::Query<'q, sqlx::MySql, sqlx::mysql::MySqlArguments>,
    param: &'q SqlParam,
) -> sqlx::query::Query<'q, sqlx::MySql, sqlx::mysql::MySqlArguments> {
    match param {
        SqlParam::TextArray(items) => query.bind(Value::from(items.clone()).to_string()),
        SqlParam::Json(val) => match val {
            Value::Null => query.bind(Option::<String>::None),
            Value::Bool(b) => query.bind(*b),
            Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    query.bind(i)
                } else {
                    query.bind(n.as_f64().unwrap_or(0.0))
                }
            }
            Value::String(s) => query.bind(s.as_str()),
            other => query.bind(other.to_string()),
        },
    }
}

async fn execute_rows(
    conn: &mut DbConnection,
    db: Database,
    sql: &str,
    params: &[SqlParam],
    is_mariadb: bool,
) -> Result<Vec<Vec<Value>>, DashboardQueryError> {
    match conn {
        DbConnection::Postgres(pg) => {
            sqlx::query("BEGIN READ ONLY")
                .execute(&mut *pg)
                .await
                .map_err(|e| {
                    let k = classify_db_error(&e.to_string());
                    DashboardQueryError::new(k, safe_error_message(&e.to_string(), k))
                })?;
            sqlx::query("SET LOCAL statement_timeout = '15s'")
                .execute(&mut *pg)
                .await
                .map_err(|e| {
                    DashboardQueryError::new(
                        PanelErrorKind::Unavailable,
                        safe_error_message(&e.to_string(), PanelErrorKind::Unavailable),
                    )
                })?;
            let mut q = sqlx::query(AssertSqlSafe(sql.to_owned()));
            for p in params {
                q = bind_pg(q, p);
            }
            let res = q.fetch_all(&mut *pg).await;
            let _ = sqlx::query("ROLLBACK").execute(&mut *pg).await;
            let rows = res.map_err(|e| {
                let s = e.to_string();
                let k = classify_db_error(&s);
                DashboardQueryError::new(k, safe_error_message(&s, k))
            })?;
            Ok(rows
                .into_iter()
                .map(|r| {
                    (0..r.columns().len())
                        .map(|i| {
                            r.try_get::<Option<String>, _>(i)
                                .ok()
                                .flatten()
                                .map(Value::String)
                                .unwrap_or(Value::Null)
                        })
                        .collect()
                })
                .collect())
        }
        DbConnection::Mysql(my) => {
            if !is_mariadb {
                sqlx::query("SET SESSION max_execution_time = 15000")
                    .execute(&mut *my)
                    .await
                    .map_err(|_| {
                        DashboardQueryError::new(
                            PanelErrorKind::Unavailable,
                            "could not set the dashboard query timeout",
                        )
                    })?;
            }
            // MySQL rejects START TRANSACTION in the prepared statement protocol.
            sqlx::raw_sql("START TRANSACTION READ ONLY")
                .execute(&mut *my)
                .await
                .map_err(|e| {
                    let s = e.to_string();
                    let k = classify_db_error(&s);
                    DashboardQueryError::new(k, safe_error_message(&s, k))
                })?;
            let final_sql = if is_mariadb {
                format!(
                    "SET STATEMENT max_statement_time = {DATABASE_QUERY_TIMEOUT_SECS} FOR {sql}"
                )
            } else {
                sql.to_owned()
            };
            let mut q = sqlx::query(AssertSqlSafe(final_sql));
            for p in params {
                q = bind_mysql(q, p);
            }
            let res = q.fetch_all(&mut *my).await;
            let _ = sqlx::raw_sql("ROLLBACK").execute(&mut *my).await;
            let rows = res.map_err(|e| {
                let s = e.to_string();
                let k = classify_db_error(&s);
                DashboardQueryError::new(k, safe_error_message(&s, k))
            })?;
            Ok(rows
                .into_iter()
                .map(|r| {
                    (0..r.columns().len())
                        .map(|i| {
                            r.try_get::<Option<String>, _>(i)
                                .ok()
                                .flatten()
                                .map(Value::String)
                                .unwrap_or(Value::Null)
                        })
                        .collect()
                })
                .collect())
        }
        DbConnection::Mssql(ms) => {
            Box::pin(ms.set_lock_timeout(DATABASE_QUERY_TIMEOUT_SECS * 1000))
                .await
                .map_err(|e| {
                    let k = classify_db_error(&e);
                    DashboardQueryError::new(k, safe_error_message(&e, k))
                })?;
            Box::pin(ms.begin()).await.map_err(|e| {
                let k = classify_db_error(&e);
                DashboardQueryError::new(k, safe_error_message(&e, k))
            })?;
            let mssql_params: Vec<Value> = params
                .iter()
                .map(|p| match p {
                    SqlParam::Json(v) => v.clone(),
                    SqlParam::TextArray(items) => Value::from(items.clone()),
                })
                .collect();
            let stmt = Statement {
                oracle: oracle::Kind::Sql,
                sql: sql.to_owned(),
                params: mssql_params,
                rows: true,
                legacy_pg_rows: false,
                modern: true,
                page_limit: None,
            };
            let mut output = super::Output::default();
            let res = Box::pin(ms.invoke(&stmt, &mut output, Response::Normal)).await;
            // Always roll back on SQL Server so no write can ever commit.
            let _ = Box::pin(ms.rollback()).await;
            res.map_err(|e| {
                let k = classify_db_error(&e);
                DashboardQueryError::new(k, safe_error_message(&e, k))
            })?;
            // Generated aliases sort in projection order (columns, or dimensions
            // including the split key, then measures).
            Ok(output
                .rows
                .into_iter()
                .map(|item| {
                    if let Value::Object(map) = item {
                        let mut out = Vec::with_capacity(map.len());
                        let mut keys: Vec<_> = map.keys().cloned().collect();
                        keys.sort();
                        for k in keys {
                            out.push(map.get(&k).cloned().unwrap_or(Value::Null));
                        }
                        out
                    } else {
                        Vec::new()
                    }
                })
                .collect())
        }
        DbConnection::Oracle(_) => {
            let _ = db;
            Err(DashboardQueryError::new(
                PanelErrorKind::InvalidQuery,
                "Oracle databases are not supported as dashboard sources",
            ))
        }
    }
}

pub async fn run_dashboard_query(
    credential: &Resolved,
    panel: &Panel,
    range: Option<&ResolvedRange>,
    effective_time_zone: &str,
    page: usize,
) -> Result<QueryResult, DashboardQueryError> {
    let PanelSource::Database {
        schema,
        table,
        time_zone: panel_tz,
        ..
    } = &panel.source
    else {
        return Err(DashboardQueryError::new(
            PanelErrorKind::InvalidQuery,
            "expected a database panel source",
        ));
    };

    let base_db = match credential.kind.as_str() {
        "postgres" => Database::Postgres,
        "mysql" => Database::Mysql,
        "mssql" => Database::Mssql,
        _ => {
            return Err(DashboardQueryError::new(
                PanelErrorKind::InvalidQuery,
                "select a PostgreSQL, MySQL, MariaDB, or SQL Server credential",
            ));
        }
    };

    let tz_name = panel_tz
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(effective_time_zone);
    let tz = parse_timezone(Some(tz_name))
        .map_err(|e| DashboardQueryError::new(PanelErrorKind::InvalidQuery, e.to_string()))?;

    let fut = async {
        let mut conn = base_db.connect(credential).await.map_err(|_| {
            DashboardQueryError::new(
                PanelErrorKind::Unavailable,
                "could not connect to the database",
            )
        })?;

        let mut is_mariadb = false;
        let db = if matches!(base_db, Database::Mysql) {
            if let DbConnection::Mysql(my) = &mut conn
                && let Ok(ver) = sqlx::query_scalar::<_, String>("SELECT VERSION()")
                    .fetch_one(&mut *my)
                    .await
                && ver.to_ascii_lowercase().contains("mariadb")
            {
                is_mariadb = true;
                Database::Mariadb
            } else {
                Database::Mysql
            }
        } else {
            base_db
        };

        let mut builder = SqlBuilder::new(db);
        let full_table = builder.quote_table(schema, table)?;
        let time_col = panel
            .query
            .time_column
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let not_filtered_by_time = time_col.is_none() || range.is_none();

        let mut where_parts = Vec::new();
        if let (Some(tc), Some(r)) = (time_col, range) {
            let quoted_tc = builder.quote_col(tc)?;
            // Use server-computed DST offset segments for local-to-UTC awareness in SQL docs.
            let _segments = offset_segments(r.start, r.end, tz);
            let s = builder.bind_time(format_db_utc(db, r.start));
            let e = builder.bind_time(format_db_utc(db, r.end));
            where_parts.push(format!("{quoted_tc} >= {s} AND {quoted_tc} < {e}"));
        }
        if let Some(group) = &panel.query.filters {
            where_parts.push(builder.compile_filter_group(group)?);
        }
        let where_clause = if where_parts.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", where_parts.join(" AND "))
        };

        let where_count = builder.params.len();
        let mut bucket_bounds = Vec::new();
        let is_row_table =
            matches!(panel.chart, ChartConfig::Table { .. }) && panel.query.measures.is_empty();

        let (
            result_cols,
            rows_out,
            series,
            resolved_bucket,
            total_rows,
            has_more,
            truncated,
            notice,
        ) = if is_row_table {
            let ChartConfig::Table { page_size } = panel.chart else {
                unreachable!();
            };
            let page_size = page_size.clamp(1, MAX_TABLE_PAGE_SIZE);
            let offset = page.saturating_mul(page_size);

            let order = row_table_order(panel.query.columns.len(), &panel.query.json_columns);
            let mut select_list = Vec::with_capacity(order.len());
            let mut cols = Vec::with_capacity(order.len());
            for (out_idx, entry) in order.iter().enumerate() {
                match *entry {
                    RowTableColumnRef::Regular(i) => {
                        let c = &panel.query.columns[i];
                        let qc = builder.quote_col(c)?;
                        select_list.push(format!("{} AS c{out_idx:02}", builder.text_cast(&qc)));
                        cols.push(ResultColumn {
                            key: format!("c{out_idx}"),
                            label: c.clone(),
                            kind: "text".into(),
                            role: ResultColumnRole::Column,
                            source_column: Some(c.clone()),
                            currency: None,
                            decimals: panel.display.decimals,
                        });
                    }
                    RowTableColumnRef::Json(ji) => {
                        let jc = &panel.query.json_columns[ji];
                        let qc = builder.quote_col(&jc.column)?;
                        let (jexpr, segs) = builder.json_extract_expr(&qc, &jc.path)?;
                        let label = jc
                            .label
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .unwrap_or_else(|| json_path_label(&jc.column, &segs));
                        select_list.push(format!("{jexpr} AS c{out_idx:02}"));
                        cols.push(ResultColumn {
                            key: format!("j{ji}"),
                            label,
                            kind: "text".into(),
                            role: ResultColumnRole::Column,
                            source_column: Some(jc.column.clone()),
                            currency: None,
                            decimals: panel.display.decimals,
                        });
                    }
                }
            }
            let sql = match db {
                Database::Mssql => {
                    let fallback_col = panel
                        .query
                        .columns
                        .first()
                        .map(String::as_str)
                        .or_else(|| panel.query.json_columns.first().map(|j| j.column.as_str()))
                        .ok_or_else(|| {
                            DashboardQueryError::new(
                                PanelErrorKind::InvalidQuery,
                                "select at least one column",
                            )
                        })?;
                    let order_col = builder.quote_col(
                        panel
                            .query
                            .sort
                            .first()
                            .map(|s| s.field.as_str())
                            .unwrap_or(fallback_col),
                    )?;
                    let dir = panel
                        .query
                        .sort
                        .first()
                        .filter(|s| s.direction == wormation_dashboards::SortDirection::Desc)
                        .map(|_| "DESC")
                        .unwrap_or("ASC");
                    format!(
                        "SELECT {} FROM {full_table}{where_clause} ORDER BY {order_col} {dir} OFFSET {offset} ROWS FETCH NEXT {} ROWS ONLY",
                        select_list.join(", "),
                        page_size + 1
                    )
                }
                _ => {
                    let order = if let Some(s) = panel.query.sort.first() {
                        let oc = builder.quote_col(&s.field)?;
                        let dir = match s.direction {
                            wormation_dashboards::SortDirection::Asc => "ASC",
                            wormation_dashboards::SortDirection::Desc => "DESC",
                        };
                        format!(" ORDER BY {oc} {dir}")
                    } else {
                        String::new()
                    };
                    format!(
                        "SELECT {} FROM {full_table}{where_clause}{order} LIMIT {} OFFSET {offset}",
                        select_list.join(", "),
                        page_size + 1
                    )
                }
            };
            builder.order_params(where_count);
            let mut raw = execute_rows(&mut conn, db, &sql, &builder.params, is_mariadb).await?;
            let more = raw.len() > page_size;
            raw.truncate(page_size);
            let total = (offset + raw.len()) as i64;
            (cols, raw, Vec::new(), None, total, more, false, None)
        } else {
            let has_bucket = panel
                .query
                .dimensions
                .iter()
                .any(|d| d.kind == DimensionKind::TimeBucket);
            let (resolved_bucket, buckets): (Option<BucketSize>, Vec<TimeBucket>) = if has_bucket {
                let Some(r) = range else {
                    return Err(DashboardQueryError::new(
                        PanelErrorKind::InvalidQuery,
                        "time bucket charts require a time range",
                    ));
                };
                let (size, list) =
                    build_buckets(r, tz, panel.query.bucket, false).map_err(|e| {
                        DashboardQueryError::new(PanelErrorKind::LimitExceeded, e.to_string())
                    })?;
                (Some(size), list)
            } else {
                (None, Vec::new())
            };

            bucket_bounds = wormation_dashboards::bucket_bounds(panel, range, &buckets);
            let mut select_parts = Vec::new();
            let mut group_parts = Vec::new();
            let mut cols = Vec::new();

            for (i, d) in panel.query.dimensions.iter().enumerate() {
                let qc = builder.quote_col(&d.column)?;
                let json_path = d
                    .json_path
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if d.kind == DimensionKind::TimeBucket {
                    let case_expr = builder.bucket_case(&qc, &buckets, false, false);
                    select_parts.push(format!("{} AS d{i:02}", builder.text_cast(&case_expr)));
                    group_parts.push(match db {
                        Database::Mssql => case_expr,
                        _ => (i + 1).to_string(),
                    });
                    cols.push(ResultColumn {
                        key: format!("d{i}"),
                        label: d.column.clone(),
                        kind: "time_bucket".into(),
                        role: ResultColumnRole::TimeBucket,
                        source_column: Some(d.column.clone()),
                        currency: None,
                        decimals: None,
                    });
                } else if let Some(p) = json_path {
                    let (jexpr, segs) = builder.json_extract_expr(&qc, p)?;
                    // Reuse the SELECT ordinal on Postgres/MySQL/MariaDB and the exact
                    // named parameter expression on SQL Server so GROUP BY matches SELECT.
                    let group_expr = match db {
                        Database::Mssql => jexpr.clone(),
                        _ => (group_parts.len() + 1).to_string(),
                    };
                    select_parts.push(format!("{jexpr} AS d{i:02}"));
                    group_parts.push(group_expr);
                    cols.push(ResultColumn {
                        key: format!("d{i}"),
                        label: json_path_label(&d.column, &segs),
                        kind: "text".into(),
                        role: ResultColumnRole::Dimension,
                        source_column: Some(d.column.clone()),
                        currency: None,
                        decimals: None,
                    });
                } else {
                    select_parts.push(format!("{} AS d{i:02}", builder.text_cast(&qc)));
                    group_parts.push(qc);
                    cols.push(ResultColumn {
                        key: format!("d{i}"),
                        label: d.column.clone(),
                        kind: "text".into(),
                        role: ResultColumnRole::Dimension,
                        source_column: Some(d.column.clone()),
                        currency: None,
                        decimals: None,
                    });
                }
            }

            let split_col = panel
                .query
                .split_by
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if let Some(sc) = split_col {
                let qsc = builder.quote_col(sc)?;
                select_parts.push(format!(
                    "{} AS d{:02}",
                    builder.text_cast(&qsc),
                    panel.query.dimensions.len()
                ));
                group_parts.push(qsc);
            }

            for (i, m) in panel.query.measures.iter().enumerate() {
                let (expr, auto_label) = builder.measure_expr(m)?;
                select_parts.push(format!("{expr} AS m{i:02}"));
                if split_col.is_none() {
                    cols.push(ResultColumn {
                        key: format!("m{i}"),
                        label: m
                            .label
                            .as_deref()
                            .filter(|s| !s.trim().is_empty())
                            .map(str::to_owned)
                            .or(auto_label)
                            .unwrap_or_else(|| m.display_label()),
                        kind: "decimal".into(),
                        role: ResultColumnRole::Measure,
                        source_column: m.column.clone(),
                        currency: None,
                        decimals: panel.display.decimals,
                    });
                }
            }

            let group_sql = if group_parts.is_empty() {
                String::new()
            } else {
                format!(" GROUP BY {}", group_parts.join(", "))
            };
            let sql = format!(
                "SELECT {} FROM {full_table}{where_clause}{group_sql}",
                select_parts.join(", ")
            );
            builder.order_params(where_count);
            let raw = execute_rows(&mut conn, db, &sql, &builder.params, is_mariadb).await?;

            let dim_count = panel.query.dimensions.len();
            let meas_count = panel.query.measures.len();
            let mut rows_out: Vec<Vec<Value>> = Vec::new();
            let mut series = Vec::new();
            let mut notice = None;
            let mut truncated = false;
            let mut group_total = None;

            if split_col.is_some() && dim_count == 1 && meas_count == 1 {
                let mut totals: HashMap<String, f64> = HashMap::new();
                let mut parsed: Vec<(String, String, Value)> = Vec::new();
                for r in raw {
                    let d_key = r.first().and_then(Value::as_str).unwrap_or("").to_owned();
                    let s_key = r
                        .get(1)
                        .and_then(Value::as_str)
                        .unwrap_or("(empty)")
                        .to_owned();
                    let val = r.get(2).cloned().unwrap_or(Value::Null);
                    *totals.entry(s_key.clone()).or_default() += parse_sort_decimal(&val);
                    parsed.push((d_key, s_key, val));
                }
                let mut keys: Vec<_> = totals.into_iter().collect();
                keys.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
                if keys.len() > MAX_SERIES {
                    notice = Some(format!("Showing {MAX_SERIES} of {} series.", keys.len()));
                    truncated = true;
                    keys.truncate(MAX_SERIES);
                }
                let series_keys: Vec<String> = keys.into_iter().map(|(k, _)| k).collect();
                for (si, sk) in series_keys.iter().enumerate() {
                    cols.push(ResultColumn {
                        key: format!("s{si}"),
                        label: sk.clone(),
                        kind: "decimal".into(),
                        role: ResultColumnRole::Measure,
                        source_column: panel.query.measures[0].column.clone(),
                        currency: None,
                        decimals: panel.display.decimals,
                    });
                    series.push(SeriesMeta {
                        key: format!("s{si}"),
                        label: sk.clone(),
                        color: None,
                    });
                }
                let mut by_dim: BTreeMap<String, Vec<Value>> = BTreeMap::new();
                let empty_val = if matches!(
                    panel.query.measures[0].op,
                    MeasureOp::CountRows | MeasureOp::CountDistinct
                ) {
                    Value::String("0".into())
                } else {
                    Value::Null
                };
                if has_bucket {
                    for b in &buckets {
                        by_dim.insert(
                            b.index.to_string(),
                            vec![empty_val.clone(); series_keys.len()],
                        );
                    }
                }
                for (d_key, s_key, val) in parsed {
                    if let Some(si) = series_keys.iter().position(|k| k == &s_key) {
                        let row = by_dim
                            .entry(d_key)
                            .or_insert_with(|| vec![empty_val.clone(); series_keys.len()]);
                        row[si] = val;
                    }
                }
                if has_bucket {
                    for b in &buckets {
                        let vals = by_dim.remove(&b.index.to_string()).unwrap_or_default();
                        let mut row = vec![Value::String(b.label.clone())];
                        row.extend(vals);
                        rows_out.push(row);
                    }
                } else {
                    for (dk, vals) in by_dim {
                        let mut row = vec![Value::String(dk)];
                        row.extend(vals);
                        rows_out.push(row);
                    }
                }
            } else {
                if has_bucket && dim_count == 1 {
                    let mut by_idx: HashMap<usize, Vec<Value>> = HashMap::new();
                    for r in raw {
                        if let Some(idx) = r
                            .first()
                            .and_then(Value::as_str)
                            .and_then(|s| s.parse::<usize>().ok())
                        {
                            by_idx.insert(idx, r.into_iter().skip(1).collect());
                        }
                    }
                    for b in &buckets {
                        let mut row = vec![Value::String(b.label.clone())];
                        if let Some(vals) = by_idx.remove(&b.index) {
                            row.extend(vals);
                        } else {
                            for m in &panel.query.measures {
                                row.push(
                                    if matches!(
                                        m.op,
                                        MeasureOp::CountRows | MeasureOp::CountDistinct
                                    ) {
                                        Value::String("0".into())
                                    } else {
                                        Value::Null
                                    },
                                );
                            }
                        }
                        rows_out.push(row);
                    }
                } else {
                    rows_out = raw;
                    if let Some(limit) = panel.chart.group_limit() {
                        group_total = Some(rows_out.len());
                        notice = wormation_dashboards::rank_groups(&mut rows_out, dim_count, limit);
                        truncated = notice.is_some();
                    } else if matches!(panel.chart, ChartConfig::Table { .. }) {
                        // Keep tied groups on the same page across requests.
                        wormation_dashboards::rank_groups(&mut rows_out, dim_count, usize::MAX);
                    } else if meas_count > 0 {
                        rows_out.sort_by(|a, b| {
                            parse_sort_decimal(&b[dim_count])
                                .partial_cmp(&parse_sort_decimal(&a[dim_count]))
                                .unwrap_or(std::cmp::Ordering::Equal)
                        });
                    }
                }
                match &panel.chart {
                    ChartConfig::Pie { .. } => {
                        if rows_out
                            .iter()
                            .any(|r| parse_sort_decimal(&r[dim_count]) < 0.0)
                        {
                            notice = Some("Pie charts cannot display negative values.".into());
                        } else if rows_out.len() > MAX_PIE_SLICES {
                            notice =
                                Some(format!("Showing {MAX_PIE_SLICES} of {}.", rows_out.len()));
                            rows_out.truncate(MAX_PIE_SLICES);
                            truncated = true;
                        }
                    }
                    ChartConfig::Bar { .. } if !has_bucket && rows_out.len() > MAX_CATEGORIES => {
                        notice = Some(format!("Showing {MAX_CATEGORIES} of {}.", rows_out.len()));
                        rows_out.truncate(MAX_CATEGORIES);
                        truncated = true;
                    }
                    _ => {}
                }
                for i in 0..meas_count {
                    series.push(SeriesMeta {
                        key: cols[dim_count + i].key.clone(),
                        label: cols[dim_count + i].label.clone(),
                        color: None,
                    });
                }
            }
            let total = group_total.unwrap_or(rows_out.len()) as i64;
            let mut has_more = false;
            if let ChartConfig::Table { page_size } = panel.chart {
                let size = page_size.clamp(1, MAX_TABLE_PAGE_SIZE);
                let start = page.saturating_mul(size);
                has_more = start.saturating_add(size) < rows_out.len();
                rows_out = rows_out.into_iter().skip(start).take(size).collect();
            }
            (
                cols,
                rows_out,
                series,
                resolved_bucket,
                total,
                has_more,
                truncated,
                notice,
            )
        };

        let result = QueryResult {
            bucket_bounds,
            columns: result_cols,
            rows: rows_out,
            series,
            resolved_range: if not_filtered_by_time {
                None
            } else {
                range.cloned()
            },
            bucket: resolved_bucket,
            time_zone: tz_name.to_owned(),
            not_filtered_by_time,
            total_rows,
            has_more,
            truncated,
            notice,
            link_labels: BTreeMap::new(),
            option_meta: BTreeMap::new(),
            query_id: None,
            executed_at: Utc::now(),
        };
        let encoded = serde_json::to_vec(&result)
            .map(|b| b.len())
            .unwrap_or(usize::MAX);
        check_result_budget(result.rows.len(), result.columns.len(), encoded)
            .map_err(|e| DashboardQueryError::new(PanelErrorKind::LimitExceeded, e.to_string()))?;
        if encoded > MAX_RESULT_BYTES
            || result.rows.len() * result.columns.len().max(1) > MAX_RESULT_POINTS
        {
            return Err(DashboardQueryError::new(
                PanelErrorKind::LimitExceeded,
                "result exceeds size limits",
            ));
        }
        Ok(result)
    };

    tokio::time::timeout(Duration::from_secs(DATABASE_QUERY_TIMEOUT_SECS), fut)
        .await
        .map_err(|_| {
            DashboardQueryError::new(
                PanelErrorKind::Timeout,
                format!("query timed out after {DATABASE_QUERY_TIMEOUT_SECS} seconds"),
            )
        })?
}
