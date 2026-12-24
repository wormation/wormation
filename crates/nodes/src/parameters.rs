//! Whole-node runtime bindings. Native per-item templates remain inside each node.

use serde_json::{Map, Value, json};
use wormation_expr::{check_syntax, is_template, map_templates, render, value_size};
use wormation_triggers::subflow::EXECUTE_KIND;

use crate::{MAIN, Node, NodeContext, NodeDescriptor, NodeError, NodeResult, PortItems};

const BINDINGS: &str = "$expressions";
const MAX_SOURCE_BYTES: usize = 16_384;
const MAX_BOUND_BYTES: usize = 1024 * 1024;
const MAX_BINDINGS: usize = 64;

fn database(kind: &str) -> bool {
    matches!(
        kind,
        "integration.postgres"
            | "integration.mysql"
            | "integration.mariadb"
            | "integration.mssql"
            | "integration.oracle"
    )
}

fn runtime_type(descriptor: &NodeDescriptor, field: &Value) -> Option<&'static str> {
    let name = field["name"].as_str()?;
    let kind = descriptor.kind.as_ref();
    if descriptor.trigger
        || name == BINDINGS
        || field["runtimeExpression"] == false
        || descriptor
            .credentials
            .iter()
            .any(|entry| entry.field == name)
        || field["expression"] == true
        || matches!(
            (kind, name),
            (
                "core.http",
                "authMode" | "batching" | "batchSize" | "batchPauseMs" | "batchConcurrency"
            ) | ("core.merge", "mode" | "inputCount")
                | ("core.switch", "fallback")
                | ("core.deduplicate", "scope")
                | ("core.code", "source")
                | ("ai.classify", "categories")
                | ("ai.yesNo" | "ai.decide", _)
                | ("ai.agent", "tools")
                | (
                    EXECUTE_KIND,
                    "mode" | "batchSize" | "batchFailure" | "collectResults"
                )
        )
        || (database(kind) && matches!(name, "operation" | "pagination" | "sql"))
    {
        return None;
    }
    match field["type"].as_str()? {
        "string" | "text" | "aiModel" => Some("string"),
        "number" => Some("number"),
        "boolean" => Some("boolean"),
        "select" => Some("select"),
        "keyValue" | "assignments" | "fakerFields" => Some("array"),
        "conditions" => Some("object"),
        "code" => Some("json"),
        _ => None,
    }
}

// These fields are edited by the database picker and query builder rather
// than by separate schema-generated controls.
fn database_fields() -> Value {
    json!([
        {"name": "namespace", "runtimeType": "string"},
        {"name": "relation", "runtimeType": "string"},
        {"name": "table", "runtimeType": "string"},
        {"name": "columns", "runtimeType": "array"},
        {"name": "filters", "runtimeType": "array"},
        {"name": "filterMatch", "runtimeType": "select", "options": [{"value": "all"}, {"value": "any"}]},
        {"name": "sort", "runtimeType": "array"},
        {"name": "limit", "runtimeType": "number"},
        {"name": "uniqueSort", "runtimeType": "boolean"}
    ])
}

pub(super) fn describe(mut descriptor: NodeDescriptor) -> NodeDescriptor {
    let parameters: Vec<_> = descriptor.config_schema["fields"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|field| runtime_type(&descriptor, field))
        .collect();
    if let Some(fields) = descriptor
        .config_schema
        .get_mut("fields")
        .and_then(Value::as_array_mut)
    {
        for (field, kind) in fields.iter_mut().zip(parameters) {
            if let Some(kind) = kind {
                field["runtimeType"] = json!(kind);
            } else if let Some(field) = field.as_object_mut() {
                field.remove("runtimeType");
            }
        }
    }
    if database(&descriptor.kind) {
        descriptor.config_schema["runtimeParameters"] = database_fields();
    } else if let Some(schema) = descriptor.config_schema.as_object_mut() {
        schema.remove("runtimeParameters");
    }
    descriptor
}

fn bindings(config: &Value) -> Result<Option<&Map<String, Value>>, String> {
    let Some(value) = config.get(BINDINGS) else {
        return Ok(None);
    };
    let map = value
        .as_object()
        .ok_or_else(|| format!("`{BINDINGS}` must be an object"))?;
    if map.len() > MAX_BINDINGS {
        return Err(format!(
            "a node supports at most {MAX_BINDINGS} runtime expressions"
        ));
    }
    Ok(Some(map))
}

fn field<'a>(descriptor: &'a NodeDescriptor, name: &str) -> Result<&'a Value, String> {
    ["fields", "runtimeParameters"]
        .into_iter()
        .filter_map(|key| descriptor.config_schema[key].as_array())
        .flatten()
        .find(|field| field["name"] == name && field["runtimeType"].is_string())
        .ok_or_else(|| format!("parameter `{name}` does not accept a runtime expression"))
}

fn source<'a>(name: &str, value: &'a Value) -> Result<&'a str, String> {
    value
        .as_str()
        .filter(|text| text.len() <= MAX_SOURCE_BYTES && is_template(text))
        .ok_or_else(|| {
            format!("parameter `{name}` needs a {{{{ … }}}} expression of at most 16 KiB")
        })
}

pub(super) fn validate(node: &dyn Node, config: &Value) -> Result<(), String> {
    let Some(bindings) = bindings(config)? else {
        return node.check_config(config);
    };
    if bindings.is_empty() {
        return node.check_config(config);
    }
    let descriptor = describe(node.descriptor());
    if descriptor.kind == EXECUTE_KIND && config["mode"] == wormation_triggers::subflow::BATCH_MODE
    {
        return Err("serial batches do not accept runtime expressions".into());
    }
    for (name, value) in bindings {
        field(&descriptor, name)?;
        let mut syntax = Ok(());
        let mut count = 0;
        map_templates(source(name, value)?, |body| {
            count += 1;
            if syntax.is_ok() {
                syntax = check_syntax(body);
            }
            String::new()
        })
        .map_err(|error| format!("parameter `{name}`: {error}"))?;
        syntax.map_err(|error| format!("parameter `{name}`: {error}"))?;
        if count > 128 {
            return Err(format!("parameter `{name}` has more than 128 placeholders"));
        }
    }
    // The configuration may have no static equivalent for a required field.
    // Validate the resolved configuration before executing the node.
    node.check_config_with_bindings(config, bindings)
}

fn validate_type(name: &str, spec: &Value, value: &Value) -> Result<(), NodeError> {
    let ty = spec["runtimeType"].as_str().unwrap_or_default();
    let valid = match ty {
        "string" => value.is_string(),
        "number" => value.is_number(),
        "boolean" => value.is_boolean(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        "json" => true,
        "select" => spec["options"]
            .as_array()
            .is_some_and(|options| options.iter().any(|option| option["value"] == *value)),
        _ => false,
    };
    if valid {
        Ok(())
    } else {
        let expected = match ty {
            "select" => "an allowed option".into(),
            "array" | "object" => format!("an {ty}"),
            _ => format!("a {ty}"),
        };
        Err(NodeError::Config(format!(
            "parameter `{name}` must return {expected}"
        )))
    }
}

fn protect_template_literals(value: &mut Value) {
    match value {
        Value::String(text) if is_template(text) => {
            *value = Value::String(format!("{{{{ ({value}) }}}}"));
        }
        Value::Array(values) => values.iter_mut().for_each(protect_template_literals),
        Value::Object(values) => values.values_mut().for_each(protect_template_literals),
        _ => {}
    }
}

fn protect_condition_operands(group: &mut Value) {
    if let Some(entries) = group.get_mut("conditions").and_then(Value::as_array_mut) {
        for entry in entries {
            protect_condition_operands(entry);
            for key in ["left", "right"] {
                if let Some(value) = entry.get_mut(key) {
                    protect_template_literals(value);
                }
            }
        }
    }
}

// An existing node may apply per-item templates to parts of its config.
// A whole-parameter result supplies literal data to those same fields.
fn protect_bound_result(kind: &str, name: &str, spec: &Value, value: &mut Value) {
    if (kind == crate::SHELL_KIND && name == "cwd")
        || (kind == "core.http" && name == "pathSegments")
    {
        protect_template_literals(value);
        return;
    }
    let rows = match (kind, name) {
        ("core.if" | "core.filter", "conditions") => {
            protect_condition_operands(value);
            return;
        }
        ("core.http", "headers" | "query" | "bodyFields") | ("core.respond", "headers") => value
            .as_array_mut()
            .map(|rows| (rows, &["name", "value"][..])),
        (_, "query") if spec["templateKeyValues"] == true => value
            .as_array_mut()
            .map(|rows| (rows, &["name", "value"][..])),
        ("core.set", "assignments") | (crate::SHELL_KIND, "env") => {
            value.as_array_mut().map(|rows| (rows, &["value"][..]))
        }
        (_, "filters") if database(kind) => value.as_array_mut().map(|rows| (rows, &["value"][..])),
        _ => None,
    };
    if let Some((rows, keys)) = rows {
        for row in rows {
            for key in keys {
                if let Some(value) = row.get_mut(key) {
                    protect_template_literals(value);
                }
            }
        }
    }
}

pub fn parameter_input_port(inputs: &PortItems) -> &str {
    if inputs.get(MAIN).is_some_and(|items| !items.is_empty()) {
        return MAIN;
    }
    inputs
        .iter()
        .find(|(_, items)| !items.is_empty())
        .map_or(MAIN, |(port, _)| port.as_str())
}

pub fn has_parameter_expressions(config: &Value) -> bool {
    config.get(BINDINGS).is_some()
}

pub async fn execute_with_parameters(
    node: &dyn Node,
    context: NodeContext<'_>,
) -> Result<NodeResult, NodeError> {
    let Some(bindings) = bindings(context.config).map_err(NodeError::Config)? else {
        return node.execute(context).await;
    };
    let descriptor = describe(node.descriptor());
    let mut resolved = context.config.as_object().cloned().unwrap_or_default();
    resolved.remove(BINDINGS);
    let items = context.inputs.get(parameter_input_port(&context.inputs));
    let items = items.map_or(&[][..], Vec::as_slice);
    let empty = json!({});
    let scope = context
        .scope()
        .item(items.first().unwrap_or(&empty), items, 0);
    let mut bytes = 0;
    for (name, value) in bindings {
        let spec = field(&descriptor, name).map_err(NodeError::Config)?;
        let source = source(name, value).map_err(NodeError::Config)?;
        let mut result = render(source, &scope)
            .map_err(|error| NodeError::Config(format!("parameter `{name}`: {error}")))?;
        validate_type(name, spec, &result)?;
        value_size(&result)
            .map_err(|error| NodeError::Config(format!("parameter `{name}`: {error}")))?;
        protect_bound_result(&descriptor.kind, name, spec, &mut result);
        bytes += value_size(&result)
            .map_err(|error| NodeError::Config(format!("parameter `{name}`: {error}")))?;
        if bytes > MAX_BOUND_BYTES {
            return Err(NodeError::Config(
                "resolved runtime parameters exceed 1 MiB".into(),
            ));
        }
        resolved.insert(name.clone(), result);
    }
    let resolved = Value::Object(resolved);
    if node.input_ports(context.config) != node.input_ports(&resolved)
        || node.output_ports(context.config) != node.output_ports(&resolved)
    {
        return Err(NodeError::Config(
            "runtime expressions cannot change node ports".into(),
        ));
    }
    let old_credentials = node.credential_fields(context.config);
    let new_credentials = node.credential_fields(&resolved);
    let unchanged = old_credentials
        .iter()
        .zip(new_credentials)
        .all(|(old, new)| {
            old.field == new.field
                && old.types == new.types
                && old.required == new.required
                && context.config.get(old.field) == resolved.get(new.field)
        });
    let references = |config| {
        node.additional_credentials(config).map(|refs| {
            refs.into_iter()
                .map(|reference| (reference.id, reference.allowed_types))
                .collect::<Vec<_>>()
        })
    };
    if old_credentials.len() != new_credentials.len()
        || !unchanged
        || references(context.config).map_err(NodeError::Config)?
            != references(&resolved).map_err(NodeError::Config)?
    {
        return Err(NodeError::Config(
            "runtime expressions cannot change credential selection".into(),
        ));
    }
    node.check_config(&resolved).map_err(NodeError::Config)?;
    node.execute(NodeContext {
        config: &resolved,
        ..context
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Registry,
        builtin::test_support::{ctx, port},
    };

    #[tokio::test]
    async fn resolves_native_values_and_validates_node_rules() {
        let registry = Registry::with_builtins(&Default::default());
        let faker = registry.get("core.faker").unwrap();
        let config = json!({
            "mode": "generate", "count": 9,
            "$expressions": {
                "mode": "{{ $json.mode }}", "count": "{{ $json.count }}", "fields": "{{ $json.fields }}"
            }
        });
        validate(faker.as_ref(), &config).unwrap();
        let input = |mode: Value, count: Value| {
            vec![json!({"mode": mode, "count": count, "fields": [
                {"name": "status", "generator": "choice", "options": ["paid"]}
            ]})]
        };
        let output = execute_with_parameters(
            faker.as_ref(),
            ctx(&config, input(json!("generate"), json!(2))),
        )
        .await
        .unwrap();
        assert_eq!(
            port(output, MAIN),
            [json!({"status": "paid"}), json!({"status": "paid"})]
        );
        for (mode, count, expected) in [
            (json!("other"), json!(2), "allowed option"),
            (json!("generate"), json!("2"), "a number"),
            (json!("generate"), json!(10_001), "1 to 10000"),
        ] {
            let error = execute_with_parameters(faker.as_ref(), ctx(&config, input(mode, count)))
                .await
                .unwrap_err();
            assert!(error.to_string().contains(expected), "{error}");
        }
    }

    #[tokio::test]
    async fn whole_parameter_results_are_not_interpreted_as_item_templates() {
        let registry = Registry::with_builtins(&Default::default());
        let set = registry.get("core.set").unwrap();
        let config = json!({
            "keepOnlySet": true, "$expressions": {"assignments": "{{ $json.fields }}"}
        });
        let input = vec![json!({
            "fields": [{"name": "greeting", "value": "literal {{ $json.name }}"}], "name": "Ada"
        })];
        let output = execute_with_parameters(set.as_ref(), ctx(&config, input))
            .await
            .unwrap();
        assert_eq!(
            port(output, MAIN),
            [json!({"greeting": "literal {{ $json.name }}"})]
        );
    }

    #[test]
    fn setup_and_existing_per_item_fields_are_not_runtime_bindings() {
        let registry = Registry::with_builtins(&Default::default());
        for (kind, name) in [
            ("core.http", "credential"),
            ("core.http", "authMode"),
            ("core.http", "url"),
            ("core.merge", "inputCount"),
            ("core.switch", "rules"),
            ("trigger.cron", "schedule"),
            (EXECUTE_KIND, "mode"),
        ] {
            let node = registry.get(kind).unwrap();
            let config = json!({"$expressions": { name: "{{ $json.value }}" }});
            assert!(validate(node.as_ref(), &config).unwrap_err().contains(name));
        }
        let execute = registry.get(EXECUTE_KIND).unwrap();
        let batched = json!({
            "mode": wormation_triggers::subflow::BATCH_MODE,
            "$expressions": {"wait": "{{ false }}"}
        });
        assert!(validate(execute.as_ref(), &batched).is_err());
        let limit = registry.get("core.limit").unwrap();
        assert!(
            validate(
                limit.as_ref(),
                &json!({"$expressions": {"count": "{{ 1+ }}"}})
            )
            .is_err()
        );
    }
}
