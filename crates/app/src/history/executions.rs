use super::cleanup;
use crate::{Error, Result};
use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgConnection;
use wormation_db::{PgPool, RunStatus, Uuid, team};

// Include IDs, dates and outcomes in a single MCP result.
const BATCH: usize = 40;
const STALE: Error = Error::Conflict("Execution history changed. Preview cleanup again.");

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PreviewExecutionCleanup {
    pub flow_id: Uuid,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExecutionCleanupEntry {
    pub id: Uuid,
    pub created_at: String,
    pub status: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExecutionCleanupReview {
    pub flow_id: Uuid,
    pub runs: Vec<ExecutionCleanupEntry>,
}

#[derive(Serialize)]
pub struct ExecutionCleanupPreview {
    pub review: ExecutionCleanupReview,
    pub name: String,
    pub more: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CleanUpExecutions {
    pub review: ExecutionCleanupReview,
    pub confirm: bool,
    pub ignore_retention: bool,
}

async fn review(
    db: &mut PgConnection,
    tenant: Uuid,
    flow_id: Uuid,
) -> Result<ExecutionCleanupPreview> {
    let name = sqlx::query_scalar(
        "SELECT name FROM flows WHERE tenant_id=$1 AND id=$2 AND package_name IS NULL",
    )
    .bind(tenant)
    .bind(flow_id)
    .fetch_optional(&mut *db)
    .await?
    .ok_or(Error::NotFound("flow"))?;
    let candidates: Vec<(Uuid, DateTime<Utc>, RunStatus)> = sqlx::query_as(
        "SELECT id,created_at,status FROM runs
         WHERE tenant_id=$1 AND flow_id=$2 AND agent_preview IS NULL
           AND status IN ('succeeded','failed','cancelled')
         ORDER BY created_at,id LIMIT $3",
    )
    .bind(tenant)
    .bind(flow_id)
    .bind(BATCH as i64 + 1)
    .fetch_all(db)
    .await?;
    let more = candidates.len() > BATCH;
    let runs = candidates
        .into_iter()
        .take(BATCH)
        .map(|(id, created_at, status)| ExecutionCleanupEntry {
            id,
            created_at: created_at.to_rfc3339(),
            status: status.as_str().into(),
        })
        .collect();
    Ok(ExecutionCleanupPreview {
        review: ExecutionCleanupReview { flow_id, runs },
        name,
        more,
    })
}

pub async fn preview_execution_cleanup(
    pool: &PgPool,
    tenant: Uuid,
    input: PreviewExecutionCleanup,
) -> Result<ExecutionCleanupPreview> {
    let mut tx = cleanup::preview_tx(pool, tenant).await?;
    let preview = review(&mut tx, tenant, input.flow_id).await?;
    tx.commit().await?;
    Ok(preview)
}

pub async fn clean_up_executions(
    pool: &PgPool,
    tenant: Uuid,
    actor: Option<Uuid>,
    input: CleanUpExecutions,
) -> Result<u32> {
    let expected = input.review;
    if !input.confirm || !input.ignore_retention || !(1..=BATCH).contains(&expected.runs.len()) {
        return Err(Error::Invalid(
            "Confirm one batch of executions and acknowledge the retention override".into(),
        ));
    }
    let flow = expected.flow_id;
    let ids: Vec<_> = expected.runs.iter().map(|r| r.id).collect();
    let mut tx = cleanup::cleanup_tx(pool, tenant, flow).await?;
    let locked = sqlx::query(
        "SELECT id FROM runs WHERE tenant_id=$1 AND flow_id=$2 AND id=ANY($3)
         AND agent_preview IS NULL AND status IN ('succeeded','failed','cancelled')
         ORDER BY id FOR UPDATE NOWAIT",
    )
    .bind(tenant)
    .bind(flow)
    .bind(&ids)
    .fetch_all(&mut *tx)
    .await
    .map_err(cleanup::lock_error)?;
    if locked.len() != ids.len() || review(&mut tx, tenant, flow).await?.review != expected {
        tx.rollback().await?;
        return Err(STALE);
    }
    let deleted = expire_locked(&mut tx, tenant, &[flow], &ids).await?;
    team::audit(
        &mut *tx,
        tenant,
        actor,
        "executions.cleanup",
        Some(flow),
        &json!({"deleted":deleted,"ignore_retention":true}),
    )
    .await?;
    tx.commit().await?;
    Ok(deleted)
}

// Match scheduled expiration: preserve the timing facts in the same
// transaction as the cascading deletion of the payload and trace.
pub(crate) async fn expire_locked(
    db: &mut PgConnection,
    tenant: Uuid,
    flows: &[Uuid],
    ids: &[Uuid],
) -> Result<u32> {
    let deleted = sqlx::query(
        "WITH expired AS (
            DELETE FROM runs WHERE tenant_id=$1 AND flow_id=ANY($2) AND id=ANY($3)
              AND agent_preview IS NULL AND status IN ('succeeded','failed','cancelled')
            RETURNING tenant_id,id,flow_id,created_at,trigger,status,started_at,finished_at
         ) INSERT INTO execution_facts(tenant_id,run_id,flow_id,created_at,trigger,status,duration_us)
           SELECT tenant_id,id,flow_id,created_at,trigger,status,
             (extract(epoch FROM finished_at-started_at)*1000000)::bigint FROM expired"
    ).bind(tenant).bind(flows).bind(ids).execute(db).await?.rows_affected();
    if deleted != ids.len() as u64 {
        return Err(STALE);
    }
    Ok(deleted as u32)
}
