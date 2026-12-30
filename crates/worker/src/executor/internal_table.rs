use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use wormation_db::{Uuid, internal_tables as store, queue};
use wormation_engine::{
    Node, NodeCatalog,
    internal_table::{Action, Batch, ClockBounds, Edit, FILTER_BYTES, Filters, PAGE},
    row_exists::Output as RowOutput,
};
use wormation_nodes::{ItemParents, MAIN, PortItems, PortParents};

use super::{Execution, Outcome, RUN_TIMEOUT, Step, expired, lineage, trace, wait_until};

// Only called for operands identified by the node *before* rendering.
// In other column types, templates produce a timestamp and bare text stays literal.
fn resolve_clock(
    source: &mut Value,
    kind: store::Kind,
    now: DateTime<Utc>,
    zone: wormation_expr::Tz,
) {
    if let Some(value) = kind.clock_value(now, zone) {
        *source = value;
    } else if source.as_str().is_some_and(wormation_expr::is_template) {
        *source = wormation_expr::clock_text(now, zone);
    }
}

fn resolve_clocks(
    action: &mut Action,
    schema: &store::Schema,
    zone: wormation_expr::Tz,
) -> store::Result<()> {
    let resolve = |filters: &mut Filters, clocks: &[ClockBounds]| {
        let now = Utc::now();
        let mut bounds = clocks.iter();
        filters.for_each_mut(|filter| {
            let clock = bounds.next().expect("one clock binding per filter");
            // Leave missing columns to normal validation with the filter path.
            if (clock.value || clock.upper)
                && let Ok(column) = schema.column(filter.column)
            {
                if clock.value {
                    resolve_clock(&mut filter.value, column.kind, now, zone);
                }
                if clock.upper {
                    resolve_clock(&mut filter.upper, column.kind, now, zone);
                }
            }
        });
        // A clock can expand a short source into a longer timestamp.
        if let Filters::Group(group) = filters
            && serde_json::to_vec(group).expect("filters serialize").len() > FILTER_BYTES
        {
            return Err(store::Error::Invalid(
                "grouped filters allow at most 64 KiB after rendering".into(),
            ));
        }
        Ok(())
    };
    match action {
        Action::List { query, clocks, .. } => resolve(&mut query.filters, clocks)?,
        Action::Exists { checks, .. } => {
            for (index, check) in checks.iter_mut().enumerate() {
                resolve(&mut check.filters, &check.clocks)
                    .map_err(|error| store::Error::Invalid(format!("item {index}: {error}")))?;
            }
        }
        Action::Edit {
            changes,
            clock_columns,
        } if !clock_columns.is_empty() => {
            let columns = clock_columns
                .iter()
                .map(|&id| schema.column(id))
                .collect::<store::Result<Vec<_>>>()?;
            for change in changes {
                let cells = match change {
                    Edit::Create { cells }
                    | Edit::Update { cells, .. }
                    | Edit::Upsert { cells, .. } => cells,
                    Edit::Delete { .. } => continue,
                };
                let now = Utc::now();
                for column in &columns {
                    if let Some(source) = cells.values.get_mut(&column.id) {
                        resolve_clock(source, column.kind, now, zone);
                    }
                }
            }
        }
        _ => {}
    }
    Ok(())
}

impl Execution<'_> {
    pub(super) async fn execute_internal_table(
        &self,
        node: &Node,
        batch: Batch,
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
        let is_list = matches!(batch.action, Action::List { .. });
        let is_exists = matches!(batch.action, Action::Exists { .. });
        let branching = matches!(
            batch.action,
            Action::Exists {
                output: RowOutput::Branches,
                ..
            }
        );
        let mut branches = PortParents::new();
        let outcome = tokio::select! {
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
            outcome = self.table_rows(&mut tx, batch, &mut branches) => outcome,
        };
        trace.end("internal_table", start);
        let mut output = match outcome {
            Ok(Some(output)) => output,
            Ok(None) => return Ok(Step::Halt(Outcome::Cancelled)),
            Err(error) => return Ok(Step::Failed(error.to_string())),
        };
        let parents = if inputs_lineage.is_empty() {
            PortParents::new()
        } else if is_exists {
            branches
        } else {
            output
                .iter()
                .map(|(port, items)| {
                    (
                        port.clone(),
                        (0..items.len())
                            .map(|index| ItemParents::One((0, if is_list { 0 } else { index })))
                            .collect(),
                    )
                })
                .collect()
        };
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
        if queue::cancel_requested(self.pool, self.claim).await? {
            return Ok(Step::Halt(Outcome::Cancelled));
        }
        if !branching && output.values().all(Vec::is_empty) && node.settings.emit_empty_success {
            output.insert(MAIN.into(), vec![json!({})]);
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

    async fn table_rows(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        mut batch: Batch,
        branches: &mut PortParents,
    ) -> store::Result<Option<PortItems>> {
        store::set_timeouts(tx).await?;
        let authority: Option<(i16, Option<Uuid>)> = sqlx::query_as(
            "SELECT internal_table_access, internal_table_actor FROM runs
             WHERE tenant_id = $1 AND id = $2 AND attempts = $3 AND status = 'running'
                   AND NOT cancel_requested FOR NO KEY UPDATE",
        )
        .bind(self.tenant)
        .bind(self.claim.id)
        .bind(self.claim.attempt)
        .fetch_optional(&mut **tx)
        .await?;
        let Some((access, actor)) = authority else {
            return Ok(None);
        };
        let write = matches!(batch.action, Action::Edit { .. });
        if !store::Access::from_code(access).permits(write) {
            return Err(store::Error::Invalid(
                "this execution is not authorized to use the internal table".into(),
            ));
        }
        let schema = store::row_schema(tx, self.tenant, batch.table, write).await?;
        // Use the same locked schema as validation and conflict-key lookup.
        resolve_clocks(&mut batch.action, &schema, self.info.timezone)?;
        let row_value = |mut row: store::Row| {
            let mut item: serde_json::Map<_, _> = schema
                .columns
                .iter()
                .filter_map(|column| {
                    row.values
                        .0
                        .remove(&column.id)
                        .map(|value| (column.key.clone(), value))
                })
                .collect();
            item.insert("id".into(), json!(row.id));
            item.insert("revision".into(), json!(row.revision));
            Value::Object(item)
        };
        let mut output = PortItems::new();
        let items: Vec<Value> = match batch.action {
            Action::Exists {
                checks,
                output: routing,
            } => {
                for (index, check) in checks.into_iter().enumerate() {
                    let hit = store::row_exists(tx, self.tenant, &schema, &check.filters)
                        .await
                        .map_err(|error| store::Error::Invalid(format!("item {index}: {error}")))?;
                    let Some(port) = routing.port(hit) else {
                        continue;
                    };
                    output.entry(port.into()).or_default().push(check.item);
                    branches
                        .entry(port.into())
                        .or_default()
                        .push(ItemParents::One((0, index)));
                }
                return Ok(Some(output));
            }
            Action::List {
                query, pagination, ..
            } => {
                let page =
                    store::list_rows(tx, self.tenant, &schema, &query, store::PAGE_BYTES).await?;
                if pagination {
                    output.insert(PAGE.into(), vec![json!({
                    "rowsReturned": page.rows.len(), "hasMore": page.has_more, "nextCursor": page.next_cursor
                })]);
                }
                page.rows.into_iter().map(row_value).collect()
            }
            Action::Get(ids) => {
                let mut items = Vec::with_capacity(ids.len());
                for id in ids {
                    items.push(row_value(
                        store::get_row(tx, self.tenant, &schema, id).await?,
                    ));
                }
                items
            }
            Action::Edit { changes, .. } => {
                store::edit_rows(tx, self.tenant, actor, &schema, &changes)
                    .await?
                    .into_iter()
                    .zip(changes)
                    .map(|(row, change)| {
                        if matches!(change, Edit::Delete { .. }) {
                            json!({"id": row.id})
                        } else {
                            row_value(row)
                        }
                    })
                    .collect()
            }
        };
        output.insert(MAIN.into(), items);
        Ok(Some(output))
    }
}
