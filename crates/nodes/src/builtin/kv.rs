use super::descriptor;
use crate::{MAIN, Node, NodeContext, NodeDescriptor, NodeError, NodeResult};
use async_trait::async_trait;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use wormation_engine::row_exists::{self, Output};
use wormation_engine::state::{
    Batch, Condition, KV_KIND, KV_MAX_TTL, KvAction, KvRequest, KvType, Operation, VALUE_LIMIT,
    valid_key, valid_name,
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
        return Err("The KV Store is shared by all runs in the current tenant".into());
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

fn set_value(c: &Value, kind: KvType, scope: Option<&Scope<'_>>) -> Result<Value, String> {
    if kind == KvType::Null {
        return Ok(Value::Null);
    }
    let raw = match (c.get("value"), kind) {
        (None, KvType::Text) => return Ok(json!("")),
        (None, _) => return Err("value: supply a value or expression".into()),
        (Some(v), _) => v,
    };
    let source = match raw.as_str() {
        Some(s)
            if !matches!(kind, KvType::Text | KvType::Date | KvType::Datetime)
                && !s.trim_start().starts_with("{{") =>
        {
            serde_json::from_str(s)
                .map_err(|_| format!("value: expected {kind:?} JSON or an expression"))?
        }
        _ => raw.clone(),
    };
    let value = if let Some(scope) = scope {
        render_bounded_value(&source, scope, VALUE_LIMIT).map_err(|e| format!("value: {e}"))?
    } else {
        source
    };
    if value.to_string().len() > VALUE_LIMIT {
        return Err("value: maximum 16 KiB".into());
    }
    if scope.is_none()
        && let Some(s) = value.as_str().filter(|s| is_template(s))
    {
        check_template(s).map_err(|e| format!("value: {e}"))?;
    } else {
        kind.check(&value)?;
    }
    Ok(value)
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
        // Existing v1 workflows can depend on .found, .value and .revision.
        "get" => KvAction::Get {
            value_only: match text(c, "getOutput", "full")? {
                "value" => true,
                "full" => false,
                _ => return Err("getOutput: choose Value only or Full result".into()),
            },
        },
        "delete" => KvAction::Delete(condition(false)?),
        "set" => {
            let value_type = KvType::parse(text(c, "valueType", "auto")?)?;
            let value = set_value(c, value_type, scope)?;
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
                value_type,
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
            {"name":"valueType","label":"Data type","type":"select","showIf":{"operation":["set"]},"options":[
                {"value":"text","label":"Text"},{"value":"number","label":"Number"},{"value":"boolean","label":"Boolean"},
                {"value":"date","label":"Date"},{"value":"datetime","label":"Date and time"},
                {"value":"object","label":"Object"},{"value":"array","label":"Array"},{"value":"null","label":"Null"},
                {"value":"auto","label":"Auto (JSON or expression)"}
            ]},
            {"name":"value","label":"Value","type":"code","expression":true,"showIf":{"operation":["set"]},"hideIf":{"valueType":["null"]}},
            {"name":"ttlSeconds","label":"Expires after (seconds)","type":"string","placeholder":"Never","showIf":{"operation":["set"]}},
            {"name":"condition","label":"Write condition","type":"select","default":"always","options":[{"value":"always","label":"Always"},{"value":"absent","label":"Only if absent (Set only)"},{"value":"revision","label":"Match revision"}],"showIf":{"operation":["set","delete"]}},
            {"name":"revision","label":"Expected revision","type":"string","expression":true,"required":true,"showIf":{"operation":["set","delete"],"condition":["revision"]}},
            {"name":"getOutput","label":"Output","type":"select","initial":"value","default":"full","showIf":{"operation":["get"]},
             "description":"Value only returns null for missing or expired keys. Full result includes the key, found flag, value, revision and expiry.",
             "options":[{"value":"value","label":"Value only"},{"value":"full","label":"Full result"}]},
            {"name":"resultField","label":"Result field","type":"string","default":"kv","showIf":{"operation":["get","set","delete"]}}
        ],"examples":[{"operation":"get","key":"orders.pageSize","getOutput":"value"},{"operation":"get","key":"orders.pageSize","getOutput":"full"},{"operation":"exists","key":"product:{{ $json.id }}","existsOutput":"filter","passWhen":"notExists"},{"operation":"set","key":"product:{{ $json.id }}","valueType":"object","value":"{{ $json }}","ttlSeconds":"3600"}],
        "outputExamples":{"get":{"kv":50},"getFull":{"kv":{"key":"orders.pageSize","found":true,"value":50,"revision":"…","expiresAt":null}},"set":{"kv":{"key":"orders.pageSize","revision":"…","expiresAt":null}},"delete":{"kv":{"key":"orders.pageSize","deleted":true}}}});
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
            "Get, check, set or delete a key per item. Manual and triggered runs share the same keys.",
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
            if !r.action.is_read() && !keys.insert(r.key.clone()) {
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
fn get_output_defaults_only_new_nodes_to_value() {
    let schema = KvStore.descriptor().config_schema;
    let output = schema["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == "getOutput")
        .unwrap();
    assert_eq!(output["initial"], "value");
    assert_eq!(output["default"], "full");
    assert_eq!(output["showIf"], json!({"operation":["get"]}));
    let mut config = json!({"key":"foo"});
    assert_eq!(
        request(&config, None).unwrap().action,
        KvAction::Get { value_only: false }
    );
    for (mode, value_only) in [("value", true), ("full", false)] {
        config["getOutput"] = json!(mode);
        assert_eq!(
            request(&config, None).unwrap().action,
            KvAction::Get { value_only }
        );
    }
    for invalid in [
        json!("unknown"),
        json!("{{ $json.mode }}"),
        json!(true),
        Value::Null,
    ] {
        config["getOutput"] = invalid;
        assert!(
            KvStore
                .check_config(&config)
                .unwrap_err()
                .contains("getOutput")
        );
    }
    config["value"] = json!(5);
    for operation in ["exists", "set", "delete"] {
        config["operation"] = json!(operation);
        assert!(KvStore.check_config(&config).is_ok());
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
fn set_respects_explicit_types_and_legacy_json() {
    let item = json!({"price":3,"text":"3"});
    let scope = Scope::bare("", &item).item(&item, &[], 0);
    for (kind, input, expected) in [
        ("text", "bar", json!("bar")),
        ("text", "00123", json!("00123")),
        ("text", "", json!("")),
        ("text", "false", json!("false")),
        ("number", "0", json!(0)),
        ("boolean", "false", json!(false)),
        ("number", "{{ $json.price }}", json!(3)),
        ("object", "{}", json!({})),
        ("array", "[]", json!([])),
        ("null", "ignored", Value::Null),
        ("date", "2028-02-29", json!("2028-02-29")),
        (
            "datetime",
            "2028-02-29T10:00:00",
            json!("2028-02-29T10:00:00"),
        ),
        (
            "text",
            r#"{{ ("{{ $json.price }}") }}"#,
            json!("{{ $json.price }}"),
        ),
        ("auto", "50", json!(50)),
        ("auto", r#""bar""#, json!("bar")),
    ] {
        let config = json!({"operation":"set","key":"foo","valueType":kind,"value":input});
        assert!(KvStore.check_config(&config).is_ok());
        let KvAction::Set { value, .. } = request(&config, Some(&scope)).unwrap().action else {
            panic!()
        };
        assert_eq!(value, expected);
    }
    let mismatch =
        json!({"operation":"set","key":"foo","valueType":"number","value":"{{ $json.text }}"});
    assert!(
        request(&mismatch, Some(&scope))
            .unwrap_err()
            .contains("expected Number, received Text")
    );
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
