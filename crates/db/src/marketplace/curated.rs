//! One disposable copy of the public curated catalog per deployment.
use crate::{PgPool, Result, Uuid};
use serde_json::Value;

#[derive(sqlx::FromRow)]
pub struct Snapshot {
    pub catalog: Option<Value>,
    pub etag: Option<String>,
    pub generation: i64,
    /// Seconds since the content was last confirmed.
    pub age: Option<i64>,
    pub retry: i64,
}

pub async fn read(pool: &PgPool) -> Result<Snapshot> {
    Ok(sqlx::query_as(
        "SELECT catalog,etag,generation,
        greatest(0,floor(extract(epoch FROM now()-validated_at)))::bigint AS age,
        greatest(0,coalesce(ceil(extract(epoch FROM retry_at-now())),0))::bigint AS retry
        FROM curated_plugin_cache",
    )
    .fetch_one(pool)
    .await?)
}

/// Only one replica refreshes at a time. An expired lease can be taken over.
pub async fn claim(pool: &PgPool) -> Result<Option<Uuid>> {
    Ok(sqlx::query_scalar(
        "UPDATE curated_plugin_cache SET lease=gen_random_uuid(),lease_until=now()+interval '60 seconds'
        WHERE (lease_until IS NULL OR lease_until<=now()) AND (retry_at IS NULL OR retry_at<=now()) RETURNING lease",
    )
    .fetch_optional(pool)
    .await?)
}

pub enum Outcome<'a> {
    Unchanged,
    Changed(&'a Value, Option<&'a str>),
    Failed(u32),
}

pub async fn finish(pool: &PgPool, lease: Uuid, outcome: Outcome<'_>) -> Result<bool> {
    let query = match outcome {
        Outcome::Unchanged => sqlx::query(
            "UPDATE curated_plugin_cache SET validated_at=now(),retry_at=NULL,lease=NULL,lease_until=NULL
            WHERE lease=$1 AND lease_until>now()",
        )
        .bind(lease),
        Outcome::Changed(catalog, etag) => sqlx::query(
            "UPDATE curated_plugin_cache SET generation=generation+(catalog IS DISTINCT FROM $2)::int,
            catalog=$2,etag=$3,validated_at=now(),retry_at=NULL,lease=NULL,lease_until=NULL
            WHERE lease=$1 AND lease_until>now()",
        )
        .bind(lease)
        .bind(catalog)
        .bind(etag),
        Outcome::Failed(seconds) => sqlx::query(
            "UPDATE curated_plugin_cache SET retry_at=now()+$2::bigint*interval '1 second',lease=NULL,lease_until=NULL
            WHERE lease=$1 AND lease_until>now()",
        )
        .bind(lease)
        .bind(i64::from(seconds)),
    };
    Ok(query.execute(pool).await?.rows_affected() == 1)
}
