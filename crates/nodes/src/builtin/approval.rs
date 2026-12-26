use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use wormation_engine::{
    APPROVAL_KIND,
    approval::{PORTS, Review, Stored},
};
use wormation_expr::render_string;

use super::descriptor;
use crate::util::{config, schema};
use crate::{Node, NodeContext, NodeDescriptor, NodeError, NodeResult, PortItems};

pub struct Approval(pub u32);

const DEFAULT_TIMEOUT: i32 = 3600;

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Config {
    approver_email: String,
    prompt: String,
    #[serde(default = "default_timeout")]
    timeout_seconds: i32,
}

fn default_timeout() -> i32 {
    DEFAULT_TIMEOUT
}

fn parse(value: &Value) -> Result<Config, NodeError> {
    let mut cfg = config::<Config>(value)?;
    cfg.approver_email = cfg.approver_email.trim().to_owned();
    if cfg.approver_email.len() > 254
        || !cfg.approver_email.contains('@')
        || cfg.approver_email.chars().any(char::is_whitespace)
    {
        return Err(NodeError::Config(
            "provide the approver's tenant member email".into(),
        ));
    }
    if cfg.prompt.trim().is_empty() || cfg.prompt.len() > 2048 {
        return Err(NodeError::Config(
            "provide an approval prompt of at most 2 KiB".into(),
        ));
    }
    if !(1..=30 * 24 * 3600).contains(&cfg.timeout_seconds) {
        return Err(NodeError::Config(
            "approval timeout must be between 1 second and 30 days".into(),
        ));
    }
    Ok(cfg)
}

#[async_trait]
impl Node for Approval {
    fn descriptor(&self) -> NodeDescriptor {
        let mut descriptor = descriptor(
            APPROVAL_KIND,
            "Approval",
            "Flow",
            "Waits for a named tenant member to approve or reject the batch.",
            "clipboard-check",
            schema::form(vec![
                schema::with(
                    schema::field("approverEmail", "Approver email", "string"),
                    "required",
                    json!(true),
                ),
                json!({"name":"prompt","label":"Review prompt","type":"text","expression":true,"required":true}),
                schema::with(
                    schema::field("timeoutSeconds", "Timeout (seconds)", "number"),
                    "default",
                    json!(DEFAULT_TIMEOUT),
                ),
            ]),
        );
        if self.0 == 2 {
            descriptor.dynamic_outputs = true;
            descriptor.description = "Collect one decision per batch. Custom outcomes use their keys as ports. Set review.includeAnswers for fields (text, longText, number, date, checkbox, choice); emits one {decision, items} item. Descriptions and detail values accept templates.".into();
            descriptor.config_schema["fields"]
                .as_array_mut()
                .expect("form fields")
                .push(json!({
                    "name":"review", "type":"json", "label":"Review context and decisions",
                    "runtimeExpression":false, "schema":Review::schema(),
                    "default": Review::from_config(&Value::Null).expect("fixed outcomes")
                }));
        }
        descriptor.outputs = PORTS.map(str::to_owned).to_vec();
        descriptor
    }

    fn check_config(&self, value: &Value) -> Result<(), String> {
        parse(value).map_err(|error| error.to_string())?;
        self.check_config_with_bindings(value, &Default::default())
    }

    fn check_config_with_bindings(
        &self,
        value: &Value,
        bindings: &serde_json::Map<String, Value>,
    ) -> Result<(), String> {
        if self.0 == 2 {
            Review::from_config(value)?;
            if !bindings.is_empty() {
                // Only these two parameters can be deferred. Still check the
                // prompt and any unbound constraints before accepting a draft.
                let mut known = value.clone();
                if bindings.contains_key("approverEmail") {
                    known["approverEmail"] = json!("reviewer@example.invalid");
                }
                if bindings.contains_key("timeoutSeconds") {
                    known["timeoutSeconds"] = json!(DEFAULT_TIMEOUT);
                }
                parse(&known).map_err(|error| error.to_string())?;
            }
        } else if value.get("review").is_some() {
            return Err("review configuration requires Approval v2".into());
        }
        Ok(())
    }

    fn output_ports(&self, value: &Value) -> Vec<String> {
        if self.0 == 2
            && let Ok(review) = Review::from_config(value)
        {
            return review.outcomes.into_iter().map(|o| o.key).collect();
        }
        PORTS.map(str::to_owned).to_vec()
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let cfg = parse(ctx.config)?;
        let items = ctx.take_main();
        let Some(first) = items.first() else {
            return Ok(NodeResult::Output(PortItems::new()));
        };
        let scope = ctx.scope().item(first, &items, 0);
        let prompt = render_string(&cfg.prompt, &scope)
            .map_err(|_| NodeError::Execution("could not render approval prompt".into()))?;
        if prompt.trim().is_empty() || prompt.len() > 2048 || prompt.contains('\0') {
            return Err(NodeError::Execution(
                "expanded approval prompt must be 1–2,048 bytes".into(),
            ));
        }
        let review = if self.0 == 2 {
            let mut review = Review::from_config(ctx.config).map_err(NodeError::Config)?;
            let render = |text: &mut String, limit: usize, field: &str| -> Result<(), NodeError> {
                let result = render_string(text, &scope)
                    .map_err(|_| NodeError::Execution(format!("could not render {field}")))?;
                if result.len() > limit || result.contains('\0') {
                    return Err(NodeError::Execution(format!(
                        "invalid or oversized {field}"
                    )));
                }
                *text = result;
                Ok(())
            };
            render(&mut review.description, 2048, "approval description")?;
            let mut size = review.description.len();
            for (index, d) in review.details.iter_mut().enumerate() {
                render(
                    &mut d.value,
                    2048,
                    &format!("approval detail {}", index + 1),
                )?;
                size += d.label.len() + d.value.len();
                if size > 16384 {
                    return Err(NodeError::Execution(format!(
                        "approval context exceeds 16 KiB at detail {}",
                        index + 1
                    )));
                }
            }
            for o in &mut review.outcomes {
                render(&mut o.description, 1024, &format!("{} description", o.key))?;
            }
            Some(Box::new(Stored {
                review,
                item_count: items.len() as u32,
            }))
        } else {
            None
        };
        Ok(NodeResult::Approval {
            approver_email: cfg.approver_email,
            prompt,
            timeout_seconds: cfg.timeout_seconds,
            review,
            items,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtin::test_support::ctx;

    #[tokio::test]
    async fn context_uses_first_item_once_and_bounds_expansion() {
        let mut config = json!({"approverEmail":"a@b","prompt":"Purchase","review":{
            "description":"{{ $json.text }}\n{{ $json.value }}",
            "details":[{"label":"Blank","value":"{{ $json.missing }}"}],
            "outcomes":[{"key":"timeout","label":"Timeout","description":"{{ $json.text }}"}]
        }});
        let items = vec![
            json!({"text":"<a>{{ $json.value }}","value":"000742"}),
            json!({"text":"second"}),
        ];
        let NodeResult::Approval {
            review: Some(stored),
            ..
        } = Approval(2).execute(ctx(&config, items)).await.unwrap()
        else {
            panic!()
        };
        assert_eq!(stored.item_count, 2);
        assert_eq!(stored.review.description, "<a>{{ $json.value }}\n000742");
        assert_eq!(stored.review.details[0].value, "");
        assert_eq!(
            stored.review.outcomes[2].description,
            "<a>{{ $json.value }}"
        );
        config["review"]["details"][0]["value"] = json!("{{ $json.value }}");
        config["review"]["description"] = json!("");
        for value in [json!("é".repeat(1025)), json!("a".repeat(2049))] {
            let err = Approval(2)
                .execute(ctx(&config, vec![json!({"value":value})]))
                .await
                .unwrap_err();
            assert!(err.to_string().contains("detail 1"));
            assert!(!err.to_string().contains("aaaa"));
        }
    }

    #[test]
    fn versioned_ports_keep_keys_and_reject_invalid_contracts() {
        let mut config = json!({"approverEmail":"a@b","prompt":"Review","review":{
            "outcomes":[{"key":"send_back","label":"Send back"}]
        }});
        assert!(Approval(1).check_config(&config).is_err());
        let bindings =
            serde_json::Map::from_iter([("approverEmail".to_owned(), json!("{{ $json.email }}"))]);
        assert!(
            Approval(2)
                .check_config_with_bindings(&json!({"prompt":"Review"}), &bindings)
                .is_ok()
        );
        assert!(
            Approval(2)
                .check_config_with_bindings(
                    &json!({"prompt":"Review","timeoutSeconds":2592001}),
                    &bindings
                )
                .is_err()
        );
        assert_eq!(Approval(1).output_ports(&config), PORTS);
        for label in ["Send back", "Revise"] {
            config["review"]["outcomes"][0]["label"] = json!(label);
            assert_eq!(
                Approval(2).output_ports(&config),
                ["approved", "rejected", "send_back", "timeout"]
            );
        }
        for invalid in [
            "main",
            "error",
            "constructor",
            "prototype",
            "bad-key",
            "1foo",
            "timeout",
            "approved",
        ] {
            config["review"]["outcomes"][0]["key"] = json!(invalid);
            assert!(Approval(2).check_config(&config).is_err());
        }
    }
}
