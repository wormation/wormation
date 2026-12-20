//! Local descriptor choices. This module never executes a guest or resolves credentials.
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) const REQUIREMENT: &str = "dependent-choices";

fn fields(schema: &Value) -> &[Value] {
    schema["fields"].as_array().map_or(&[], Vec::as_slice)
}

fn options(field: &Value) -> &[Value] {
    field["options"].as_array().map_or(&[], Vec::as_slice)
}

fn literal(field: &Value) -> bool {
    field["type"] == "select" && field["runtimeExpression"] == false && field["expression"] != true
}

fn permits(option: &Value, parent: &Value) -> bool {
    option["parents"]
        .as_array()
        .is_some_and(|values| values.contains(parent))
}

/// Require a preceding parent. This also rules out direct and indirect
/// cycles without recursively traversing an untrusted descriptor.
pub(crate) fn validate(schema: &Value) -> Result<bool> {
    let fields = fields(schema);
    let mut dependent = false;
    for (index, field) in fields.iter().enumerate() {
        let parent = if let Some(key) = field.get("dependsOn") {
            dependent = true;
            let parent = fields[..index]
                .iter()
                .find(|f| f["name"] == *key)
                .context("dependsOn needs a preceding parent")?;
            ensure!(
                literal(field) && literal(parent),
                "dependent selectors must be literal selects"
            );
            Some(parent)
        } else {
            None
        };
        let selector = parent.is_some()
            || fields
                .iter()
                .any(|f| f.get("dependsOn") == Some(&field["name"]));
        if !selector && field.get("searchable").is_none() {
            ensure!(
                !options(field).iter().any(|o| o.get("parents").is_some()),
                "parents requires dependsOn"
            );
            continue;
        }
        ensure!(
            field["type"] == "select"
                && field.get("searchable").is_none_or(Value::is_boolean)
                && !options(field).is_empty(),
            "expected select with choices"
        );
        let mut unique = BTreeSet::new();
        for option in options(field) {
            let value = option["value"].as_str().context("missing option value")?;
            ensure!(
                unique.insert(value)
                    && option["label"]
                        .as_str()
                        .is_some_and(|s| !s.trim().is_empty())
                    && option.get("disabled").is_none_or(Value::is_boolean),
                "invalid or duplicate choice"
            );
            ensure!(
                option
                    .get("aliases")
                    .is_none_or(|a| a.as_array().is_some_and(|list| list.len() <= 8
                        && list.iter().all(|s| s
                            .as_str()
                            .is_some_and(|s| !s.trim().is_empty() && s.len() <= 64)))),
                "expected up to eight short search aliases"
            );
            if let Some(parent) = parent {
                ensure!(
                    option["parents"]
                        .as_array()
                        .is_some_and(|keys| !keys.is_empty()
                            && keys
                                .iter()
                                .all(|k| options(parent).iter().any(|o| o["value"] == *k))),
                    "invalid parent choice"
                );
            } else {
                ensure!(
                    option.get("parents").is_none(),
                    "parents requires dependsOn"
                );
            }
        }
        for key in ["default", "initial"] {
            if let Some(value) = field.get(key).or_else(|| field.get("default")) {
                ensure!(
                    options(field).iter().any(|o| o["value"] == *value
                        && o["disabled"] != true
                        && parent.is_none_or(|p| permits(o, p.get(key).unwrap_or(&p["default"])))),
                    "incompatible select {key}"
                );
            }
        }
    }
    if dependent {
        // A visibility condition may point back to a dependent child.
        let mut dependencies = BTreeMap::new();
        for field in fields {
            let name = field["name"].as_str().context("missing field name")?;
            let mut refs: Vec<_> = field["dependsOn"].as_str().into_iter().collect();
            if let Some(key) = field["showIf"]["field"].as_str() {
                refs.push(key);
            } else if let Some(map) = field["showIf"].as_object() {
                refs.extend(map.keys().map(String::as_str));
            }
            ensure!(
                dependencies.insert(name, refs).is_none(),
                "duplicate field in dependent form"
            );
        }
        let mut resolved = BTreeSet::new();
        while !dependencies.is_empty() {
            let before = dependencies.len();
            dependencies.retain(|name, refs| {
                if refs.iter().all(|key| resolved.contains(key)) {
                    resolved.insert(*name);
                    return false;
                }
                true
            });
            ensure!(
                dependencies.len() < before,
                "unknown field or cycle in dependent form"
            );
        }
    }
    Ok(dependent)
}

fn selected<'a>(fields: &'a [Value], config: &'a Value, key: &str) -> &'a Value {
    config
        .get(key)
        .or_else(|| fields.iter().find(|f| f["name"] == key)?.get("default"))
        .unwrap_or(&Value::Null)
}

pub(crate) fn check(schema: &Value, config: &Value) -> Result<(), String> {
    let fields = fields(schema);
    for field in fields {
        let Some(key) = field["dependsOn"].as_str() else {
            continue;
        };
        let name = field["name"]
            .as_str()
            .ok_or("missing dependent field name")?;
        let parent = fields
            .iter()
            .find(|f| f["name"] == key)
            .ok_or("unknown parent")?;
        let resource = selected(fields, config, key);
        let choice = selected(fields, config, name);
        if config["$expressions"].get(key).is_some()
            || config["$expressions"].get(name).is_some()
            || !options(parent)
                .iter()
                .any(|o| o["disabled"] != true && o["value"] == *resource)
            || !options(field)
                .iter()
                .any(|o| o["disabled"] != true && o["value"] == *choice && permits(o, resource))
        {
            return Err(format!("choose a valid {name} for {key}"));
        }
    }
    Ok(())
}

/// Narrow a copy for configuration-aware discovery. A missing parent
/// leaves all options and their parent metadata available for discovery.
pub fn filter(schema: &mut Value, config: &Value) {
    let Some(fields) = schema.get_mut("fields").and_then(Value::as_array_mut) else {
        return;
    };
    for index in 0..fields.len() {
        let (previous, rest) = fields.split_at_mut(index);
        let field = &mut rest[0];
        let Some(key) = field["dependsOn"].as_str() else {
            continue;
        };
        let parent = selected(previous, config, key);
        if parent.is_null() {
            continue;
        }
        if let Some(options) = field["options"].as_array_mut() {
            options.retain(|o| permits(o, parent));
        }
        for key in ["initial", "default"] {
            if let Some(value) = field.get(key)
                && !options(field).iter().any(|o| o["value"] == *value)
                && let Some(map) = field.as_object_mut()
            {
                map.remove(key);
            }
        }
    }
}

#[test]
fn validate_and_filter_without_mutating_a_saved_selection() {
    use serde_json::json;
    let mut schema = json!({"fields":[
        {"name":"resource","type":"select","runtimeExpression":false,"default":"issue",
         "options":[{"value":"issue","label":"Issues"},{"value":"pull","label":"Pull requests"}]},
        {"name":"operation","type":"select","runtimeExpression":false,"dependsOn":"resource","default":"list",
         "options":[{"value":"list","label":"List","parents":["issue"]},
                    {"value":"open","label":"Open","parents":["pull"]},
                    {"value":"","label":"None","parents":["pull"]},
                    {"value":"old","label":"Old","disabled":true,"parents":["pull"]}]}
    ]});
    assert!(validate(&schema).unwrap());
    let mut bad = schema.clone();
    bad["fields"][0]["showIf"] = json!({"field":"operation","values":["list"]});
    assert!(validate(&bad).is_err());
    let mut bad = schema.clone();
    bad["fields"][0]["initial"] = json!("pull");
    assert!(validate(&bad).is_err());
    assert!(check(&schema, &json!({})).is_ok());
    assert!(check(&schema, &json!({"resource":"pull","operation":""})).is_ok());
    for bad in [
        json!({"operation":"open"}),
        json!({"resource":"pull"}),
        json!({"resource":"pull","operation":"old"}),
        json!({"$expressions":{"resource":"{{ $json.key }}"}}),
    ] {
        assert!(check(&schema, &bad).is_err());
    }
    for key in ["operation", "other"] {
        let mut bad = schema.clone();
        bad["fields"][1]["dependsOn"] = json!(key);
        assert!(validate(&bad).is_err());
    }
    filter(&mut schema, &json!({"resource":"pull"}));
    assert_eq!(options(&schema["fields"][1]).len(), 3);
    assert!(schema["fields"][1].get("default").is_none());
}
