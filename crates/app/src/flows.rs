use std::collections::HashMap;

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use wormation_db::{PgPool, Uuid, flows as store, retention::FlowSettings, triggers, versions};
use wormation_engine::{Edge, FlowDefinition, Node, NodeSettings, Position, link, row_exists};
use wormation_nodes::Registry;

use crate::{
    Error, Result,
    node_rename::{self, Rename},
};

fn gated_kinds() -> impl Iterator<Item = &'static str> {
    [
        wormation_engine::cache::KIND,
        wormation_engine::state::KV_KIND,
        "core.code",
        "core.set",
        "core.http",
        "core.log",
        "core.mapFields",
        "core.splitOut",
        "core.transformText",
        wormation_engine::internal_table::KIND,
        wormation_engine::LOOP_KIND,
        wormation_engine::APPROVAL_KIND,
        link::OUT_KIND,
        link::IN_KIND,
    ]
    .into_iter()
    .chain(wormation_triggers::input::VERSIONED)
    .chain(row_exists::database_kinds())
}

/// Older workers know the version before this one. Version 1 is a new kind that
/// they cannot run at all.
fn gated_version(kind: &str) -> u32 {
    if matches!(
        kind,
        link::OUT_KIND
            | link::IN_KIND
            | wormation_engine::state::KV_KIND
            | wormation_engine::cache::KIND
    ) {
        1
    } else if let Some(version) = row_exists::filter_version(kind) {
        version
    } else if kind == "core.log" {
        3
    } else {
        2
    }
}

fn gated_capability(kind: &str) -> String {
    if kind == wormation_engine::state::KV_KIND {
        return wormation_engine::state::KV_VALUE_ONLY_CAPABILITY.into();
    }
    format!("{kind}@{}", gated_version(kind))
}

pub async fn supports_current(pool: &PgPool, kind: &str) -> Result<bool> {
    Ok(!gated_kinds().any(|k| k == kind)
        || wormation_db::workers::supports(pool, &gated_capability(kind)).await?)
}

/// Keep pinned versions discoverable during rolling worker upgrades.
pub async fn gate_catalog(
    pool: &PgPool,
    nodes: &mut [(wormation_nodes::NodeDescriptor, Option<u32>, bool)],
) -> Result<Vec<&'static str>> {
    let capabilities: Vec<_> = gated_kinds().map(gated_capability).collect();
    let supported = wormation_db::workers::supported_capabilities(pool, &capabilities).await?;
    let gated: Vec<_> = gated_kinds()
        .zip(capabilities)
        .filter_map(|(kind, capability)| (!supported.contains(&capability)).then_some(kind))
        .collect();
    for (descriptor, version, default) in nodes {
        if gated.contains(&descriptor.kind.as_ref()) {
            *default = *version == Some(gated_version(&descriptor.kind) - 1);
        }
    }
    Ok(gated)
}

/// The newest behavior version of each built-in node that all online workers
/// support. Empty until versioned writes are active.
pub(crate) async fn update_targets(
    pool: &PgPool,
    registry: &Registry,
) -> Result<std::collections::HashMap<String, u32>> {
    if !registry.versioned_writes() {
        return Ok(Default::default());
    }
    let mut nodes = registry.versioned_descriptors();
    let gated = gate_catalog(pool, &mut nodes).await?;
    Ok(nodes
        .into_iter()
        .filter(|(node, _, default)| *default && !gated.contains(&node.kind.as_ref()))
        .filter_map(|(node, version, _)| Some((node.kind.into_owned(), version?)))
        .collect())
}

pub async fn get(pool: &PgPool, tenant: Uuid, id: Uuid) -> Result<store::FlowRow> {
    store::get(pool, tenant, id)
        .await?
        .ok_or(Error::NotFound("flow"))
}

fn require_dedup_node<'a>(flow: &'a store::FlowRow, node_id: &str) -> Result<&'a Node> {
    let node = flow
        .definition
        .0
        .node(node_id)
        .ok_or_else(|| Error::Invalid(format!("node `{node_id}` not found")))?;
    if node.kind != "core.deduplicate" {
        return Err(Error::Invalid(
            "only Remove Duplicates nodes have deduplication data".into(),
        ));
    }
    Ok(node)
}

/// Count live across-run Remove Duplicates keys for a flow node.
pub async fn count_node_dedup_data(
    pool: &PgPool,
    tenant: Uuid,
    flow: Uuid,
    node: &str,
) -> Result<u64> {
    let row = get(pool, tenant, flow).await?;
    require_dedup_node(&row, node)?;
    Ok(wormation_db::workflow_state::count_keys(pool, tenant, flow, node).await?)
}

/// Clear all across-run Remove Duplicates keys for a flow node, returning the
/// number of deleted rows.
pub async fn clear_node_dedup_data(
    pool: &PgPool,
    tenant: Uuid,
    flow: Uuid,
    node: &str,
) -> Result<u64> {
    let row = get(pool, tenant, flow).await?;
    require_dedup_node(&row, node)?;
    Ok(wormation_db::workflow_state::clear_keys(pool, tenant, flow, node).await?)
}

pub async fn clear_manual_node_cache(
    pool: &PgPool,
    tenant: Uuid,
    flow: Uuid,
    node: &str,
    version: i64,
    actor: Uuid,
) -> Result<u64> {
    get(pool, tenant, flow).await?;
    wormation_db::node_cache::clear_manual(pool, tenant, flow, node, version, actor)
        .await?
        .ok_or(Error::Conflict("Saved Cache changed. Reload the flow."))
}

pub async fn clear_node_cache(
    pool: &PgPool,
    tenant: Uuid,
    flow: Uuid,
    node: &str,
    version: i64,
    actor: Option<Uuid>,
) -> Result<u64> {
    get(pool, tenant, flow).await?;
    wormation_db::node_cache::clear(pool, tenant, flow, node, version, actor)
        .await?
        .ok_or(Error::Conflict(
            "Published Cache changed. Reload the flow and confirm again.",
        ))
}

pub struct TriggerStatus {
    pub active: bool,
    pub registrations: Vec<triggers::SavedTrigger>,
}

pub async fn trigger_status(pool: &PgPool, tenant: Uuid, flow: Uuid) -> Result<TriggerStatus> {
    let active = get(pool, tenant, flow).await?.enabled;
    let registrations = triggers::list(pool, tenant, flow).await?;
    Ok(TriggerStatus {
        active,
        registrations,
    })
}

pub async fn list_page(
    pool: &PgPool,
    tenant: Uuid,
    offset: i64,
    limit: i64,
) -> Result<Vec<store::Brief>> {
    Ok(store::list_page(pool, tenant, offset, limit).await?)
}

pub fn validate(registry: &Registry, definition: &FlowDefinition) -> Result<()> {
    validate_graph(registry, definition, false)
}

fn validate_graph(registry: &Registry, definition: &FlowDefinition, draft: bool) -> Result<()> {
    if !registry.versioned_writes()
        && definition
            .nodes
            .iter()
            .any(|node| node.behavior_version.is_some())
    {
        return Err(Error::Invalid(
            "node behavior versions require a coordinated cutover".into(),
        ));
    }
    if draft {
        definition.validate_draft(registry)
    } else {
        definition.validate(registry)
    }
    .map(|_| ())
    .map_err(|error| Error::Invalid(error.to_string()))
}

pub struct Save<'a> {
    pub id: Option<Uuid>,
    pub name: &'a str,
    pub enabled: bool,
    pub definition: &'a FlowDefinition,
    pub settings: Option<&'a FlowSettings>,
    pub expected_updated_at: Option<DateTime<Utc>>,
}

pub async fn save_version(
    pool: &PgPool,
    registry: &Registry,
    tenant: Uuid,
    flow: Save<'_>,
    edit: versions::Edit<'_>,
) -> Result<store::FlowRow> {
    save_or_import(pool, registry, tenant, flow, edit, false).await
}

pub(crate) async fn require_draft_capabilities(
    pool: &PgPool,
    definition: &FlowDefinition,
) -> Result<()> {
    if uses_kv(definition)
        || definition.nodes.iter().any(|n| {
            (n.behavior_version == Some(gated_version(&n.kind))
                || (n.kind == wormation_engine::internal_table::KIND
                    && matches!(n.behavior_version, Some(2 | 3))))
                && gated_kinds().any(|kind| n.kind == kind)
        })
    {
        require_capabilities(pool, definition).await?;
    }
    Ok(())
}

pub async fn save_or_import(
    pool: &PgPool,
    registry: &Registry,
    tenant: Uuid,
    flow: Save<'_>,
    mut edit: versions::Edit<'_>,
    import_draft: bool,
) -> Result<store::FlowRow> {
    let authority = edit.table_authority;
    require_draft_capabilities(pool, flow.definition).await?;
    crate::internal_tables::require_author(flow.definition, authority.access)?;
    edit.table_authority.access = if flow.id.is_none() && flow.enabled {
        crate::internal_tables::check_execution(pool, tenant, flow.definition, authority.access)
            .await?
    } else {
        Default::default()
    };
    let name = flow.name.trim();
    let mut imported;
    let (definition, prepared) = if import_draft {
        if flow.id.is_some() || flow.enabled {
            return Err(Error::Invalid(
                "import requires a new inactive draft".into(),
            ));
        }
        imported = flow.definition.clone();
        let metadata = wormation_db::credentials::kinds(pool, tenant, None).await?;
        let prepared = crate::bundles::prepare_single(
            registry,
            name,
            &mut imported,
            flow.settings,
            &metadata,
        )?;
        (&imported, prepared)
    } else {
        (
            flow.definition,
            prepare_graph(
                registry,
                name,
                flow.definition,
                flow.settings,
                flow.id.is_some() || !flow.enabled,
            )?,
        )
    };
    if edit.message.len() > 512 {
        return Err(Error::Invalid(
            "version messages are limited to 512 bytes".into(),
        ));
    }
    edit.expected_updated_at = flow.expected_updated_at;
    let mut created;
    let settings = if flow.id.is_none() && !import_draft {
        created = flow.settings.cloned().unwrap_or_default();
        created
            .timezone
            .get_or_insert(wormation_db::retention::FlowTimezone::Tenant);
        Some(&created)
    } else {
        flow.settings
    };
    let guarded = edit.expected_version.is_some() || edit.expected_updated_at.is_some();
    let saved = store::save_version(
        pool,
        tenant,
        store::Save {
            id: flow.id,
            name,
            enabled: flow.enabled,
            definition,
            settings,
            credentials: &prepared.credentials,
            registrations: &prepared.registrations,
        },
        edit,
    )
    .await?;
    if saved.is_none()
        && let Some(id) = flow.id
        && store::get(pool, tenant, id)
            .await?
            .is_some_and(|row| row.archived_at.is_some())
    {
        return Err(Error::Conflict(
            "restore the archived flow before editing it",
        ));
    }
    saved.ok_or(if guarded {
        Error::Conflict("flow changed while applying the edit; reload and try again")
    } else {
        Error::NotFound("flow")
    })
}

pub struct Prepared {
    pub credentials: Vec<wormation_credentials::Reference>,
    pub registrations: Vec<wormation_triggers::Registration>,
}

/// Save one reviewed draft without overwriting an editor's unsaved work.
pub(crate) async fn save_upgrade(
    mut tx: sqlx::Transaction<'_, sqlx::Postgres>,
    row: &store::FlowRow,
    prepared: Prepared,
    mut authority: wormation_db::internal_tables::Authority,
    message: &'static str,
) -> Result<i64> {
    crate::internal_tables::require_author(&row.definition, authority.access)?;
    authority.access = Default::default();
    if wormation_db::flow_watch::has_viewers(&mut tx, row.tenant_id, row.id).await? {
        return Err(Error::Conflict(
            "draft open in an editor; close it and review again",
        ));
    }
    let saved = store::save_in(
        &mut tx,
        row.tenant_id,
        store::Save {
            id: Some(row.id),
            name: &row.name,
            definition: &row.definition,
            enabled: row.enabled,
            settings: None,
            credentials: &prepared.credentials,
            registrations: &prepared.registrations,
        },
        &versions::Edit {
            actor: authority.actor,
            table_authority: authority,
            expected_version: Some(row.draft_version),
            expected_updated_at: Some(row.updated_at),
            message,
            ..Default::default()
        },
        None,
    )
    .await?
    .ok_or(Error::Conflict("draft changed; review again"))?;
    tx.commit().await?;
    Ok(saved.draft_version)
}

pub fn prepare(
    registry: &Registry,
    name: &str,
    definition: &FlowDefinition,
    settings: Option<&FlowSettings>,
) -> Result<Prepared> {
    prepare_graph(registry, name, definition, settings, false)
}

pub(crate) fn prepare_graph(
    registry: &Registry,
    name: &str,
    definition: &FlowDefinition,
    settings: Option<&FlowSettings>,
    draft: bool,
) -> Result<Prepared> {
    if name.trim().is_empty() {
        return Err(Error::Invalid("name is required".into()));
    }
    if let Some(environment) = settings.and_then(|settings| settings.environment.as_deref()) {
        crate::environments::validate_name(environment)?;
    }
    validate_graph(registry, definition, draft)?;
    let credentials = registry
        .credential_references(definition)
        .map_err(Error::Invalid)?;
    let registrations = registry
        .registrations(definition)
        .map_err(|error| Error::Invalid(error.to_string()))?;
    Ok(Prepared {
        credentials,
        registrations,
    })
}

pub fn default_definition() -> FlowDefinition {
    FlowDefinition {
        nodes: vec![Node {
            behavior_version: None,
            id: "start".into(),
            kind: wormation_triggers::MANUAL.into(),
            name: String::new(),
            description: None,
            pin_data: Default::default(),
            config: Value::Null,
            disabled: false,
            settings: NodeSettings::default(),
            position: Some(Position { x: 100.0, y: 200.0 }),
        }],
        edges: Vec::new(),
    }
}

fn uses_kv(definition: &FlowDefinition) -> bool {
    definition.nodes.iter().any(|n| {
        n.kind == wormation_engine::state::KV_KIND
            || wormation_expr::kv_references(&n.kind, &n.config).is_ok_and(|keys| !keys.is_empty())
    })
}

pub(crate) fn kv_capability(definition: &FlowDefinition) -> &'static str {
    use wormation_engine::state::{KV_KIND, KV_VALUE_ONLY_CAPABILITY, SHARED_KV_CAPABILITY};
    if definition.nodes.iter().any(|node| {
        node.kind == KV_KIND
            && node.config["operation"].as_str().unwrap_or("get") == "get"
            && node.config["getOutput"] == "value"
    }) {
        KV_VALUE_ONLY_CAPABILITY
    } else {
        SHARED_KV_CAPABILITY
    }
}

pub async fn require_capabilities(pool: &PgPool, definition: &FlowDefinition) -> Result<()> {
    let mut pins: Vec<_> = definition
        .nodes
        .iter()
        .filter_map(|node| {
            let version = node.behavior_version.or_else(|| {
                matches!(
                    node.kind.as_str(),
                    "core.variable" | "core.stack" | link::OUT_KIND | link::IN_KIND
                )
                .then_some(1)
            });
            version.map(|v| format!("{}@{v}", node.kind))
        })
        .collect();
    if uses_kv(definition) {
        pins.push(kv_capability(definition).into());
        pins.push(format!("{}@1", wormation_engine::state::KV_KIND));
    }
    if pins.is_empty() {
        return Ok(());
    }
    let compatible:bool=sqlx::query_scalar(
        "SELECT coalesce(bool_and(coalesce(node_capabilities @> $1::text[],false)),false)
         FROM worker_registrations WHERE NOT stopped AND last_seen_at > now() - interval '30 seconds'"
    ).bind(pins).fetch_one(pool).await?;
    if !compatible {
        return Err(Error::Conflict(
            "No compatible worker fleet. Check live workers with wormation-server node-versions before publishing or running this flow.",
        ));
    }
    Ok(())
}

pub async fn publish(
    pool: &PgPool,
    registry: &Registry,
    draft: &store::FlowRow,
    authority: wormation_db::internal_tables::Authority,
) -> Result<store::FlowRow> {
    publish_reviewed(pool, registry, draft, authority, None).await
}

pub async fn publish_reviewed(
    pool: &PgPool,
    registry: &Registry,
    draft: &store::FlowRow,
    authority: wormation_db::internal_tables::Authority,
    expected_timezone: Option<&str>,
) -> Result<store::FlowRow> {
    if draft.archived_at.is_some() {
        return Err(Error::Conflict(
            "restore the archived flow before publishing it",
        ));
    }
    if wormation_db::packages::membership(pool, draft.tenant_id, draft.id)
        .await?
        .is_some()
    {
        return Err(Error::Conflict(
            "publish members together from the package draft",
        ));
    }
    let mut tx = pool.begin().await?;
    crate::packages::check_references(&mut tx, draft.tenant_id, &draft.definition.0).await?;
    tx.commit().await?;
    let prepared = prepare(
        registry,
        &draft.name,
        &draft.definition.0,
        Some(&draft.settings.0),
    )?;
    crate::workflow_chat::validate_publication(&draft.definition.0)?;
    require_capabilities(pool, &draft.definition.0).await?;
    let access = crate::internal_tables::check_execution(
        pool,
        draft.tenant_id,
        &draft.definition.0,
        authority.access,
    )
    .await?;
    versions::publish_reviewed(
        pool,
        draft.tenant_id,
        versions::Publish {
            flow: draft.id,
            draft_version: draft.draft_version,
            published_version: draft.published_version,
            actor: authority.actor,
            registrations: &prepared.registrations,
            credentials: &prepared.credentials,
            table_authority: wormation_db::internal_tables::Authority {
                access,
                ..authority
            },
        },
        expected_timezone,
    )
    .await?
    .ok_or(Error::Conflict(
        "the draft, published version or time zone changed; reload and review the diff",
    ))
}

pub async fn set_active(
    pool: &PgPool,
    registry: &Registry,
    draft: &store::FlowRow,
    authority: wormation_db::internal_tables::Authority,
    enabled: bool,
) -> Result<store::FlowRow> {
    if draft.archived_at.is_some() {
        return Err(Error::Conflict(
            "restore the archived flow before changing activation",
        ));
    }
    let registrations = if enabled {
        let version = draft.published_version.ok_or(Error::Conflict(
            "publish a version before activating the flow",
        ))?;
        let published = versions::get(pool, draft.tenant_id, draft.id, version)
            .await?
            .ok_or(Error::NotFound("published version"))?;
        if uses_kv(&published.definition.0) {
            require_capabilities(pool, &published.definition.0).await?;
        }
        crate::internal_tables::check_execution(
            pool,
            draft.tenant_id,
            &published.definition.0,
            authority.access,
        )
        .await?;
        prepare(
            registry,
            &published.entry.name,
            &published.definition.0,
            Some(&published.settings.0),
        )?
        .registrations
    } else {
        Vec::new()
    };
    versions::set_active(pool, draft, authority.actor, enabled, &registrations)
        .await?
        .ok_or(Error::Conflict(
            "flow activation or publication changed; reload and try again",
        ))
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Patch {
    AddNode {
        #[serde(rename = "type")]
        kind: String,
        id: Option<String>,
        #[serde(default)]
        config: Value,
        position: Option<Coordinates>,
        /// Connect the given node's main output to the added node.
        after: Option<String>,
    },
    RemoveNode {
        node: String,
    },
    SetConfig {
        node: String,
        /// Object keys or array indices. An empty path replaces the whole config.
        #[serde(default)]
        path: Vec<String>,
        value: Value,
    },
    SetNodeDisabled {
        node: String,
        disabled: bool,
    },
    Connect {
        from: String,
        to: String,
        from_port: Option<String>,
        to_port: Option<String>,
    },
    Disconnect {
        from: String,
        to: String,
        from_port: Option<String>,
        to_port: Option<String>,
    },
    /// List all distinct direct targets in priority order, first to last.
    /// Exclude loop body ownership. A move cannot reorder items on an input.
    ReorderOutputs {
        node: String,
        targets: Vec<String>,
    },
    /// Change a node's ID and the references to it. Later operations use the new ID.
    SetNodeId {
        node: String,
        id: String,
    },
    /// Set a node's display name. An empty name shows the node type.
    SetNodeName {
        node: String,
        name: String,
    },
    /// Replace the Markdown description. Empty text clears it.
    SetNodeDescription {
        node: String,
        text: String,
        /// hidden (default), hover, icon or sticky.
        display: Option<String>,
    },
    /// Rename the flow.
    Rename {
        name: String,
    },
    Move {
        node: String,
        position: Coordinates,
    },
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, JsonSchema)]
pub struct Coordinates {
    pub x: f64,
    pub y: f64,
}

impl From<Coordinates> for Position {
    fn from(value: Coordinates) -> Self {
        Self {
            x: value.x,
            y: value.y,
        }
    }
}

/// Apply and save ordered edits. Also reports the node IDs they changed.
pub async fn patch(
    pool: &PgPool,
    registry: &Registry,
    tenant: Uuid,
    (id, expected_draft_version): (Uuid, Option<i64>),
    updates: Vec<Patch>,
    parallel_nodes: Option<bool>,
    authority: wormation_db::internal_tables::Authority,
) -> Result<(store::FlowRow, Vec<Rename>)> {
    let mut original = get(pool, tenant, id).await?;
    if expected_draft_version.is_some_and(|version| version != original.draft_version) {
        return Err(Error::Conflict(
            "draft changed; reload with get_flow and review before retrying",
        ));
    }
    let mut renames = apply_for_workers(
        pool,
        registry,
        &mut original.name,
        &mut original.definition.0,
        updates,
    )
    .await?;
    for rename in &mut renames {
        rename.warnings = node_rename::warnings(pool, &original, &rename.from).await?;
    }
    if let Some(enabled) = parallel_nodes {
        original.settings.0.parallel_nodes = enabled;
    }
    let saved = save_version(
        pool,
        registry,
        tenant,
        Save {
            id: Some(id),
            name: &original.name,
            enabled: original.enabled,
            definition: &original.definition.0,
            settings: parallel_nodes.map(|_| &original.settings.0),
            expected_updated_at: Some(original.updated_at),
        },
        versions::Edit {
            actor: authority.actor,
            table_authority: authority,
            message: "MCP graph edit",
            expected_version: expected_draft_version,
            ..Default::default()
        },
    )
    .await?;
    Ok((saved, renames))
}

/// Apply ordered edits to a private draft. The save operation validates the
/// resulting graph and writes it only if its revision is still current.
pub fn apply(
    name: &mut String,
    definition: &mut FlowDefinition,
    updates: Vec<Patch>,
) -> Result<Vec<Rename>> {
    apply_versioned(&Registry::default(), name, definition, updates)
}

pub fn apply_versioned(
    registry: &Registry,
    name: &mut String,
    definition: &mut FlowDefinition,
    updates: Vec<Patch>,
) -> Result<Vec<Rename>> {
    apply_edits(registry, name, definition, updates, &[])
}

/// MCP add_node chooses the same insertion version as catalog discovery.
pub async fn apply_for_workers(
    pool: &PgPool,
    registry: &Registry,
    name: &mut String,
    definition: &mut FlowDefinition,
    updates: Vec<Patch>,
) -> Result<Vec<Rename>> {
    let mut gated = vec![];
    for kind in gated_kinds() {
        if registry.versioned_writes()
            && updates
                .iter()
                .any(|edit| matches!(edit, Patch::AddNode { kind:k, .. } if k == kind))
            && !supports_current(pool, kind).await?
        {
            gated.push(kind);
        }
    }
    apply_edits(registry, name, definition, updates, &gated)
}

fn apply_edits(
    registry: &Registry,
    name: &mut String,
    definition: &mut FlowDefinition,
    updates: Vec<Patch>,
    gated: &[&str],
) -> Result<Vec<Rename>> {
    if updates.len() > 100 {
        return Err(Error::Invalid(
            "a patch can apply at most 100 operations".into(),
        ));
    }
    let mut renames = Vec::new();
    for edit in updates {
        match edit {
            Patch::AddNode {
                kind,
                id,
                mut config,
                position,
                after,
            } => {
                let id = id.unwrap_or_else(|| new_node_id(&kind, definition));
                if id.trim().is_empty() || definition.node(&id).is_some() {
                    return Err(Error::Invalid(format!(
                        "node ID `{id}` must be nonempty and unique"
                    )));
                }
                let next_position = if let Some(after) = after {
                    let position = definition
                        .node(&after)
                        .ok_or_else(|| missing(&after))?
                        .position;
                    definition.edges.push(Edge::new(after, id.clone()));
                    position.map(|previous| Position {
                        x: previous.x + 300.0,
                        y: previous.y,
                    })
                } else {
                    None
                };
                let position = position
                    .map(Position::from)
                    .or(next_position)
                    .unwrap_or(Position {
                        x: 100.0,
                        y: 100.0 + definition.nodes.len() as f64 * 150.0,
                    });
                if kind == "core.log"
                    && gated.contains(&kind.as_str())
                    && ["level", "message", "conditions"]
                        .iter()
                        .any(|key| config.get(key).is_some())
                {
                    return Err(Error::Conflict(
                        "Upgrade all online workers before adding Log v3 messages",
                    ));
                }
                if gated.contains(&kind.as_str()) && gated_version(&kind) == 1 {
                    if kind == wormation_engine::cache::KIND {
                        return Err(Error::Conflict(
                            "Upgrade all online workers before adding Cache",
                        ));
                    }
                    if kind == wormation_engine::state::KV_KIND {
                        return Err(Error::Conflict(
                            "Upgrade all online workers before adding KV Store",
                        ));
                    }
                    return Err(Error::Conflict(
                        "Upgrade all online workers before adding Link Out or Link In",
                    ));
                }
                // Match the editor's initial Get choice only when creating a node.
                if kind == wormation_engine::state::KV_KIND
                    && config["operation"].as_str().unwrap_or("get") == "get"
                    && config.get("getOutput").is_none()
                    && (config.is_object() || config.is_null())
                {
                    config["getOutput"] = json!("value");
                }
                definition.nodes.push(Node {
                    id,
                    behavior_version: if gated.contains(&kind.as_str()) {
                        Some(gated_version(&kind) - 1)
                    } else {
                        registry.insertion_version(&kind)
                    },
                    kind,
                    name: String::new(),
                    description: None,
                    pin_data: Default::default(),
                    config,
                    disabled: false,
                    settings: NodeSettings::default(),
                    position: Some(position),
                });
            }
            Patch::RemoveNode { node } => {
                let index = definition
                    .nodes
                    .iter()
                    .position(|existing| existing.id == node)
                    .ok_or_else(|| missing(&node))?;
                definition.nodes.remove(index);
                definition
                    .edges
                    .retain(|edge| edge.from != node && edge.to != node);
            }
            Patch::SetConfig { node, path, value } => {
                let config = &mut node_mut(definition, &node)?.config;
                let mut target = config;
                for part in path {
                    if target.is_null() {
                        *target = json!({});
                    }
                    target = match target {
                        Value::Object(object) => object.entry(part).or_insert(Value::Null),
                        Value::Array(items) => part
                            .parse::<usize>()
                            .ok()
                            .and_then(|index| items.get_mut(index))
                            .ok_or_else(|| {
                                Error::Invalid(format!(
                                    "invalid array index `{part}` in node `{node}`"
                                ))
                            })?,
                        _ => {
                            return Err(Error::Invalid(format!(
                                "config path `{part}` cannot select a field in node `{node}`"
                            )));
                        }
                    }
                }
                *target = value;
            }
            Patch::SetNodeDisabled { node, disabled } => {
                node_mut(definition, &node)?.disabled = disabled;
            }
            Patch::Connect {
                from,
                to,
                from_port,
                to_port,
            } => definition.edges.push(edge(from, to, from_port, to_port)),
            Patch::Disconnect {
                from,
                to,
                from_port,
                to_port,
            } => {
                let edge = edge(from, to, from_port, to_port);
                let index = definition
                    .edges
                    .iter()
                    .position(|candidate| candidate == &edge)
                    .ok_or_else(|| {
                        Error::Invalid(format!(
                            "connection from `{}` to `{}` not found",
                            edge.from, edge.to
                        ))
                    })?;
                definition.edges.remove(index);
            }
            Patch::ReorderOutputs { node, targets } => {
                reorder_outputs(definition, &node, &targets)?;
            }
            Patch::SetNodeId { node, id } => {
                renames.push(node_rename::rename(definition, &node, &id)?);
            }
            Patch::SetNodeName { node, name } => {
                node_rename::validate_name(&name)?;
                node_mut(definition, &node)?.name = name;
            }
            Patch::SetNodeDescription {
                node,
                text,
                display,
            } => {
                node_mut(definition, &node)?.description =
                    wormation_engine::NodeDescription::new(&node, text, display)
                        .map_err(|error| Error::Invalid(error.to_string()))?;
            }
            Patch::Rename { name: replacement } => *name = replacement,
            Patch::Move { node, position } => {
                node_mut(definition, &node)?.position = Some(position.into())
            }
        }
    }
    Ok(renames)
}

fn reorder_outputs(graph: &mut FlowDefinition, node: &str, targets: &[String]) -> Result<()> {
    let owns_body = matches!(
        graph.node(node).ok_or_else(|| missing(node))?.kind.as_str(),
        wormation_engine::LOOP_KIND | wormation_engine::cache::KIND
    );
    let mut slots = Vec::new();
    let mut by_target = HashMap::new();
    for (index, edge) in graph.edges.iter().enumerate() {
        if edge.from != node || (owns_body && edge.from_port == "body") {
            continue;
        }
        if by_target.insert(edge.to.as_str(), index).is_some() {
            return Err(Error::Invalid(format!(
                "multiple connections from `{node}` to `{}` cannot be ranked separately",
                edge.to
            )));
        }
        slots.push(index);
    }
    let invalid = || {
        Error::Invalid(format!(
            "list all outgoing targets of `{node}` exactly once (at least two)"
        ))
    };
    if slots.len() < 2 || targets.len() != slots.len() {
        return Err(invalid());
    }
    // The last ready successor pushed is visited first. Only refill this source's slots.
    let mut order: Vec<_> = (0..graph.edges.len()).collect();
    for (&slot, target) in slots.iter().rev().zip(targets) {
        order[slot] = by_target.remove(target.as_str()).ok_or_else(invalid)?;
    }
    // A moved edge can cross a different source feeding the same input.
    // Original indices must still increase within every input.
    let mut last = HashMap::new();
    for &index in &order {
        let edge = &graph.edges[index];
        if last
            .insert((&edge.to, &edge.to_port), index)
            .is_some_and(|previous| previous > index)
        {
            return Err(Error::Invalid(format!(
                "moving this branch would change the item order at {} · {}",
                edge.to, edge.to_port
            )));
        }
    }
    let replacements: Vec<_> = slots
        .iter()
        .map(|&slot| graph.edges[order[slot]].clone())
        .collect();
    for (slot, edge) in slots.into_iter().zip(replacements) {
        graph.edges[slot] = edge;
    }
    Ok(())
}

fn edge(from: String, to: String, source: Option<String>, target: Option<String>) -> Edge {
    let source = source
        .filter(|port| !port.is_empty())
        .unwrap_or_else(|| wormation_engine::MAIN_PORT.into());
    let target = target
        .filter(|port| !port.is_empty())
        .unwrap_or_else(|| wormation_engine::MAIN_PORT.into());
    Edge::new(from, to).ports(&source, &target)
}

fn new_node_id(kind: &str, definition: &FlowDefinition) -> String {
    let name = kind
        .rsplit('.')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or("node");
    (1..)
        .map(|suffix| format!("{name}{suffix}"))
        .find(|id| definition.node(id).is_none())
        .expect("finite graph")
}

fn missing(id: &str) -> Error {
    Error::Invalid(format!("node `{id}` not found"))
}

fn node_mut<'a>(definition: &'a mut FlowDefinition, id: &str) -> Result<&'a mut Node> {
    definition
        .nodes
        .iter_mut()
        .find(|node| node.id == id)
        .ok_or_else(|| missing(id))
}
