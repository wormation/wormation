use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use wormation_db::{
    PgPool, Uuid, queue,
    retention::{FlowSettings, FlowTimezone},
    runs as store,
};
use wormation_engine::{FlowDefinition, NodeCatalog};
use wormation_nodes::Registry;

use crate::{Error, Result, events::RunEvents, flows};
use std::time::Duration;

pub async fn wait(
    pool: &PgPool,
    events: &RunEvents,
    tenant: Uuid,
    id: Uuid,
    seconds: u32,
) -> Result<store::RunSummary> {
    let mut notifications = events.subscribe();
    let deadline = tokio::time::sleep(Duration::from_secs(u64::from(seconds.min(30))));
    tokio::pin!(deadline);
    let mut tick = tokio::time::interval(Duration::from_secs(2));
    tick.tick().await;
    loop {
        let run = store::status(pool, tenant, id)
            .await?
            .ok_or(Error::NotFound("run"))?;
        if run.status.is_final() || seconds == 0 {
            return Ok(run);
        }
        loop {
            tokio::select! {
                _ = &mut deadline => return store::status(pool, tenant, id).await?.ok_or(Error::NotFound("run")),
                _ = tick.tick() => break,
                result = notifications.recv() => {
                    if result.map_or(true, |run| run == id) { break; }
                }
            }
        }
    }
}

pub struct Start<'a> {
    pub flow: Uuid,
    pub draft: Option<&'a FlowDefinition>,
    pub trace_detail: bool,
    pub trigger_node: Option<&'a str>,
    pub target_node: Option<&'a str>,
    pub stop_before_target: bool,
    pub pinned_input: bool,
    pub reuse_run: Option<Uuid>,
    pub historical: Option<HistoricalSource<'a>>,
    pub breakpoint_nodes: &'a [String],
    pub settings: Option<&'a FlowSettings>,
    pub input: &'a Value,
}

#[derive(Clone, Copy)]
pub struct HistoricalSource<'a> {
    pub run: Uuid,
    pub node: &'a str,
    pub mode: HistoricalMode,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HistoricalMode {
    TestNode,
    ReuseOutput,
}

pub async fn start(
    pool: &PgPool,
    registry: &Registry,
    tenant: Uuid,
    input: Start<'_>,
) -> Result<Uuid> {
    start_authorized(pool, registry, tenant, input, Default::default()).await
}

pub async fn start_authorized(
    pool: &PgPool,
    registry: &Registry,
    tenant: Uuid,
    input: Start<'_>,
    authority: wormation_db::internal_tables::Authority,
) -> Result<Uuid> {
    start_with_preview(pool, registry, tenant, input, authority, None).await
}

pub async fn start_with_preview(
    pool: &PgPool,
    registry: &Registry,
    tenant: Uuid,
    input: Start<'_>,
    authority: wormation_db::internal_tables::Authority,
    preview: Option<(Uuid, crate::agent_preview::Options)>,
) -> Result<Uuid> {
    if let Some((actor, options)) = preview {
        let (graph, snapshot) =
            crate::agent_preview::prepare(pool, tenant, actor, &input, options).await?;
        let settings = FlowSettings {
            environment: input.settings.and_then(|s| s.environment.clone()),
            timezone: input.settings.and_then(|s| s.timezone),
            ..Default::default()
        };
        return start_inner(
            pool,
            registry,
            tenant,
            Start {
                draft: Some(&graph),
                settings: Some(&settings),
                trace_detail: false,
                ..input
            },
            authority,
            Some(&snapshot),
        )
        .await;
    }
    start_inner(pool, registry, tenant, input, authority, None).await
}

async fn start_inner(
    pool: &PgPool,
    registry: &Registry,
    tenant: Uuid,
    input: Start<'_>,
    authority: wormation_db::internal_tables::Authority,
    agent_preview: Option<&Value>,
) -> Result<Uuid> {
    if wormation_db::packages::membership(pool, tenant, input.flow)
        .await?
        .is_some()
    {
        return Err(Error::Conflict(
            "run package members through an entry point or the package draft test",
        ));
    }
    let saved = flows::get(pool, tenant, input.flow).await?;
    let mut draft_settings = input.settings.cloned();
    if let Some(settings) = &mut draft_settings {
        // Old clients omit the field. New clients echo UTC for a legacy draft.
        // Neither round trip changes which saved version the run executes.
        settings.timezone = match (settings.timezone, saved.settings.timezone) {
            (None, stored) => stored,
            (Some(FlowTimezone::Fixed(chrono_tz::UTC)), None) => None,
            (requested, _) => requested,
        };
    }
    if saved.archived_at.is_some() {
        return Err(Error::Conflict(
            "restore the archived flow before starting a run",
        ));
    }
    let definition = input.draft.unwrap_or(&saved.definition.0);
    let historical = input.historical;
    if input.pinned_input
        && (input.draft.is_none()
            || input.stop_before_target
            || input.reuse_run.is_some()
            || historical.is_some()
            || !input.breakpoint_nodes.is_empty()
            || input.target_node.is_none())
    {
        return Err(Error::Invalid("Pinned input requires a draft target without history, reuse, breakpoints or stop-before".into()));
    }
    let reuse_pins = if let Some(id) = input.reuse_run {
        queue::uses_pinned_input(pool, tenant, input.flow, id).await?
    } else {
        false
    };
    let mut planned_trigger = input.trigger_node;
    let plan = if let Some(target) = input.target_node.filter(|_| {
        input.pinned_input
            || reuse_pins
            || (input.stop_before_target
                && definition
                    .nodes
                    .iter()
                    .any(|n| !n.disabled && !n.pin_data.is_empty()))
    }) {
        if planned_trigger.is_none() {
            let path = definition.path_to(target);
            let mut candidates = definition
                .nodes
                .iter()
                .filter(|n| path.contains(n.id.as_str()) && registry.is_trigger(&n.kind));
            planned_trigger = candidates.next().map(|n| n.id.as_str());
            if candidates.next().is_some() {
                return Err(Error::Invalid(
                    "choose which upstream trigger to use for loading input".into(),
                ));
            }
        }
        planned_trigger.and_then(|id| definition.pin_plan(id, target, !input.stop_before_target))
    } else {
        None
    };
    if input.pinned_input && !plan.as_ref().is_some_and(|p| p.direct && p.has_items) {
        return Err(Error::Invalid(
            "Test requires nonempty direct pinned input".into(),
        ));
    }
    if reuse_pins && plan.is_none() {
        return Err(Error::Conflict("Pinned inputs changed; use Load input"));
    }
    if plan.is_some()
        && !wormation_db::workers::supports(pool, wormation_engine::PIN_INPUT_CAPABILITY).await?
    {
        return Err(Error::Conflict(
            "Upgrade all online workers before using pinned input",
        ));
    }
    let owners = definition
        .cache_owners()
        .map_err(|e| Error::Invalid(e.to_string()))?;
    let mut table_scope = plan
        .as_ref()
        .map(|p| p.steps.difference(&p.sources).copied().collect())
        .or_else(|| {
            input
                .historical
                .filter(|source| source.mode == HistoricalMode::TestNode)
                .map(|source| definition.run_scope(source.node, false))
                .or_else(|| {
                    input
                        .target_node
                        .filter(|_| input.stop_before_target)
                        .map(|target| definition.run_scope(target, true))
                })
        });
    if let Some(scope) = &mut table_scope {
        for (&step, &frame) in &owners {
            if scope.contains(frame) {
                scope.insert(step);
            }
        }
    }
    crate::internal_tables::check_execution_scope(
        pool,
        tenant,
        definition,
        authority.access,
        table_scope.as_ref(),
    )
    .await?;
    if !input.breakpoint_nodes.is_empty()
        && (input.draft.is_none()
            || input.stop_before_target
            || input.breakpoint_nodes.len() > 50
            || input.breakpoint_nodes.iter().any(|id| {
                owners.contains_key(id.as_str())
                    || definition
                        .node(id)
                        .is_none_or(|node| node.kind == "core.note")
            }))
    {
        return Err(Error::Invalid(
            "breakpoints require a draft test and up to 50 valid node IDs".into(),
        ));
    }
    if historical.is_some()
        && (input.draft.is_none()
            || input.stop_before_target
            || input.target_node.is_some()
            || input.reuse_run.is_some())
    {
        return Err(Error::Invalid(
            "recorded data requires a draft without other target or reuse options".into(),
        ));
    }
    if input.reuse_run.is_some() && input.target_node.is_none() {
        return Err(Error::Invalid(
            "reusing output requires a target node".into(),
        ));
    }
    let history_test = historical.filter(|source| source.mode == HistoricalMode::TestNode);
    if let Some(source) = history_test {
        let target = definition
            .node(source.node)
            .ok_or(Error::NotFound("target node"))?;
        if registry.is_trigger(&target.kind)
            || target.kind == "core.note"
            || target.disabled
            || !target.pin_data.is_empty()
        {
            return Err(Error::Invalid(
                "testing with recorded input requires an enabled, unpinned non-trigger node".into(),
            ));
        }
        definition
            .validate_through(registry, source.node)
            .map_err(|error| Error::Invalid(error.to_string()))?;
    } else if let Some(plan) = &plan {
        let target = input
            .target_node
            .and_then(|id| definition.node(id))
            .filter(|n| !registry.is_trigger(&n.kind) && n.kind != "core.note")
            .ok_or_else(|| Error::Invalid("Pinned input requires a non-trigger target".into()))?;
        if input.draft.is_none()
            || (input.stop_before_target && input.reuse_run.is_some())
            || (!input.stop_before_target && (target.disabled || !target.pin_data.is_empty()))
        {
            return Err(Error::Invalid(
                "Load a draft without reuse; test an enabled, unpinned node".into(),
            ));
        }
        definition
            .validate_pin_plan(registry, &target.id, plan)
            .map_err(|e| Error::Invalid(e.to_string()))?;
    } else if input.stop_before_target {
        let target = input
            .target_node
            .and_then(|id| definition.node(id))
            .filter(|node| !registry.is_trigger(&node.kind))
            .ok_or_else(|| Error::Invalid("loading input requires a non-trigger target".into()))?;
        if input.draft.is_none() || input.reuse_run.is_some() {
            return Err(Error::Invalid(
                "loading input requires a draft without run reuse".into(),
            ));
        }
        definition
            .validate_before(registry, &target.id)
            .map_err(|error| Error::Invalid(error.to_string()))?;
    } else {
        flows::validate(registry, definition)?;
    }
    flows::require_capabilities(pool, definition).await?;
    if definition
        .nodes
        .iter()
        .any(|n| n.kind == "ai.agent" && !n.config["skills"].is_null())
    {
        wormation_db::agent_skills::validate_nodes(
            &mut *pool.acquire().await?,
            tenant,
            definition.nodes.iter().filter(|n| {
                plan.as_ref().is_none_or(|p| {
                    let id = owners.get(n.id.as_str()).copied().unwrap_or(&n.id);
                    p.steps.contains(id) && !p.sources.contains(id)
                })
            }),
        )
        .await?;
    }
    wormation_db::flows::validate_error_flow(pool, tenant, Some(input.flow), input.settings)
        .await?;
    let reuse_target = historical.map(|source| source.node).or(input.target_node);
    let path = if let Some(target) = reuse_target {
        if owners.contains_key(target) {
            return Err(Error::Invalid(
                "Run the Cache frame instead of an enclosed step".into(),
            ));
        }
        if definition.node(target).is_none() {
            return Err(Error::NotFound("target node"));
        }
        Some(definition.path_to(target))
    } else {
        None
    };
    // Replayed ancestors, disabled steps and pinned data need no live credentials.
    let executing = definition.nodes.iter().filter(|node| {
        let id = owners.get(node.id.as_str()).copied().unwrap_or(&node.id);
        if plan.as_ref().is_some_and(|p| !p.steps.contains(id)) {
            return false;
        }
        if node.disabled || !node.pin_data.is_empty() {
            return false;
        }
        if input.reuse_run.is_some() || history_test.is_some() {
            return reuse_target == Some(id);
        }
        if historical.is_some() {
            return !path.as_ref().is_some_and(|ids| ids.contains(id));
        }
        path.as_ref().is_none_or(|ids| ids.contains(id))
            && !(input.stop_before_target && input.target_node == Some(id))
    });
    let warnings =
        crate::node_diagnostics::credentials_for_nodes(pool, tenant, registry, executing).await?;
    if let Some(message) = definition.nodes.iter().find_map(|n| warnings.get(&n.id)) {
        return Err(Error::Invalid(message.clone()));
    }
    let mut tx = if historical.is_some() || input.reuse_run.is_some() {
        Some(pool.begin().await.map_err(wormation_db::DbError::from)?)
    } else {
        None
    };
    let source_id = historical.map(|source| source.run).or(input.reuse_run);
    let source = if let (Some(tx), Some(id)) = (&mut tx, source_id) {
        let source = queue::reuse_source(&mut **tx, tenant, input.flow, id, historical.is_some())
            .await?
            .ok_or(Error::Conflict(
                "select a finished run with retained output from this flow",
            ))?;
        if input.reuse_run.is_some() && source.pinned_input != reuse_pins {
            return Err(Error::Conflict("Input checkpoint changed; use Load input"));
        }
        Some(source)
    } else {
        None
    };
    let historical_trigger = if let (Some(_), Some(source)) = (historical, source.as_ref()) {
        let trigger = source
            .definition
            .select_trigger(registry, source.trigger_node.as_deref())
            .map_err(|error| Error::Invalid(error.to_string()))?;
        if input.trigger_node.is_some_and(|id| id != trigger.id) {
            return Err(Error::Conflict(
                "select the trigger recorded in the source run",
            ));
        }
        Some(trigger.id.as_str())
    } else {
        None
    };
    let trigger_node = match (
        historical_trigger.or(planned_trigger),
        path.as_ref().filter(|_| input.stop_before_target),
    ) {
        (None, Some(path)) => {
            let mut candidates = definition
                .nodes
                .iter()
                .filter(|node| path.contains(node.id.as_str()) && registry.is_trigger(&node.kind));
            let trigger = candidates.next().ok_or_else(|| {
                Error::Invalid("connect the target node to a trigger before loading input".into())
            })?;
            if candidates.next().is_some() {
                return Err(Error::Invalid(
                    "choose which upstream trigger to use for loading input".into(),
                ));
            }
            Some(trigger.id.as_str())
        }
        (trigger, _) => trigger,
    };
    let trigger = definition
        .select_trigger(registry, trigger_node)
        .map_err(|error| Error::Invalid(error.to_string()))?;
    if path
        .as_ref()
        .is_some_and(|path| !path.contains(trigger.id.as_str()))
    {
        return Err(Error::Invalid(
            "select a trigger that reaches the target node".into(),
        ));
    }
    let settings = draft_settings.as_ref().unwrap_or(&saved.settings.0);
    let start = queue::Start {
        agent_preview,
        node: Some(&trigger.id),
        settings: Some(settings),
        stop_node: history_test.map(|source| source.node).or(input.target_node),
        stop_before_target: input.stop_before_target,
        pinned_input: plan.is_some(),
        trace_detail: (input.trace_detail && input.draft.is_some())
            || !input.breakpoint_nodes.is_empty(),
        history_source: historical.map(|source| (source.run, source.node)),
        breakpoint_nodes: input.breakpoint_nodes,
        table_authority: authority,
        version: (definition == &saved.definition.0 && settings == &saved.settings.0)
            .then_some(saved.draft_version),
        ..queue::Start::new("manual", queue::RunMode::Manual)
    };
    let (Some(source_id), Some(source), Some(mut tx)) = (source_id, source, tx) else {
        // Snapshot a manual tick once so $run.input, retries and the trigger agree.
        let tick;
        let run_input = if trigger.kind == wormation_triggers::CRON
            && trigger.pin_data.is_empty()
            && plan
                .as_ref()
                .is_none_or(|p| p.steps.contains(trigger.id.as_str()))
            && (input.input.is_null() || input.input.as_object().is_some_and(|o| o.is_empty()))
        {
            let mut cron = wormation_triggers::Cron::parse(&trigger.config)
                .map_err(|error| Error::Invalid(error.to_string()))?;
            if cron.timezone.is_none() {
                cron.timezone = Some(settings.draft_timezone(pool, tenant).await?.name().into());
            }
            let now = Utc::now();
            tick = cron
                .input(now, now)
                .map_err(|error| Error::Invalid(error.to_string()))?;
            &tick
        } else {
            input.input
        };
        return queue::enqueue(pool, tenant, input.flow, start, run_input, Some(definition))
            .await?
            .ok_or(Error::NotFound("flow"));
    };
    let (Some(mut path), Some(target)) = (path, reuse_target) else {
        return Err(Error::Invalid(
            "reusing output requires a target node".into(),
        ));
    };
    if let Some(plan) = &plan {
        let old = source.definition.pin_plan(&trigger.id, target, true);
        // A new pin can shorten the path. `compatible` checks that it changes no data.
        if !old.is_some_and(|p| p.steps.is_superset(&plan.steps)) {
            return Err(Error::Conflict(
                "Pinned input wiring changed; use Load input",
            ));
        }
        path.clone_from(&plan.steps);
    }
    if historical.is_none() || history_test.is_some() {
        path.remove(target);
    }
    if definition
        .nodes
        .iter()
        .any(|node| node.kind == wormation_engine::APPROVAL_KIND && path.contains(node.id.as_str()))
    {
        return Err(Error::Conflict(
            "upstream approvals cannot be reused; run the flow from its trigger to test this path",
        ));
    }
    let old_trigger = source
        .definition
        .select_trigger(registry, source.trigger_node.as_deref())
        .map_err(|error| Error::Invalid(error.to_string()))?;
    let changed_pins = compatible(
        definition,
        &source.definition,
        &path,
        source.manual,
        plan.as_ref(),
    )
    .filter(|_| {
        old_trigger.id == trigger.id
            && definition
                .incoming(target)
                .eq(source.definition.incoming(target))
    })
    .ok_or(Error::Conflict(
        "the upstream graph or trigger changed; use Load input",
    ))?;
    if !changed_pins.is_empty() {
        let (ids, pins): (Vec<_>, Vec<_>) = changed_pins
            .iter()
            .map(|node| (node.id.as_str(), sqlx::types::Json(&node.pin_data)))
            .unzip();
        if !queue::pins_match_output(&mut tx, tenant, source_id, &ids, &pins).await? {
            return Err(Error::Conflict(
                "a pinned output differs from the source run; use Load input",
            ));
        }
    }
    let ancestors: Vec<_> = path.into_iter().collect();
    if historical.is_some() {
        let same_target = definition
            .node(target)
            .zip(source.definition.node(target))
            .is_some_and(|(current, old)| {
                current.kind == old.kind
                    && current.behavior_version == old.behavior_version
                    && registry.input_ports(current) == registry.input_ports(old)
            });
        if !same_target {
            return Err(Error::Conflict(
                "the source node type or input ports changed",
            ));
        }
        if source.environment.as_deref()
            != start
                .settings
                .and_then(|settings| settings.environment.as_deref())
        {
            return Err(Error::Conflict("the execution environment changed"));
        }
        let (missing, binary) =
            queue::historical_payload_state(&mut tx, tenant, source_id, &ancestors).await?;
        if missing {
            return Err(Error::Conflict(
                "the source run is missing retained output items",
            ));
        }
        if binary {
            return Err(Error::Conflict(
                "recorded data containing binary file references cannot be reused",
            ));
        }
        let states = queue::node_states(&mut *tx, tenant, source_id).await?;
        if history_test.is_some() {
            let has_input = definition.incoming(target).any(|edge| {
                states
                    .iter()
                    .any(|state| state.node_id == edge.from && state.count(&edge.from_port) > 0)
            });
            if !has_input {
                return Err(Error::Conflict("the recorded input contains no items"));
            }
        } else if !states.iter().any(|state| {
            state.node_id == target
                && (state.status == wormation_db::RunStatus::Succeeded
                    || (state.status == wormation_db::RunStatus::Skipped
                        && definition.node(target).is_some_and(|node| node.disabled)
                        && state.item_counts.0.values().any(|&count| count > 0)))
        }) {
            return Err(Error::Conflict(
                "the source node has no completed output checkpoint",
            ));
        }
    }
    let run = queue::enqueue(
        &mut *tx,
        tenant,
        input.flow,
        start,
        &source.input,
        Some(definition),
    )
    .await?
    .ok_or(Error::NotFound("flow"))?;
    let (variables, timezone): (sqlx::types::Json<Value>,String) =
        sqlx::query_as("SELECT variables,coalesce(settings->>'timezone','UTC') FROM runs WHERE tenant_id = $1 AND id = $2")
            .bind(tenant)
            .bind(run)
            .fetch_one(&mut *tx)
            .await
            .map_err(wormation_db::DbError::from)?;
    if source.timezone != timezone {
        return Err(Error::Conflict(
            "the flow time zone changed; use Load input",
        ));
    }
    if source.variables.0 != variables.0 {
        return Err(Error::Conflict(
            "environment variables changed; use Load input",
        ));
    }
    let copied = queue::copy_completed(
        &mut tx,
        tenant,
        run,
        source_id,
        Some(&ancestors),
        historical.is_some(),
    )
    .await?;
    if copied != ancestors.len() as u64 {
        return Err(Error::Conflict(
            "the source run did not finish all upstream nodes; use Load input",
        ));
    }
    tx.commit().await.map_err(wormation_db::DbError::from)?;
    Ok(run)
}

/// Returns the nodes whose pins changed since the source run, or `None` if its output
/// cannot stand in for the current path. The caller compares those pins with that output.
fn compatible<'a>(
    current: &'a FlowDefinition,
    old: &FlowDefinition,
    path: &std::collections::HashSet<&str>,
    source_manual: bool,
    plan: Option<&wormation_engine::PinPlan<'_>>,
) -> Option<Vec<&'a wormation_engine::Node>> {
    let mut changed_pins = Vec::new();
    for id in path {
        let (a, b) = current.node(id).zip(old.node(id))?;
        // A body is connected by an outgoing ownership edge, so path_to
        // alone cannot detect an edited or reordered private step.
        if a.kind == wormation_engine::cache::KIND
            && current.cache_steps(id).ok()? != old.cache_steps(id).ok()?
        {
            return None;
        }
        let source = plan.is_some_and(|p| p.sources.contains(id));
        if a.kind != b.kind
            || a.behavior_version != b.behavior_version
            || (!source && !current.incoming(id).eq(old.incoming(id)))
        {
            return None;
        }
        // Production runs ignore pins, so their source node ran for real.
        let same_pin = if source_manual {
            a.pin_data == b.pin_data
        } else {
            a.pin_data.is_empty()
        };
        if same_pin {
            let same_step =
                a.disabled == b.disabled && a.config == b.config && a.settings == b.settings;
            if if source { b.disabled } else { !same_step } {
                return None;
            }
        } else if a.pin_data.is_empty() || a.disabled || b.disabled {
            return None;
        } else {
            // A pin replaces the node, so its own configuration no longer matters.
            changed_pins.push(a);
        }
    }
    Some(changed_pins)
}

pub async fn get(pool: &PgPool, tenant: Uuid, id: Uuid) -> Result<store::RunRow> {
    store::get(pool, tenant, id)
        .await?
        .ok_or(Error::NotFound("run"))
}

pub async fn list(
    pool: &PgPool,
    tenant: Uuid,
    flow: Uuid,
    limit: i64,
    offset: i64,
) -> Result<(Vec<store::RunSummary>, i64)> {
    Ok(store::list(pool, tenant, flow, limit, offset).await?)
}

#[derive(Default)]
pub struct ListExecutions<'a> {
    pub flow_id: Option<&'a str>,
    pub status: Option<&'a str>,
    pub source: Option<&'a str>,
    pub from: Option<&'a str>,
    pub to: Option<&'a str>,
    pub cursor: Option<&'a str>,
    pub limit: u32,
}

#[derive(Serialize)]
pub struct ExecutionPage {
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub executions: Vec<store::ExecutionRow>,
    pub summary: Option<store::ExecutionStats>,
    pub next_cursor: Option<String>,
}

#[derive(Deserialize, PartialEq, Serialize)]
struct ExecutionSelection {
    tenant: Uuid,
    flow_id: Option<Uuid>,
    status: Option<String>,
    source: Option<String>,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Serialize)]
struct ExecutionWindow {
    from: DateTime<Utc>,
    to: DateTime<Utc>,
}

#[derive(Deserialize, Serialize)]
struct ExecutionCursor {
    selection: ExecutionSelection,
    window: ExecutionWindow,
    before: store::ExecutionKey,
}

impl ExecutionCursor {
    fn decode(value: &str) -> Result<Self> {
        let invalid =
            || Error::Invalid("invalid executions cursor; start from the first page".into());
        if value.len() > 1024 {
            return Err(invalid());
        }
        let bytes = URL_SAFE_NO_PAD.decode(value).map_err(|_| invalid())?;
        serde_json::from_slice(&bytes).map_err(|_| invalid())
    }

    fn encode(
        selection: ExecutionSelection,
        window: ExecutionWindow,
        before: store::ExecutionKey,
    ) -> String {
        let cursor = Self {
            selection,
            window,
            before,
        };
        URL_SAFE_NO_PAD
            .encode(serde_json::to_vec(&cursor).expect("execution cursor fields serialize"))
    }
}

fn execution_filter<'a>(
    tenant: Uuid,
    input: &ListExecutions<'a>,
) -> Result<(
    store::ExecutionFilter<'a>,
    ExecutionSelection,
    Option<store::ExecutionKey>,
)> {
    let flow_id = input
        .flow_id
        .map(|id| {
            id.parse()
                .map_err(|_| Error::Invalid("expected a flow UUID".into()))
        })
        .transpose()?;
    if input.status.is_some_and(|status| {
        !matches!(
            status,
            "queued" | "running" | "waiting" | "succeeded" | "failed" | "cancelled"
        )
    }) {
        return Err(Error::Invalid("invalid execution status".into()));
    }
    if input.source.is_some_and(|source| {
        source.is_empty()
            || source.len() > 64
            || !source.bytes().all(|ch| {
                ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, b'-' | b'_' | b'.')
            })
    }) {
        return Err(Error::Invalid("invalid execution trigger source".into()));
    }
    let selection = ExecutionSelection {
        tenant,
        flow_id,
        status: input.status.map(str::to_owned),
        source: input.source.map(str::to_owned),
    };
    let cursor = input.cursor.map(ExecutionCursor::decode).transpose()?;
    let parse_time = |value: &str| {
        DateTime::parse_from_rfc3339(value)
            .map(|time| time.with_timezone(&Utc))
            .map_err(|_| Error::Invalid("execution bounds must be RFC 3339 timestamps".into()))
    };
    let requested = match (input.from, input.to) {
        (Some(from), Some(to)) => Some(ExecutionWindow {
            from: parse_time(from)?,
            to: parse_time(to)?,
        }),
        (None, None) => None,
        _ => {
            return Err(Error::Invalid(
                "provide both from and to for an execution range".into(),
            ));
        }
    };
    let window = cursor
        .as_ref()
        .map(|cursor| cursor.window)
        .or(requested)
        .unwrap_or_else(|| {
            let to = Utc::now();
            ExecutionWindow {
                from: to - TimeDelta::days(1),
                to,
            }
        });
    let max_days = if cursor.is_some() { 33 } else { 31 };
    if window.from >= window.to || window.to - window.from > TimeDelta::days(max_days) {
        return Err(Error::Invalid(
            "execution range must be positive and no longer than 31 days".into(),
        ));
    }
    if cursor.as_ref().is_some_and(|cursor| {
        cursor.selection != selection
            || requested.is_some_and(|requested| requested != window)
            || cursor.before.created_at < window.from
            || cursor.before.created_at >= window.to
    }) {
        return Err(Error::Invalid(
            "executions cursor does not match the filters; start from the first page".into(),
        ));
    }
    let filter = store::ExecutionFilter {
        tenant,
        from: window.from,
        to: window.to,
        flow: flow_id,
        status: input.status,
        source: input.source,
    };
    Ok((filter, selection, cursor.map(|c| c.before)))
}

pub async fn execution_statistics(
    pool: &PgPool,
    tenant: Uuid,
    input: ListExecutions<'_>,
) -> Result<store::ExecutionStatistics> {
    if input.cursor.is_some() || input.limit != 0 {
        return Err(Error::Invalid("statistics do not accept pagination".into()));
    }
    let (filter, _, _) = execution_filter(tenant, &input)?;
    Ok(store::execution_statistics(pool, filter).await?)
}

pub async fn list_executions(
    pool: &PgPool,
    tenant: Uuid,
    input: ListExecutions<'_>,
) -> Result<ExecutionPage> {
    let (mut filter, selection, before) = execution_filter(tenant, &input)?;
    let limit = if input.limit == 0 {
        20
    } else {
        input.limit.min(100)
    };
    let (mut executions, summary) =
        store::execution_page(pool, &mut filter, before, i64::from(limit) + 1).await?;
    for row in &mut executions {
        row.worker_id = row.worker_id.take().filter(|id| !id.trim().is_empty());
    }
    let window = ExecutionWindow {
        from: filter.from,
        to: filter.to,
    };
    let next_cursor = if executions.len() > limit as usize {
        executions.pop();
        executions.last().map(|row| {
            ExecutionCursor::encode(
                selection,
                window,
                store::ExecutionKey {
                    id: row.id,
                    created_at: row.created_at,
                },
            )
        })
    } else {
        None
    };
    Ok(ExecutionPage {
        from: window.from,
        to: window.to,
        executions,
        summary,
        next_cursor,
    })
}

pub async fn state(
    pool: &PgPool,
    tenant: Uuid,
    id: Uuid,
) -> Result<Option<(store::RunSummary, Vec<queue::NodeState>)>> {
    let Some(run) = store::status(pool, tenant, id).await? else {
        return Ok(None);
    };
    Ok(Some((run, queue::node_states(pool, tenant, id).await?)))
}

pub async fn cancel(pool: &PgPool, tenant: Uuid, id: Uuid) -> Result<wormation_db::RunStatus> {
    store::request_cancel(pool, tenant, id)
        .await?
        .ok_or(Error::Conflict("run is not active"))
}

pub async fn continue_breakpoint(
    pool: &PgPool,
    tenant: Uuid,
    run: Uuid,
    pause: Uuid,
) -> Result<()> {
    if !queue::continue_breakpoint(pool, tenant, run, pause).await? {
        return Err(Error::Conflict("that breakpoint pause is no longer active"));
    }
    Ok(())
}

#[derive(Clone, Copy, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RetryFrom {
    Start,
    FailedNode,
}

pub async fn retry(
    pool: &PgPool,
    registry: &Registry,
    tenant: Uuid,
    run: Uuid,
    from: RetryFrom,
    use_saved_definition: bool,
    authority: wormation_db::internal_tables::Authority,
) -> Result<Uuid> {
    use queue::RetryResult;

    let resume = matches!(from, RetryFrom::FailedNode);
    let original = get(pool, tenant, run).await?;
    let saved = if use_saved_definition {
        Some(flows::get(pool, tenant, original.summary.flow_id).await?)
    } else {
        None
    };
    let definition = saved
        .as_ref()
        .map_or(&original.definition.0, |row| &row.definition.0);
    // A retry is a new admission. The original caller's grants may no longer
    // apply, and a protected destination may already have been filled.
    flows::validate(registry, definition)?;
    let required =
        crate::internal_tables::check_execution(pool, tenant, definition, authority.access).await?;
    if required.permits_kv(false) {
        flows::require_capabilities(pool, definition).await?;
    }
    match queue::retry_authorized(pool, tenant, run, resume, use_saved_definition, authority)
        .await?
    {
        RetryResult::Queued(id) => Ok(id),
        RetryResult::NotFound => Err(Error::NotFound("run")),
        RetryResult::NotFailed => Err(Error::Conflict("only failed runs can be retried")),
        RetryResult::MissingOutputs => Err(Error::Conflict(
            "the run's outputs were discarded; retry from the start",
        )),
        RetryResult::ChangedDefinition => Err(Error::Conflict(
            "the saved graph, time zone or environment changed; retry from the start or use the original snapshot",
        )),
        RetryResult::RequiresFreshApproval => Err(Error::Conflict(
            "approval decisions cannot be reused; retry from the start",
        )),
        RetryResult::HistoricalSource => Err(Error::Conflict(
            "repeat this run from the editor with its recorded source",
        )),
        RetryResult::RequiresFreshWorkspace => Err(Error::Conflict(
            "workspace files belong to the original run; retry from the start",
        )),
    }
}

#[derive(Clone, Copy)]
pub enum Side {
    Input,
    Output,
}

#[derive(Clone, Serialize)]
pub struct Source {
    pub node_id: String,
    pub port: String,
    pub to_port: String,
    pub item_count: i64,
}

pub struct Page<'a> {
    pub run: Uuid,
    pub node: &'a str,
    pub side: Side,
    pub source: &'a str,
    pub port: &'a str,
    pub offset: i64,
    pub limit: i64,
    pub max_item_bytes: Option<i32>,
}

pub struct NodeData {
    pub sources: Vec<Source>,
    pub selected: Option<Source>,
    pub items: Value,
    pub total: i64,
    pub node_state: Option<queue::NodeState>,
    pub data_discarded: bool,
    pub node_disabled: bool,
}

pub async fn node_data(
    pool: &PgPool,
    registry: &Registry,
    tenant: Uuid,
    page: Page<'_>,
) -> Result<NodeData> {
    let run = get(pool, tenant, page.run).await?;
    let data_discarded = run
        .summary
        .data_policy
        .outputs_discarded(run.summary.status);
    let definition = run.definition.0;
    let node = definition
        .node(page.node)
        .ok_or(Error::NotFound("node in this run"))?;
    let states = queue::node_states(pool, tenant, page.run).await?;
    let state_of = |id: &str| states.iter().find(|state| state.node_id == id);
    let count = |id: &str, port: &str| state_of(id).map_or(0, |state| state.count(port));

    // Only the selected root received the event. Other roots have no incoming edges.
    if matches!(page.side, Side::Input)
        && !data_discarded
        && registry.is_trigger(&node.kind)
        && run.summary.trigger_node.as_deref().map_or_else(
            || {
                state_of(page.node)
                    .is_some_and(|state| state.status == wormation_db::RunStatus::Succeeded)
            },
            |id| id == page.node,
        )
    {
        let mode = wormation_triggers::input::Input::for_node(node, run.legacy_webhook_input);
        let original = page.port == "event";
        let (total, distinct, items) = store::trigger_input_page(
            pool,
            tenant,
            page.run,
            mode,
            original,
            store::OutputPage {
                offset: page.offset,
                limit: page.limit,
                max_item_bytes: page.max_item_bytes,
            },
        )
        .await?;
        let mut sources = vec![Source {
            node_id: node.id.clone(),
            port: "input".into(),
            to_port: String::new(),
            item_count: total,
        }];
        if distinct {
            sources.push(Source {
                node_id: node.id.clone(),
                port: "event".into(),
                to_port: String::new(),
                item_count: 1,
            });
        }
        let selected = sources[usize::from(original && distinct)].clone();
        return Ok(NodeData {
            sources,
            total: selected.item_count,
            selected: Some(selected),
            items,
            node_state: states.into_iter().find(|state| state.node_id == node.id),
            data_discarded,
            node_disabled: node.disabled,
        });
    }

    let sources: Vec<Source> = match page.side {
        Side::Input => definition
            .incoming(
                definition
                    .incoming(page.node)
                    .find(|edge| {
                        edge.from_port == "body"
                            && definition
                                .node(&edge.from)
                                .is_some_and(|owner| owner.kind == wormation_engine::cache::KIND)
                    })
                    .map_or(page.node, |edge| edge.from.as_str()),
            )
            .map(|edge| Source {
                node_id: edge.from.clone(),
                port: edge.from_port.clone(),
                to_port: edge.to_port.clone(),
                item_count: count(&edge.from, &edge.from_port),
            })
            .collect(),
        Side::Output => {
            let mut ports = registry.output_ports(node);
            if let Some(state) = state_of(page.node) {
                for port in state.item_counts.0.keys() {
                    if !ports.contains(port) {
                        ports.push(port.clone());
                    }
                }
            }
            ports
                .into_iter()
                .map(|port| Source {
                    node_id: node.id.clone(),
                    item_count: count(&node.id, &port),
                    port,
                    to_port: String::new(),
                })
                .collect()
        }
    };
    let selected = sources
        .iter()
        .find(|source| source.node_id == page.source && source.port == page.port)
        .or_else(|| sources.iter().find(|source| source.item_count > 0))
        .or_else(|| sources.first())
        .cloned();
    let (total, items) = match &selected {
        Some(source) if source.item_count > 0 && !data_discarded => store::output_page(
            pool,
            tenant,
            page.run,
            &source.node_id,
            &source.port,
            store::OutputPage {
                offset: page.offset,
                limit: page.limit,
                max_item_bytes: page.max_item_bytes,
            },
        )
        .await?
        .unwrap_or((0, json!([]))),
        _ => (0, json!([])),
    };
    let node_state = states.into_iter().find(|state| state.node_id == node.id);
    Ok(NodeData {
        sources,
        selected,
        items,
        total,
        node_state,
        data_discarded,
        node_disabled: node.disabled,
    })
}
