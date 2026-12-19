//! Read side of runs for the API: run details, history, cancellation and
//! paged access to node outputs.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::types::Json;
use uuid::Uuid;
use wormation_engine::FlowDefinition;
use wormation_triggers::WebhookResponse;

use crate::retention::{DataPolicy, FlowSettings};
use crate::{PgPool, Result, RunStatus};

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct RunSummary {
    pub id: Uuid,
    pub flow_id: Uuid,
    pub status: RunStatus,
    pub trigger: String,
    pub trigger_node: Option<String>,
    pub retry_of: Option<Uuid>,
    pub parent_run_id: Option<Uuid>,
    pub parent_flow_id: Option<Uuid>,
    pub parent_node_id: Option<String>,
    pub mode: String,
    pub data_policy: DataPolicy,
    pub error: Option<String>,
    pub attempts: i32,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub run_after: DateTime<Utc>,
    /// The run executed a definition that differs from the saved flow.
    pub draft: bool,
    pub awaiting_node: Option<String>,
    pub flow_version: Option<i64>,
    pub breakpoint_pause_id: Option<Uuid>,
    pub breakpoint_node: Option<String>,
    pub breakpoint_expires_at: Option<DateTime<Utc>>,
    pub history_run_id: Option<Uuid>,
    pub history_node_id: Option<String>,
    pub history_test: bool,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct RunRow {
    pub legacy_webhook_input: bool,
    #[sqlx(flatten)]
    pub summary: RunSummary,
    pub definition: Json<FlowDefinition>,
    pub settings: Json<FlowSettings>,
    pub variables: Json<Value>,
    pub stop_node: Option<String>,
    pub stop_before_target: bool,
    pub pinned_input: bool,
    pub trace_detail: bool,
}

macro_rules! summary_columns {
    () => {
        "r.id, r.flow_id, r.status, r.trigger, r.trigger_node, r.retry_of, r.mode, r.data_policy, r.error, r.attempts,
         r.created_at, r.started_at, r.finished_at,
         coalesce(r.breakpoint_expires_at, r.run_after) AS run_after, r.awaiting_node,
         r.breakpoint_pause_id, r.breakpoint_node, r.breakpoint_expires_at,
         r.history_run_id, r.history_node_id, r.history_test,
         r.parent_run_id, r.parent_node_id, r.flow_version,
         (SELECT p.flow_id FROM runs p WHERE p.tenant_id = r.tenant_id AND p.id = r.parent_run_id) AS parent_flow_id,
         (r.flow_version IS NULL AND r.mode = 'manual' AND r.definition IS DISTINCT FROM f.definition) AS draft"
    };
}

pub async fn get(pool: &PgPool, tenant_id: Uuid, id: Uuid) -> Result<Option<RunRow>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        summary_columns!(),
        ", r.definition, r.settings, r.variables, r.stop_node, r.stop_before_target, r.pinned_input, r.trace_detail, r.legacy_webhook_input
          FROM runs r JOIN flows f ON f.tenant_id = r.tenant_id AND f.id = r.flow_id
         WHERE r.tenant_id = $1 AND r.id = $2"
    ))
    .bind(tenant_id)
    .bind(id)
    .fetch_optional(pool)
    .await?)
}

/// Status only, for cheap polling.
pub async fn status(pool: &PgPool, tenant_id: Uuid, id: Uuid) -> Result<Option<RunSummary>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        summary_columns!(),
        "
          FROM runs r JOIN flows f ON f.tenant_id = r.tenant_id AND f.id = r.flow_id
         WHERE r.tenant_id = $1 AND r.id = $2"
    ))
    .bind(tenant_id)
    .bind(id)
    .fetch_optional(pool)
    .await?)
}

pub async fn webhook_response(
    pool: &PgPool,
    tenant: Uuid,
    id: Uuid,
) -> Result<Option<(RunStatus, Option<Json<WebhookResponse>>)>> {
    Ok(
        sqlx::query_as("SELECT status, response FROM runs WHERE tenant_id = $1 AND id = $2")
            .bind(tenant)
            .bind(id)
            .fetch_optional(pool)
            .await?,
    )
}

/// Newest first. Returns the page and the total count.
pub async fn list(
    pool: &PgPool,
    tenant_id: Uuid,
    flow_id: Uuid,
    limit: i64,
    offset: i64,
) -> Result<(Vec<RunSummary>, i64)> {
    let rows = sqlx::query_as(concat!(
        "SELECT ",
        summary_columns!(),
        "
          FROM runs r JOIN flows f ON f.tenant_id = r.tenant_id AND f.id = r.flow_id
         WHERE r.tenant_id = $1 AND r.flow_id = $2
         ORDER BY r.created_at DESC LIMIT $3 OFFSET $4"
    ))
    .bind(tenant_id)
    .bind(flow_id)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;
    let total =
        sqlx::query_scalar("SELECT count(*) FROM runs WHERE tenant_id = $1 AND flow_id = $2")
            .bind(tenant_id)
            .bind(flow_id)
            .fetch_one(pool)
            .await?;
    Ok((rows, total))
}

pub struct ExecutionFilter<'a> {
    pub tenant: Uuid,
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub flow: Option<Uuid>,
    pub status: Option<&'a str>,
    pub source: Option<&'a str>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct ExecutionKey {
    pub created_at: DateTime<Utc>,
    pub id: Uuid,
}

#[derive(Debug, sqlx::FromRow, Serialize)]
pub struct ExecutionRow {
    pub id: Uuid,
    pub flow_id: Uuid,
    pub flow_name: String,
    pub status: String,
    pub source: String,
    pub created_at: DateTime<Utc>,
    pub elapsed_seconds: Option<f64>,
    pub trigger_node_id: Option<String>,
    pub trigger_node_name: Option<String>,
    pub trigger_node_type: Option<String>,
    pub has_trigger_output: bool,
    pub retry: bool,
}

#[derive(Debug, sqlx::FromRow, Serialize)]
pub struct ExecutionStats {
    pub expired: i64,
    pub resolution: String,
    pub total: i64,
    pub succeeded: i64,
    pub failed: i64,
    pub cancelled: i64,
    pub queued: i64,
    pub running: i64,
    pub waiting: i64,
    pub average_elapsed_seconds: Option<f64>,
    pub success_rate: Option<f64>,
}

macro_rules! execution_predicate {
    () => {
        "r.tenant_id = $1 AND r.created_at >= $2 AND r.created_at < $3
         AND ($4::uuid IS NULL OR r.flow_id = $4)
         AND ($5::text IS NULL OR r.status = $5::text::run_status)
         AND ($6::text IS NULL OR r.trigger = $6)"
    };
}

pub async fn execution_page(
    pool: &PgPool,
    filter: &mut ExecutionFilter<'_>,
    before: Option<ExecutionKey>,
    limit: i64,
) -> Result<(Vec<ExecutionRow>, Option<ExecutionStats>)> {
    if let Some(before) = before {
        return Ok((
            execution_rows(pool, filter, Some(before), limit).await?,
            None,
        ));
    }

    // Keep the summary and first page consistent if a run changes status or
    // retention deletes it between the two reads.
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    // Expand only endpoints actually intersecting a matching aggregate.
    let (from,to): (DateTime<Utc>, DateTime<Utc>) = sqlx::query_as(
        "SELECT least($2,min(created_at)),greatest($3,max(created_at+
            CASE resolution WHEN 'hour' THEN interval '1 hour' ELSE interval '24 hours' END))
         FROM execution_buckets r WHERE tenant_id=$1 AND created_at >= $2::timestamptz-interval '24 hours'
           AND created_at < $3::timestamptz
           AND created_at+CASE resolution WHEN 'hour' THEN interval '1 hour' ELSE interval '24 hours' END > $2
           AND ($4::uuid IS NULL OR flow_id=$4) AND ($5::text IS NULL OR status=$5::text::run_status)
           AND ($6::text IS NULL OR trigger=$6)"
    ).bind(filter.tenant).bind(filter.from).bind(filter.to).bind(filter.flow)
      .bind(filter.status).bind(filter.source).fetch_one(&mut *tx).await?;
    filter.from = from;
    filter.to = to;
    let rows = execution_rows(&mut *tx, filter, None, limit).await?;
    let stats = sqlx::query_as(concat!(
        "WITH contributions AS (
            SELECT status,1 AS n,0 AS expired,0 AS tier,
              CASE WHEN status IN ('succeeded','failed','cancelled')
                   THEN extract(epoch FROM finished_at-started_at)*1000000 END AS us,
              (status IN ('succeeded','failed','cancelled') AND started_at IS NOT NULL AND finished_at IS NOT NULL)::int AS samples
            FROM runs r WHERE ",execution_predicate!(),
        " UNION ALL SELECT status,1,1,0,duration_us,(duration_us IS NOT NULL)::int FROM execution_facts r WHERE ",execution_predicate!(),
        " UNION ALL SELECT status,executions,executions,CASE resolution WHEN 'day' THEN 2 ELSE 1 END,total_us,samples FROM execution_buckets r WHERE ",execution_predicate!(),
        ") SELECT counts.*, succeeded::float8 / nullif(succeeded + failed, 0) AS success_rate
           FROM (
                SELECT coalesce(sum(n),0)::bigint AS total,
                       coalesce(sum(expired),0)::bigint AS expired,
                       CASE max(tier) WHEN 2 THEN 'day' WHEN 1 THEN 'hour' ELSE 'exact' END AS resolution,
                       coalesce(sum(n) FILTER (WHERE status = 'succeeded'),0)::bigint AS succeeded,
                       coalesce(sum(n) FILTER (WHERE status = 'failed'),0)::bigint AS failed,
                       coalesce(sum(n) FILTER (WHERE status = 'cancelled'),0)::bigint AS cancelled,
                       count(*) FILTER (WHERE status = 'queued') AS queued,
                       count(*) FILTER (WHERE status = 'running') AS running,
                       count(*) FILTER (WHERE status = 'waiting') AS waiting,
                       (sum(us)/nullif(sum(samples),0)/1000000)::float8 AS average_elapsed_seconds
                  FROM contributions) counts"
    ))
    .bind(filter.tenant)
    .bind(filter.from)
    .bind(filter.to)
    .bind(filter.flow)
    .bind(filter.status)
    .bind(filter.source)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((rows, Some(stats)))
}

async fn execution_rows<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    filter: &ExecutionFilter<'_>,
    before: Option<ExecutionKey>,
    limit: i64,
) -> Result<Vec<ExecutionRow>> {
    // Resolve snapshot metadata only after the limit. In particular, runs
    // outside this page may have very large or TOASTed definitions.
    Ok(sqlx::query_as(concat!(
        "WITH page AS MATERIALIZED (
             SELECT r.id, r.flow_id, r.created_at, r.status, r.trigger,
                    r.trigger_node, r.retry_of, r.started_at, r.finished_at, r.data_policy
               FROM runs r WHERE ",
        execution_predicate!(),
        "       AND ($7::timestamptz IS NULL OR (r.created_at, r.id) < ($7, $8::uuid))
              ORDER BY r.created_at DESC, r.id DESC
              LIMIT $9
         )
         SELECT p.id, p.flow_id, p.created_at, f.name AS flow_name, p.status::text AS status,
                p.trigger AS source, (p.retry_of IS NOT NULL) AS retry, p.trigger_node AS trigger_node_id,
                selected.name AS trigger_node_name, selected.kind AS trigger_node_type,
                (p.finished_at IS NOT NULL AND p.data_policy <> 'none'
                 AND NOT (p.data_policy = 'on_error' AND p.status = 'succeeded')
                 AND EXISTS (
                     SELECT 1 FROM node_runs n
                     JOIN node_run_outputs o USING (tenant_id, run_id, node_id)
                     WHERE n.tenant_id = $1 AND n.run_id = p.id AND n.node_id = p.trigger_node
                       AND n.status = 'succeeded' AND o.item_count > 0
                 )) AS has_trigger_output,
                CASE WHEN p.status IN ('succeeded', 'failed', 'cancelled')
                     THEN extract(epoch FROM p.finished_at - p.started_at)::float8 END AS elapsed_seconds
           FROM page p
           JOIN flows f ON f.tenant_id = $1 AND f.id = p.flow_id
           LEFT JOIN LATERAL (
                SELECT node->>'name' AS name, node->>'type' AS kind
                  FROM runs r
                  CROSS JOIN LATERAL jsonb_array_elements(r.definition->'nodes') AS nodes(node)
                 WHERE p.trigger_node IS NOT NULL AND r.tenant_id = $1
                   AND r.id = p.id AND node->>'id' = p.trigger_node
                 LIMIT 1
           ) selected ON true
          ORDER BY p.created_at DESC, p.id DESC"
    ))
    .bind(filter.tenant)
    .bind(filter.from)
    .bind(filter.to)
    .bind(filter.flow)
    .bind(filter.status)
    .bind(filter.source)
    .bind(before.map(|key| key.created_at))
    .bind(before.map(|key| key.id))
    .bind(limit)
    .fetch_all(executor)
    .await?)
}

pub async fn children(
    pool: &PgPool,
    tenant: Uuid,
    parent: Uuid,
    node: &str,
    limit: i64,
    offset: i64,
) -> Result<(Vec<RunSummary>, i64)> {
    let rows = sqlx::query_as(concat!(
        "SELECT ",
        summary_columns!(),
        " FROM runs r JOIN flows f ON f.tenant_id = r.tenant_id AND f.id = r.flow_id
           WHERE r.tenant_id = $1 AND r.parent_run_id = $2 AND r.parent_node_id = $3
           ORDER BY r.created_at, r.parent_ordinal, r.id LIMIT $4 OFFSET $5",
    ))
    .bind(tenant)
    .bind(parent)
    .bind(node)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;
    let total = sqlx::query_scalar(
        "SELECT count(*) FROM runs WHERE tenant_id = $1 AND parent_run_id = $2 AND parent_node_id = $3",
    ).bind(tenant).bind(parent).bind(node).fetch_one(pool).await?;
    Ok((rows, total))
}

/// Cancels a run: queued and waiting runs stop immediately, running ones
/// stop before their next node. Returns the new status, or `None` if the run
/// does not exist or already finished.
pub async fn request_cancel(pool: &PgPool, tenant_id: Uuid, id: Uuid) -> Result<Option<RunStatus>> {
    let mut tx = pool.begin().await?;
    // Take the parent's lock before snapshotting descendants. Starting a batch
    // uses the same lock, so it cannot enqueue children that escape cancellation.
    sqlx::query("SELECT id FROM runs WHERE tenant_id = $1 AND id = $2 FOR UPDATE")
        .bind(tenant_id)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
    let updated: Option<(RunStatus, Option<f64>)> = sqlx::query_as(
        "WITH RECURSIVE tree AS (
             SELECT id, status FROM runs WHERE tenant_id = $1 AND id = $2
               AND status IN ('queued', 'waiting', 'running')
             UNION ALL
             SELECT child.id, child.status FROM runs child JOIN tree p ON child.parent_run_id = p.id
              WHERE child.tenant_id = $1 AND child.awaited_by_parent
                AND child.status IN ('queued', 'waiting', 'running')
         ), updated AS (
         UPDATE runs SET
              cancel_requested = true,
              run_after = CASE WHEN breakpoint_pause_id IS NULL THEN run_after ELSE now() END,
              breakpoint_pause_id = NULL, breakpoint_node = NULL, breakpoint_expires_at = NULL,
             status = CASE WHEN status IN ('queued', 'waiting') THEN 'cancelled'::run_status ELSE status END,
             finished_at = CASE WHEN status IN ('queued', 'waiting') THEN now() ELSE finished_at END
         WHERE tenant_id = $1 AND id IN (SELECT id FROM tree) AND status IN ('queued', 'waiting', 'running')
          RETURNING id, status, extract(epoch FROM finished_at - created_at)::float8 AS elapsed
         )
         SELECT status, elapsed FROM updated WHERE id = $2",
    )
    .bind(tenant_id)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    if let Some((RunStatus::Cancelled, Some(seconds))) = updated {
        wormation_observability::metrics::run_finished("cancelled", seconds);
    }
    Ok(updated.map(|(status, _)| status))
}

/// An active run is never deleted, including by an overlapping bulk request.
pub async fn delete(pool: &PgPool, tenant: Uuid, id: Uuid) -> Result<bool> {
    let deleted = sqlx::query(
        "WITH owner AS MATERIALIZED (
             SELECT f.id FROM flows f JOIN runs r ON r.flow_id = f.id AND r.tenant_id = f.tenant_id
             WHERE f.tenant_id = $1 AND r.id = $2 FOR KEY SHARE OF f
         )
         DELETE FROM runs r USING owner WHERE r.tenant_id = $1 AND r.id = $2 AND r.flow_id = owner.id
            AND r.status IN ('succeeded', 'failed', 'cancelled')",
    )
    .bind(tenant)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(deleted.rows_affected() != 0)
}

pub async fn delete_before(
    pool: &PgPool,
    tenant: Uuid,
    flow: Uuid,
    before: DateTime<Utc>,
) -> Result<u64> {
    let deleted = sqlx::query(
        "WITH owner AS MATERIALIZED (
             SELECT id FROM flows WHERE tenant_id = $1 AND id = $2 FOR KEY SHARE
         )
         DELETE FROM runs r USING owner WHERE r.tenant_id = $1 AND r.flow_id = owner.id AND r.created_at < $3
            AND r.status IN ('succeeded', 'failed', 'cancelled')",
    )
    .bind(tenant)
    .bind(flow)
    .bind(before)
    .execute(pool)
    .await?;
    Ok(deleted.rows_affected())
}

pub struct OutputPage {
    pub offset: i64,
    pub limit: i64,
    pub max_item_bytes: Option<i32>,
}

/// Page the selected trigger's effective input independently of pins and output.
/// Apply the same one-level conversion as `Input::items` only to requested rows.
pub async fn trigger_input_page(
    pool: &PgPool,
    tenant: Uuid,
    run: Uuid,
    mode: wormation_triggers::input::Input,
    original: bool,
    page: OutputPage,
) -> Result<(i64, bool, Value)> {
    // The run can finish between fetching its summary and reading this page.
    // Failed or pending runs may contain an event that never passed the
    // worker's expansion check. Bound repeated metadata before constructing it.
    const MAX_REPEATED_BYTES: i64 = 16 * 1024 * 1024;
    let row: Option<(i32, bool, Json<Value>)> = sqlx::query_as(
        "WITH event AS MATERIALIZED (
             SELECT input, coalesce(input -> $6::text, input) AS payload
             FROM runs WHERE tenant_id = $1 AND id = $2
               AND (status IN ('queued', 'running', 'waiting') OR data_policy = 'full'
                    OR (data_policy = 'on_error' AND status <> 'succeeded'))
         ), batch AS MATERIALIZED (
             SELECT input, payload, jsonb_typeof(payload) = 'array' AS multiple,
                    CASE WHEN jsonb_typeof(payload) = 'array' THEN jsonb_array_length(payload) ELSE 1 END AS total,
                    CASE WHEN $7 AND jsonb_typeof(input) = 'object' AND jsonb_typeof(payload) = 'array'
                         THEN input - $6::text END AS metadata
             FROM event
         ), bounded AS MATERIALIZED (
             SELECT batch.*, octet_length(metadata::text) AS metadata_bytes FROM batch
         )
         SELECT total, jsonb_typeof(input) <> 'object' OR metadata IS NOT NULL OR ($6::text IS NOT NULL AND NOT $7),
                (SELECT coalesce(jsonb_agg(
                    CASE WHEN NOT $8 AND metadata_bytes * (i - $3 + 1) > $9::bigint
                         THEN jsonb_build_object('truncated', true, 'reason', 'page metadata limit')
                         WHEN $5::integer IS NOT NULL AND octet_length(e::text) > $5
                         THEN jsonb_build_object('truncated', true, 'serialized_bytes', octet_length(e::text))
                         ELSE e END ORDER BY i), '[]'::jsonb)
                 FROM generate_series($3::bigint, least(CASE WHEN $8 THEN 1 ELSE total END, $4::bigint)-1) AS t(i)
                 CROSS JOIN LATERAL (SELECT CASE WHEN multiple THEN payload -> i::int ELSE payload END AS element) part
                 CROSS JOIN LATERAL (SELECT CASE
                     WHEN $8 THEN input
                     WHEN metadata IS NOT NULL THEN metadata || jsonb_build_object($6::text, element)
                     WHEN $7 AND jsonb_typeof(input) = 'object' THEN input
                     WHEN NOT multiple AND element = 'null'::jsonb THEN '{}'::jsonb
                     WHEN jsonb_typeof(element) = 'object' THEN element
                     ELSE jsonb_build_object('value', element) END AS e) item)
         FROM bounded",
    )
    .bind(tenant)
    .bind(run)
    .bind(page.offset)
    .bind(page.offset.saturating_add(page.limit))
    .bind(page.max_item_bytes)
    .bind(mode.field())
    .bind(matches!(mode, wormation_triggers::input::Input::Split(_)))
    .bind(original)
    .bind(MAX_REPEATED_BYTES)
    .fetch_optional(pool)
    .await?;
    Ok(row.map_or_else(
        || (0, false, serde_json::json!([])),
        |(total, distinct, items)| (total.into(), distinct, items.0),
    ))
}

/// A page of a node's output port. `None` if the port has no items.
pub async fn output_page(
    pool: &PgPool,
    tenant: Uuid,
    run_id: Uuid,
    node_id: &str,
    port: &str,
    page: OutputPage,
) -> Result<Option<(i64, Value)>> {
    let row: Option<(i32, Json<Value>)> = sqlx::query_as(
        "SELECT item_count,
                 (SELECT coalesce(jsonb_agg(
                     CASE WHEN $6::integer IS NOT NULL AND octet_length(e::text) > $6
                          THEN jsonb_build_object('truncated', true, 'serialized_bytes', octet_length(e::text))
                          ELSE e END ORDER BY i), '[]'::jsonb)
                 FROM jsonb_array_elements(items) WITH ORDINALITY AS t(e, i)
                 WHERE i > $4 AND i <= $4 + $5)
          FROM node_run_outputs WHERE tenant_id = $7 AND run_id = $1 AND node_id = $2 AND port = $3",
    )
    .bind(run_id)
    .bind(node_id)
    .bind(port)
    .bind(page.offset)
    .bind(page.limit)
    .bind(page.max_item_bytes)
    .bind(tenant)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(count, page)| (count as i64, page.0)))
}

/// Read a complete output port only if the stored bytes fit the pin budget.
pub async fn pin_output(
    pool: &PgPool,
    tenant: Uuid,
    run: Uuid,
    node: &str,
    port: &str,
    max_bytes: Option<u32>,
) -> Result<Option<(i32, Option<Json<Value>>)>> {
    let limit = max_bytes
        .unwrap_or(u32::MAX)
        .min(wormation_engine::MAX_PIN_BYTES as u32) as i32;
    Ok(sqlx::query_as(
        "SELECT o.size_bytes, CASE WHEN o.size_bytes <= $5 THEN o.items END
            FROM node_run_outputs o
           WHERE o.tenant_id = $1 AND o.run_id = $2 AND o.node_id = $3 AND o.port = $4",
    )
    .bind(tenant)
    .bind(run)
    .bind(node)
    .bind(port)
    .bind(limit)
    .fetch_optional(pool)
    .await?)
}

/// Retrieve only explicitly named, completed nodes, with a fixed memory
/// budget. Prefer the main port, otherwise use the first populated port.
pub async fn expression_outputs(
    pool: &PgPool,
    tenant: Uuid,
    run: Uuid,
    ids: BTreeSet<String>,
) -> Result<BTreeMap<String, Vec<Value>>> {
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let rows: Vec<(String, Json<Vec<Value>>)> = sqlx::query_as(
        "WITH candidates AS (
             SELECT n.node_id, coalesce(o.port, '') AS port, coalesce(o.size_bytes, 0) AS bytes,
                    coalesce(o.item_count, 0) AS item_count
             FROM node_runs n LEFT JOIN LATERAL (
                 SELECT port, size_bytes, item_count FROM node_run_outputs
                  WHERE tenant_id = $3 AND run_id = $1 AND node_id = n.node_id
                 ORDER BY (port = 'main') DESC, port LIMIT 1
             ) o ON true
              WHERE n.tenant_id = $3 AND n.run_id = $1 AND n.node_id = ANY($2)
               AND (n.status = 'succeeded' OR (n.status = 'skipped' AND o.port IS NOT NULL))
             ORDER BY n.node_id LIMIT 16
         ), bounded AS (
             SELECT node_id, port, sum(bytes) OVER (ORDER BY node_id) AS used
             FROM candidates WHERE bytes <= 1048576 AND item_count <= 10000
         )
         SELECT b.node_id, coalesce(o.items, '[]'::jsonb)
         FROM bounded b LEFT JOIN node_run_outputs o
            ON o.tenant_id = $3 AND o.run_id = $1 AND o.node_id = b.node_id AND o.port = b.port
         WHERE b.used <= 1048576",
    )
    .bind(run)
    .bind(ids.into_iter().take(16).collect::<Vec<_>>())
    .bind(tenant)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(node, Json(items))| (node, items))
        .collect())
}

pub async fn preview_run_input(
    pool: &PgPool,
    tenant: Uuid,
    run: Uuid,
) -> Result<Option<Json<Value>>> {
    Ok(sqlx::query_scalar(
        "SELECT input FROM runs WHERE tenant_id = $1 AND id = $2 AND octet_length(input::text) <= 1048576",
    ).bind(tenant).bind(run).fetch_optional(pool).await?)
}

pub async fn preview_item(
    pool: &PgPool,
    tenant: Uuid,
    run: Uuid,
    node: &str,
    port: &str,
    offset: i32,
) -> Result<Option<Json<Value>>> {
    Ok(sqlx::query_scalar(
        "SELECT items->$5::int FROM node_run_outputs WHERE tenant_id = $4 AND run_id = $1 AND node_id = $2 AND port = $3
         AND octet_length((items->$5::int)::text) <= 1048576",
    )
    .bind(run)
    .bind(node)
    .bind(port)
    .bind(tenant)
    .bind(offset)
    .fetch_optional(pool)
    .await?)
}
