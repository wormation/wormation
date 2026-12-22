//! Installation-wide verified updates. Lease timestamps fence late responses.
use crate::{PgPool, Result};
use chrono::{DateTime, Utc};
use std::time::Duration;

#[derive(sqlx::FromRow)]
pub struct UpdateState {
    pub checked_at: Option<DateTime<Utc>>,
    pub succeeded_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub snapshot: Option<String>,
    pub snapshot_sha256: Option<String>,
}

#[derive(sqlx::FromRow)]
pub struct ClaimedCheck {
    source_key: String,
    lease_until: DateTime<Utc>,
    pub snapshot: Option<String>,
}

pub async fn get(pool: &PgPool, source_key: &str) -> Result<Option<UpdateState>> {
    Ok(sqlx::query_as(
        "SELECT checked_at, succeeded_at, last_error, snapshot, snapshot_sha256
        FROM installation_verified_updates WHERE source_key=$1",
    )
    .bind(source_key)
    .fetch_optional(pool)
    .await?)
}

pub async fn claim_due(
    pool: &PgPool,
    source_key: &str,
    min_age: Duration,
    lease: Duration,
) -> Result<Option<ClaimedCheck>> {
    Ok(sqlx::query_as(
        "INSERT INTO installation_verified_updates AS s (source_key, lease_until)
        VALUES ($1, now() + make_interval(secs => $3))
        ON CONFLICT (singleton) DO UPDATE SET
            source_key = $1, lease_until = excluded.lease_until,
            checked_at = CASE WHEN s.source_key = $1 THEN s.checked_at END,
            succeeded_at = CASE WHEN s.source_key = $1 THEN s.succeeded_at END,
            last_error = CASE WHEN s.source_key = $1 THEN s.last_error END,
            retry_at = NULL,
            snapshot = CASE WHEN s.source_key = $1 THEN s.snapshot END,
            snapshot_sha256 = CASE WHEN s.source_key = $1 THEN s.snapshot_sha256 END
        WHERE (s.lease_until IS NULL OR s.lease_until <= now())
          AND (s.source_key <> $1 OR ((s.retry_at IS NULL OR s.retry_at <= now())
            AND (s.checked_at IS NULL OR s.checked_at <= now() - make_interval(secs => $2))))
        RETURNING source_key, lease_until, snapshot",
    )
    .bind(source_key)
    .bind(min_age.as_secs_f64())
    .bind(lease.as_secs_f64())
    .fetch_optional(pool)
    .await?)
}

impl ClaimedCheck {
    pub async fn record_success(self, pool: &PgPool, sha: &str, text: &str) -> Result<()> {
        sqlx::query(
            "UPDATE installation_verified_updates SET checked_at=now(), succeeded_at=now(),
            last_error=NULL, lease_until=NULL, snapshot_sha256=$3, snapshot=$4
            WHERE source_key=$1 AND lease_until=$2 AND lease_until > now()",
        )
        .bind(self.source_key)
        .bind(self.lease_until)
        .bind(sha)
        .bind(text)
        .execute(pool)
        .await?;
        Ok(())
    }

    pub async fn record_failure(
        self,
        pool: &PgPool,
        error: &str,
        retry_at: Option<DateTime<Utc>>,
    ) -> Result<()> {
        sqlx::query("UPDATE installation_verified_updates SET checked_at=now(), lease_until=NULL, last_error=left($3,512), retry_at=$4
            WHERE source_key=$1 AND lease_until=$2")
            .bind(self.source_key).bind(self.lease_until).bind(error).bind(retry_at).execute(pool).await?;
        Ok(())
    }
}
