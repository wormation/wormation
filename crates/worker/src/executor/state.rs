use super::{Execution, Outcome, Step, expired, lineage, trace, wait_until};
use chrono::{DateTime, Utc};
use wormation_db::{queue, workflow_variables as state};
use wormation_engine::{
    Node, NodeCatalog,
    row_exists::Output,
    state::{Batch, Operation},
};
use wormation_nodes::{ItemParents, MAIN, PortItems, PortParents};

impl Execution<'_> {
    pub(super) async fn execute_state(
        &self,
        node: &Node,
        mut batch: Batch,
        inputs: &lineage::InputLineage,
        deadline: Option<DateTime<Utc>>,
        trace: &mut trace::Capture<'_>,
    ) -> anyhow::Result<Step> {
        let start = trace.begin();
        let routing = match &batch.operation {
            Operation::KvExists { output, .. } => Some(*output),
            _ => None,
        };
        let per_item = matches!(
            &batch.operation,
            Operation::Kv(_) | Operation::KvExists { .. }
        );
        let mut tx = self.pool.begin().await?;
        let result = tokio::select! {
            biased;
            cancel=self.wait_for_cancel()=>{cancel?;trace.interrupt(start);return Ok(Step::Halt(Outcome::Cancelled))},
            _=wait_until(deadline)=>{trace.interrupt(start);return Ok(Step::Failed("state.timeout".into()))},
            result=state::execute(&mut tx,self.tenant,self.flow,self.claim,&batch.name,batch.operation)=>result
        };
        trace.end("execute", start);
        let value = match result {
            Ok(value) => value,
            Err(state::Error::Lost) => return Ok(Step::Halt(Outcome::Cancelled)),
            Err(error) => return Ok(Step::Failed(error.to_string())),
        };
        let limit = self.limits.max_node_output_bytes;
        if serde_json::to_vec(&value)?
            .len()
            .saturating_mul(if per_item { 1 } else { batch.items.len() })
            > limit
        {
            return Ok(Step::Failed(
                "state.quota: output exceeds node limit".into(),
            ));
        }
        let mut parents = PortParents::new();
        let mut output = PortItems::new();
        if let Some(routing) = routing {
            for (i, item) in batch.items.into_iter().enumerate() {
                let hit = value[i]
                    .as_bool()
                    .ok_or_else(|| anyhow::anyhow!("invalid KV existence result"))?;
                let Some(port) = routing.port(hit) else {
                    continue;
                };
                output.entry(port.into()).or_default().push(item);
                if !inputs.is_empty() {
                    parents
                        .entry(port.into())
                        .or_default()
                        .push(ItemParents::One((0, i)));
                }
            }
        } else {
            for (i, item) in batch.items.iter_mut().enumerate() {
                item[&batch.field] = if per_item {
                    value[i].clone()
                } else {
                    value.clone()
                };
                if !inputs.is_empty() {
                    parents
                        .entry(MAIN.into())
                        .or_default()
                        .push(ItemParents::One((0, i)));
                }
            }
            output.insert(MAIN.into(), batch.items);
        }
        let ancestry = match lineage::serialize(
            inputs,
            &self.registry.input_ports(node),
            &output,
            parents,
            limit,
        ) {
            Ok(v) => v,
            Err(e) => return Ok(Step::Failed(e.to_string())),
        };
        if expired(deadline) {
            return Ok(Step::Failed("state.timeout".into()));
        }
        if matches!(routing, Some(Output::Filter { .. }))
            && output.is_empty()
            && node.settings.emit_empty_success
        {
            output.insert(MAIN.into(), vec![serde_json::json!({})]);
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
