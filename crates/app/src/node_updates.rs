//! Which nodes in drafts and published flows have a newer version to update to.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use wormation_db::{PgPool, Uuid, node_updates as store, plugins};
use wormation_engine::{FlowDefinition, Node};
use wormation_nodes::Registry;

use crate::{Error, Result, flows, plugin_upgrade};

pub const DEFAULT_LIMIT: u32 = 50;
pub const MAX_LIMIT: u32 = 100;
const MAX_SEARCH: usize = 200;
/// Nodes returned per flow. `node_offset` reads the rest.
const MAX_NODES: usize = 100;
/// Definitions can be large, so only this many flows are in memory at once.
const BATCH: i64 = 50;

/// Ordered by the next step.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// The draft contains the older version.
    UpdateAvailable,
    /// Only the published version still contains it.
    PublishToApply,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    BuiltIn,
    Plugin,
}

#[derive(Default)]
pub struct Query {
    /// Matches flow, node and node type names.
    pub search: String,
    pub state: Option<State>,
    pub source: Option<Source>,
    pub flow: Option<Uuid>,
    pub offset: u32,
    pub limit: Option<u32>,
    /// Requires `flow`.
    pub node_offset: u32,
}

#[derive(Debug, Serialize)]
pub struct OutdatedNode {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub type_name: String,
    pub source: Source,
    /// Plugin package, if any.
    pub package: Option<String>,
    pub state: State,
    pub current_version: String,
    pub available_version: String,
    /// The published version contains an older version of this node.
    pub published: bool,
    pub disabled: bool,
}

#[derive(Debug, Serialize)]
pub struct Entry {
    pub id: Uuid,
    pub name: String,
    pub active: bool,
    pub draft_version: i64,
    pub published_version: Option<i64>,
    /// All matching nodes, including those not returned.
    pub node_count: u32,
    pub nodes: Vec<OutdatedNode>,
}

/// All editable flows of the tenant, independent of the filters.
#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct Counts {
    pub flows: u32,
    pub update_available: u32,
    pub publish_to_apply: u32,
}

#[derive(Serialize)]
pub struct Page {
    pub counts: Counts,
    pub flows: Vec<Entry>,
    pub next_offset: Option<u32>,
}

#[derive(Clone)]
struct Update {
    type_name: String,
    source: Source,
    package: Option<String>,
    current: String,
    available: String,
}

/// Versions to update to, looked up once per node type and version.
struct Targets<'a> {
    registry: &'a Registry,
    built_in: HashMap<String, u32>,
    catalog: Vec<plugins::Version>,
    known: HashMap<(String, Option<u32>), Option<Update>>,
}

impl Targets<'_> {
    fn get(&mut self, node: &Node) -> Option<Update> {
        let key = (node.kind.clone(), node.behavior_version);
        if let Some(known) = self.known.get(&key) {
            return known.clone();
        }
        let update = self.find(node);
        self.known.insert(key, update.clone());
        update
    }

    fn find(&self, node: &Node) -> Option<Update> {
        if let Some(&available) = self.built_in.get(&node.kind) {
            // Nodes saved before versioning always run v1.
            let current = node.behavior_version.unwrap_or(1);
            let descriptor = self.registry.resolve(node)?.descriptor();
            return (current < available).then(|| Update {
                type_name: descriptor.display_name.to_string(),
                source: Source::BuiltIn,
                package: None,
                current: current.to_string(),
                available: available.to_string(),
            });
        }
        let update = plugin_upgrade::update(&self.catalog, &node.kind)?;
        Some(Update {
            type_name: update.export.to_owned(),
            source: Source::Plugin,
            package: Some(update.package.to_owned()),
            current: update.current.to_owned(),
            available: update.available.to_owned(),
        })
    }
}

pub async fn list(pool: &PgPool, registry: &Registry, tenant: Uuid, query: Query) -> Result<Page> {
    let search = query.search.trim().to_lowercase();
    if search.chars().count() > MAX_SEARCH {
        return Err(Error::Invalid(format!(
            "search text must not exceed {MAX_SEARCH} characters"
        )));
    }
    if query.node_offset > 0 && query.flow.is_none() {
        return Err(Error::Invalid("node offset requires a flow".into()));
    }
    let mut targets = Targets {
        registry,
        built_in: flows::update_targets(pool, registry).await?,
        catalog: plugins::list(pool, tenant).await?,
        known: HashMap::new(),
    };

    let mut counts = Counts::default();
    let mut entries = Vec::new();
    let mut after = None;
    loop {
        let rows = store::page(pool, tenant, after, BATCH).await?;
        let more = rows.len() == BATCH as usize;
        after = rows.last().map(|row| row.id);
        for row in rows {
            let published = match &row.published {
                Some(definition) => Some(&definition.0),
                None if row.published_version.is_some() => Some(&row.draft.0),
                None => None,
            };
            let mut nodes = outdated(&mut targets, &row.draft.0, published);
            if nodes.is_empty() {
                continue;
            }
            counts.flows += 1;
            for node in &nodes {
                *match node.state {
                    State::UpdateAvailable => &mut counts.update_available,
                    State::PublishToApply => &mut counts.publish_to_apply,
                } += 1;
            }
            if query.flow.is_some_and(|flow| flow != row.id) {
                continue;
            }
            let named = row.name.to_lowercase().contains(&search);
            nodes.retain(|node| {
                query.state.is_none_or(|state| state == node.state)
                    && query.source.is_none_or(|source| source == node.source)
                    && (named || matches(node, &search))
            });
            if nodes.is_empty() {
                continue;
            }
            nodes
                .sort_by_cached_key(|node| (node.state, node.name.to_lowercase(), node.id.clone()));
            entries.push((
                (nodes[0].state, row.name.to_lowercase(), row.id),
                Entry {
                    id: row.id,
                    name: row.name,
                    active: row.active,
                    draft_version: row.draft_version,
                    published_version: row.published_version,
                    node_count: nodes.len() as u32,
                    nodes: nodes
                        .into_iter()
                        .skip(query.node_offset as usize)
                        .take(MAX_NODES)
                        .collect(),
                },
            ));
        }
        if !more {
            break;
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let limit = query.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let end = query.offset.saturating_add(limit);
    Ok(Page {
        counts,
        next_offset: (entries.len() > end as usize).then_some(end),
        flows: entries
            .into_iter()
            .skip(query.offset as usize)
            .take(limit as usize)
            .map(|(_, entry)| entry)
            .collect(),
    })
}

fn matches(node: &OutdatedNode, search: &str) -> bool {
    [&node.name, &node.id, &node.type_name]
        .into_iter()
        .chain(&node.package)
        .any(|text| text.to_lowercase().contains(search))
}

/// Compares by node ID, so a node outdated in both versions is listed once.
fn outdated(
    targets: &mut Targets<'_>,
    draft: &FlowDefinition,
    published: Option<&FlowDefinition>,
) -> Vec<OutdatedNode> {
    let mut live = Vec::new();
    for node in published.iter().flat_map(|definition| &definition.nodes) {
        if let Some(update) = targets.get(node) {
            live.push((node, update));
        }
    }
    let mut live: HashMap<_, _> = live
        .into_iter()
        .map(|(node, update)| (node.id.as_str(), (node, update)))
        .collect();
    let mut nodes = Vec::new();
    for node in &draft.nodes {
        if let Some(update) = targets.get(node) {
            let published = live.remove(node.id.as_str()).is_some();
            nodes.push(entry(node, update, State::UpdateAvailable, published));
        }
    }
    nodes.extend(
        live.into_values()
            .map(|(node, update)| entry(node, update, State::PublishToApply, true)),
    );
    nodes
}

fn entry(node: &Node, update: Update, state: State, published: bool) -> OutdatedNode {
    OutdatedNode {
        id: node.id.clone(),
        name: if node.name.is_empty() {
            update.type_name.clone()
        } else {
            node.name.clone()
        },
        kind: node.kind.clone(),
        type_name: update.type_name,
        source: update.source,
        package: update.package,
        state,
        current_version: update.current,
        available_version: update.available,
        published,
        disabled: node.disabled,
    }
}
