use chrono::{DateTime, Utc};

use crate::{PgPool, Result, Uuid};

const ONLINE_SECONDS: i32 = 30;

pub const PLUGIN_CREDENTIALS: &str = "host:plugin-credentials-v1";
pub const PLUGIN_REUSE: &str = "host:plugin-credential-reuse-v1";
/// Links that rely on a reviewed OAuth route change (plan 507).
pub const PLUGIN_ROUTE_REUSE: &str = "host:plugin-route-reuse-v1";
pub const PLUGIN_CHOICES: &str = "host:plugin-declared-choices-v1";
pub const A1_HEADER_CHOICES: &str = "host:plugin-a1-header-choices-v1";
pub const SCOPED_CHOICES: &str = "host:plugin-scoped-choices-v1";
pub const FOUR_PARENT_CHOICES: &str = "host:plugin-four-parent-choices-v1";
pub const PUBLIC_CHOICES: &str = "host:plugin-public-choices-v1";
/// OAuth token requests below a credential's Service URL (plan 456).
pub const CONNECTION_TOKEN: &str = "host:plugin-connection-token-v1";
/// OAuth 1.0a request signing for plugin credentials (plan 483).
pub const OAUTH1_SIGNING: &str = "host:plugin-oauth1-v1";
/// Lookup declarations shared by several connection types (plan 483).
pub const SHARED_CHOICES: &str = "host:plugin-shared-choices-v1";
pub const OAUTH_PERMISSIONS: &str = "host:plugin-oauth-permissions-v4";
/// Selectable OAuth scopes and per-path picker access (plan 486).
pub const OAUTH_LOOKUP_PATHS: &str = "host:plugin-oauth-permissions-v5";
pub const PROTECTED_HTTP: &str = "host:protected-http-v1";
pub const PROTECTED_FORGEJO: &str = "host:protected-forgejo-v2";
pub const FORGEJO_SIGNING: &str = "host:forgejo-signing-v1";

// Report both states explicitly: older workers advertise neither.
pub fn http_private_network_policy(allow: bool) -> &'static str {
    if allow {
        "host:http-private-networks:allow"
    } else {
        "host:http-private-networks:deny"
    }
}

/// Both dispatch backends may assign a run to any live worker.
pub async fn supports_plugin_credentials(pool: &PgPool) -> Result<bool> {
    supports(pool, PLUGIN_CREDENTIALS).await
}

/// Check the whole insertion catalog against one snapshot of the live fleet.
pub async fn supported_capabilities(pool: &PgPool, capabilities: &[String]) -> Result<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT capability FROM unnest($1::text[]) AS requested(capability)
         CROSS JOIN worker_registrations w
         WHERE NOT w.stopped AND w.last_seen_at >= now() - make_interval(secs=>$2)
         GROUP BY capability HAVING bool_and(coalesce(capability = ANY(w.node_capabilities), false))",
    ).bind(capabilities).bind(ONLINE_SECONDS).fetch_all(pool).await?)
}

pub async fn supports(pool: impl sqlx::PgExecutor<'_>, capability: &str) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT coalesce(bool_and(coalesce($1 = ANY(node_capabilities), false)), false)
         FROM worker_registrations WHERE NOT stopped AND last_seen_at >= now() - make_interval(secs=>$2)"
    ).bind(capability).bind(ONLINE_SECONDS).fetch_one(pool).await?)
}

#[derive(sqlx::FromRow)]
pub struct BackendStatus {
    pub queue_backend: String,
    pub event_bus: String,
    pub execution_store: String,
    pub depth: i64,
    pub pending: i64,
    pub mismatched: i64,
}

pub async fn backend_status(pool: &PgPool) -> Result<BackendStatus> {
    Ok(sqlx::query_as(
        "SELECT split_part(queue_backend,':',1) AS queue_backend,
                split_part(event_bus,':',1) AS event_bus, execution_store,
                (SELECT count(*) FROM dispatchable_runs) AS depth,
                (SELECT count(*) FROM run_dispatch_outbox) AS pending,
                (SELECT count(*) FROM worker_registrations w
                  WHERE NOT stopped AND last_seen_at>=now()-make_interval(secs=>$1)
                    AND (w.queue_backend<>c.queue_backend OR w.execution_store<>c.execution_store)) AS mismatched
           FROM queue_runtime_config c")
        .bind(ONLINE_SECONDS).fetch_one(pool).await?)
}

#[derive(sqlx::FromRow)]
pub struct Registration {
    pub plugin_protocols: Vec<String>,
    pub http_allow_private_networks: Option<bool>,
    pub pause_supported: bool,
    pub individually_paused: bool,
    pub outstanding_claims: i32,
    pub report_stale: bool,
    pub instance_id: Uuid,
    pub worker_id: String,
    pub version: String,
    pub build_commit: Option<String>,
    pub last_seen_at: DateTime<Utc>,
    pub online: bool,
    /// None means an older worker; an empty ID means the worker loaded no key.
    pub credential_key_id: Option<String>,
    pub queue_backend: Option<String>,
    pub execution_store: Option<String>,
}

#[derive(Debug, PartialEq, Eq, sqlx::FromRow)]
pub struct OnlineCredentialKeys {
    pub online_workers: i64,
    pub missing: i64,
    pub mismatched: i64,
    pub unreported: i64,
}

/// Upsert so a worker can register again after a temporary database outage.
pub async fn heartbeat(
    pool: &PgPool,
    instance_id: Uuid,
    worker_id: &str,
    version: &str,
    build_commit: Option<&str>,
    credential_key_id: &str,
    backends: Option<(&str, &str)>,
) -> Result<()> {
    report(
        pool,
        Report {
            instance_id,
            worker_id,
            version,
            build_commit,
            credential_key_id,
            backends,
            claims: None,
        },
    )
    .await
}

pub struct Report<'a> {
    pub instance_id: Uuid,
    pub worker_id: &'a str,
    pub version: &'a str,
    pub build_commit: Option<&'a str>,
    pub credential_key_id: &'a str,
    pub backends: Option<(&'a str, &'a str)>,
    /// Older reporters cannot enforce a pause.
    pub claims: Option<i32>,
}

pub async fn report(pool: &PgPool, report: Report<'_>) -> Result<()> {
    let Report {
        instance_id,
        worker_id,
        version,
        build_commit,
        credential_key_id,
        backends,
        claims,
    } = report;
    sqlx::query(
        "INSERT INTO worker_registrations
             (instance_id, worker_id, version, build_commit, last_seen_at, credential_key_id,queue_backend,execution_store,pause_supported,outstanding_claims)
         VALUES ($1, $2, $3, $4, now(), $5,$6,$7,$8, $9)
         ON CONFLICT (instance_id) DO UPDATE SET last_seen_at = EXCLUDED.last_seen_at,
                                                pause_supported=EXCLUDED.pause_supported,outstanding_claims=EXCLUDED.outstanding_claims,
                                                queue_backend=EXCLUDED.queue_backend,execution_store=EXCLUDED.execution_store,
                                                credential_key_id = EXCLUDED.credential_key_id",
    )
    .bind(instance_id)
    .bind(worker_id)
    .bind(version)
    .bind(build_commit)
    .bind(credential_key_id)
    .bind(backends.map(|b|b.0))
    .bind(backends.map(|b|b.1))
    .bind(claims.is_some()).bind(claims.unwrap_or_default())
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn report_capabilities(
    pool: &PgPool,
    instance: Uuid,
    capabilities: &[String],
) -> Result<()> {
    sqlx::query(
        "UPDATE worker_registrations SET node_capabilities=$2
                 WHERE instance_id=$1 AND node_capabilities IS NULL",
    )
    .bind(instance)
    .bind(capabilities)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn stop(pool: &PgPool, instance_id: Uuid) -> Result<()> {
    sqlx::query("UPDATE worker_registrations SET stopped = true WHERE instance_id = $1")
        .bind(instance_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// The directory is installation-wide. PostgreSQL determines liveness with the same clock
/// used to record heartbeats.
pub async fn list(pool: &PgPool) -> Result<Vec<Registration>> {
    Ok(directory(pool).await?.2)
}

pub async fn directory(pool: &PgPool) -> Result<(bool, i32, Vec<Registration>)> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let (global, count) = sqlx::query_as(
        "SELECT paused, (SELECT count(*)::int FROM worker_registrations WHERE individually_paused)
         FROM workflow_dispatch_control",
    )
    .fetch_one(&mut *tx)
    .await?;
    let rows = sqlx::query_as(
        "SELECT instance_id, worker_id, version, build_commit, last_seen_at, credential_key_id,queue_backend,execution_store,
                ARRAY(SELECT split_part(cap, ':', 3) FROM unnest(node_capabilities) cap
                      WHERE cap LIKE 'host:plugin-protocol:%' ORDER BY cap) AS plugin_protocols,
                CASE WHEN $2 = ANY(node_capabilities) THEN true
                     WHEN $3 = ANY(node_capabilities) THEN false END AS http_allow_private_networks,
                pause_supported, individually_paused, outstanding_claims,
                stopped OR last_seen_at < now() - make_interval(secs => $1)
                    OR last_seen_at < greatest(pause_changed_at, changed_at) AS report_stale,
                NOT stopped AND last_seen_at >= now() - make_interval(secs => $1) AS online
         FROM worker_registrations CROSS JOIN workflow_dispatch_control
         WHERE last_seen_at >= now() - interval '24 hours'
         ORDER BY online DESC, worker_id, instance_id",
    )
    .bind(ONLINE_SECONDS)
    .bind(http_private_network_policy(true))
    .bind(http_private_network_policy(false))
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((global, count, rows))
}

pub async fn eligible(pool: &PgPool, instance: Uuid) -> Result<bool> {
    Ok(sqlx::query_scalar("SELECT EXISTS(SELECT FROM workflow_dispatch_control CROSS JOIN worker_registrations
        WHERE instance_id=$1 AND pause_supported AND NOT stopped AND NOT paused AND NOT individually_paused)")
        .bind(instance).fetch_one(pool).await?)
}

#[derive(Debug, PartialEq, Eq)]
pub enum ControlResult {
    Applied,
    Unknown,
    Offline,
    Unsupported,
    GlobalPause,
}

/// All writers take the singleton exclusively, even for an individual change.
pub async fn set_pause(
    pool: &PgPool,
    instance: Option<Uuid>,
    paused: bool,
    clear_individual: bool,
) -> Result<ControlResult> {
    use ControlResult::*;
    let mut tx = pool.begin().await?;
    sqlx::query("LOCK TABLE workflow_dispatch_control IN EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await?;
    let global: bool = sqlx::query_scalar("SELECT paused FROM workflow_dispatch_control")
        .fetch_one(&mut *tx)
        .await?;
    if let Some(id) = instance {
        let online: Option<bool> = sqlx::query_scalar(
            "SELECT NOT stopped AND last_seen_at >= clock_timestamp()-make_interval(secs=>$2)
            FROM worker_registrations WHERE instance_id=$1 FOR UPDATE",
        )
        .bind(id)
        .bind(ONLINE_SECONDS)
        .fetch_optional(&mut *tx)
        .await?;
        match online {
            None => return Ok(Unknown),
            Some(false) => return Ok(Offline),
            Some(true) if global && !paused => return Ok(GlobalPause),
            _ => {}
        }
    }
    if paused
        && sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM worker_registrations
         WHERE NOT pause_supported AND NOT stopped
         AND last_seen_at >= clock_timestamp()-make_interval(secs=>$1))",
        )
        .bind(ONLINE_SECONDS)
        .fetch_one(&mut *tx)
        .await?
    {
        return Ok(Unsupported);
    }
    if let Some(id) = instance {
        sqlx::query(
            "UPDATE worker_registrations SET individually_paused=$2,pause_changed_at=clock_timestamp()
            WHERE instance_id=$1 AND individually_paused<>$2",
        ).bind(id).bind(paused).execute(&mut *tx).await?;
    } else {
        sqlx::query(
            "UPDATE workflow_dispatch_control SET paused=$1,changed_at=clock_timestamp() WHERE paused<>$1",
        ).bind(paused).execute(&mut *tx).await?;
        if !paused && clear_individual {
            sqlx::query(
                "UPDATE worker_registrations SET individually_paused=false WHERE individually_paused",
            ).execute(&mut *tx).await?;
        }
    }
    tx.commit().await?;
    Ok(Applied)
}

pub async fn online_credential_keys(
    pool: &PgPool,
    server_key_id: Option<&str>,
) -> Result<OnlineCredentialKeys> {
    Ok(sqlx::query_as(
        "SELECT count(*) AS online_workers,
                count(*) FILTER (WHERE credential_key_id = '') AS missing,
                count(*) FILTER (WHERE credential_key_id <> '' AND credential_key_id <> $1) AS mismatched,
                count(*) FILTER (WHERE credential_key_id IS NULL) AS unreported
         FROM worker_registrations
         WHERE NOT stopped AND last_seen_at >= now() - make_interval(secs => $2)",
    )
    .bind(server_key_id)
    .bind(ONLINE_SECONDS)
    .fetch_one(pool)
    .await?)
}

pub async fn prune(pool: &PgPool) -> Result<()> {
    sqlx::query(
        "DELETE FROM worker_registrations WHERE last_seen_at < now() - interval '24 hours'",
    )
    .execute(pool)
    .await?;
    Ok(())
}
