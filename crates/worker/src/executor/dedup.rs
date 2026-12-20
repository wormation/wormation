use chrono::{DateTime, Utc};
use serde_json::json;
use wormation_db::{queue, workflow_state};
use wormation_engine::{Node, NodeCatalog};
use wormation_nodes::{DedupBatch, ItemParents, MAIN, PortItems, PortParents};

use super::{Execution, Outcome, RUN_TIMEOUT, Step, expired, lineage, trace, wait_until};

impl Execution<'_> {
    pub(super) async fn execute_dedup(
        &self,
        node: &Node,
        batch: DedupBatch,
        inputs_lineage: &lineage::InputLineage,
        deadline: Option<DateTime<Utc>>,
        trace: &mut trace::Capture<'_>,
    ) -> anyhow::Result<Step> {
        let timeout = || {
            Step::Failed(
                if expired(self.deadline) {
                    RUN_TIMEOUT
                } else {
                    "node exceeded its timeout"
                }
                .into(),
            )
        };
        let start = trace.begin();
        let mut tx = self.pool.begin().await?;
        let claimed = tokio::select! {
            biased;
            result = self.wait_for_cancel() => {
                result?;
                trace.interrupt(start);
                return Ok(Step::Halt(Outcome::Cancelled));
            }
            _ = wait_until(deadline) => {
                trace.interrupt(start);
                return Ok(timeout());
            }
            result = workflow_state::claim_keys(
                &mut tx,
                workflow_state::DedupScope {
                    tenant: self.tenant,
                    flow: self.flow,
                    claim: self.claim,
                    node: &node.id,
                    generation: batch.generation,
                },
                batch.policy,
                &batch.keys,
            ) => result?,
        };
        trace.end("execute", start);
        let positions = match claimed {
            workflow_state::DedupClaim::Accepted(positions) => positions,
            workflow_state::DedupClaim::NodeQuota => {
                return Ok(Step::Failed(format!(
                    "deduplication state reached the limit of {} keys for this node and generation",
                    workflow_state::NODE_KEY_LIMIT
                )));
            }
            workflow_state::DedupClaim::TenantQuota => {
                return Ok(Step::Failed(format!(
                    "deduplication state reached the tenant limit of {} keys",
                    workflow_state::TENANT_KEY_LIMIT
                )));
            }
            workflow_state::DedupClaim::LostClaim => return Ok(Step::Halt(Outcome::Cancelled)),
        };

        let mut accepted = positions.into_iter().peekable();
        let mut parents = PortParents::new();
        let mut items = Vec::new();
        for (index, item) in batch.items.into_iter().enumerate() {
            if accepted.next_if_eq(&(index as i32)).is_some() {
                items.push(item);
                if !inputs_lineage.is_empty() {
                    parents
                        .entry(MAIN.into())
                        .or_default()
                        .push(ItemParents::One((0, index)));
                }
            }
        }
        if items.is_empty() && node.settings.emit_empty_success {
            items.push(json!({}));
        }
        let output = PortItems::from([(MAIN.into(), items)]);
        let ancestry = match lineage::serialize(
            inputs_lineage,
            &self.registry.input_ports(node),
            &output,
            parents,
            self.limits.max_node_output_bytes,
        ) {
            Ok(ancestry) => ancestry,
            Err(error) => return Ok(Step::Failed(error.to_string())),
        };
        if expired(deadline) {
            return Ok(timeout());
        }
        self.store_output(
            node,
            output,
            ancestry,
            queue::NodeCompletion::default(),
            trace,
            Some(tx),
        )
        .await
    }
}
