mod ai;
mod assistant;
mod credential_jobs;
mod credential_resolver;
mod dashboard_queries;
mod executor;
mod git_jobs;
mod graphql;
mod keys;
mod managed;
mod marketplace;
#[cfg(test)]
mod pause_tests;
mod registration;
mod remote_directories;

use std::{net::SocketAddr, path::PathBuf, time::Duration};

use anyhow::Context;
use axum::{Router, extract::State, http::StatusCode, routing::get};
use clap::{Parser, Subcommand};
use tokio_util::sync::CancellationToken;
use tracing::Instrument;
use wormation_credentials::OpenKey;
use wormation_db::{PgPool, RunStatus, queue};
use wormation_nodes::{BuiltinOptions, HttpOptions, Registry};
use wormation_observability as observability;

use executor::{Limits, Outcome};

#[derive(Parser)]
#[command(version, about = "Wormation flow worker")]
struct Config {
    #[command(flatten)]
    queue: wormation_queue::Config,
    #[arg(long, env = "DATABASE_URL", global = true, hide_env_values = true)]
    database_url: Option<String>,
    #[command(subcommand)]
    command: Option<Command>,
    #[arg(
        long,
        env = "WORMATION_CREDENTIALS_PRIVATE_KEY",
        global = true,
        hide_env_values = true
    )]
    credentials_private_key: Option<String>,
    #[arg(long, env = "WORMATION_CREDENTIALS_PRIVATE_KEY_FILE", global = true)]
    credentials_private_key_file: Option<PathBuf>,
    /// Tenant-scoped allowlist of external credential aliases and provider connections.
    #[arg(long, env = "WORMATION_EXTERNAL_SECRETS_FILE")]
    external_secrets_file: Option<PathBuf>,
    /// Unique worker id; defaults to a random UUID.
    #[arg(long, env = "WORMATION_WORKER_ID")]
    worker_id: Option<String>,
    /// Runs executed in parallel by this process.
    #[arg(long, env = "WORMATION_WORKER_CONCURRENCY", default_value_t = 4)]
    concurrency: usize,
    /// Extra in-run node slots shared by this worker. Zero disables new parallel runs.
    #[arg(
        long,
        env = "WORMATION_WORKER_PARALLEL_NODE_SLOTS",
        default_value_t = 0
    )]
    parallel_node_slots: usize,
    /// Event stream connections held by this worker. Zero disables stream triggers on it.
    #[arg(long, env = "WORMATION_WORKER_EVENT_STREAMS", default_value_t = 50)]
    event_streams: usize,
    /// Fallback poll interval when no NOTIFY arrives.
    #[arg(long, env = "WORMATION_WORKER_POLL_SECS", default_value_t = 5)]
    poll_secs: u64,
    /// Allow the Shell Execute node (runs commands on this host, unsandboxed).
    #[arg(long, env = "WORMATION_ENABLE_SHELL_NODE", default_value_t = false)]
    enable_shell_node: bool,
    #[arg(long, env = "WORMATION_ENABLE_VECTOR_STORE", default_value_t = false)]
    enable_vector_store: bool,
    /// Local JSON file of operator-approved SSH commands.
    #[arg(long, env = "WORMATION_SSH_COMMANDS_FILE")]
    ssh_commands_file: Option<PathBuf>,
    /// Allow HTTP Request nodes to reach private and loopback addresses (default: true).
    #[arg(
        long,
        env = "WORMATION_HTTP_ALLOW_PRIVATE_NETWORKS",
        num_args = 0..=1,
        default_missing_value = "true"
    )]
    http_allow_private_networks: Option<bool>,
    // Keep existing deployments protected when upgrading from the inverse setting.
    #[arg(long, env = "WORMATION_HTTP_DENY_PRIVATE_NETWORKS", hide = true)]
    http_deny_private_networks: bool,
    /// Largest serialized output a single node may produce.
    #[arg(long, env = "WORMATION_MAX_NODE_OUTPUT_BYTES", default_value_t = 16 * 1024 * 1024)]
    max_node_output_bytes: usize,
    /// Attempts before a run whose worker keeps disappearing is failed.
    #[arg(long, env = "WORMATION_MAX_RUN_ATTEMPTS", default_value_t = 5)]
    max_run_attempts: i32,
    /// Optional Prometheus listener (e.g. 127.0.0.1:9091).
    #[arg(long, env = "WORMATION_WORKER_METRICS_LISTEN")]
    metrics_listen: Option<SocketAddr>,
}

impl Config {
    fn allow_private_networks(&self) -> bool {
        self.http_allow_private_networks
            .unwrap_or(!self.http_deny_private_networks)
    }
}

#[cfg(test)]
#[test]
fn http_private_network_settings() {
    use clap::{CommandFactory, FromArgMatches};

    // Ignore the developer's local worker settings for the default and legacy cases.
    let allows = |args: &[&str]| {
        let matches = Config::command()
            .mut_arg("http_allow_private_networks", |arg| arg.env(None::<&str>))
            .mut_arg("http_deny_private_networks", |arg| arg.env(None::<&str>))
            .try_get_matches_from(args)
            .unwrap();
        Config::from_arg_matches(&matches)
            .unwrap()
            .allow_private_networks()
    };
    assert!(allows(&["worker"]));
    assert!(allows(&["worker", "--http-allow-private-networks"]));
    assert!(!allows(&["worker", "--http-allow-private-networks=false"]));
    assert!(!allows(&["worker", "--http-deny-private-networks"]));
    assert!(allows(&[
        "worker",
        "--http-deny-private-networks",
        "--http-allow-private-networks=true"
    ]));
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Manage worker encryption keys.
    Credentials {
        #[command(subcommand)]
        action: CredentialKeys,
    },
}

#[derive(Debug, Subcommand)]
enum CredentialKeys {
    /// Write a new private key to a new file and print only the public key.
    Keygen {
        #[arg(long)]
        private_key_file: PathBuf,
    },
    /// Re-encrypt credentials while the server and workers are stopped.
    Rotate {
        #[arg(long)]
        new_private_key_file: PathBuf,
    },
}

pub async fn cli() -> anyhow::Result<()> {
    dotenvy::dotenv().ok(); // local .env for development
    let config = Config::parse();
    let provider = observability::init("wormation-worker")?;
    let result = match &config.command {
        None => {
            let shutdown = CancellationToken::new();
            let signal = tokio::spawn(notify_shutdown(shutdown.clone()));
            let result = run(config, shutdown).await;
            signal.abort();
            result
        }
        Some(Command::Credentials {
            action: CredentialKeys::Keygen { private_key_file },
        }) => keys::generate(private_key_file),
        Some(Command::Credentials {
            action: CredentialKeys::Rotate {
                new_private_key_file,
            },
        }) => keys::rotate(&config, new_private_key_file).await,
    };
    observability::flush(provider).await;
    result
}

async fn notify_shutdown(shutdown: CancellationToken) {
    observability::shutdown_signal().await;
    shutdown.cancel();
}

/// Start the worker runtime in the same process as the control plane.
pub async fn embedded(
    database_url: String,
    queue: Option<wormation_queue::Config>,
    enable_shell_node: bool,
    enable_vector_store: bool,
    ssh_commands_file: Option<PathBuf>,
    shutdown: CancellationToken,
) -> anyhow::Result<()> {
    let mut config = Config::try_parse_from(["wormation-worker"])?;
    config.database_url = Some(database_url);
    if let Some(queue) = queue {
        config.queue = queue;
    }
    config.enable_shell_node = enable_shell_node;
    config.enable_vector_store = enable_vector_store;
    config.ssh_commands_file = ssh_commands_file;
    run(config, shutdown).await
}

async fn run(config: Config, shutdown: CancellationToken) -> anyhow::Result<()> {
    anyhow::ensure!(
        config.parallel_node_slots <= tokio::sync::Semaphore::MAX_PERMITS,
        "parallel node slot limit is too large"
    );
    let credential_key = keys::configured(&config)?.map(std::sync::Arc::new);
    let instance_id = uuid::Uuid::new_v4();
    let worker_id = config
        .worker_id
        .clone()
        .unwrap_or_else(|| instance_id.to_string());

    let database_url = config
        .database_url
        .as_deref()
        .context("DATABASE_URL (or --database-url) is required")?;
    // External workers have no dedicated LISTEN connection. Budget three
    // connections for four slots so twenty workers leave room for API replicas.
    let connections = if config.queue.queue_backend == wormation_queue::Kind::Postgres {
        // One more for saving events from streams.
        config.concurrency as u32 + 2 + u32::from(config.event_streams > 0)
    } else {
        (config.concurrency as u32).div_ceil(2) + 1
    };
    let pool = wormation_db::connect(database_url, connections)
        .await
        .context("connecting to Postgres")?;
    let runtime =
        wormation_queue::Runtime::start(pool.clone(), config.queue.clone(), false).await?;
    let backend = runtime.queue.clone();
    let metrics = if let Some(addr) = config.metrics_listen {
        let listener = tokio::net::TcpListener::bind(addr)
            .await
            .context("binding worker metrics listener")?;
        let draining = shutdown.clone();
        let probe = runtime.clone();
        let app = Router::new()
            .route("/healthz", get(|| async { "ok" }))
            .route(
                "/readyz",
                get(move |State(pool): State<PgPool>| {
                    let draining = draining.clone();
                    let probe = probe.clone();
                    async move {
                        if draining.is_cancelled() {
                            return StatusCode::SERVICE_UNAVAILABLE;
                        }
                        let check = probe.health(&pool);
                        match tokio::time::timeout(Duration::from_secs(1), check).await {
                            Ok(Ok(())) => StatusCode::OK,
                            _ => StatusCode::SERVICE_UNAVAILABLE,
                        }
                    }
                }),
            )
            .route(
                "/metrics",
                get(|State(pool): State<PgPool>| async move {
                    observability::metrics::render(&pool, None, true)
                }),
            )
            .with_state(pool.clone());
        Some(tokio::spawn(async move {
            if let Err(err) = axum::serve(listener, app).await {
                tracing::error!(%err, "worker metrics listener stopped");
            }
        }))
    } else {
        None
    };
    let allow_private_networks = config.allow_private_networks();
    let network = HttpOptions {
        deny_private_networks: !allow_private_networks,
    };
    let mut registry = Registry::with_builtins(&BuiltinOptions {
        network: wormation_nodes::NetworkPolicy::from_env().map_err(anyhow::Error::msg)?,
        enable_shell: config.enable_shell_node,
        enable_vector_store: config.enable_vector_store,
        http: network.clone(),
        binary_store: Some(std::sync::Arc::new(
            wormation_integrations::PostgresBinaryStore(pool.clone()),
        )),
    });
    let ssh_commands =
        wormation_integrations::SshCommands::from_file(config.ssh_commands_file.as_deref())
            .map_err(anyhow::Error::msg)
            .context("loading SSH command approvals")?;
    if wormation_db::versioned_writes(&pool).await? {
        registry.enable_versioned_writes();
    }
    wormation_integrations::register(&mut registry, pool.clone(), ssh_commands, &network);
    wormation_app::native_retirement::reserve_retired(&mut registry);
    wormation_plugin_host::load_directory(&mut registry, network.clone())
        .context("loading worker plugin directory")?;
    let plugins =
        wormation_plugin_host::tenant::Catalog::default().with_dev_network(network.clone());
    let external =
        wormation_credentials::external::Store::from_file(config.external_secrets_file.as_deref())
            .await
            .context("loading external credential providers")?;
    let services = std::sync::Arc::new(credential_resolver::Services::new(
        network.clone(),
        external,
    ));
    let stream_shutdown = CancellationToken::new();
    let (event_poller, event_streams, trigger_samples) = {
        use wormation_credentials::CredentialResolver;
        let resolver_pool = pool.clone();
        let resolver_key = credential_key.clone();
        let resolver_services = services.clone();
        let resolve = move |tenant, id| {
            let pool = resolver_pool.clone();
            let key = resolver_key.clone();
            let services = resolver_services.clone();
            async move {
                credential_resolver::Resolver {
                    pool: &pool,
                    tenant,
                    key: key.as_deref(),
                    services: &services,
                }
                .resolve(id)
                .await
                .map_err(|error| error.to_string())
            }
        };
        (
            tokio::spawn(wormation_integrations::events::run(
                pool.clone(),
                resolve.clone(),
            )),
            tokio::spawn(wormation_integrations::sse::streams::run(
                pool.clone(),
                wormation_integrations::sse::streams::Options {
                    worker: instance_id,
                    slots: config.event_streams,
                    network: network.clone(),
                },
                resolve.clone(),
                stream_shutdown.clone(),
            )),
            tokio::spawn(wormation_integrations::events::run_samples(
                pool.clone(),
                resolve,
                network.clone(),
            )),
        )
    };
    let graphql_jobs = tokio::spawn(graphql::run(
        pool.clone(),
        credential_key.clone(),
        services.clone(),
        network.clone(),
    ));
    let remote_directories = credential_key.as_ref().map(|key| {
        tokio::spawn(remote_directories::run(
            pool.clone(),
            key.clone(),
            services.clone(),
        ))
    });
    let dashboard_queries = credential_key.as_ref().map(|key| {
        tokio::spawn(dashboard_queries::run(
            pool.clone(),
            key.clone(),
            services.clone(),
            worker_id.clone(),
        ))
    });
    let credential_jobs = credential_key.as_ref().map(|key| {
        tokio::spawn(credential_jobs::run(
            pool.clone(),
            key.clone(),
            services.clone(),
            network.clone(),
        ))
    });
    let fetchers = [0, 1].map(|_| {
        tokio::spawn(marketplace::run(
            pool.clone(),
            plugins.clone(),
            credential_key.clone(),
            services.clone(),
        ))
    });
    let git_jobs = tokio::spawn(git_jobs::run(
        pool.clone(),
        registry.clone(),
        credential_key.clone(),
        services.clone(),
    ));
    let assistant = credential_key.as_ref().map(|key| {
        tokio::spawn(assistant::run(
            pool.clone(),
            key.clone(),
            services.clone(),
            network,
        ))
    });
    let limits = Limits {
        max_node_output_bytes: config.max_node_output_bytes,
        parallel_slots: (config.parallel_node_slots > 0)
            .then(|| std::sync::Arc::new(tokio::sync::Semaphore::new(config.parallel_node_slots))),
    };
    if config.enable_shell_node {
        tracing::warn!("Shell Execute node enabled: flows can run commands on this host");
    }

    tracing::info!(%worker_id, version = env!("CARGO_PKG_VERSION"), build_commit = option_env!("WORMATION_COMPILED_COMMIT"), concurrency = config.concurrency, "worker started");
    wormation_db::ai::start_reporting(&pool).await?;
    let registration_shutdown = CancellationToken::new();
    let claims = registration::Claims::default();
    let registration = tokio::spawn(registration::report(
        pool.clone(),
        instance_id,
        worker_id.clone(),
        runtime.config.identity(backend.kind()),
        credential_key
            .as_ref()
            .map(|key| key.public().id())
            .unwrap_or_default(),
        registration_shutdown.clone(),
        {
            let mut capabilities = registry.capabilities();
            capabilities.push(wormation_engine::PIN_INPUT_CAPABILITY.into());
            capabilities.push(wormation_engine::AGENT_PREVIEW_CAPABILITY.into());
            capabilities.push(
                wormation_db::workers::http_private_network_policy(allow_private_networks).into(),
            );
            capabilities
        },
        claims.clone(),
    ));

    let slots = std::sync::Arc::new(tokio::sync::Semaphore::new(config.concurrency));
    let slot_finished = std::sync::Arc::new(tokio::sync::Notify::new());
    let poll = Duration::from_secs(config.poll_secs);
    let mut next_recovery = tokio::time::Instant::now();
    let mut next_preflight = tokio::time::Instant::now();
    'worker: loop {
        if tokio::time::Instant::now() >= next_recovery {
            if !runtime.matches(&pool).await.unwrap_or(false) {
                tracing::warn!("waiting for the matching server queue configuration");
                tokio::select! {
                    _=shutdown.cancelled()=>break,
                    _=tokio::time::sleep(Duration::from_secs(2))=>continue,
                }
            }
            next_recovery = tokio::time::Instant::now() + Duration::from_secs(5);
            match backend
                .recover_stale(executor::STALE_AFTER_SECS, config.max_run_attempts)
                .await
            {
                Ok(0) => {}
                Ok(n) => {
                    observability::metrics::RECLAIMS
                        .with_label_values(&[backend.kind().name()])
                        .inc_by(n);
                    tracing::warn!(count = n, "requeued runs of unresponsive workers")
                }
                Err(err) => tracing::debug!(%err, "stale run sweep failed"),
            }
        }

        // A hint only: the ownership transaction rechecks under shared locks.
        // Ignore broker wakes while paused, including when a peer is active.
        // Postgres already checks before dispatch_next_run in the same SQL
        // statement. Coalesce its extra reads during a burst of notifications.
        if backend.kind() != wormation_queue::Kind::Postgres
            || tokio::time::Instant::now() >= next_preflight
        {
            if !wormation_db::workers::eligible(&pool, instance_id)
                .await
                .unwrap_or(false)
            {
                tokio::select! {
                    _=shutdown.cancelled()=>break,
                    _=tokio::time::sleep(Duration::from_secs(1))=>continue,
                }
            }
            next_preflight = tokio::time::Instant::now() + Duration::from_secs(1);
        }
        // Drain the queue while there is capacity and work.
        loop {
            if tokio::time::Instant::now() >= next_recovery {
                continue 'worker;
            }
            let permit = tokio::select! {
                biased;
                _ = shutdown.cancelled() => break 'worker,
                permit = slots.clone().acquire_owned() => permit?,
            };
            // Transient DB errors (restarts, schema not migrated yet) must not kill the worker.
            let timer = observability::metrics::CLAIM_DURATION
                .with_label_values(&[backend.kind().name()])
                .start_timer();
            let result = backend.claim_next(instance_id).await;
            timer.observe_duration();
            let run = match result {
                Ok(Some(run)) => run,
                Ok(None) => break,
                Err(err) => {
                    tracing::warn!(%err, "claiming a run failed, retrying");
                    break;
                }
            };
            let outstanding = claims.track();
            let (pool, registry) = (pool.clone(), registry.clone());
            let plugins = plugins.clone();
            let credential_key = credential_key.clone();
            let services = services.clone();
            let slot_finished = slot_finished.clone();
            let limits = limits.clone();
            let backend = backend.clone();
            let span = tracing::info_span!(target: "wormation", "run",
                run.id = %run.id, flow.id = %run.flow_id, tenant.id = %run.tenant_id,
                attempt = run.attempts);
            if let Some(parent) = &run.trace_parent {
                observability::set_parent(&span, parent);
            }
            tokio::spawn(
                async move {
                    {
                        let _slot = observability::metrics::occupy_slot();
                        let claim = run.claim();
                        let lease = backend.clone();
                        let heartbeat =
                            tokio_util::task::AbortOnDropHandle::new(tokio::spawn(async move {
                                loop {
                                    tokio::time::sleep(lease.heartbeat_interval()).await;
                                    if lease.heartbeat(claim).await.is_err() {
                                        tracing::warn!(run_id=%claim.id,"heartbeat failed");
                                    }
                                }
                            }));
                        wormation_db::team::AccessChannel::Worker
                            .scope(execute(
                                &pool,
                                &registry,
                                limits,
                                run,
                                credential_key.as_deref(),
                                &services,
                                &plugins,
                            ))
                            .await;
                        drop(heartbeat);
                        if backend.ack(claim).await.is_err() {
                            tracing::warn!(run_id=%claim.id,"lease release failed");
                        }
                    }
                    drop(outstanding);
                    drop(permit);
                    slot_finished.notify_one();
                }
                .instrument(span),
            );
        }

        // Waiting runs become due without a NOTIFY, so polling also covers them.
        tokio::select! {
            _ = shutdown.cancelled() => break,
            _ = slot_finished.notified() => {}
            notification = tokio::time::timeout(poll, backend.wait()) => {
                if let Ok(Err(err)) = notification {
                    tracing::warn!(%err, "listener error, falling back to polling");
                }
            }
        }
    }

    tracing::info!("waiting for in-flight runs");
    event_poller.abort();
    // Hand the connections over at once instead of after the runs in progress.
    stream_shutdown.cancel();
    let _ = event_streams.await;
    graphql_jobs.abort();
    trigger_samples.abort();
    git_jobs.abort();
    for task in fetchers {
        task.abort();
    }
    if let Some(task) = remote_directories {
        task.abort();
    }
    if let Some(task) = dashboard_queries {
        task.abort();
    }
    if let Some(task) = credential_jobs {
        task.abort();
    }
    if let Some(task) = assistant {
        task.abort();
    }
    let _ = slots.acquire_many(config.concurrency as u32).await;
    registration_shutdown.cancel();
    let _ = registration.await;
    if let Some(task) = metrics {
        task.abort();
    }
    Ok(())
}

async fn execute(
    pool: &PgPool,
    registry: &Registry,
    limits: Limits,
    run: queue::ClaimedRun,
    key: Option<&OpenKey>,
    services: &credential_resolver::Services,
    plugins: &wormation_plugin_host::tenant::Catalog,
) {
    let run_id = run.id;
    let claim = run.claim();
    tracing::info!(%run_id, flow_id = %run.flow_id, attempt = run.attempts, "run started");
    let credentials = credential_resolver::Resolver {
        pool,
        tenant: run.tenant_id,
        key,
        services,
    };
    let outcome = async {
        if !run
            .definition
            .0
            .nodes
            .iter()
            .any(|node| wormation_plugin_host::tenant::needs_catalog(&node.kind))
        {
            return executor::run(pool, registry, limits, run, &credentials).await;
        }
        let kinds = run
            .definition
            .0
            .nodes
            .iter()
            .map(|node| node.kind.as_str())
            .collect();
        let registry = match plugins
            .for_claim(claim)
            .registry_for_run(pool, run.tenant_id, registry, Some(&kinds))
            .await?
        {
            wormation_plugin_host::tenant::RunRegistry::Ready(registry) => registry,
            wormation_plugin_host::tenant::RunRegistry::Compiling {
                kinds,
                packages,
                message,
            } => {
                let waiting_node = run
                    .definition
                    .0
                    .nodes
                    .iter()
                    .find(|node| kinds.contains(&node.kind))
                    .map(|node| node.id.as_str());
                let pkg_list = packages.into_iter().collect::<Vec<_>>().join(", ");
                let reason = format!("Waiting for plugin {pkg_list} to compile: {message}");
                if let Some(node_id) = waiting_node {
                    let delay = chrono::Duration::seconds(i64::from(run.attempts.clamp(1, 5)));
                    let until = chrono::Utc::now() + delay;
                    queue::node_delayed(pool, claim, node_id, until, Some(&reason), true).await?;
                    tracing::info!(%run_id, node_id, %reason, "run waiting for plugin compilation");
                    return Ok(Outcome::Suspended);
                }
                anyhow::bail!("{reason}");
            }
        };
        executor::run(pool, &registry, limits, run, &credentials).await
    }
    .await
    .unwrap_or_else(|err| Outcome::Failed(format!("{err:#}")));
    let finished = match &outcome {
        Outcome::Succeeded => queue::finish(pool, claim, RunStatus::Succeeded, None).await,
        Outcome::Failed(err) => queue::finish(pool, claim, RunStatus::Failed, Some(err)).await,
        Outcome::Cancelled => {
            queue::finish(pool, claim, RunStatus::Cancelled, Some("cancelled by user")).await
        }
        Outcome::Suspended | Outcome::Finalized => Ok(()),
    };
    if let Err(err) = finished {
        tracing::error!(%run_id, %err, "failed to finish run");
    }
    match outcome {
        Outcome::Succeeded => tracing::info!(%run_id, "run succeeded"),
        Outcome::Suspended => tracing::info!(%run_id, "run waiting"),
        Outcome::Finalized => {}
        Outcome::Cancelled => tracing::info!(%run_id, "run cancelled"),
        Outcome::Failed(err) => tracing::warn!(%run_id, %err, "run failed"),
    }
}
