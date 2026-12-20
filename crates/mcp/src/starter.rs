//! Build a draft template from the installed form. No guest execution or
//! credential lookup. Only declared choices are copied from request inputs.
use serde_json::{Value, json};
use wormation_nodes::Node;

fn visible(field: &Value, values: &Value) -> bool {
    if field["type"] == "hidden" {
        return false;
    }
    let Some(conditions) = field["showIf"].as_object() else {
        return true;
    };
    let matches = |key: &str, options: &Value| {
        let value = &values[key];
        let text = match value {
            Value::Null => String::new(),
            Value::String(s) => s.clone(),
            v => v.to_string(),
        };
        options
            .as_array()
            .is_some_and(|choices| choices.iter().any(|c| c == &text || c == value))
    };
    if let Some(key) = conditions.get("field").and_then(Value::as_str) {
        return matches(key, &field["showIf"]["values"]);
    }
    conditions
        .iter()
        .all(|(key, options)| matches(key, options))
}

fn defaults(fields: &[Value], provided: Option<&Value>) -> Value {
    let mut values = json!({});
    for field in fields {
        let Some(key) = field["name"].as_str() else {
            continue;
        };
        let choice = provided.and_then(|p| p.get(key)).filter(|value| {
            (field["type"] == "boolean" && value.is_boolean())
                || field["options"].as_array().is_some_and(|opts| {
                    opts.iter()
                        .any(|o| o["value"] == **value && o["disabled"] != true)
                })
        });
        if let Some(value) = choice
            .or_else(|| field.get("initial").filter(|v| !v.is_null()))
            .or_else(|| field.get("default"))
        {
            values[key] = value.clone();
        }
    }
    values
}

pub fn build(node: &dyn Node, provided: Option<&Value>) -> Value {
    let mut descriptor = node.descriptor();
    if let Some(config) = provided {
        wormation_plugin_host::choices::filter(&mut descriptor.config_schema, config);
    }
    let fields = descriptor.config_schema["fields"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let values = defaults(fields, provided);
    let mut config = json!({});
    let mut review = Vec::new();
    for field in fields.iter().filter(|f| visible(f, &values)) {
        let Some(key) = field["name"].as_str() else {
            continue;
        };
        if values[key].is_null() || values[key] == "" {
            review.push(key);
        }
        if !values[key].is_null() {
            config[key] = values[key].clone();
        }
    }
    let mut credentials = Vec::new();
    for binding in node.credential_fields(&config) {
        let types = if binding.types.is_empty() {
            descriptor.plugin_types()
        } else {
            binding.types.to_vec()
        };
        credentials.push(json!({"field":binding.field,"types":types,"required":binding.required}));
        config.as_object_mut().unwrap().remove(binding.field);
        if binding.required {
            config[binding.field] = json!(wormation_db::Uuid::nil());
        }
    }
    let inputs = node.input_ports(&config);
    let outputs = node.output_ports(&config);
    json!({
        "source":"descriptor","tested":false,
        "instructions":"Review blank fields and defaults. Replace nil UUIDs with approved credential IDs. Pass declared select or boolean choices in describe_node_type.config to update the template. Verify ports with your final config and validate before saving.",
        "review_fields":review,"credentials":credentials,"inputs":inputs,"outputs":outputs,
        "operation":{"op":"add_node","id":"integration1","type":descriptor.kind,"config":config}
    })
}

#[test]
fn narrow_operations_before_copying_a_starter_choice() {
    let mut schema = json!({"fields":[
        {"name":"resource","options":[{"value":"issues"},{"value":"pulls"}]},
        {"name":"operation","dependsOn":"resource","default":"close",
         "options":[{"value":"close","parents":["issues"]},{"value":"merge","parents":["pulls"]}]}
    ]});
    let provided = json!({"resource":"pulls","operation":"close"});
    wormation_plugin_host::choices::filter(&mut schema, &provided);
    let fields = schema["fields"].as_array().unwrap();
    assert_eq!(
        defaults(fields, Some(&provided)),
        json!({"resource":"pulls"})
    );
    assert_eq!(
        fields[1]["options"],
        json!([{"value":"merge","parents":["pulls"]}])
    );
}

#[test]
fn choices_drive_visible_defaults_without_echoing_data() {
    let fields = json!([
        {"name":"operation","default":"product.list","options":[{"value":"product.list"},{"value":"order.get"}]},
        {"name":"returnAll","type":"boolean","default":false},
        {"name":"limit","initial":20,"default":10,"showIf":{"operation":["product.list"],"returnAll":["true"]}},
        {"name":"id","showIf":{"field":"operation","values":["order.get"]}}
    ]);
    let values = defaults(
        fields.as_array().unwrap(),
        Some(&json!({"returnAll":true,"id":"private"})),
    );
    assert!(visible(&fields[2], &values));
    assert_eq!(values["limit"], 20);
    assert!(values["id"].is_null());
    let order = defaults(
        fields.as_array().unwrap(),
        Some(&json!({"operation":"order.get"})),
    );
    assert!(visible(&fields[3], &order));
    assert!(!visible(&fields[2], &order));
}
