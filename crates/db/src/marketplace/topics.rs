//! One bounded, disposable copy of anonymous public topic pages per deployment.
use crate::{PgPool, Result, Uuid};
use serde::{Deserialize, Serialize};
use sqlx::types::Json;

#[derive(Serialize, Deserialize, Debug)]
pub struct Page {
    pub repos: Vec<(u64, String, String)>,
    pub validated: i64,
    pub etag: Option<String>,
    pub more: bool,
    pub partial: bool,
}

#[derive(sqlx::FromRow)]
pub struct Snapshot {
    pub pages: Json<Vec<Page>>,
    pub generation: i64,
    pub now: i64,
    pub retry: i64,
}

pub async fn read(pool: &PgPool) -> Result<Snapshot> {
    Ok(sqlx::query_as("SELECT pages,generation,floor(extract(epoch FROM now()))::bigint AS now,
        greatest(0,ceil(extract(epoch FROM (retry_at-now()))))::bigint AS retry FROM github_topic_cache")
        .fetch_one(pool).await?)
}

pub async fn claim(pool: &PgPool, generation: i64) -> Result<Option<Uuid>> {
    Ok(sqlx::query_scalar("UPDATE github_topic_cache SET lease=gen_random_uuid(),lease_until=now()+interval '60 seconds'
        WHERE generation=$1 AND (lease_until IS NULL OR lease_until<=now()) AND (retry_at IS NULL OR retry_at<=now()) RETURNING lease")
        .bind(generation).fetch_optional(pool).await?)
}

pub async fn finish(
    pool: &PgPool,
    lease: Uuid,
    pages: Option<&[Page]>,
    retry: Option<u32>,
) -> Result<bool> {
    let mut tx = pool.begin().await?;
    let changed = sqlx::query(
        "UPDATE github_topic_cache SET pages=coalesce($2,pages),generation=generation+1,
        lease=NULL,lease_until=NULL,retry_at=now()+$3::bigint*interval '1 second'
        WHERE lease=$1 AND lease_until>now()",
    )
    .bind(lease)
    .bind(pages.map(Json))
    .bind(retry.map(i64::from))
    .execute(&mut *tx)
    .await?
    .rows_affected()
        == 1;
    if changed && pages.is_some() {
        sqlx::query("DELETE FROM github_public_updates u WHERE checked_at<=now()-interval '48 hours'
            OR NOT EXISTS (SELECT FROM github_topic_cache c,jsonb_array_elements(c.pages) p,
              jsonb_array_elements(p->'repos') r WHERE r->>0=u.repository_id::text AND r->>1=u.repository)")
            .execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(changed)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Summary {
    pub repository_id: u64,
    pub repository: String,
    pub package: String,
    pub stable: String,
    pub overall: String,
    pub checked_epoch: i64,
    pub incomplete: bool,
}

pub async fn record(pool: &PgPool, s: &Summary) -> Result<()> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT singleton FROM github_topic_cache FOR SHARE")
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO github_public_updates(repository_id,repository,summary,checked_at)
        SELECT $1,$2,$3,to_timestamp($4) WHERE EXISTS(SELECT FROM github_topic_cache c,jsonb_array_elements(c.pages) p,
            jsonb_array_elements(p->'repos') r WHERE r->>0=$1::bigint::text AND r->>1=$2 AND
            (p->>'validated')::bigint>extract(epoch FROM now())-172800)
        ON CONFLICT(repository_id) DO UPDATE SET repository=excluded.repository,summary=excluded.summary,checked_at=excluded.checked_at
        WHERE github_public_updates.checked_at<=excluded.checked_at")
        .bind(s.repository_id as i64).bind(&s.repository).bind(Json(s)).bind(s.checked_epoch as f64).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn installed(pool: &PgPool, tenant: Uuid) -> Result<Vec<Summary>> {
    let rows:Vec<Json<Summary>>=sqlx::query_scalar("SELECT summary FROM github_public_updates u
        WHERE checked_at>now()-interval '48 hours' AND EXISTS (SELECT FROM plugin_versions v WHERE v.tenant_id=$1
        AND v.provenance->>'transport'='github' AND v.provenance->>'instance' IS NULL
        AND v.provenance#>>'{release,repository_id}'=u.repository_id::text
        AND v.provenance#>>'{release,repository}'=u.repository AND u.summary->>'package'=v.package)")
        .bind(tenant).fetch_all(pool).await?;
    Ok(rows.into_iter().map(|j| j.0).collect())
}
