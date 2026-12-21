//! Log v3: collect bounded examples without changing the item stream.
use async_trait::async_trait;
use serde_json::{Value, json};
use wormation_engine::log::{LEVELS, LogExample, LogSummary};
use wormation_expr::{
    ConditionGroup, ConditionPatterns, Scope, Tz, check_template, is_template, render_scalar_text,
};

use super::{conditional, descriptor};
use crate::{
    MAIN, Node, NodeContext, NodeDescriptor, NodeError, NodeResult, PortItems, util::schema,
};

pub struct Log;
const MAX_EXAMPLES: usize = 10;
const MAX_BYTES: usize = 512;

struct Prepared<'a> {
    level: &'a str,
    message: &'a str,
    conditions: ConditionGroup,
    patterns: ConditionPatterns,
}

fn prepare(config: &Value) -> Result<Prepared<'_>, String> {
    if !(config.is_null() || config.is_object()) || config.get("includeItems").is_some() {
        return Err("Log v3 requires a configuration without includeItems".into());
    }
    let level = match config.get("level") {
        None => "info",
        Some(Value::String(s)) if LEVELS.iter().any(|(key, _)| key == s) => s,
        _ => return Err("Select a valid Log level".into()),
    };
    let message = match config.get("message") {
        None => "",
        Some(Value::String(s)) if s.len() <= 16_384 => s.as_str(),
        _ => return Err("Message must be text of at most 16 KiB".into()),
    };
    check_template(message).map_err(|e| format!("Message: {e}"))?;
    let patterns = conditional::prepare_conditions(config)?;
    let conditions = match config.get("conditions") {
        None => ConditionGroup::default(),
        Some(group) => {
            fn check(group: &Value) -> Result<(), String> {
                if !group.is_object() || group.get("operator").is_some() {
                    return Err("Log when requires a condition group".into());
                }
                for clause in group["conditions"].as_array().into_iter().flatten() {
                    if clause.get("conditions").is_some() {
                        check(clause)?;
                    } else {
                        for key in ["left", "right"] {
                            if let Some(text) = clause[key].as_str() {
                                check_template(text).map_err(|e| format!("Log when: {e}"))?;
                            }
                        }
                    }
                }
                Ok(())
            }
            check(group)?;
            serde_json::from_value(group.clone()).map_err(|e| format!("Log when: {e}"))?
        }
    };
    Ok(Prepared {
        level,
        message,
        conditions,
        patterns,
    })
}

fn bounded(mut text: String) -> (String, bool) {
    // PostgreSQL JSONB cannot represent U+0000.
    if text.contains('\0') {
        text = text.replace('\0', "�");
    }
    let truncated = text.len() > MAX_BYTES;
    text.truncate(text.floor_char_boundary(MAX_BYTES));
    (text, truncated)
}

impl Prepared<'_> {
    fn summarize(&self, scope: Scope<'_>, items: &[Value], offset: usize) -> LogSummary {
        let mut summary = LogSummary {
            level: self.level.into(),
            ..Default::default()
        };
        let template = is_template(self.message);
        for (i, item) in items.iter().enumerate() {
            let current = scope.item(item, items, offset + i);
            match self.conditions.evaluate_prepared(&current, &self.patterns) {
                Ok(false) => continue,
                Err(_) => {
                    summary.unevaluated += 1;
                    continue;
                }
                Ok(true) => summary.matched += 1,
            }
            if template && summary.examples.len() < MAX_EXAMPLES {
                let (message, truncated) = bounded(
                    render_scalar_text(self.message, &current)
                        .unwrap_or_else(|_| "Value unavailable".into()),
                );
                summary.examples.push(LogExample {
                    item_index: current.item_index as u32,
                    message,
                    truncated,
                });
            }
        }
        if summary.matched == 0 {
            summary.level.clear();
        } else if !template {
            (summary.message, summary.truncated) = bounded(self.message.to_owned());
        }
        summary
    }
}

pub fn preview_log(
    config: &Value,
    item: &Value,
    index: u32,
    timezone: Tz,
) -> Result<LogSummary, String> {
    let mut scope = Scope::bare("", &Value::Null);
    scope.timezone = timezone;
    Ok(prepare(config)?.summarize(scope, std::slice::from_ref(item), index as usize))
}

#[async_trait]
impl Node for Log {
    fn descriptor(&self) -> NodeDescriptor {
        let mut conditions = conditional::conditions_field();
        conditions["label"] = json!("Log when");
        conditions["description"] =
            json!("Leave empty to count every item. All items continue downstream.");
        let mut message = schema::field("message", "Message", "string");
        message["expression"] = json!(true);
        message["placeholder"] = json!("Order {{ $json.id }}: {{ $json.reason }}");
        message["description"] = json!(
            "Leave empty for counts. Templates show the first 10 matches, up to 512 bytes each. Messages expire with output data. Anyone with run data access can read them. Avoid personal data and secrets."
        );
        descriptor(
            "core.log",
            "Log",
            "Utility",
            "Show matching counts and messages in Debug → Logs and execution history. Pass every item through unchanged.",
            "scroll-text",
            schema::form(vec![
                schema::with(
                    schema::select("level", "Level", LEVELS, "info"),
                    "runtimeExpression",
                    json!(false),
                ),
                conditions,
                message,
            ]),
        )
    }

    fn check_config(&self, config: &Value) -> Result<(), String> {
        prepare(config).map(drop)
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let items = ctx.pass_through_main();
        let summary =
            prepare(ctx.config)
                .map_err(NodeError::Config)?
                .summarize(ctx.scope(), &items, 0);
        tracing::info!(
            node = ctx.node_id,
            run = ctx.run.run_id,
            count = items.len(),
            "core.log"
        );
        Ok(NodeResult::Log {
            output: PortItems::from([(MAIN.into(), items)]),
            summary,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtin::test_support::ctx;

    #[tokio::test]
    async fn log_v3_bounds_examples_and_preserves_every_row() {
        let config = json!({
            "level":"error", "message":"{{ $itemIndex }}: {{ $json.reason }}",
            "conditions":{"conditions":[{"left":"99958","operator":"numberLt","right":"{{ $json.id }}"}]}
        });
        let mut items: Vec<_> = (1..=100_000).map(|id| json!({"id":id})).collect();
        items[0]["id"] = json!("invalid");
        items[99_959]["reason"] = json!("🍎".repeat(150));
        items[99_960]["reason"] = json!({"password":"secret"});
        items[99_961]["reason"] = json!("{{ $json.id }}");
        let NodeResult::Log { output, summary } =
            Log.execute(ctx(&config, items.clone())).await.unwrap()
        else {
            panic!()
        };
        assert_eq!(output[MAIN], items);
        assert_eq!((summary.matched, summary.unevaluated), (42, 1));
        assert_eq!(summary.examples.len(), 10);
        assert_eq!(summary.examples[0].item_index, 99_958);
        assert_eq!(summary.examples[0].message, "Value unavailable");
        assert!(summary.examples[1].truncated);
        assert!(summary.examples[1].message.len() <= 512);
        assert_eq!(summary.examples[2].message, "Value unavailable");
        assert_eq!(summary.examples[3].message, "99961: {{ $json.id }}");
    }

    #[test]
    fn log_v3_preview_and_validation() {
        for bad in [
            json!({"level":"warn"}),
            json!({"includeItems":true}),
            json!({"message":"{{ $json.id"}),
            json!({"message":"{{ 1+ }}"}),
            json!({"conditions":{"conditions":[{"operator":"unknown"}]}}),
            json!({"conditions":{"conditions":[{"operator":"exists","left":"{{ 1+ }}"}]}}),
        ] {
            assert!(Log.check_config(&bad).is_err(), "{bad}");
        }
        let preview = |config| preview_log(&config, &json!({"id":7}), 480, Tz::UTC).unwrap();
        let counts = preview(json!({}));
        assert_eq!((counts.level.as_str(), counts.matched), ("info", 1));
        assert!(counts.examples.is_empty());
        let plain = preview(json!({"message":"Processed"}));
        assert_eq!(plain.message, "Processed");
        assert!(plain.examples.is_empty());
        assert_eq!(
            preview(json!({"message":"{{ $itemIndex }}"})).examples[0].message,
            "480"
        );
        let none = preview(
            json!({"message":"Error","level":"error","conditions":{"conditions":[
                {"left":"{{ $json.id }}","operator":"numberGt","right":"10"}
            ]}}),
        );
        assert_eq!(none, LogSummary::default());
    }
}
