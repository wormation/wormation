//! Executes a saved run snapshot, loading item data only for admitted nodes.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::anyhow;
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;
use tracing::{Instrument, Span, field};
use wormation_credentials::CredentialResolver;
use wormation_db::{PgPool, RunStatus, Uuid, approvals, queue, subflows};
use wormation_engine::{ERROR_PORT, Edge, Node, NodeCatalog, OnError};
use wormation_nodes::{
    ItemError, ItemParents, LineageContext, MAIN, NodeContext, NodeError, NodeResult, PortItems,
    PortParents, Registry, RunInfo,
};
use wormation_observability::metrics;
use wormation_queue::ExecutionPayloadStore;

const HEARTBEAT_EVERY: Duration = Duration::from_secs(10);
const CANCEL_CHECK: Duration = Duration::from_millis(500);
const INLINE_RETRY: Duration = Duration::from_secs(5);
const RUN_TIMEOUT: &str = "run exceeded its timeout";
const MAX_LINEAGE_SOURCES: usize = 64;

mod batches;
mod cache;
mod dedup;
mod internal_table;
mod lineage;
mod parallel;
mod state;
mod trace;
mod workflow_git;
mod workspace;

#[derive(Debug, Clone)]
pub struct Limits {
    /// Upper bound for the serialized output of one node.
    pub max_node_output_bytes: usize,
    pub parallel_slots: Option<Arc<Semaphore>>,
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Succeeded,
    Failed(String),
    Cancelled,
    Suspended,
    Finalized,
}

type PortCounts = HashMap<String, i64>;

enum Step {
    Completed(PortCounts, usize),
    Failed(String),
    Halt(Outcome),
}

struct Execution<'a> {
    agent_preview: Option<&'a serde_json::Value>,
    preview_wait_ms: i64,
    definition: &'a wormation_engine::FlowDefinition,
    preview_loops: BTreeSet<&'a str>,
    pool: &'a PgPool,
    registry: &'a Registry,
    limits: Limits,
    claim: queue::Claim,
    tenant: Uuid,
    flow: Uuid,
    deadline: Option<DateTime<Utc>>,
    info: RunInfo<'a>,
    legacy_webhook_input: bool,
    credentials: &'a dyn CredentialResolver,
    parallel_cancel: Option<CancellationToken>,
    trace_clock: Option<trace::Clock>,
    linked_sources: BTreeSet<String>,
}

pub async fn run(
    pool: &PgPool,
    registry: &Registry,
    limits: Limits,
    run: queue::ClaimedRun,
    credentials: &dyn CredentialResolver,
) -> anyhow::Result<Outcome> {
    let mut linked_sources = BTreeSet::new();
    let definition = &run.definition.0;
    let input_target = run.stop_node.as_deref().filter(|_| run.stop_before_target);
    let mut scope = run
        .stop_node
        .as_deref()
        .filter(|_| run.stop_before_target || run.history_test || run.pinned_input)
        .map(|target| {
            definition.execution_scope(
                run.trigger_node.as_deref(),
                target,
                run.stop_before_target,
                run.pinned_input,
            )
        });
    if run.pinned_input
        && let Some(live) = &mut scope
    {
        for node in &definition.nodes {
            if !node.disabled && !node.pin_data.is_empty() {
                live.remove(node.id.as_str());
            }
        }
    }
    if let Err(error) = wormation_app::internal_tables::check_execution_scope(
        pool,
        run.tenant_id,
        definition,
        wormation_db::internal_tables::Access::from_code(run.internal_table_access),
        scope.as_ref(),
    )
    .await
    {
        return Ok(Outcome::Failed(error.to_string()));
    }
    for source in definition
        .nodes
        .iter()
        .filter(|node| {
            scope
                .as_ref()
                .is_none_or(|scope| scope.contains(node.id.as_str()))
        })
        .flat_map(|node| wormation_expr::node_references(&node.config).linked)
    {
        linked_sources.insert(source);
        if linked_sources.len() > MAX_LINEAGE_SOURCES {
            return Ok(Outcome::Failed(format!(
                "linked-item references are limited to {MAX_LINEAGE_SOURCES} source nodes per run"
            )));
        }
    }
    // Capture references already present on the open node for later reuse.
    // Its draft parameters cannot consume the budget required upstream.
    if let Some(target) = input_target.and_then(|id| definition.node(id)) {
        for source in wormation_expr::node_references(&target.config).linked {
            if linked_sources.len() == MAX_LINEAGE_SOURCES {
                break;
            }
            linked_sources.insert(source);
        }
    }
    let claim = run.claim();
    let run_id = run.id.to_string();
    // Load input walks into each enclosing body, but a loop upstream
    // through Done must still run normally and provide its complete output.
    let mut preview_loops = BTreeSet::new();
    if let (Some(target), Some(path)) = (input_target, &scope) {
        for edge in &definition.edges {
            if edge.from_port == "body" && (edge.to == target || path.contains(edge.to.as_str())) {
                preview_loops.insert(edge.from.as_str());
            }
        }
    }
    let mut execution = Execution {
        agent_preview: run.agent_preview.as_ref(),
        preview_wait_ms: run.preview_wait_ms,
        legacy_webhook_input: run.legacy_webhook_input,
        definition,
        preview_loops,
        pool,
        registry,
        limits,
        claim,
        tenant: run.tenant_id,
        flow: run.flow_id,
        deadline: run
            .settings
            .0
            .timeout_ms
            .map(|ms| run.started_at + chrono::Duration::milliseconds(i64::from(ms))),
        info: RunInfo {
            timezone: run.settings.run_timezone()?,
            tenant_id: Some(run.tenant_id),
            run_id: &run_id,
            manual: run.mode == queue::RunMode::Manual.as_str(),
            input: &run.input.0,
            variables: &run.variables.0,
        },
        credentials,
        parallel_cancel: None,
        trace_clock: run.trace_detail.then(|| trace::Clock::new(run.claimed_at)),
        linked_sources,
    };
    let outcome = execution.walk(&run).await?;
    if outcome == Outcome::Succeeded
        && let Some(key) = &run.package_test_entry
    {
        let entry = wormation_db::packages::test_entry(pool, run.tenant_id, run.flow_id, key)
            .await?
            .ok_or_else(|| anyhow!("package draft test entry was not captured"))?;
        let items = wormation_queue::PostgresExecutionStore(pool)
            .read_port(
                run.tenant_id,
                run.id,
                &entry.result_node,
                &entry.result_port,
            )
            .await?;
        if let Err(error) = subflows::validate_package_items(&entry, &items) {
            return Ok(Outcome::Failed(error.to_string()));
        }
    }
    Ok(outcome)
}

impl Execution<'_> {
    async fn walk(&mut self, run: &queue::ClaimedRun) -> anyhow::Result<Outcome> {
        let definition = &run.definition.0;
        let plan = if run.pinned_input {
            let Some(plan) = run
                .trigger_node
                .as_deref()
                .zip(run.stop_node.as_deref())
                .and_then(|(trigger, target)| {
                    definition.pin_plan(trigger, target, !run.stop_before_target)
                })
            else {
                return Ok(Outcome::Failed("Invalid pinned input scope".into()));
            };
            Some(plan)
        } else {
            None
        };
        if run
            .stop_node
            .as_deref()
            .is_some_and(|id| definition.is_cache_body(id))
        {
            return Ok(Outcome::Failed(
                "Run the Cache frame instead of an enclosed step".into(),
            ));
        }
        let validation = match (run.stop_node.as_deref(), plan.as_ref()) {
            (Some(target), Some(plan)) => definition.validate_pin_plan(self.registry, target, plan),
            (Some(target), _) if run.stop_before_target => {
                definition.validate_before(self.registry, target)
            }
            (Some(target), _) if run.history_test => {
                definition.validate_through(self.registry, target)
            }
            _ => definition.validate(self.registry),
        };
        let order = match validation {
            Ok(order) => order,
            Err(error) => return Ok(Outcome::Failed(format!("invalid flow: {error}"))),
        };
        let trigger = match definition.select_trigger(self.registry, run.trigger_node.as_deref()) {
            Ok(node) => node,
            Err(error) => return Ok(Outcome::Failed(format!("invalid trigger: {error}"))),
        };
        if run.trigger_node.is_none()
            && !queue::record_trigger(self.pool, self.tenant, self.claim, &trigger.id).await?
        {
            return Ok(Outcome::Cancelled);
        }
        // The option stays present after consuming the last breakpoint.
        if !run.pinned_input
            && run.breakpoint_nodes.is_none()
            && (run.settings.0.parallel_nodes || run.parallel_nodes == Some(true))
        {
            let parallel = if let Some(recorded) = run.parallel_nodes {
                recorded
            } else {
                let fallback = parallel::fallback(run, &order).or_else(|| {
                    self.limits
                        .parallel_slots
                        .is_none()
                        .then_some("worker has no extra node slots")
                });
                let Some(enabled) =
                    queue::set_parallel_nodes(self.pool, self.claim, fallback.is_none()).await?
                else {
                    return Ok(Outcome::Cancelled);
                };
                tracing::info!(
                    parallel_nodes = enabled,
                    ?fallback,
                    "selected node execution mode"
                );
                enabled
            };
            if parallel {
                self.parallel_cancel = Some(CancellationToken::new());
                return self.walk_parallel(run, &trigger.id, &order).await;
            }
        }
        let mut prior = if run.has_progress {
            queue::node_states(self.pool, self.tenant, run.id)
                .await?
                .into_iter()
                .map(|state| (state.node_id.clone(), state))
                .collect::<HashMap<_, _>>()
        } else {
            HashMap::new()
        };
        let mut incoming = HashMap::<&str, Vec<&Edge>>::new();
        for edge in &definition.edges {
            incoming.entry(&edge.to).or_default().push(edge);
        }
        let mut completed: HashMap<String, PortCounts> = HashMap::new();
        let only = run.stop_node.as_deref().map(|target| {
            definition.execution_scope(
                run.trigger_node.as_deref(),
                target,
                run.stop_before_target,
                run.pinned_input,
            )
        });

        for node in order {
            if only
                .as_ref()
                .is_some_and(|path| !path.contains(node.id.as_str()))
            {
                continue;
            }
            let previous = match prior.remove(&node.id) {
                Some(state)
                    if matches!(state.status, RunStatus::Succeeded | RunStatus::Skipped) =>
                {
                    if !state.item_counts.0.is_empty() {
                        completed
                            .insert(node.id.clone(), state.item_counts.0.into_iter().collect());
                    }
                    continue;
                }
                Some(state) if state.status == RunStatus::Failed => {
                    return Ok(node_failed(
                        &node.id,
                        state.error.as_deref().unwrap_or("node failed"),
                    ));
                }
                state => state,
            };
            if queue::cancel_requested(self.pool, self.claim).await? {
                return Ok(Outcome::Cancelled);
            }
            if expired(self.deadline) && !wormation_triggers::subflow::is_batched(node) {
                return Ok(Outcome::Failed(RUN_TIMEOUT.into()));
            }

            let inputs: Vec<_> = incoming
                .get(node.id.as_str())
                .into_iter()
                .flatten()
                .copied()
                .filter(|edge| {
                    completed
                        .get(&edge.from)
                        .and_then(|counts| counts.get(&edge.from_port))
                        .is_some_and(|count| *count > 0)
                })
                .collect();
            if node.id != trigger.id
                && inputs.is_empty()
                && !plan
                    .as_ref()
                    .is_some_and(|p| p.sources.contains(node.id.as_str()))
            {
                queue::node_skipped(self.pool, self.claim, &node.id).await?;
                continue;
            }
            if let Some(ids) = &run.breakpoint_nodes
                && previous.is_none()
                && !node.disabled
                && node.pin_data.is_empty()
                && self.info.manual
                && ids.contains(&node.id)
            {
                return Ok(
                    if queue::park_breakpoint(
                        self.pool,
                        self.tenant,
                        self.claim,
                        &node.id,
                        self.deadline,
                    )
                    .await?
                    {
                        Outcome::Suspended
                    } else {
                        Outcome::Cancelled
                    },
                );
            }
            match self
                .step_node(node, &inputs, previous.as_ref(), None)
                .await?
            {
                Step::Completed(counts, _) => {
                    completed.insert(node.id.clone(), counts);
                }
                Step::Failed(error) => {
                    queue::node_failed(self.pool, self.claim, &node.id, &error).await?;
                    return Ok(node_failed(&node.id, &error));
                }
                Step::Halt(outcome) => return Ok(outcome),
            }
        }
        Ok(Outcome::Succeeded)
    }

    async fn step_node(
        &self,
        node: &Node,
        inputs: &[&Edge],
        previous: Option<&queue::NodeState>,
        ready_at: Option<Instant>,
    ) -> anyhow::Result<Step> {
        let span = tracing::info_span!(target: "wormation", "node",
            node.id = %node.id, node.ty = %node.kind,
            wormation.node.kind = %node.kind, wormation.node.runtime = field::Empty,
            wormation.node.input.count = field::Empty, wormation.node.output.count = field::Empty,
            wormation.node.error.count = field::Empty, wormation.node.wait_ms = field::Empty,
            wormation.node.batch.count = field::Empty, wormation.node.attempt = field::Empty,
            wormation.node.pinned = self.info.manual && !node.pin_data.is_empty(),
            wormation.node.outcome = field::Empty, otel.status_code = field::Empty,
            input.items = field::Empty, output.items = field::Empty, output.bytes = field::Empty);
        async {
            let mut trace = trace::Capture::new(self.trace_clock.as_ref(), previous);
            if let Some(state) = previous.filter(|state| state.status == RunStatus::Running) {
                trace.interrupted_attempt(state.started_at);
                trace.flush(self, &node.id).await;
            }
            trace.end("ready", ready_at);
            let result = if node.disabled {
                self.bypass_node(node, inputs, &mut trace).await
            } else {
                self.execute_node(node, inputs, previous, &mut trace).await
            };
            let outcome = match &result {
                Err(_) | Ok(Step::Failed(_) | Step::Halt(Outcome::Failed(_))) => "failed",
                Ok(Step::Halt(Outcome::Cancelled)) => "cancelled",
                Ok(Step::Halt(Outcome::Suspended)) => "suspended",
                _ if node.disabled => "disabled",
                _ => "success",
            };
            Span::current().record("wormation.node.outcome", outcome);
            if outcome == "failed" {
                Span::current().record("otel.status_code", "ERROR");
            }
            trace.flush(self, &node.id).await;
            result
        }
        .instrument(span)
        .await
    }

    async fn bypass_node(
        &self,
        node: &Node,
        edges: &[&Edge],
        trace: &mut trace::Capture<'_>,
    ) -> anyhow::Result<Step> {
        let output_port = self
            .registry
            .bypass_output(node)
            .ok_or_else(|| anyhow!("disabled node `{}` has no pass-through output", node.id))?;
        let input_start = trace.begin();
        let mut inputs = self.load_inputs(edges).await?;
        let input_ports = self.registry.input_ports(node);
        let mut items = Vec::new();
        let mut parents = PortParents::new();
        for (port_index, port) in input_ports.iter().enumerate() {
            if let Some(rows) = inputs.remove(port) {
                if !self.linked_sources.is_empty() {
                    parents
                        .entry(output_port.clone())
                        .or_default()
                        .extend((0..rows.len()).map(|index| ItemParents::One((port_index, index))));
                }
                items.extend(rows);
            }
        }
        let input_lineage = self.input_lineage(edges).await?;
        trace.end("read_inputs", input_start);
        Span::current()
            .record("input.items", items.len())
            .record("wormation.node.input.count", items.len() as i64);
        let output = PortItems::from([(output_port, items)]);
        let ancestry = match lineage::serialize(
            &input_lineage,
            &input_ports,
            &output,
            parents,
            self.limits.max_node_output_bytes,
        ) {
            Ok(ancestry) => ancestry,
            Err(error) => return Ok(Step::Failed(error.to_string())),
        };
        self.store_output(
            node,
            output,
            ancestry,
            queue::NodeCompletion::default(),
            trace,
            None,
        )
        .await
    }

    async fn execute_node(
        &self,
        node: &Node,
        edges: &[&Edge],
        previous: Option<&queue::NodeState>,
        trace: &mut trace::Capture<'_>,
    ) -> anyhow::Result<Step> {
        let _timer = metrics::node_timer(&node.kind);
        if node.kind == wormation_engine::cache::KIND
            && let Ok(cfg) = wormation_engine::cache::Config::parse(&node.config)
            && cfg.mode == wormation_engine::cache::Mode::Preserve
        {
            return self
                .execute_cached_chain(node, edges, previous, trace, cfg)
                .await;
        }
        let pinned = self.info.manual && !node.pin_data.is_empty();
        if !pinned && wormation_triggers::subflow::is_batched(node) {
            return self.execute_batches(node, edges, previous, trace).await;
        }
        let implementation = self
            .registry
            .resolve(node)
            .ok_or_else(|| anyhow!("unknown node type `{}`", node.kind))?;
        Span::current().record("wormation.node.runtime", implementation.runtime_kind());
        let allows_retry = implementation.allows_automatic_retry();
        if !allows_retry && node.settings.retry.is_some() {
            return Ok(Step::Failed(
                "this node requires Retry on failure to be disabled".into(),
            ));
        }
        let repeats = allows_retry
            && (node.settings.retry.is_some() || implementation.repeats_after_worker_loss());
        if !repeats && previous.is_some_and(|state| state.status == RunStatus::Running) {
            return Ok(Step::Failed(
                "worker lost during a node invocation; its result is unknown and it was not repeated".into(),
            ));
        }
        let trigger = edges.is_empty() && self.registry.is_trigger(&node.kind);
        let bound_parameters = !pinned && wormation_nodes::has_parameter_expressions(&node.config);
        // A recovered claim can have a running node with an already committed
        // decision. Skip all expression reads and rendering on that path.
        let resume_review = node.kind == wormation_engine::APPROVAL_KIND
            && node.behavior_version == Some(2)
            && previous.is_some()
            && approvals::stored(self.pool, self.tenant, self.claim.id, &node.id).await?;
        let references = if pinned || resume_review {
            Default::default()
        } else {
            wormation_expr::node_references(&node.config)
        };
        let referenced_outputs = if references.positional.is_empty() {
            None
        } else {
            let read_start = trace.begin();
            let outputs = wormation_db::runs::expression_outputs(
                self.pool,
                self.tenant,
                self.claim.id,
                references.positional,
            )
            .await?;
            trace.end("read_inputs", read_start);
            Some(outputs)
        };
        let mut resumed = previous
            .is_some_and(|state| state.status == RunStatus::Waiting && state.retry_at.is_none());
        let mut retry_at = previous.and_then(|state| state.retry_at);
        let mut retry_already_parked = retry_at.is_some();
        if previous.is_some_and(|state| {
            node.kind != wormation_triggers::subflow::EXECUTE_KIND
                && node.kind != "ai.agent"
                && state.status == RunStatus::Running
                && node
                    .settings
                    .retry
                    .is_some_and(|retry| state.attempts >= i32::from(retry.max_attempts))
        }) {
            return Ok(Step::Failed(
                "worker lost during the last node attempt".into(),
            ));
        }

        loop {
            if let Some(until) = retry_at.take() {
                let retry_start = if retry_already_parked {
                    None
                } else {
                    trace.begin()
                };
                retry_already_parked = false;
                tokio::select! {
                    biased;
                    result = self.wait_for_cancel() => {
                        trace.interrupt(retry_start);
                        result?;
                        return Ok(Step::Halt(Outcome::Cancelled));
                    }
                    _ = wait_until(Some(until)) => {}
                }
                trace.end("retry", retry_start);
                if queue::cancel_requested(self.pool, self.claim).await? {
                    return Ok(Step::Halt(Outcome::Cancelled));
                }
            }
            if expired(self.deadline) {
                return Ok(Step::Failed(RUN_TIMEOUT.into()));
            }

            let inputs = if pinned {
                PortItems::new()
            } else if trigger {
                let mode =
                    wormation_triggers::input::Input::for_node(node, self.legacy_webhook_input);
                match mode.items(self.info.input, self.limits.max_node_output_bytes) {
                    Ok(items) => PortItems::from([(MAIN.into(), items)]),
                    Err(error) => return Ok(Step::Failed(error)),
                }
            } else {
                let input_start = trace.begin();
                let inputs = self
                    .load_inputs(edges)
                    .instrument(tracing::info_span!(target: "wormation", "load_inputs"))
                    .await?;
                trace.end("read_inputs", input_start);
                inputs
            };
            let inputs_lineage = if pinned {
                lineage::InputLineage::new()
            } else {
                self.input_lineage(edges).await?
            };
            let expression_port = if bound_parameters {
                wormation_nodes::parameter_input_port(&inputs)
            } else {
                MAIN
            };
            let main_lineage = inputs_lineage
                .get(expression_port)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let linked_outputs = wormation_db::lineage::outputs(
                self.pool,
                self.tenant,
                self.claim.id,
                lineage::referenced_ports(main_lineage, &references.linked),
            )
            .await?;
            let mut parents = PortParents::new();
            let input_count = inputs.values().map(Vec::len).sum::<usize>();
            Span::current()
                .record("input.items", input_count)
                .record("wormation.node.input.count", input_count as i64);
            let attempt = queue::node_started(self.pool, self.claim, &node.id).await?;
            Span::current().record("wormation.node.attempt", attempt);
            if !pinned && node.kind.starts_with("devlink.") {
                let descriptor = implementation.descriptor();
                let digest = descriptor.config_schema["devDigest"]
                    .as_str()
                    .ok_or_else(|| anyhow!("missing development build digest"))?;
                queue::record_plugin_digest(self.pool, self.tenant, self.claim, &node.id, digest)
                    .await?;
            }
            trace.set_attempt(attempt);
            let cancellation = self
                .parallel_cancel
                .as_ref()
                .map(CancellationToken::child_token)
                .unwrap_or_default();
            let node_deadline = node
                .settings
                .timeout_ms
                .map(|ms| Utc::now() + chrono::Duration::milliseconds(ms as i64));
            let deadline = self.earlier_deadline(node_deadline);
            let host = crate::ai::Host {
                preview: self.agent_preview,
                preview_wait_ms: self.preview_wait_ms,
                pool: self.pool,
                scope: wormation_db::ai::Agent {
                    tenant: self.tenant,
                    flow: self.flow,
                    claim: self.claim,
                    node: &node.id,
                    attempt,
                },
                deadline,
                byte_limit: self.limits.max_node_output_bytes,
            };
            let mut context = NodeContext {
                node_id: &node.id,
                config: &node.config,
                inputs,
                run: self.info,
                resumed,
                credentials: self.credentials,
                collect_item_errors: node.settings.on_error != OnError::Stop,
                cancellation: cancellation.clone(),
                node_outputs: None,
                lineage: (!pinned && !self.linked_sources.is_empty()).then_some(LineageContext {
                    linked: wormation_expr::LinkedItems {
                        lineage: main_lineage,
                        outputs: &linked_outputs,
                    },
                    parents: &mut parents,
                }),
                ai: Some(&host),
            };
            let timeout = || NodeError::Execution("node exceeded its timeout".into());
            let budget_error = if !pinned
                && matches!(
                    node.kind.as_str(),
                    "ai.chat"
                        | "ai.extract"
                        | "ai.classify"
                        | "ai.embed"
                        | "ai.yesNo"
                        | "ai.decide"
                ) {
                wormation_db::ai::budget_error(self.pool, self.tenant).await?
            } else {
                None
            };
            // Select and map only when scheduling a new call. Expressions may
            // depend on the clock, while a recovered node already owns a child.
            let scheduled_call = if !pinned
                && node.kind == wormation_triggers::subflow::EXECUTE_KIND
                && node.config["mode"] == wormation_triggers::subflow::DYNAMIC_MODE
                && previous.is_some_and(|state| state.attempts == attempt)
            {
                subflows::scheduled_dynamic_call(
                    self.pool,
                    self.tenant,
                    self.claim.id,
                    &node.id,
                    attempt,
                )
                .await?
            } else {
                None
            };
            let execute_start = if pinned { None } else { trace.begin() };
            let execution = tracing::info_span!(target: "wormation", "execute",
                wormation.node.attempt = attempt, wormation.node.resumed = resumed,
                error.type = field::Empty, otel.status_code = field::Empty);
            let mut cache_write = None;
            let (result, timed_out) = tokio::select! {
                biased;
                result = self.wait_for_cancel() => {
                    execution.record("error.type", "cancelled");
                    cancellation.cancel();
                    trace.interrupt(execute_start);
                    result?;
                    return Ok(Step::Halt(Outcome::Cancelled));
                }
                _ = wait_until(deadline) => {
                    cancellation.cancel();
                    (Err(timeout()), true)
                }
                result = async {
                    if resume_review {
                        return Ok(NodeResult::Approval {
                            approver_email: String::new(), prompt: String::new(),
                            timeout_seconds: 0, review: None, items: context.take_main(),
                        });
                    }
                    if pinned {
                        return Ok(NodeResult::Output(node.pin_data.clone()));
                    }
                    if node.kind == wormation_engine::cache::KIND {
                        let (output, pending, ttl) = self.lookup(node, context).await?;
                        cache_write = Some((pending, ttl));
                        return Ok(output);
                    }
                    if let Some(error) = budget_error {
                        return Err(NodeError::Execution(error.into()));
                    }
                    if let Some((flow, wait)) = scheduled_call {
                        return Ok(NodeResult::CallFlow {
                            target: wormation_triggers::subflow::Target::PublishedFlow(flow),
                            wait,
                            inputs: Vec::new(),
                        });
                    }
                    let keys = wormation_expr::kv_references(&node.kind, &node.config)
                        .map_err(|e| NodeError::Config(e.to_string()))?;
                    let kv = wormation_db::kv::snapshot(self.pool, self.tenant, &keys)
                        .await.map_err(|_| NodeError::Execution("KV storage unavailable".into()))?;
                    let context = NodeContext {
                        node_outputs: Some(wormation_nodes::ExpressionInputs {
                            outputs: referenced_outputs.as_ref(),
                            kv: &kv,
                        }),
                        ..context
                    };
                    if bound_parameters {
                        wormation_nodes::execute_with_parameters(implementation.as_ref(), context).await
                    } else {
                        implementation.execute(context).await
                    }
                }.instrument(execution.clone()) => (result, false),
            };
            if let Err(error) = &result {
                let category = match error {
                    _ if timed_out => "timeout",
                    NodeError::Config(_) => "configuration_error",
                    NodeError::Execution(_) => "execution_error",
                };
                execution
                    .record("error.type", category)
                    .record("otel.status_code", "ERROR");
            }
            drop(execution);
            let phase = if node.kind == "core.wait"
                && !resumed
                && matches!(result, Ok(NodeResult::Output(_)))
            {
                "wait"
            } else {
                "execute"
            };
            if timed_out {
                trace.interrupt(execute_start);
            } else {
                trace.end(phase, execute_start);
            }
            if matches!(result, Ok(NodeResult::Parked)) {
                return Ok(Step::Halt(Outcome::Suspended));
            }
            if expired(self.deadline) {
                return Ok(Step::Failed(RUN_TIMEOUT.into()));
            }
            let result = if expired(node_deadline) {
                Err(timeout())
            } else {
                result
            };
            let mut log_summary = None;
            let (mut output, response, mut errors, failure) = match result {
                Ok(NodeResult::Log { output, summary }) => {
                    log_summary = Some(summary);
                    (output, None, Vec::new(), None)
                }
                Ok(NodeResult::Output(output)) => (output, None, Vec::new(), None),
                Ok(NodeResult::OutputWithErrors { output, errors }) => (output, None, errors, None),
                Ok(NodeResult::State(batch)) => {
                    match self
                        .execute_state(node, batch, &inputs_lineage, deadline, trace)
                        .await?
                    {
                        Step::Failed(error) => (PortItems::new(), None, Vec::new(), Some(error)),
                        step => return Ok(step),
                    }
                }
                Ok(NodeResult::Deduplicate(batch)) => {
                    return self
                        .execute_dedup(node, batch, &inputs_lineage, deadline, trace)
                        .await;
                }
                Ok(NodeResult::InternalTable(batch)) => {
                    match self
                        .execute_internal_table(node, batch, &inputs_lineage, deadline, trace)
                        .await?
                    {
                        Step::Failed(error) => (PortItems::new(), None, Vec::new(), Some(error)),
                        step => return Ok(step),
                    }
                }
                Ok(NodeResult::Workspace(action)) => {
                    match self
                        .execute_workspace(node, action, &inputs_lineage, deadline, trace)
                        .await?
                    {
                        Step::Failed(error) => (PortItems::new(), None, Vec::new(), Some(error)),
                        step => return Ok(step),
                    }
                }
                Ok(NodeResult::WorkflowGit(request)) => {
                    match self
                        .execute_workflow_git(node, request, &inputs_lineage, deadline, trace)
                        .await?
                    {
                        Step::Failed(error) => (PortItems::new(), None, Vec::new(), Some(error)),
                        step => return Ok(step),
                    }
                }
                Ok(NodeResult::Parked) => unreachable!("host already parked the run"),
                Ok(NodeResult::Approval {
                    approver_email,
                    prompt,
                    timeout_seconds,
                    review,
                    items,
                }) => {
                    trace.flush(self, &node.id).await;
                    let state = approvals::advance_review(
                        self.pool,
                        self.tenant,
                        self.claim,
                        &node.id,
                        approvals::Request {
                            approver_email: &approver_email,
                            prompt: &prompt,
                            timeout_seconds,
                        },
                        self.deadline,
                        review.as_deref(),
                    )
                    .await?;
                    let (port, answers) = match state {
                        approvals::Advance::Parked => return Ok(Step::Halt(Outcome::Suspended)),
                        approvals::Advance::LostClaim => return Ok(Step::Halt(Outcome::Cancelled)),
                        approvals::Advance::InvalidApprover => {
                            let error = "the approver must be a tenant member with Operator access or higher";
                            queue::node_failed(self.pool, self.claim, &node.id, error).await?;
                            return Ok(Step::Failed(error.into()));
                        }
                        approvals::Advance::Answered { key, answers } => {
                            if node.behavior_version != Some(2)
                                || !implementation.output_ports(&node.config).contains(&key)
                            {
                                return Err(anyhow!("invalid stored approval outcome"));
                            }
                            (key, answers)
                        }
                        approvals::Advance::Resolved(status) => (
                            match status {
                                approvals::Status::Approved if node.behavior_version != Some(2) => {
                                    "approved"
                                }
                                approvals::Status::Rejected if node.behavior_version != Some(2) => {
                                    "rejected"
                                }
                                approvals::Status::Timeout => "timeout",
                                _ => return Err(anyhow!("invalid resolved approval status")),
                            }
                            .to_owned(),
                            json!({}),
                        ),
                    };
                    let items = if node.behavior_version == Some(2)
                        && node.config["review"]["includeAnswers"] == true
                    {
                        let mut item = json!({"decision":{"outcome":port,"answers":answers}});
                        item["items"] = Value::Array(items);
                        vec![item]
                    } else {
                        items
                    };
                    (PortItems::from([(port, items)]), None, Vec::new(), None)
                }
                Ok(NodeResult::Ai {
                    output,
                    errors,
                    usage,
                }) => {
                    if wormation_db::ai::record_usage(
                        self.pool,
                        self.tenant,
                        self.claim,
                        &node.id,
                        &usage,
                    )
                    .await?
                    {
                        metrics::ai_usage(usage.input_tokens, usage.output_tokens);
                    }
                    (output, None, errors, None)
                }
                Ok(NodeResult::Respond { response, output }) => {
                    (output, Some(response), Vec::new(), None)
                }
                Ok(NodeResult::Suspend { until }) if !resumed => {
                    Span::current().record(
                        "wormation.node.wait_ms",
                        (until - Utc::now()).num_milliseconds().max(0),
                    );
                    trace.flush(self, &node.id).await;
                    self.delay(node, until, None, true).await?;
                    return Ok(Step::Halt(Outcome::Suspended));
                }
                Ok(NodeResult::Suspend { .. }) => (
                    PortItems::new(),
                    None,
                    Vec::new(),
                    Some("node suspended again after resuming".to_owned()),
                ),
                Ok(NodeResult::CallFlow {
                    target,
                    wait,
                    inputs,
                }) => {
                    if wait {
                        trace.flush(self, &node.id).await;
                    }
                    let result = subflows::dispatch(
                        self.pool,
                        subflows::Call {
                            claim: self.claim,
                            tenant: self.tenant,
                            node: &node.id,
                            key: &node.id,
                            attempt,
                            target: &target,
                            wait,
                            inputs: &inputs,
                            deadline,
                            byte_limit: self.limits.max_node_output_bytes,
                        },
                    )
                    .await;
                    match result {
                        Ok(subflows::Dispatch::Waiting) => {
                            return Ok(Step::Halt(Outcome::Suspended));
                        }
                        Ok(subflows::Dispatch::Items(items)) => (
                            PortItems::from([(MAIN.into(), items)]),
                            None,
                            Vec::new(),
                            None,
                        ),
                        Ok(subflows::Dispatch::ChildIds(ids)) => (
                            PortItems::from([(
                                MAIN.into(),
                                ids.into_iter().map(|id| json!({"runId": id})).collect(),
                            )]),
                            None,
                            Vec::new(),
                            None,
                        ),
                        Err(subflows::Error::Database(error)) => return Err(error.into()),
                        Err(error) => (PortItems::new(), None, Vec::new(), Some(error.to_string())),
                    }
                }
                Err(error) => (PortItems::new(), None, Vec::new(), Some(error.to_string())),
            };
            let summary = failure
                .clone()
                .or_else(|| errors.first().map(|error| error.error.clone()));
            if let Some(error) = &summary {
                if let Some(delay) = node
                    .settings
                    .retry
                    .filter(|_| {
                        allows_retry
                            && !error.starts_with("state.conflict:")
                            && !error.starts_with("kv.conflict:")
                            && !error.contains(wormation_nodes::DEV_BUILD_CHANGED)
                    })
                    .and_then(|retry| retry.delay_after(attempt))
                {
                    let until = Utc::now() + chrono::Duration::from_std(delay)?;
                    let release = delay > INLINE_RETRY;
                    trace.flush(self, &node.id).await;
                    retry_at = Some(self.delay(node, until, Some(error), release).await?);
                    if release {
                        return Ok(Step::Halt(Outcome::Suspended));
                    }
                    resumed = false;
                    continue;
                }
                if node.settings.on_error == OnError::Stop {
                    return Ok(Step::Failed(error.clone()));
                }
                if failure.is_some() && implementation.forwards_failed_input() {
                    errors = self
                        .load_inputs(edges)
                        .await?
                        .into_values()
                        .flatten()
                        .map(|item| ItemError {
                            item,
                            error: error.clone(),
                            origin: None,
                        })
                        .collect();
                }
            }
            let error_count = i32::try_from(errors.len())
                .unwrap_or(i32::MAX)
                .max(i32::from(summary.is_some()));
            if !inputs_lineage.is_empty()
                && !errors.is_empty()
                && implementation.forwards_failed_input()
            {
                let port = if node.settings.on_error == OnError::ErrorOutput {
                    ERROR_PORT
                } else {
                    MAIN
                };
                lineage::append_errors(&mut parents, port, &output, &errors);
            }
            match node.settings.on_error {
                OnError::Continue
                    if !errors.is_empty() && implementation.forwards_failed_input() =>
                {
                    output
                        .entry(MAIN.into())
                        .or_default()
                        .extend(errors.into_iter().map(|error| error.item))
                }
                OnError::ErrorOutput if error_count > 0 => {
                    if errors.is_empty() {
                        errors.push(ItemError {
                            item: Value::Null,
                            error: summary.clone().unwrap_or_default(),
                            origin: None,
                        });
                    }
                    output.entry(ERROR_PORT.into()).or_default().extend(
                        errors
                            .into_iter()
                            .map(|error| json!({"error": error.error, "item": error.item})),
                    );
                }
                _ => {}
            }
            let ancestry = if parents.is_empty() {
                BTreeMap::new()
            } else {
                match lineage::serialize(
                    &inputs_lineage,
                    &self.registry.input_ports(node),
                    &output,
                    parents,
                    self.limits.max_node_output_bytes,
                ) {
                    Ok(ancestry) => ancestry,
                    Err(error) => return Ok(Step::Failed(error.to_string())),
                }
            };
            if node.settings.emit_empty_success
                && !pinned
                && error_count == 0
                && output.values().all(Vec::is_empty)
                && self
                    .registry
                    .declared_output_ports(node)
                    .iter()
                    .any(|port| port != ERROR_PORT)
            {
                output.insert(MAIN.into(), vec![json!({})]);
            }
            let transaction = if let Some((pending, ttl)) = cache_write.filter(|_| error_count == 0)
            {
                let mut tx = self.pool.begin().await?;
                self.cache_scope(node)
                    .checkpoint(&mut tx, pending, ttl)
                    .await?;
                if expired(deadline) {
                    return Ok(Step::Failed(
                        "Cache checkpoint exceeded its deadline".into(),
                    ));
                }
                Some(tx)
            } else {
                None
            };
            return self
                .store_output(
                    node,
                    output,
                    ancestry,
                    queue::NodeCompletion {
                        log_summary: log_summary.as_ref(),
                        response: response.as_ref(),
                        error: summary.as_deref(),
                        error_count,
                        ..Default::default()
                    },
                    trace,
                    transaction,
                )
                .await;
        }
    }

    async fn store_output(
        &self,
        node: &Node,
        output: PortItems,
        ancestry: BTreeMap<String, String>,
        completion: queue::NodeCompletion<'_>,
        trace: &mut trace::Capture<'_>,
        transaction: Option<sqlx::Transaction<'_, sqlx::Postgres>>,
    ) -> anyhow::Result<Step> {
        let output_start = trace.begin();
        if node.disabled {
            if queue::cancel_requested(self.pool, self.claim).await? {
                trace.end("store_output", output_start);
                return Ok(Step::Halt(Outcome::Cancelled));
            }
            if expired(self.deadline) {
                trace.end("store_output", output_start);
                return Ok(Step::Failed(RUN_TIMEOUT.into()));
            }
        }
        let serialized = match serialize(output, self.limits.max_node_output_bytes) {
            Ok(serialized) => serialized,
            Err(error) => {
                trace.end("store_output", output_start);
                return Ok(Step::Failed(error));
            }
        };
        let outputs: Vec<_> = serialized
            .iter()
            .map(|(port, json, count)| queue::PortOutput {
                port,
                items_json: json,
                item_count: *count,
                lineage_json: ancestry.get(port).map(String::as_str),
            })
            .collect();
        Span::current().record("wormation.node.error.count", completion.error_count);
        let saved = async {
            let completion = queue::NodeCompletion {
                outputs: &outputs,
                trace: trace.checkpoint(output_start),
                ..completion
            };
            if let Some(mut tx) = transaction {
                queue::node_succeeded_in(&mut tx, self.claim, &node.id, completion).await?;
                if node.kind == wormation_engine::LOOP_KIND {
                    subflows::release(&mut *tx, self.tenant, self.claim.id, &node.id).await?;
                }
                tx.commit().await.map_err(wormation_db::DbError::from)
            } else if node.disabled {
                queue::node_bypassed(self.pool, self.claim, &node.id, completion).await
            } else {
                wormation_queue::PostgresExecutionStore(self.pool)
                    .put_node_outputs(self.claim, &node.id, completion)
                    .await
            }
        }
        .instrument(tracing::info_span!(target: "wormation", "store_output"))
        .await;
        if let Err(error) = saved {
            trace.end("store_output", output_start);
            return Err(error.into());
        }
        trace.clear();
        if !node.disabled
            && matches!(
                node.kind.as_str(),
                wormation_triggers::subflow::EXECUTE_KIND | wormation_triggers::package::CALL_KIND
            )
        {
            subflows::release(self.pool, self.tenant, self.claim.id, &node.id).await?;
        }
        let bytes = outputs
            .iter()
            .filter(|output| output.item_count > 0)
            .map(|output| output.items_json.len())
            .sum::<usize>();
        metrics::node_output(bytes);
        Span::current().record("output.bytes", bytes);
        let output_count = outputs.iter().map(|output| output.item_count).sum::<i64>();
        Span::current()
            .record("output.items", output_count)
            .record("wormation.node.output.count", output_count);
        let counts = serialized
            .into_iter()
            .map(|(port, _, count)| (port, count))
            .collect();
        Ok(Step::Completed(counts, bytes))
    }

    fn earlier_deadline(&self, other: Option<DateTime<Utc>>) -> Option<DateTime<Utc>> {
        [self.deadline, other].into_iter().flatten().min()
    }

    async fn delay(
        &self,
        node: &Node,
        until: DateTime<Utc>,
        error: Option<&str>,
        release: bool,
    ) -> wormation_db::Result<DateTime<Utc>> {
        let until = self.deadline.map_or(until, |deadline| deadline.min(until));
        queue::node_delayed(self.pool, self.claim, &node.id, until, error, release).await?;
        Ok(until)
    }

    async fn load_inputs(&self, edges: &[&Edge]) -> wormation_db::Result<PortItems> {
        wormation_queue::PostgresExecutionStore(self.pool)
            .read_inputs(self.tenant, self.claim.id, edges)
            .await
    }

    async fn wait_for_cancel(&self) -> wormation_db::Result<()> {
        if let Some(cancel) = &self.parallel_cancel {
            cancel.cancelled().await;
            return Ok(());
        }
        self.wait_for_claim_cancel().await
    }

    async fn wait_for_claim_cancel(&self) -> wormation_db::Result<()> {
        loop {
            tokio::time::sleep(CANCEL_CHECK).await;
            if queue::cancel_requested(self.pool, self.claim).await? {
                return Ok(());
            }
        }
    }
}

fn node_failed(node: &str, error: &str) -> Outcome {
    Outcome::Failed(format!("node `{node}` failed: {error}"))
}

fn expired(deadline: Option<DateTime<Utc>>) -> bool {
    deadline.is_some_and(|deadline| deadline <= Utc::now())
}

async fn wait_until(deadline: Option<DateTime<Utc>>) {
    if let Some(deadline) = deadline {
        tokio::time::sleep((deadline - Utc::now()).to_std().unwrap_or_default()).await;
    } else {
        std::future::pending::<()>().await;
    }
}

fn serialize(
    ports: PortItems,
    max_output_bytes: usize,
) -> Result<Vec<(String, String, i64)>, String> {
    let mut total = 0usize;
    let mut out = Vec::with_capacity(ports.len());
    for (port, items) in ports {
        if let Some(index) = items.iter().position(|row| !row.is_object()) {
            return Err(format!(
                "output port `{port}` item {index} must be a JSON object"
            ));
        }
        let json = serde_json::to_string(&items).map_err(|error| error.to_string())?;
        total += json.len();
        if total > max_output_bytes {
            return Err(format!(
                "output is larger than the limit of {} bytes (WORMATION_MAX_NODE_OUTPUT_BYTES)",
                max_output_bytes
            ));
        }
        out.push((port, json, items.len() as i64));
    }
    Ok(out)
}

/// Seconds without heartbeat after which a running run counts as abandoned.
pub const STALE_AFTER_SECS: i64 = HEARTBEAT_EVERY.as_secs() as i64 * 6;

#[cfg(test)]
mod tests;
