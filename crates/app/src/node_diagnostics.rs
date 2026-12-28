use std::collections::HashMap;

use serde_json::Value;
use wormation_db::{PgPool, Uuid, credentials};
use wormation_engine::{FlowDefinition, Node, NodeCatalog};
use wormation_nodes::Registry;

use crate::{Result, bundles::UNRESOLVED};

// Check only configured references in one tenant-scoped query. No provider
// calls, secret reads or access to the rest of the credential inventory.
pub async fn credentials_for_nodes<'a>(
    pool: &PgPool,
    tenant: Uuid,
    registry: &Registry,
    nodes: impl Iterator<Item = &'a Node>,
) -> Result<HashMap<String, String>> {
    let mut warnings = HashMap::new();
    let mut references = Vec::new();
    for node in nodes {
        match registry.node_credentials(node) {
            Ok(refs) => references.extend(refs.into_iter().map(|r| (node, r))),
            Err(error) => {
                let message = missing_label(registry, node)
                    .map(|label| format!("Select or create a credential for {label}."))
                    .unwrap_or(error);
                warnings.insert(node.id.clone(), message);
            }
        }
    }
    let ids = references.iter().map(|(_, r)| r.id).collect::<Vec<_>>();
    let kinds = credentials::kinds(pool, tenant, Some(&ids)).await?;
    for (node, reference) in references {
        if !kinds
            .get(&reference.id)
            .is_some_and(|types| types.iter().any(|t| reference.allowed_types.contains(t)))
        {
            warnings.entry(node.id.clone()).or_insert_with(|| {
                format!(
                    "Credential unavailable or incompatible. Select a {} credential.",
                    reference.allowed_types.join(" or ")
                )
            });
        }
    }
    Ok(warnings)
}

fn missing_label<'a>(registry: &Registry, node: &'a Node) -> Option<&'a str> {
    let label = |value: &'a serde_json::Value| value.as_str()?.strip_prefix(UNRESOLVED);
    registry
        .resolve(node)?
        .credential_fields(&node.config)
        .iter()
        .find_map(|f| label(&node.config[f.field]))
        .or_else(|| {
            if node.kind != "ai.agent" {
                return None;
            }
            node.config["tools"]
                .as_array()?
                .iter()
                .find_map(|tool| label(&tool["credential"]))
        })
}

pub fn check_config(registry: &Registry, node: &Node) -> std::result::Result<(), String> {
    registry.check_node(node)?;
    node.settings.validate()?;
    if node.disabled {
        return Ok(());
    }
    registry.check_config(node)?;
    if registry.is_trigger(&node.kind) {
        registry
            .registrations(&FlowDefinition {
                nodes: vec![node.clone()],
                edges: vec![],
            })
            .map_err(|error| error.to_string())?;
    }
    if node.kind == wormation_engine::internal_table::KIND {
        wormation_engine::internal_table::Config::parse(&node.config)?;
    }
    if let Some(implementation) = registry.resolve(node) {
        implementation.check_editor_config(&node.config)?;
    }
    Ok(())
}

fn bound(config: &Value, name: &str) -> bool {
    !config["$expressions"][name].is_null()
}

/// The editor's visibility rules (`isVisible` in `admin-ui/src/flow/schema.ts`).
/// `None` means that an expression decides at runtime.
fn visible(field: &Value, config: &Value, fields: &[Value]) -> Option<bool> {
    if field["type"] == "hidden" {
        return Some(false);
    }
    let Some(conditions) = field["showIf"].as_object() else {
        return Some(true);
    };
    let conditions: Vec<(&str, &Value)> = match conditions.get("field").and_then(Value::as_str) {
        Some(name) => vec![(name, &field["showIf"]["values"])],
        None => conditions.iter().map(|(k, v)| (k.as_str(), v)).collect(),
    };
    let mut known = Some(true);
    for (name, allowed) in conditions {
        // This condition combines several fields. Leave it to the editor.
        if name == "resourceAction" || bound(config, name) {
            known = None;
            continue;
        }
        let source = fields.iter().find(|f| f["name"] == name);
        let value = match &config[name] {
            Value::Null => source.map_or(&Value::Null, |f| &f["default"]),
            value => value,
        };
        let text = match value {
            Value::Null => String::new(),
            Value::String(text) => text.clone(),
            value => value.to_string(),
        };
        if !allowed
            .as_array()
            .is_some_and(|values| values.iter().any(|v| *v == text || v == value))
        {
            return Some(false);
        }
    }
    known
}

fn empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => text.trim().is_empty(),
        Value::Array(items) => items.is_empty(),
        _ => false,
    }
}

/// Required form fields without a value, and keys that a plugin's form does
/// not declare. Drafts with these warnings can still be saved.
pub fn config_warnings(registry: &Registry, definition: &FlowDefinition) -> Vec<String> {
    let mut warnings = Vec::new();
    for node in definition.nodes.iter().filter(|node| !node.disabled) {
        let Some(implementation) = registry.resolve(node) else {
            continue;
        };
        let descriptor = implementation.descriptor();
        let fields = descriptor.config_schema["fields"]
            .as_array()
            .map_or(&[][..], Vec::as_slice);
        let config = &node.config;
        let credentials = implementation.credential_fields(config);
        for field in fields.iter().filter(|field| field["required"] == true) {
            let Some(name) = field["name"].as_str() else {
                continue;
            };
            // An existing but empty value overrides the default.
            let value = config.get(name).unwrap_or(&field["default"]);
            let offered = field["type"] == "select"
                && field["options"]
                    .as_array()
                    .is_some_and(|options| options.iter().any(|o| o["value"] == *value));
            if !empty(value)
                || offered
                || bound(config, name)
                || visible(field, config, fields) != Some(true)
            {
                continue;
            }
            let label = field["label"].as_str().unwrap_or(name);
            warnings.push(format!(
                "node `{}`: required field `{name}` ({label}) has no value",
                node.id
            ));
        }
        for binding in credentials.iter().filter(|binding| binding.required) {
            if empty(&config[binding.field]) && !fields.iter().any(|f| f["name"] == binding.field) {
                warnings.push(format!(
                    "node `{}`: required field `{}` (credential) has no value",
                    node.id, binding.field
                ));
            }
        }
        // Some built-in nodes check fields that their form does not mark.
        if let Err(error) = implementation.check_editor_config(config) {
            warnings.push(format!("node `{}`: {error}", node.id));
        }
        if implementation.runtime_kind() != "wasm" {
            continue;
        }
        for key in config.as_object().into_iter().flatten().map(|(key, _)| key) {
            let known = key == "$expressions"
                || fields.iter().any(|f| f["name"] == *key)
                || descriptor.credentials.iter().any(|c| c.field == key);
            if !known {
                warnings.push(format!(
                    "node `{}`: unknown field `{key}`; use a name from configSchema.fields of `{}`",
                    node.id, node.kind
                ));
            }
        }
    }
    warnings
}
