//! A projection of published definitions. The same projection drives search, gRPC and MCP.
mod identity;
mod routes;
mod systems;

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use wormation_db::{
    PgPool, Uuid, data_flow_map as store, published_fleet, retention::FlowSettings,
};
use wormation_engine::FlowDefinition;
use wormation_nodes::Registry;
use wormation_triggers::subflow;

use crate::{
    Error, Result,
    published_fleet::{self as fleet, DependencyStatus, Relation, label},
};

#[derive(Default, Deserialize, schemars::JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Query {
    pub search: String,
    pub active_only: bool,
    /// Only plugin connections in overview and system focus.
    pub plugins_only: bool,
    /// Opaque key returned by an earlier page.
    pub system_key: String,
    /// Select one published graph including internal steps and wires.
    pub flow_id: String,
    pub cursor: String,
    /// Number of definitions to inspect, default 8, max 12.
    pub limit: u32,
    /// Group by saved connection and include names. Requires credentials:read.
    pub include_connections: bool,
    /// Connect adjacent system contacts through internal steps.
    pub include_routes: bool,
    /// Set by an adapter if the caller holds tables:read, never by the caller.
    #[serde(skip)]
    #[schemars(skip)]
    pub table_names: bool,
}

#[derive(Serialize, Default)]
pub struct Page {
    pub flows: Vec<Graph>,
    pub next_cursor: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub routes_included: bool,
}

#[derive(Serialize, Default)]
pub struct Graph {
    pub id: String,
    pub name: String,
    pub active: bool,
    pub version: i64,
    pub draft_version: i64,
    pub steps: Vec<Step>,
    pub contacts: Vec<Contact>,
    pub wires: Vec<Wire>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub routes: Vec<Route>,
    pub warning: String,
}

#[derive(Serialize)]
pub struct Route {
    pub from_node_id: String,
    pub from_role: &'static str,
    pub to_node_id: String,
    pub to_role: &'static str,
    pub directed: bool,
}

// Engine snapshots omit default port names. Both transports expose them explicitly.
#[derive(Serialize)]
pub struct Wire {
    pub from: String,
    pub from_port: String,
    pub to: String,
    pub to_port: String,
}

#[derive(Serialize)]
pub struct Step {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub trigger: bool,
    pub disabled: bool,
    pub reachable: bool,
    pub warning: String,
    pub plugin: Option<Plugin>,
}

#[derive(Clone, Serialize)]
pub struct Plugin {
    pub source: &'static str,
    pub package: String,
    pub export_name: String,
    pub version: String,
    pub status: &'static str,
}

#[derive(Clone, Serialize, Default)]
pub struct Contact {
    pub node_id: String,
    pub node_name: String,
    pub system_key: String,
    pub system_name: String,
    pub role: &'static str,
    pub operation: &'static str,
    pub status: String,
    pub target_flow_id: String,
    pub plugin: Option<Plugin>,
    /// Why uses are grouped: endpoint, account, connection, internal or unresolved.
    #[serde(skip_serializing_if = "str::is_empty")]
    pub basis: &'static str,
    #[serde(skip_serializing_if = "str::is_empty")]
    pub category: &'static str,
    /// Opaque. Several connections can lead to one system.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub connection_key: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub connection_name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub endpoint: String,
    /// Empty if the resource is not known. Unknown resources are never equal.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub resource_key: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub resource_name: String,
    #[serde(skip_serializing_if = "str::is_empty")]
    pub resource_kind: &'static str,
}

impl Contact {
    /// Dependencies and optional tools are not steps of an item route.
    fn routed(&self) -> bool {
        !matches!(self.role, "dependency" | "tool")
    }
}

fn key(parts: impl Serialize) -> String {
    hex::encode(Sha256::digest(serde_json::to_vec(&parts).expect("map key")))
}

// Bind a continuation to its tenant, projection, filters and position. Never use a
// cursor as authorization. Resuming within a graph also pins its published version.
struct Position {
    id: Uuid,
    version: i64,
    offset: usize,
}

impl Position {
    fn encode(&self, scope: &str) -> String {
        let body = format!("{}:{}:{}", self.id, self.version, self.offset);
        format!("{body}:{}", key((scope, &body)))
    }

    fn parse(value: &str, scope: &str) -> Option<Self> {
        let mut fields = value.split(':');
        let position = Self {
            id: fields.next()?.parse().ok()?,
            version: fields.next()?.parse().ok()?,
            offset: fields.next()?.parse().ok()?,
        };
        (position.encode(scope) == value).then_some(position)
    }
}

const PAGE_SIZE: usize = 100;
const REFRESH: &str = "Published flow changed. Refresh the map.";

impl Graph {
    fn slice(&mut self, offset: usize) -> Result<bool> {
        let total = self.contacts.len() + self.steps.len() + self.wires.len();
        // Route traversal already skipped route records before this page.
        if offset > 0
            && ((offset >= total && self.routes.is_empty()) || !offset.is_multiple_of(PAGE_SIZE))
        {
            return Err(Error::Conflict(REFRESH));
        }
        let mut skip = offset;
        let mut left = PAGE_SIZE;
        fn take<T>(rows: &mut Vec<T>, skip: &mut usize, left: &mut usize) {
            let start = (*skip).min(rows.len());
            *skip -= start;
            rows.drain(..start);
            rows.truncate(*left);
            *left -= rows.len();
        }
        take(&mut self.contacts, &mut skip, &mut left);
        take(&mut self.steps, &mut skip, &mut left);
        take(&mut self.wires, &mut skip, &mut left);
        let more = total > offset + PAGE_SIZE || self.routes.len() > left;
        self.routes.truncate(left);
        Ok(more)
    }
}

pub async fn get(pool: &PgPool, registry: &Registry, tenant: Uuid, query: Query) -> Result<Page> {
    let invalid = || Error::Invalid("Invalid map filters or cursor".into());
    let flow = (!query.flow_id.is_empty())
        .then(|| query.flow_id.parse::<Uuid>())
        .transpose()
        .map_err(|_| invalid())?;
    if query.search.chars().count() > 200
        || query.cursor.len() > 160
        || (!query.system_key.is_empty()
            && (query.system_key.len() != 64
                || !query.system_key.bytes().all(|b| b.is_ascii_hexdigit())))
        || (flow.is_some()
            && (query.plugins_only || !query.system_key.is_empty() || !query.search.is_empty()))
    {
        return Err(invalid());
    }
    let search = query.search.trim().to_lowercase();
    let limit = if flow.is_some() {
        1
    } else if query.limit == 0 {
        8
    } else {
        query.limit.min(12) as usize
    };
    let scope = key((
        tenant,
        flow,
        &search,
        &query.system_key,
        query.active_only,
        query.plugins_only,
        query.include_connections,
        query.table_names,
        limit,
    ));
    let scope = if query.include_routes {
        key((scope, "routes"))
    } else {
        scope
    };
    let start = (!query.cursor.is_empty())
        .then(|| Position::parse(&query.cursor, &scope).ok_or_else(invalid))
        .transpose()?;
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    let rows = store::page(
        &mut *tx,
        tenant,
        flow,
        start.as_ref().map(|p| p.id),
        query.active_only,
        limit as i64 + 1,
    )
    .await?;
    if let Some(pos) = &start
        && pos.offset > 0
        && !rows
            .first()
            .is_some_and(|row| row.id == pos.id && row.version == pos.version)
    {
        return Err(Error::Conflict(REFRESH));
    }
    if flow.is_some() && rows.is_empty() {
        return Err(Error::NotFound("published flow"));
    }
    let mut page = Page {
        routes_included: query.include_routes,
        ..Default::default()
    };
    let mut packages = BTreeMap::new();
    for (index, row) in rows.into_iter().enumerate() {
        let id = row.id;
        if index == limit {
            page.next_cursor = Position {
                id,
                version: 0,
                offset: 0,
            }
            .encode(&scope);
            break;
        }
        let mut graph = Graph {
            id: id.to_string(),
            name: label(&row.name),
            version: row.version,
            draft_version: row.draft_version,
            active: row.active,
            ..Default::default()
        };
        let readable = if let (Ok(def), Ok(settings)) = (
            serde_json::from_value::<FlowDefinition>(row.definition),
            serde_json::from_value::<FlowSettings>(row.settings),
        ) {
            let systems = systems::Catalog::load(&mut tx, tenant, registry, &def, &query).await?;
            graph.project(&def, &systems, flow.is_some() || query.include_routes);
            let links =
                fleet::dependencies(&mut tx, tenant, &def, settings.error_flow_id, &mut packages)
                    .await?;
            graph.add_dependencies(&mut tx, tenant, links, &def).await?;
            if flow.is_none() {
                graph.steps.clear();
            }
            true
        } else {
            graph.warning = "Cannot read this published definition".into();
            false
        };
        let offset = start
            .as_ref()
            .filter(|p| p.id == id)
            .map_or(0, |p| p.offset);
        let name_matches = graph.name.to_lowercase().contains(&search);
        graph.filter_and_route(&query, &search, name_matches, offset);
        if readable
            && graph.contacts.is_empty()
            && (query.plugins_only || !name_matches || !query.system_key.is_empty())
        {
            continue;
        }
        let more = graph.slice(offset)?;
        page.flows.push(graph);
        if more {
            page.next_cursor = Position {
                id,
                version: row.version,
                offset: offset + PAGE_SIZE,
            }
            .encode(&scope);
            break;
        }
    }
    tx.commit().await?;
    Ok(page)
}

impl Graph {
    fn project(&mut self, def: &FlowDefinition, systems: &systems::Catalog<'_>, detail: bool) {
        let mut pending = Vec::new();
        let mut bypass = HashMap::new();
        for node in &def.nodes {
            let plugin = systems.plugin(node);
            let (trigger, mut warning) = systems.describe(node);
            if node.disabled {
                let port = systems.bypass(node);
                if port.is_none() && warning.is_empty() && !trigger {
                    warning = "Unknown bypass port".into();
                }
                bypass.insert(&node.id, port);
            } else if trigger {
                pending.push(&node.id);
            }
            self.steps.push(Step {
                id: node.id.clone(),
                name: systems::name(node),
                kind: plugin
                    .as_ref()
                    .map_or_else(|| label(&node.kind), |p| p.export_name.clone()),
                plugin,
                trigger,
                disabled: node.disabled,
                reachable: false,
                warning,
            });
        }
        let mut outgoing = HashMap::<_, Vec<_>>::new();
        for edge in &def.edges {
            if let Some(port) = bypass.get(&edge.from)
                && port.as_ref() != Some(&edge.from_port)
            {
                continue;
            }
            outgoing.entry(&edge.from).or_default().push(&edge.to);
            if detail {
                self.wires.push(Wire {
                    from: edge.from.clone(),
                    from_port: edge.from_port.clone(),
                    to: edge.to.clone(),
                    to_port: edge.to_port.clone(),
                });
            }
        }
        let mut seen = HashSet::new();
        while let Some(id) = pending.pop() {
            if seen.insert(id)
                && let Some(next) = outgoing.get(id)
            {
                pending.extend(next.iter().copied());
            }
        }
        for (step, node) in self.steps.iter_mut().zip(&def.nodes) {
            step.reachable = seen.contains(&node.id);
            if !step.warning.is_empty() {
                self.warning = "Some node metadata is unavailable".into();
            }
            if step.reachable && !step.disabled {
                systems.contacts(node, step, &self.id, &mut self.contacts);
            }
        }
    }

    async fn add_dependencies(
        &mut self,
        tx: &mut sqlx::PgConnection,
        tenant: Uuid,
        links: Vec<fleet::Dependency>,
        def: &FlowDefinition,
    ) -> Result<()> {
        if links.is_empty() {
            return Ok(());
        }
        let ids: Vec<_> = links.iter().filter_map(|l| l.target_id).collect();
        let targets: HashMap<_, _> = published_fleet::targets(tx, tenant, &ids)
            .await?
            .into_iter()
            .map(|r| (r.id, r))
            .collect();
        let nodes: HashMap<_, _> = self
            .steps
            .iter()
            .zip(&def.nodes)
            .filter(|(step, _)| step.reachable)
            .map(|(step, n)| (step.id.as_str(), (step, n)))
            .collect();
        for mut link in links {
            let node_id = link.node_id.take().unwrap_or_default();
            let node = nodes.get(node_id.as_str());
            if node.is_none() && link.relation != Relation::ErrorFlow {
                continue;
            }
            let mut target_flow_id = String::new();
            if let Some(target) = link.target_id.and_then(|id| targets.get(&id)) {
                link.resolve_target(target);
                if target.published && !target.archived {
                    target_flow_id = target.id.to_string();
                } else {
                    link.target_name = None;
                }
            }
            let operation = match link.relation {
                Relation::ErrorFlow => "On error",
                Relation::AgentTool => "Optional agent tool",
                Relation::PackageEntry => "Package entry",
                Relation::ExecuteFlow
                    if node.is_some_and(|(_, n)| n.config["mode"] == subflow::DYNAMIC_MODE) =>
                {
                    "Possible call"
                }
                Relation::ExecuteFlow => "Execute flow",
            };
            let system_name = link
                .target_name
                .unwrap_or_else(|| "Unresolved target".into());
            let status = match link.status {
                DependencyStatus::Ready => "",
                DependencyStatus::Inactive => "Inactive",
                DependencyStatus::MissingTrigger => "Missing trigger",
                DependencyStatus::Dynamic => "Dynamic",
                DependencyStatus::Invalid => "Invalid",
                DependencyStatus::Missing => "Missing",
                DependencyStatus::Unpublished => "Unpublished",
                DependencyStatus::Archived => "Archived",
            };
            self.contacts.push(Contact {
                system_key: if target_flow_id.is_empty() {
                    key((
                        tenant,
                        &self.id,
                        &node_id,
                        &system_name,
                        self.contacts.len(),
                    ))
                } else {
                    key((tenant, "flow", &target_flow_id))
                },
                system_name,
                node_id,
                node_name: node.map_or_else(|| "Flow settings".into(), |(s, _)| s.name.clone()),
                role: "dependency",
                operation,
                status: status.into(),
                target_flow_id,
                ..Default::default()
            });
        }
        Ok(())
    }
}
