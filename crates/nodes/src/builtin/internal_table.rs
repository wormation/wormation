use async_trait::async_trait;
use serde_json::{Value, json};
use uuid::Uuid;
use wormation_engine::internal_table::{
    Action, BATCH_LIMIT, Batch, Cells, Config, Edit, FILTER_BYTES, Filter, Filters, KIND,
    Operation, Operator, PAGE, Query,
};
use wormation_expr::{Scope, render_required_value, render_value};

use super::descriptor;
use crate::{MAIN, Node, NodeContext, NodeDescriptor, NodeError, NodeResult, util::schema};

pub(super) struct InternalTable;

#[async_trait]
impl Node for InternalTable {
    fn descriptor(&self) -> NodeDescriptor {
        let mut node = descriptor(
            KIND,
            "Internal Table",
            "Data",
            "Read or change rows in a tenant-owned table. Write operations in editor tests make real changes.",
            "table-2",
            json!({"fields":[
                schema::select("operation", "Operation", &[
                    ("list", "List rows"), ("get", "Get row"), ("create", "Create row"),
                    ("upsert", "Upsert row"), ("update", "Update row"), ("delete", "Delete row"),
                ], "list"),
                schema::field("tableId", "Internal table ID", "string"),
                schema::field("rowId", "Row ID or expression", "string"),
                schema::field("revision", "Expected revision", "number"),
                schema::field("limit", "Page size", "number"),
                schema::field("cursor", "Page cursor or expression", "string"),
                schema::field("filters", "Filter group or flat AND list with literal column IDs", "json"),
                schema::field("values", "Values keyed by literal column ID", "json"),
                schema::field("keys", "Upsert conflict key column IDs", "json"),
                schema::field("clear", "Column IDs to clear", "json"),
            ]}),
        );
        node.dynamic_outputs = true;
        node.outputs.push(PAGE.into());
        node
    }

    fn output_ports(&self, config: &Value) -> Vec<String> {
        if config["operation"]
            .as_str()
            .is_none_or(|operation| operation == "list")
        {
            vec![MAIN.into(), PAGE.into()]
        } else {
            vec![MAIN.into()]
        }
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let config = Config::parse(ctx.config).map_err(NodeError::Config)?;
        let items = ctx.take_main();
        let scope = ctx.scope();
        let action = if config.operation == Operation::List {
            let first = items.first().unwrap_or(&Value::Null);
            Action::List(query(&config, &scope.item(first, &items, 0))?)
        } else {
            if items.is_empty() || items.len() > BATCH_LIMIT {
                return Err(NodeError::Execution(
                    "internal table operations accept 1–100 input items".into(),
                ));
            }
            if config.operation == Operation::Get {
                Action::Get(
                    items
                        .iter()
                        .enumerate()
                        .map(|(index, item)| {
                            row_id(&config, &scope.item(item, &items, index))
                                .map_err(|error| NodeError::item(index, error))
                        })
                        .collect::<Result<_, _>>()?,
                )
            } else {
                Action::Edit(
                    items
                        .iter()
                        .enumerate()
                        .map(|(index, item)| {
                            edit(&config, &scope.item(item, &items, index))
                                .map_err(|error| NodeError::item(index, error))
                        })
                        .collect::<Result<_, _>>()?,
                )
            }
        };
        Ok(NodeResult::InternalTable(Batch {
            table: config.table_id,
            action,
        }))
    }
}

fn query(config: &Config, scope: &Scope<'_>) -> Result<Query, NodeError> {
    let limit = integer(config.limit.as_ref(), scope, "page size")?
        .map(|limit| usize::try_from(limit).unwrap_or_default());
    let cursor = config
        .cursor
        .as_ref()
        .map(|cursor| render_value(cursor, scope))
        .transpose()?
        .map(|cursor| match cursor {
            Value::Null => Ok(None),
            Value::String(value) => Ok((!value.is_empty()).then_some(value)),
            _ => Err(NodeError::Config("page cursor must be a string".into())),
        })
        .transpose()?
        .flatten();
    let filters = match &config.filters {
        Filters::Flat(filters) => Filters::Flat(
            filters
                .iter()
                .map(|filter| render_filter(filter, |value| render_value(value, scope)))
                .collect::<Result<_, _>>()?,
        ),
        Filters::Group(group) => {
            let mut used = 0;
            let group = group.try_map(&mut |filter, path| {
                let filter = render_filter(filter, |value| {
                    render_required_value(value, scope, FILTER_BYTES - used)
                })
                .map_err(|error| NodeError::Config(format!("{path}: {error}")))?;
                used += serde_json::to_vec(&filter)
                    .expect("filters serialize")
                    .len();
                if used > FILTER_BYTES {
                    return Err(NodeError::Config(format!(
                        "{path}: grouped filters allow at most 64 KiB after rendering"
                    )));
                }
                Ok(filter)
            })?;
            if serde_json::to_vec(&group).expect("filters serialize").len() > FILTER_BYTES {
                return Err(NodeError::Config(
                    "grouped filters allow at most 64 KiB after rendering".into(),
                ));
            }
            Filters::Group(group)
        }
    };
    Ok(Query {
        filters,
        cursor,
        limit,
        ..Default::default()
    })
}

fn render_filter(
    filter: &Filter,
    render: impl Fn(&Value) -> Result<Value, wormation_expr::ExprError>,
) -> Result<Filter, NodeError> {
    Ok(Filter {
        column: filter.column,
        operator: filter.operator,
        value: if filter.operator.takes_value() {
            render(&filter.value)?
        } else {
            Value::Null
        },
        upper: if filter.operator == Operator::Range {
            render(&filter.upper)?
        } else {
            Value::Null
        },
    })
}

fn row_id(config: &Config, scope: &Scope<'_>) -> Result<Uuid, NodeError> {
    let id = render_value(config.row_id.as_ref().unwrap_or(&Value::Null), scope)?;
    id.as_str()
        .and_then(|id| id.parse().ok())
        .ok_or_else(|| NodeError::Config("row ID must be a UUID".into()))
}

fn integer(
    value: Option<&Value>,
    scope: &Scope<'_>,
    label: &str,
) -> Result<Option<i32>, NodeError> {
    value
        .map(|value| {
            let resolved = render_value(value, scope)?;
            resolved
                .as_i64()
                .and_then(|value| i32::try_from(value).ok())
                .ok_or_else(|| NodeError::Config(format!("{label} must be an integer")))
        })
        .transpose()
}

fn edit(config: &Config, scope: &Scope<'_>) -> Result<Edit, NodeError> {
    let cells = || {
        let mut used = 0;
        let mut values = std::collections::BTreeMap::new();
        for (column, input) in &config.cells.values {
            let value = render_value(input, scope)?;
            used += value.to_string().len();
            if used > 64 * 1024 {
                return Err(NodeError::Execution("a mapped row exceeds 64 KiB".into()));
            }
            values.insert(*column, value);
        }
        Ok(Cells {
            values,
            clear: config.cells.clear.clone(),
        })
    };
    match config.operation {
        Operation::Create => Ok(Edit::Create { cells: cells()? }),
        Operation::Upsert => {
            let cells = cells()?;
            if config.keys.iter().any(|id| cells.values[id].is_null()) {
                return Err(NodeError::Execution(
                    "upsert conflict keys cannot be null".into(),
                ));
            }
            Ok(Edit::Upsert {
                keys: config.keys.clone(),
                cells,
            })
        }
        Operation::Update => Ok(Edit::Update {
            id: row_id(config, scope)?,
            revision: integer(config.revision.as_ref(), scope, "revision")?,
            cells: cells()?,
        }),
        Operation::Delete => Ok(Edit::Delete {
            id: row_id(config, scope)?,
            revision: integer(config.revision.as_ref(), scope, "revision")?,
        }),
        _ => Err(NodeError::Config("select a write operation".into())),
    }
}
