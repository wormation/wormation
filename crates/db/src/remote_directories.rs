use crate::{PgPool, Result, Uuid};
use chrono::{DateTime, Utc};
use sqlx::types::Json;

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Listing {
    pub path: String,
    pub ancestors: Vec<String>,
    pub directories: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<String>>,
}

#[derive(sqlx::FromRow)]
pub struct Job {
    pub id: Uuid,
    pub tenant_id: Uuid,
    pub credential_id: Uuid,
    pub credential_version: DateTime<Utc>,
    pub jump_id: Option<Uuid>,
    pub jump_version: Option<DateTime<Utc>>,
    pub include_files: bool,
    pub path: String,
}

pub async fn claim(pool: &PgPool) -> Result<Option<Job>> {
    Ok(sqlx::query_as("UPDATE remote_directory_jobs SET claimed=true
      WHERE id=(SELECT id FROM remote_directory_jobs WHERE NOT claimed AND expires_at>clock_timestamp()
        ORDER BY expires_at LIMIT 1 FOR UPDATE SKIP LOCKED)
      RETURNING id,tenant_id,credential_id,credential_version,jump_id,jump_version,path,include_files")
        .fetch_optional(pool).await?)
}

pub async fn active(pool: &PgPool, tenant: Uuid, id: Uuid) -> Result<bool> {
    Ok(sqlx::query_scalar("SELECT EXISTS(SELECT FROM remote_directory_jobs j
      JOIN credentials c ON c.tenant_id=j.tenant_id AND c.id=j.credential_id AND c.updated_at=j.credential_version
      LEFT JOIN credentials h ON h.tenant_id=j.tenant_id AND h.id=j.jump_id
      WHERE j.tenant_id=$1 AND j.id=$2 AND j.expires_at>clock_timestamp()
      AND (j.jump_id IS NULL OR h.updated_at=j.jump_version))").bind(tenant).bind(id).fetch_one(pool).await?)
}

pub async fn finish(
    pool: &PgPool,
    job: &Job,
    result: std::result::Result<Listing, &str>,
) -> Result<()> {
    sqlx::query("UPDATE remote_directory_jobs SET result=$3,error=$4 WHERE tenant_id=$1 AND id=$2 AND expires_at>clock_timestamp()")
        .bind(job.tenant_id).bind(job.id).bind(result.as_ref().ok().map(Json)).bind(result.err())
        .execute(pool).await?;
    Ok(())
}
