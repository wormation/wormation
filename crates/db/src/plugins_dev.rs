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
    pub approved_types: Vec<String>,
    pub digest: Vec<u8>,
    pub manifest: Value,
    pub kinds: Vec<String>,
    pub last_built_at: DateTime<Utc>,
    pub last_checked_at: DateTime<Utc>,
    pub last_error: Option<String>,
    pub failed_digest: Option<Vec<u8>>,
    pub revision: Uuid,
    /// Reviewed canonical policy of a protocol 0.3 link; `None` for 0.2.
    pub approved_policy: Option<Value>,
    /// Validated glyph trees by icon name.
    pub icons: Value,
}

impl Link {
    /// Package icon: a built-in icon name or `plugin:<name>`; empty if unset.
    pub fn icon(&self) -> &str {
        self.manifest
            .get("icon")
            .and_then(Value::as_str)
            .unwrap_or_default()
    }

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
    Ok(sqlx::query_as("SELECT installation,package,root,path,component_path,extra_hosts,approved_hosts,approved_types,digest,manifest,kinds,
        last_built_at,last_checked_at,last_error,failed_digest,revision,approved_policy,icons FROM plugin_dev_links WHERE tenant_id=$1 ORDER BY package")
        .bind(tenant).fetch_all(pool).await?)
}

pub async fn revisions(pool: &PgPool, tenant: Uuid) -> Result<Vec<(String, String)>> {
    Ok(sqlx::query_as(
        "SELECT package,encode(digest,'hex') || ':' || extract(epoch from last_built_at)::text
        FROM enabled_dev_plugins WHERE tenant_id=$1 AND cardinality(kinds)>0",
    )
    .bind(tenant)
    .fetch_all(pool)
    .await?)
}

/// A dev link that now owns its type can retain an earlier provider ID.
/// Decide by the current declaration, never by the recipe ID prefix.
pub async fn saved_only_types(pool: &PgPool, tenant: Uuid) -> Result<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT jsonb_object_keys(credential_recipes) FROM plugin_versions
         WHERE tenant_id=$1 AND provider_pin LIKE 'google@%'
         UNION
         (SELECT jsonb_object_keys(credential_recipes) FROM enabled_dev_plugins
          WHERE tenant_id=$1 AND ((package='google' AND cardinality(kinds)=0)
              OR manifest->>'requires_provider' LIKE 'google@%')
          EXCEPT
          SELECT jsonb_object_keys(credential_recipes) FROM enabled_dev_plugins
          WHERE tenant_id=$1 AND cardinality(kinds)>0 AND manifest->>'requires_provider' IS NULL)",
    )
    .bind(tenant)
    .fetch_all(pool)
    .await?)
}

pub async fn runtime_versions(pool: &PgPool, tenant: Uuid) -> Result<Vec<Version>> {
    let mut versions = plugins::list(pool, tenant).await?;
    versions.extend(sqlx::query_as::<_,Version>("SELECT installation,NULL::text signer,package,'dev'::text version,digest,kinds,
        ARRAY(SELECT jsonb_array_elements_text(coalesce(manifest->'consumer_hosts',manifest->'hosts'))) requested_hosts,approved_hosts,
        allow_credential requests_credential,allow_credential,true enabled,NULL::jsonb provenance,credential_recipes,
        manifest->>'requires_provider' provider_pin,
        approved_types,(SELECT operation_grants FROM plugin_access a
            WHERE a.tenant_id=$1 AND a.installation=enabled_dev_plugins.installation) operation_grants,
        coalesce((manifest->>'tenant_hosts')::boolean,false) tenant_hosts,hosts_from_credentials,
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
    sqlx::query("UPDATE plugin_dev_links SET last_checked_at=clock_timestamp(),last_error=$4,failed_digest=$5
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
    /// Access of this protocol 0.3 build. It grants the operations.
    pub policy: Option<&'a Value>,
    /// Callback triggers by `devlink.` node type.
    pub callback_triggers: BTreeMap<String, Declaration>,
    pub lookups: serde_json::Value,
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
            approved_policy,approved_by,callback_triggers,lookups)
         SELECT $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$19,
            CASE WHEN $19::jsonb IS NULL THEN NULL ELSE $16 END,$20,$21
         WHERE $17::uuid IS NULL
            OR EXISTS(SELECT FROM plugin_dev_links WHERE tenant_id=$1 AND installation=$17 AND last_checked_at=$18 FOR UPDATE)
         ON CONFLICT(tenant_id,package) DO UPDATE SET manifest=excluded.manifest,
            digest=excluded.digest,component=excluded.component,kinds=excluded.kinds,approved_hosts=excluded.approved_hosts,
            extra_hosts=excluded.extra_hosts,credential_recipes=excluded.credential_recipes,approved_types=excluded.approved_types,
            allow_credential=excluded.allow_credential,icons=excluded.icons,last_built_at=clock_timestamp(),
            last_checked_at=clock_timestamp(),last_error=NULL,failed_digest=NULL,revision=gen_random_uuid(),
            approved_policy=excluded.approved_policy,callback_triggers=excluded.callback_triggers,
            lookups=excluded.lookups,
            approved_by=CASE WHEN plugin_dev_links.approved_policy IS NOT DISTINCT FROM excluded.approved_policy
                THEN plugin_dev_links.approved_by ELSE $16 END,
            pending_digest=NULL,pending_policy=NULL,pending_changes='{}',pending_token=NULL,pending_declined=false
         WHERE plugin_dev_links.installation=$17 AND plugin_dev_links.last_checked_at=$18")
        .bind(tenant).bind(u.package).bind(b.root).bind(b.path).bind(b.component_path).bind(b.manifest)
        .bind(u.digest).bind(u.component).bind(u.kinds).bind(u.hosts).bind(b.extra_hosts)
        .bind(sqlx::types::Json(&u.recipes)).bind(types).bind(u.credential).bind(u.icons).bind(b.actor)
        .bind(previous.map(|l|l.installation)).bind(previous.map(|l|l.last_checked_at))
        .bind(b.policy)
        .bind((!b.callback_triggers.is_empty()).then_some(sqlx::types::Json(&b.callback_triggers)))
        .bind(b.lookups)
        .execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(result.rows_affected() == 1)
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

/// Result of the execution-time authority check for a development build.
#[derive(Debug, PartialEq, Eq)]
pub enum Authority {
    Active,
    /// The worker lost its claim or the run was cancelled.
    Claim,
    /// The link was unlinked, rebuilt, disabled or differs from the run binding.
    Changed,
    /// The reviewed policy does not include the operation for this kind.
    Denied,
}

/// Verify the live claim, the link revision and the run's admission binding.
/// The policy approved for that revision grants the named operation.
pub async fn authority<'e>(
    pool: impl sqlx::PgExecutor<'e>,
    tenant: Uuid,
    installation: Uuid,
    (revision, digest): (Uuid, &[u8]),
    claim: crate::queue::Claim,
    kind: &str,
    operation: Option<&str>,
) -> Result<Authority> {
    let row: Option<(bool, bool, bool)> = sqlx::query_as(
        "SELECT r.attempts=$5 AND r.status='running' AND NOT r.cancel_requested,
            EXISTS(SELECT FROM plugin_dev_links d JOIN plugin_dev_settings s ON s.enabled
                WHERE d.tenant_id=$1 AND d.installation=$2 AND d.revision=$3 AND d.digest=$4
                  AND d.approved_policy IS NOT NULL AND $7=ANY(d.kinds)
                  AND r.dev_builds->($2::text)->>'revision'=$3::text
                  AND r.dev_builds->($2::text)->>'digest'=encode($4,'hex')
                  AND EXISTS(SELECT FROM plugin_protocol_epoch)),
            $8::text IS NULL OR EXISTS(SELECT FROM plugin_dev_links d,
                LATERAL (SELECT d.approved_policy->'kinds'
                    ->substr($7,length('devlink.' || d.package || '.')+1)->'requires' ops) p
                WHERE d.tenant_id=$1 AND d.installation=$2 AND p.ops ? $8
                  AND ($8 NOT IN ('binary-upload-form-data','binary-upload-raw') OR p.ops ? 'binary-upload'))
         FROM runs r WHERE r.tenant_id=$1 AND r.id=$6",
    )
    .bind(tenant)
    .bind(installation)
    .bind(revision)
    .bind(digest)
    .bind(claim.attempt)
    .bind(claim.id)
    .bind(kind)
    .bind(operation)
    .fetch_optional(pool)
    .await?;
    Ok(match row {
        Some((true, true, true)) => Authority::Active,
        Some((true, true, false)) => Authority::Denied,
        Some((true, false, _)) => Authority::Changed,
        _ => Authority::Claim,
    })
}

/// Keep the link, the opt-in and the run unchanged until the caller's
/// transaction ends. Check `authority` afterwards in the same transaction.
pub async fn hold(
    tx: &mut sqlx::PgConnection,
    tenant: Uuid,
    installation: Uuid,
    run: Uuid,
) -> Result<()> {
    sqlx::query(
        "SELECT FROM plugin_dev_links d, plugin_dev_settings s, runs r
         WHERE d.tenant_id=$1 AND d.installation=$2 AND r.tenant_id=$1 AND r.id=$3
         FOR SHARE OF r,d,s",
    )
    .bind(tenant)
    .bind(installation)
    .bind(run)
    .execute(tx)
    .await?;
    Ok(())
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
    alternative_kind: Option<&str>,
) -> Result<Option<(Vec<String>, Vec<String>)>> {
    Ok(sqlx::query_as(
        "SELECT approved_hosts, ARRAY(SELECT cidr FROM tenant_network_allowlist
            WHERE tenant_id=$1 AND enabled)
         FROM enabled_dev_plugins WHERE tenant_id=$1 AND installation=$2 AND revision=$3
         AND approved_policy IS NOT NULL
         AND ($4::uuid IS NULL
             OR ($5::text IS NULL AND (CASE WHEN $6::text IS NULL THEN allow_credential
                 ELSE $6=ANY(kinds) AND approved_policy->'kinds'
                    ->substr($6,length('devlink.' || package || '.')+1)->'requires' ? 'http-alternative' END)
                 AND EXISTS (SELECT FROM credentials WHERE tenant_id=$1 AND id=$4 AND type NOT LIKE 'plugin:%'))
             OR ($5=ANY(approved_types) AND EXISTS (SELECT FROM active_plugin_credentials
                 WHERE tenant_id=$1 AND id=$4 AND recipe=$5 AND installation=$2)))",
    )
    .bind(tenant)
    .bind(installation)
    .bind(revision)
    .bind(credential)
    .bind(recipe)
    .bind(alternative_kind)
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
