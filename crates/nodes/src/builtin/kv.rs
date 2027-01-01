use super::descriptor;
use crate::{MAIN, Node, NodeContext, NodeDescriptor, NodeError, NodeResult};
use async_trait::async_trait;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use wormation_engine::row_exists::{self, Output};
use wormation_engine::state::{
    Batch, Condition, KV_KIND, KV_MAX_TTL, KvAction, KvRequest, Operation, VALUE_LIMIT, valid_key,
    valid_name,
};
use wormation_expr::{
    Scope, check_template, is_template, render_bounded_value, render_scalar_text,
};

pub struct KvStore;

fn text<'a>(c: &'a Value, name: &str, default: &'a str) -> Result<&'a str, String> {
    c.get(name).map_or(Ok(default), |v| {
        v.as_str().ok_or_else(|| format!("{name}: expected text"))
    })
}

fn result_field(c: &Value) -> Result<&str, String> {
    let field = text(c, "resultField", "kv")?;
    if !valid_name(field) {
        return Err("Choose a literal result field".into());
    }
    Ok(field)
}

fn resolve(c: &Value, field: &str, scope: Option<&Scope<'_>>) -> Result<String, String> {
    let s = text(c, field, "")?;
    if s.is_empty() {
        return Err(format!("{field}: required"));
    }
    if let Some(scope) = scope {
        render_scalar_text(s, scope).map_err(|e| format!("{field}: {e}"))
    } else {
        check_template(s).map_err(|e| format!("{field}: {e}"))?;
        Ok(s.into())
    }
}

fn key(c: &Value, scope: Option<&Scope<'_>>) -> Result<String, String> {
    if ["tenant", "tenantId", "tenant_id", "mode", "manual", "live"]
        .iter()
        .any(|field| c.get(field).is_some())
    {
        return Err("The run determines the KV Store tenant and Test or Live mode".into());
    }
    let key = resolve(c, "key", scope)?;
    if !(valid_key(&key) || scope.is_none() && is_template(&key)) {
        return Err(
            "key: use 1–255 letters, digits, underscores or . : / - after the first character"
                .into(),
        );
    }
    Ok(key)
}

fn request(c: &Value, scope: Option<&Scope<'_>>) -> Result<KvRequest, String> {
    let key = key(c, scope)?;
    let condition = |set: bool| match text(c, "condition", "always")? {
        "always" => Ok(Condition::Always),
        "absent" if set => Ok(Condition::Absent),
        "revision" => Ok(Condition::Revision(resolve(c, "revision", scope)?)),
        _ => Err("condition: choose a valid write condition".to_string()),
    };
    let action = match text(c, "operation", "get")? {
        "get" => KvAction::Get,
        "delete" => KvAction::Delete(condition(false)?),
        "set" => {
            let raw = c
                .get("value")
                .ok_or("value: supply JSON or an expression")?;
            let source = match raw.as_str() {
                Some(s) if !s.trim_start().starts_with("{{") => {
                    serde_json::from_str(s).map_err(|_| "value: expected JSON or an expression")?
                }
                _ => raw.clone(),
            };
            let value = if let Some(scope) = scope {
                render_bounded_value(&source, scope, VALUE_LIMIT)
                    .map_err(|e| format!("value: {e}"))?
            } else {
                source
            };
            if value.to_string().len() > VALUE_LIMIT {
                return Err("value: maximum 16 KiB".into());
            }
            let ttl = match c.get("ttlSeconds") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) if s.is_empty() => None,
                Some(v) => Some(
                    v.as_u64()
                        .and_then(|n| u32::try_from(n).ok())
                        .or_else(|| v.as_str()?.parse().ok())
                        .filter(|s| (1..=KV_MAX_TTL).contains(s))
                        .ok_or("ttlSeconds: enter 1–31536000 seconds")?,
                ),
            };
            KvAction::Set {
                value,
                ttl,
                preserve_expiry: false,
                condition: condition(true)?,
            }
        }
        _ => return Err("operation: choose Get, Key Exists, Set or Delete".into()),
    };
    Ok(KvRequest { key, action })
}

#[async_trait]
impl Node for KvStore {
    fn descriptor(&self) -> NodeDescriptor {
        let mut schema = json!({"fields":[
            {"name":"operation","label":"Operation","type":"select","default":"get","options":[{"value":"get","label":"Get"},{"value":"exists","label":"Key Exists"},{"value":"set","label":"Set"},{"value":"delete","label":"Delete"}]},
            {"name":"key","label":"Key","type":"string","expression":true,"required":true,"placeholder":"product:{{ $json.id }}"},
            {"name":"value","label":"JSON value or expression","type":"code","expression":true,"required":true,"showIf":{"operation":["set"]}},
            {"name":"ttlSeconds","label":"Expires after (seconds)","type":"string","placeholder":"Never","showIf":{"operation":["set"]}},
            {"name":"condition","label":"Write condition","type":"select","default":"always","options":[{"value":"always","label":"Always"},{"value":"absent","label":"Only if absent (Set only)"},{"value":"revision","label":"Match revision"}],"showIf":{"operation":["set","delete"]}},
            {"name":"revision","label":"Expected revision","type":"string","expression":true,"required":true,"showIf":{"operation":["set","delete"],"condition":["revision"]}},
            {"name":"resultField","label":"Result field","type":"string","default":"kv","showIf":{"operation":["get","set","delete"]}}
        ],"examples":[{"operation":"get","key":"orders.pageSize"},{"operation":"exists","key":"product:{{ $json.id }}","existsOutput":"filter","passWhen":"notExists"},{"operation":"set","key":"product:{{ $json.id }}","value":"{{ $json }}","ttlSeconds":"3600"}],
        "outputExamples":{"get":{"kv":{"key":"orders.pageSize","found":true,"value":50,"revision":"…","expiresAt":null}},"set":{"kv":{"key":"orders.pageSize","revision":"…","expiresAt":null}},"delete":{"kv":{"key":"orders.pageSize","deleted":true}}}});
        let fields = schema["fields"].as_array_mut().expect("static fields");
        fields.splice(
            2..2,
            row_exists::fields_with_labels("Key exists", "Key does not exist"),
        );
        for field in fields {
            field["runtimeExpression"] = json!(false);
        }
        let mut node = descriptor(
            KV_KIND,
            "KV Store",
            "Data",
            "Get, check, set or delete a shared key per item. Tests use separate values.",
            "braces",
            schema,
        );
        node.dynamic_outputs = true;
        node
    }
    fn output_ports(&self, config: &Value) -> Vec<String> {
        if config["operation"] == "exists" {
            Output::ports(config)
        } else {
            vec![MAIN.into()]
        }
    }
    fn check_config(&self, c: &Value) -> Result<(), String> {
        if c["operation"] == "exists" {
            Output::parse(c)?;
            return key(c, None).map(drop);
        }
        result_field(c)?;
        request(c, None).map(drop)
    }
    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let items = ctx.take_main();
        if items.is_empty() {
            return Ok(NodeResult::main(items));
        }
        if items.len() > 100 {
            return Err(NodeError::Config(
                "KV Store accepts up to 100 items. Split the input into batches.".into(),
            ));
        }
        if let Some(i) = items.iter().position(|item| !item.is_object()) {
            return Err(NodeError::Config(format!(
                "item {}: KV Store expects a JSON object",
                i + 1
            )));
        }
        if ctx.config["operation"] == "exists" {
            let output = Output::parse(ctx.config).map_err(NodeError::Config)?;
            let scope = ctx.scope();
            let keys = items
                .iter()
                .enumerate()
                .map(|(i, item)| {
                    key(ctx.config, Some(&scope.item(item, &items, i)))
                        .map_err(|e| NodeError::Config(format!("item {}: {e}", i + 1)))
                })
                .collect::<Result<_, _>>()?;
            return Ok(NodeResult::State(Batch {
                name: String::new(),
                field: String::new(),
                operation: Operation::KvExists { keys, output },
                items,
            }));
        }
        let field = result_field(ctx.config).map_err(NodeError::Config)?;
        let mut keys = BTreeSet::new();
        let mut requests = Vec::with_capacity(items.len());
        for (i, item) in items.iter().enumerate() {
            let invalid = |e: String| NodeError::Config(format!("item {}: {e}", i + 1));
            let r =
                request(ctx.config, Some(&ctx.scope().item(item, &items, i))).map_err(invalid)?;
            if r.action != KvAction::Get && !keys.insert(r.key.clone()) {
                return Err(invalid("Repeated write key in this batch".into()));
            }
            requests.push(r);
        }
        Ok(NodeResult::State(Batch {
            name: String::new(),
            field: field.into(),
            operation: Operation::Kv(requests),
            items,
        }))
    }
}

#[test]
fn key_exists_uses_literal_routing_and_ignores_result_fields() {
    let mut config = json!({"operation":"exists","key":"product:{{ $json.id }}","resultField":""});
    assert!(KvStore.check_config(&config).is_ok());
    assert_eq!(KvStore.output_ports(&config), ["true", "false"]);
    config["existsOutput"] = json!("filter");
    assert_eq!(KvStore.output_ports(&config), [MAIN]);
    config["passWhen"] = json!("notExists");
    assert!(KvStore.check_config(&config).is_ok());
    config["passWhen"] = json!("unknown");
    assert!(KvStore.check_config(&config).is_err());
    config["passWhen"] = json!("exists");
    config["key"] = json!("");
    assert!(KvStore.check_config(&config).is_err());
}

#[test]
fn typed_writes_and_ttl_validation() {
    let item = json!({"id":123,"enabled":false});
    let scope = Scope::bare("", &item).item(&item, &[], 0);
    let mut c = json!({"key":"product:{{ $json.id }}","value":"{{ $json.enabled }}","operation":"set","ttlSeconds":"60"});
    let r = request(&c, Some(&scope)).unwrap();
    assert_eq!(r.key, "product:123");
    assert!(matches!(
        r.action,
        KvAction::Set {
            value: Value::Bool(false),
            ttl: Some(60),
            ..
        }
    ));
    c["ttlSeconds"] = json!(0);
    assert!(KvStore.check_config(&c).is_err());
    for field in ["tenantId", "live", "mode"] {
        let config = json!({"key":"orders.pageSize", (field):true});
        assert!(KvStore.check_config(&config).is_err());
    }
}
