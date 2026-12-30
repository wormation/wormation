use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::row_exists;

pub const KIND: &str = "core.internal_table";
pub const BATCH_LIMIT: usize = 100;
pub const PAGE: &str = "page";
pub const FILTER_LIMIT: usize = 64;
pub const FILTER_BYTES: usize = 64 * 1024;
const GROUP_LIMIT: usize = 16;
const GROUP_DEPTH: usize = 4;

#[derive(Debug, Clone, Default, PartialEq, Deserialize, JsonSchema)]
pub struct Cells {
    #[serde(default)]
    pub values: BTreeMap<Uuid, Value>,
    #[serde(default)]
    pub clear: BTreeSet<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, JsonSchema)]
#[serde(tag = "operation", rename_all = "snake_case")]
pub enum Edit {
    // Workflow-only: direct row APIs still require revision-guarded updates.
    #[serde(skip)]
    Upsert {
        keys: Vec<Uuid>,
        cells: Cells,
    },
    Create {
        cells: Cells,
    },
    Update {
        id: Uuid,
        revision: Option<i32>,
        cells: Cells,
    },
    Delete {
        id: Uuid,
        revision: Option<i32>,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize, JsonSchema)]
pub struct Query {
    pub limit: Option<usize>,
    pub cursor: Option<String>,
    #[serde(default)]
    pub filters: Filters,
    pub search: Option<String>,
    pub label_column: Option<Uuid>,
    /// Up to three levels in priority order. Omit for append order.
    #[serde(default)]
    pub sort: Vec<Sort>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub struct Sort {
    pub column: Uuid,
    pub direction: Direction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Ascending,
    Descending,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
pub struct Filter {
    pub column: Uuid,
    pub operator: Operator,
    #[serde(default)]
    pub value: Value,
    #[serde(default)]
    pub upper: Value,
}

/// A flat list retains the original AND semantics and cursor format.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum Filters<T = Filter> {
    Flat(Vec<T>),
    Group(FilterGroup<T>),
}

impl<T> Default for Filters<T> {
    fn default() -> Self {
        Self::Flat(Vec::new())
    }
}

impl<T> Filters<T> {
    /// Visit conditions in the same order as rendering, including nested groups.
    pub fn for_each_mut(&mut self, mut visit: impl FnMut(&mut T)) {
        fn group<T>(g: &mut FilterGroup<T>, visit: &mut impl FnMut(&mut T)) {
            for child in &mut g.children {
                match child {
                    FilterClause::Group(nested) => group(nested, visit),
                    FilterClause::Condition(condition) => visit(condition),
                }
            }
        }
        match self {
            Self::Flat(filters) => filters.iter_mut().for_each(visit),
            Self::Group(root) => group(root, &mut visit),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
pub struct FilterGroup<T> {
    pub combinator: Combinator,
    children: Vec<FilterClause<T>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum FilterClause<T> {
    Group(FilterGroup<T>),
    Condition(T),
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Combinator {
    And,
    Or,
}

impl<'de> Deserialize<'de> for Filters {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        fn parse(value: Value) -> Result<Filters, String> {
            if value.is_array() {
                return serde_json::from_value(value)
                    .map(Filters::Flat)
                    .map_err(|error| error.to_string());
            }
            if serde_json::to_vec(&value)
                .expect("JSON values serialize")
                .len()
                > FILTER_BYTES
            {
                return Err("grouped filters allow at most 64 KiB of filter data".into());
            }
            parse_group(value, "filters", 1, &mut 0, &mut 0).map(Filters::Group)
        }

        parse(Value::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGroup {
    combinator: Combinator,
    children: Vec<Value>,
}

fn child_path(parent: &str, index: usize) -> String {
    format!("{parent}.{}", index + 1)
}

fn parse_group(
    value: Value,
    path: &str,
    depth: usize,
    groups: &mut usize,
    conditions: &mut usize,
) -> Result<FilterGroup<Filter>, String> {
    *groups += 1;
    if depth > GROUP_DEPTH || *groups > GROUP_LIMIT {
        return Err(format!(
            "{path}: use at most 16 groups and four group levels"
        ));
    }
    let group: RawGroup =
        serde_json::from_value(value).map_err(|error| format!("{path}: {error}"))?;
    if group.children.is_empty() {
        return Err(format!("{path}: add a condition or remove the empty group"));
    }
    let children = group
        .children
        .into_iter()
        .enumerate()
        .map(|(index, value)| {
            let path = child_path(path, index);
            if value.get("combinator").is_some() || value.get("children").is_some() {
                return parse_group(value, &path, depth + 1, groups, conditions)
                    .map(FilterClause::Group);
            }
            *conditions += 1;
            if *conditions > FILTER_LIMIT {
                return Err(format!("{path}: use at most 64 conditions"));
            }
            let has_value = value.get("value").is_some();
            let has_upper = value.get("upper").is_some();
            let filter: Filter =
                serde_json::from_value(value).map_err(|error| format!("{path}: {error}"))?;
            if filter.operator.takes_value() && !has_value {
                return Err(format!("{path}: enter a filter value"));
            }
            if filter.operator == Operator::Range && !has_upper {
                return Err(format!("{path}: enter the upper bound"));
            }
            Ok(FilterClause::Condition(filter))
        })
        .collect::<Result<_, _>>()?;
    Ok(FilterGroup {
        combinator: group.combinator,
        children,
    })
}

impl<T> FilterGroup<T> {
    pub fn children(&self) -> &[FilterClause<T>] {
        &self.children
    }

    pub fn try_map<U, E>(
        &self,
        map: &mut impl FnMut(&T, &str) -> Result<U, E>,
    ) -> Result<FilterGroup<U>, E> {
        self.map_at("filters", map)
    }

    fn map_at<U, E>(
        &self,
        path: &str,
        map: &mut impl FnMut(&T, &str) -> Result<U, E>,
    ) -> Result<FilterGroup<U>, E> {
        let children = self
            .children
            .iter()
            .enumerate()
            .map(|(index, child)| {
                let path = child_path(path, index);
                match child {
                    FilterClause::Condition(filter) => {
                        map(filter, &path).map(FilterClause::Condition)
                    }
                    FilterClause::Group(group) => group.map_at(&path, map).map(FilterClause::Group),
                }
            })
            .collect::<Result<_, _>>()?;
        Ok(FilterGroup {
            combinator: self.combinator,
            children,
        })
    }
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Operator {
    Empty,
    NotEmpty,
    IsTrue,
    IsFalse,
    Equal,
    Contains,
    Less,
    Greater,
    Range,
    StartsWith,
    EndsWith,
    ContainsAny,
    ContainsAll,
    ContainsNone,
    NotEqual,
    NotContains,
    NotStartsWith,
    NotEndsWith,
}

impl Operator {
    /// The condition that a negated operator reverses. Negated conditions also
    /// match rows without a value.
    pub fn negates(self) -> Option<Self> {
        Some(match self {
            Self::NotEqual => Self::Equal,
            Self::NotContains => Self::Contains,
            Self::NotStartsWith => Self::StartsWith,
            Self::NotEndsWith => Self::EndsWith,
            _ => return None,
        })
    }

    pub fn takes_value(self) -> bool {
        !matches!(
            self,
            Self::Empty | Self::NotEmpty | Self::IsTrue | Self::IsFalse
        )
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    #[default]
    List,
    Exists,
    Get,
    Create,
    Upsert,
    Update,
    Delete,
}

impl Operation {
    pub fn writes(self) -> bool {
        matches!(
            self,
            Self::Create | Self::Upsert | Self::Update | Self::Delete
        )
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    pub table_id: Uuid,
    #[serde(default)]
    pub operation: Operation,
    #[serde(default)]
    pub filters: Filters,
    #[serde(flatten)]
    pub cells: Cells,
    #[serde(default)]
    pub keys: Vec<Uuid>,
    pub row_id: Option<Value>,
    pub revision: Option<Value>,
    pub limit: Option<Value>,
    pub cursor: Option<Value>,
}

impl Config {
    pub fn pagination(config: &Value, version: u32) -> Result<bool, String> {
        if config["operation"] == "exists" {
            if version < 3 {
                return Err("Row Exists requires Internal Table v3".into());
            }
            return Self::exists_output(config, version).map(|_| false);
        }
        if version == 1 {
            return Ok(true);
        }
        match config.get("pagination") {
            None => Ok(false),
            Some(Value::Bool(enabled)) => Ok(*enabled),
            _ => Err("pagination must be a literal boolean".into()),
        }
    }

    pub fn exists_output(config: &Value, version: u32) -> Result<row_exists::Output, String> {
        if version < 4 {
            row_exists::Output::parse_legacy(config, KIND)
        } else {
            row_exists::Output::parse(config)
        }
    }

    pub fn parse(raw: &Value) -> Result<Self, String> {
        let config: Self = serde_json::from_value(raw.clone()).map_err(|error| {
            format!("select a literal table, operation and column IDs: {error}")
        })?;
        if matches!(
            config.operation,
            Operation::Get | Operation::Update | Operation::Delete
        ) && config.row_id.is_none()
        {
            return Err("provide a row ID or row ID expression".into());
        }
        if matches!(&config.filters, Filters::Flat(filters) if filters.len() > FILTER_LIMIT)
            || config.cells.values.len() + config.cells.clear.len() > 64
        {
            return Err("an internal table node allows at most 64 mappings".into());
        }
        if config.operation == Operation::Upsert {
            let mut seen = BTreeSet::new();
            if config.keys.is_empty()
                || config.keys.iter().any(|id| {
                    !seen.insert(id)
                        || config.cells.clear.contains(id)
                        || config.cells.values.get(id).is_none_or(Value::is_null)
                })
            {
                return Err(
                    "select distinct conflict key columns with non-null mapped values".into(),
                );
            }
        }
        if matches!(&config.filters, Filters::Group(_))
            && !matches!(config.operation, Operation::List | Operation::Exists)
        {
            return Err("grouped filters are only available for Select Rows and Row Exists".into());
        }
        if config.operation == Operation::Exists
            && let Filters::Flat(filters) = &config.filters
        {
            for (index, filter) in filters.iter().enumerate() {
                let condition = &raw["filters"][index];
                if filter.operator.takes_value() && condition.get("value").is_none() {
                    return Err(format!("filters.{}: enter a filter value", index + 1));
                }
                if filter.operator == Operator::Range && condition.get("upper").is_none() {
                    return Err(format!("filters.{}: enter the upper bound", index + 1));
                }
            }
        }
        Ok(config)
    }

    pub fn mapped_columns(&self) -> impl Iterator<Item = Uuid> + '_ {
        self.cells
            .values
            .keys()
            .copied()
            .chain(self.cells.clear.iter().copied())
    }
}

/// Workflow-only bindings. The node leaves these operands unrendered until
/// the worker has the table schema. Never deserialized from row or filter data.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClockBounds {
    pub value: bool,
    pub upper: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RowCheck {
    pub item: Value,
    pub filters: Filters,
    pub clocks: Vec<ClockBounds>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Exists {
        checks: Vec<RowCheck>,
        output: row_exists::Output,
    },
    List {
        query: Query,
        pagination: bool,
        /// One entry per condition, in depth-first order.
        clocks: Vec<ClockBounds>,
    },
    Get(Vec<Uuid>),
    Edit {
        changes: Vec<Edit>,
        /// Columns with a standalone clock source, common to every item.
        clock_columns: BTreeSet<Uuid>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Batch {
    pub table: Uuid,
    pub action: Action,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn exists_requires_complete_conditions_and_read_access_only() {
        let id = Uuid::nil();
        let mut raw = json!({"operation":"exists","tableId":id});
        assert!(!Config::parse(&raw).unwrap().operation.writes());
        for filters in [
            json!({"combinator":"and","children":[]}),
            json!([{"column":id,"operator":"equal"}]),
            json!([{"column":id,"operator":"range","value":3}]),
        ] {
            raw["filters"] = filters;
            assert!(Config::parse(&raw).is_err());
        }
    }

    #[test]
    fn upsert_requires_distinct_mapped_keys() {
        let id = Uuid::nil();
        let mut config =
            json!({"operation":"upsert","tableId":id,"values":{(id.to_string()):false}});
        for keys in [json!([]), json!([id, id]), json!([Uuid::new_v4()])] {
            config["keys"] = keys;
            assert!(Config::parse(&config).is_err());
        }
        config["keys"] = json!([id]);
        assert!(Config::parse(&config).unwrap().operation.writes());
        config["values"][id.to_string()] = Value::Null;
        assert!(Config::parse(&config).is_err());
    }

    #[test]
    fn grouped_filters_require_values_but_accept_explicit_json_null() {
        let column = Uuid::nil();
        let condition = json!({"column": column, "operator": "equal"});
        // Legacy JSON equality treated an omitted value as JSON null.
        assert!(serde_json::from_value::<Filters>(json!([condition.clone()])).is_ok());
        let mut group = json!({"combinator": "or", "children": [
            {"combinator": "and", "children": [condition]}
        ]});
        let error = serde_json::from_value::<Filters>(group.clone()).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("filters.1.1: enter a filter value")
        );
        group["children"][0]["children"][0]["value"] = Value::Null;
        assert!(serde_json::from_value::<Filters>(group.clone()).is_ok());
        group["children"][0]["children"][0]["operator"] = json!("range");
        let error = serde_json::from_value::<Filters>(group).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("filters.1.1: enter the upper bound")
        );
    }

    #[test]
    fn grouped_filters_bound_depth_breadth_and_size() {
        let leaf = json!({"column": Uuid::nil(), "operator": "not_empty"});
        let wrap = |children| json!({"combinator": "and", "children": children});
        let mut group = wrap(vec![leaf.clone()]);
        for _ in 1..GROUP_DEPTH {
            group = wrap(vec![group]);
        }
        assert!(serde_json::from_value::<Filters>(group.clone()).is_ok());
        assert!(serde_json::from_value::<Filters>(wrap(vec![group])).is_err());
        assert!(serde_json::from_value::<Filters>(wrap(vec![])).is_err());
        assert!(serde_json::from_value::<Filters>(wrap(vec![leaf.clone(); FILTER_LIMIT])).is_ok());
        assert!(
            serde_json::from_value::<Filters>(wrap(vec![leaf.clone(); FILTER_LIMIT + 1])).is_err()
        );
        assert!(
            serde_json::from_value::<Filters>(wrap(vec![wrap(vec![leaf]); GROUP_LIMIT])).is_err()
        );
        let big =
            json!({"column": Uuid::nil(), "operator": "equal", "value": "x".repeat(FILTER_BYTES)});
        assert!(serde_json::from_value::<Filters>(wrap(vec![big])).is_err());
    }
}
