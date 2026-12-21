//! Worker-derived Argon2 verifiers for secret-manager-backed incoming webhook
//! credentials. The plaintext value and provider responses never enter these
//! rows.

use std::collections::HashMap;

use chrono::{DateTime, Duration, Utc};
use sqlx::PgPool;

use crate::{Result, Uuid};

pub const MAX_AGE_SECONDS: i64 = 10;
pub const RETRY_SECONDS: i64 = 5;
pub const WEBHOOK_KINDS: &[&str] = &["webhookBearer", "webhookBasic", "webhookHeader"];

#[derive(Clone, Debug, sqlx::FromRow)]
pub struct Snapshot {
    pub reference_id: Uuid,
    pub verifier: Option<String>,
    pub resolved_at: Option<DateTime<Utc>>,
    pub last_attempt_at: DateTime<Utc>,
    pub result: Option<String>,
    pub retry_after: Option<DateTime<Utc>>,
}

impl Snapshot {
    pub fn fresh_verifier(&self, reference: Uuid, now: DateTime<Utc>) -> Option<&str> {
        let fresh = self
            .resolved_at
            .is_some_and(|at| now.signed_duration_since(at) <= Duration::seconds(MAX_AGE_SECONDS));
        if self.reference_id == reference && self.result.is_none() && fresh {
            self.verifier.as_deref()
        } else {
            None
        }
    }

    pub fn waiting_for_retry(&self, now: DateTime<Utc>) -> bool {
        self.result.is_some() && self.retry_after.is_some_and(|until| until > now)
    }
}

/// Claim the single mismatch-triggered provider read allowed per freshness
/// window for a credential snapshot. Concurrent server replicas share it.
pub async fn claim_mismatch_refresh(
    pool: &PgPool,
    tenant: Uuid,
    credential: Uuid,
    reference: Uuid,
) -> Result<bool> {
    let done = sqlx::query(
        "UPDATE webhook_verifiers
            SET mismatch_refreshed_at = clock_timestamp()
          WHERE tenant_id = $1 AND credential_id = $2 AND reference_id = $3
            AND verifier IS NOT NULL AND result IS NULL
            AND (mismatch_refreshed_at IS NULL
                 OR mismatch_refreshed_at <= clock_timestamp() - $4 * interval '1 second')",
    )
    .bind(tenant)
    .bind(credential)
    .bind(reference)
    .bind(MAX_AGE_SECONDS)
    .execute(pool)
    .await?;
    Ok(done.rows_affected() == 1)
}

pub async fn get(pool: &PgPool, tenant: Uuid, credential: Uuid) -> Result<Option<Snapshot>> {
    Ok(sqlx::query_as(
        "SELECT reference_id, verifier, resolved_at, last_attempt_at, result, retry_after
           FROM webhook_verifiers WHERE tenant_id = $1 AND credential_id = $2",
    )
    .bind(tenant)
    .bind(credential)
    .fetch_optional(pool)
    .await?)
}

#[derive(sqlx::FromRow)]
struct ListedSnapshot {
    credential_id: Uuid,
    #[sqlx(flatten)]
    snapshot: Snapshot,
}

pub async fn list(
    pool: &PgPool,
    tenant: Uuid,
    credentials: &[Uuid],
) -> Result<HashMap<Uuid, Snapshot>> {
    if credentials.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<ListedSnapshot> = sqlx::query_as(
        "SELECT credential_id, reference_id, verifier, resolved_at, last_attempt_at, result, retry_after
           FROM webhook_verifiers WHERE tenant_id = $1 AND credential_id = ANY($2)",
    )
    .bind(tenant)
    .bind(credentials)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| (row.credential_id, row.snapshot))
        .collect())
}

pub async fn clear(pool: &PgPool, tenant: Uuid, credential: Uuid) -> Result<()> {
    sqlx::query("DELETE FROM webhook_verifiers WHERE tenant_id = $1 AND credential_id = $2")
        .bind(tenant)
        .bind(credential)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn cancel_pending(pool: &PgPool, tenant: Uuid, credential: Uuid) -> Result<()> {
    sqlx::query(
        "UPDATE credential_jobs SET status = 'failed', error = 'credential changed',
                finished_at = now(), sealed_payload = '{}', draft_meta = NULL
          WHERE tenant_id = $1 AND credential_id = $2 AND kind = 'webhook_verifier'
            AND status IN ('queued', 'running')",
    )
    .bind(tenant)
    .bind(credential)
    .execute(pool)
    .await?;
    Ok(())
}

/// Queue one refresh job per credential, sharing an existing queued or
/// running job across server replicas. Returns `None` when the credential no
/// longer has this managed binding.
pub async fn queue(
    pool: &PgPool,
    tenant: Uuid,
    credential: Uuid,
    field: &str,
    reference: Uuid,
) -> Result<Option<Uuid>> {
    for _ in 0..3 {
        let id = Uuid::new_v4();
        let inserted = sqlx::query(
            "INSERT INTO credential_jobs
                 (tenant_id, credential_id, id, kind, status, expires_at)
             SELECT c.tenant_id, c.id, $3, 'webhook_verifier', 'queued', now() + interval '2 minutes'
               FROM credentials c
              WHERE c.tenant_id = $1 AND c.id = $2 AND c.type IN ('webhookBearer','webhookBasic','webhookHeader')
                AND c.managed_fields->>$4 = $5::text
             ON CONFLICT DO NOTHING",
        )
        .bind(tenant)
        .bind(credential)
        .bind(id)
        .bind(field)
        .bind(reference.to_string())
        .execute(pool)
        .await?;
        if inserted.rows_affected() == 1 {
            return Ok(Some(id));
        }
        let existing: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM credential_jobs
              WHERE tenant_id = $1 AND credential_id = $2 AND kind = 'webhook_verifier'
                AND status IN ('queued', 'running')
              ORDER BY created_at DESC, id DESC LIMIT 1",
        )
        .bind(tenant)
        .bind(credential)
        .fetch_optional(pool)
        .await?;
        if let Some(id) = existing {
            return Ok(Some(id));
        }
        let bound: Option<bool> = sqlx::query_scalar(
            "SELECT managed_fields->>$3 = $4::text FROM credentials WHERE tenant_id = $1 AND id = $2",
        )
        .bind(tenant)
        .bind(credential)
        .bind(field)
        .bind(reference.to_string())
        .fetch_optional(pool)
        .await?;
        if bound != Some(true) {
            return Ok(None);
        }
    }
    Ok(None)
}

pub async fn record_success(
    pool: &PgPool,
    tenant: Uuid,
    credential: Uuid,
    kind: &str,
    field: &str,
    reference: Uuid,
    verifier: &str,
) -> Result<bool> {
    let done = sqlx::query(
        "INSERT INTO webhook_verifiers
             (tenant_id, credential_id, reference_id, verifier, resolved_at, last_attempt_at, result, retry_after)
         SELECT c.tenant_id, c.id, $4, $6, clock_timestamp(), clock_timestamp(), NULL, NULL
           FROM credentials c
          WHERE c.tenant_id = $1 AND c.id = $2 AND c.type = $3 AND c.managed_fields->>$5 = $4::text
         ON CONFLICT (tenant_id, credential_id) DO UPDATE
             SET reference_id = EXCLUDED.reference_id,
                 verifier = EXCLUDED.verifier,
                 resolved_at = EXCLUDED.resolved_at,
                 last_attempt_at = EXCLUDED.last_attempt_at,
                 result = NULL,
                 retry_after = NULL",
    )
    .bind(tenant)
    .bind(credential)
    .bind(kind)
    .bind(reference)
    .bind(field)
    .bind(verifier)
    .execute(pool)
    .await?;
    Ok(done.rows_affected() == 1)
}

pub async fn record_failure(
    pool: &PgPool,
    tenant: Uuid,
    credential: Uuid,
    kind: &str,
    field: &str,
    reference: Uuid,
    message: &str,
) -> Result<bool> {
    let done = sqlx::query(
        "INSERT INTO webhook_verifiers
             (tenant_id, credential_id, reference_id, verifier, resolved_at, last_attempt_at, result, retry_after)
         SELECT c.tenant_id, c.id, $4, NULL, NULL, clock_timestamp(), $6,
                clock_timestamp() + $7 * interval '1 second'
           FROM credentials c
          WHERE c.tenant_id = $1 AND c.id = $2 AND c.type = $3 AND c.managed_fields->>$5 = $4::text
         ON CONFLICT (tenant_id, credential_id) DO UPDATE
             SET reference_id = EXCLUDED.reference_id,
                 verifier = NULL,
                 resolved_at = NULL,
                 last_attempt_at = EXCLUDED.last_attempt_at,
                 result = EXCLUDED.result,
                 retry_after = EXCLUDED.retry_after",
    )
    .bind(tenant)
    .bind(credential)
    .bind(kind)
    .bind(reference)
    .bind(field)
    .bind(message)
    .bind(RETRY_SECONDS)
    .execute(pool)
    .await?;
    Ok(done.rows_affected() == 1)
}
