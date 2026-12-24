use chrono::{DateTime, Utc};
use sqlx::{PgExecutor, types::Json};
use wormation_engine::FlowDefinition;

use crate::{Result, RunStatus, Uuid, retention::FlowSettings};

#[derive(sqlx::FromRow)]
pub struct Published {
    pub id: Uuid,
    pub name: String,
    pub active: bool,
    pub version: i64,
    pub definition: Json<FlowDefinition>,
    pub settings: Json<FlowSettings>,
    pub last_run_id: Option<Uuid>,
    pub last_run_status: Option<RunStatus>,
    pub last_run_at: Option<DateTime<Utc>>,
    pub last_run_version: Option<i64>,
    pub last_start_at: Option<DateTime<Utc>>,
    pub recent_activity: bool,
    pub archived: bool,
}

pub async fn page(
    executor: impl PgExecutor<'_>,
    tenant: Uuid,
    after: Option<Uuid>,
    flow: Option<Uuid>,
    limit: i64,
) -> Result<Vec<Published>> {
    Ok(sqlx::query_as(
        "WITH page AS MATERIALIZED (
             SELECT id, enabled, published_version, archive_id FROM flows
              WHERE tenant_id = $1 AND published_version IS NOT NULL AND ($2::uuid IS NULL OR id > $2)
                AND ($3::uuid IS NULL OR id = $3)
              ORDER BY id LIMIT $4
         )
         SELECT p.id, p.enabled AS active, v.name, v.version, v.definition, v.settings,
                r.id AS last_run_id, r.status AS last_run_status, r.created_at AS last_run_at,
                r.flow_version AS last_run_version, a.last_production_start AS last_start_at,
                coalesce(greatest(r.created_at, a.last_production_start) >= now() - interval '24 hours', false)
                    AS recent_activity, p.archive_id IS NOT NULL AS archived
           FROM page p JOIN flow_versions v
             ON v.tenant_id = $1 AND v.flow_id = p.id AND v.version = p.published_version
           LEFT JOIN flow_activity a ON a.tenant_id = $1 AND a.flow_id = p.id
           LEFT JOIN LATERAL (
               SELECT id, status, created_at, flow_version FROM runs
                WHERE tenant_id = $1 AND flow_id = p.id AND mode = 'trigger'
                ORDER BY created_at DESC, id DESC LIMIT 1
           ) r ON true
          ORDER BY p.id",
    )
    .bind(tenant)
    .bind(after)
    .bind(flow)
    .bind(limit)
    .fetch_all(executor)
    .await?)
}

#[derive(sqlx::FromRow)]
pub struct Target {
    pub id: Uuid,
    pub name: String,
    pub active: bool,
    pub archived: bool,
    pub published: bool,
    pub subflow_trigger: bool,
    pub error_trigger: bool,
}

pub async fn targets(
    executor: impl PgExecutor<'_>,
    tenant: Uuid,
    ids: &[Uuid],
) -> Result<Vec<Target>> {
    Ok(sqlx::query_as(
        "SELECT f.id, coalesce(v.name, f.name) AS name, f.enabled AS active, f.archive_id IS NOT NULL AS archived,
                v.version IS NOT NULL AS published,
                coalesce(v.definition @? '$.nodes[*] ? (@.type == \"trigger.subflow\")', false) AS subflow_trigger,
                coalesce(v.definition @? '$.nodes[*] ? (@.type == \"trigger.error\")', false) AS error_trigger
           FROM flows f LEFT JOIN flow_versions v
             ON v.tenant_id = f.tenant_id AND v.flow_id = f.id AND v.version = f.published_version
           WHERE f.tenant_id = $1 AND f.id = ANY($2) AND f.package_name IS NULL",
    )
    .bind(tenant)
    .bind(ids)
    .fetch_all(executor)
    .await?)
}

/// Outcomes of production runs created in one of the last 24 hours. Hour 23 is the current one.
#[derive(sqlx::FromRow)]
pub struct Hour {
    pub flow_id: Uuid,
    pub hour: i32,
    pub succeeded: i64,
    pub failed: i64,
    pub last_failed: Option<Uuid>,
}

pub async fn hours(executor: impl PgExecutor<'_>, tenant: Uuid) -> Result<Vec<Hour>> {
    Ok(sqlx::query_as(
        "SELECT flow_id, 23 - least(23, greatest(0, floor(extract(epoch FROM now() - created_at) / 3600)))::int AS hour,
                count(*) FILTER (WHERE status = 'succeeded') AS succeeded,
                count(*) FILTER (WHERE status = 'failed') AS failed,
                (array_agg(id ORDER BY created_at DESC, id DESC) FILTER (WHERE status = 'failed'))[1] AS last_failed
           FROM runs
          WHERE tenant_id = $1 AND created_at > now() - interval '24 hours'
            AND mode = 'trigger' AND status IN ('succeeded', 'failed')
          GROUP BY 1, 2 ORDER BY 1, 2",
    )
    .bind(tenant)
    .fetch_all(executor)
    .await?)
}

pub const MAX_STREAK: usize = 20;

/// The latest finished production runs of a flow, newest first.
#[derive(sqlx::FromRow)]
pub struct Outcomes {
    pub flow_id: Uuid,
    pub run_id: Uuid,
    pub failed: Vec<bool>,
}

pub async fn outcomes(executor: impl PgExecutor<'_>, tenant: Uuid) -> Result<Vec<Outcomes>> {
    Ok(sqlx::query_as(
        "SELECT f.id AS flow_id, (array_agg(r.id ORDER BY r.created_at DESC, r.id DESC))[1] AS run_id,
                array_agg(r.status = 'failed' ORDER BY r.created_at DESC, r.id DESC) AS failed
           FROM flows f CROSS JOIN LATERAL (
               SELECT id, status, created_at FROM runs
                WHERE tenant_id = $1 AND flow_id = f.id AND mode = 'trigger'
                  AND status IN ('succeeded', 'failed')
                ORDER BY created_at DESC, id DESC LIMIT $2
           ) r
          WHERE f.tenant_id = $1 AND f.published_version IS NOT NULL AND f.archive_id IS NULL
          GROUP BY f.id",
    )
    .bind(tenant)
    .bind(MAX_STREAK as i64)
    .fetch_all(executor)
    .await?)
}

#[derive(sqlx::FromRow)]
pub struct Failure {
    pub id: Uuid,
    pub created_at: DateTime<Utc>,
    pub version: Option<i64>,
    pub error: Option<String>,
}

pub async fn failures(
    executor: impl PgExecutor<'_>,
    tenant: Uuid,
    ids: &[Uuid],
) -> Result<Vec<Failure>> {
    Ok(sqlx::query_as(
        "SELECT id, created_at, flow_version AS version, left(error, 1000) AS error
           FROM runs WHERE tenant_id = $1 AND id = ANY($2)",
    )
    .bind(tenant)
    .bind(ids)
    .fetch_all(executor)
    .await?)
}
