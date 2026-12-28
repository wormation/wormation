//! Tenant-scoped plugin sources and short-lived worker leases. A preview is
//! the completed job itself: there is no mutable URL to follow at confirmation.
use crate::{PgPool, Result, Uuid, team};
use serde_json::{Value, json};
use sqlx::PgConnection;

pub mod curated;
pub mod github;
pub mod topics;

#[derive(sqlx::FromRow, serde::Serialize, serde::Deserialize)]
pub struct Instance {
    pub id: Uuid,
    pub name: String,
    pub provider: String,
    pub base_url: String,
    pub credential_id: Option<Uuid>,
    pub enabled: bool,
    pub revision: i64,
}

pub async fn instances(pool: &PgPool, tenant: Uuid) -> Result<Vec<Instance>> {
    Ok(sqlx::query_as(
        "SELECT * FROM plugin_marketplace_instances WHERE tenant_id=$1 ORDER BY lower(name)",
    )
    .bind(tenant)
    .fetch_all(pool)
    .await?)
}

pub async fn instance(
    pool: &PgPool,
    tenant: Uuid,
    id: Uuid,
    revision: i64,
) -> Result<Option<Instance>> {
    Ok(sqlx::query_as("SELECT * FROM plugin_marketplace_instances WHERE tenant_id=$1 AND id=$2 AND revision=$3 AND enabled")
        .bind(tenant).bind(id).bind(revision).fetch_optional(pool).await?)
}

pub async fn save_instance(
    pool: &PgPool,
    tenant: Uuid,
    actor: Uuid,
    s: &Instance,
) -> Result<Option<Uuid>> {
    let mut tx = pool.begin().await?;
    let id = if s.revision == 0 {
        sqlx::query_scalar("INSERT INTO plugin_marketplace_instances(tenant_id,name,provider,base_url,credential_id,enabled)
            VALUES($1,$2,$3,$4,$5,$6) RETURNING id")
            .bind(tenant).bind(&s.name).bind(&s.provider).bind(&s.base_url).bind(s.credential_id).bind(s.enabled)
            .fetch_optional(&mut *tx).await?
    } else {
        sqlx::query_scalar("UPDATE plugin_marketplace_instances SET name=$2,credential_id=$5,enabled=$6,revision=revision+1
            WHERE tenant_id=$1 AND provider=$3 AND base_url=$4 AND id=$7 AND revision=$8 RETURNING id")
            .bind(tenant).bind(&s.name).bind(&s.provider).bind(&s.base_url).bind(s.credential_id).bind(s.enabled)
            .bind(s.id).bind(s.revision).fetch_optional(&mut *tx).await?
    };
    if let Some(id) = id {
        sqlx::query("DELETE FROM plugin_fetches WHERE tenant_id=$1 AND instance_id=$2")
            .bind(tenant)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        team::audit(
            &mut *tx,
            tenant,
            Some(actor),
            "plugin.instance.save",
            Some(id),
            &json!({"revision":s.revision+1,"enabled":s.enabled,"provider":s.provider}),
        )
        .await?;
        tx.commit().await?;
    }
    Ok(id)
}

pub async fn remove_instance(
    pool: &PgPool,
    tenant: Uuid,
    actor: Uuid,
    id: Uuid,
    revision: i64,
) -> Result<bool> {
    let mut tx = pool.begin().await?;
    let removed = sqlx::query(
        "DELETE FROM plugin_marketplace_instances WHERE tenant_id=$1 AND id=$2 AND revision=$3",
    )
    .bind(tenant)
    .bind(id)
    .bind(revision)
    .execute(&mut *tx)
    .await?
    .rows_affected()
        == 1;
    if removed {
        team::audit(
            &mut *tx,
            tenant,
            Some(actor),
            "plugin.instance.remove",
            Some(id),
            &json!({}),
        )
        .await?;
        tx.commit().await?;
    }
    Ok(removed)
}

#[derive(sqlx::FromRow)]
pub struct Source {
    pub id: Uuid,
    pub name: String,
    pub repository: String,
    pub package: String,
    pub credential_id: Option<Uuid>,
    pub revision: i64,
}

pub async fn sources(pool: &PgPool, tenant: Uuid) -> Result<Vec<Source>> {
    Ok(
        sqlx::query_as("SELECT * FROM plugin_sources WHERE tenant_id=$1 ORDER BY name")
            .bind(tenant)
            .fetch_all(pool)
            .await?,
    )
}

pub async fn save(pool: &PgPool, tenant: Uuid, actor: Uuid, s: &Source) -> Result<Option<Uuid>> {
    let mut tx = pool.begin().await?;
    let id = if s.revision == 0 {
        sqlx::query_scalar(
            "INSERT INTO plugin_sources(tenant_id,name,repository,package,credential_id)
            VALUES($1,$2,$3,$4,$5) RETURNING id",
        )
        .bind(tenant)
        .bind(&s.name)
        .bind(&s.repository)
        .bind(&s.package)
        .bind(s.credential_id)
        .fetch_optional(&mut *tx)
        .await?
    } else {
        sqlx::query_scalar("UPDATE plugin_sources SET credential_id=$3,revision=revision+1
            WHERE tenant_id=$1 AND id=$2 AND revision=$4 AND repository=$5 AND package=$6 RETURNING id")
            .bind(tenant).bind(s.id).bind(s.credential_id).bind(s.revision).bind(&s.repository)
            .bind(&s.package).fetch_optional(&mut *tx).await?
    };
    if let Some(id) = id {
        sqlx::query("DELETE FROM plugin_fetches WHERE tenant_id=$1 AND source_id=$2")
            .bind(tenant)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        team::audit(
            &mut *tx,
            tenant,
            Some(actor),
            "plugin.source.save",
            Some(id),
            &json!({"revision":s.revision+1}),
        )
        .await?;
        tx.commit().await?;
    }
    Ok(id)
}

pub async fn remove(pool: &PgPool, tenant: Uuid, actor: Uuid, id: Uuid) -> Result<bool> {
    let mut tx = pool.begin().await?;
    let removed = sqlx::query("DELETE FROM plugin_sources WHERE tenant_id=$1 AND id=$2")
        .bind(tenant)
        .bind(id)
        .execute(&mut *tx)
        .await?
        .rows_affected()
        > 0;
    if removed {
        team::audit(
            &mut *tx,
            tenant,
            Some(actor),
            "plugin.source.remove",
            Some(id),
            &json!({}),
        )
        .await?;
        tx.commit().await?;
    }
    Ok(removed)
}

pub async fn enqueue(
    pool: &PgPool,
    tenant: Uuid,
    actor: Uuid,
    source: Option<(Uuid, i64)>,
    instance: Option<(Uuid, i64)>,
    release_revision: Option<i64>,
    request: Value,
) -> Result<Option<Uuid>> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT id FROM tenants WHERE id=$1 FOR NO KEY UPDATE")
        .bind(tenant)
        .execute(&mut *tx)
        .await?;
    let id=sqlx::query_scalar("INSERT INTO plugin_fetches(tenant_id,actor_id,source_id,source_revision,request,instance_id,instance_revision,release_revision)
        SELECT $1,$2,$3,$4,$5,$6,$7,$8 WHERE ($8::bigint IS NULL OR $8=coalesce((SELECT release_revision FROM github_search_settings WHERE tenant_id=$1 FOR SHARE),0))
        AND ($8 IS NULL OR EXISTS(SELECT FROM memberships WHERE tenant_id=$1 AND user_id=$2 AND role IN ('owner','admin')))
        AND (NOT ($5::jsonb ? 'PublicGithub') OR EXISTS(
            SELECT FROM github_search_settings WHERE tenant_id=$1 AND credential_id IS NOT NULL
            AND revision=($5#>>'{PublicGithub,revision}')::bigint FOR SHARE))
        AND ($3::uuid IS NULL OR EXISTS(
            SELECT FROM plugin_sources WHERE tenant_id=$1 AND id=$3 AND revision=$4 FOR SHARE))
        AND ($6::uuid IS NULL OR EXISTS(SELECT FROM plugin_marketplace_instances
            WHERE tenant_id=$1 AND id=$6 AND revision=$7 AND enabled FOR SHARE))
        AND (SELECT count(*) FROM plugin_fetches WHERE tenant_id=$1 AND expires_at>now() AND result IS NULL AND error IS NULL)<8
        RETURNING id").bind(tenant).bind(actor).bind(source.map(|s|s.0)).bind(source.map(|s|s.1))
        .bind(request).bind(instance.map(|s|s.0)).bind(instance.map(|s|s.1)).bind(release_revision).fetch_optional(&mut *tx).await?;
    tx.commit().await?;
    Ok(id)
}

#[derive(sqlx::FromRow)]
pub struct Claim {
    pub release_revision: Option<i64>,
    pub instance_id: Option<Uuid>,
    pub instance_revision: Option<i64>,
    pub tenant_id: Uuid,
    pub id: Uuid,
    pub lease: Uuid,
    pub request: Value,
    pub source_id: Option<Uuid>,
    pub source_revision: Option<i64>,
}

pub async fn claim(pool: &PgPool) -> Result<Option<Claim>> {
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM plugin_fetches WHERE (tenant_id,id) IN
        (SELECT tenant_id,id FROM plugin_fetches WHERE expires_at<=now() ORDER BY expires_at LIMIT 16 FOR UPDATE SKIP LOCKED)")
        .execute(&mut *tx).await?;
    let tenant:Option<Uuid>=sqlx::query_scalar("SELECT t.id FROM tenants t JOIN plugin_fetches j ON t.id=j.tenant_id
        JOIN memberships m ON m.tenant_id=j.tenant_id AND m.user_id=j.actor_id AND m.role IN ('owner','admin')
        WHERE j.result IS NULL AND j.error IS NULL AND j.expires_at>now() AND (j.lease_until IS NULL OR j.lease_until<=now())
        AND (SELECT count(*) FROM plugin_fetches f WHERE f.tenant_id=t.id AND f.lease_until>now())<2
        ORDER BY j.created_at LIMIT 1 FOR NO KEY UPDATE OF t SKIP LOCKED").fetch_optional(&mut *tx).await?;
    let job = if let Some(tenant) = tenant {
        sqlx::query_as("UPDATE plugin_fetches SET validating=false,validation_log='{}',lease=gen_random_uuid(),lease_until=now()+interval '75 seconds'
            WHERE tenant_id=$1 AND id=(SELECT id FROM plugin_fetches f WHERE tenant_id=$1 AND result IS NULL
            AND EXISTS (SELECT FROM memberships m WHERE m.tenant_id=f.tenant_id AND m.user_id=f.actor_id AND m.role IN ('owner','admin'))
            AND error IS NULL AND expires_at>now() AND (lease_until IS NULL OR lease_until<=now())
            ORDER BY created_at LIMIT 1 FOR UPDATE SKIP LOCKED)
            AND (SELECT count(*) FROM plugin_fetches WHERE tenant_id=$1 AND lease_until>now())<2
            RETURNING tenant_id,id,lease,request,source_id,source_revision,instance_id,instance_revision,release_revision").bind(tenant).fetch_optional(&mut *tx).await?
    } else {
        None
    };
    tx.commit().await?;
    Ok(job)
}

/// Compilation may outlive a network fetch. Keep the short crash-recovery
/// window and never revive a claim that expired or changed hands.
pub async fn renew_validation(pool: &PgPool, claim: &Claim, log: &[String]) -> Result<bool> {
    let updated = sqlx::query(
        "UPDATE plugin_fetches SET validating=true,validation_log=$4,lease_until=now()+interval '75 seconds'
         WHERE tenant_id=$1 AND id=$2 AND lease=$3 AND lease_until>now() AND expires_at>now()",
    )
    .bind(claim.tenant_id)
    .bind(claim.id)
    .bind(claim.lease)
    .bind(log)
    .execute(pool)
    .await?;
    Ok(updated.rows_affected() == 1)
}

pub async fn finish(
    pool: &PgPool,
    c: &Claim,
    result: Option<Value>,
    bundle: Option<&[u8]>,
    error: Option<&str>,
) -> Result<bool> {
    let mut tx = pool.begin().await?;
    let mut failure = error;
    if bundle.is_some() {
        sqlx::query("SELECT id FROM tenants WHERE id=$1 FOR NO KEY UPDATE")
            .bind(c.tenant_id)
            .execute(&mut *tx)
            .await?;
        if sqlx::query_scalar::<_,i64>("SELECT count(*) FROM plugin_fetches WHERE tenant_id=$1 AND bundle IS NOT NULL AND expires_at>now()")
            .bind(c.tenant_id).fetch_one(&mut *tx).await?>=4{
            failure=Some("Four previews already staged. Install one or wait for expiry.");
        }
    }
    let changed=sqlx::query("UPDATE plugin_fetches j SET lease=NULL,lease_until=NULL,result=$4,bundle=$5,error=$6,
        expires_at=now()+interval '15 minutes' WHERE tenant_id=$1 AND id=$2 AND lease=$3 AND lease_until>now()
        AND expires_at>now() AND (source_id IS NULL OR EXISTS (SELECT FROM plugin_sources s
            WHERE s.tenant_id=j.tenant_id AND s.id=j.source_id AND s.revision=j.source_revision))
        AND (instance_id IS NULL OR EXISTS (SELECT FROM plugin_marketplace_instances i
            WHERE i.tenant_id=j.tenant_id AND i.id=j.instance_id AND i.revision=j.instance_revision AND i.enabled))")
        .bind(c.tenant_id).bind(c.id).bind(c.lease).bind(result.filter(|_|failure.is_none()))
        .bind(bundle.filter(|_|failure.is_none())).bind(failure).execute(&mut *tx).await?.rows_affected()>0;
    tx.commit().await?;
    Ok(changed)
}

#[derive(sqlx::FromRow)]
pub struct Job {
    pub forge_request: bool,
    pub browse_request: bool,
    pub release_revision: Option<i64>,
    pub github_revision: Option<i64>,
    pub instance_id: Option<Uuid>,
    pub instance_revision: Option<i64>,
    pub validation_log: Vec<String>,
    pub running: bool,
    pub validating: bool,
    pub result: Option<Value>,
    pub error: Option<String>,
    pub source_id: Option<Uuid>,
    pub source_revision: Option<i64>,
    pub expires_at: chrono::DateTime<chrono::Utc>,
}

pub async fn job(pool: &PgPool, tenant: Uuid, actor: Uuid, id: Uuid) -> Result<Option<Job>> {
    Ok(sqlx::query_as(
        "SELECT (request#>>'{PublicGithub,revision}')::bigint AS github_revision,
                source_id IS NULL AND NOT (request ? 'Test') AS forge_request,
                (coalesce((request#>>'{PublicGithub,browse}')::boolean,false) OR request ? 'Browse') AS browse_request,
                CASE WHEN source_id IS NULL AND instance_id IS NULL AND (request ? 'Github' OR request ? 'Preview')
                     THEN coalesce(release_revision,0) ELSE release_revision END AS release_revision,
                result,error,expires_at,source_id,source_revision,instance_id,instance_revision,validation_log,
                coalesce(lease_until>now(),false) AS running,validating FROM plugin_fetches
        WHERE tenant_id=$1 AND actor_id=$2 AND id=$3 AND expires_at>now()",
    )
    .bind(tenant)
    .bind(actor)
    .bind(id)
    .fetch_optional(pool)
    .await?)
}

pub async fn staged(
    pool: &PgPool,
    tenant: Uuid,
    actor: Uuid,
    id: Uuid,
) -> Result<Option<(Value, Vec<u8>)>> {
    Ok(sqlx::query_as(
        "SELECT result,bundle FROM plugin_fetches WHERE tenant_id=$1 AND actor_id=$2
        AND id=$3 AND expires_at>now() AND bundle IS NOT NULL",
    )
    .bind(tenant)
    .bind(actor)
    .bind(id)
    .fetch_optional(pool)
    .await?)
}

pub async fn consume(
    db: &mut PgConnection,
    tenant: Uuid,
    actor: Uuid,
    id: Uuid,
    result: &Value,
    hash: &[u8],
    curated_enabled: bool,
) -> Result<bool> {
    // Same lock order as credential rotation: source before preview.
    sqlx::query("SELECT s.tenant_id FROM github_search_settings s JOIN plugin_fetches j ON s.tenant_id=j.tenant_id
        WHERE j.tenant_id=$1 AND j.id=$2 AND j.actor_id=$3 AND j.instance_id IS NULL AND j.source_id IS NULL FOR SHARE OF s")
        .bind(tenant).bind(id).bind(actor).execute(&mut *db).await?;
    sqlx::query("SELECT s.id FROM plugin_marketplace_instances s JOIN plugin_fetches j ON s.tenant_id=j.tenant_id AND s.id=j.instance_id
        WHERE j.tenant_id=$1 AND j.id=$2 AND j.actor_id=$3 FOR SHARE OF s")
        .bind(tenant).bind(id).bind(actor).execute(&mut *db).await?;
    sqlx::query("SELECT s.id FROM plugin_sources s JOIN plugin_fetches j ON s.tenant_id=j.tenant_id AND s.id=j.source_id
        WHERE j.tenant_id=$1 AND j.id=$2 AND j.actor_id=$3 FOR SHARE OF s")
        .bind(tenant).bind(id).bind(actor).execute(&mut *db).await?;
    // A Git or named forge credential can also be edited in place without
    // changing the registration. Lock its current revision through commit.
    Ok(sqlx::query("DELETE FROM plugin_fetches j WHERE tenant_id=$1 AND actor_id=$2 AND id=$3
        AND result=$4 AND sha256(bundle)=$5 AND expires_at>clock_timestamp()
        AND EXISTS (SELECT FROM memberships m WHERE m.tenant_id=j.tenant_id AND m.user_id=j.actor_id
                    AND m.role IN ('owner','admin') FOR SHARE)
        AND (result->>'source') IS NOT DISTINCT FROM source_id::text
        AND (result#>>'{instance,id}') IS NOT DISTINCT FROM instance_id::text
        AND (source_id IS NOT NULL OR instance_id IS NOT NULL OR result->>'transport'='github')
        AND (instance_id IS NOT NULL OR source_id IS NOT NULL OR
             coalesce(release_revision,0)=coalesce((SELECT s.release_revision FROM github_search_settings s WHERE s.tenant_id=j.tenant_id),0))
        AND (request->'Preview'=result->'release' OR ($6 AND request ? 'Curated'
            AND request#>>'{Curated,sha256}'=result->>'bundle'
            AND request#>>'{Curated,tag}'=result#>>'{release,tag}'
            AND request#>>'{Curated,package}'=result#>>'{release,package}'
            AND request#>>'{Curated,repository}'=result#>>'{release,repository}'
            AND request#>>'{Curated,id}'=result#>>'{release,repository_id}'))
        AND (instance_id IS NULL OR EXISTS (SELECT FROM plugin_marketplace_instances i
            WHERE i.tenant_id=j.tenant_id AND i.id=j.instance_id AND i.revision=j.instance_revision AND i.enabled
              AND (i.credential_id IS NULL OR EXISTS (SELECT FROM credentials c WHERE c.tenant_id=j.tenant_id
                   AND c.id=i.credential_id AND c.updated_at<=j.created_at FOR SHARE))
              AND i.provider=j.result->>'transport' AND i.base_url=j.result#>>'{instance,base_url}'))
        AND (source_id IS NULL OR EXISTS (
          SELECT FROM plugin_sources s WHERE s.tenant_id=j.tenant_id AND s.id=j.source_id AND s.revision=j.source_revision
              AND (s.credential_id IS NULL OR EXISTS (SELECT FROM credentials c WHERE c.tenant_id=j.tenant_id
                   AND c.id=s.credential_id AND c.updated_at<=j.created_at FOR SHARE))
              AND j.result->>'transport'='git' AND s.package=j.result#>>'{release,package}'
              AND s.repository=j.result#>>'{release,repository}'))")
        .bind(tenant).bind(actor).bind(id).bind(result).bind(hash).bind(curated_enabled).execute(db).await?.rows_affected()>0)
}
