//! Mutable development builds are deliberately separate from package pins.
use crate::{
    PgPool, Result, Uuid,
    plugins::{self, Upload, Version},
};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::collections::BTreeMap;
use wormation_triggers::callback::Declaration;

#[derive(sqlx::FromRow)]
pub struct Link {
    pub root: String,
    pub installation: Uuid,
    pub package: String,
    pub path: String,
    pub component_path: String,
    pub extra_hosts: Vec<String>,
    pub approved_hosts: Vec<String>,
    pub digest: Vec<u8>,
    pub manifest: Value,
    pub last_built_at: DateTime<Utc>,
    pub last_checked_at: DateTime<Utc>,
    pub last_error: Option<String>,
    pub failed_digest: Option<Vec<u8>>,
    pub revision: Uuid,
    /// Reviewed canonical policy of a protocol 0.3 link; `None` for 0.2.
    pub approved_policy: Option<Value>,
    pub pending_digest: Option<Vec<u8>>,
    pub pending_changes: Vec<String>,
    pub pending_token: Option<String>,
    pub pending_declined: bool,
}

impl Link {
    pub fn protocol(&self) -> Option<&str> {
        self.manifest.get("protocol").and_then(Value::as_str)
    }
}

/// A rebuild outside the reviewed policy, kept until confirmed or declined.
pub struct Pending<'a> {
    pub digest: &'a [u8],
    pub policy: &'a Value,
    pub changes: &'a [String],
    pub token: &'a str,
}

pub async fn configure(pool: &PgPool, enabled: bool) -> Result<()> {
    sqlx::query("UPDATE plugin_dev_settings SET enabled=$1 WHERE enabled IS DISTINCT FROM $1")
        .bind(enabled)
        .execute(pool)
        .await?;
    Ok(())
}

/// Whether the server opted in to development links.
pub async fn enabled(pool: &PgPool) -> Result<bool> {
    Ok(
        sqlx::query_scalar("SELECT coalesce(bool_or(enabled), false) FROM plugin_dev_settings")
            .fetch_one(pool)
            .await?,
    )
}

pub async fn list(pool: &PgPool, tenant: Uuid) -> Result<Vec<Link>> {
    Ok(sqlx::query_as("SELECT installation,package,root,path,component_path,extra_hosts,approved_hosts,digest,manifest,
        last_built_at,last_checked_at,last_error,failed_digest,revision,approved_policy,pending_digest,pending_changes,
        pending_token,pending_declined FROM plugin_dev_links WHERE tenant_id=$1 ORDER BY package")
        .bind(tenant).fetch_all(pool).await?)
}

pub async fn revisions(pool: &PgPool, tenant: Uuid) -> Result<Vec<(String, String)>> {
    Ok(sqlx::query_as(
        "SELECT package,encode(digest,'hex') || ':' || extract(epoch from last_built_at)::text
        FROM enabled_dev_plugins WHERE tenant_id=$1",
    )
    .bind(tenant)
    .fetch_all(pool)
    .await?)
}

pub async fn runtime_versions(pool: &PgPool, tenant: Uuid) -> Result<Vec<Version>> {
    let mut versions = plugins::list(pool, tenant).await?;
    versions.extend(sqlx::query_as::<_,Version>("SELECT installation,NULL::text signer,package,'dev'::text version,digest,kinds,
        ARRAY(SELECT jsonb_array_elements_text(manifest->'hosts')) requested_hosts,approved_hosts,
        allow_credential requests_credential,allow_credential,true enabled,NULL::jsonb provenance,credential_recipes,
        approved_types,coalesce((manifest->>'tenant_hosts')::boolean,false) tenant_hosts,hosts_from_credentials,
        coalesce(manifest->>'icon','') icon,icons,
        CASE WHEN approved_policy IS NULL THEN NULL ELSE revision END dev_revision,approved_policy dev_policy
        FROM enabled_dev_plugins WHERE tenant_id=$1")
        .bind(tenant).fetch_all(pool).await?);
    Ok(versions)
}

pub async fn component(
    pool: &PgPool,
    tenant: Uuid,
    id: Uuid,
    digest: &[u8],
) -> Result<Option<Vec<u8>>> {
    Ok(sqlx::query_scalar("SELECT component FROM enabled_dev_plugins WHERE tenant_id=$1 AND installation=$2 AND digest=$3")
        .bind(tenant).bind(id).bind(digest).fetch_optional(pool).await?)
}

pub async fn unlink(pool: &PgPool, tenant: Uuid, package: &str) -> Result<bool> {
    Ok(
        sqlx::query("DELETE FROM plugin_dev_links WHERE tenant_id=$1 AND package=$2")
            .bind(tenant)
            .bind(package)
            .execute(pool)
            .await?
            .rows_affected()
            == 1,
    )
}

pub async fn checked(
    pool: &PgPool,
    tenant: Uuid,
    link: &Link,
    error: Option<&str>,
    digest: Option<&[u8]>,
) -> Result<()> {
    // A failed candidate supersedes any change awaiting review.
    sqlx::query("UPDATE plugin_dev_links SET last_checked_at=clock_timestamp(),last_error=$4,failed_digest=$5,
            pending_digest=CASE WHEN $4::text IS NULL THEN pending_digest END,
            pending_policy=CASE WHEN $4::text IS NULL THEN pending_policy END,
            pending_changes=CASE WHEN $4::text IS NULL THEN pending_changes ELSE '{}' END,
            pending_token=CASE WHEN $4::text IS NULL THEN pending_token END,
            pending_declined=$4::text IS NULL AND pending_declined
        WHERE tenant_id=$1 AND installation=$2 AND last_checked_at=$3")
        .bind(tenant).bind(link.installation).bind(link.last_checked_at).bind(error).bind(digest).execute(pool).await?;
    Ok(())
}

pub struct Build<'a> {
    pub upload: Upload<'a>,
    pub manifest: Value,
    pub root: &'a str,
    pub path: &'a str,
    pub component_path: &'a str,
    pub extra_hosts: &'a [String],
    pub actor: Option<Uuid>,
    /// Canonical reviewed policy for protocol 0.3 links.
    pub policy: Option<&'a Value>,
    /// Approving a pending change must still match the reviewed revision.
    pub revision: Option<Uuid>,
    /// Callback triggers by `devlink.` node type.
    pub callback_triggers: BTreeMap<String, Declaration>,
}

/// Serialize creates per tenant; fence reloads against unlink/relink and
/// concurrent compiles without holding a connection during compilation.
pub async fn publish(
    pool: &PgPool,
    tenant: Uuid,
    b: Build<'_>,
    previous: Option<&Link>,
) -> Result<bool> {
    let mut tx = pool.begin().await?;
    let u = b.upload;
    let types = u.recipes.keys().collect::<Vec<_>>();
    if previous.is_none() {
        sqlx::query("SELECT id FROM tenants WHERE id=$1 FOR NO KEY UPDATE")
            .bind(tenant)
            .fetch_one(&mut *tx)
            .await?;
    }
    let result=sqlx::query(
        "INSERT INTO plugin_dev_links(tenant_id,package,root,path,component_path,manifest,digest,component,kinds,
            approved_hosts,extra_hosts,credential_recipes,approved_types,allow_credential,icons,created_by,
            approved_policy,approved_by,callback_triggers)
         SELECT $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$19,
            CASE WHEN $19::jsonb IS NULL THEN NULL ELSE $16 END,$21
         WHERE $17::uuid IS NULL
            OR EXISTS(SELECT FROM plugin_dev_links WHERE tenant_id=$1 AND installation=$17 AND last_checked_at=$18
                AND ($20::uuid IS NULL OR revision=$20) FOR UPDATE)
         ON CONFLICT(tenant_id,package) DO UPDATE SET manifest=excluded.manifest,
            digest=excluded.digest,component=excluded.component,kinds=excluded.kinds,approved_hosts=excluded.approved_hosts,
            extra_hosts=excluded.extra_hosts,credential_recipes=excluded.credential_recipes,approved_types=excluded.approved_types,
            allow_credential=excluded.allow_credential,icons=excluded.icons,last_built_at=clock_timestamp(),
            last_checked_at=clock_timestamp(),last_error=NULL,failed_digest=NULL,revision=gen_random_uuid(),
            approved_policy=excluded.approved_policy,callback_triggers=excluded.callback_triggers,
            approved_by=CASE WHEN plugin_dev_links.approved_policy IS NOT DISTINCT FROM excluded.approved_policy
                THEN plugin_dev_links.approved_by ELSE $16 END,
            pending_digest=NULL,pending_policy=NULL,pending_changes='{}',pending_token=NULL,pending_declined=false
         WHERE plugin_dev_links.installation=$17 AND plugin_dev_links.last_checked_at=$18
            AND ($20::uuid IS NULL OR plugin_dev_links.revision=$20)")
        .bind(tenant).bind(u.package).bind(b.root).bind(b.path).bind(b.component_path).bind(b.manifest)
        .bind(u.digest).bind(u.component).bind(u.kinds).bind(u.hosts).bind(b.extra_hosts)
        .bind(sqlx::types::Json(&u.recipes)).bind(types).bind(u.credential).bind(u.icons).bind(b.actor)
        .bind(previous.map(|l|l.installation)).bind(previous.map(|l|l.last_checked_at))
        .bind(b.policy).bind(b.revision)
        .bind((!b.callback_triggers.is_empty()).then_some(sqlx::types::Json(&b.callback_triggers)))
        .execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(result.rows_affected() == 1)
}

/// Record a rebuild that needs review. Repeated checks of the same files
/// keep a decline, so the poller does not offer it again.
pub async fn pending(
    pool: &PgPool,
    tenant: Uuid,
    link: &Link,
    pending: Pending<'_>,
) -> Result<bool> {
    Ok(sqlx::query(
        "UPDATE plugin_dev_links SET last_checked_at=clock_timestamp(),last_error=NULL,failed_digest=NULL,
            pending_digest=$5,pending_policy=$6,pending_changes=$7,pending_token=$8,
            pending_declined=pending_declined AND pending_token IS NOT DISTINCT FROM $8
         WHERE tenant_id=$1 AND installation=$2 AND last_checked_at=$3 AND revision=$4",
    )
    .bind(tenant)
    .bind(link.installation)
    .bind(link.last_checked_at)
    .bind(link.revision)
    .bind(pending.digest)
    .bind(pending.policy)
    .bind(pending.changes)
    .bind(pending.token)
    .execute(pool)
    .await?
    .rows_affected()
        == 1)
}

/// The files match the active build again. Clear stale errors and reviews
/// without rotating the revision, so admitted runs keep their build.
pub async fn settled(pool: &PgPool, tenant: Uuid, link: &Link) -> Result<bool> {
    Ok(sqlx::query(
        "UPDATE plugin_dev_links SET last_checked_at=clock_timestamp(),last_error=NULL,failed_digest=NULL,
            pending_digest=NULL,pending_policy=NULL,pending_changes='{}',pending_token=NULL,pending_declined=false
         WHERE tenant_id=$1 AND installation=$2 AND last_checked_at=$3 AND revision=$4",
    )
    .bind(tenant)
    .bind(link.installation)
    .bind(link.last_checked_at)
    .bind(link.revision)
    .execute(pool)
    .await?
    .rows_affected()
        == 1)
}

/// Keep the active build. The same files are not offered again.
pub async fn decline(pool: &PgPool, tenant: Uuid, package: &str, token: &str) -> Result<bool> {
    Ok(sqlx::query(
        "UPDATE plugin_dev_links SET pending_declined=true,last_checked_at=clock_timestamp()
         WHERE tenant_id=$1 AND package=$2 AND pending_token=$3",
    )
    .bind(tenant)
    .bind(package)
    .bind(token)
    .execute(pool)
    .await?
    .rows_affected()
        == 1)
}

/// Result of the execution-time authority check for a development build.
#[derive(Debug, PartialEq, Eq)]
pub enum Authority {
    Active,
    /// The worker lost its claim or the run was cancelled.
    Claim,
    /// The link was unlinked, rebuilt, disabled or differs from the run binding.
    Changed,
}

/// Verify the live claim, the link revision and the run's admission binding.
pub async fn authority(
    pool: &PgPool,
    tenant: Uuid,
    installation: Uuid,
    revision: Uuid,
    digest: &[u8],
    claim: crate::queue::Claim,
    kind: &str,
) -> Result<Authority> {
    let row: Option<(bool, bool)> = sqlx::query_as(
        "SELECT r.attempts=$5 AND r.status='running' AND NOT r.cancel_requested,
            EXISTS(SELECT FROM plugin_dev_links d JOIN plugin_dev_settings s ON s.enabled
                WHERE d.tenant_id=$1 AND d.installation=$2 AND d.revision=$3 AND d.digest=$4
                  AND d.approved_policy IS NOT NULL AND $7=ANY(d.kinds)
                  AND r.dev_builds->($2::text)->>'revision'=$3::text
                  AND r.dev_builds->($2::text)->>'digest'=encode($4,'hex')
                  AND EXISTS(SELECT FROM plugin_protocol_epoch))
         FROM runs r WHERE r.tenant_id=$1 AND r.id=$6",
    )
    .bind(tenant)
    .bind(installation)
    .bind(revision)
    .bind(digest)
    .bind(claim.attempt)
    .bind(claim.id)
    .bind(kind)
    .fetch_optional(pool)
    .await?;
    Ok(match row {
        Some((true, true)) => Authority::Active,
        Some((true, false)) => Authority::Changed,
        _ => Authority::Claim,
    })
}

/// Approved hosts and tenant private ranges, if the exact revision and the
/// selected credential are still authorized for this link.
pub async fn for_request(
    pool: &PgPool,
    tenant: Uuid,
    installation: Uuid,
    revision: Uuid,
    credential: Option<Uuid>,
    recipe: Option<&str>,
) -> Result<Option<(Vec<String>, Vec<String>)>> {
    Ok(sqlx::query_as(
        "SELECT approved_hosts, ARRAY(SELECT cidr FROM tenant_network_allowlist
            WHERE tenant_id=$1 AND enabled)
         FROM enabled_dev_plugins WHERE tenant_id=$1 AND installation=$2 AND revision=$3
         AND approved_policy IS NOT NULL
         AND ($4::uuid IS NULL
             OR ($5::text IS NULL AND allow_credential
                 AND EXISTS (SELECT FROM credentials WHERE tenant_id=$1 AND id=$4 AND type NOT LIKE 'plugin:%'))
             OR ($5=ANY(approved_types) AND EXISTS (SELECT FROM active_plugin_credentials
                 WHERE tenant_id=$1 AND id=$4 AND recipe=$5 AND installation=$2)))",
    )
    .bind(tenant)
    .bind(installation)
    .bind(revision)
    .bind(credential)
    .bind(recipe)
    .fetch_optional(pool)
    .await?)
}

/// Whether a credential type belongs to a reviewed protocol 0.3 link.
pub async fn reviewed_type(pool: &PgPool, tenant: Uuid, kind: &str) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM enabled_dev_plugins WHERE tenant_id=$1 AND $2=ANY(approved_types)
            AND approved_policy IS NOT NULL)",
    )
    .bind(tenant)
    .bind(kind)
    .fetch_one(pool)
    .await?)
}

/// Hold the election lock on a dedicated, unpooled session. Dropping it
/// releases leadership, even on cancellation. Never reserve a pool slot
/// or hold a transaction open across Wasmtime compilation.
pub async fn elect_poller(pool: &PgPool) -> Result<Option<sqlx::PgConnection>> {
    use sqlx::Connection;
    let mut session = sqlx::PgConnection::connect_with(&pool.connect_options()).await?;
    let leader: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock(178,1)")
        .fetch_one(&mut session)
        .await?;
    Ok(leader.then_some(session))
}

pub async fn poll_tenants(session: &mut sqlx::PgConnection) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar("SELECT id FROM tenants WHERE EXISTS (SELECT FROM plugin_dev_links WHERE tenant_id=tenants.id)")
        .fetch_all(session).await?)
}
