use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::types::Json;
use wormation_ai::ModelPurpose;
use wormation_credentials::{Address, ExternalFields, PublicMeta, SealedFields};

use crate::{PgPool, Result, Uuid};

#[derive(Debug, Deserialize, Serialize)]
pub struct DraftTestMeta {
    #[serde(default)]
    pub probe: Option<crate::secret_managers::Probe>,
    pub kind: String,
    pub public_meta: PublicMeta,
    #[serde(default)]
    pub managed_fields: crate::secret_managers::Bindings,
    pub external_fields: ExternalFields,
}

#[derive(sqlx::FromRow)]
pub struct Job {
    pub id: Uuid,
    pub tenant_id: Uuid,
    pub credential_id: Option<Uuid>,
    pub kind: String,
    pub attempts: i32,
    pub redirect_uri: Option<String>,
    pub sealed_payload: Json<SealedFields>,
    model_list_embeddings: Option<bool>,
    model_list_purpose: Option<String>,
    pub database_catalog_request: Option<Json<DatabaseCatalogRequest>>,
    pub credential_version: Option<DateTime<Utc>>,
    pub edit_snapshot: bool,
    pub draft_meta: Option<Json<DraftTestMeta>>,
    pub mcp_call: Option<serde_json::Value>,
}

impl Job {
    pub fn credential(&self) -> Option<Address> {
        self.credential_id.map(|credential| Address {
            tenant: self.tenant_id,
            credential,
        })
    }

    pub fn payload(&self) -> Address {
        Address {
            tenant: self.tenant_id,
            credential: self.id,
        }
    }

    pub fn model_purpose(&self) -> Option<ModelPurpose> {
        match self.model_list_purpose.as_deref() {
            Some("decision") => return Some(ModelPurpose::Decision),
            Some("chat") => return Some(ModelPurpose::Chat),
            Some("embedding") => return Some(ModelPurpose::Embedding),
            _ => {}
        }
        self.model_list_embeddings.map(|embeddings| {
            if embeddings {
                ModelPurpose::Embedding
            } else {
                ModelPurpose::Chat
            }
        })
    }
}

#[derive(sqlx::FromRow)]
pub struct Status {
    pub status: String,
    pub error: Option<String>,
    pub models: Vec<String>,
    pub sftp_host_key_fingerprint: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct DatabaseCatalogRequest {
    pub namespace: Option<String>,
    pub relation: Option<String>,
    pub search: String,
    pub offset: u32,
    pub limit: u32,
}

pub fn valid_database_identifier(value: &str) -> bool {
    !value.is_empty() && value.len() <= 256 && !value.contains('\0')
}

#[derive(Debug, Deserialize, Serialize)]
pub struct DatabaseColumn {
    pub name: String,
    pub native_type: String,
    pub nullable: bool,
    pub has_default: bool,
    pub generated: bool,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct DatabaseCatalogPage {
    pub names: Vec<String>,
    pub next_offset: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub columns: Vec<DatabaseColumn>,
}

#[derive(sqlx::FromRow)]
pub struct DatabaseCatalogStatus {
    pub status: String,
    pub error: Option<String>,
    pub page: Option<Json<DatabaseCatalogPage>>,
}

pub async fn database_catalog(
    pool: &PgPool,
    address: Address,
    id: Uuid,
    request: &DatabaseCatalogRequest,
) -> Result<bool> {
    let result = sqlx::query(
        "INSERT INTO credential_jobs
             (tenant_id, credential_id, id, kind, status, database_catalog_request, credential_version, expires_at)
         SELECT tenant_id, id, $3, 'database_catalog', 'queued', $4, updated_at, now() + interval '2 minutes'
         FROM credentials WHERE tenant_id = $1 AND id = $2 AND type IN ('postgres', 'mysql', 'mssql', 'oracle')",
    )
    .bind(address.tenant)
    .bind(address.credential)
    .bind(id)
    .bind(Json(request))
    .execute(pool)
    .await?;
    Ok(result.rows_affected() != 0)
}

pub async fn database_catalog_status(
    pool: &PgPool,
    tenant: Uuid,
    id: Uuid,
) -> Result<Option<DatabaseCatalogStatus>> {
    Ok(sqlx::query_as(
        "SELECT j.status, j.error, j.database_catalog_page AS page
         FROM credential_jobs j
         JOIN credentials c ON c.tenant_id = j.tenant_id AND c.id = j.credential_id
                            AND c.updated_at = j.credential_version
         WHERE j.tenant_id = $1 AND j.id = $2 AND j.kind = 'database_catalog' AND j.expires_at > now()",
    )
    .bind(tenant)
    .bind(id)
    .fetch_optional(pool)
    .await?)
}

pub async fn finish_database_catalog(
    pool: &PgPool,
    job: &Job,
    page: &DatabaseCatalogPage,
) -> Result<()> {
    sqlx::query(
        "UPDATE credential_jobs SET status = 'succeeded', database_catalog_page = $4, finished_at = now()
         WHERE tenant_id = $1 AND id = $2 AND attempts = $3 AND status = 'running'
           AND kind = 'database_catalog' AND expires_at > now()",
    )
    .bind(job.tenant_id)
    .bind(job.id)
    .bind(job.attempts)
    .bind(Json(page))
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn test(pool: &PgPool, address: Address, id: Uuid) -> Result<()> {
    queue(pool, address, id, "test", None).await
}

pub async fn draft_test(
    pool: &PgPool,
    tenant: Uuid,
    credential_id: Option<Uuid>,
    id: Uuid,
    draft_meta: &DraftTestMeta,
    sealed_payload: &SealedFields,
) -> Result<()> {
    let saved = match credential_id {
        Some(credential) => Some((
            credential,
            sqlx::query_scalar("SELECT updated_at FROM credentials WHERE tenant_id=$1 AND id=$2")
                .bind(tenant)
                .bind(credential)
                .fetch_one(pool)
                .await?,
        )),
        None => None,
    };
    if !draft_at(pool, tenant, saved, id, draft_meta, sealed_payload, false).await? {
        return Err(crate::DbError::InvalidCredentialReference);
    }
    Ok(())
}

pub async fn draft_at(
    pool: &PgPool,
    tenant: Uuid,
    saved: Option<(Uuid, DateTime<Utc>)>,
    id: Uuid,
    draft_meta: &DraftTestMeta,
    sealed_payload: &SealedFields,
    snapshot: bool,
) -> Result<bool> {
    let (credential_id, revision) = saved.unzip();
    let result = sqlx::query(
        "INSERT INTO credential_jobs
             (tenant_id, credential_id, id, kind, status, draft_meta, sealed_payload, expires_at,credential_version,edit_snapshot)
         SELECT $1, $2, $3, 'draft_test', CASE WHEN $6::timestamptz IS NULL THEN 'queued' ELSE 'edit_queued' END,
                 $4, $5, now() + interval '2 minutes',$6,$7
         WHERE $6 IS NULL OR EXISTS (SELECT FROM credentials
              WHERE tenant_id=$1 AND id=$2 AND updated_at=$6 AND NOT protected_only FOR SHARE)",
    )
    .bind(tenant)
    .bind(credential_id)
    .bind(id)
    .bind(Json(draft_meta))
    .bind(Json(sealed_payload))
    .bind(revision)
    .bind(snapshot)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

pub async fn draft_pin_allowed(
    pool: &PgPool,
    address: Address,
    revision: DateTime<Utc>,
    discovery: Uuid,
    fingerprint: &str,
    target: &PublicMeta,
) -> Result<bool> {
    Ok(sqlx::query_scalar("SELECT EXISTS(SELECT FROM credential_jobs WHERE tenant_id=$1
        AND credential_id=$2 AND credential_version=$3 AND id=$4 AND edit_snapshot
        AND kind='draft_test' AND status='failed' AND expires_at>now()
        AND sftp_host_key_fingerprint=$5 AND discovered_target=jsonb_build_array($6::text,$7::text))")
        .bind(address.tenant).bind(address.credential).bind(revision).bind(discovery)
        .bind(fingerprint).bind(target.get("host")).bind(target.get("port"))
        .fetch_one(pool).await?)
}

/// Pin the key from this credential's test and queue the retry in one statement.
/// A second approval cannot replace the pin, including when tests race.
pub async fn approve_sftp_host_key(
    pool: &PgPool,
    address: Address,
    discovery_job: Uuid,
    fingerprint: &str,
    retry_job: Uuid,
) -> Result<bool> {
    let result = sqlx::query(
        "WITH pinned AS (
             UPDATE credentials c
                SET public_meta = public_meta || jsonb_build_object('fingerprint', $4::text),
                    updated_at = clock_timestamp()
              WHERE c.tenant_id = $1 AND c.id = $2 AND c.type IN ('sftp', 'sshPassword', 'sshPrivateKey')
                AND coalesce(c.public_meta->>'fingerprint', '') = ''
                AND EXISTS (
                    SELECT 1 FROM credential_jobs j
                     WHERE j.tenant_id = $1 AND j.credential_id = $2 AND j.id = $3
                       AND j.kind IN ('test', 'draft_test') AND j.status = 'failed' AND j.expires_at > now()
                       AND NOT j.edit_snapshot AND j.credential_version=c.updated_at
                       AND j.sftp_host_key_fingerprint = $4
                )
              RETURNING c.tenant_id, c.id
         )
         INSERT INTO credential_jobs (tenant_id, credential_id, id, kind, status)
         SELECT tenant_id, id, $5, 'test', 'queued' FROM pinned",
    )
    .bind(address.tenant)
    .bind(address.credential)
    .bind(discovery_job)
    .bind(fingerprint)
    .bind(retry_job)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

pub async fn models(
    pool: &PgPool,
    address: Address,
    id: Uuid,
    purpose: Option<ModelPurpose>,
) -> Result<()> {
    queue(pool, address, id, "models", purpose).await
}

async fn queue(
    pool: &PgPool,
    address: Address,
    id: Uuid,
    kind: &str,
    purpose: Option<ModelPurpose>,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO credential_jobs (tenant_id, credential_id, id, kind, status, model_list_embeddings,model_list_purpose,credential_version)
          VALUES ($1, $2, $3, $4, 'queued', $5,$6,(SELECT updated_at FROM credentials WHERE tenant_id=$1 AND id=$2))",
    )
    .bind(address.tenant)
    .bind(address.credential)
    .bind(id)
    .bind(kind)
    .bind(purpose.filter(|p| *p != ModelPurpose::Decision).map(|p| p == ModelPurpose::Embedding))
    .bind(purpose.map(|p| match p {
        ModelPurpose::Chat => "chat",
        ModelPurpose::Embedding => "embedding",
        ModelPurpose::Decision => "decision",
    }))
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn begin_oauth(
    pool: &PgPool,
    address: Address,
    revision: DateTime<Utc>,
    id: Uuid,
    digest: &[u8],
    redirect_uri: &str,
    payload: &SealedFields,
) -> Result<bool> {
    let result = sqlx::query(
        "INSERT INTO credential_jobs (tenant_id, credential_id, id, kind, status, state_hash, redirect_uri, sealed_payload, credential_version)
         SELECT tenant_id, id, $3, 'oauth_exchange', 'awaiting_callback', $4, $5, $6, updated_at
         FROM credentials WHERE tenant_id=$1 AND id=$2 AND updated_at=$7 AND NOT protected_only FOR SHARE",
    ).bind(address.tenant).bind(address.credential).bind(id).bind(digest).bind(redirect_uri)
    .bind(Json(payload)).bind(revision).execute(pool).await?;
    Ok(result.rows_affected() == 1)
}

/// Caller possesses the original unguessable OAuth state. Its hash is the
/// only identifier accepted at the anonymous callback endpoint.
pub async fn callback_address(pool: &PgPool, digest: &[u8]) -> Result<Option<Address>> {
    let found: Option<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT tenant_id, id FROM credential_jobs
         WHERE state_hash = $1 AND status = 'awaiting_callback' AND expires_at > now()",
    )
    .bind(digest)
    .fetch_optional(pool)
    .await?;
    Ok(found.map(|(tenant, credential)| Address { tenant, credential }))
}

pub async fn callback(
    pool: &PgPool,
    address: Address,
    digest: &[u8],
    code: Option<SealedFields>,
) -> Result<bool> {
    let status = if code.is_some() { "queued" } else { "failed" };
    let done = sqlx::query(
        "UPDATE credential_jobs SET state_hash = NULL, status = $4,
                sealed_payload = CASE WHEN $5::jsonb IS NULL THEN '{}'::jsonb ELSE sealed_payload || $5 END,
                error = CASE WHEN $4 = 'failed' THEN 'authorization was declined' END,
                finished_at = CASE WHEN $4 = 'failed' THEN now() END
         WHERE tenant_id = $1 AND id = $2 AND state_hash = $3
           AND status = 'awaiting_callback' AND expires_at > now()
           AND EXISTS (SELECT FROM credentials c WHERE c.tenant_id=$1 AND c.id=credential_jobs.credential_id
                       AND c.updated_at=credential_jobs.credential_version AND NOT c.protected_only)",
    ).bind(address.tenant).bind(address.credential).bind(digest).bind(status).bind(code.map(Json))
    .execute(pool).await?;
    Ok(done.rows_affected() != 0)
}

pub async fn status(pool: &PgPool, tenant: Uuid, id: Uuid) -> Result<Option<Status>> {
    Ok(sqlx::query_as(
        "SELECT CASE
                     WHEN status = 'awaiting_callback' AND expires_at <= now() THEN 'failed'
                     WHEN kind = 'draft_test' AND status IN ('queued','edit_queued') AND expires_at <= now() THEN 'failed'
                     WHEN status='edit_queued' THEN 'queued'
                     ELSE status
                 END AS status,
                 CASE
                     WHEN status = 'awaiting_callback' AND expires_at <= now() THEN 'authorization expired'
                     WHEN kind = 'draft_test' AND status IN ('queued','edit_queued') AND expires_at <= now() THEN 'connection test expired'
                     ELSE error
                 END AS error,
                  models, sftp_host_key_fingerprint
          FROM credential_jobs WHERE tenant_id = $1 AND id = $2 AND kind NOT IN ('database_catalog','mcp_tools','mcp_try','plugin_choices')",
    ).bind(tenant).bind(id).fetch_optional(pool).await?)
}

pub async fn claim(pool: &PgPool) -> Result<Option<Job>> {
    sqlx::query(
        "UPDATE credential_jobs SET status = 'failed', error = 'credential worker stopped before completing the operation',
             sealed_payload = '{}', draft_meta = NULL, finished_at = now()
         WHERE status = 'running' AND started_at < now() - interval '90 seconds' AND (attempts >= 3 OR kind='mcp_try')",
    ).execute(pool).await?;
    Ok(sqlx::query_as(
        "UPDATE credential_jobs SET status = 'running', attempts = CASE WHEN status='edit_queued' THEN 3 ELSE attempts + 1 END, started_at = now()
         WHERE id = (
             SELECT id FROM credential_jobs
              WHERE (status IN ('queued','edit_queued') OR (status = 'running' AND started_at < now() - interval '90 seconds' AND attempts < 3))
                AND (kind NOT IN ('database_catalog','mcp_tools','mcp_try','draft_test','plugin_choices') OR expires_at > now())
                AND (kind NOT IN ('plugin_choices','mcp_try') OR attempts=0)
             ORDER BY created_at, id FOR UPDATE SKIP LOCKED LIMIT 1
         )
          RETURNING id, tenant_id, credential_id, kind, attempts, redirect_uri, sealed_payload,
                     model_list_embeddings, model_list_purpose, database_catalog_request, credential_version, edit_snapshot, draft_meta, mcp_call",
    ).fetch_optional(pool).await?)
}

pub async fn finish_mcp_tools(
    pool: &PgPool,
    job: &Job,
    tools: &serde_json::Value,
    protocol: &str,
) -> Result<()> {
    let mut tx = pool.begin().await?;
    let recorded=sqlx::query("UPDATE credential_jobs SET status='succeeded',mcp_tools=$4,mcp_protocol=$5,mcp_call=NULL,finished_at=now()
        WHERE tenant_id=$1 AND id=$2 AND attempts=$3 AND status='running' AND kind IN ('mcp_tools','mcp_try') AND expires_at>now()")
        .bind(job.tenant_id).bind(job.id).bind(job.attempts).bind(tools).bind(protocol).execute(&mut *tx).await?;
    if job.kind == "mcp_tools" && recorded.rows_affected() == 1 {
        // Drop obsolete reviews permanently, even if a removed tool later reappears.
        sqlx::query(
            "UPDATE credentials c SET mcp_automatic=coalesce((
            SELECT jsonb_object_agg(t->>'name',mcp_contract(t)) FROM jsonb_array_elements($3) t
            WHERE c.mcp_automatic->>(t->>'name')=mcp_contract(t)), '{}')
            WHERE c.tenant_id=$1 AND c.id=$2 AND c.updated_at=$4 AND c.mcp_automatic <> '{}'",
        )
        .bind(job.tenant_id)
        .bind(job.credential_id)
        .bind(tools)
        .bind(job.credential_version)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

pub async fn finish(pool: &PgPool, job: &Job, error: Option<&str>) -> Result<()> {
    sqlx::query(
        "UPDATE credential_jobs SET status = CASE WHEN $4::text IS NULL THEN 'succeeded' ELSE 'failed' END,
             error = $4, sealed_payload = '{}', draft_meta = NULL, mcp_call=NULL, finished_at = now()
         WHERE tenant_id = $1 AND id = $2 AND attempts = $3 AND status = 'running'",
    ).bind(job.tenant_id).bind(job.id).bind(job.attempts).bind(error).execute(pool).await?;
    Ok(())
}

pub async fn finish_sftp_host_key_discovery(
    pool: &PgPool,
    job: &Job,
    fingerprint: &str,
) -> Result<()> {
    sqlx::query(
        "UPDATE credential_jobs
            SET status = 'failed', error = 'SFTP server host key is untrusted; verify its fingerprint',
                 discovered_target=CASE WHEN edit_snapshot THEN jsonb_build_array(draft_meta->'public_meta'->>'host',draft_meta->'public_meta'->>'port') END,
                 sftp_host_key_fingerprint = $4, sealed_payload = '{}', draft_meta = NULL,
                finished_at = now(), expires_at = now() + interval '10 minutes'
          WHERE tenant_id = $1 AND id = $2 AND attempts = $3 AND status = 'running' AND kind IN ('test', 'draft_test')",
    )
    .bind(job.tenant_id)
    .bind(job.id)
    .bind(job.attempts)
    .bind(fingerprint)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn finish_models(pool: &PgPool, job: &Job, models: &[String]) -> Result<()> {
    sqlx::query(
        "UPDATE credential_jobs SET status = 'succeeded', models = $4, finished_at = now()
         WHERE tenant_id = $1 AND id = $2 AND attempts = $3 AND status = 'running' AND kind = 'models'",
    ).bind(job.tenant_id).bind(job.id).bind(job.attempts).bind(models).execute(pool).await?;
    Ok(())
}

/// Publish tokens and complete the job atomically. A stale claim cannot
/// publish, and a concurrent edit is never overwritten by the exchange.
pub async fn finish_oauth(
    pool: &PgPool,
    job: &Job,
    version: DateTime<Utc>,
    key_id: &str,
    fields: &SealedFields,
) -> Result<()> {
    let mut tx = pool.begin().await?;
    let updated = sqlx::query(
        "UPDATE credentials SET key_id = $4, sealed_fields = (sealed_fields - 'refreshToken') || $5,
                                oauth_authorized_at = clock_timestamp(),
                                updated_at = clock_timestamp()
         WHERE tenant_id = $1 AND id = $2 AND updated_at = $3
           AND (key_id = $4 OR sealed_fields = '{}'::jsonb)",
    ).bind(job.tenant_id).bind(job.credential_id).bind(version).bind(key_id)
    .bind(Json(fields)).execute(&mut *tx).await?;
    let completed = sqlx::query(
        "UPDATE credential_jobs SET status = CASE WHEN $4::text IS NULL THEN 'succeeded' ELSE 'failed' END,
                error = $4, sealed_payload = '{}', finished_at = now()
         WHERE tenant_id = $1 AND id = $2 AND attempts = $3 AND status = 'running'",
    ).bind(job.tenant_id).bind(job.id).bind(job.attempts)
    .bind((updated.rows_affected() == 0).then_some("credential changed during authorization; retry the operation"))
    .execute(&mut *tx).await?;
    if completed.rows_affected() != 0 {
        tx.commit().await?;
    }
    Ok(())
}

/// Bound the lifetime of spent job records and sealed, unused PKCE state.
pub async fn prune(pool: &PgPool) -> Result<()> {
    sqlx::query(
        "DELETE FROM credential_jobs j USING (
             SELECT tenant_id, id FROM credential_jobs
              WHERE (status = 'awaiting_callback' AND expires_at < now() - interval '1 hour')
                  OR (kind IN ('database_catalog','mcp_tools','mcp_try','draft_test','plugin_choices') AND expires_at < now())
                OR finished_at < now() - interval '1 day'
             ORDER BY expires_at LIMIT 1000 FOR UPDATE SKIP LOCKED
         ) old WHERE j.tenant_id = old.tenant_id AND j.id = old.id",
    )
    .execute(pool)
    .await?;
    Ok(())
}
