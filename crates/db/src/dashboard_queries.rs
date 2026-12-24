use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::types::Json;
use wormation_dashboards::{
    Panel, PanelErrorKind, QUERY_CACHE_TTL_SECS, QUERY_RETENTION_SECS, QUERY_UNCLAIMED_TTL_SECS,
    QueryResult, ResolvedRange,
};

use crate::{DASHBOARD_QUERIES_CHANNEL, PgPool, Result, Uuid};

pub const MAX_RUNNING_PER_CREDENTIAL: i64 = 2;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryJobRequest {
    pub panel: Panel,
    pub range: Option<ResolvedRange>,
    pub effective_time_zone: String,
    pub page: usize,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct QueryJob {
    pub id: Uuid,
    pub tenant_id: Uuid,
    pub dashboard_id: Option<Uuid>,
    pub panel_id: Uuid,
    pub panel_revision: i32,
    pub credential_id: Uuid,
    pub credential_version: DateTime<Utc>,
    pub cache_key: String,
    pub request: Json<QueryJobRequest>,
    pub status: String,
    pub result: Option<Json<QueryResult>>,
    pub error_kind: Option<String>,
    pub error_message: Option<String>,
    pub worker_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub expires_at: DateTime<Utc>,
    pub result_expires_at: DateTime<Utc>,
}

pub struct Enqueue<'a> {
    pub tenant_id: Uuid,
    pub dashboard_id: Option<Uuid>,
    pub panel_id: Uuid,
    pub panel_revision: i32,
    pub credential_id: Uuid,
    pub credential_version: DateTime<Utc>,
    pub cache_key: &'a str,
    pub request: QueryJobRequest,
    pub bypass_cache: bool,
}

/// Opportunistically clean up expired results and unclaimed queued jobs.
pub async fn sweep(pool: &PgPool) -> Result<()> {
    sqlx::query(
        "UPDATE dashboard_queries
         SET status = 'expired',
             error_kind = 'no_worker',
             error_message = 'No worker available for dashboard queries',
             completed_at = now()
         WHERE status = 'queued' AND expires_at <= now()",
    )
    .execute(pool)
    .await?;
    sqlx::query("DELETE FROM dashboard_queries WHERE result_expires_at <= now()")
        .execute(pool)
        .await?;
    Ok(())
}

/// Reuse a matching cached result (<= 30s) or join an identical in-flight query.
/// Otherwise enqueue a new job and notify workers on `dashboard_queries_queued`.
pub async fn enqueue_or_join(pool: &PgPool, input: Enqueue<'_>) -> Result<QueryJob> {
    sweep(pool).await?;
    let mut tx = pool.begin().await?;
    // Serialize identical keys within the tenant so ten concurrent viewers issue one DB query.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("{}:{}", input.tenant_id, input.cache_key))
        .execute(&mut *tx)
        .await?;

    let existing: Option<QueryJob> = sqlx::query_as(
        "SELECT * FROM dashboard_queries
         WHERE tenant_id = $1 AND cache_key = $2
           AND (
             (status IN ('queued', 'running') AND expires_at > now() - interval '60 seconds')
             OR (NOT $3 AND status = 'succeeded'
                 AND completed_at >= now() - make_interval(secs => $4))
           )
         ORDER BY
           CASE status WHEN 'running' THEN 0 WHEN 'queued' THEN 1 ELSE 2 END,
           created_at DESC
         LIMIT 1",
    )
    .bind(input.tenant_id)
    .bind(input.cache_key)
    .bind(input.bypass_cache)
    .bind(QUERY_CACHE_TTL_SECS as f64)
    .fetch_optional(&mut *tx)
    .await?;

    if let Some(job) = existing {
        tx.commit().await?;
        return Ok(job);
    }

    let id = Uuid::new_v4();
    let job: QueryJob = sqlx::query_as(
        "INSERT INTO dashboard_queries (
            id, tenant_id, dashboard_id, panel_id, panel_revision,
            credential_id, credential_version, cache_key, request,
            expires_at, result_expires_at
         )
         VALUES (
            $1, $2, $3, $4, $5,
            $6, $7, $8, $9,
            now() + make_interval(secs => $10),
            now() + make_interval(secs => $11)
         )
         RETURNING *",
    )
    .bind(id)
    .bind(input.tenant_id)
    .bind(input.dashboard_id)
    .bind(input.panel_id)
    .bind(input.panel_revision)
    .bind(input.credential_id)
    .bind(input.credential_version)
    .bind(input.cache_key)
    .bind(Json(input.request))
    .bind(QUERY_UNCLAIMED_TTL_SECS as f64)
    .bind(QUERY_RETENTION_SECS as f64)
    .fetch_one(&mut *tx)
    .await?;

    sqlx::query("SELECT pg_notify($1, $2)")
        .bind(DASHBOARD_QUERIES_CHANNEL)
        .bind(id.to_string())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(job)
}

pub async fn get(pool: &PgPool, tenant_id: Uuid, id: Uuid) -> Result<Option<QueryJob>> {
    // Expire on read if no worker claimed it in time.
    sqlx::query(
        "UPDATE dashboard_queries
         SET status = 'expired',
             error_kind = 'no_worker',
             error_message = 'No worker available for dashboard queries',
             completed_at = now()
         WHERE tenant_id = $1 AND id = $2 AND status = 'queued' AND expires_at <= now()",
    )
    .bind(tenant_id)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(
        sqlx::query_as("SELECT * FROM dashboard_queries WHERE tenant_id = $1 AND id = $2")
            .bind(tenant_id)
            .bind(id)
            .fetch_optional(pool)
            .await?,
    )
}

/// Atomically claim the next queued dashboard query while enforcing at most
/// 2 concurrently running queries per credential across all workers.
pub async fn claim_next(pool: &PgPool, worker_id: &str) -> Result<Option<QueryJob>> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "UPDATE dashboard_queries
         SET status = 'expired',
             error_kind = 'no_worker',
             error_message = 'No worker available for dashboard queries',
             completed_at = now()
         WHERE status = 'queued' AND expires_at <= now()",
    )
    .execute(&mut *tx)
    .await?;

    let job: Option<QueryJob> = sqlx::query_as(
        "WITH candidate AS (
            SELECT q.id
            FROM dashboard_queries q
            WHERE q.status = 'queued' AND q.expires_at > now()
              AND (
                SELECT count(*) FROM dashboard_queries r
                WHERE r.credential_id = q.credential_id AND r.status = 'running'
              ) < $2
            ORDER BY q.created_at, q.id
            FOR UPDATE OF q SKIP LOCKED
            LIMIT 1
         )
         UPDATE dashboard_queries q
         SET status = 'running',
             worker_id = $1,
             started_at = now()
         FROM candidate
         WHERE q.id = candidate.id
         RETURNING q.*",
    )
    .bind(worker_id)
    .bind(MAX_RUNNING_PER_CREDENTIAL)
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(job)
}

pub async fn complete(
    pool: &PgPool,
    id: Uuid,
    worker_id: &str,
    result: &QueryResult,
) -> Result<()> {
    sqlx::query(
        "UPDATE dashboard_queries
         SET status = 'succeeded',
             result = $3,
             completed_at = now(),
             result_expires_at = now() + make_interval(secs => $4)
         WHERE id = $1 AND worker_id = $2 AND status = 'running'",
    )
    .bind(id)
    .bind(worker_id)
    .bind(Json(result))
    .bind(QUERY_RETENTION_SECS as f64)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn fail(
    pool: &PgPool,
    id: Uuid,
    worker_id: &str,
    kind: PanelErrorKind,
    message: &str,
) -> Result<()> {
    let kind_str = match serde_json::to_value(kind) {
        Ok(Value::String(s)) => s,
        _ => "unavailable".into(),
    };
    sqlx::query(
        "UPDATE dashboard_queries
         SET status = 'failed',
             error_kind = $3,
             error_message = $4,
             completed_at = now(),
             result_expires_at = now() + make_interval(secs => $5)
         WHERE id = $1 AND worker_id = $2 AND status = 'running'",
    )
    .bind(id)
    .bind(worker_id)
    .bind(kind_str)
    .bind(message.chars().take(500).collect::<String>())
    .bind(QUERY_RETENTION_SECS as f64)
    .execute(pool)
    .await?;
    Ok(())
}
