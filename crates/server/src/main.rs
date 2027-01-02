mod api;
mod auth;
mod callbacks;
mod changelog;
mod github_webhooks;
mod mcp_oauth;
mod oauth_callback;
mod oidc_login;
mod retirement;
mod updates;
mod webhooks;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, bail};
use axum::{
    Router, middleware,
    routing::{any, get, post},
};
use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use clap::{Parser, Subcommand};
use tokio_util::sync::CancellationToken;
use wormation_auth::RateLimiter;
use wormation_credentials::SealKey;
use wormation_db::PgPool;
use wormation_db::retention::{self, DataPolicy};
use wormation_nodes::{BuiltinOptions, Registry};
use wormation_observability as observability;

#[derive(Debug, Parser)]
#[command(version, about = "Wormation control-plane server")]
struct Cli {
    /// Validate the embedded release and print its version and changelog SHA-256.
    #[arg(long)]
    verify_changelog: bool,
    #[arg(long, env = "DATABASE_URL", global = true, hide_env_values = true)]
    database_url: Option<String>,
    #[command(subcommand)]
    command: Option<Command>,
    #[command(flatten)]
    serve: ServeArgs,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run the API server (default).
    Serve,
    /// Run the API server and worker together.
    All,
    /// Apply database migrations without starting a server.
    Migrate {
        /// Apply only schema changes, keeping even a new database in legacy mode.
        #[arg(long, conflicts_with = "activate_plugin_protocol")]
        schema_only: bool,
        /// One-way upgrade to versioned nodes and plugin protocol 0.3.0.
        /// Back up, drain jobs and stop all servers and workers first.
        #[arg(long)]
        activate_plugin_protocol: bool,
    },
    /// Inventory pinned and legacy node references before retiring implementations.
    NodeVersions {
        #[arg(long, conflicts_with = "all_tenants")]
        tenant: Option<String>,
        /// Include inactive tenants in an installation-wide inventory.
        #[arg(long, requires = "retirement")]
        all_tenants: bool,
        /// Read-only inventory of legacy integrations and retained plugin pins.
        #[arg(long)]
        retirement: bool,
        /// Stream newline-delimited JSON, ending with a result record.
        #[arg(long, requires = "retirement")]
        json: bool,
        /// Check explicit integration.kind@version candidates (repeat or comma-separate).
        #[arg(long, requires = "retirement", value_delimiter = ',')]
        check: Vec<String>,
    },
    /// Package or test a WASM node locally without a database.
    Plugin {
        #[command(subcommand)]
        action: wormation_plugin_host::cli::Command,
    },
    /// Manage local users.
    User {
        #[command(subcommand)]
        action: UserCommand,
    },
    /// Manage accounts allowed to start flows through a plugin's callback trigger.
    CallbackAccount {
        #[arg(long)]
        package: String,
        #[arg(long)]
        app: String,
        #[arg(long)]
        account: String,
        #[command(subcommand)]
        action: callbacks::AccountCommand,
    },
    /// Manage Strava athletes. Same as callback-account --package strava.
    StravaAthlete {
        #[arg(long)]
        application_id: i64,
        #[arg(long)]
        athlete_id: i64,
        #[command(subcommand)]
        action: callbacks::AccountCommand,
    },
    /// Show or change a tenant's execution data defaults.
    ExecutionData {
        #[arg(long, default_value = "default")]
        tenant: String,
        #[arg(long, value_enum)]
        policy: Option<PolicyArg>,
        #[arg(long, value_parser = clap::value_parser!(i32).range(1..))]
        retention_days: Option<i32>,
        #[arg(long, value_parser = clap::value_parser!(i32).range(1..))]
        max_runs_per_flow: Option<i32>,
        /// Explicitly switch this legacy tenant to the split policy.
        #[arg(long)]
        adopt: bool,
        #[arg(long)]
        success_days: Option<String>,
        #[arg(long)]
        failure_days: Option<String>,
        #[arg(long)]
        success_count: Option<String>,
        #[arg(long)]
        failure_count: Option<String>,
        #[arg(long)]
        revisions: Option<String>,
        #[arg(long)]
        flow_mb: Option<String>,
        #[arg(long)]
        tenant_gb: Option<String>,
    },
    /// Limit concurrently running jobs for a tenant. Zero removes the limit.
    Concurrency {
        #[arg(long, default_value = "default")]
        tenant: String,
        #[arg(long, value_parser = clap::value_parser!(i32).range(0..=10000))]
        max_running: i32,
    },
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum PolicyArg {
    Full,
    OnError,
    None,
}

impl From<PolicyArg> for DataPolicy {
    fn from(value: PolicyArg) -> Self {
        match value {
            PolicyArg::Full => Self::Full,
            PolicyArg::OnError => Self::OnError,
            PolicyArg::None => Self::None,
        }
    }
}

#[derive(Debug, Subcommand)]
enum UserCommand {
    /// Create a user. The password is read from WORMATION_USER_PASSWORD or
    /// prompted for.
    Create {
        #[arg(long)]
        email: String,
        #[arg(long, default_value = "")]
        name: String,
        /// Tenant slug.
        #[arg(long, default_value = "default")]
        tenant: String,
    },
}

#[derive(Debug, clap::Args)]
struct ServeArgs {
    #[command(flatten)]
    queue: wormation_queue::Config,
    #[arg(long,env="WORMATION_UPDATE_CHECK_ENABLED",default_value_t=true,action=clap::ArgAction::Set)]
    update_check_enabled: bool,
    #[arg(
        long,
        env = "WORMATION_UPDATE_CHECK_URL",
        default_value = updates::DEFAULT_NOTES
    )]
    update_check_url: String,
    #[arg(long, env = "WORMATION_UPDATE_RELEASES_URL")]
    update_releases_url: Option<String>,
    #[arg(
        long,
        env = "WORMATION_UPDATE_CHECK_INTERVAL_SECS",
        default_value_t = 3600
    )]
    update_check_interval_secs: u64,
    #[arg(long, env = "WORMATION_LISTEN", default_value = "0.0.0.0:8080")]
    listen: SocketAddr,
    #[arg(long, env = "WORMATION_DB_MAX_CONNECTIONS", default_value_t = 10)]
    db_max_connections: u32,
    /// Offer the Shell Execute node (workers need the same flag).
    #[arg(long, env = "WORMATION_ENABLE_SHELL_NODE", default_value_t = false)]
    enable_shell_node: bool,
    #[arg(long, env = "WORMATION_ENABLE_VECTOR_STORE", default_value_t = false)]
    enable_vector_store: bool,
    /// Local JSON file of operator-approved SSH commands.
    #[arg(long, env = "WORMATION_SSH_COMMANDS_FILE")]
    ssh_commands_file: Option<PathBuf>,
    /// Permit first administrator setup from a private loopback browser.
    #[arg(
        long,
        env = "WORMATION_ALLOW_FIRST_ADMIN_SETUP",
        default_value_t = false
    )]
    allow_first_admin_setup: bool,
    /// Creates this user on startup when no user exists yet.
    #[arg(long, env = "WORMATION_BOOTSTRAP_ADMIN_EMAIL")]
    bootstrap_admin_email: Option<String>,
    #[arg(
        long,
        env = "WORMATION_BOOTSTRAP_ADMIN_PASSWORD",
        hide_env_values = true
    )]
    bootstrap_admin_password: Option<String>,
    #[arg(long, env = "WORMATION_CREDENTIALS_PUBLIC_KEY")]
    credential_public_key: Option<String>,
    /// External server base URL used for OAuth authorization callbacks.
    #[arg(long, env = "WORMATION_PUBLIC_BASE_URL")]
    public_base_url: Option<String>,
    /// Enable WebAuthn on the configured public Admin UI origin.
    #[arg(long, env = "WORMATION_PASSKEYS_ENABLED", default_value_t = false)]
    passkeys_enabled: bool,
    #[arg(long, env = "WORMATION_WEBHOOK_MAX_BODY_BYTES", default_value_t = 10 * 1024 * 1024)]
    webhook_max_body_bytes: usize,
    /// Server-only JSON file mapping tenant IDs and webhook paths to GitHub signing keys.
    #[arg(long, env = "WORMATION_TRUSTED_PROXIES", default_value = "")]
    trusted_proxies: wormation_triggers::address::AddressList,
    #[arg(long, env = "WORMATION_GITHUB_WEBHOOK_SECRETS_FILE")]
    github_webhook_secrets_file: Option<PathBuf>,
    /// Local JSON file describing the callbacks of plugin triggers.
    #[arg(long, env = "WORMATION_CALLBACK_APPS_FILE")]
    callback_apps_file: Option<PathBuf>,
    /// Local JSON file describing shared Strava callbacks.
    #[arg(long, env = "WORMATION_STRAVA_APPS_FILE")]
    strava_apps_file: Option<PathBuf>,
    /// Record detailed timing for draft and one-use webhook test runs.
    #[arg(long, env = "WORMATION_EDITOR_TRACE_DETAIL", default_value_t = false)]
    editor_trace_detail: bool,
    /// External hostnames or host:port authorities allowed to reach /mcp.
    #[arg(long, env = "WORMATION_MCP_ALLOWED_HOSTS", value_delimiter = ',')]
    mcp_allowed_hosts: Vec<String>,
}

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub registry: Registry,
    pub plugins: wormation_plugin_host::tenant::Catalog,
    pub events: wormation_app::events::RunEvents,
    pub login_limiter: Arc<RateLimiter>,
    pub credential_key: Option<Arc<SealKey>>,
    pub oauth_redirect: Option<url::Url>,
    pub oidc: Option<Arc<oidc_login::Resolver>>,
    pub public_url: Option<url::Url>,
    pub passkeys: Option<Arc<wormation_auth::passkeys::RelyingParty>>,
    pub webhook_max_body_bytes: usize,
    /// Proxies whose `X-Forwarded-For` header names the caller.
    pub trusted_proxies: Arc<wormation_triggers::address::AddressList>,
    github_signing_keys: Arc<github_webhooks::SigningKeys>,
    pub editor_trace_detail: bool,
    pub webhook_auth_slots: Arc<tokio::sync::Semaphore>,
    pub node_preview_slots: Arc<tokio::sync::Semaphore>,
}

fn main() -> anyhow::Result<()> {
    wormation_integrations::oracle_child();
    run_server_cli()
}

#[tokio::main]
async fn run_server_cli() -> anyhow::Result<()> {
    dotenvy::dotenv().ok(); // local .env for development
    let cli = Cli::parse();
    if cli.verify_changelog {
        return changelog::verify();
    }
    // Preflight must not bootstrap, migrate, activate protocols or write logs
    // into the machine-readable output, even when the schema is missing.
    if let Some(Command::NodeVersions {
        retirement: true,
        tenant,
        all_tenants,
        json,
        check,
    }) = &cli.command
    {
        let slug = (!all_tenants).then(|| tenant.as_deref().unwrap_or("default"));
        let code = retirement::run(&cli, slug, *json, check).await;
        std::process::exit(code);
    }
    let provider = observability::init("wormation-server")?;
    let result = match cli.command {
        None | Some(Command::Serve | Command::All) => run(cli).await,
        _ => wormation_db::team::AccessChannel::Cli.scope(run(cli)).await,
    };
    observability::flush(provider).await;
    result
}

async fn run(cli: Cli) -> anyhow::Result<()> {
    use wormation_plugin_host::cli::Command as Plugin;
    if let Some(Command::Plugin {
        action: action @ (Plugin::Pack { .. } | Plugin::Test { .. }),
    }) = &cli.command
    {
        return wormation_plugin_host::cli::run(action).await;
    }
    let database_url = cli
        .database_url
        .context("DATABASE_URL (or --database-url) is required")?;
    let pool = wormation_db::connect(&database_url, cli.serve.db_max_connections)
        .await
        .context("connecting to Postgres")?;
    use wormation_db::MigrationMode;
    let mode = match &cli.command {
        Some(Command::Migrate {
            schema_only: true, ..
        }) => MigrationMode::SchemaOnly,
        Some(Command::Migrate {
            activate_plugin_protocol: true,
            ..
        }) => MigrationMode::ActivatePluginProtocol,
        _ => MigrationMode::Bootstrap,
    };
    wormation_db::migrate(&pool, mode)
        .await
        .context(match mode {
            MigrationMode::ActivatePluginProtocol => "Upgrade failed. Use the database owner, drain running jobs and stop all replicas. Worker heartbeats can take two minutes to expire.",
            _ => "running migrations",
        })?;

    let protocol_active = wormation_db::plugin_protocol_v3(&pool).await?;
    if !protocol_active && mode != MigrationMode::SchemaOnly {
        tracing::warn!("{}", wormation_plugin_host::installer::PROTOCOL_REQUIRED);
    }

    match cli.command {
        Some(Command::Migrate { .. }) => {
            println!("Migrations complete. Plugin protocol 0.3.0 active: {protocol_active}");
            Ok(())
        }
        #[cfg(all(feature = "plugin-dev-links", debug_assertions))]
        Some(Command::Plugin {
            action:
                Plugin::Link {
                    tenant,
                    path,
                    component_path,
                    host,
                },
        }) => {
            use wormation_plugin_host::dev;
            let id = wormation_db::users::tenant_by_slug(&pool, &tenant)
                .await?
                .context("tenant not found")?;
            let catalog = wormation_plugin_host::tenant::Catalog::default();
            let source = dev::Source {
                path,
                component: component_path,
                hosts: host,
                actor: None,
            };
            let digest = dev::link(&catalog, &pool, id, source).await?;
            println!("Linked build {digest}");
            Ok(())
        }
        #[cfg(all(feature = "plugin-dev-links", debug_assertions))]
        Some(Command::Plugin {
            action: Plugin::Unlink { tenant, package },
        }) => {
            anyhow::ensure!(
                wormation_plugin_host::dev::enabled(),
                "development links disabled"
            );
            let id = wormation_db::users::tenant_by_slug(&pool, &tenant)
                .await?
                .context("tenant not found")?;
            anyhow::ensure!(
                wormation_db::plugins_dev::unlink(&pool, id, &package).await?,
                "plugin not linked"
            );
            Ok(())
        }
        Some(Command::Plugin { .. }) => {
            unreachable!("local plugin commands do not connect to the database")
        }
        None | Some(Command::Serve) => {
            serve(pool, cli.serve, observability::shutdown_signal()).await
        }
        Some(Command::All) => {
            let shutdown = CancellationToken::new();
            let signal = shutdown.clone();
            let signal_task = tokio::spawn(async move {
                observability::shutdown_signal().await;
                signal.cancel();
            });
            let worker = wormation_worker::embedded(
                database_url,
                Some(cli.serve.queue.clone()),
                cli.serve.enable_shell_node,
                cli.serve.enable_vector_store,
                cli.serve.ssh_commands_file.clone(),
                shutdown.clone(),
            );
            let api = serve(pool, cli.serve, shutdown.clone().cancelled_owned());
            tokio::pin!(worker, api);
            let result = tokio::select! {
                result = &mut worker => {
                    shutdown.cancel();
                    result.and(api.await)
                }
                result = &mut api => {
                    shutdown.cancel();
                    result.and(worker.await)
                }
            };
            signal_task.abort();
            result
        }
        Some(Command::User { action }) => user_command(&pool, action).await,
        Some(Command::StravaAthlete {
            application_id,
            athlete_id,
            action,
        }) => {
            let apps = callbacks::Apps::load(
                cli.serve.callback_apps_file.as_deref(),
                cli.serve.strava_apps_file.as_deref(),
            )?;
            let (app, account) = (application_id.to_string(), athlete_id.to_string());
            callbacks::account_command(&pool, &apps, "strava", &app, &account, action).await
        }
        Some(Command::CallbackAccount {
            package,
            app,
            account,
            action,
        }) => {
            let apps = callbacks::Apps::load(
                cli.serve.callback_apps_file.as_deref(),
                cli.serve.strava_apps_file.as_deref(),
            )?;
            callbacks::account_command(&pool, &apps, &package, &app, &account, action).await
        }
        Some(Command::NodeVersions { tenant, .. }) => {
            let tenant = tenant.unwrap_or_else(|| "default".into());
            let id = wormation_db::users::tenant_by_slug(&pool, &tenant)
                .await?
                .context("tenant not found")?;
            let registry = server_registry(&pool, &cli.serve).await?;
            let installed: Vec<String> = sqlx::query_scalar(
                "SELECT unnest(kinds) FROM plugin_versions WHERE tenant_id=$1 AND enabled AND digest=sha256(component)"
            ).bind(id).fetch_all(&pool).await?;
            let workers: Vec<(String, Option<Vec<String>>)> = sqlx::query_as(
                "SELECT worker_id,node_capabilities FROM worker_registrations
                 WHERE NOT stopped AND last_seen_at > now() - interval '30 seconds'",
            )
            .fetch_all(&pool)
            .await?;
            if workers.is_empty() {
                println!("No live worker reports; compatibility unverified");
            }
            let required = registry.capabilities();
            for (worker, keys) in workers {
                match keys {
                    None => println!("worker={worker} incompatible: missing capability report"),
                    Some(keys) => {
                        for key in &required {
                            if keys.binary_search(key).is_err() {
                                println!("worker={worker} missing={key}");
                            }
                        }
                    }
                }
            }
            println!(
                "tenant={tenant} versioned_writes={}",
                registry.versioned_writes()
            );
            let rows: Vec<(String,String,Option<i64>,i64)> = sqlx::query_as(
                "SELECT source,kind,behavior,uses FROM node_behavior_references($1) ORDER BY kind,behavior,source"
            ).bind(id).fetch_all(&pool).await?;
            for (source, kind, version, uses) in rows {
                let version = version.map(u32::try_from).transpose()?;
                let state = if registry.lookup(&kind, version).is_none()
                    && !(version.is_none() && installed.contains(&kind))
                {
                    "unavailable"
                } else if registry
                    .latest(&kind)
                    .is_some_and(|latest| latest > version.unwrap_or(1))
                {
                    "deprecated"
                } else {
                    "supported"
                };
                println!(
                    "{source}\t{kind}\t{}\t{state}\t{uses}",
                    version.map_or_else(|| "implicit/artifact".into(), |v| format!("v{v}"))
                );
            }
            Ok(())
        }
        Some(Command::Concurrency {
            tenant,
            max_running,
        }) => {
            let id = wormation_db::users::tenant_by_slug(&pool, &tenant)
                .await?
                .with_context(|| format!("tenant `{tenant}` does not exist"))?;
            wormation_db::queue::set_tenant_concurrency(
                &pool,
                id,
                (max_running > 0).then_some(max_running),
            )
            .await?;
            println!("{tenant}: max_running={max_running} (0 = unlimited)");
            Ok(())
        }
        Some(Command::ExecutionData {
            tenant,
            policy,
            retention_days,
            max_runs_per_flow,
            adopt,
            success_days,
            failure_days,
            success_count,
            failure_count,
            revisions,
            flow_mb,
            tenant_gb,
        }) => {
            let id = wormation_db::users::tenant_by_slug(&pool, &tenant)
                .await?
                .with_context(|| format!("tenant `{tenant}` does not exist"))?;
            use wormation_app::history;
            let mut limits = history::read(
                &pool,
                id,
                history::Query {
                    flow_id: None,
                    offset: 0,
                },
            )
            .await?;
            let changes: history::Limits = [
                ("successDays", success_days),
                ("failureDays", failure_days),
                ("successCount", success_count),
                ("failureCount", failure_count),
                ("revisions", revisions),
                ("flowMB", flow_mb),
                ("tenantGB", tenant_gb),
            ]
            .into_iter()
            .filter_map(|(k, v)| v.map(|v| (k.into(), v)))
            .collect();
            if (retention_days.is_some() || max_runs_per_flow.is_some())
                && (!limits.legacy || adopt || !changes.is_empty())
            {
                bail!(
                    "legacy flags require a legacy tenant and cannot be combined with split retention"
                );
            }
            if adopt || !changes.is_empty() {
                limits = history::update(
                    &pool,
                    id,
                    None,
                    history::Update {
                        flow_id: None,
                        revision: limits.revision,
                        adopt,
                        changes,
                    },
                )
                .await?;
            }
            let settings =
                if policy.is_some() || retention_days.is_some() || max_runs_per_flow.is_some() {
                    retention::set_tenant_settings(
                        &pool,
                        id,
                        policy.map(Into::into),
                        retention_days,
                        max_runs_per_flow,
                    )
                    .await?
                } else {
                    retention::tenant_settings(&pool, id)
                        .await?
                        .context("tenant no longer exists")?
                };
            if !limits.legacy {
                println!(
                    "{tenant}: policy={}, retention={:?}",
                    settings.data_policy.as_str(),
                    limits.effective
                );
                return Ok(());
            }
            println!(
                "{tenant}: policy={}, retention_days={}, max_runs_per_flow={}",
                settings.data_policy.as_str(),
                settings.retention_days,
                settings.max_runs_per_flow,
            );
            Ok(())
        }
    }
}

async fn user_command(pool: &PgPool, action: UserCommand) -> anyhow::Result<()> {
    match action {
        UserCommand::Create {
            email,
            name,
            tenant,
        } => {
            let password = match std::env::var("WORMATION_USER_PASSWORD") {
                Ok(p) if !p.is_empty() => p,
                _ => {
                    let first = rpassword::prompt_password("Password: ")?;
                    if rpassword::prompt_password("Repeat password: ")? != first {
                        bail!("passwords do not match");
                    }
                    first
                }
            };
            let user = wormation_auth::create_user(pool, &tenant, &email, &name, &password).await?;
            println!("created user {} ({})", user.email, user.id);
            Ok(())
        }
    }
}

impl ServeArgs {
    fn browser_setup(&self) -> bool {
        self.allow_first_admin_setup
            && non_empty(&self.bootstrap_admin_email).is_none()
            && non_empty(&self.bootstrap_admin_password).is_none()
    }
}

async fn serve(
    pool: PgPool,
    config: ServeArgs,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> anyhow::Result<()> {
    // Empty values (e.g. unset variables passed through by compose) mean "off".
    if let (Some(email), Some(password)) = (
        non_empty(&config.bootstrap_admin_email),
        non_empty(&config.bootstrap_admin_password),
    ) && wormation_auth::bootstrap_admin(&pool, email, password)
        .await
        .context("creating bootstrap admin")?
    {
        tracing::info!(%email, "created bootstrap admin user");
    }
    if non_empty(&config.bootstrap_admin_email).is_some()
        != non_empty(&config.bootstrap_admin_password).is_some()
    {
        tracing::warn!(
            "incomplete bootstrap credentials; set both email and password or clear both"
        );
    }
    if config.browser_setup() && wormation_db::users::setup_available(&pool).await? {
        tracing::warn!(
            "create the first administrator in the local Admin UI; keep access private until setup is complete"
        );
    } else if wormation_db::users::count(&pool).await? == 0 {
        tracing::warn!(
            "no users exist; create one with `wormation-server user create --email …` \
             or set WORMATION_BOOTSTRAP_ADMIN_EMAIL/_PASSWORD"
        );
    }

    let registry = server_registry(&pool, &config).await?;
    serve_with_registry(pool, config, shutdown, registry).await
}

async fn server_registry(pool: &PgPool, config: &ServeArgs) -> anyhow::Result<Registry> {
    let mut registry = Registry::with_builtins(&BuiltinOptions {
        enable_shell: config.enable_shell_node,
        enable_vector_store: config.enable_vector_store,
        binary_store: Some(Arc::new(wormation_integrations::PostgresBinaryStore(
            pool.clone(),
        ))),
        ..Default::default()
    });
    refresh_write_policy(pool, &registry).await?;
    let ssh_commands =
        wormation_integrations::SshCommands::from_file(config.ssh_commands_file.as_deref())
            .map_err(anyhow::Error::msg)
            .context("loading SSH command approvals")?;
    wormation_integrations::register(
        &mut registry,
        pool.clone(),
        ssh_commands,
        &Default::default(),
    );
    wormation_app::native_retirement::reserve_retired(&mut registry);
    wormation_plugin_host::load_directory(
        &mut registry,
        wormation_nodes::HttpOptions {
            deny_private_networks: true,
        },
    )
    .context("loading server plugin directory")?;
    Ok(registry)
}

// Activation may commit on a different replica. Check before serving authoring
// requests until the irreversible transition, then skip the database entirely.
async fn refresh_write_policy(pool: &PgPool, registry: &Registry) -> anyhow::Result<()> {
    if !registry.versioned_writes() && wormation_db::versioned_writes(pool).await? {
        registry.enable_versioned_writes();
    }
    Ok(())
}

async fn serve_with_registry(
    pool: PgPool,
    config: ServeArgs,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
    registry: Registry,
) -> anyhow::Result<()> {
    let browser_setup = config.browser_setup();
    let public_url = non_empty(&config.public_base_url)
        .map(url::Url::parse)
        .transpose()?;
    let oidc = Some(Arc::new(oidc_login::Resolver::new(public_url.as_ref())));
    let passkeys = if config.passkeys_enabled {
        match wormation_auth::passkeys::RelyingParty::new(public_url.as_ref()) {
            Ok(rp) => Some(Arc::new(rp)),
            Err(reason) => {
                tracing::warn!(reason, "passkey sign-in disabled");
                None
            }
        }
    } else {
        None
    };
    let callbacks = callbacks::router(
        pool.clone(),
        callbacks::Apps::load(
            config.callback_apps_file.as_deref(),
            config.strava_apps_file.as_deref(),
        )?,
    );
    let state = AppState {
        registry,
        plugins: wormation_plugin_host::tenant::Catalog::default(),
        events: wormation_app::events::RunEvents::configured(
            wormation_queue::Runtime::start(pool.clone(), config.queue, true).await?,
        ),
        login_limiter: Arc::new(RateLimiter::new(10, Duration::from_secs(300))),
        credential_key: non_empty(&config.credential_public_key)
            .map(SealKey::from_hex)
            .transpose()?
            .map(Arc::new),
        oauth_redirect: non_empty(&config.public_base_url)
            .map(oauth_callback::redirect_url)
            .transpose()?,
        oidc,
        passkeys,
        public_url,
        webhook_max_body_bytes: config.webhook_max_body_bytes,
        trusted_proxies: Arc::new(config.trusted_proxies),
        github_signing_keys: Arc::new(
            github_webhooks::SigningKeys::load(config.github_webhook_secrets_file.as_deref())
                .context("loading GitHub webhook signing keys")?,
        ),
        editor_trace_detail: config.editor_trace_detail,
        webhook_auth_slots: Arc::new(tokio::sync::Semaphore::new(8)),
        node_preview_slots: Arc::new(tokio::sync::Semaphore::new(8)),
        pool,
    };

    let dev_links = api::dev_links_enabled();
    wormation_db::plugins_dev::configure(&state.pool, dev_links).await?;
    #[cfg(all(feature = "plugin-dev-links", debug_assertions))]
    if dev_links {
        tracing::warn!(
            "Development plugin links active: unsigned local builds receive all access that their manifests declare"
        );
        tokio::spawn(wormation_plugin_host::dev::poll(
            state.plugins.clone(),
            state.pool.clone(),
        ));
    }

    // Prune expired installation records hourly.
    {
        let pool = state.pool.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(3600));
            loop {
                tick.tick().await;
                if wormation_db::passkeys::prune(&pool).await.is_err() {
                    tracing::warn!("pruning passkey attempts failed");
                }
                if let Err(err) = wormation_db::sessions::delete_expired(&pool).await {
                    tracing::warn!(%err, "pruning sessions failed");
                }
                if let Err(err) = wormation_db::credential_jobs::prune(&pool).await {
                    tracing::warn!(%err, "pruning credential jobs failed");
                }
                if let Err(err) = wormation_db::mcp_oauth::prune(&pool).await {
                    tracing::warn!(%err, "pruning expired MCP authorizations failed");
                }
                if let Err(err) = wormation_db::mcp_workflows::prune_results(&pool, 1000).await {
                    tracing::warn!(%err, "pruning expired MCP workflow results failed");
                }
                if let Err(err) = wormation_db::git_sync::prune(&pool).await {
                    tracing::warn!(%err, "pruning Git sync jobs failed");
                }
                if let Err(err) = wormation_db::workers::prune(&pool).await {
                    tracing::warn!(%err, "pruning worker registrations failed");
                }
                if let Err(err) = wormation_db::triggers::prune_ingress_deliveries(&pool).await {
                    tracing::warn!(%err, "pruning expired ingress deliveries failed");
                }
            }
        });
    }

    let checker = updates::Checker::new(
        config.update_check_enabled,
        &config.update_check_url,
        config.update_releases_url.as_deref(),
    )?;
    let update_task = checker.clone().map(|checker| {
        tokio::spawn(checker.run(
            state.pool.clone(),
            Duration::from_secs(config.update_check_interval_secs.clamp(300, 604800)),
        ))
    });
    let pruner = tokio::spawn(prune_execution_history(state.pool.clone()));
    let channels = Arc::new(wormation_notifications::Channels::configured(
        state.public_url.as_ref(),
    ));
    let notifications = tokio::spawn(channels.clone().run(state.pool.clone()));
    let scheduler = tokio::spawn(schedule_triggers(state.pool.clone()));
    let (health_reporter, health_service) = tonic_health::server::health_reporter();
    health_reporter
        .set_serving::<api::FlowServiceServer<api::FlowApi>>()
        .await;

    // gRPC services, reachable from browsers through the gRPC-Web layer.
    // `require_auth` sits inside the gRPC-Web layer so it sees every call.
    let tables = api::TableServiceServer::new(api::TableApi(state.clone()));
    let kv = api::SharedKvServiceServer::new(api::KvApi(state.clone()));
    let dashboards = api::DashboardServiceServer::new(api::DashboardApi(state.clone()));
    let imports = tables.clone().max_decoding_message_size(11 * 1024 * 1024);
    let auth_service = api::AuthServiceServer::new(api::AuthApi::new(state.clone(), browser_setup));
    let passkey_service = auth_service.clone().max_decoding_message_size(128 * 1024);
    let mut grpc = tonic::service::Routes::new(health_service)
        .add_service(auth_service)
        .add_service(api::FlowServiceServer::new(api::FlowApi::new(
            state.clone(),
        )))
        .add_service(api::FlowPackageServiceServer::new(api::FlowPackageApi(
            state.clone(),
        )))
        .add_service(api::SystemServiceServer::new(api::SystemApi::new(
            state.pool.clone(),
            state.credential_key.as_deref(),
            checker,
            state.events.clone(),
            state.plugins.clone(),
        )))
        .add_service(api::TeamServiceServer::new(api::TeamApi(state.clone())))
        .add_service(tables)
        .add_service(kv)
        .add_service(dashboards)
        .add_service(api::VersionServiceServer::new(api::VersionApi(
            state.clone(),
        )))
        .add_service(api::CredentialServiceServer::new(api::CredentialApi::new(
            state.clone(),
        )))
        .add_service(api::AssistantServiceServer::new(api::AssistantApi::new(
            state.clone(),
        )))
        .add_service(api::RunServiceServer::new(api::RunApi::new(
            state.clone(),
            channels,
        )))
        .add_service(api::SearchServiceServer::new(api::SearchApi(state.clone())))
        .add_service(api::WorkflowChatServiceServer::new(api::WorkflowChatApi(
            state.clone(),
        )))
        .add_service(api::WorkflowEndpointServiceServer::new(
            api::WorkflowEndpointApi(state.clone()),
        ))
        .add_service(
            api::PluginServiceServer::new(api::PluginApi::new(state.clone()))
                .max_decoding_message_size(25 * 1024 * 1024),
        )
        .into_axum_router()
        // Old proto3 clients omit live=false. Retire the entire service, including
        // those requests that are indistinguishable from a shared write.
        .route(
            "/wormation.v1.KvService/{method}",
            any(async || {
                tonic::Status::failed_precondition(
                    "KV Store is now shared. Upgrade your client or reload the editor.",
                )
                .into_http::<axum::body::Body>()
            }),
        )
        // Keep the larger decoding budget exclusive to the two CSV methods.
        .route_service(
            "/wormation.v1.TableService/PreviewTableImport",
            imports.clone(),
        )
        .route_service("/wormation.v1.TableService/ImportTableRows", imports);
    for path in auth::PASSKEY_METHODS {
        grpc = grpc.route_service(path, passkey_service.clone());
    }
    let grpc = grpc
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth::require_auth,
        ))
        .layer(tonic_web::GrpcWebLayer::new());

    let mcp = wormation_mcp::router_with_resource(
        state.pool.clone(),
        state.registry.clone(),
        state.events.clone(),
        config
            .mcp_allowed_hosts
            .into_iter()
            .map(|host| host.trim().to_owned())
            .filter(|host| !host.is_empty())
            .collect(),
        state.public_url.as_ref().and_then(mcp_oauth::resource),
        state.editor_trace_detail,
        wormation_mcp::WebhookContext {
            public_url: state.public_url.clone(),
            signed_paths: state.github_signing_keys.paths(),
        },
    );
    let authoring = grpc.merge(mcp).layer(middleware::from_fn_with_state(
        Arc::new((state.pool.clone(), state.registry.clone())),
        |State(policy): State<Arc<(PgPool, Registry)>>,
         request: axum::extract::Request,
         next: middleware::Next| async move {
            if let Err(error) = refresh_write_policy(&policy.0, &policy.1).await {
                tracing::warn!(%error, "cannot verify node write policy");
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            next.run(request).await
        },
    ));
    let app = Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/readyz", get(ready))
        .route("/metrics", get(metrics))
        .route("/oauth/callback", get(oauth_callback::callback))
        .route("/auth/oidc", get(oidc_login::info))
        .route("/auth/oidc/start", get(oidc_login::start))
        .route("/auth/oidc/callback", get(oidc_login::callback))
        .merge(mcp_oauth::router())
        .route("/hooks/{flow_id}", post(webhooks::legacy))
        .route("/webhook/{tenant}/{*path}", any(webhooks::webhook))
        .route(
            "/webhook-test/{tenant}/{token}/{*path}",
            any(webhooks::test),
        )
        .with_state(state)
        .merge(authoring)
        .merge(callbacks)
        .layer(middleware::from_fn(observability::trace_request));

    let listener = tokio::net::TcpListener::bind(config.listen).await?;
    tracing::info!(addr = %config.listen, "server listening");
    let app = app.into_make_service_with_connect_info::<std::net::SocketAddr>();
    let result = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await;
    pruner.abort();
    notifications.abort();
    if let Some(task) = update_task {
        task.abort();
    }
    scheduler.abort();
    result?;
    Ok(())
}

async fn ready(State(state): State<AppState>) -> StatusCode {
    let check = state.events.healthy(&state.pool);
    match tokio::time::timeout(Duration::from_secs(1), check).await {
        Ok(true) => StatusCode::OK,
        _ => StatusCode::SERVICE_UNAVAILABLE,
    }
}

async fn schedule_triggers(pool: PgPool) {
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        if let Err(err) = wormation_db::triggers::fire_due(&pool).await {
            tracing::warn!(%err, "could not schedule due triggers");
        }
    }
}

fn non_empty(v: &Option<String>) -> Option<&str> {
    v.as_deref().map(str::trim).filter(|v| !v.is_empty())
}

async fn prune_execution_history(pool: PgPool) {
    let mut tick = tokio::time::interval(Duration::from_secs(15 * 60));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        if let Err(err) = wormation_recovery::snapshot::expire(&pool).await {
            tracing::warn!(%err,"tenant recovery cleanup failed");
        }
        if let Err(err) = wormation_db::node_cache::prune(&pool).await {
            tracing::warn!(%err, "pruning expired lookup results failed");
        }
        if let Err(err) =
            wormation_db::workflow_state::prune_expired(&pool, retention::BATCH_SIZE).await
        {
            tracing::warn!(%err, "pruning expired workflow state failed");
        }
        loop {
            match retention::prune(&pool).await {
                Ok(Some(count)) if count == retention::BATCH_SIZE as u64 => {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
                Ok(_) => break,
                Err(err) => {
                    tracing::warn!(%err, "pruning execution history failed");
                    break;
                }
            }
        }
        if let Err(err) = wormation_db::ai::prune_daily(&pool).await {
            tracing::warn!(%err, "pruning AI usage failed");
        }
        match retention::prune_revisions(&pool).await {
            Ok(Some(count)) if count > 0 => tracing::info!(count, "expired flow revisions"),
            Err(err) => tracing::warn!(%err,"pruning flow revisions failed"),
            _ => {}
        }
        if let Err(err) = wormation_db::packages::prune_tests(&pool, 20).await {
            tracing::warn!(%err, "pruning expired package draft snapshots failed");
        }
    }
}

async fn metrics(State(state): State<AppState>) -> Response {
    if let Ok((age,failed))=sqlx::query_as::<_,(i64,i64)>(
        "SELECT coalesce(greatest(0,extract(epoch FROM now()-min(due_at) FILTER(WHERE outcome IS NULL))),0)::bigint,
                count(*) FILTER(WHERE outcome='failed') FROM notification_deliveries
         WHERE outcome IS NULL OR outcome='failed'"
    ).fetch_one(&state.pool).await {
        observability::metrics::NOTIFICATION_AGE.set(age);
        observability::metrics::NOTIFICATION_FAILURES.set(failed);
    }
    if let Ok(pending) = sqlx::query_scalar("SELECT count(*) FROM run_dispatch_outbox")
        .fetch_one(&state.pool)
        .await
    {
        observability::metrics::OUTBOX_PENDING.set(pending);
    }
    match wormation_db::queue::depth(&state.pool).await {
        Ok(depth) => observability::metrics::render(&state.pool, Some(depth), false),
        Err(err) => {
            tracing::warn!(%err, "reading queue depth failed");
            StatusCode::SERVICE_UNAVAILABLE.into_response()
        }
    }
}
