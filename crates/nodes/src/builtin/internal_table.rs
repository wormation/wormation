use std::collections::BTreeSet;

use async_trait::async_trait;
use serde_json::{Value, json};
use uuid::Uuid;
use wormation_engine::internal_table::{
    Action, BATCH_LIMIT, Batch, Cells, ClockBounds, Config, Edit, FILTER_BYTES, Filter, Filters,
    KIND, Operation, Operator, PAGE, Query, RowCheck,
};
use wormation_engine::row_exists::{self, Output};
use wormation_expr::{Scope, is_direct_clock, render_required_value, render_value};

use super::descriptor;
use crate::{MAIN, Node, NodeContext, NodeDescriptor, NodeError, NodeResult, util::schema};

pub(super) struct InternalTable(pub(super) u32);

#[test]
fn exists_is_discoverable_since_v3_and_ports_do_not_require_complete_filters() {
    let config = json!({"operation":"exists","filters":{"children":[]}});
    for version in 1..=4 {
        let node = InternalTable(version);
        let options = node.descriptor().config_schema["fields"][0]["options"].clone();
        assert_eq!(
            options
                .as_array()
                .unwrap()
                .iter()
                .any(|o| o["value"] == "exists"),
            version >= 3
        );
        assert_eq!(node.check_config(&config).is_ok(), version >= 3);
    }
    let filter = json!({"operation":"exists","existsOutput":"filter"});
    for version in [3, 4] {
        assert_eq!(
            InternalTable(version).output_ports(&config),
            ["true", "false"]
        );
        assert_eq!(
            InternalTable(version).check_config(&filter).is_ok(),
            version == 4
        );
        let descriptor = InternalTable(version).descriptor();
        let fields = descriptor.config_schema["fields"].as_array().unwrap();
        assert_eq!(
            fields.iter().any(|field| field["name"] == "existsOutput"),
            version == 4
        );
    }
    assert_eq!(InternalTable(3).output_ports(&filter), ["true", "false"]);
    assert_eq!(InternalTable(4).output_ports(&filter), [MAIN]);
    let error = InternalTable(3).check_config(&filter).unwrap_err();
    assert!(error.contains("v4"), "{error}");
    assert_eq!(
        InternalTable(3).output_ports(&json!({"pagination":true})),
        [MAIN, PAGE]
    );
}

#[test]
fn pagination_ports_follow_the_pinned_version() {
    let legacy = InternalTable(1);
    let current = InternalTable(2);
    for config in [json!({}), json!({"operation":"list","pagination":false})] {
        assert_eq!(legacy.output_ports(&config), [MAIN, PAGE]);
        assert_eq!(current.output_ports(&config), [MAIN]);
    }
    for value in [json!("true"), json!(1), Value::Null, json!("{{ true }}")] {
        let config = json!({"pagination":value});
        assert!(legacy.check_config(&config).is_ok());
        assert!(current.check_config(&config).is_err());
    }
    assert_eq!(
        current.output_ports(&json!({"pagination":true})),
        [MAIN, PAGE]
    );
    assert_eq!(
        current.output_ports(&json!({"operation":"get","pagination":true})),
        [MAIN]
    );
}

#[async_trait]
impl Node for InternalTable {
    fn descriptor(&self) -> NodeDescriptor {
        let mut operations = vec![
            ("list", "Select Rows"),
            ("get", "Get row"),
            ("create", "Insert row"),
            ("upsert", "Upsert row"),
            ("update", "Update row"),
            ("delete", "Delete row"),
        ];
        if self.0 >= 3 {
            operations.insert(1, ("exists", "Row Exists"));
        }
        let mut node = descriptor(
            KIND,
            "Internal Table",
            "Data",
            "Read or change rows in a tenant-owned table. Write operations in editor tests make real changes.",
            "table-2",
            json!({"fields":[
                schema::select("operation", "Operation", &operations, "list"),
                schema::field("tableId", "Internal table ID", "string"),
                schema::field("rowId", "Row ID or expression", "string"),
                schema::field("revision", "Expected revision", "number"),
                schema::field("limit", "Limit", "number"),
                schema::field("cursor", "Page cursor", "string"),
                schema::field("filters", "Filter group or flat AND list with literal column IDs", "json"),
                schema::field("values", "Values keyed by literal column ID", "json"),
                schema::field("keys", "Upsert conflict key column IDs", "json"),
                schema::field("clear", "Column IDs to clear", "json"),
            ]}),
        );
        node.dynamic_outputs = true;
        if self.0 >= 4 {
            let fields = node.config_schema["fields"].as_array_mut().unwrap();
            fields.splice(1..1, row_exists::fields());
            node.config_schema["examples"] = json!([{
                "operation":"exists","tableId":"<table ID>","existsOutput":"filter","passWhen":"notExists",
                "filters":[{"column":"<column ID>","operator":"equal","value":"{{ $json.id }}"}]
            }]);
        }
        if self.0 == 1 {
            node.outputs.push(PAGE.into());
        } else {
            let fields = node.config_schema["fields"].as_array_mut().unwrap();
            for field in fields.iter_mut().filter(|f| f["name"] == "cursor") {
                field["expression"] = json!(true);
            }
            fields.push(
                json!({"name":"pagination","label":"Paginate results","type":"boolean","runtimeExpression":false,"default":false,"description":"Select Rows: emit one page item and accept a cursor. Otherwise return only the first batch."})
            );
        }
        node
    }

    fn check_config(&self, config: &Value) -> Result<(), String> {
        Config::pagination(config, self.0).map(|_| ())
    }

    fn check_config_with_bindings(
        &self,
        config: &Value,
        _: &serde_json::Map<String, Value>,
    ) -> Result<(), String> {
        self.check_config(config)
    }

    fn output_ports(&self, config: &Value) -> Vec<String> {
        if self.0 >= 3 && config["operation"] == "exists" {
            return if self.0 >= 4 {
                Output::ports(config)
            } else {
                vec!["true".into(), "false".into()]
            };
        }
        if config["operation"]
            .as_str()
            .is_none_or(|operation| operation == "list")
            && Config::pagination(config, self.0).unwrap_or(false)
        {
            vec![MAIN.into(), PAGE.into()]
        } else {
            vec![MAIN.into()]
        }
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let pagination = Config::pagination(ctx.config, self.0).map_err(NodeError::Config)?;
        let mut config = Config::parse(ctx.config).map_err(NodeError::Config)?;
        if !pagination {
            config.cursor = None;
        }
        let items = ctx.take_main();
        let scope = ctx.scope();
        let action = if config.operation == Operation::List {
            let first = items.first().unwrap_or(&Value::Null);
            let mut clocks = Vec::new();
            Action::List {
                query: query(&config, &scope.item(first, &items, 0), &mut clocks)?,
                pagination,
                clocks,
            }
        } else {
            if items.is_empty() || items.len() > BATCH_LIMIT {
                return Err(NodeError::Execution(
                    "internal table operations accept 1–100 input items".into(),
                ));
            }
            if config.operation == Operation::Exists {
                let rendered = items
                    .iter()
                    .enumerate()
                    .map(|(index, item)| {
                        let mut clocks = Vec::new();
                        let filters =
                            render_filters(&config, &scope.item(item, &items, index), &mut clocks)
                                .map_err(|error| NodeError::item(index, error))?;
                        Ok((filters, clocks))
                    })
                    .collect::<Result<Vec<_>, NodeError>>()?;
                let checks = items
                    .into_iter()
                    .zip(rendered)
                    .map(|(item, (filters, clocks))| RowCheck {
                        item,
                        filters,
                        clocks,
                    })
                    .collect();
                Action::Exists {
                    checks,
                    output: Config::exists_output(ctx.config, self.0).map_err(NodeError::Config)?,
                }
            } else if config.operation == Operation::Get {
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
                let clock_columns = config
                    .cells
                    .values
                    .iter()
                    .filter_map(|(&column, input)| {
                        (config.operation != Operation::Delete && clock_source(input))
                            .then_some(column)
                    })
                    .collect();
                let changes = items
                    .iter()
                    .enumerate()
                    .map(|(index, item)| {
                        edit(&config, &scope.item(item, &items, index), &clock_columns)
                            .map_err(|error| NodeError::item(index, error))
                    })
                    .collect::<Result<_, _>>()?;
                Action::Edit {
                    changes,
                    clock_columns,
                }
            }
        };
        Ok(NodeResult::InternalTable(Batch {
            table: config.table_id,
            action,
        }))
    }
}

fn clock_source(input: &Value) -> bool {
    input.as_str().is_some_and(is_direct_clock)
}

fn query(
    config: &Config,
    scope: &Scope<'_>,
    clocks: &mut Vec<ClockBounds>,
) -> Result<Query, NodeError> {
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
    Ok(Query {
        filters: render_filters(config, scope, clocks)?,
        cursor,
        limit,
        ..Default::default()
    })
}

fn render_filters(
    config: &Config,
    scope: &Scope<'_>,
    clocks: &mut Vec<ClockBounds>,
) -> Result<Filters, NodeError> {
    let mut used = 0;
    let mut required = |filter: &Filter, path: &str| {
        let filter = render_filter(filter, clocks, |value| {
            render_required_value(value, scope, FILTER_BYTES - used)
        })
        .map_err(|error| NodeError::Config(format!("{path}: {error}")))?;
        used += serde_json::to_vec(&filter)
            .expect("filters serialize")
            .len();
        if used > FILTER_BYTES {
            return Err(NodeError::Config(format!(
                "{path}: filters allow at most 64 KiB after rendering"
            )));
        }
        Ok(filter)
    };
    Ok(match &config.filters {
        Filters::Flat(filters) if config.operation == Operation::Exists => Filters::Flat(
            filters
                .iter()
                .enumerate()
                .map(|(i, filter)| required(filter, &format!("filters.{}", i + 1)))
                .collect::<Result<_, _>>()?,
        ),
        Filters::Flat(filters) => Filters::Flat(
            filters
                .iter()
                .map(|filter| render_filter(filter, clocks, |value| render_value(value, scope)))
                .collect::<Result<_, _>>()?,
        ),
        Filters::Group(group) => Filters::Group(group.try_map(&mut required)?),
    })
}

fn render_filter(
    filter: &Filter,
    clocks: &mut Vec<ClockBounds>,
    render: impl Fn(&Value) -> Result<Value, wormation_expr::ExprError>,
) -> Result<Filter, NodeError> {
    let clock = ClockBounds {
        value: filter.operator.takes_value() && clock_source(&filter.value),
        upper: filter.operator == Operator::Range && clock_source(&filter.upper),
    };
    clocks.push(clock);
    Ok(Filter {
        column: filter.column,
        operator: filter.operator,
        value: if clock.value {
            filter.value.clone()
        } else if filter.operator.takes_value() {
            render(&filter.value)?
        } else {
            Value::Null
        },
        upper: if clock.upper {
            filter.upper.clone()
        } else if filter.operator == Operator::Range {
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

fn edit(
    config: &Config,
    scope: &Scope<'_>,
    clock_columns: &BTreeSet<Uuid>,
) -> Result<Edit, NodeError> {
    let cells = || {
        let mut used = 0;
        let mut values = std::collections::BTreeMap::new();
        for (column, input) in &config.cells.values {
            let value = if clock_columns.contains(column) {
                input.clone()
            } else {
                render_value(input, scope)?
            };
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
