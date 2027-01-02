//! Change a node's ID together with every reference the platform understands.

use serde::Serialize;
use serde_json::Value;
use wormation_db::{PgPool, Uuid, flows as store, mcp_workflows, packages, triggers, versions};
use wormation_engine::{FlowDefinition, LOOP_KIND};

use crate::{Error, Result};

const MAX_ID: usize = 64;
const MAX_NAME: usize = 120;

/// A configuration field that mentions the node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Reference {
    pub node: String,
    /// Object keys and array indices, joined with dots.
    pub field: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Rename {
    pub from: String,
    pub to: String,
    pub connections: usize,
    /// Fields that now use the new ID.
    pub updated: Vec<Reference>,
    /// Fields that may still use the old ID and need a manual check.
    pub check: Vec<Reference>,
    /// Effects of publishing the new ID.
    pub warnings: Vec<String>,
}

pub fn validate_name(name: &str) -> Result<()> {
    if name.chars().count() > MAX_NAME {
        return Err(Error::Invalid(format!(
            "a node name can have at most {MAX_NAME} characters"
        )));
    }
    Ok(())
}

fn validate(definition: &FlowDefinition, from: &str, to: &str) -> Result<()> {
    if definition.node(from).is_none() {
        return Err(Error::Invalid(format!("node `{from}` not found")));
    }
    let valid = to.len() <= MAX_ID
        && to.starts_with(|ch: char| ch.is_ascii_alphabetic())
        && to
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'_' | b'-'));
    if !valid {
        return Err(Error::Invalid(format!(
            "a node ID starts with a letter and uses up to {MAX_ID} letters, digits, `_` or `-`"
        )));
    }
    if from == to {
        return Err(Error::Invalid(format!("the node ID is already `{to}`")));
    }
    if definition.node(to).is_some() {
        return Err(Error::Invalid(format!("node ID `{to}` is already used")));
    }
    Ok(())
}

/// Rename in place. The definition is unchanged when this returns an error.
pub fn rename(definition: &mut FlowDefinition, from: &str, to: &str) -> Result<Rename> {
    validate(definition, from, to)?;
    let mut result = Rename {
        from: from.into(),
        to: to.into(),
        ..Default::default()
    };
    for edge in &mut definition.edges {
        let mut touched = false;
        for end in [&mut edge.from, &mut edge.to] {
            if end == from {
                *end = to.into();
                touched = true;
            }
        }
        result.connections += usize::from(touched);
    }
    for node in &mut definition.nodes {
        let own = node.id == from;
        if own {
            node.id = to.into();
        }
        let reference = |field: &str| Reference {
            node: node.id.clone(),
            field: field.into(),
        };
        if node.kind == LOOP_KIND
            && node.config["mode"] == "pagination"
            && node.config["source"] == from
        {
            node.config["source"] = to.into();
            result.updated.push(reference("source"));
        }
        if node.kind == "core.group"
            && let Some(members) = node.config.get_mut("members").and_then(Value::as_array_mut)
        {
            for member in members.iter_mut().filter(|member| **member == from) {
                *member = to.into();
                result.updated.push(reference("members"));
            }
        }
        // Notes only show their text; braces in them are examples.
        if node.kind == "core.note" {
            continue;
        }
        let mut fields = Fields {
            kind: &node.kind,
            node: &node.id,
            own,
            from,
            to,
            path: Vec::new(),
            result: &mut result,
        };
        fields.visit(&mut node.config);
    }
    Ok(result)
}

struct Fields<'a> {
    kind: &'a str,
    node: &'a str,
    own: bool,
    from: &'a str,
    to: &'a str,
    path: Vec<String>,
    result: &'a mut Rename,
}

impl Fields<'_> {
    /// Scripts and literal mapping data are never evaluated as templates.
    fn literal(&self) -> bool {
        let key = self.path.last().map(String::as_str);
        (self.kind == "core.code" && self.path == ["source"])
            || (self.kind == "core.mapFields" && matches!(key, Some("literal" | "fallback")))
    }

    fn visit(&mut self, value: &mut Value) {
        if self.literal() {
            return;
        }
        match value {
            Value::String(text) => {
                let renamed = wormation_expr::rename_node(text, self.from, self.to);
                let reference = Reference {
                    node: self.node.into(),
                    field: self.path.join("."),
                };
                if renamed.unresolved || (text == self.from && !self.own) {
                    self.result.check.push(reference.clone());
                }
                if renamed.renamed {
                    *text = renamed.source;
                    self.result.updated.push(reference);
                }
            }
            Value::Array(items) => {
                for (index, item) in items.iter_mut().enumerate() {
                    self.path.push(index.to_string());
                    self.visit(item);
                    self.path.pop();
                }
            }
            Value::Object(fields) => {
                for (key, field) in fields {
                    self.path.push(key.clone());
                    self.visit(field);
                    self.path.pop();
                }
            }
            _ => {}
        }
    }
}

/// What publishing without this node ID resets or breaks.
pub async fn warnings(pool: &PgPool, flow: &store::FlowRow, node: &str) -> Result<Vec<String>> {
    let (tenant, id) = (flow.tenant_id, flow.id);
    let mut warnings: Vec<String> = Vec::new();
    let published = match flow.published_version {
        Some(version) => versions::get(pool, tenant, id, version).await?,
        None => None,
    };
    if let Some(published) = published
        && let Some(node) = published.definition.0.node(node)
    {
        if node.kind == "core.deduplicate"
            && matches!(
                node.config["scope"].as_str(),
                Some("acrossRuns" | "valueChanges")
            )
        {
            warnings.push("Remove Duplicates starts without its stored keys, so items may be processed again.".into());
        }
        if node.kind == "ai.agent"
            && node.config["sessionKey"]
                .as_str()
                .is_some_and(|key| !key.trim().is_empty())
        {
            warnings.push("The AI Agent starts new conversations without its saved memory.".into());
        }
        let trigger = triggers::list(pool, tenant, id)
            .await?
            .into_iter()
            .find(|trigger| trigger.node_id == node.id);
        if let Some(trigger) = trigger {
            if trigger.kind == "cron" {
                warnings.push(
                    "The next scheduled run is calculated again from the publication time.".into(),
                );
            } else if trigger.is_poll || trigger.stream.is_some() {
                warnings.push("The trigger starts again without its saved position. Events may be missed or repeated.".into());
            } else if trigger.kind == "webhook" {
                warnings.push("The webhook URL stays the same.".into());
            }
        }
    }
    let entries = packages::entries_using_node(pool, tenant, id, node).await?;
    if !entries.is_empty() {
        warnings.push(format!(
            "Select the node again in these package entries before the next release: {}.",
            entries.join(", ")
        ));
    }
    let tools = mcp_workflows::tools_using_node(pool, tenant, id, node).await?;
    if !tools.is_empty() {
        warnings.push(format!(
            "Select the node again when you publish these MCP tools for the new flow version: {}.",
            tools.join(", ")
        ));
    }
    Ok(warnings)
}

/// Preview a rename in an unsaved draft of a stored flow.
pub async fn review(
    pool: &PgPool,
    tenant: Uuid,
    flow: Uuid,
    definition: &mut FlowDefinition,
    from: &str,
    to: &str,
) -> Result<Rename> {
    let stored = crate::flows::get(pool, tenant, flow).await?;
    let mut result = rename(definition, from, to)?;
    result.warnings = warnings(pool, &stored, from).await?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn flow() -> FlowDefinition {
        serde_json::from_value(json!({
            "nodes": [
                {"id": "start", "type": "trigger.start"},
                {"id": "http1", "type": "core.http", "config": {"url": "http1"},
                 "description": {"text": "Keep {{ $('http1') }} literal", "display": "sticky"}},
                {"id": "http10", "type": "core.set", "config": {"assignments": [
                    {"name": "a", "value": "{{ $('http1').item.id }}"},
                    {"name": "b", "value": "{{ $('http1').linked().id + }}"}
                ]}},
                {"id": "loop", "type": "core.loop", "behaviorVersion": 2,
                 "config": {"mode": "pagination", "source": "http1"}},
                {"id": "group", "type": "core.group", "config": {"members": ["http1", "http10"]}},
                {"id": "note", "type": "core.note", "config": {"text": "{{ $('http1').item }}"}},
                {"id": "code", "type": "core.code", "config": {"source": "return `{{ $('http1') }}`"}},
                {"id": "notify", "type": "tenantpkg.x", "config": {"approvalNodeId": "http1"}}
            ],
            "edges": [{"from": "start", "to": "http1"}, {"from": "http1", "to": "http10"}]
        }))
        .unwrap()
    }

    #[test]
    fn renames_connections_and_known_references() {
        let mut definition = flow();
        let result = rename(&mut definition, "http1", "createCampaign").unwrap();
        assert_eq!(
            definition.node("createCampaign").unwrap().description,
            flow().node("http1").unwrap().description
        );
        assert_eq!(result.connections, 2);
        let fields = |list: &[Reference]| -> Vec<String> {
            list.iter()
                .map(|item| format!("{}:{}", item.node, item.field))
                .collect()
        };
        assert_eq!(
            fields(&result.updated),
            ["http10:assignments.0.value", "loop:source", "group:members"]
        );
        assert_eq!(
            fields(&result.check),
            ["http10:assignments.1.value", "notify:approvalNodeId"]
        );
        let config = |id: &str| &definition.node(id).unwrap().config;
        assert_eq!(
            config("http10")["assignments"][0]["value"],
            "{{ $('createCampaign').item.id }}"
        );
        assert_eq!(config("loop")["source"], "createCampaign");
        assert_eq!(
            config("group")["members"],
            json!(["createCampaign", "http10"])
        );
        assert_eq!(config("createCampaign")["url"], "http1");
        let before = flow();
        for id in ["note", "code", "notify"] {
            assert_eq!(config(id), &before.node(id).unwrap().config);
        }
        assert_eq!(definition.edges[0].to, "createCampaign");
        assert_eq!(definition.edges[1].from, "createCampaign");
    }

    #[test]
    fn rejects_invalid_ids_and_repairs_legacy_ones() {
        let long = "a".repeat(65);
        for to in [
            "", "1a", "a b", "a.b", "é", "http1", "http10", "note", &long,
        ] {
            let mut definition = flow();
            assert!(rename(&mut definition, "http1", to).is_err(), "{to}");
            assert_eq!(definition, flow());
        }
        assert!(rename(&mut flow(), "missing", "ok").is_err());
        let mut definition: FlowDefinition = serde_json::from_value(json!({
            "nodes": [{"id": "my node.1", "type": "trigger.start"},
                {"id": "b", "type": "core.set", "config": {"v": "{{ $('my node.1').item }}"}}],
            "edges": [{"from": "my node.1", "to": "b"}]
        }))
        .unwrap();
        rename(&mut definition, "my node.1", "a_1-x").unwrap();
        assert_eq!(definition.nodes[1].config["v"], "{{ $('a_1-x').item }}");
        assert_eq!(definition.edges[0].from, "a_1-x");
    }
}
