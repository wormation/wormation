use std::collections::HashMap;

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
