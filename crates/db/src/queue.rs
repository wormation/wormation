//! Postgres-backed job queue. A run row is the job; `node_runs` and
//! `node_run_outputs` record progress so a re-claimed run resumes.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::types::Json;
use uuid::Uuid;
use wormation_engine::FlowDefinition;
use wormation_observability::{metrics, trace_parent};
use wormation_triggers::{ResponseMode, WebhookResponse};

use crate::{PgPool, Result, RunStatus, retention::FlowSettings};

#[derive(Debug, Clone, Copy)]
pub struct Claim {
    pub id: Uuid,
    pub attempt: i32,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ClaimedRun {
    pub agent_preview: Option<Value>,
    pub preview_wait_ms: i64,
    pub id: Uuid,
    pub tenant_id: Uuid,
    pub flow_id: Uuid,
    pub input: Json<Value>,
    pub legacy_webhook_input: bool,
    pub definition: Json<FlowDefinition>,
    pub attempts: i32,
    pub trace_parent: Option<String>,
    pub trigger_node: Option<String>,
    pub stop_node: Option<String>,
    pub stop_before_target: bool,
    pub pinned_input: bool,
    pub history_test: bool,
    pub breakpoint_nodes: Option<Vec<String>>,
    pub mode: String,
    pub settings: Json<FlowSettings>,
    pub parallel_nodes: Option<bool>,
    pub response_expected: bool,
    pub awaited_by_parent: bool,
    pub package_test_entry: Option<String>,
    pub variables: Json<Value>,
    pub started_at: DateTime<Utc>,
    pub claimed_at: DateTime<Utc>,
    pub trace_detail: bool,
    pub has_progress: bool,
    pub internal_table_access: i16,
    queue_wait_seconds: f64,
}

impl ClaimedRun {
    pub fn claim(&self) -> Claim {
        Claim {
            id: self.id,
            attempt: self.attempts,
        }
    }
}

/// How a run was started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunMode {
    /// Started from the editor; may execute an unsaved definition.
    Manual,
    /// Started by a trigger (API, webhook, …) on the saved flow.
    Trigger,
}

impl RunMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Trigger => "trigger",
        }
    }
}

pub struct Start<'a> {
    pub agent_preview: Option<&'a Value>,
    pub trigger: &'a str,
    pub mode: RunMode,
    pub node: Option<&'a str>,
    pub response: Option<(ResponseMode, u64)>,
    pub settings: Option<&'a FlowSettings>,
    pub stop_node: Option<&'a str>,
    pub stop_before_target: bool,
    pub pinned_input: bool,
    pub version: Option<i64>,
    pub trace_detail: bool,
    pub history_source: Option<(Uuid, &'a str)>,
    pub breakpoint_nodes: &'a [String],
    pub table_authority: crate::internal_tables::Authority,
}

impl<'a> Start<'a> {
    pub fn new(trigger: &'a str, mode: RunMode) -> Self {
        Self {
            agent_preview: None,
            trigger,
            mode,
            node: None,
            response: None,
            settings: None,
            stop_node: None,
            stop_before_target: false,
            pinned_input: false,
            version: None,
            trace_detail: false,
            history_source: None,
            breakpoint_nodes: &[],
            table_authority: Default::default(),
        }
    }
}

/// Enqueues a run of `flow_id`. Executes `definition` if given, otherwise a
/// snapshot of the saved flow. Returns `None` if the flow does not exist for
/// this tenant.
#[tracing::instrument(target = "wormation", skip_all, fields(%tenant_id, %flow_id, trigger = start.trigger))]
pub async fn enqueue<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    tenant_id: Uuid,
    flow_id: Uuid,
    start: Start<'_>,
    input: &Value,
    definition: Option<&FlowDefinition>,
) -> Result<Option<Uuid>> {
    Ok(sqlx::query_scalar(
         "INSERT INTO runs (tenant_id, flow_id, trigger, mode, input, definition, trace_parent, data_policy,
                            trigger_node, response_mode, response_until, settings, stop_node, flow_version, variables,
                            trace_detail, stop_before_target, history_run_id, history_node_id, history_test,
                            breakpoint_nodes, internal_table_access, internal_table_actor, pinned_input, legacy_webhook_input,agent_preview,
                            unsaved_draft, run_after)
          SELECT f.tenant_id, f.id, $3, $4,
                   CASE WHEN $16::uuid IS NULL THEN $5 ELSE
                       (SELECT input FROM runs WHERE tenant_id = f.tenant_id AND flow_id = f.id AND id = $16)
                   END,
                   coalesce($6, p.definition, f.definition), $7,
                  CASE WHEN $4 = 'manual' THEN 'full'
                       ELSE coalesce((effective.settings->>'data_policy')::execution_data_policy,
                                     s.data_policy, 'on_error')
                   END, $8, $9, now() + make_interval(secs => $10),
                   wormation_run_settings(f.tenant_id, effective.settings, p.published_timezone), $12,
                   CASE WHEN $6::jsonb IS NULL THEN coalesce(p.version, f.draft_version) ELSE $13 END,
                     rustmation_variables(f.tenant_id, effective.settings), $14, $15, $16, $17,
                     $16::uuid IS NOT NULL AND $12::text IS NOT NULL, $18,
                     CASE WHEN $4 = 'manual' THEN $19 WHEN $6::jsonb IS NULL THEN coalesce(p.internal_table_access, 0) ELSE 0 END,
                      CASE WHEN $4 = 'manual' THEN $20 WHEN $6::jsonb IS NULL THEN p.internal_table_actor END, $21,
                      CASE WHEN $16::uuid IS NULL THEN $3 = 'webhook' AND $8::text IS NULL
                           ELSE (SELECT legacy_webhook_input FROM runs WHERE tenant_id = f.tenant_id AND flow_id = f.id AND id = $16)
                       END,$22,
                      $4 = 'manual' AND $6::jsonb IS NOT NULL AND $13::bigint IS NULL,
                      -- Not now(): runs from one transaction must keep their order in the queue.
                      clock_timestamp()
           FROM (SELECT * FROM flows WHERE tenant_id = $1 AND id = $2 AND package_name IS NULL
                   AND archive_id IS NULL FOR SHARE) f
           LEFT JOIN tenant_settings s ON s.tenant_id = f.tenant_id
          LEFT JOIN flow_versions p ON $4 <> 'manual' AND p.tenant_id = f.tenant_id
              AND p.flow_id = f.id AND p.version = f.published_version
          CROSS JOIN LATERAL (SELECT coalesce($11, p.settings, f.settings) AS settings) effective
           WHERE ($4 = 'manual' OR p.version IS NOT NULL OR $6::jsonb IS NOT NULL)
         RETURNING id",
    )
    .bind(tenant_id)
    .bind(flow_id)
    .bind(start.trigger)
    .bind(start.mode.as_str())
    .bind(Json(input))
    .bind(definition.map(Json))
    .bind(trace_parent())
    .bind(start.node)
    .bind(start.response.map(|(mode, _)| mode.as_str()))
    .bind(start.response.map(|(_, seconds)| seconds as f64 + 5.0))
    .bind(start.settings.map(Json))
    .bind(start.stop_node)
    .bind(start.version)
    .bind(start.trace_detail)
    .bind(start.stop_before_target)
    .bind(start.history_source.map(|(run, _)| run))
    .bind(start.history_source.map(|(_, node)| node))
    .bind((!start.breakpoint_nodes.is_empty()).then_some(start.breakpoint_nodes))
    .bind(start.table_authority.access.code())
    .bind(start.table_authority.actor)
    .bind(start.pinned_input)
    .bind(start.agent_preview)
    .fetch_optional(executor)
    .await?)
}

macro_rules! claim_sql {
    ($predicate:literal) => {
        claim_sql!("", "$1", $predicate)
    };
    ($prefix:literal, $label:literal, $predicate:literal) => {
        concat!($prefix,"UPDATE runs SET status = 'running', worker_id = ",$label,", attempts = attempts + 1,
                 preview_claim=CASE WHEN agent_preview IS NOT NULL THEN attempts+1 END,
                started_at = coalesce(started_at, now()), heartbeat_at = now(),
                run_after = least(run_after, now()),
                awaiting_node = NULL, awaiting_attempt = NULL
         WHERE ", $predicate, "
           RETURNING id, tenant_id, flow_id, input, legacy_webhook_input, definition, attempts, trace_parent, trigger_node, stop_node, stop_before_target, mode,
                      agent_preview,coalesce(preview_wait_ms,0) AS preview_wait_ms,
                      settings, variables, started_at, heartbeat_at AS claimed_at, trace_detail, parallel_nodes, awaited_by_parent,
                       package_test_entry, history_test, pinned_input, breakpoint_nodes, internal_table_access,
                      response_mode IS NOT NULL AS response_expected,
                     EXISTS (SELECT 1 FROM node_runs n WHERE n.tenant_id = runs.tenant_id
                         AND n.run_id = runs.id) AS has_progress,
                    greatest(0, extract(epoch FROM now() - run_after))::float8 AS queue_wait_seconds")
    };
}

pub enum Claimant {
    Instance(Uuid),
    // Legacy execution fixtures simulate pre-registration workers (including
    // the cutover tests). No string-based entry point in production builds.
    #[cfg(feature = "claim-fixtures")]
    Fixture(String),
}
impl From<Uuid> for Claimant {
    fn from(id: Uuid) -> Self {
        Self::Instance(id)
    }
}
#[cfg(feature = "claim-fixtures")]
impl From<&str> for Claimant {
    fn from(label: &str) -> Self {
        Self::Fixture(label.to_owned())
    }
}

/// Keep the default hot path a single statement, including the shared locks.
pub async fn claim_next(pool: &PgPool, worker: impl Into<Claimant>) -> Result<Option<ClaimedRun>> {
    let query = match worker.into() {
        Claimant::Instance(id) => sqlx::query_as(claim_sql!(
            "WITH claimant AS MATERIALIZED (SELECT lock_workflow_worker($1) AS label) ",
            "(SELECT label FROM claimant)",
            "id = (SELECT dispatch_next_run() FROM claimant WHERE label IS NOT NULL)"
        ))
        .bind(id),
        #[cfg(feature = "claim-fixtures")]
        Claimant::Fixture(label) => {
            sqlx::query_as(claim_sql!("id = (SELECT dispatch_next_run())")).bind(label)
        }
    };
    let run: Option<ClaimedRun> = query.fetch_optional(pool).await?;
    if let Some(run) = &run {
        metrics::queue_wait(run.queue_wait_seconds);
    }
    Ok(run)
}

/// Broker records are hints, not authority. Serialize only capped tenants/flows
/// and read counts in a fresh statement after taking the advisory lock.
pub async fn claim_by_id(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    worker: impl Into<Claimant>,
    tenant: Uuid,
    id: Uuid,
) -> Result<Option<ClaimedRun>> {
    let worker: String = match worker.into() {
        Claimant::Instance(instance) => {
            sqlx::query_scalar::<_, Option<String>>("SELECT lock_workflow_worker($1)")
                .bind(instance)
                .fetch_one(&mut **tx)
                .await?
                .ok_or(crate::DbError::DispatchBlocked)?
        }
        #[cfg(feature = "claim-fixtures")]
        Claimant::Fixture(label) => label,
    };
    let caps: Option<(Uuid,Option<i32>,Option<i32>)> = sqlx::query_as(
        "SELECT r.flow_id, t.max_concurrent_runs,
                (coalesce(p.settings,f.settings)->>'max_concurrent_runs')::integer
           FROM runs r JOIN flows f ON f.tenant_id=r.tenant_id AND f.id=r.flow_id
           LEFT JOIN flow_versions p ON p.tenant_id=f.tenant_id AND p.flow_id=f.id AND p.version=f.published_version
           LEFT JOIN tenant_settings t ON t.tenant_id=r.tenant_id
          WHERE r.tenant_id=$1 AND r.id=$2 AND r.status IN ('queued','waiting')
            AND (r.run_after<=now() OR r.awaiting_node IS NOT NULL) FOR UPDATE OF r")
        .bind(tenant).bind(id).fetch_optional(&mut **tx).await?;
    let Some((flow, tenant_cap, flow_cap)) = caps else {
        return Ok(None);
    };
    if tenant_cap.is_some() || flow_cap.is_some() {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::uuid::text,164))")
            .bind(if tenant_cap.is_some() { tenant } else { flow })
            .execute(&mut **tx)
            .await?;
        let full: bool = sqlx::query_scalar(
            "SELECT count(*) >= coalesce($3,2147483647)
                 OR count(*) FILTER(WHERE flow_id=$2) >= coalesce($4,2147483647)
               FROM runs WHERE tenant_id=$1 AND status='running'",
        )
        .bind(tenant)
        .bind(flow)
        .bind(tenant_cap)
        .bind(flow_cap)
        .fetch_one(&mut **tx)
        .await?;
        if full {
            sqlx::query("INSERT INTO run_dispatch_outbox(tenant_id,run_id,flow_id,priority,run_after,admission_key,admission_order)
                SELECT tenant_id,id,flow_id,priority,now()+make_interval(secs=>0.5+random()*1.5),admission_key,admission_order
                FROM runs WHERE tenant_id=$1 AND id=$2")
                .bind(tenant).bind(id).execute(&mut **tx).await?;
            return Ok(None);
        }
    }
    // Both predicates push down into the indexed runs lookup inside the view.
    // A blocked key is woken by runs_wake_admission_waiters on owner completion.
    let run: Option<ClaimedRun> = sqlx::query_as(claim_sql!(
        "tenant_id=$2 AND id=$3 AND status IN ('queued','waiting') AND EXISTS
         (SELECT 1 FROM dispatchable_runs WHERE tenant_id=$2 AND id=$3)"
    ))
    .bind(worker)
    .bind(tenant)
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some(run) = &run {
        metrics::queue_wait(run.queue_wait_seconds);
    }
    Ok(run)
}

/// Global, aggregate depth for the operational metrics endpoint.
pub async fn depth(pool: &PgPool) -> Result<i64> {
    Ok(sqlx::query_scalar("SELECT count(*) FROM dispatchable_runs")
        .fetch_one(pool)
        .await?)
}

pub async fn set_tenant_concurrency(pool: &PgPool, tenant: Uuid, limit: Option<i32>) -> Result<()> {
    sqlx::query(
        "INSERT INTO tenant_settings (tenant_id, max_concurrent_runs) VALUES ($1, $2)
         ON CONFLICT (tenant_id) DO UPDATE SET max_concurrent_runs = EXCLUDED.max_concurrent_runs",
    )
    .bind(tenant)
    .bind(limit)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn heartbeat(pool: &PgPool, claim: Claim) -> Result<()> {
    sqlx::query("UPDATE runs SET heartbeat_at = now() WHERE id = $1 AND attempts = $2 AND status = 'running'")
        .bind(claim.id)
        .bind(claim.attempt)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn set_parallel_nodes(
    pool: &PgPool,
    claim: Claim,
    enabled: bool,
) -> Result<Option<bool>> {
    Ok(sqlx::query_scalar(
        "UPDATE runs SET parallel_nodes = coalesce(parallel_nodes, $3)
         WHERE id = $1 AND attempts = $2 AND status = 'running' AND NOT cancel_requested
         RETURNING parallel_nodes",
    )
    .bind(claim.id)
    .bind(claim.attempt)
    .bind(enabled)
    .fetch_optional(pool)
    .await?)
}

/// Record the worker's fallback selection without letting a stale attempt
/// change the trigger after another worker has claimed the run.
pub async fn record_trigger(pool: &PgPool, tenant: Uuid, claim: Claim, node: &str) -> Result<bool> {
    let result = sqlx::query(
        "UPDATE runs SET trigger_node = $4
          WHERE tenant_id = $1 AND id = $2 AND attempts = $3
            AND status = 'running' AND trigger_node IS NULL",
    )
    .bind(tenant)
    .bind(claim.id)
    .bind(claim.attempt)
    .bind(node)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() != 0)
}

/// Requeues runs whose worker stopped heart-beating (crash, kill), or fails
/// them after `max_attempts`. Returns the number of runs touched.
pub async fn requeue_stale(pool: &PgPool, stale_after_secs: i64, max_attempts: i32) -> Result<u64> {
    requeue_unleased(pool, stale_after_secs, max_attempts, &[]).await
}

pub async fn requeue_unleased(
    pool: &PgPool,
    stale_after_secs: i64,
    max_attempts: i32,
    leased: &[Uuid],
) -> Result<u64> {
    let mut tx = pool.begin().await?;
    if !crate::maintenance::try_lock(&mut tx, crate::maintenance::Task::WorkerRecovery).await? {
        return Ok(0);
    }
    expire_breakpoints(&mut tx).await?;
    sqlx::query("DELETE FROM ai_memory WHERE (tenant_id,id) IN
        (SELECT tenant_id,id FROM ai_memory WHERE preview_id IS NOT NULL AND preview_expires_at<=now()
         ORDER BY preview_expires_at LIMIT 1000)").execute(&mut *tx).await?;
    let done: Vec<(Uuid, RunStatus, Option<f64>)> = sqlx::query_as(
        "WITH stale AS MATERIALIZED (
             SELECT r.id, EXISTS (
                 SELECT 1 FROM subflow_calls c
                 WHERE c.tenant_id = r.tenant_id AND c.parent_run_id = r.id
                      AND (c.loop_source IS NOT NULL OR
                           (c.flow_version IS NOT NULL AND c.package_release_id IS NULL))
             ) AS batched
             FROM runs r WHERE r.status = 'running' AND r.heartbeat_at < now() - make_interval(secs => $1)
               AND NOT (r.id=ANY($3))
             FOR UPDATE OF r SKIP LOCKED
         ), recovery AS (
             SELECT s.id, s.batched,
                     CASE WHEN s.batched THEN r.batch_reclaims + 1
                          ELSE r.attempts - r.breakpoint_continues END >= $2 AS exhausted
             FROM stale s JOIN runs r USING (id)
         )
         UPDATE runs r SET
              status = CASE WHEN r.cancel_requested THEN 'cancelled'::run_status
                            WHEN s.exhausted THEN 'failed'::run_status ELSE 'queued'::run_status END,
              error = CASE WHEN r.cancel_requested THEN 'cancelled by user'
                           WHEN s.exhausted THEN 'worker lost (too many attempts)' ELSE r.error END,
              finished_at = CASE WHEN r.cancel_requested OR s.exhausted THEN now() ELSE NULL END,
              worker_id = NULL, batch_reclaims = r.batch_reclaims + s.batched::int
         FROM recovery s WHERE r.id = s.id
         RETURNING r.id, r.status, extract(epoch FROM r.finished_at - r.created_at)::float8",
    )
    .bind(stale_after_secs as f64)
    .bind(max_attempts)
    .bind(leased)
    .fetch_all(&mut *tx)
    .await?;
    for (run, status, _) in &done {
        if *status == RunStatus::Failed {
            enqueue_error_flow(&mut tx, *run).await?;
        }
    }
    tx.commit().await?;
    for (_, status, seconds) in &done {
        if let Some(seconds) = seconds {
            metrics::run_finished(status.as_str(), *seconds);
        }
    }
    Ok(done.len() as u64)
}

pub enum RetryResult {
    Queued(Uuid),
    NotFound,
    NotFailed,
    MissingOutputs,
    ChangedDefinition,
    RequiresFreshApproval,
    HistoricalSource,
    RequiresFreshWorkspace,
}

#[derive(sqlx::FromRow)]
pub struct ReuseSource {
    pub pinned_input: bool,
    pub definition: Json<FlowDefinition>,
    pub input: Json<Value>,
    pub trigger_node: Option<String>,
    pub manual: bool,
    pub variables: Json<Value>,
    pub environment: Option<String>,
    pub timezone: String,
}

/// Read only the immutable mode before preflight. Lock and recheck the full
/// checkpoint later, without holding a connection across other pool queries.
pub async fn uses_pinned_input(pool: &PgPool, tenant: Uuid, flow: Uuid, id: Uuid) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT pinned_input FROM runs WHERE tenant_id=$1 AND flow_id=$2 AND id=$3",
    )
    .bind(tenant)
    .bind(flow)
    .bind(id)
    .fetch_optional(pool)
    .await?
    .unwrap_or(false))
}

pub async fn reuse_source<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    tenant: Uuid,
    flow: Uuid,
    id: Uuid,
    historical: bool,
) -> Result<Option<ReuseSource>> {
    Ok(sqlx::query_as(
        "SELECT pinned_input, definition, CASE WHEN $4 THEN '{}'::jsonb ELSE input END AS input,
                trigger_node, mode = 'manual' AS manual, variables, settings->>'environment' AS environment,
                coalesce(settings->>'timezone','UTC') AS timezone FROM runs
         WHERE tenant_id = $1 AND flow_id = $2 AND id = $3 AND status IN ('succeeded','failed','cancelled')
           AND agent_preview IS NULL
           AND data_policy <> 'none' AND NOT (data_policy = 'on_error' AND status = 'succeeded')
         FOR SHARE",
    ).bind(tenant).bind(flow).bind(id).bind(historical).fetch_optional(executor).await?)
}

/// Inspect only checkpoint rows about to be copied. Typed file references are owned
/// by their originating runs and cannot survive independent retention of this run.
pub async fn historical_payload_state(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    tenant: Uuid,
    source: Uuid,
    nodes: &[&str],
) -> Result<(bool, bool)> {
    Ok(sqlx::query_as(
        r#"WITH file_ref(path) AS (VALUES (
             '$.**.binary ? (@.id.type() == "string" && @.size.type() == "number"
                && @.id like_regex "^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$" flag "i")'::jsonpath
           ))
           SELECT EXISTS (
               SELECT 1 FROM node_runs n CROSS JOIN LATERAL jsonb_each_text(n.item_counts) counts(port, total)
               LEFT JOIN node_run_outputs o ON o.tenant_id = n.tenant_id AND o.run_id = n.run_id
                   AND o.node_id = n.node_id AND o.port = counts.port
               WHERE n.tenant_id = $1 AND n.run_id = $2 AND n.node_id = ANY($3)
                 AND counts.total::bigint > 0 AND o.item_count IS DISTINCT FROM counts.total::bigint
           ), EXISTS (
               SELECT 1 FROM runs, file_ref
               WHERE tenant_id = $1 AND id = $2 AND jsonb_path_exists(input, path)
               UNION ALL
               SELECT 1 FROM node_run_outputs, file_ref
               WHERE tenant_id = $1 AND run_id = $2 AND node_id = ANY($3) AND jsonb_path_exists(items, path)
           )"#,
    )
    .bind(tenant)
    .bind(source)
    .bind(nodes)
    .fetch_one(&mut **tx)
    .await?)
}

/// Whether each node's pin holds exactly what the node emitted in the source run.
/// Omitted ports and empty arrays are equal: neither supplies items.
pub async fn pins_match_output(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    tenant: Uuid,
    source: Uuid,
    nodes: &[&str],
    pins: &[Json<&std::collections::BTreeMap<String, Vec<Value>>>],
) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT count(*) = cardinality($3)
         FROM unnest($3::text[], $4::jsonb[]) AS pin(node_id, ports)
         JOIN node_runs n ON n.tenant_id = $1 AND n.run_id = $2 AND n.node_id = pin.node_id
             AND n.status = 'succeeded'
         WHERE NOT EXISTS (
             SELECT 1 FROM (SELECT key AS port, value AS items FROM jsonb_each(pin.ports)
                            WHERE value <> '[]'::jsonb) pinned
             FULL JOIN (SELECT port, items FROM node_run_outputs
                        WHERE tenant_id = $1 AND run_id = $2 AND node_id = pin.node_id
                          AND item_count > 0) recorded USING (port)
             WHERE pinned.items IS DISTINCT FROM recorded.items
         ) AND NOT EXISTS (
             SELECT 1 FROM jsonb_each_text(n.item_counts) counts(port, total)
             WHERE counts.total::bigint > 0
               AND coalesce(pin.ports -> counts.port, '[]'::jsonb) = '[]'::jsonb
         )",
    )
    .bind(tenant)
    .bind(source)
    .bind(nodes)
    .bind(pins)
    .fetch_one(&mut **tx)
    .await?)
}

pub async fn copy_completed(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    tenant: Uuid,
    run: Uuid,
    original: Uuid,
    include: Option<&[&str]>,
    historical: bool,
) -> Result<u64> {
    let copied = sqlx::query(
        "INSERT INTO node_runs (tenant_id, run_id, node_id, status, item_counts, error, attempts, error_count,
                                started_at, finished_at, reused_from, plugin_digest)
         SELECT tenant_id, $1, node_id, status, item_counts, error,
                CASE WHEN $5 THEN 0 ELSE attempts END, error_count, started_at, finished_at, $2, plugin_digest
         FROM node_runs WHERE tenant_id = $4 AND run_id = $2 AND status IN ('succeeded', 'skipped')
            AND ($3::text[] IS NULL OR node_id = ANY($3))",
      ).bind(run).bind(original).bind(include).bind(tenant).bind(historical).execute(&mut **tx).await?.rows_affected();
    sqlx::query(
        "INSERT INTO node_run_outputs (tenant_id, run_id, node_id, port, items, item_count, size_bytes, lineage)
          SELECT o.tenant_id, $1, o.node_id, o.port, o.items, o.item_count, o.size_bytes, o.lineage
         FROM node_run_outputs o JOIN node_runs n
           ON n.tenant_id = o.tenant_id AND n.run_id = $1 AND n.node_id = o.node_id
         WHERE o.tenant_id = $3 AND o.run_id = $2 AND n.status IN ('succeeded', 'skipped')",
    )
    .bind(run)
    .bind(original)
    .bind(tenant)
    .execute(&mut **tx)
    .await?;
    Ok(copied)
}

/// Retry is an independent execution. Copy the completed prefix inside the
/// enqueue transaction so workers cannot see a partly populated retry.
pub async fn retry(
    pool: &PgPool,
    tenant: Uuid,
    original: Uuid,
    resume: bool,
    use_saved: bool,
) -> Result<RetryResult> {
    retry_authorized(
        pool,
        tenant,
        original,
        resume,
        use_saved,
        Default::default(),
    )
    .await
}

pub async fn retry_authorized(
    pool: &PgPool,
    tenant: Uuid,
    original: Uuid,
    resume: bool,
    use_saved: bool,
    authority: crate::internal_tables::Authority,
) -> Result<RetryResult> {
    use crate::retention::DataPolicy;

    let mut tx = pool.begin().await?;
    let source: Option<(RunStatus, DataPolicy, bool, bool)> = sqlx::query_as(
        "SELECT r.status, r.data_policy, $3 AND r.definition @> $4::jsonb, r.history_run_id IS NOT NULL
         FROM runs r JOIN flows f ON f.tenant_id = r.tenant_id AND f.id = r.flow_id
          WHERE r.tenant_id = $1 AND r.id = $2 AND f.package_name IS NULL AND r.agent_preview IS NULL
            AND f.archive_id IS NULL FOR SHARE OF r, f",
    )
    .bind(tenant)
    .bind(original)
    .bind(resume)
    .bind(Json(
        serde_json::json!({"nodes": [{"type": wormation_engine::APPROVAL_KIND}]}),
    ))
    .fetch_optional(&mut *tx)
    .await?;
    let Some((status, policy, requires_approval, historical)) = source else {
        return Ok(RetryResult::NotFound);
    };
    if status != RunStatus::Failed {
        return Ok(RetryResult::NotFailed);
    }
    if historical {
        return Ok(RetryResult::HistoricalSource);
    }
    if requires_approval {
        return Ok(RetryResult::RequiresFreshApproval);
    }
    if resume && policy.outputs_discarded(status) {
        return Ok(RetryResult::MissingOutputs);
    }
    if resume
        && sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM workspace_files WHERE tenant_id = $1 AND run_id = $2)
                 OR EXISTS (SELECT 1 FROM workflow_git_checkouts WHERE tenant_id = $1 AND run_id = $2)",
        )
        .bind(tenant)
        .bind(original)
        .fetch_one(&mut *tx)
        .await?
    {
        return Ok(RetryResult::RequiresFreshWorkspace);
    }
    // Compare and capture under one statement snapshot: locking the two rows
    // above does not prevent the tenant default or variables from changing.
    let run: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO runs (tenant_id, flow_id, trigger, mode, input, definition,
                            trace_parent, data_policy, trigger_node, settings, retry_of, stop_node, flow_version, variables,
                            trace_detail, stop_before_target, internal_table_access, internal_table_actor, pinned_input, legacy_webhook_input, unsaved_draft)
         SELECT r.tenant_id, r.flow_id, r.trigger, 'manual', r.input,
                CASE WHEN $3 THEN f.definition ELSE r.definition END, $4, 'full',
                CASE WHEN $3 AND r.definition <> f.definition THEN NULL ELSE r.trigger_node END,
                CASE WHEN $3 THEN wormation_run_settings(f.tenant_id, f.settings) ELSE r.settings END, r.id,
                 CASE WHEN $3 AND r.definition <> f.definition THEN NULL ELSE r.stop_node END,
                 CASE WHEN $3 THEN f.draft_version ELSE r.flow_version END,
                 CASE WHEN $3 THEN rustmation_variables(r.tenant_id, f.settings) ELSE r.variables END,
                 r.trace_detail, r.stop_before_target, $5, $6, r.pinned_input, r.legacy_webhook_input,
                 CASE WHEN $3 THEN false ELSE r.unsaved_draft END
         FROM runs r JOIN flows f ON f.tenant_id = r.tenant_id AND f.id = r.flow_id
         WHERE r.tenant_id = $1 AND r.id = $2
           AND (NOT $3 OR NOT ($7 OR r.stop_before_target) OR (
                r.definition = f.definition
                AND r.settings - 'timezone' = f.settings - 'timezone'
                AND coalesce(r.settings->>'timezone', 'UTC') = wormation_flow_timezone(f.tenant_id, f.settings)
                AND r.variables = rustmation_variables(r.tenant_id, f.settings)))
         RETURNING id",
    )
    .bind(tenant)
    .bind(original)
    .bind(use_saved)
    .bind(trace_parent())
    .bind(authority.access.code())
    .bind(authority.actor)
    .bind(resume)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(run) = run else {
        return Ok(RetryResult::ChangedDefinition);
    };
    if resume {
        copy_completed(&mut tx, tenant, run, original, None, false).await?;
    }
    tx.commit().await?;
    Ok(RetryResult::Queued(run))
}

/// Final state of a run. Never overrides a run cancelled meanwhile.
pub async fn finish(
    pool: &PgPool,
    claim: Claim,
    status: RunStatus,
    error: Option<&str>,
) -> Result<()> {
    if status == RunStatus::Failed {
        let mut tx = pool.begin().await?;
        if let Some((actual, seconds)) = finish_run(&mut *tx, claim, status, error).await? {
            if actual == RunStatus::Failed {
                enqueue_error_flow(&mut tx, claim.id).await?;
            }
            tx.commit().await?;
            metrics::run_finished(actual.as_str(), seconds);
        }
    } else if let Some((actual, seconds)) = finish_run(pool, claim, status, error).await? {
        metrics::run_finished(actual.as_str(), seconds);
    }
    Ok(())
}

/// Close the claim and settle parallel siblings in the same transaction. A
/// completion already under the run lock may commit; later writes are fenced.
pub async fn stop_parallel(
    pool: &PgPool,
    claim: Claim,
    error: Option<&str>,
    node_error: Option<(&str, &str)>,
) -> Result<()> {
    let mut tx = pool.begin().await?;
    let owner: Option<(Uuid, bool)> = sqlx::query_as(
        "SELECT tenant_id, cancel_requested FROM runs
         WHERE id = $1 AND attempts = $2 AND status = 'running' FOR UPDATE",
    )
    .bind(claim.id)
    .bind(claim.attempt)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((tenant, cancelled)) = owner else {
        return Ok(());
    };
    let status = if cancelled || error.is_none() {
        RunStatus::Cancelled
    } else {
        if let Some((node, message)) = node_error {
            set_node(
                &mut *tx,
                claim,
                node,
                RunStatus::Failed,
                Some(message),
                None,
                None,
            )
            .await?;
        }
        RunStatus::Failed
    };
    sqlx::query(
        "UPDATE node_runs SET status = 'cancelled', finished_at = now(), updated_at = now()
         WHERE tenant_id = $1 AND run_id = $2 AND status = 'running'",
    )
    .bind(tenant)
    .bind(claim.id)
    .execute(&mut *tx)
    .await?;
    if let Some((actual, seconds)) = finish_run(&mut *tx, claim, status, error).await? {
        if actual == RunStatus::Failed {
            enqueue_error_flow(&mut tx, claim.id).await?;
        }
        tx.commit().await?;
        metrics::run_finished(actual.as_str(), seconds);
    }
    Ok(())
}

async fn finish_run<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    claim: Claim,
    status: RunStatus,
    error: Option<&str>,
) -> Result<Option<(RunStatus, f64)>> {
    let elapsed = sqlx::query_as(
        "WITH finished AS (
         UPDATE runs SET status = CASE WHEN cancel_requested THEN 'cancelled'::run_status ELSE $2 END,
             error = CASE WHEN cancel_requested THEN 'cancelled by user' ELSE $3 END, finished_at = now(),
             response = CASE WHEN response IS NULL AND response_until > clock_timestamp()
                               AND response_mode = 'when_finished' AND $2 = 'succeeded' AND NOT cancel_requested THEN (
                 SELECT jsonb_build_object('status', 200, 'headers', '[]'::jsonb, 'body',
                     CASE WHEN octet_length((o.items -> 0)::text) <= 1048576 THEN o.items -> 0 ELSE NULL END)
                 FROM node_runs n LEFT JOIN LATERAL (
                      SELECT items FROM node_run_outputs o
                      WHERE o.tenant_id = runs.tenant_id AND o.run_id = n.run_id AND o.node_id = n.node_id
                     ORDER BY (o.port = 'main') DESC, o.port LIMIT 1
                 ) o ON true
                   WHERE n.tenant_id = runs.tenant_id AND n.run_id = runs.id
                    AND (n.status = 'succeeded' OR (n.status = 'skipped' AND o.items IS NOT NULL))
                 ORDER BY n.finished_at DESC, n.node_id DESC LIMIT 1
             ) ELSE response END
          WHERE id = $1 AND status = 'running' AND attempts = $4
           RETURNING tenant_id, id, trigger, status, extract(epoch FROM finished_at - created_at)::float8 AS seconds
         ), captured AS (
           UPDATE mcp_workflow_calls c SET result = coalesce((
               SELECT CASE WHEN o.item_count <= 1000 AND octet_length(o.items::text) <= 32768
                         THEN jsonb_build_object('items', o.items)
                         ELSE jsonb_build_object('limit_exceeded', true) END
               FROM node_run_outputs o
               WHERE o.tenant_id = c.tenant_id AND o.run_id = c.run_id
                 AND o.node_id = c.result_node AND o.port = c.result_port
           ), jsonb_build_object('items', '[]'::jsonb))
           FROM finished f WHERE f.trigger = 'mcp_workflow' AND f.status = 'succeeded'
             AND c.tenant_id = f.tenant_id AND c.run_id = f.id
             AND c.created_at > clock_timestamp() - interval '15 minutes'
         )
         SELECT status, seconds FROM finished",
    )
    .bind(claim.id)
    .bind(status)
    .bind(error)
    .bind(claim.attempt)
    .fetch_optional(executor)
    .await?;
    Ok(elapsed)
}

async fn enqueue_error_flow(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    source: Uuid,
) -> Result<()> {
    let target: Option<(Uuid, Uuid, String, Json<Value>)> = sqlx::query_as(
        "SELECT r.tenant_id, f.id, trigger.node ->> 'id', jsonb_build_object(
             'run', r.id, 'flow', r.flow_id, 'failedNode', (
                 SELECT node_id FROM node_runs WHERE tenant_id = r.tenant_id AND run_id = r.id AND status = 'failed'
                 ORDER BY finished_at DESC LIMIT 1
             ), 'error', r.error, 'url', '/flows/' || r.flow_id || '?run=' || r.id
         )
          FROM runs r JOIN flows f ON f.tenant_id = r.tenant_id
            AND f.id = (r.settings->>'error_flow_id')::uuid AND f.enabled
          JOIN flow_versions p ON p.tenant_id = f.tenant_id AND p.flow_id = f.id AND p.version = f.published_version
          CROSS JOIN LATERAL (
              SELECT node FROM jsonb_array_elements(p.definition->'nodes') node
              WHERE node->>'type' = 'trigger.error' LIMIT 1
          ) trigger
           WHERE r.id = $1 AND NOT r.stop_before_target AND r.history_run_id IS NULL
             AND r.trigger <> 'error' AND r.flow_id <> f.id FOR SHARE OF f",
    )
    .bind(source)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some((tenant, flow, node, Json(input))) = target {
        enqueue(
            &mut **tx,
            tenant,
            flow,
            Start {
                node: Some(&node),
                ..Start::new("error", RunMode::Trigger)
            },
            &input,
            None,
        )
        .await?;
    }
    Ok(())
}

pub async fn cancel_requested(pool: &PgPool, claim: Claim) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "WITH RECURSIVE callers AS (
             SELECT tenant_id, parent_run_id, awaited_by_parent, cancel_requested
               FROM runs WHERE id = $1 AND attempts = $2 AND status = 'running'
             UNION ALL
             SELECT p.tenant_id, p.parent_run_id, p.awaited_by_parent,
                    p.cancel_requested OR p.status IN ('failed', 'cancelled')
               FROM runs p JOIN callers c ON p.tenant_id = c.tenant_id AND p.id = c.parent_run_id
              WHERE c.awaited_by_parent AND NOT c.cancel_requested
         )
         SELECT coalesce(bool_or(cancel_requested), true) FROM callers",
    )
    .bind(claim.id)
    .bind(claim.attempt)
    .fetch_one(pool)
    .await?)
}

pub async fn park_breakpoint(
    pool: &PgPool,
    tenant: Uuid,
    claim: Claim,
    node: &str,
    deadline: Option<DateTime<Utc>>,
) -> Result<bool> {
    let result = sqlx::query(
        "UPDATE runs SET status = 'waiting', run_after = 'infinity', worker_id = NULL,
                breakpoint_pause_id = gen_random_uuid(), breakpoint_node = $4,
                breakpoint_expires_at = least(clock_timestamp() + interval '30 minutes', $5)
         WHERE tenant_id = $1 AND id = $2 AND attempts = $3 AND status = 'running'
           AND NOT cancel_requested AND mode = 'manual' AND $4 = ANY(breakpoint_nodes)",
    )
    .bind(tenant)
    .bind(claim.id)
    .bind(claim.attempt)
    .bind(node)
    .bind(deadline)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() != 0)
}

pub async fn continue_breakpoint(
    pool: &PgPool,
    tenant: Uuid,
    run: Uuid,
    pause: Uuid,
) -> Result<bool> {
    let resumed: Option<Uuid> = sqlx::query_scalar(
        "UPDATE runs SET status = 'queued', run_after = now(),
                breakpoint_nodes = array_remove(breakpoint_nodes, breakpoint_node),
                breakpoint_continues = breakpoint_continues + 1,
                breakpoint_pause_id = NULL, breakpoint_node = NULL, breakpoint_expires_at = NULL
            WHERE tenant_id = $1 AND id = $2 AND status = 'waiting' AND NOT cancel_requested
              AND breakpoint_pause_id = $3 AND breakpoint_expires_at > clock_timestamp()
              AND agent_preview IS NULL
            RETURNING id",
    )
    .bind(tenant)
    .bind(run)
    .bind(pause)
    .fetch_optional(pool)
    .await?;
    Ok(resumed.is_some())
}

async fn expire_breakpoints(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>) -> Result<()> {
    sqlx::query(
        "WITH expired AS (
            SELECT tenant_id, id FROM runs
            WHERE status = 'waiting' AND breakpoint_pause_id IS NOT NULL AND breakpoint_expires_at <= now()
            ORDER BY breakpoint_expires_at LIMIT 100 FOR UPDATE SKIP LOCKED
         )
         UPDATE runs r SET status = 'cancelled', finished_at = now(), run_after = now(),
             error = 'breakpoint pause expired', breakpoint_pause_id = NULL,
             breakpoint_node = NULL, breakpoint_expires_at = NULL
         FROM expired WHERE r.tenant_id = expired.tenant_id AND r.id = expired.id",
    )
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Status of one node in a run; small, never contains item data.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct NodeState {
    pub plugin_digest: Option<String>,
    pub node_id: String,
    pub status: RunStatus,
    pub item_counts: Json<BTreeMap<String, i64>>,
    pub error: Option<String>,
    pub resume_at: Option<DateTime<Utc>>,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub attempts: i32,
    pub error_count: i32,
    pub retry_at: Option<DateTime<Utc>>,
    pub reused_from: Option<Uuid>,
    pub usage: Option<Json<Value>>,
}

impl NodeState {
    pub fn count(&self, port: &str) -> i64 {
        self.item_counts.0.get(port).copied().unwrap_or(0)
    }
}

pub async fn node_states<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    tenant: Uuid,
    run_id: Uuid,
) -> Result<Vec<NodeState>> {
    Ok(sqlx::query_as(
        "SELECT node_id, status, item_counts, error, resume_at, started_at, finished_at,
                attempts, error_count, retry_at, reused_from, usage, plugin_digest
         FROM node_runs WHERE tenant_id = $1 AND run_id = $2 ORDER BY started_at, node_id",
    )
    .bind(tenant)
    .bind(run_id)
    .fetch_all(executor)
    .await?)
}

pub async fn record_plugin_digest(
    pool: &PgPool,
    tenant: Uuid,
    claim: Claim,
    node: &str,
    digest: &str,
) -> Result<()> {
    sqlx::query(
        "UPDATE node_runs n SET plugin_digest=$4 FROM runs r
        WHERE n.tenant_id=$1 AND n.run_id=$2 AND n.node_id=$3 AND r.tenant_id=n.tenant_id
        AND r.id=n.run_id AND r.attempts=$5 AND r.status='running'",
    )
    .bind(tenant)
    .bind(claim.id)
    .bind(node)
    .bind(digest)
    .bind(claim.attempt)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn node_output_sizes(
    pool: &PgPool,
    tenant: Uuid,
    run: Uuid,
) -> Result<std::collections::HashMap<String, i64>> {
    Ok(sqlx::query_as(
        "SELECT node_id, sum(size_bytes)::bigint FROM node_run_outputs
         WHERE tenant_id = $1 AND run_id = $2 GROUP BY node_id",
    )
    .bind(tenant)
    .bind(run)
    .fetch_all(pool)
    .await?
    .into_iter()
    .collect())
}

pub(crate) async fn set_node<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    claim: Claim,
    node_id: &str,
    status: RunStatus,
    error: Option<&str>,
    resume_at: Option<DateTime<Utc>>,
    retry_at: Option<DateTime<Utc>>,
) -> Result<i32> {
    let attempts = sqlx::query_scalar(
        "INSERT INTO node_runs (tenant_id, run_id, node_id, status, error, resume_at, finished_at, attempts, retry_at, error_count)
         SELECT tenant_id, id, $2, $3, $4, $5, CASE WHEN $3 IN ('running', 'waiting') THEN NULL ELSE now() END,
                CASE WHEN $3 = 'running' THEN 1 ELSE 0 END, $7, CASE WHEN $3 = 'failed' THEN 1 ELSE 0 END
         FROM runs WHERE id = $1 AND attempts = $6 AND status = 'running'
              AND ($3 <> 'running' OR NOT cancel_requested) FOR SHARE
         ON CONFLICT (tenant_id, run_id, node_id) DO UPDATE SET
              status = EXCLUDED.status, error = EXCLUDED.error, resume_at = EXCLUDED.resume_at,
              finished_at = EXCLUDED.finished_at, updated_at = now(), retry_at = EXCLUDED.retry_at,
              error_count = EXCLUDED.error_count,
              attempts = node_runs.attempts + CASE WHEN EXCLUDED.status <> 'running' THEN 0
                  WHEN node_runs.status = 'waiting' AND node_runs.retry_at IS NULL THEN 0
                  WHEN node_runs.status = 'running' AND (
                       EXISTS (SELECT 1 FROM subflow_calls c
                         WHERE c.tenant_id = node_runs.tenant_id AND c.parent_run_id = node_runs.run_id
                        AND c.node_id = node_runs.node_id AND c.attempt = node_runs.attempts)
                       OR EXISTS (SELECT 1 FROM agent_steps s
                         WHERE s.tenant_id = node_runs.tenant_id AND s.run_id = node_runs.run_id
                        AND s.node_id = node_runs.node_id AND s.attempt = node_runs.attempts)
                  ) THEN 0
                  ELSE 1 END,
              started_at = CASE WHEN EXCLUDED.status = 'running' AND node_runs.status <> 'waiting'
                    AND NOT (node_runs.status = 'running' AND EXISTS (
                       SELECT 1 FROM subflow_calls c
                       WHERE c.tenant_id = node_runs.tenant_id AND c.parent_run_id = node_runs.run_id
                         AND c.node_id = node_runs.node_id AND c.attempt = node_runs.attempts
                         AND c.flow_version IS NOT NULL))
                                 THEN now() ELSE node_runs.started_at END
         RETURNING attempts",
    )
    .bind(claim.id)
    .bind(node_id)
    .bind(status)
    .bind(error)
    .bind(resume_at)
    .bind(claim.attempt)
    .bind(retry_at)
    .fetch_one(executor)
    .await?;
    Ok(attempts)
}

pub async fn node_started(pool: &PgPool, claim: Claim, node_id: &str) -> Result<i32> {
    set_node(pool, claim, node_id, RunStatus::Running, None, None, None).await
}

pub async fn node_skipped(pool: &PgPool, claim: Claim, node_id: &str) -> Result<()> {
    set_node(pool, claim, node_id, RunStatus::Skipped, None, None, None).await?;
    Ok(())
}

pub async fn node_failed(pool: &PgPool, claim: Claim, node_id: &str, error: &str) -> Result<()> {
    set_node(
        pool,
        claim,
        node_id,
        RunStatus::Failed,
        Some(error),
        None,
        None,
    )
    .await?;
    Ok(())
}

/// Records a Wait or a retry deadline; long delays release the worker claim.
pub async fn node_delayed(
    pool: &PgPool,
    claim: Claim,
    node_id: &str,
    until: DateTime<Utc>,
    retry_error: Option<&str>,
    release: bool,
) -> Result<()> {
    let mut tx = pool.begin().await?;
    let tenant = sqlx::query_scalar::<_, Uuid>(
        "SELECT tenant_id FROM runs WHERE id = $1 AND attempts = $2 AND status = 'running' FOR UPDATE",
    )
    .bind(claim.id)
    .bind(claim.attempt)
    .fetch_one(&mut *tx)
    .await?;
    set_node(
        &mut *tx,
        claim,
        node_id,
        RunStatus::Waiting,
        retry_error,
        Some(until),
        retry_error.map(|_| until),
    )
    .await?;
    if release {
        sqlx::query(
            "UPDATE runs SET status = CASE WHEN cancel_requested THEN 'cancelled'::run_status ELSE 'waiting' END,
                    run_after = CASE WHEN EXISTS (SELECT 1 FROM discord_waits WHERE tenant_id=$3 AND run_id=$1 AND node_id=$4 AND answered_at IS NOT NULL)
                                     THEN now() ELSE $2 END,
                    worker_id = NULL, finished_at = CASE WHEN cancel_requested THEN now() END
             WHERE id = $1 AND tenant_id=$3",
        ).bind(claim.id).bind(until).bind(tenant).bind(node_id).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(())
}

/// One serialized output port.
pub struct PortOutput<'a> {
    pub port: &'a str,
    /// A JSON array of items.
    pub items_json: &'a str,
    pub item_count: i64,
    pub lineage_json: Option<&'a str>,
}

#[derive(Default)]
pub struct NodeCompletion<'a> {
    pub log_summary: Option<&'a wormation_engine::log::LogSummary>,
    pub outputs: &'a [PortOutput<'a>],
    pub response: Option<&'a WebhookResponse>,
    pub error: Option<&'a str>,
    pub error_count: i32,
    pub trace: Option<crate::trace::Checkpoint<'a>>,
}

/// Stores a node's outputs and marks it succeeded, atomically.
pub async fn node_succeeded(
    pool: &PgPool,
    claim: Claim,
    node_id: &str,
    completion: NodeCompletion<'_>,
) -> Result<()> {
    store_node_completion(pool, claim, node_id, RunStatus::Succeeded, completion).await
}

/// Store a checkpoint in the caller's transaction when it also changes workflow state.
pub async fn node_succeeded_in(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    claim: Claim,
    node_id: &str,
    completion: NodeCompletion<'_>,
) -> Result<()> {
    store_node_completion(&mut **tx, claim, node_id, RunStatus::Succeeded, completion).await
}

/// Stores pass-through outputs without recording an execution attempt.
pub async fn node_bypassed(
    pool: &PgPool,
    claim: Claim,
    node_id: &str,
    completion: NodeCompletion<'_>,
) -> Result<()> {
    store_node_completion(pool, claim, node_id, RunStatus::Skipped, completion).await
}

async fn store_node_completion<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    claim: Claim,
    node_id: &str,
    status: RunStatus,
    completion: NodeCompletion<'_>,
) -> Result<()> {
    let NodeCompletion {
        log_summary,
        outputs,
        response,
        error,
        error_count,
        trace,
    } = completion;
    let run_id = claim.id;
    let counts: BTreeMap<&str, i64> = outputs.iter().map(|o| (o.port, o.item_count)).collect();
    let active: Vec<_> = outputs.iter().filter(|out| out.item_count > 0).collect();
    let ports: Vec<_> = active.iter().map(|out| out.port).collect();
    let items: Vec<_> = active.iter().map(|out| out.items_json).collect();
    let item_counts: Vec<_> = active.iter().map(|out| out.item_count as i32).collect();
    let lineage: Vec<_> = active.iter().map(|out| out.lineage_json).collect();
    // Lock the claim before writing. The two payload writes address disjoint
    // sets of ports, and both depend on saving the node under that claim.
    macro_rules! checkpoint_sql {
        ($node_time:literal, $write_times:literal) => {
            concat!(
                "WITH owner AS (
             SELECT tenant_id, id FROM runs WHERE id = $1 AND attempts = $2 AND status = 'running'
             FOR NO KEY UPDATE
         ), node AS (
             INSERT INTO node_runs (tenant_id, run_id, node_id, status, item_counts, finished_at, error, error_count)
              SELECT tenant_id, id, $3, $11, $4, now(), $5, $6 FROM owner
              ON CONFLICT (tenant_id, run_id, node_id) DO UPDATE SET
                  status = EXCLUDED.status, item_counts = EXCLUDED.item_counts, error = EXCLUDED.error,
                 error_count = EXCLUDED.error_count, retry_at = NULL,
                 resume_at = NULL, finished_at = now(), updated_at = now()
               RETURNING tenant_id, run_id, node_id", $node_time, "
         ), removed AS (
             DELETE FROM node_run_outputs o USING node n
              WHERE o.tenant_id = n.tenant_id AND o.run_id = n.run_id AND o.node_id = n.node_id
                 AND NOT (o.port = ANY($7))", $write_times, "
         ), stored AS (
               INSERT INTO node_run_outputs (tenant_id, run_id, node_id, port, items, item_count, size_bytes, lineage, log_summary)
               SELECT n.tenant_id, n.run_id, n.node_id, p.port, p.items::jsonb, p.count, octet_length(p.items), p.lineage::jsonb,
                      CASE WHEN p.port = 'main' THEN $13::jsonb END
              FROM node n CROSS JOIN unnest($7::text[], $8::text[], $9::int[], $12::text[]) AS p(port, items, count, lineage)
               ON CONFLICT (tenant_id, run_id, node_id, port) DO UPDATE SET
                   items = EXCLUDED.items, item_count = EXCLUDED.item_count, size_bytes = EXCLUDED.size_bytes,
                   lineage = EXCLUDED.lineage, log_summary = EXCLUDED.log_summary", $write_times, "
         ), replied AS (
             UPDATE runs r SET response = $10 FROM node n
             WHERE $10::jsonb IS NOT NULL AND r.id = n.run_id AND r.response IS NULL
                  AND r.response_until > clock_timestamp() AND r.response_mode IN ('when_finished', 'respond')", $write_times, "
          )"
            )
        };
    }
    // Measure through the last output write. Translate the time spent in the
    // statement onto the worker's clock, without mixing server and worker times.
    let sql = if trace.is_some() {
        concat!(
            checkpoint_sql!(", clock_timestamp() AS wrote_at", " RETURNING clock_timestamp() AS wrote_at"),
            ", recorded AS (
                SELECT rustmation_append_trace(tenant_id, run_id, $2, node_id, $15,
                    $14::jsonb || jsonb_build_array(jsonb_build_object(
                        'phase', 'store_output', 'start_at', $16::timestamptz,
                        'end_at', $17::timestamptz + greatest('0 seconds'::interval,
                            greatest(wrote_at, (SELECT max(wrote_at) FROM removed),
                                (SELECT max(wrote_at) FROM stored), (SELECT max(wrote_at) FROM replied))
                            - statement_timestamp())
                    )), false)
                FROM node
            )
            SELECT EXISTS (SELECT 1 FROM recorded)"
        )
    } else {
        concat!(
            checkpoint_sql!("", ""),
            " SELECT EXISTS (SELECT 1 FROM node)"
        )
    };
    let query = sqlx::query_scalar(sql)
        .bind(run_id)
        .bind(claim.attempt)
        .bind(node_id)
        .bind(Json(&counts))
        .bind(error)
        .bind(error_count)
        .bind(ports)
        .bind(items)
        .bind(item_counts)
        .bind(response.map(Json))
        .bind(status)
        .bind(lineage)
        .bind(log_summary.map(Json));
    let saved: bool = if let Some(trace) = trace {
        query
            .bind(Json(trace.phases))
            .bind(trace.attempt)
            .bind(trace.output_start)
            .bind(trace.sent_at)
            .fetch_one(executor)
            .await?
    } else {
        query.fetch_one(executor).await?
    };
    if !saved {
        return Err(sqlx::Error::RowNotFound.into());
    }
    Ok(())
}

/// Loads all predecessor ports in edge order, joining against the run's outputs once.
pub async fn input_items(
    pool: &PgPool,
    tenant: Uuid,
    run_id: Uuid,
    edges: &[&wormation_engine::Edge],
) -> Result<BTreeMap<String, Vec<Value>>> {
    if edges.is_empty() {
        return Ok(BTreeMap::new());
    }
    let nodes: Vec<_> = edges.iter().map(|edge| edge.from.as_str()).collect();
    let ports: Vec<_> = edges.iter().map(|edge| edge.from_port.as_str()).collect();
    let targets: Vec<_> = edges.iter().map(|edge| edge.to_port.as_str()).collect();
    let rows: Vec<(String, Json<Vec<Value>>)> = sqlx::query_as(
        "SELECT e.target, coalesce(o.items, '[]'::jsonb)
         FROM unnest($2::text[], $3::text[], $4::text[]) WITH ORDINALITY AS e(node, port, target, ord)
          LEFT JOIN node_run_outputs o
            ON o.tenant_id = $5 AND o.run_id = $1 AND o.node_id = e.node AND o.port = e.port
         ORDER BY e.ord",
    )
    .bind(run_id)
    .bind(nodes)
    .bind(ports)
    .bind(targets)
    .bind(tenant)
    .fetch_all(pool)
    .await?;
    let mut inputs = BTreeMap::<_, Vec<_>>::new();
    for (target, Json(items)) in rows {
        inputs.entry(target).or_default().extend(items);
    }
    Ok(inputs)
}

pub struct BatchWindow {
    pub offset: i64,
    pub limit: i64,
    pub byte_limit: i64,
}

pub struct InputBatch {
    pub total: i64,
    /// `None` if the requested batch exceeds the byte limit.
    pub items: Option<Vec<Value>>,
}

/// Read a window across the node's main input in saved-edge order. Count using
/// metadata and slice in PostgreSQL so the worker only sees a bounded batch.
pub async fn input_batch(
    pool: &PgPool,
    tenant: Uuid,
    run: Uuid,
    edges: &[&wormation_engine::Edge],
    window: BatchWindow,
) -> Result<InputBatch> {
    let nodes: Vec<_> = edges.iter().map(|edge| edge.from.as_str()).collect();
    let ports: Vec<_> = edges.iter().map(|edge| edge.from_port.as_str()).collect();
    let (total, items): (i64, Option<Json<Vec<Vec<Value>>>>) = sqlx::query_as(
        "WITH ranges AS (
             SELECT e.ord, o.node_id, o.port, o.item_count,
                    sum(o.item_count) OVER (ORDER BY e.ord) AS end_at
             FROM unnest($3::text[], $4::text[]) WITH ORDINALITY AS e(node, port, ord)
             JOIN node_run_outputs o ON o.tenant_id = $1 AND o.run_id = $2
                 AND o.node_id = e.node AND o.port = e.port
         ), slices AS MATERIALIZED (
             SELECT r.ord, jsonb_path_query_array(o.items, '$[$first to $last]',
                     jsonb_build_object('first', greatest(0, $5 - (r.end_at - r.item_count)),
                                        'last', least(r.item_count, $5 + $6 - (r.end_at - r.item_count)) - 1)) AS items
             FROM ranges r JOIN node_run_outputs o ON o.tenant_id = $1 AND o.run_id = $2
                 AND o.node_id = r.node_id AND o.port = r.port
             WHERE r.end_at > $5 AND r.end_at - r.item_count < $5 + $6
         )
         SELECT (SELECT coalesce(max(end_at), 0) FROM ranges),
                CASE WHEN coalesce(sum(octet_length(items::text)), 0) <= $7
                     THEN coalesce(jsonb_agg(items ORDER BY ord), '[]'::jsonb) END
         FROM slices",
    )
    .bind(tenant)
    .bind(run)
    .bind(nodes)
    .bind(ports)
    .bind(window.offset)
    .bind(window.limit)
    .bind(window.byte_limit)
    .fetch_one(pool)
    .await?;
    Ok(InputBatch {
        total,
        items: items.map(|Json(ports)| ports.into_iter().flatten().collect()),
    })
}

/// All items a node emitted on one port (empty if none).
pub async fn port_items(
    pool: &PgPool,
    tenant: Uuid,
    run_id: Uuid,
    node_id: &str,
    port: &str,
) -> Result<Vec<Value>> {
    let items: Option<Json<Vec<Value>>> = sqlx::query_scalar(
        "SELECT items FROM node_run_outputs WHERE tenant_id = $1 AND run_id = $2 AND node_id = $3 AND port = $4",
    )
    .bind(tenant)
    .bind(run_id)
    .bind(node_id)
    .bind(port)
    .fetch_optional(pool)
    .await?;
    Ok(items.map(|j| j.0).unwrap_or_default())
}
