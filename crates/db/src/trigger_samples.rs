use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;
use sqlx::{Postgres, Transaction, types::Json};
use wormation_triggers::{Webhook, event::Source, sample::MAX_BYTES};

use crate::{PgPool, Result, Uuid};

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct Sample {
    pub id: Uuid,
    pub status: String,
    pub source: String,
    pub input: Option<Json<Value>>,
    pub original_input: bool,
    pub captured_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    #[serde(skip)]
    pub draft_key: Vec<u8>,
}

pub enum Outcome {
    Ready(Value),
    Empty,
    Oversized,
    Unavailable,
    SourceError,
    TimedOut,
}

impl Outcome {
    pub fn from_input(input: Value) -> Self {
        if serde_json::to_vec(&input).is_ok_and(|bytes| bytes.len() <= MAX_BYTES) {
            Self::Ready(input)
        } else {
            Self::Oversized
        }
    }

    fn fields(&self) -> (&'static str, Option<Json<&Value>>) {
        match self {
            Self::Ready(input) => ("ready", Some(Json(input))),
            Self::Empty => ("empty", None),
            Self::Oversized => ("oversized", None),
            Self::Unavailable => ("unavailable", None),
            Self::SourceError => ("source_error", None),
            Self::TimedOut => ("timed_out", None),
        }
    }
}

pub struct Selection<'a> {
    pub tenant: Uuid,
    pub actor: Uuid,
    pub flow: Uuid,
    pub node: &'a str,
    pub draft_key: &'a [u8],
}

pub enum Acquisition<'a> {
    Example(Outcome),
    Retained {
        run: Uuid,
        outcome: Outcome,
        original: bool,
    },
    Read(&'a Source),
    Webhook {
        config: &'a Webhook,
        token_hash: &'a [u8],
    },
}

/// Returns no row if another capture is waiting for the same caller and trigger.
pub async fn create(
    pool: &PgPool,
    selection: Selection<'_>,
    acquisition: Acquisition<'_>,
) -> Result<Option<Sample>> {
    let mut tx = pool.begin().await?;
    let Selection {
        tenant,
        actor,
        flow,
        node,
        draft_key,
    } = selection;
    let (source, outcome, retained_run, original, worker) = match &acquisition {
        Acquisition::Example(outcome) => ("example", Some(outcome), None, true, None),
        Acquisition::Retained {
            run,
            outcome,
            original,
        } => ("retained", Some(outcome), Some(*run), *original, None),
        Acquisition::Read(source) => ("captured", None, None, true, Some(Json(*source))),
        Acquisition::Webhook { .. } => ("captured", None, None, true, None),
    };
    if outcome.is_none() {
        sqlx::query(
            "DELETE FROM trigger_samples WHERE tenant_id = $1 AND actor_id = $2 AND flow_id = $3
             AND node_id = $4 AND status IN ('pending', 'reading') AND wait_until <= now()",
        )
        .bind(tenant)
        .bind(actor)
        .bind(flow)
        .bind(node)
        .execute(&mut *tx)
        .await?;
    }
    let (status, input) = outcome.map(Outcome::fields).unwrap_or(("pending", None));
    let row: Option<Sample> = sqlx::query_as(
        "INSERT INTO trigger_samples (tenant_id, actor_id, flow_id, node_id, draft_key, source, status,
                                      input, original_input, retained_run_id, worker_source)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
         ON CONFLICT (tenant_id, actor_id, flow_id, node_id) WHERE status IN ('pending', 'reading') DO NOTHING
         RETURNING id, status, source, input, original_input, captured_at, expires_at, draft_key",
    )
    .bind(tenant).bind(actor).bind(flow).bind(node).bind(draft_key).bind(source).bind(status)
    .bind(input).bind(original).bind(retained_run).bind(worker)
    .fetch_optional(&mut *tx).await?;
    if let (Some(row), Acquisition::Webhook { config, token_hash }) = (&row, acquisition) {
        sqlx::query(
            "INSERT INTO webhook_listeners (tenant_id, flow_id, node_id, config, token_hash, sample_id)
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(tenant).bind(flow).bind(node).bind(Json(config)).bind(token_hash).bind(row.id)
        .execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(row)
}

pub async fn get(pool: &PgPool, tenant: Uuid, actor: Uuid, id: Uuid) -> Result<Option<Sample>> {
    Ok(sqlx::query_as(
        "SELECT id, source, original_input, captured_at, expires_at, draft_key,
                CASE WHEN expires_at <= now() THEN 'expired'
                     WHEN status = 'pending' AND oversized_request AND wait_until <= now() THEN 'oversized'
                     WHEN status IN ('pending','reading') AND wait_until <= now() THEN 'expired'
                     WHEN status = 'reading' THEN 'pending' ELSE status END AS status,
                CASE WHEN expires_at > now() THEN input END AS input
         FROM trigger_samples
         WHERE tenant_id = $1 AND actor_id = $2 AND id = $3 AND EXISTS (
             SELECT 1 FROM flows f
             WHERE f.tenant_id = $1 AND f.id = trigger_samples.flow_id AND f.archive_id IS NULL
         )",
    ).bind(tenant).bind(actor).bind(id).fetch_optional(pool).await?)
}

pub async fn cancel(pool: &PgPool, tenant: Uuid, actor: Uuid, id: Uuid) -> Result<()> {
    sqlx::query("DELETE FROM trigger_samples WHERE tenant_id = $1 AND actor_id = $2 AND id = $3")
        .bind(tenant)
        .bind(actor)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

#[derive(sqlx::FromRow)]
pub struct Retained {
    pub original_input: bool,
    pub input: Option<Json<Value>>,
    pub oversized: bool,
}

pub async fn retained(
    pool: &PgPool,
    tenant: Uuid,
    flow: Uuid,
    node: &str,
    run: Uuid,
    trigger: &str,
) -> Result<Option<Retained>> {
    Ok(sqlx::query_as(
        "WITH input AS (
             SELECT CASE WHEN r.input = '{}'::jsonb THEN o.items->0 ELSE r.input END AS data,
                    r.input <> '{}'::jsonb AS original_input
             FROM runs r LEFT JOIN node_run_outputs o ON o.tenant_id = r.tenant_id
               AND o.run_id = r.id AND o.node_id = r.trigger_node AND o.port = 'main'
              WHERE r.tenant_id = $1 AND r.flow_id = $2 AND r.trigger_node = $3 AND r.id = $4
                AND r.agent_preview IS NULL
               AND r.trigger = $5 AND r.status IN ('succeeded','failed','cancelled')
               AND r.data_policy <> 'none' AND NOT (r.data_policy = 'on_error' AND r.status = 'succeeded')
         )
         SELECT original_input, CASE WHEN octet_length(data::text) <= $6 THEN data END AS input,
                coalesce(octet_length(data::text) > $6, false) AS oversized
         FROM input",
    ).bind(tenant).bind(flow).bind(node).bind(run).bind(trigger).bind((MAX_BYTES * 2) as i32)
    .fetch_optional(pool).await?)
}

#[derive(sqlx::FromRow)]
pub struct ReadJob {
    pub tenant_id: Uuid,
    pub id: Uuid,
    pub worker_source: Json<Source>,
}

pub async fn claim(pool: &PgPool) -> Result<Option<ReadJob>> {
    Ok(sqlx::query_as(
        "WITH job AS (
             SELECT tenant_id, id FROM trigger_samples
             WHERE worker_source IS NOT NULL AND status = 'pending' AND wait_until > now()
               AND EXISTS (
                   SELECT 1 FROM flows f
                   WHERE f.tenant_id = trigger_samples.tenant_id AND f.id = trigger_samples.flow_id
                     AND f.archive_id IS NULL
               )
             ORDER BY captured_at, id LIMIT 1 FOR UPDATE SKIP LOCKED
         )
         UPDATE trigger_samples s SET status = 'reading'
         FROM job WHERE s.tenant_id = job.tenant_id AND s.id = job.id
         RETURNING s.tenant_id, s.id, s.worker_source",
    )
    .fetch_optional(pool)
    .await?)
}

pub async fn finish(pool: &PgPool, job: ReadJob, outcome: Outcome) -> Result<()> {
    let (status, input) = outcome.fields();
    sqlx::query(
        "UPDATE trigger_samples SET status = $3, input = $4, captured_at = now(),
                                    expires_at = now() + interval '15 minutes', worker_source = NULL
         WHERE tenant_id = $1 AND id = $2 AND status = 'reading' AND wait_until > now()",
    )
    .bind(job.tenant_id)
    .bind(job.id)
    .bind(status)
    .bind(input)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn webhook(pool: &PgPool, tenant: Uuid, sample: Uuid, outcome: Outcome) -> Result<bool> {
    let (status, input) = outcome.fields();
    let updated = sqlx::query(
        "UPDATE trigger_samples SET status = $3, input = $4, captured_at = now(),
                                    expires_at = now() + interval '15 minutes'
         WHERE tenant_id = $1 AND id = $2 AND status = 'pending' AND wait_until > now()
           AND EXISTS (
               SELECT 1 FROM flows f
               WHERE f.tenant_id = $1 AND f.id = trigger_samples.flow_id AND f.archive_id IS NULL
           )",
    )
    .bind(tenant)
    .bind(sample)
    .bind(status)
    .bind(input)
    .execute(pool)
    .await?;
    Ok(updated.rows_affected() != 0)
}

pub async fn note_oversized(pool: &PgPool, tenant: Uuid, sample: Uuid) -> Result<()> {
    sqlx::query(
        "UPDATE trigger_samples SET oversized_request = true
         WHERE tenant_id = $1 AND id = $2 AND status = 'pending' AND wait_until > now()",
    )
    .bind(tenant)
    .bind(sample)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn prune(tx: &mut Transaction<'_, Postgres>, limit: i64) -> Result<()> {
    sqlx::query(
        "WITH expired AS (
             SELECT tenant_id, id FROM trigger_samples WHERE expires_at <= now()
             AND NOT EXISTS (SELECT FROM recovery_gates g WHERE g.subject=trigger_samples.tenant_id AND g.deadline>statement_timestamp())
             ORDER BY expires_at LIMIT $1 FOR UPDATE SKIP LOCKED
         )
         DELETE FROM trigger_samples s USING expired e WHERE s.tenant_id = e.tenant_id AND s.id = e.id",
    ).bind(limit).execute(&mut **tx).await?;
    Ok(())
}
