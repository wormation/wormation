use std::collections::BTreeMap;

use chrono::{Duration, Utc};
use serde_json::{Value, json};
use tracing::Span;
use wormation_db::{RunStatus, queue, subflows};
use wormation_engine::{Edge, FlowDefinition, LOOP_KIND, Node};
use wormation_nodes::{MAIN, PortItems};
use wormation_queue::ExecutionPayloadStore;
use wormation_triggers::subflow::{
    self, BatchConfig, BatchFailure, LoopConfig, LoopOutput, MAX_BATCH_ITEMS, MAX_CALLS,
};

use super::{Execution, Outcome, RUN_TIMEOUT, Step, expired, trace};
mod controlled;

impl Execution<'_> {
    pub(super) async fn execute_batches(
        &self,
        node: &Node,
        edges: &[&Edge],
        previous: Option<&queue::NodeState>,
        trace: &mut trace::Capture<'_>,
    ) -> anyhow::Result<Step> {
        let control = subflow::control(node).map_err(anyhow::Error::msg)?;
        let inline = if control.is_some() {
            Some(LoopConfig::default())
        } else if node.kind == LOOP_KIND {
            Some(LoopConfig::parse(&node.config).map_err(anyhow::Error::msg)?)
        } else {
            None
        };
        let config = if let Some(options) = &inline {
            BatchConfig {
                flow_id: self.flow,
                batch_size: options.size(),
                batch_failure: options.batch_failure,
                collect_results: options.output == LoopOutput::Items,
            }
        } else {
            BatchConfig::parse(&node.config)?
        };
        let attempt = queue::node_started(self.pool, self.claim, &node.id).await?;
        Span::current()
            .record("wormation.node.runtime", "native")
            .record("wormation.node.attempt", attempt);
        trace.set_attempt(attempt);

        let start = previous
            .filter(|state| state.attempts == attempt)
            .map_or_else(Utc::now, |state| state.started_at);
        let node_limit = node
            .settings
            .timeout_ms
            .map_or(Duration::days(1), |ms| Duration::milliseconds(ms as i64));
        let deadline = self.earlier_deadline(Some(start + node_limit));
        let progress =
            subflows::batch_progress(self.pool, self.tenant, self.claim.id, &node.id, attempt)
                .await?;
        Span::current().record("wormation.node.batch.count", progress.enqueued);

        if expired(deadline) {
            for child in progress.pending {
                wormation_db::runs::request_cancel(self.pool, self.tenant, child).await?;
            }
            return Ok(Step::Failed(
                if expired(self.deadline) {
                    RUN_TIMEOUT
                } else {
                    "batch execution exceeded the node deadline"
                }
                .into(),
            ));
        }
        if !progress.pending.is_empty() {
            anyhow::bail!("Cannot dispatch another wave while an iteration is running");
        }
        if let Some(control) = control {
            return self
                .execute_controlled(
                    node,
                    edges,
                    controlled::Resume {
                        control,
                        progress,
                        attempt,
                        deadline: deadline.expect("loop deadline"),
                    },
                    trace,
                )
                .await;
        }
        if let Some(ordinal) = progress.first_failure
            && inline.is_some()
            && config.batch_failure == BatchFailure::Stop
        {
            let reason = progress
                .first_error
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or("Open its iteration to inspect the error.");
            return Ok(Step::Failed(format!("Batch {ordinal} failed: {reason}")));
        }
        if let Some(child) = progress.last_child {
            let Some(status) = progress.last_status else {
                // A waiting parent is only claimable when its child finishes or
                // the deadline is reached. Never dispatch around a live child.
                anyhow::bail!("serial batch {child} is still running on a resumed claim");
            };
            if status != RunStatus::Succeeded && config.batch_failure == BatchFailure::Stop {
                return Ok(Step::Failed(format!(
                    "batch {} (run {child}) {}: {}",
                    progress.enqueued,
                    status.as_str(),
                    progress.last_error.as_deref().unwrap_or("no error details")
                )));
            }
        }

        let byte_limit = self.limits.max_node_output_bytes;
        if progress.output_bytes > byte_limit as i64 {
            return Ok(Step::Failed(subflows::Error::OutputSize.to_string()));
        }
        let offset = i64::from(progress.enqueued) * config.batch_size as i64;
        let preview = inline.is_some() && self.preview_loops.contains(node.id.as_str());
        let width = if preview {
            1
        } else {
            inline.as_ref().map_or(1, LoopConfig::width)
        };
        let read_start = trace.begin();
        let input = wormation_queue::PostgresExecutionStore(self.pool)
            .read_input_batch(
                self.tenant,
                self.claim.id,
                edges,
                queue::BatchWindow {
                    offset,
                    limit: (config.batch_size * width) as i64,
                    byte_limit: byte_limit as i64,
                },
            )
            .await?;
        trace.end("read_inputs", read_start);
        if !preview
            && (input.total as usize > MAX_BATCH_ITEMS
                || (input.total as usize).div_ceil(config.batch_size) > MAX_CALLS)
        {
            return Ok(Step::Failed(format!(
                "loops are limited to {MAX_BATCH_ITEMS} items and {MAX_CALLS} child runs"
            )));
        }

        if offset < input.total {
            let Some(items) = input.items else {
                return Ok(Step::Failed(subflows::Error::InputSize.to_string()));
            };
            Span::current()
                .record("input.items", items.len())
                .record("wormation.node.input.count", items.len() as i64);
            if expired(deadline) {
                return Ok(Step::Failed("serial batches exceeded the deadline".into()));
            }
            // Let the scoped walker stop before the selected step. A normal
            // iteration child would run the entire body, including that step.
            if preview {
                return self
                    .store_output(
                        node,
                        PortItems::from([("body".into(), items)]),
                        BTreeMap::new(),
                        queue::NodeCompletion::default(),
                        trace,
                        None,
                    )
                    .await;
            }
            trace.flush(self, &node.id).await;
            if let Some(options) = &inline {
                let Some((body, result_node)) = inline_body(self.definition, node)? else {
                    return Ok(Step::Failed(
                        "Add at least one step inside Loop over items.".into(),
                    ));
                };
                let mut items = items.into_iter();
                let mut inputs = Vec::new();
                while items.len() > 0 {
                    inputs.push(Value::Array(
                        items.by_ref().take(config.batch_size).collect(),
                    ));
                }
                let delay_ms = if offset == 0 {
                    0
                } else {
                    options.pause_ms as i64
                };
                let deadline = deadline.expect("batch node has a deadline");
                if Utc::now() + Duration::milliseconds(delay_ms) >= deadline {
                    return Ok(Step::Failed(
                        "The pause exceeds the remaining loop deadline.".into(),
                    ));
                }
                return match subflows::dispatch_inline(
                    self.pool,
                    subflows::InlineWave {
                        binding: None,
                        claim: self.claim,
                        tenant: self.tenant,
                        node: &node.id,
                        attempt,
                        offset: progress.enqueued,
                        body: &body,
                        result_node: &result_node,
                        inputs: &inputs,
                        collect: config.collect_results,
                        delay_ms,
                        deadline,
                    },
                )
                .await
                {
                    Ok(()) => Ok(Step::Halt(Outcome::Suspended)),
                    Err(subflows::Error::Database(error)) => Err(error.into()),
                    Err(error) => Ok(Step::Failed(error.to_string())),
                };
            }
            return match subflows::dispatch_batch(
                self.pool,
                subflows::Call {
                    claim: self.claim,
                    tenant: self.tenant,
                    node: &node.id,
                    key: &node.id,
                    attempt,
                    target: &wormation_triggers::subflow::Target::Flow(config.flow_id),
                    inputs: &[Value::Array(items)],
                    wait: true,
                    deadline,
                    byte_limit,
                },
                subflows::BatchPosition {
                    ordinal: progress.enqueued + 1,
                    flow_version: progress.flow_version,
                    collect_results: config.collect_results,
                },
            )
            .await
            {
                Ok(subflows::Dispatch::Waiting) => Ok(Step::Halt(Outcome::Suspended)),
                Ok(_) => anyhow::bail!("serial batch was already dispatched on this claim"),
                Err(subflows::Error::Database(error)) => Err(error.into()),
                Err(error) => Ok(Step::Failed(error.to_string())),
            };
        }

        let mut summary = json!({
            "items": input.total,
            "batches": progress.enqueued,
            "succeeded": progress.succeeded,
            "failed": progress.failed,
        });
        let results = if config.collect_results {
            subflows::batch_results(self.pool, self.tenant, self.claim.id, &node.id, attempt)
                .await?
        } else {
            Vec::new()
        };
        let output = if inline.is_some() && config.collect_results {
            results
        } else {
            if config.collect_results {
                summary["results"] = Value::Array(results);
            }
            vec![summary]
        };
        let error = (progress.failed > 0).then(|| format!("{} batches failed", progress.failed));
        self.store_output(
            node,
            PortItems::from([(MAIN.into(), output)]),
            BTreeMap::new(),
            queue::NodeCompletion {
                error: error.as_deref(),
                error_count: progress.failed,
                ..Default::default()
            },
            trace,
            None,
        )
        .await
    }
}

/// Project the owned chain, including nested bodies, into a child snapshot.
/// The final direct step, not whichever descendant finished last, owns output.
fn inline_body(
    definition: &FlowDefinition,
    node: &Node,
) -> anyhow::Result<Option<(FlowDefinition, String)>> {
    let bodies = definition.loop_bodies()?;
    let steps = &bodies[node.id.as_str()];
    let Some(last) = steps.last() else {
        return Ok(None);
    };
    let mut trigger = node.clone();
    trigger.kind = subflow::KIND.into();
    trigger.config = Value::Null;
    trigger.behavior_version = None;
    trigger.settings = Default::default();
    trigger.pin_data.clear();
    let mut body = FlowDefinition {
        nodes: vec![trigger],
        edges: vec![],
    };
    let mut stack = vec![node.id.as_str()];
    while let Some(owner) = stack.pop() {
        let mut previous = owner;
        for &step in &bodies[owner] {
            let mut edge = Edge::new(previous, &step.id);
            if previous == owner && owner != node.id {
                edge.from_port = "body".into();
            }
            body.edges.push(edge);
            body.nodes.push(step.clone());
            if step.kind == LOOP_KIND {
                stack.push(&step.id);
            }
            previous = &step.id;
        }
    }
    Ok(Some((body, last.id.clone())))
}
