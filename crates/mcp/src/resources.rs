use axum::http::request::Parts;
use rmcp::{
    ErrorData,
    model::{Resource, ResourceTemplate},
};
use serde_json::{Value, json};
use wormation_auth::{Principal, Scope};

use crate::{
    Mcp, app_error, library,
    permissions::{policy, require_tool},
    tenant,
};

pub fn management_context(parts: &Parts) -> Result<Value, ErrorData> {
    let principal = parts
        .extensions
        .get::<Principal>()
        .ok_or_else(|| ErrorData::invalid_request("authentication required", None))?;
    let policy = policy(parts)?;
    let scopes: Vec<_> = Scope::ALL
        .into_iter()
        .filter(|s| principal.allows(*s))
        .map(|s| s.as_str())
        .collect();
    let tools: Vec<_> = crate::management_tools()
        .into_iter()
        .filter(|t| policy.permits(principal, &t.name))
        .map(|t| t.name)
        .collect();
    Ok(
        json!({"tenant_id":principal.tenant_id,"tenant_name":policy.tenant_name,"user_id":principal.user_id,
        "service":principal.user_id.is_none(),"name":principal.display_name,"scopes":scopes,"tools":tools}),
    )
}

const INDEX: &[(&str, &str, &[&str])] = &[
    ("nodes", "Tenant node catalogue", &["list_node_types"]),
    ("nodes/categories", "Node categories", &["list_node_types"]),
    (
        "examples",
        "Workflow example index",
        &["find_flow_examples"],
    ),
    (
        "context",
        "Current tenant and capabilities",
        &["get_management_context"],
    ),
    (
        "context/plugins",
        "Enabled tenant plugin node types",
        &["list_node_types"],
    ),
    (
        "context/credentials",
        "Credential IDs, names and types",
        &["list_credentials"],
    ),
    (
        "context/subflows",
        "Published subflow input contracts",
        &["list_flows", "get_flow"],
    ),
];

const TEMPLATES: &[(&str, &str, &str)] = &[
    (
        "nodes/{type}/starter",
        "Generated integration add_node operation",
        "describe_node_type",
    ),
    (
        "nodes/categories/{category}",
        "Nodes in a category",
        "list_node_types",
    ),
    (
        "nodes/{type}/versions",
        "Available node versions",
        "list_node_types",
    ),
    (
        "nodes/{type}/examples",
        "Examples containing a node type",
        "find_flow_examples",
    ),
    (
        "examples/{id}",
        "Complete workflow example",
        "get_flow_example",
    ),
];

fn authorize(parts: &Parts, tools: &[&str]) -> Result<(), ErrorData> {
    tenant(parts, Scope::FlowsRead)?;
    for name in tools {
        require_tool(parts, name)?;
        if *name == "list_credentials" {
            tenant(parts, Scope::CredentialsRead)?;
        }
    }
    Ok(())
}

pub fn list(parts: &Parts) -> Vec<Resource> {
    let mut result = vec![
        Resource::new("wormation://docs/expressions", "Expression guide")
            .with_mime_type("text/plain"),
    ];
    if authorize(parts, &["search_documentation"]).is_ok() {
        result.extend(
            library::DOCS
                .iter()
                .filter(|d| d.slug != "expressions")
                .map(|d| {
                    Resource::new(format!("wormation://docs/{}", d.slug), d.title)
                        .with_mime_type("text/plain")
                }),
        );
    }
    for (path, title, tools) in INDEX {
        if authorize(parts, tools).is_ok() {
            result.push(
                Resource::new(format!("wormation://{path}"), *title)
                    .with_mime_type("application/json"),
            );
        }
    }
    result
}

pub fn templates(parts: &Parts) -> Vec<ResourceTemplate> {
    TEMPLATES
        .iter()
        .filter(|(_, _, tool)| authorize(parts, &[tool]).is_ok())
        .map(|(path, title, _)| {
            ResourceTemplate::new(format!("wormation://{path}"), *title)
                .with_mime_type("application/json")
        })
        .collect()
}

fn unknown() -> ErrorData {
    ErrorData::invalid_params("unknown resource URI", None)
}

fn segment(raw: &str) -> Result<String, ErrorData> {
    // Template variables are percent-encoded path segments, not form fields.
    let encoded = format!("v={}", raw.replace('+', "%2B").replace('&', "%26"));
    let value = url::form_urlencoded::parse(encoded.as_bytes())
        .next()
        .ok_or_else(unknown)?
        .1
        .into_owned();
    if value.is_empty() {
        return Err(unknown());
    }
    Ok(value)
}

const PAGE: usize = 20;
fn page(uri: &str, key: &str, mut rows: Vec<Value>, offset: usize) -> Value {
    let mut size = uri.len() + 128;
    let count = rows
        .iter()
        .take(PAGE)
        .take_while(|row| {
            size += row.to_string().len() + 1;
            size <= crate::tools::RESPONSE_LIMIT
        })
        .count()
        .max(1);
    let next = (rows.len() > count).then(|| format!("{uri}?offset={}", offset + count));
    rows.truncate(count);
    json!({(key):rows,"next_uri":next})
}

impl Mcp {
    pub(crate) async fn authoring_resource(
        &self,
        parts: &Parts,
        uri: &str,
    ) -> Result<(&'static str, String), ErrorData> {
        let tenant_id = tenant(parts, Scope::FlowsRead)?;
        let (base, offset) = match uri.split_once('?') {
            Some((base, query)) => (
                base,
                query
                    .strip_prefix("offset=")
                    .ok_or_else(unknown)?
                    .parse::<u32>()
                    .map_err(|_| unknown())? as usize,
            ),
            None => (uri, 0),
        };
        let path = base.strip_prefix("wormation://").ok_or_else(unknown)?;
        if let Some(slug) = path.strip_prefix("docs/") {
            if slug != "expressions" {
                authorize(parts, &["search_documentation"])?;
            }
            let doc = library::DOCS
                .iter()
                .find(|d| d.slug == slug)
                .ok_or_else(unknown)?;
            return Ok(("text/plain", doc.text.clone()));
        }
        let segments: Vec<_> = path.split('/').collect();
        if let Some((_, _, tools)) = INDEX.iter().find(|(p, _, _)| *p == path) {
            authorize(parts, tools)?;
        } else {
            let tool = match segments.as_slice() {
                ["examples", _] => "get_flow_example",
                ["nodes", kind, "starter"] if *kind != "categories" => "describe_node_type",
                ["nodes", "categories", _] | ["nodes", _, "versions"] => "list_node_types",
                ["nodes", _, "examples"] => "find_flow_examples",
                _ => return Err(unknown()),
            };
            authorize(parts, &[tool])?;
        }
        let content = match segments.as_slice() {
            ["examples"] => library::examples("", None),
            ["examples", id] => library::example(id)?,
            ["nodes", kind, "starter"] if *kind != "categories" => {
                let registry = self.tenant_nodes(tenant_id).await?;
                let kind = segment(kind)?;
                let node = registry
                    .lookup(&kind, registry.insertion_version(&kind))
                    .ok_or_else(unknown)?;
                if node.runtime_kind() != "wasm" && !kind.starts_with("integration.") {
                    return Err(unknown());
                }
                crate::starter::build(node.as_ref(), None)
            }
            ["nodes", kind, "examples"] if *kind != "categories" => {
                library::examples("", Some(&segment(kind)?))
            }
            ["context"] => management_context(parts)?,
            ["context", "credentials"] => {
                let rows = wormation_db::credentials::list_page(
                    &self.pool,
                    tenant_id,
                    offset as i64,
                    (PAGE + 1) as i64,
                )
                .await
                .map_err(|e| app_error(e.into()))?;
                page(
                    base,
                    "credentials",
                    rows.into_iter()
                        .map(|r| json!({"id":r.id,"name":r.name,"type":r.kind}))
                        .collect(),
                    offset,
                )
            }
            ["context", "subflows"] => {
                let rows = wormation_db::flows::child_contracts(
                    &self.pool,
                    tenant_id,
                    offset as i64,
                    (PAGE + 1) as i64,
                )
                .await
                .map_err(|e| app_error(e.into()))?;
                let mut contracts = Vec::new();
                for row in rows {
                    let trigger = wormation_triggers::subflow::Trigger::parse(&row.config)
                        .map_err(|_| {
                            ErrorData::internal_error("invalid published subflow contract", None)
                        })?;
                    contracts.push(json!({
                        "id":row.id,"name":row.name,"version":row.version,
                        "inputSchema":trigger.input_schema,"description":trigger.description
                    }));
                }
                page(base, "subflows", contracts, offset)
            }
            _ => {
                let registry = self.tenant_nodes(tenant_id).await?;
                let mut nodes = registry.versioned_descriptors();
                wormation_app::internal_tables::gate_catalog(&self.pool, &mut nodes)
                    .await
                    .map_err(app_error)?;
                nodes.sort_by(|(a, v, _), (b, w, _)| (&a.kind, v).cmp(&(&b.kind, w)));
                if path == "nodes/categories" {
                    let categories: std::collections::BTreeSet<_> =
                        nodes.iter().map(|(n, _, _)| &n.category).collect();
                    json!({"categories":categories})
                } else {
                    let (category, kind) = match segments.as_slice() {
                        ["nodes", "categories", category] => (Some(segment(category)?), None),
                        ["nodes", kind, "versions"] => (None, Some(segment(kind)?)),
                        ["nodes"] | ["context", "plugins"] => (None, None),
                        _ => return Err(unknown()),
                    };
                    let matching = nodes.into_iter().filter(|(n, v, _)| {
                        category.as_ref().is_none_or(|c| n.category == *c)
                            && kind.as_ref().is_none_or(|k| n.kind == *k)
                            && (path != "context/plugins"
                                || registry
                                    .lookup(&n.kind, *v)
                                    .is_some_and(|node| node.runtime_kind() == "wasm"))
                    });
                    let mut rows = Vec::new();
                    for (n, v, latest) in matching.skip(offset).take(PAGE + 1) {
                        let insertable = wormation_app::plugin_replacement::replacement(&n.kind)
                            .is_none()
                            && if registry.versioned_writes() {
                                latest
                            } else {
                                v.unwrap_or(1) == 1
                            };
                        rows.push(json!({
                            "type":n.kind,"name":n.display_name,"category":n.category,"behavior_version":v,
                            "insertion_default":insertable,
                            "inputs":n.inputs,"outputs":n.outputs,"dynamic_outputs":n.dynamic_outputs
                        }));
                    }
                    page(base, "node_types", rows, offset)
                }
            }
        };
        Ok(("application/json", content.to_string()))
    }
}
