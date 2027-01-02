use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use wormation_triggers::{
    package,
    subflow::{self, MAX_CALLS, Target},
};

use super::descriptor;
use crate::{
    Node, NodeContext, NodeDescriptor, NodeError, NodeResult,
    util::{KeyValue, config, schema},
};

fn dynamic_selector(value: &Value) -> Result<&str, String> {
    value
        .as_str()
        .filter(|text| !text.trim().is_empty() && text.len() <= 16_384)
        .ok_or_else(|| "enter a target alias or selector expression of at most 16 KiB".into())
}

pub struct Start;

pub struct InlineLoop(pub u32);

pub struct Cache;

#[async_trait]
impl Node for Cache {
    fn descriptor(&self) -> NodeDescriptor {
        let mut node = descriptor(
            wormation_engine::cache::KIND,
            "Cache",
            "Utility",
            "Reuse the output of one step or a connected chain. Saved manual runs use a separate cache per user.",
            "database-backup",
            json!({"fields":[
                {"name":"mode","label":"Output","type":"string","default":"preserve","runtimeExpression":false},
                {"name":"inputs","label":"Cache inputs","type":"json","default":[],"runtimeExpression":false},
                {"name":"ttlSeconds","label":"Expires after (seconds)","type":"number","default":3600,"runtimeExpression":false},
                {"name":"resultField","label":"Result field","type":"string","default":"result","runtimeExpression":false}
            ]}),
        );
        node.outputs.push("body".into());
        node
    }
    fn check_config(&self, value: &Value) -> Result<(), String> {
        wormation_engine::cache::Config::parse(value).map(|_| ())
    }
    async fn execute(&self, _: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        Err(NodeError::Config(
            "Cache requires the workflow executor".into(),
        ))
    }
}

pub struct Group;

#[async_trait]
impl Node for Group {
    fn descriptor(&self) -> NodeDescriptor {
        NodeDescriptor {
            inputs: vec![],
            outputs: vec![],
            ..descriptor(
                "core.group",
                "Node group",
                "Utility",
                "Organize nodes in a movable frame without changing execution. Members are node IDs in config.members.",
                "group",
                schema::form(vec![schema::select(
                    "color",
                    "Frame color",
                    &[
                        ("slate", "Slate"),
                        ("teal", "Teal"),
                        ("blue", "Blue"),
                        ("amber", "Amber"),
                    ],
                    "slate",
                )]),
            )
        }
    }

    async fn execute(&self, _: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        Ok(NodeResult::main(Vec::new()))
    }
}

#[async_trait]
impl Node for InlineLoop {
    fn descriptor(&self) -> NodeDescriptor {
        let number = |name, label, default| {
            schema::with(
                schema::field(name, label, "number"),
                "default",
                json!(default),
            )
        };
        let mut fields: Vec<Value> = vec![
            number("batchSize", "Items per batch (1–1,000)", 1),
            schema::select(
                "execution",
                "Execution",
                &[("sequential", "Sequential"), ("parallel", "Parallel")],
                "sequential",
            ),
            schema::show_if(
                number("concurrency", "Maximum concurrent batches (1–16)", 2),
                "execution",
                &["parallel"],
            ),
            number("pauseMs", "Pause between waves (ms)", 0),
            schema::select(
                "batchFailure",
                "On failed batch",
                &[
                    ("stop", "Stop the run"),
                    ("continue", "Continue with the next batch"),
                ],
                "stop",
            ),
            schema::select(
                "output",
                "Output",
                &[
                    ("items", "All processed items"),
                    ("summary", "Completion summary"),
                ],
                "items",
            ),
        ]
        .into_iter()
        .map(|f| schema::with(f, "runtimeExpression", json!(false)))
        .collect();
        if self.0 == 2 {
            fields.insert(
                0,
                schema::with(
                    schema::select(
                        "mode",
                        "Mode",
                        &[
                            ("forEach", "For each"),
                            ("pagination", "Pagination"),
                            ("condition", "Condition"),
                        ],
                        "forEach",
                    ),
                    "runtimeExpression",
                    json!(false),
                ),
            );
            let output = fields.iter_mut().find(|f| f["name"] == "output").unwrap();
            output["options"]
                .as_array_mut()
                .unwrap()
                .push(json!({"value":"last","label":"Last iteration"}));
            for mut field in [
                number("maxIterations", "Maximum iterations", 1000),
                schema::field("source", "First body node ID", "string"),
                schema::field("port", "Control output", "string"),
                schema::field("target", "Target parameter", "string"),
                schema::select(
                    "check",
                    "Check",
                    &[("while", "While"), ("until", "Until")],
                    "until",
                ),
                schema::with(
                    schema::field("condition", "Condition", "string"),
                    "expression",
                    json!(true),
                ),
                schema::with(
                    schema::field("nextValue", "Next value", "string"),
                    "expression",
                    json!(true),
                ),
                schema::with(
                    schema::field("nextInput", "Next input", "json"),
                    "expression",
                    json!(true),
                ),
            ] {
                field["runtimeExpression"] = json!(false);
                fields.push(field);
            }
        }
        let mut node = descriptor(
            wormation_engine::LOOP_KIND,
            "Loop over items",
            "Utility",
            "For each item or split in batches. Connect body to a private linear chain; main returns the completed results in order.",
            "repeat",
            schema::form(fields),
        );
        node.outputs.push("body".into());
        if self.0 == 2 {
            node.description = "For each, Pagination or Condition. Controlled loops take one seed, run sequentially and return a summary by default.".into();
        }
        node
    }

    fn check_config(&self, value: &Value) -> Result<(), String> {
        if self.0 == 2
            && let Some(control) = subflow::Control::parse(value)?
        {
            let check = |text: &str| {
                let source = text
                    .trim()
                    .strip_prefix("{{")
                    .and_then(|v| v.strip_suffix("}}"))
                    .ok_or("Use a single {{ expression }}")?;
                wormation_expr::check_syntax(source.trim()).map_err(|e| e.to_string())
            };
            check(&control.condition)?;
            if control.mode == subflow::Mode::Pagination {
                check(&control.next_value)?;
            }
            return Ok(());
        }
        subflow::LoopConfig::parse(value).map(|_| ())
    }

    async fn execute(&self, _: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        Err(NodeError::Config("Inline loops require a worker".into()))
    }
}

#[async_trait]
impl Node for Start {
    fn descriptor(&self) -> NodeDescriptor {
        NodeDescriptor {
            trigger: true,
            inputs: vec![],
            ..descriptor(
                subflow::KIND,
                "Sub-flow",
                "Triggers",
                "Receives inputs from an Execute Flow node.",
                "log-in",
                schema::form(vec![
                    schema::field("description", "Description", "text"),
                    schema::field("inputSchema", "Input JSON schema", "code"),
                ]),
            )
        }
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let trigger = subflow::Trigger::parse(ctx.config)
            .map_err(|err| NodeError::Config(err.to_string()))?;
        let items = ctx.take_main();
        for (index, item) in items.iter().enumerate() {
            trigger
                .validate_item(item)
                .map_err(|err| NodeError::item(index, err))?;
        }
        Ok(NodeResult::main(items))
    }
}

pub struct Execute;

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Config {
    flow_id: String,
    mode: Mode,
    wait: Option<bool>,
    mapping: Vec<KeyValue>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Mode {
    #[default]
    Once,
    PerItem,
    Batches,
    Dynamic,
}

#[async_trait]
impl Node for Execute {
    fn descriptor(&self) -> NodeDescriptor {
        descriptor(
            subflow::EXECUTE_KIND,
            "Execute Flow",
            "Utility",
            "Call a sub-flow once, per item or by alias. Loop over items (for each / split in batches): set mode=batches, batchSize=1 for serial iteration. Returns one summary; collectResults includes successful outputs.",
            "workflow",
            schema::form(vec![
                schema::select(
                    "mode",
                    "Calls",
                    &[
                        ("once", "Once with all items"),
                        ("perItem", "Once per item (parallel child runs)"),
                        (subflow::BATCH_MODE, "Loop over items (serial batches)"),
                        (
                            subflow::DYNAMIC_MODE,
                            "Select a published sub-flow by alias",
                        ),
                    ],
                    "once",
                ),
                schema::show_if(
                    schema::field("flowId", "Sub-flow", "subflow"),
                    "mode",
                    &["once", "perItem", subflow::BATCH_MODE],
                ),
                schema::show_if(
                    schema::with(
                        schema::field("selector", "Target alias", "string"),
                        "expression",
                        json!(true),
                    ),
                    "mode",
                    &[subflow::DYNAMIC_MODE],
                ),
                schema::show_if(
                    schema::with(
                        schema::field(
                            "targets",
                            "Allowed targets (alias → published flow ID)",
                            "keyValue",
                        ),
                        "runtimeExpression",
                        json!(false),
                    ),
                    "mode",
                    &[subflow::DYNAMIC_MODE],
                ),
                schema::show_if(
                    schema::with(
                        schema::field(
                            "mapping",
                            "Input mapping (field → value or expression)",
                            "keyValue",
                        ),
                        "expression",
                        json!(true),
                    ),
                    "mode",
                    &[subflow::DYNAMIC_MODE],
                ),
                schema::show_if(
                    schema::with(
                        schema::field("wait", "Wait for completion", "boolean"),
                        "default",
                        json!(true),
                    ),
                    "mode",
                    &["once", "perItem", subflow::DYNAMIC_MODE],
                ),
                schema::show_if(
                    schema::with(
                        schema::field("batchSize", "Items per batch (1–1,000)", "number"),
                        "default",
                        json!(subflow::DEFAULT_BATCH_SIZE),
                    ),
                    "mode",
                    &[subflow::BATCH_MODE],
                ),
                schema::show_if(
                    schema::select(
                        "batchFailure",
                        "On failed batch",
                        &[
                            ("stop", "Stop the run"),
                            ("continue", "Continue with the next batch"),
                        ],
                        "stop",
                    ),
                    "mode",
                    &[subflow::BATCH_MODE],
                ),
                schema::show_if(
                    schema::field("collectResults", "Collect child results", "boolean"),
                    "mode",
                    &[subflow::BATCH_MODE],
                ),
            ]),
        )
    }

    fn check_config(&self, value: &Value) -> Result<(), String> {
        if value["mode"] == subflow::BATCH_MODE {
            if value["flowId"]
                .as_str()
                .and_then(|id| id.parse::<uuid::Uuid>().ok())
                .is_none()
            {
                return Err("Loop over items: select a saved sub-flow with a Sub-flow trigger before saving.".into());
            }
            subflow::BatchConfig::parse(value).map_err(|error| error.to_string())?;
        }
        if value["mode"] == subflow::DYNAMIC_MODE {
            subflow::dynamic_targets(value).map_err(|error| error.to_string())?;
            let mut syntax = Ok(());
            wormation_expr::map_templates(dynamic_selector(&value["selector"])?, |body| {
                if syntax.is_ok() {
                    syntax = wormation_expr::check_syntax(body);
                }
                String::new()
            })
            .map_err(|error| error.to_string())?;
            syntax.map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    fn check_editor_config(&self, config: &Value) -> Result<(), String> {
        if config["mode"] != subflow::DYNAMIC_MODE
            && config["mode"] != subflow::BATCH_MODE
            && config["flowId"]
                .as_str()
                .and_then(|id| id.parse::<uuid::Uuid>().ok())
                .is_none()
        {
            return Err("Select a saved sub-flow.".into());
        }
        Ok(())
    }

    fn check_config_with_bindings(
        &self,
        value: &Value,
        _: &Map<String, Value>,
    ) -> Result<(), String> {
        self.check_config(value)
    }

    async fn execute(&self, ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let cfg: Config = config(ctx.config)?;
        let target = if matches!(cfg.mode, Mode::Dynamic) {
            let targets = subflow::dynamic_targets(ctx.config)
                .map_err(|error| NodeError::Config(error.to_string()))?;
            let mut scope = ctx.scope();
            scope.input = ctx
                .inputs
                .get(crate::MAIN)
                .map(Vec::as_slice)
                .unwrap_or_default();
            scope.json = scope.input.first().unwrap_or(&Value::Null);
            let selector = dynamic_selector(&ctx.config["selector"]).map_err(NodeError::Config)?;
            let alias = wormation_expr::render(selector, &scope)?;
            let flow = alias
                .as_str()
                .and_then(|alias| targets.get(alias))
                .ok_or_else(|| {
                    NodeError::Execution(
                        "target selector did not match an allowed sub-flow alias".into(),
                    )
                })?;
            Target::PublishedFlow(*flow)
        } else {
            Target::Flow(
                cfg.flow_id
                    .parse()
                    .map_err(|_| NodeError::Config("select a saved sub-flow".into()))?,
            )
        };
        if matches!(cfg.mode, Mode::PerItem)
            && ctx
                .inputs
                .get(crate::MAIN)
                .is_some_and(|items| items.len() > MAX_CALLS)
        {
            return Err(NodeError::Execution(format!(
                "a node can launch at most {MAX_CALLS} sub-flow runs"
            )));
        }
        let items = map_items(ctx, &cfg.mapping)?;
        let inputs = match cfg.mode {
            Mode::Once | Mode::Dynamic => vec![Value::Array(items)],
            Mode::PerItem => items,
            Mode::Batches => return Err(NodeError::Config("batch calls require a worker".into())),
        };
        Ok(NodeResult::CallFlow {
            target,
            wait: cfg.wait.unwrap_or(true),
            inputs,
        })
    }
}

pub struct CallPackage;

#[async_trait]
impl Node for CallPackage {
    fn descriptor(&self) -> NodeDescriptor {
        descriptor(
            package::CALL_KIND,
            "Call Package Entry",
            "Utility",
            "Calls a named entry on an exact package release and waits for its result.",
            "package",
            schema::form(vec![
                schema::field("target", "Package entry", "packageEntry"),
                schema::with(
                    schema::field("mapping", "Input mapping", "subflowMapping"),
                    "expression",
                    json!(true),
                ),
            ]),
        )
    }

    fn check_config(&self, value: &Value) -> Result<(), String> {
        package::Reference::from_config(value)
            .map(|_| ())
            .map_err(|error| format!("select an installed package entry: {error}"))
    }

    async fn execute(&self, ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let reference = package::Reference::from_config(ctx.config)
            .map_err(|error| NodeError::Config(error.to_string()))?;
        let cfg: Config = config(ctx.config)?;
        Ok(NodeResult::CallFlow {
            target: Target::Package(reference),
            wait: true,
            inputs: vec![Value::Array(map_items(ctx, &cfg.mapping)?)],
        })
    }
}

fn map_items(mut ctx: NodeContext<'_>, mapping: &[KeyValue]) -> Result<Vec<Value>, NodeError> {
    let items = ctx.take_main();
    if mapping.is_empty() {
        return Ok(items);
    }
    let mut scope = ctx.scope();
    scope.input = &items;
    items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            scope.item_index = index;
            scope.json = item;
            mapping
                .iter()
                .filter(|field| !field.name.is_empty())
                .map(|field| {
                    Ok((
                        field.name.clone(),
                        wormation_expr::render(&field.value, &scope)?,
                    ))
                })
                .collect::<Result<Map<_, _>, NodeError>>()
                .map(Value::Object)
        })
        .collect()
}
