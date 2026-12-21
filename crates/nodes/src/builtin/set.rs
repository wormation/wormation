//! Edit Fields: adds or overwrites fields on every item.

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use wormation_expr::{Scope, render};

use super::descriptor;
use crate::util::{config, schema, set_path};
use crate::{MAIN, Node, NodeContext, NodeDescriptor, NodeError, NodeResult, PortItems};

pub struct Set(pub u32);

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Config {
    #[serde(default)]
    assignments: Vec<Assignment>,
    /// Output only the assigned fields instead of extending the item.
    #[serde(default)]
    keep_only_set: bool,
}

#[derive(Debug, Deserialize)]
struct Assignment {
    /// Dot path, e.g. `user.name`.
    name: String,
    #[serde(default)]
    value: String,
    #[serde(default, rename = "type")]
    kind: ValueType,
}

#[derive(Debug, Default, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
enum ValueType {
    /// Keep whatever the template produced.
    #[default]
    Auto,
    String,
    Number,
    Boolean,
    Json,
}

fn convert(value: Value, kind: ValueType) -> Result<Value, String> {
    let text = || wormation_expr::to_text(&value);
    Ok(match kind {
        ValueType::Auto => value,
        ValueType::String => Value::String(text()),
        ValueType::Number => match &value {
            Value::Number(_) => value,
            _ => {
                let n: f64 = text()
                    .trim()
                    .parse()
                    .map_err(|_| format!("`{}` is not a number", text()))?;
                json!(n)
            }
        },
        ValueType::Boolean => match &value {
            Value::Bool(_) => value,
            _ => match text().trim().to_ascii_lowercase().as_str() {
                "true" | "1" | "yes" => json!(true),
                "false" | "0" | "no" | "" => json!(false),
                other => return Err(format!("`{other}` is not a boolean")),
            },
        },
        ValueType::Json => match &value {
            Value::String(s) => {
                serde_json::from_str(s).map_err(|e| format!("invalid JSON: {e}"))?
            }
            _ => value,
        },
    })
}

fn set_item(cfg: &Config, scope: &Scope<'_>, version: u32) -> Result<Value, String> {
    let mut target = if cfg.keep_only_set {
        Map::new()
    } else {
        scope.json.as_object().cloned().unwrap_or_default()
    };
    for assignment in &cfg.assignments {
        let value = render(&assignment.value, scope).map_err(|error| error.to_string())?;
        let mut value = convert(value, assignment.kind)
            .map_err(|error| format!("field `{}`: {error}", assignment.name))?;
        if version == 2 && matches!(assignment.kind, ValueType::Number) {
            wormation_expr::normalize_whole_number(&mut value);
        }
        set_path(&mut target, assignment.name.trim(), value);
    }
    Ok(Value::Object(target))
}

#[async_trait]
impl Node for Set {
    fn descriptor(&self) -> NodeDescriptor {
        descriptor(
            "core.set",
            "Edit Fields",
            "Data",
            "Add or change fields on each item. Values can use expressions.",
            "pencil-line",
            schema::form(vec![
                schema::field("assignments", "Fields to edit", "assignments"),
                // New nodes start with the option on; a saved config without
                // the field keeps the original behavior (extend the item).
                schema::with(
                    schema::with(
                        schema::field("keepOnlySet", "Keep only edited fields", "boolean"),
                        "default",
                        json!(false),
                    ),
                    "initial",
                    json!(true),
                ),
            ]),
        )
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let cfg: Config = config(ctx.config)?;
        if let Some(a) = cfg.assignments.iter().find(|a| a.name.trim().is_empty()) {
            return Err(NodeError::Config(format!(
                "assignment with value `{}` has no name",
                a.value
            )));
        }
        let items = ctx.take_main();
        let scope = ctx.scope();
        let mut out = Vec::with_capacity(items.len());
        let mut errors = Vec::new();
        let mut sources = ctx.output_sources();
        for (i, item) in items.iter().enumerate() {
            match set_item(&cfg, &scope.item(item, &items, i), self.0) {
                Ok(value) => {
                    out.push(value);
                    sources.record(MAIN, (0, i), None);
                }
                Err(error) => ctx.item_error(&mut errors, i, item, error)?,
            }
        }
        ctx.record_sources(sources);
        Ok(NodeResult::with_errors(
            PortItems::from([(MAIN.into(), out)]),
            errors,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtin::test_support::{ctx, port};

    #[tokio::test]
    async fn sets_fields() {
        let config = json!({
            "assignments": [
                { "name": "greeting", "value": "Hi {{ $json.name }}" },
                { "name": "meta.age", "value": "{{ $json.age }}", "type": "number" },
                { "name": "flag", "value": "yes", "type": "boolean" }
            ]
        });
        let out = Set(1)
            .execute(ctx(&config, vec![json!({ "name": "Ada", "age": "36" })]))
            .await
            .unwrap();
        assert_eq!(
            port(out, "main"),
            vec![
                json!({ "name": "Ada", "age": "36", "greeting": "Hi Ada", "meta": { "age": 36.0 }, "flag": true })
            ]
        );
    }

    #[tokio::test]
    async fn v2_only_normalizes_safe_whole_number_assignments() {
        let config = json!({"keepOnlySet":true, "assignments":[
            {"name":"id","value":"{{ $json.x }}","type":"number"},
            {"name":"original","value":"{{ $json.x }}"},
            {"name":"text","value":"{{ $json.x }}","type":"string"}
        ]});
        for (x, expected) in [
            (json!("001543"), json!(1543)),
            (json!("1543.0"), json!(1543)),
            (json!(1543), json!(1543)),
            (json!(1543.0), json!(1543)),
            (json!(-0.0), json!(0)),
            (json!(-2.0), json!(-2)),
            (json!(1543.7), json!(1543.7)),
            (json!(2147483648.0), json!(2147483648_i64)),
            (json!(9007199254740991.0), json!(9007199254740991_i64)),
            (json!(-9007199254740991.0), json!(-9007199254740991_i64)),
            (json!(9007199254740992.0), json!(9007199254740992.0)),
            (json!(-9007199254740992.0), json!(-9007199254740992.0)),
            (json!(u64::MAX), json!(u64::MAX)),
        ] {
            let out = Set(2)
                .execute(ctx(&config, vec![json!({"x":x})]))
                .await
                .unwrap();
            let rows = port(out, "main");
            assert_eq!(
                rows[0],
                json!({"id":expected,"original":x,"text":wormation_expr::to_text(&x)})
            );
        }
    }

    #[tokio::test]
    async fn keep_only_set_and_errors() {
        let config = json!({ "keepOnlySet": true, "assignments": [{ "name": "n", "value": "{{ $json.x }}", "type": "number" }] });
        let out = Set(1)
            .execute(ctx(&config, vec![json!({ "x": 2, "y": 3 })]))
            .await
            .unwrap();
        assert_eq!(port(out, "main"), vec![json!({ "n": 2 })]);

        let err = Set(1)
            .execute(ctx(&config, vec![json!({ "x": "abc" })]))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("item 0"), "{err}");
    }
}
