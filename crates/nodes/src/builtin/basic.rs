//! Start trigger and pass-through utility nodes.

use async_trait::async_trait;

use super::descriptor;
use crate::util::schema;
use crate::{Node, NodeContext, NodeDescriptor, NodeError, NodeResult};

/// The flow's entry point: emits the run input as items. Manual runs from
/// the editor, `StartRun` and webhooks all start here.
pub struct Start;

#[async_trait]
impl Node for Start {
    fn descriptor(&self) -> NodeDescriptor {
        NodeDescriptor {
            inputs: vec![],
            trigger: true,
            ..descriptor(
                "trigger.start",
                "Start",
                "Triggers",
                "Starts the flow. Emits the run input (manual input, API call or webhook body) as items.",
                "circle-play",
                schema::form(vec![]),
            )
        }
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        Ok(NodeResult::main(ctx.take_main()))
    }
}

/// Passes items through unchanged.
pub struct NoOp;

#[async_trait]
impl Node for NoOp {
    fn descriptor(&self) -> NodeDescriptor {
        descriptor(
            "core.noop",
            "No Operation",
            "Utility",
            "Passes items through unchanged.",
            "move-right",
            schema::form(vec![]),
        )
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        Ok(NodeResult::main(ctx.pass_through_main()))
    }
}

/// One end of a link. The engine checks which kinds it can connect to.
pub enum Link {
    Out,
    In,
}

#[async_trait]
impl Node for Link {
    fn descriptor(&self) -> NodeDescriptor {
        let (kind, name, description, icon) = match self {
            Self::Out => (
                wormation_engine::link::OUT_KIND,
                "Link Out",
                "Sends items to Link In nodes elsewhere in this flow, without a long wire.",
                "arrow-right-from-line",
            ),
            Self::In => (
                wormation_engine::link::IN_KIND,
                "Link In",
                "Receives items from Link Out nodes elsewhere in this flow.",
                "arrow-right-to-line",
            ),
        };
        descriptor(kind, name, "Flow", description, icon, schema::form(vec![]))
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        Ok(NodeResult::main(ctx.pass_through_main()))
    }
}

/// Canvas annotation, with no executable ports.
pub struct Note;

const NOTE_KINDS: &[(&str, &str)] = &[
    ("note", "Note"),
    ("info", "Info"),
    ("tip", "Tip"),
    ("warning", "Warning"),
    ("danger", "Danger"),
    ("todo", "Todo"),
];
const NOTE_FONTS: &[(&str, &str)] = &[("sm", "Small"), ("md", "Medium"), ("lg", "Large")];
const NOTE_COLORS: &[&str] = &[
    "amber", "blue", "green", "rose", "purple", "orange", "teal", "slate",
];

#[async_trait]
impl Node for Note {
    fn descriptor(&self) -> NodeDescriptor {
        NodeDescriptor {
            inputs: vec![],
            outputs: vec![],
            ..descriptor(
                "core.note",
                "Sticky Note",
                "Utility",
                "Leave a note on the flow canvas.",
                "sticky-note",
                schema::form(vec![
                    serde_json::json!({"name":"text","label":"Markdown","type":"text","maxBytes":32768}),
                    schema::select("kind", "Note type", NOTE_KINDS, "note"),
                    serde_json::json!({"name":"color","label":"Background preset or #RRGGBB","type":"string","presets":NOTE_COLORS}),
                    schema::select("fontSize", "Font size", NOTE_FONTS, "sm"),
                    serde_json::json!({"name":"showTitle","label":"Show title","type":"boolean","default":true}),
                    serde_json::json!({"name":"width","label":"Width","type":"number","min":160,"max":1600}),
                    serde_json::json!({"name":"height","label":"Height","type":"number","min":88,"max":1200}),
                ]),
            )
        }
    }

    fn check_config(&self, value: &serde_json::Value) -> Result<(), String> {
        if value.is_null() {
            return Ok(());
        }
        let fields = value
            .as_object()
            .ok_or("Note configuration must be an object")?;
        if fields
            .get("text")
            .is_some_and(|v| v.as_str().is_none_or(|s| s.len() > 32768))
        {
            return Err("Note text must be a string of at most 32768 UTF-8 bytes".into());
        }
        for (key, choices) in [("kind", NOTE_KINDS), ("fontSize", NOTE_FONTS)] {
            if let Some(v) = fields.get(key)
                && !choices.iter().any(|(s, _)| v.as_str() == Some(*s))
            {
                return Err(format!("Invalid note {key}"));
            }
        }
        if let Some(v) = fields.get("color")
            && !v.as_str().is_some_and(|s| {
                s.is_empty()
                    || NOTE_COLORS.contains(&s)
                    || s.strip_prefix('#').is_some_and(|hex| {
                        hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit())
                    })
            })
        {
            return Err("Expected a note color preset or #RRGGBB".into());
        }
        if fields.get("showTitle").is_some_and(|v| !v.is_boolean()) {
            return Err("Note showTitle must be a boolean".into());
        }
        for (key, range) in [("width", 160.0..=1600.0), ("height", 88.0..=1200.0)] {
            if fields
                .get(key)
                .is_some_and(|v| v.as_f64().is_none_or(|n| !range.contains(&n)))
            {
                return Err(format!(
                    "Invalid note {key}: expected {}–{} px",
                    range.start(),
                    range.end()
                ));
            }
        }
        Ok(())
    }

    async fn execute(&self, _: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        Ok(NodeResult::Output(crate::PortItems::new()))
    }
}

#[test]
fn sticky_note_smoke_fixtures() {
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/node-smoke-tests");
    let mut notes = 0;
    for file in std::fs::read_dir(dir).unwrap() {
        let path = file.unwrap().path();
        if !path.extension().is_some_and(|ext| ext == "json") {
            continue;
        }
        let bundle: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        for flow in bundle["flows"].as_array().into_iter().flatten() {
            for step in flow["definition"]["nodes"].as_array().into_iter().flatten() {
                if step["type"] == "core.note" {
                    Note.check_config(&step["config"])
                        .unwrap_or_else(|err| panic!("{}: {err}", path.display()));
                    notes += 1;
                }
            }
        }
    }
    assert!(notes > 0);
}

#[test]
fn sticky_note_contract() {
    use serde_json::json;
    let schema = Note.descriptor().config_schema;
    let fields = schema["fields"].as_array().unwrap();
    for key in [
        "text",
        "kind",
        "color",
        "fontSize",
        "showTitle",
        "width",
        "height",
    ] {
        assert!(fields.iter().any(|f| f["name"] == key));
    }
    for value in [
        json!(null),
        json!({}),
        json!({"text":"hello"}),
        json!({"width":160,"height":1200,"extra":1}),
        json!({"width":1600,"height":88,"showTitle":false,"fontSize":"lg","text":"é".repeat(16384)}),
    ] {
        Note.check_config(&value).unwrap();
    }
    for (kind, _) in NOTE_KINDS {
        for color in NOTE_COLORS.iter().chain(["#aabbcc", "#AABBCC"].iter()) {
            Note.check_config(&json!({"kind":kind,"color":color}))
                .unwrap();
        }
    }
    for value in [
        json!({"kind":"bad"}),
        json!({"color":"neon"}),
        json!({"color":"#123"}),
        json!({"color":"red;"}),
        json!({"fontSize":"xl"}),
        json!({"showTitle":1}),
        json!({"width":159}),
        json!({"width":1601}),
        json!({"height":87}),
        json!({"height":1201}),
        json!({"width":f64::NAN}),
        json!({"text":true}),
        json!({"text":"é".repeat(16385)}),
    ] {
        assert!(Note.check_config(&value).is_err());
    }
}

/// Logs the item count on the worker and passes items through.
pub struct Log {
    pub legacy: bool,
}

#[async_trait]
impl Node for Log {
    fn descriptor(&self) -> NodeDescriptor {
        descriptor(
            "core.log",
            "Log",
            "Utility",
            if self.legacy {
                "Writes the items to the worker log and passes them through."
            } else {
                "Logs the item count. Enable item contents to include payloads at debug level."
            },
            "scroll-text",
            schema::form(if self.legacy {
                vec![]
            } else {
                vec![schema::field(
                    "includeItems",
                    "Include item contents",
                    "boolean",
                )]
            }),
        )
    }

    fn check_config(&self, config: &serde_json::Value) -> Result<(), String> {
        if !self.legacy && config.get("includeItems").is_some_and(|v| !v.is_boolean()) {
            return Err("includeItems must be a boolean".into());
        }
        Ok(())
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let items = ctx.pass_through_main();
        tracing::info!(
            node = ctx.node_id,
            run = ctx.run.run_id,
            count = items.len(),
            "core.log"
        );
        if self.legacy || ctx.config["includeItems"] == true {
            for item in &items {
                tracing::debug!(node = ctx.node_id, %item, "core.log item");
            }
        }
        Ok(NodeResult::main(items))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::builtin::test_support::{ctx, port};
    use crate::{PortItems, RunInfo};

    #[test]
    fn behavior_resolution_preserves_legacy_and_rejects_artifact_versions() {
        use crate::Registry;
        use std::sync::Arc;
        use wormation_engine::{Node as Saved, NodeCatalog};

        let mut registry = Registry::default();
        registry.register(Arc::new(Log { legacy: true }));
        registry
            .register_version(2, Arc::new(Log { legacy: false }))
            .unwrap();
        assert!(
            registry
                .register_version(2, Arc::new(Log { legacy: false }))
                .is_err()
        );
        assert!(
            registry
                .register_all(vec![Arc::new(NoOp), Arc::new(Log { legacy: true })])
                .is_err()
        );
        assert!(registry.get(&NoOp.descriptor().kind).is_none());
        let mut saved: Saved = serde_json::from_value(
            json!({"id":"logger","type":"core.log","config":{"includeItems":42}}),
        )
        .unwrap();
        assert!(
            serde_json::to_value(&saved)
                .unwrap()
                .get("behaviorVersion")
                .is_none()
        );
        assert!(registry.check_config(&saved).is_ok());
        saved.behavior_version = Some(2);
        assert!(registry.check_config(&saved).is_err());
        assert_eq!(registry.versioned_descriptors().len(), 2);
        assert_eq!(registry.descriptors().len(), 1);
        saved.behavior_version = Some(3);
        assert!(registry.check_node(&saved).is_err());
        assert!(registry.node_credentials(&saved).is_err());
        assert!(registry.output_ports(&saved).is_empty());
        registry.register_all(vec![Arc::new(NoOp)]).unwrap();
        saved.kind = NoOp.descriptor().kind.into_owned();
        saved.behavior_version = Some(1);
        assert!(registry.check_node(&saved).is_err());
        saved.behavior_version = None;
        assert!(registry.check_node(&saved).is_ok());
        for invalid in [
            json!(0),
            json!(-1),
            json!(1.5),
            Value::Null,
            json!("1"),
            json!(4294967296u64),
        ] {
            assert!(
                serde_json::from_value::<Saved>(
                    json!({"id":"n","type":"core.log","behaviorVersion":invalid})
                )
                .is_err()
            );
        }
    }

    #[tokio::test]
    async fn start_emits_run_input() {
        let input = json!([{ "a": 1 }, { "a": 2 }]);
        let config = Value::Null;
        let ctx = NodeContext {
            node_id: "s",
            config: &config,
            inputs: PortItems::from([("main".into(), input.as_array().unwrap().clone())]),
            run: RunInfo {
                timezone: chrono_tz::UTC,
                tenant_id: None,
                run_id: "r",
                manual: true,
                input: &input,
                variables: &Value::Null,
            },
            resumed: false,
            credentials: &wormation_credentials::NoCredentials,
            collect_item_errors: false,
            cancellation: Default::default(),
            node_outputs: None,
            lineage: None,
            ai: None,
        };
        assert_eq!(port(Start.execute(ctx).await.unwrap(), "main").len(), 2);
    }

    #[tokio::test]
    async fn noop_passes_through() {
        let config = Value::Null;
        let out = NoOp
            .execute(ctx(&config, vec![json!({ "x": 1 })]))
            .await
            .unwrap();
        assert_eq!(port(out, "main"), vec![json!({ "x": 1 })]);
    }
}
