//! Postgres access shared by server and worker. All tenant-owned queries take
//! a `tenant_id` and must filter on it. Queries use the partitioned parent
//! tables; PostgreSQL routes rows to the tenant's schema.

pub mod agent_skills;
pub mod ai;
pub mod ai_reports;
pub mod api_tokens;
pub mod appearance;
pub mod approvals;
pub mod assistant;
pub mod binary;
pub mod credential_jobs;
pub mod credentials;
pub mod dashboard_queries;
pub mod dashboards;
pub mod data_flow_map;
pub mod diagnostics;
pub mod environments;
pub mod event_triggers;
pub mod flow_directory;
pub mod flow_list_views;
pub mod flow_watch;
pub mod flows;
pub mod git_sync;
pub mod graphql;
pub mod internal_tables;
pub mod kv;
pub mod lineage;
pub mod maintenance;
pub mod marketplace;
pub mod mcp_oauth;
pub mod mcp_workflows;
pub mod node_cache;
pub mod node_updates;
pub mod notifications;
pub mod oauth_apps;
pub mod oidc;
pub mod oidc_settings;
pub mod packages;
pub mod passkeys;
pub mod plugin_choices;
pub mod plugin_links;
pub mod plugin_network;
pub mod plugins;
pub mod plugins_dev;
pub mod protected_http;
pub mod published_fleet;
pub mod queue;
pub mod recovery;
pub mod remote_directories;
pub mod resource_icons;
pub mod retention;
pub mod runs;
pub mod schedules;
pub mod search;
pub mod secret_managers;
pub mod sessions;
pub mod stream_triggers;
pub mod subflows;
pub mod team;
pub mod trace;
pub mod trigger_samples;
pub mod triggers;
pub mod update_check;
pub mod users;
pub mod versions;
pub mod webhook_endpoints;
pub mod webhook_verifiers;
pub mod workers;
pub mod workflow_archive;
pub mod workflow_chat;
pub mod workflow_git;
pub mod workflow_state;
pub mod workflow_variables;
pub mod workspace;

use sqlx::postgres::PgPoolOptions;
pub use sqlx::{PgExecutor, PgPool};
pub use uuid::Uuid;

/// Channel used by `NOTIFY` when a run is enqueued.
pub const RUNS_QUEUED_CHANNEL: &str = "runs_queued";
/// Channel used by `NOTIFY` when a dashboard database query is enqueued.
pub const DASHBOARD_QUERIES_CHANNEL: &str = "dashboard_queries_queued";
/// Channel used by `NOTIFY` when a run or node status changes; the payload is
/// the run id.
pub const RUN_EVENTS_CHANNEL: &str = "run_events";

/// Tenant seeded by the initial migration.
pub const DEFAULT_TENANT_ID: Uuid = Uuid::from_u128(1);

#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("workflow dispatch paused or worker registration unavailable")]
    DispatchBlocked,
    #[error("custom scheme not found for this mode")]
    SchemeMode,
    #[error("custom scheme name already in use for this mode")]
    SchemeName,
    #[error("installation limit of 50 custom schemes reached")]
    SchemeLimit,
    #[error("expected #rrggbb for {0}")]
    SchemeColor(&'static str),
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),
    #[error(transparent)]
    Migrate(#[from] sqlx::migrate::MigrateError),
    #[error("invalid flow definition: {0}")]
    InvalidDefinition(#[from] serde_json::Error),
    #[error(transparent)]
    Credential(#[from] wormation_credentials::Error),
    #[error("flow refers to an unavailable or incompatible credential")]
    InvalidCredentialReference,
    #[error("select a published skill revision in this tenant and bind every required tool")]
    InvalidSkill,
    #[error("remote tool outcome unknown; reconcile before retrying")]
    UncertainTool,
    #[error("select another flow in this tenant with an Error Trigger")]
    InvalidErrorFlow,
    #[error("flow folder not found")]
    FolderNotFound,
    #[error("a folder cannot be moved inside itself or one of its subfolders")]
    FolderCycle,
    #[error("move the flows and subfolders out before deleting this folder")]
    FolderNotEmpty,
    #[error("webhook path is already registered for this tenant")]
    WebhookPathTaken,
    #[error("webhook request rate exceeded")]
    WebhookRateLimited,
    #[error("a vector ID belongs to another document or a standalone vector")]
    VectorIdConflict,
    #[error(transparent)]
    Trigger(#[from] wormation_triggers::Error),
}

impl DbError {
    /// True for unique-constraint violations.
    pub fn is_unique_violation(&self) -> bool {
        matches!(self, Self::Sqlx(sqlx::Error::Database(e)) if e.is_unique_violation())
    }
}

pub type Result<T> = std::result::Result<T, DbError>;

/// Status of a run or of one node execution (`run_status` in Postgres).
#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "run_status", rename_all = "lowercase")]
pub enum RunStatus {
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelled,
    Skipped,
    Waiting,
}

impl RunStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Skipped => "skipped",
            Self::Waiting => "waiting",
        }
    }

    /// No further changes will happen.
    pub fn is_final(self) -> bool {
        matches!(
            self,
            Self::Succeeded | Self::Failed | Self::Cancelled | Self::Skipped
        )
    }
}

pub async fn connect(database_url: &str, max_connections: u32) -> Result<PgPool> {
    Ok(pool_options(max_connections).connect(database_url).await?)
}

/// All replicas and integration fixtures must negotiate the same epochs.
pub fn pool_options(max_connections: u32) -> PgPoolOptions {
    PgPoolOptions::new()
        .max_connections(max_connections)
        .after_connect(|connection, _| {
            Box::pin(async move {
                sqlx::query("SET wormation.behavior_epoch = '1'")
                    .execute(&mut *connection)
                    .await?;
                sqlx::query("SET wormation.approval_version = '2'")
                    .execute(&mut *connection)
                    .await?;
                sqlx::query("SET wormation.node_cache = '2'")
                    .execute(&mut *connection)
                    .await?;
                sqlx::query("SET wormation.shared_kv = '1'")
                    .execute(&mut *connection)
                    .await?;
                sqlx::query("SET wormation.plugin_protocol = '0.3.0'")
                    .execute(&mut *connection)
                    .await?;
                // Plan 313: this replica authorizes development build runs.
                sqlx::query("SET wormation.plugin_dev_builds = '1'")
                    .execute(&mut *connection)
                    .await?;
                // Plan 371: it also authorizes their file transfers (2),
                // approvals and signed responses (3), providers (4), and forge,
                // protected and lookup operations (5).
                sqlx::query("SET wormation.plugin_dev_level = '5'")
                    .execute(connection)
                    .await?;
                Ok(())
            })
        })
}

pub const PLUGIN_PROTOCOL: &str = "0.3.0";
pub const LEGACY_PLUGIN_PROTOCOL: &str = "0.2.0";

pub async fn plugin_protocol_v3(pool: &PgPool) -> Result<bool> {
    Ok(
        sqlx::query_scalar("SELECT EXISTS (SELECT FROM plugin_protocol_epoch)")
            .fetch_one(pool)
            .await?,
    )
}

pub async fn versioned_writes(pool: &PgPool) -> Result<bool> {
    Ok(
        sqlx::query_scalar("SELECT EXISTS (SELECT FROM node_behavior_epoch)")
            .fetch_one(pool)
            .await?,
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MigrationMode {
    Bootstrap,
    SchemaOnly,
    ActivatePluginProtocol,
}

pub async fn migrate(pool: &PgPool, mode: MigrationMode) -> Result<()> {
    use sqlx::{Connection, migrate::Migrate};

    // Keep SQLx's reentrant session lock across detection, schema migration
    // and activation. Close even on cancellation so no lock returns to the pool.
    let mut conn = pool.acquire().await?;
    conn.close_on_drop();
    conn.lock().await?;
    let (has_history, has_tenants): (bool, bool) = sqlx::query_as(
        "SELECT to_regclass('_sqlx_migrations') IS NOT NULL, to_regclass('tenants') IS NOT NULL",
    )
    .fetch_one(&mut *conn)
    .await?;
    let fresh = !has_history && !has_tenants;
    // Two unreleased KV migrations reached development databases. Include only
    // recorded versions for SQLx checksum validation. Never run their review gate.
    let preview = if has_history {
        sqlx::query_scalar::<_, i64>(
            "SELECT version FROM _sqlx_migrations WHERE version IN (20270102120000,20270102120100)",
        )
        .fetch_all(&mut *conn)
        .await?
    } else {
        Vec::new()
    };
    if preview.is_empty() {
        MIGRATOR.run_direct(None, &mut *conn, false).await?;
    } else {
        let historical = sqlx::migrate!("./preview-migrations");
        let applied = historical.iter().filter(|m| preview.contains(&m.version));
        sqlx::migrate::Migrator::with_migrations(MIGRATOR.iter().chain(applied).cloned().collect())
            .run_direct(None, &mut *conn, false)
            .await?;
    }
    if fresh {
        sqlx::query("INSERT INTO pending_admin_setup DEFAULT VALUES")
            .execute(&mut *conn)
            .await?;
    }
    if mode == MigrationMode::ActivatePluginProtocol || (fresh && mode == MigrationMode::Bootstrap)
    {
        activate_protocol(conn.begin().await?).await?;
    }
    conn.unlock().await?;
    Ok(())
}

/// Keep resume serialized with activation. Recheck worker readiness under
/// the same locks that protect the cutover, independent of the UI snapshot.
pub async fn activate_paused_protocol(pool: &PgPool) -> Result<bool> {
    let mut tx = pool.begin().await?;
    sqlx::query("LOCK TABLE workflow_dispatch_control IN SHARE MODE NOWAIT")
        .execute(&mut *tx)
        .await?;
    if !sqlx::query_scalar::<_, bool>("SELECT paused FROM workflow_dispatch_control")
        .fetch_one(&mut *tx)
        .await?
    {
        return Ok(false);
    }
    sqlx::query("SET LOCAL lock_timeout = '5s'")
        .execute(&mut *tx)
        .await?;
    sqlx::query("SELECT activate_paused_plugin_protocol_v3()")
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(true)
}

async fn activate_protocol(mut tx: sqlx::Transaction<'_, sqlx::Postgres>) -> Result<()> {
    sqlx::query("SET LOCAL lock_timeout = '5s'")
        .execute(&mut *tx)
        .await?;
    sqlx::query("SELECT activate_node_behavior_versions()")
        .execute(&mut *tx)
        .await?;
    sqlx::query("SELECT activate_plugin_protocol_v3()")
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// Embedded migrations; also used by `#[sqlx::test(migrator = …)]`.
pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");
