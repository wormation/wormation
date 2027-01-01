use std::collections::{BTreeSet, HashMap};
use std::time::Instant;

use anyhow::{bail, ensure};
use futures_util::{StreamExt, stream::FuturesUnordered};
use wormation_engine::FlowDefinition;
use wormation_queue::ExecutionPayloadStore;

use super::{Edge, Execution, Node, Outcome, PortCounts, RUN_TIMEOUT, Step, queue, wait_until};
use wormation_db::RunStatus;

/// Larger inputs still run, but only when no sibling is in flight.
const MAX_OVERLAPPING_INPUT_BYTES: usize = 1024 * 1024;

pub(super) fn fallback(run: &queue::ClaimedRun, order: &[&Node]) -> Option<&'static str> {
    if run.stop_node.is_some() {
        return Some("editor partial run");
    }
    if run.response_expected || run.awaited_by_parent {
        return Some("the run returns an order-dependent result");
    }
    let definition = &run.definition.0;
    for node in order {
        if node.settings.retry.is_some()
            || !matches!(
                node.kind.as_str(),
                "trigger.start"
                    | "trigger.webhook"
                    | "trigger.cron"
                    | "trigger.subflow"
                    | "core.noop"
                    | wormation_engine::link::OUT_KIND
                    | wormation_engine::link::IN_KIND
                    | "core.note"
                    | "core.group"
                    | "core.set"
                    | "core.if"
                    | "core.filter"
                    | "core.switch"
                    | "core.merge"
                    | "core.splitOut"
                    | "core.sort"
                    | "core.compareDatasets"
                    | "core.deduplicate"
                    | "core.variable"
                    | wormation_engine::state::KV_KIND
                    | "core.stack"
                    | "core.http"
            )
        {
            return Some("node or retry policy is not eligible");
        }
        // The resolver can refresh a rotating token; keep sibling requests
        // from racing each other for the same stored credential in this pilot.
        if node.kind == "core.http" && node.config["authMode"] == "credential" {
            return Some("HTTP Request uses a stored credential");
        }
        let references = wormation_expr::referenced_nodes(&node.config);
        if !references.is_empty() {
            let upstream = definition.path_to(&node.id);
            if references
                .iter()
                .any(|id| id == &node.id || !upstream.contains(id.as_str()))
            {
                return Some("expression references a non-upstream node");
            }
        }
    }
    None
}

#[derive(Default)]
struct Pending<'a> {
    remaining: usize,
    successors: Vec<usize>,
    incoming: Vec<&'a Edge>,
    ready_at: Option<Instant>,
}

struct Completed {
    counts: PortCounts,
    bytes: usize,
}

/// Ranks use the existing topological order; readiness is decided independently.
struct Schedule<'a> {
    order: &'a [&'a Node],
    pending: Vec<Pending<'a>>,
    ready: BTreeSet<usize>,
    completed: HashMap<&'a str, Completed>,
    previous: HashMap<String, queue::NodeState>,
    record_ready: bool,
}

impl<'a> Schedule<'a> {
    fn new(
        definition: &'a FlowDefinition,
        order: &'a [&'a Node],
        states: Vec<queue::NodeState>,
        sizes: &HashMap<String, i64>,
        record_ready: bool,
    ) -> Self {
        let ranks: HashMap<_, _> = order
            .iter()
            .enumerate()
            .map(|(rank, node)| (node.id.as_str(), rank))
            .collect();
        let mut pending: Vec<_> = order.iter().map(|_| Pending::default()).collect();
        for edge in &definition.edges {
            let (from, to) = (ranks[edge.from.as_str()], ranks[edge.to.as_str()]);
            pending[from].successors.push(to);
            pending[to].incoming.push(edge);
            pending[to].remaining += 1;
        }
        let ready = pending
            .iter_mut()
            .enumerate()
            .filter_map(|(rank, node)| {
                if node.remaining == 0 {
                    node.ready_at = record_ready.then(Instant::now);
                    Some(rank)
                } else {
                    None
                }
            })
            .collect();
        let mut schedule = Self {
            order,
            pending,
            ready,
            completed: HashMap::new(),
            previous: HashMap::new(),
            record_ready,
        };
        // Restore the completed set before decrementing dependencies. A
        // completed node may have been reached out of the serial order.
        for state in states {
            if !matches!(state.status, RunStatus::Succeeded | RunStatus::Skipped) {
                schedule.previous.insert(state.node_id.clone(), state);
                continue;
            }
            let bytes = sizes
                .get(&state.node_id)
                .and_then(|&bytes| usize::try_from(bytes).ok())
                .unwrap_or(usize::MAX);
            schedule.completed.insert(
                &order[ranks[state.node_id.as_str()]].id,
                Completed {
                    counts: state.item_counts.0.into_iter().collect(),
                    bytes,
                },
            );
        }
        for (rank, node) in order.iter().enumerate() {
            if schedule.completed.contains_key(node.id.as_str()) {
                schedule.ready.remove(&rank);
                schedule.resolve(rank);
            }
        }
        schedule
    }

    fn resolve(&mut self, rank: usize) {
        // Each stored edge counts once, including multiple edges from one node.
        let successors = std::mem::take(&mut self.pending[rank].successors);
        for next in successors {
            self.pending[next].remaining -= 1;
            if self.pending[next].remaining == 0
                && !self.completed.contains_key(self.order[next].id.as_str())
            {
                self.pending[next].ready_at = self.record_ready.then(Instant::now);
                self.ready.insert(next);
            }
        }
    }

    fn inputs(&self, rank: usize) -> (Vec<&'a Edge>, usize) {
        let mut bytes = 0usize;
        let edges = self.pending[rank]
            .incoming
            .iter()
            .copied()
            .filter(|edge| {
                let Some(source) = self.completed.get(edge.from.as_str()) else {
                    return false;
                };
                if source.counts.get(&edge.from_port).is_none_or(|&n| n <= 0) {
                    return false;
                }
                // Charging the full producer size per edge overestimates
                // multi-port inputs without having to read payloads.
                bytes = bytes.saturating_add(source.bytes);
                true
            })
            .collect();
        (edges, bytes)
    }
}

enum End<'a> {
    Succeeded,
    Cancelled,
    Failed(Option<&'a str>, String),
}

impl Execution<'_> {
    pub(super) async fn walk_parallel(
        &self,
        run: &queue::ClaimedRun,
        trigger: &str,
        order: &[&Node],
    ) -> anyhow::Result<Outcome> {
        let end = match self.schedule(run, trigger, order).await {
            Ok(end) => end,
            Err(error) => End::Failed(None, format!("{error:#}")),
        };
        match end {
            End::Succeeded => return Ok(Outcome::Succeeded),
            End::Cancelled => {
                queue::stop_parallel(self.pool, self.claim, None, None).await?;
                tracing::info!("parallel run cancelled");
            }
            End::Failed(node, message) => {
                let error = node.map_or_else(
                    || message.clone(),
                    |id| format!("node `{id}` failed: {message}"),
                );
                queue::stop_parallel(
                    self.pool,
                    self.claim,
                    Some(&error),
                    node.map(|id| (id, message.as_str())),
                )
                .await?;
                tracing::warn!(%error, "parallel run stopped");
            }
        }
        Ok(Outcome::Finalized)
    }

    async fn schedule<'a>(
        &self,
        run: &'a queue::ClaimedRun,
        trigger: &str,
        order: &'a [&'a Node],
    ) -> anyhow::Result<End<'a>> {
        let (states, sizes) = if run.has_progress {
            let store = wormation_queue::PostgresExecutionStore(self.pool);
            tokio::try_join!(
                queue::node_states(self.pool, self.tenant, run.id),
                store.node_output_sizes(self.tenant, run.id),
            )?
        } else {
            Default::default()
        };
        let mut schedule =
            Schedule::new(&run.definition.0, order, states, &sizes, run.trace_detail);
        let mut active = FuturesUnordered::new();
        let mut exclusive = false;
        let mut extra_permit = None;
        let extra_slots = self.limits.parallel_slots.as_deref();
        let launch = |rank: usize,
                      inputs: Vec<&'a Edge>,
                      previous: Option<queue::NodeState>,
                      ready_at: Option<Instant>| async move {
            let node = order[rank];
            let result = self
                .run_ready(node, trigger, inputs, previous.as_ref(), ready_at)
                .await;
            (rank, result)
        };
        // Signal node contexts before dropping their outstanding futures.
        let _cancel_siblings = self.parallel_cancel.as_ref().unwrap().drop_guard_ref();
        let cancel = self.wait_for_claim_cancel();
        let deadline = wait_until(self.deadline);
        tokio::pin!(cancel, deadline);

        loop {
            let next = schedule.ready.first().map(|&rank| {
                let (inputs, bytes) = schedule.inputs(rank);
                (rank, inputs, bytes > MAX_OVERLAPPING_INPUT_BYTES)
            });
            let next = match next {
                Some((rank, inputs, large)) if active.is_empty() => {
                    exclusive = large;
                    schedule.ready.remove(&rank);
                    active.push(launch(
                        rank,
                        inputs,
                        schedule.previous.remove(&order[rank].id),
                        schedule.pending[rank].ready_at.take(),
                    ));
                    continue;
                }
                Some(next) if active.len() == 1 && !exclusive && !next.2 => Some(next),
                _ => None,
            };
            if active.is_empty() {
                ensure!(
                    schedule.completed.len() == order.len(),
                    "unresolved parallel nodes"
                );
                return Ok(End::Succeeded);
            }
            let acquire = async { extra_slots.expect("guarded by select").acquire().await };
            tokio::select! {
                biased;
                result = &mut cancel => {
                    result?;
                    return Ok(End::Cancelled);
                }
                _ = &mut deadline => return Ok(End::Failed(None, RUN_TIMEOUT.into())),
                Some((rank, result)) = active.next() => {
                    // Whichever sibling remains now occupies the base slot.
                    drop(extra_permit.take());
                    let id = order[rank].id.as_str();
                    match result? {
                        Step::Completed(counts, bytes) => {
                            schedule.completed.insert(id, Completed { counts, bytes });
                            schedule.resolve(rank);
                        }
                        Step::Failed(error) => return Ok(End::Failed(Some(id), error)),
                        Step::Halt(Outcome::Cancelled) => return Ok(End::Cancelled),
                        Step::Halt(_) => bail!("parallel node `{id}` attempted to suspend"),
                    }
                }
                permit = acquire, if next.is_some() && extra_slots.is_some() => {
                    let (rank, inputs, _) = next.expect("guarded by select");
                    extra_permit = Some(permit?);
                    schedule.ready.remove(&rank);
                    active.push(launch(
                        rank, inputs, schedule.previous.remove(&order[rank].id),
                        schedule.pending[rank].ready_at.take(),
                    ));
                }
            }
        }
    }

    async fn run_ready(
        &self,
        node: &Node,
        trigger: &str,
        inputs: Vec<&Edge>,
        previous: Option<&queue::NodeState>,
        ready_at: Option<Instant>,
    ) -> anyhow::Result<Step> {
        if queue::cancel_requested(self.pool, self.claim).await? {
            return Ok(Step::Halt(Outcome::Cancelled));
        }
        if let Some(state) = previous.filter(|state| state.status == RunStatus::Failed) {
            return Ok(Step::Failed(
                state.error.clone().unwrap_or_else(|| "node failed".into()),
            ));
        }
        if node.id != trigger && inputs.is_empty() {
            queue::node_skipped(self.pool, self.claim, &node.id).await?;
            return Ok(Step::Completed(PortCounts::new(), 0));
        }
        self.step_node(node, &inputs, previous, ready_at).await
    }
}
