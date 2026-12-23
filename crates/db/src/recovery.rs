//! Tenant lifecycle fencing. The operation ID is a fencing token, not authority.
use crate::{PgPool, Uuid};
use sqlx::{Postgres, Transaction};

#[derive(Debug, thiserror::Error)]
pub enum GateError {
    #[error("tenant is unavailable or already frozen")]
    Busy,
    #[error("tenant has pending work: {0}")]
    Pending(String),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

/// Start a fresh operation. Do not reuse a verified backup for deletion.
pub async fn freeze(
    pool: &PgPool,
    tenant: Uuid,
    actor: Uuid,
    session_digest: &[u8; 32],
    deletion: bool,
) -> Result<Uuid, GateError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL lock_timeout='5s'")
        .execute(&mut *tx)
        .await?;
    let op = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO recovery_operations(id,source_id,actor_id,session_digest,purpose,phase,expires_at)
         VALUES($1,$2,$3,$4,$5,'capturing',clock_timestamp()+
            CASE WHEN $5='delete' THEN interval '60 minutes' ELSE interval '15 minutes' END)",
    )
    .bind(op).bind(tenant).bind(actor).bind(session_digest.as_slice())
    .bind(if deletion { "delete" } else { "backup" })
    .execute(&mut *tx).await?;
    let locked = sqlx::query(
        "UPDATE recovery_gates SET operation=$1,deadline=(SELECT expires_at FROM recovery_operations WHERE id=$1)
         WHERE subject=$2 AND (operation IS NULL OR deadline<=clock_timestamp())",
    )
    .bind(op).bind(tenant).execute(&mut *tx).await?;
    if locked.rows_affected() != 1 {
        return Err(GateError::Busy);
    }
    // Take a fresh statement snapshot *after* draining pre-existing writers.
    if let Some(reason) = pending(&mut tx, tenant).await? {
        return Err(GateError::Pending(reason));
    }
    tx.commit().await?;
    Ok(op)
}

pub async fn pending(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT CASE
         WHEN EXISTS (SELECT FROM recovery_reseal WHERE subject=$1) THEN 'credential recovery'
         WHEN EXISTS (SELECT FROM runs WHERE tenant_id=$1 AND status IN ('queued','running','waiting')) THEN 'runs'
         WHEN EXISTS (SELECT FROM credential_jobs WHERE tenant_id=$1 AND
              (status IN ('queued','running') OR (status='awaiting_callback' AND expires_at>now()))) THEN 'credentials'
         WHEN EXISTS (SELECT FROM remote_directory_jobs WHERE tenant_id=$1 AND result IS NULL
              AND error IS NULL AND expires_at>clock_timestamp()) THEN 'remote browsing'
         WHEN EXISTS (SELECT FROM assistant_jobs WHERE tenant_id=$1 AND status IN ('queued','running')) THEN 'assistant'
         WHEN EXISTS (SELECT FROM git_sync_jobs WHERE tenant_id=$1 AND status IN ('queued','running')) THEN 'Git sync'
         WHEN EXISTS (SELECT FROM graphql_schema_jobs WHERE tenant_id=$1 AND schema_json IS NULL AND error IS NULL) THEN 'GraphQL'
         WHEN EXISTS (SELECT FROM plugin_fetches WHERE tenant_id=$1 AND result IS NULL AND error IS NULL
              AND (expires_at>now() OR lease_until>now())) THEN 'plugin downloads'
         WHEN EXISTS (SELECT FROM trigger_registrations WHERE tenant_id=$1 AND (poll_lease_until>now() OR stream_lease_until>now())) THEN 'trigger polling'
         END",
    ).bind(tenant).fetch_one(&mut **tx).await
}

pub async fn confirmation_window(
    tx: &mut Transaction<'_, Postgres>,
    op: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query("WITH ready AS (UPDATE recovery_operations SET expires_at=clock_timestamp()+interval '10 minutes'
        WHERE id=$1 AND phase='ready' AND purpose='delete' AND expires_at>clock_timestamp() RETURNING expires_at)
        UPDATE recovery_gates SET deadline=ready.expires_at FROM ready WHERE operation=$1 RETURNING subject")
        .bind(op).fetch_one(&mut **tx).await?;
    Ok(())
}

/// Require a live fence in the transaction publishing a receipt or deleting data.
pub async fn lock_gate(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    op: Uuid,
) -> Result<(), GateError> {
    sqlx::query(
        "SELECT subject FROM recovery_gates WHERE subject=$1 AND operation=$2
                 AND deadline>clock_timestamp() FOR UPDATE",
    )
    .bind(tenant)
    .bind(op)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(GateError::Busy)?;
    Ok(())
}

/// An expired task cannot unlock its successor, even during failure cleanup.
pub async fn release(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    op: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE recovery_gates SET operation=NULL, deadline=NULL
                 WHERE subject=$1 AND operation=$2",
    )
    .bind(tenant)
    .bind(op)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
