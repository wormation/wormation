//! Runs node components with a narrow host interface. The operator's Code
//! interpreter additionally receives restricted WASI for its standard library.

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsStr;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, ensure};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use wasmtime::{
    Cache, Config, Engine, Store, StoreLimits, StoreLimitsBuilder, UpdateDeadline,
    component::{Component, HasSelf, Linker, ResourceTable},
};
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};
use wormation_credentials::Resolved;
use wormation_nodes::{
    HttpOptions, Node, NodeContext, NodeDescriptor, NodeError, NodeResult, PortItems, Registry,
};
use wormation_triggers::callback;

mod bindings;
pub mod choices;
pub mod cli;
mod code;
#[cfg(all(feature = "plugin-dev-links", debug_assertions))]
pub mod dev;
pub mod dev_policy;
#[cfg(all(test, feature = "plugin-dev-links", debug_assertions))]
mod dev_transfers;
pub mod directories;
mod extended;
mod http;
pub mod icon;
pub mod installer;
mod lookup_schema;
pub mod lookups;
#[cfg(test)]
mod pilots;
pub mod protected;
mod telemetry;
pub mod tenant;
mod transfer;

include!(concat!(env!("OUT_DIR"), "/current.rs"));

use bindings::PreparedPlugin;
use wormation::node::{host, types};

const TICK: Duration = Duration::from_millis(10);
const MAX_COMPONENT_BYTES: u64 = 32 * 1024 * 1024;
const MAX_INPUT_BYTES: usize = 32 * 1024 * 1024;
const MAX_PORTS: usize = 64;

#[derive(Clone, Copy)]
pub struct Limits {
    pub timeout: Duration,
    pub memory: usize,
    pub output: usize,
    pub fuel: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(30),
            memory: 128 * 1024 * 1024,
            output: 32 * 1024 * 1024,
            fuel: 1_000_000_000,
        }
    }
}

pub struct Runtime {
    engine: Engine,
    linker: Linker<Call>,
    execution: Limits,
    http: http::Network,
    admin_ui_url: Option<String>,
}

impl Runtime {
    pub fn new(
        execution: Limits,
        http_options: HttpOptions,
        cache_config: Option<&Path>,
    ) -> Result<Arc<Self>> {
        let mut config = Config::new();
        config
            .wasm_component_model(true)
            .consume_fuel(true)
            .epoch_interruption(true);
        config.cache(Some(
            Cache::from_file(cache_config)
                .map_err(anyhow::Error::from)
                .context("read Wasmtime cache configuration")?,
        ));
        let engine = Engine::new(&config)?;
        let mut linker = Linker::new(&engine);
        Plugin::add_to_linker::<_, HasSelf<Call>>(&mut linker, |state| state)?;
        let runtime = Arc::new(Self {
            engine,
            linker,
            execution,
            http: http::Network::new(http_options),
            admin_ui_url: std::env::var("WORMATION_PUBLIC_BASE_URL")
                .ok()
                .and_then(|base| extended::admin_ui_origin(&base)),
        });
        let ticking = Arc::downgrade(&runtime);
        std::thread::Builder::new()
            .name("plugin-epoch".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(TICK);
                    let Some(runtime) = ticking.upgrade() else {
                        break;
                    };
                    runtime.engine.increment_epoch();
                }
            })?;
        Ok(runtime)
    }

    fn metadata_store(&self) -> Result<Store<Call>> {
        let mut limits = self.execution;
        limits.timeout = limits.timeout.min(Duration::from_millis(100));
        limits.fuel = limits.fuel.min(10_000_000);
        let mut store = Store::new(
            &self.engine,
            Call {
                store_limits: StoreLimitsBuilder::new()
                    .memory_size(limits.memory)
                    .memories(1)
                    .table_elements(16_384)
                    .tables(4)
                    .instances(256)
                    .trap_on_grow_failure(true)
                    .build(),
                deadline: Instant::now() + limits.timeout,
                mode: CallMode::Metadata,
                extended: None,
                response_limit: None,
                logs: 0,
                telemetry: telemetry::Events::default(),
                requests: 0,
                request_limit: 16,
                network_denial: None,
                wasi: WasiCtx::builder()
                    .allow_ip_name_lookup(false)
                    .allow_tcp(false)
                    .allow_udp(false)
                    .build(),
                resources: ResourceTable::new(),
            },
        );
        store.limiter(|call| &mut call.store_limits);
        store.set_fuel(limits.fuel)?;
        store.set_epoch_deadline(1);
        store.epoch_deadline_callback(|store| {
            let call = store.data();
            if Instant::now() >= call.deadline {
                return Err(wasmtime::Error::msg("plugin deadline exceeded"));
            }
            if let CallMode::Execute { cancel, .. } = &call.mode
                && cancel.is_cancelled()
            {
                return Err(wasmtime::Error::msg("plugin execution cancelled"));
            }
            Ok(UpdateDeadline::Continue(1))
        });
        Ok(store)
    }

    /// Validate and register one binary component. All exported kinds are added atomically.
    pub fn register_component(
        self: &Arc<Self>,
        registry: &mut Registry,
        bytes: &[u8],
        allow_http: &BTreeMap<String, HashSet<String>>,
    ) -> Result<()> {
        let compiled = self.compile(bytes)?;
        validate_forms(&compiled.descriptors)?;
        ensure!(
            !compiled.policies.values().any(extended::Policy::protected),
            "protected HTTP requires installation"
        );
        ensure!(
            !compiled.descriptors.iter().any(|d| d.trigger),
            "callback triggers require installation"
        );
        let nodes = compiled
            .descriptors
            .into_iter()
            .map(|descriptor| {
                let hosts = Arc::new(
                    allow_http
                        .get(descriptor.kind.as_ref())
                        .cloned()
                        .unwrap_or_default(),
                );
                Arc::new(ComponentNode {
                    protected: Vec::new(),
                    policy: compiled.policies.get(descriptor.kind.as_ref()).cloned(),
                    guest_kind: descriptor.kind.to_string(),
                    descriptor,
                    component: compiled.instance.clone(),
                    runtime: self.clone(),
                    dev_network: None,
                    dev: None,
                    installation: None,
                    claim: None,
                    hosts,
                    credential: false,
                    binding: None,
                }) as Arc<dyn Node>
            })
            .collect();
        registry.register_all(nodes).map_err(anyhow::Error::msg)
    }

    fn compile(&self, bytes: &[u8]) -> Result<Compiled> {
        self.compile_with(&self.linker, bytes)
    }

    fn compile_with(&self, linker: &Linker<Call>, bytes: &[u8]) -> Result<Compiled> {
        ensure!(
            bytes.len() as u64 <= MAX_COMPONENT_BYTES,
            "component exceeds 32 MiB"
        );
        let component = Component::from_binary(&self.engine, bytes)
            .map_err(anyhow::Error::from)
            .context("compile component")?;
        let image = component.image_range();
        let size = image.end.addr().saturating_sub(image.start.addr()) as u64;
        let instance = PreparedPlugin::new(linker, &component)?;
        let mut store = self.metadata_store()?;
        let guest = instance.instantiate(&mut store)?;
        let mut policies = BTreeMap::new();
        let descriptors = guest.call_descriptors(&mut store, &mut policies)?;
        ensure!(
            (1..=64).contains(&descriptors.len()),
            "declare between 1 and 64 node types"
        );
        let descriptors = descriptors
            .into_iter()
            .map(validate_descriptor)
            .collect::<Result<Vec<_>>>()?;
        for descriptor in &descriptors {
            ensure!(
                descriptor.config_schema.get("lookups").is_none()
                    || policies.contains_key(descriptor.kind.as_ref()),
                "declared lookups require protocol 0.3.0"
            );
            ensure!(
                descriptor.config_schema.get("protectedHttp").is_none()
                    || policies
                        .get(descriptor.kind.as_ref())
                        .is_some_and(extended::Policy::protected),
                "protected HTTP requires protocol 0.3.0"
            );
            ensure!(
                !descriptor.trigger
                    || policies
                        .get(descriptor.kind.as_ref())
                        .is_some_and(|p| p.requires.contains(callback::REQUIREMENT)),
                "callback triggers require protocol 0.3.0"
            );
            if choices::validate(&descriptor.config_schema)? {
                let policy = policies
                    .get_mut(descriptor.kind.as_ref())
                    .context("dependent choices require protocol 0.3.0")?;
                policy.requires.insert(choices::REQUIREMENT.into());
            }
        }
        let unique: HashSet<_> = descriptors
            .iter()
            .map(|descriptor| &descriptor.kind)
            .collect();
        ensure!(
            unique.len() == descriptors.len(),
            "component declares duplicate node kinds"
        );
        Ok(Compiled {
            size,
            policies,
            instance,
            descriptors,
        })
    }

    /// Only the operator-provided Code runtime gets restricted WASI for its
    /// standard library. Tenant and directory components keep the narrow linker.
    fn register_code(
        self: &Arc<Self>,
        registry: &mut Registry,
        bytes: &[u8],
        hosts: HashSet<String>,
    ) -> Result<()> {
        let mut linker = self.linker.clone();
        // The WASI standard library imports this newer exit function. Like
        // `exit`, it traps the guest without terminating the host process.
        let mut options = wasmtime_wasi::p2::bindings::sync::LinkOptions::default();
        options.cli_exit_with_code(true);
        wasmtime_wasi::p2::add_to_linker_with_options_sync(&mut linker, &options)?;
        let compiled = self.compile_with(&linker, bytes)?;
        ensure!(
            compiled.policies.is_empty(),
            "Code requires the 0.2.0 adapter"
        );
        let [mut descriptor]: [NodeDescriptor; 1] = compiled
            .descriptors
            .try_into()
            .map_err(|_| anyhow::anyhow!("Code component must export one node"))?;
        ensure!(
            descriptor.kind == "builtin.code",
            "expected the Wormation Code component"
        );
        descriptor.kind = "core.code".into();
        let node = Arc::new(ComponentNode {
            protected: Vec::new(),
            policy: None,
            guest_kind: "builtin.code".into(),
            descriptor,
            component: compiled.instance,
            runtime: self.clone(),
            dev_network: None,
            dev: None,
            installation: None,
            claim: None,
            hosts: Arc::new(hosts),
            credential: false,
            binding: None,
        });
        registry
            .register_version(1, node.clone())
            .map_err(anyhow::Error::msg)?;
        registry
            .register_version(2, Arc::new(code::CodeV2(node)))
            .map_err(anyhow::Error::msg)
    }
}

struct Compiled {
    /// Address space of the machine code and its data, not resident memory.
    size: u64,
    policies: BTreeMap<String, extended::Policy>,
    instance: PreparedPlugin,
    descriptors: Vec<NodeDescriptor>,
}

enum CallMode {
    Metadata,
    Execute {
        kind: String,
        node_id: String,
        run_id: String,
        cancel: CancellationToken,
        network: http::Network,
        hosts: Arc<HashSet<String>>,
        access: Option<Box<extended::Access>>,
        credential: Option<Box<Resolved>>,
        runtime: tokio::runtime::Handle,
    },
}

struct Call {
    extended: Option<extended::Execution>,
    response_limit: Option<usize>,
    store_limits: StoreLimits,
    deadline: Instant,
    mode: CallMode,
    logs: u8,
    telemetry: telemetry::Events,
    requests: u16,
    request_limit: u16,
    network_denial: Option<String>,
    wasi: WasiCtx,
    resources: ResourceTable,
}

impl types::Host for Call {}

impl WasiView for Call {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.resources,
        }
    }
}

impl host::Host for Call {
    fn log(&mut self, level: host::LogLevel, message: String) {
        let CallMode::Execute {
            kind,
            node_id,
            run_id,
            ..
        } = &self.mode
        else {
            return;
        };
        if matches!(level, host::LogLevel::Trace)
            && let Some(event) = message.strip_prefix("wormation:telemetry@1 ")
        {
            self.telemetry.accept(event);
            return;
        }
        if self.logs >= 32 {
            return;
        }
        self.logs += 1;
        let message = message
            .get(..message.floor_char_boundary(2048))
            .unwrap_or(&message);
        macro_rules! log {
            ($level:ident) => {
                tracing::$level!(plugin = kind, node = node_id, run = run_id, "{}", message)
            };
        }
        match level {
            host::LogLevel::Trace => log!(trace),
            host::LogLevel::Debug => log!(debug),
            host::LogLevel::Info => log!(info),
            host::LogLevel::Warn => log!(warn),
            host::LogLevel::Error => log!(error),
        }
    }

    fn http_fetch(&mut self, request: host::HttpRequest) -> Result<host::HttpResponse, String> {
        if self
            .extended
            .as_ref()
            .is_some_and(extended::Execution::protected)
        {
            return Err(protected::DENIED.into());
        }
        let CallMode::Execute {
            network,
            hosts,
            runtime,
            cancel,
            access,
            credential,
            ..
        } = &self.mode
        else {
            return Err("HTTP is available only during node execution".into());
        };
        if self.requests >= self.request_limit {
            return Err("plugin HTTP request limit reached".into());
        }
        self.requests += 1;
        let _scope = self.telemetry.current().map(tracing::Span::enter);
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        let fetch = async {
            if let Some(access) = access {
                let (mut network, hosts) = access.refresh(hosts, None).await?;
                if self.large_http() {
                    network.allow_large_bodies();
                }
                network
                    .fetch_limited(&hosts, request, credential.as_deref(), self.response_limit)
                    .await
            } else {
                network
                    .fetch_limited(hosts, request, credential.as_deref(), self.response_limit)
                    .await
            }
        };
        let result = runtime.block_on(async {
            tokio::select! {
                _ = cancel.cancelled() => Err("plugin execution cancelled".into()),
                result = tokio::time::timeout(remaining, fetch) => {
                    result.map_err(|_| "plugin HTTP deadline exceeded".to_owned())?
                }
            }
        });
        // Some guests translate every HTTP failure into a generic error.
        // Retain the host's explanation only if the guest also reports failure.
        if let Err(message) = &result
            && message.starts_with(HttpOptions::PLUGIN_DENIAL)
        {
            self.network_denial = Some(message.clone());
        }
        result
    }
}

/// For a node bound to a plugin credential type, never pass the host-owned
/// selection (a credential UUID); pass only the public connection data of an
/// exposed type. Other nodes keep their config unchanged.
fn guest_config(config: &Value, bound: bool, connection: Option<Value>) -> String {
    if !bound {
        return config.to_string();
    }
    let mut clean = config.clone();
    if let Some(fields) = clean.as_object_mut() {
        fields.remove("credential");
        if let Some(connection) = connection {
            fields.insert("credential".into(), connection);
        }
    }
    clean.to_string()
}

#[test]
fn guests_see_connection_data_but_never_the_credential_selection() {
    let config = serde_json::json!({"operation":"product.list","credential":"7f3c9a1e-0000-4000-8000-000000000001"});
    let connection =
        serde_json::json!({"origin":"https://shop.example","fields":{"platform":"paas"}});
    let seen: Value =
        serde_json::from_str(&guest_config(&config, true, Some(connection.clone()))).unwrap();
    assert_eq!(
        seen,
        serde_json::json!({"operation":"product.list","credential":connection})
    );
    let hidden: Value = serde_json::from_str(&guest_config(&config, true, None)).unwrap();
    assert_eq!(hidden, serde_json::json!({"operation":"product.list"}));
    // Generic `http_credential` nodes keep their config as before.
    assert_eq!(guest_config(&config, false, None), config.to_string());
}

type Owner<'a> = (
    &'a wormation_db::PgPool,
    wormation_db::Uuid,
    wormation_db::Uuid,
    Option<(wormation_db::Uuid, [u8; 32])>,
);

struct GrantedBinding {
    http_origin: Option<String>,
    /// The development link that owns this binding.
    dev: Option<wormation_db::Uuid>,
    pool: wormation_db::PgPool,
    tenant: wormation_db::Uuid,
    /// Bound credential type IDs and whether each is currently approved.
    types: Vec<(String, bool)>,
    required: bool,
    approved: bool,
}

/// The reviewed link revision and digest this registry loaded. Execution
/// verifies both against the live link and the run's admission binding.
#[derive(Clone)]
struct DevAuthority {
    pool: wormation_db::PgPool,
    tenant: wormation_db::Uuid,
    installation: wormation_db::Uuid,
    revision: wormation_db::Uuid,
    digest: [u8; 32],
    /// Why the compiled build no longer matches its reviewed policy.
    mismatch: Option<String>,
}

struct ComponentNode {
    protected: Vec<wormation_db::protected_http::Binding>,
    policy: Option<extended::Policy>,
    installation: Option<(wormation_db::PgPool, wormation_db::Uuid, wormation_db::Uuid)>,
    claim: Option<wormation_db::queue::Claim>,
    dev_network: Option<http::Network>,
    /// Plan 313: authority of a reviewed protocol 0.3 development build.
    dev: Option<DevAuthority>,
    guest_kind: String,
    descriptor: NodeDescriptor,
    component: PreparedPlugin,
    runtime: Arc<Runtime>,
    hosts: Arc<HashSet<String>>,
    credential: bool,
    binding: Option<GrantedBinding>,
}

impl ComponentNode {
    /// Decide before resolving any OAuth or external secrets. Provider IDs
    /// always take the version-specific link path, even after revocation.
    async fn uses_http_alternative(&self, id: wormation_db::Uuid) -> Result<bool, NodeError> {
        let Some(origin) = self.binding.as_ref().and_then(|b| b.http_origin.as_ref()) else {
            return Ok(false);
        };
        let (pool, tenant) = match (&self.installation, &self.dev) {
            (Some((pool, tenant, _)), _) => (pool, tenant),
            (None, Some(dev)) => (&dev.pool, &dev.tenant),
            _ => {
                return Err(NodeError::Config(
                    "HTTP alternatives require an installed or reviewed plugin".into(),
                ));
            }
        };
        let address = wormation_credentials::Address {
            tenant: *tenant,
            credential: id,
        };
        let meta = wormation_db::credentials::get(pool, address)
            .await
            .map_err(|_| NodeError::Execution("could not check credential type".into()))?
            .ok_or_else(|| NodeError::Config("missing credential".into()))?;
        if meta.kind.starts_with("plugin:") {
            return Ok(false);
        }
        let kind = Some(self.descriptor.kind.as_ref());
        let grant = match (&self.installation, &self.dev) {
            (None, Some(dev)) => {
                wormation_db::plugins_dev::for_request(
                    pool,
                    *tenant,
                    dev.installation,
                    dev.revision,
                    Some(id),
                    None,
                    kind,
                )
                .await
            }
            (Some((_, _, installation)), _) => {
                wormation_db::plugin_network::for_request(
                    pool,
                    *tenant,
                    *installation,
                    Some(id),
                    None,
                    kind,
                )
                .await
            }
            _ => Ok(None),
        }
        .map_err(|_| NodeError::Execution("could not validate HTTP alternative".into()))?;
        if !wormation_nodes::HTTP_CREDENTIALS.contains(&meta.kind.as_str())
            || meta.public_meta.get("origin") != Some(origin)
            || grant.is_none_or(|(hosts, _)| {
                !hosts
                    .iter()
                    .any(|h| origin.strip_prefix("https://") == Some(h.as_str()))
            })
        {
            return Err(NodeError::Config(
                "approve HTTP alternative and select a matching origin".into(),
            ));
        }
        Ok(true)
    }

    /// Tenant and installation of this build, plus the revision and digest of
    /// a development link.
    fn owner(&self) -> Option<Owner<'_>> {
        if let Some((pool, tenant, installation)) = &self.installation {
            return Some((pool, *tenant, *installation, None));
        }
        self.dev.as_ref().map(|d| {
            let build = Some((d.revision, d.digest));
            (&d.pool, d.tenant, d.installation, build)
        })
    }

    /// The node config as the guest sees it: the host-owned `credential`
    /// selection is replaced by the public connection data of an exposed
    /// credential type (plan 182), or removed.
    fn guest_config(&self, config: &Value, connection: Option<Value>) -> String {
        guest_config(config, self.binding.is_some(), connection)
    }
}

#[async_trait]
impl Node for ComponentNode {
    async fn allows_cached_output(&self, config: &Value) -> bool {
        let (Some((pool, tenant, installation)), Some(claim)) = (&self.installation, self.claim)
        else {
            return false;
        };
        if self.requires_credential_access() || self.check_config(config).is_err() {
            return false;
        }
        let active = |operation| {
            wormation_db::plugin_network::active_invocation(
                pool,
                *tenant,
                *installation,
                claim,
                &self.descriptor.kind,
                operation,
            )
        };
        if !active(None).await.unwrap_or(false) {
            return false;
        }
        if let Some(policy) = &self.policy {
            for operation in policy.operations() {
                if operation.starts_with("lookup:")
                    || operation.starts_with("choices:")
                    || operation == "http-alternative"
                {
                    continue;
                }
                if !active(Some(operation)).await.unwrap_or(false) {
                    return false;
                }
            }
        }
        let Some(id) = config["credential"].as_str().filter(|s| !s.is_empty()) else {
            return true;
        };
        let Ok(id) = id.parse() else { return false };
        // Check the exact installation and link before the worker resolves
        // an OAuth credential. Changes also invalidate pending fills.
        match self.uses_http_alternative(id).await {
            Err(_) => return false,
            Ok(true) => return true,
            Ok(false) => {}
        }
        let request = |recipe| {
            wormation_db::plugin_network::for_request(
                pool,
                *tenant,
                *installation,
                Some(id),
                recipe,
                None,
            )
        };
        if let Some(binding) = &self.binding {
            for (recipe, approved) in &binding.types {
                if *approved
                    && request(Some(recipe.as_str()))
                        .await
                        .is_ok_and(|r| r.is_some())
                    && wormation_db::plugin_links::allowed(pool, *tenant, id, recipe)
                        .await
                        .unwrap_or(false)
                    && wormation_db::plugins::granted_recipe(pool, *tenant, recipe)
                        .await
                        .is_ok_and(|grant| {
                            grant.is_some_and(|g| {
                                g.recipe
                                    .bindings
                                    .iter()
                                    .any(|b| b.kinds.contains(&self.guest_kind))
                            })
                        })
                {
                    return true;
                }
            }
            false
        } else {
            self.credential && request(None).await.is_ok_and(|r| r.is_some())
        }
    }

    fn requires_credential_access(&self) -> bool {
        self.policy
            .as_ref()
            .is_some_and(extended::Policy::protected)
    }

    fn additional_credentials(
        &self,
        config: &Value,
    ) -> Result<Vec<wormation_credentials::Reference>, String> {
        if self
            .policy
            .as_ref()
            .is_some_and(extended::Policy::protected)
        {
            return protected::selected(self, config).map(protected::references);
        }
        Ok(Vec::new())
    }

    fn allows_automatic_retry(&self) -> bool {
        self.policy
            .as_ref()
            .is_none_or(|policy| policy.automatic_retry)
    }

    fn runtime_kind(&self) -> &'static str {
        "wasm"
    }

    fn check_config_with_bindings(
        &self,
        config: &Value,
        bindings: &serde_json::Map<String, Value>,
    ) -> Result<(), String> {
        if !bindings.is_empty()
            && self
                .policy
                .as_ref()
                .is_some_and(extended::Policy::protected)
        {
            return Err(protected::DENIED.into());
        }
        self.check_config(config)
    }
    fn check_config(&self, config: &Value) -> Result<(), String> {
        if self
            .policy
            .as_ref()
            .is_some_and(extended::Policy::protected)
        {
            protected::selected(self, config)?;
        }
        if self
            .policy
            .as_ref()
            .is_some_and(|p| p.requires.contains(choices::REQUIREMENT))
        {
            choices::check(&self.descriptor.config_schema, config)?;
        }
        if self
            .policy
            .as_ref()
            .is_some_and(|p| p.requires.contains("required-http-credential"))
            && (!self.credential
                || !config["credential"]
                    .as_str()
                    .is_some_and(|s| s.parse::<wormation_db::Uuid>().is_ok()))
        {
            return Err("approve HTTP credential access and select a valid HTTP credential".into());
        }
        if let Some(declaration) =
            callback::Declaration::from_schema(&self.descriptor.config_schema)
        {
            declaration
                .resolve(&self.descriptor.kind, config)
                .map_err(|error| error.to_string())?;
        }
        if let Some(binding) = &self.binding {
            let value = &config["credential"];
            let selected = !value.is_null() && value != "";
            if (selected || binding.required) && !binding.approved {
                return Err(
                    "approve the plugin credential and its host in Manage capabilities".into(),
                );
            }
            if (binding.required || selected)
                && !value
                    .as_str()
                    .is_some_and(|s| s.parse::<wormation_db::Uuid>().is_ok())
            {
                return Err("select a valid plugin credential".into());
            }
        }
        Ok(())
    }
    fn descriptor(&self) -> NodeDescriptor {
        self.descriptor.clone()
    }

    fn output_ports(&self, config: &Value) -> Vec<String> {
        if !self.descriptor.dynamic_outputs {
            return self.descriptor.outputs.clone();
        }
        let ports = || -> Result<Vec<String>> {
            let mut store = self.runtime.metadata_store()?;
            let guest = self.component.instantiate(&mut store)?;
            let ports = guest.call_output_ports(
                &mut store,
                &self.guest_kind,
                &self.guest_config(config, None),
            )?;
            validate_ports(&ports)?;
            Ok(ports)
        };
        ports().unwrap_or_default()
    }

    async fn execute(&self, ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let runtime = self.runtime.clone();
        let component = self.component.clone();
        let descriptor = self.descriptor.clone();
        let guest_kind = self.guest_kind.clone();
        self.check_config(ctx.config).map_err(NodeError::Config)?;
        if let Some(dev) = &self.dev {
            // Check before credentials are resolved or the guest runs,
            // including after compilation waits, retries and resume.
            if ctx.run.tenant_id != Some(dev.tenant) {
                return Err(NodeError::Config("plugin tenant mismatch".into()));
            }
            if let Some(mismatch) = &dev.mismatch {
                return Err(NodeError::Execution(mismatch.clone()));
            }
            if self.policy.is_none() {
                return Err(NodeError::Execution(
                    "development build has no execution policy".into(),
                ));
            }
            if self
                .claim
                .is_some_and(|claim| ctx.run.run_id != claim.id.to_string())
            {
                return Err(NodeError::Execution(
                    "plugin invocation no longer active".into(),
                ));
            }
            extended::dev_authority(
                &dev.pool,
                dev.tenant,
                dev.installation,
                (dev.revision, dev.digest),
                self.claim,
                &descriptor.kind,
                None,
            )
            .await
            .map_err(NodeError::Execution)?;
        }
        if let Some((pool, tenant, installation)) = &self.installation
            && let Some(policy) = &self.policy
        {
            if ctx.run.tenant_id != Some(*tenant) {
                return Err(NodeError::Config("plugin tenant mismatch".into()));
            }
            let claim = self.claim.ok_or_else(|| {
                NodeError::Execution("installed plugin requires a worker claim".into())
            })?;
            if ctx.run.run_id != claim.id.to_string()
                || !wormation_db::plugin_network::active_invocation(
                    pool,
                    *tenant,
                    *installation,
                    claim,
                    &descriptor.kind,
                    None,
                )
                .await
                .map_err(|_| NodeError::Execution("could not check plugin invocation".into()))?
            {
                return Err(NodeError::Execution(
                    "plugin invocation no longer active".into(),
                ));
            }
            for operation in policy.operations() {
                // Lookups run in separate jobs. The HTTP alternative is
                // checked below when the node uses a native HTTP credential.
                if operation.starts_with("lookup:")
                    || operation.starts_with("choices:")
                    || operation == "http-alternative"
                {
                    continue;
                }
                if !wormation_db::plugin_network::active_invocation(
                    pool,
                    *tenant,
                    *installation,
                    claim,
                    &descriptor.kind,
                    Some(operation),
                )
                .await
                .map_err(|_| NodeError::Execution("could not check transfer approval".into()))?
                {
                    return Err(NodeError::Config(format!(
                        "missing {operation} approval for this installation and kind"
                    )));
                }
            }
        }
        // With `hosts_from_credentials`, the selected credential's host joins
        // the approved hosts for this execution only.
        let mut credential_host = None;
        let mut recipe_id = None;
        let mut http_alternative = false;
        // Public connection data for exposed plugin credential types.
        let mut connection = None;
        let protected = self
            .policy
            .as_ref()
            .is_some_and(extended::Policy::protected);
        let credential = if protected {
            None
        } else if self.credential || self.binding.is_some() {
            match ctx
                .config
                .get("credential")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
            {
                Some(id) => {
                    let id = id
                        .parse()
                        .map_err(|_| NodeError::Config("select a valid HTTP credential".into()))?;
                    // Check the link and current grant before resolving: an
                    // OAuth type exchanges its client secret during resolve.
                    http_alternative = self.uses_http_alternative(id).await?;
                    let grant = match self.binding.as_ref().filter(|_| !http_alternative) {
                        Some(binding) => {
                            // The selected credential decides which bound type applies.
                            let mut recipe = None;
                            for (id_type, approved) in &binding.types {
                                if *approved
                                    && wormation_db::plugin_links::allowed(
                                        &binding.pool,
                                        binding.tenant,
                                        id,
                                        id_type,
                                    )
                                    .await
                                    .map_err(|_| {
                                        NodeError::Execution(
                                            "could not check credential link".into(),
                                        )
                                    })?
                                {
                                    recipe = Some(id_type);
                                    break;
                                }
                            }
                            let recipe = recipe.ok_or_else(|| {
                                NodeError::Config("incompatible plugin credential".into())
                            })?;
                            recipe_id = Some(recipe.clone());
                            Some(
                                match binding.dev {
                                    Some(link) => {
                                        wormation_db::plugins::granted_dev_recipe(
                                            &binding.pool,
                                            binding.tenant,
                                            link,
                                            recipe,
                                        )
                                        .await
                                    }
                                    None => {
                                        wormation_db::plugins::granted_recipe(
                                            &binding.pool,
                                            binding.tenant,
                                            recipe,
                                        )
                                        .await
                                    }
                                }
                                .map_err(|_| {
                                    NodeError::Execution("could not check plugin grant".into())
                                })?
                                .filter(|g| {
                                    g.recipe
                                        .bindings
                                        .iter()
                                        .any(|b| b.kinds.contains(&guest_kind))
                                })
                                .ok_or_else(|| {
                                    NodeError::Config("plugin credential grant unavailable".into())
                                })?,
                            )
                        }
                        None => None,
                    };
                    let mut resolved = ctx
                        .credentials
                        .resolve(id)
                        .await
                        .map_err(|error| NodeError::Execution(error.to_string()))?;
                    if let Some(grant) = grant {
                        if !resolved.kind.starts_with("plugin:") {
                            return Err(NodeError::Config("incompatible plugin credential".into()));
                        }
                        let definition = &grant.recipe.definition;
                        let mut http = definition
                            .http(&resolved, grant.destinations())
                            .map_err(NodeError::Config)?;
                        if self.policy.is_some() {
                            let base = definition
                                .service_path(&resolved)
                                .map_err(NodeError::Config)?;
                            if !base.is_empty() {
                                http.public.insert(
                                    wormation_credentials::plugin::SERVICE_PATH_FIELD.into(),
                                    base.into(),
                                );
                            }
                        }
                        let origin = http.public.get("origin").cloned().unwrap_or_default();
                        if grant.hosts_from_credentials
                            && reqwest::Url::parse(&origin).is_ok_and(|url| url.port().is_none())
                        {
                            credential_host = origin.strip_prefix("https://").map(str::to_owned);
                        }
                        if definition.expose {
                            connection = Some(definition.projection(&resolved, &origin));
                        }
                        resolved = http;
                    } else if http_alternative {
                        if !wormation_nodes::HTTP_CREDENTIALS.contains(&resolved.kind.as_str())
                            || resolved.public.get("origin")
                                != self.binding.as_ref().and_then(|b| b.http_origin.as_ref())
                        {
                            return Err(NodeError::Config("incompatible HTTP credential".into()));
                        }
                    } else if !descriptor.credentials.iter().any(|field| {
                        field.field == "credential" && field.types.contains(&resolved.kind.as_str())
                    }) {
                        return Err(NodeError::Config("incompatible HTTP credential".into()));
                    }
                    Some(Box::new(resolved))
                }
                None => None,
            }
        } else {
            None
        };
        let mut hosts = self.hosts.clone();
        let network = if let Some((pool, tenant, installation)) = &self.installation {
            let (approved, ranges) =
                wormation_db::plugin_network::for_node(pool, *tenant, *installation)
                    .await
                    .map_err(|_| {
                        NodeError::Execution("could not load plugin network policy".into())
                    })?
                    .ok_or_else(|| {
                        NodeError::Config("plugin version is no longer enabled".into())
                    })?;
            Arc::make_mut(&mut hosts).retain(|host| approved.contains(host));
            http::Network::scoped(ranges)
        } else if let Some(dev) = &self.dev {
            // Private addresses need the tenant network allowlist, even if
            // this worker would permit them for other development links.
            let (approved, ranges) = wormation_db::plugins_dev::for_request(
                &dev.pool,
                dev.tenant,
                dev.installation,
                dev.revision,
                None,
                None,
                None,
            )
            .await
            .map_err(|_| NodeError::Execution("could not load plugin network policy".into()))?
            .ok_or_else(|| NodeError::Execution(wormation_nodes::DEV_BUILD_CHANGED.into()))?;
            Arc::make_mut(&mut hosts).retain(|host| approved.contains(host));
            http::Network::scoped(ranges)
        } else {
            self.dev_network
                .clone()
                .unwrap_or_else(|| runtime.http.clone())
        };
        let authority = self.owner();
        let access =
            authority
                .filter(|_| self.policy.is_some())
                .map(|(pool, tenant, installation, dev)| {
                    Box::new(extended::Access {
                        pool: pool.clone(),
                        tenant,
                        installation,
                        dev,
                        claim: self.claim,
                        kind: descriptor.kind.to_string(),
                        credential: credential
                            .as_ref()
                            .and_then(|_| ctx.config["credential"].as_str()?.parse().ok()),
                        recipe: recipe_id,
                        http_alternative,
                        forge_operation: self
                            .policy
                            .as_ref()
                            .and_then(extended::Policy::forge)
                            .map(|f| f.operation),
                        credential_host: credential_host.clone(),
                    })
                });
        if let Some(host) = credential_host {
            Arc::make_mut(&mut hosts).insert(host);
        }
        let call = CallMode::Execute {
            kind: descriptor.kind.to_string(),
            node_id: ctx.node_id.to_owned(),
            run_id: ctx.run.run_id.to_owned(),
            cancel: ctx.cancellation.clone(),
            network,
            hosts,
            access,
            credential,
            runtime: tokio::runtime::Handle::current(),
        };
        let config = if protected {
            let binding = protected::selected(self, ctx.config).map_err(NodeError::Config)?;
            let mut target = binding.target.clone();
            if self.descriptor.config_schema["protectedHttp"].is_array() {
                if let Some(fields) = target.as_object_mut() {
                    fields.remove("challenge");
                }
                target["action"] = serde_json::json!(binding.action);
            } else if let Some(fields) = target.as_object_mut() {
                fields.retain(|key, _| {
                    matches!(
                        key.as_str(),
                        "baseUrl" | "repo" | "owner" | "account" | "name" | "scopes"
                    )
                });
            }
            target.to_string()
        } else {
            self.guest_config(ctx.config, connection)
        };
        if let Some(policy) = &self.policy {
            return extended::execute(self, policy, ctx, config, call).await;
        }
        let run_input = ctx.run.input.to_string();
        let mut bytes = config.len() + run_input.len();
        if bytes > MAX_INPUT_BYTES {
            return Err(NodeError::Execution("plugin input exceeds 32 MiB".into()));
        }
        let input_count = ctx.inputs.values().map(Vec::len).sum::<usize>();
        let mut inputs = Vec::new();
        for (port, items) in ctx.inputs {
            let items = Value::Array(items).to_string();
            bytes = bytes.saturating_add(items.len());
            if bytes > MAX_INPUT_BYTES {
                return Err(NodeError::Execution("plugin input exceeds 32 MiB".into()));
            }
            inputs.push(types::PortItems { port, items });
        }
        let context = types::Context {
            node_id: ctx.node_id.to_owned(),
            run_id: ctx.run.run_id.to_owned(),
            config,
            run_input,
            inputs,
            resumed: ctx.resumed,
        };
        let operation = telemetry::operation(&descriptor.config_schema, ctx.config);
        let parent = tracing::info_span!(target: "wormation", "plugin.operation",
            wormation.plugin.kind = %guest_kind, wormation.plugin.operation = %operation,
            wormation.plugin.input.count = input_count as i64, wormation.plugin.output.count = tracing::field::Empty,
            wormation.plugin.request.count = tracing::field::Empty, wormation.plugin.platform = tracing::field::Empty,
            wormation.plugin.batch = tracing::field::Empty, wormation.plugin.execute_once = tracing::field::Empty,
            wormation.plugin.fallback.count = tracing::field::Empty, error.type = tracing::field::Empty,
            otel.status_code = tracing::field::Empty);
        tokio::task::spawn_blocking(move || {
            let _entered = parent.enter();
            let started = Instant::now();
            let result = execute_component(
                &runtime,
                component,
                call,
                descriptor,
                &guest_kind,
                context,
                &operation,
            );
            let outcome = match &result {
                Ok(NodeResult::Output(items)) => {
                    parent.record(
                        "wormation.plugin.output.count",
                        items.values().map(Vec::len).sum::<usize>() as i64,
                    );
                    "success"
                }
                Ok(_) => "suspended",
                Err(NodeError::Config(_)) => "configuration_error",
                Err(_) => "execution_error",
            };
            if result.is_err() {
                parent
                    .record("error.type", outcome)
                    .record("otel.status_code", "ERROR");
            }
            wormation_observability::metrics::plugin_operation(
                &operation,
                outcome,
                started.elapsed().as_secs_f64(),
            );
            tracing::debug!(
                operation,
                outcome,
                traceparent = wormation_observability::trace_parent(),
                "plugin finished"
            );
            result
        })
        .await
        .map_err(|error| NodeError::Execution(format!("plugin task failed: {error}")))?
    }
}

fn execute_component(
    runtime: &Runtime,
    component: PreparedPlugin,
    call: CallMode,
    descriptor: NodeDescriptor,
    guest_kind: &str,
    context: types::Context,
    operation: &str,
) -> Result<NodeResult, NodeError> {
    let mut store = runtime.metadata_store().map_err(trap)?;
    let guest = component.instantiate(&mut store).map_err(trap)?;
    let ports = if descriptor.dynamic_outputs {
        let ports = guest
            .call_output_ports(&mut store, guest_kind, &context.config)
            .map_err(trap)?;
        validate_ports(&ports).map_err(trap)?;
        ports
    } else {
        descriptor.outputs
    };
    // Instantiation and port discovery are metadata calls on both adapters.
    // They never get execution capabilities such as HTTP access.
    store.data_mut().mode = call;
    store.data_mut().deadline = Instant::now() + runtime.execution.timeout;
    store.set_fuel(runtime.execution.fuel).map_err(trap)?;
    let result = guest.call_execute(&mut store, guest_kind, &context);
    let events = &store.data().telemetry;
    tracing::Span::current()
        .record(
            "wormation.plugin.request.count",
            i64::from(store.data().requests),
        )
        .record(
            "wormation.plugin.fallback.count",
            i64::from(events.fallbacks),
        );
    wormation_observability::metrics::plugin_work(
        operation,
        store.data().requests,
        events.fallbacks,
        events.items,
    );
    if !matches!(&result, Ok(Ok(_)))
        && let Some(message) = store.data_mut().network_denial.take()
    {
        return Err(NodeError::Execution(message));
    }
    match result.map_err(trap)? {
        Err(types::NodeError::Config(mut message)) => {
            message.truncate(message.floor_char_boundary(2048));
            Err(NodeError::Config(message))
        }
        Err(types::NodeError::Execution(mut message)) => {
            message.truncate(message.floor_char_boundary(2048));
            Err(NodeError::Execution(message))
        }
        Ok(types::NodeResult::Suspend(value)) => {
            let until = DateTime::parse_from_rfc3339(&value)
                .map_err(|_| NodeError::Execution("plugin returned an invalid wake time".into()))?;
            Ok(NodeResult::Suspend {
                until: until.with_timezone(&Utc),
            })
        }
        Ok(types::NodeResult::Output(output)) => {
            let mut items = PortItems::new();
            let mut bytes = 0usize;
            for entry in output {
                if !ports.contains(&entry.port) || items.contains_key(&entry.port) {
                    return Err(NodeError::Execution(format!(
                        "unexpected plugin output port `{}`",
                        entry.port
                    )));
                }
                bytes = bytes.saturating_add(entry.items.len());
                if bytes > runtime.execution.output {
                    return Err(NodeError::Execution(
                        "plugin output exceeded its byte limit".into(),
                    ));
                }
                let values: Vec<Value> = serde_json::from_str(&entry.items).map_err(|error| {
                    NodeError::Execution(format!("invalid plugin item array: {error}"))
                })?;
                if values.iter().any(|value| !value.is_object()) {
                    return Err(NodeError::Execution(
                        "plugin output items must be JSON objects".into(),
                    ));
                }
                items.insert(entry.port, values);
            }
            Ok(NodeResult::Output(items))
        }
    }
}

fn trap(error: impl std::fmt::Display) -> NodeError {
    NodeError::Execution(format!("plugin failed: {error:#}"))
}

fn validate_descriptor(d: types::Descriptor) -> Result<NodeDescriptor> {
    let reserved = [
        "core",
        "trigger",
        "ai",
        "vector",
        "tenantpkg",
        "devlink",
        "integration",
    ];
    let segments: Vec<_> = d.kind.split('.').collect();
    ensure!(
        d.kind.len() <= 100
            && segments.len() >= 2
            && !reserved.contains(&segments[0])
            && segments.iter().all(|part| valid_identifier(part)),
        "invalid or reserved plugin node kind `{}`",
        d.kind
    );
    ensure!(
        !d.display_name.trim().is_empty() && d.display_name.len() <= 120,
        "invalid plugin display name"
    );
    ensure!(
        d.category.len() <= 100 && d.description.len() <= 2048 && d.icon.len() <= 64,
        "plugin descriptor text is too long"
    );
    validate_ports(&d.inputs)?;
    validate_ports(&d.outputs)?;
    ensure!(
        d.config_schema.len() <= 32 * 1024,
        "plugin form exceeds 32 KiB"
    );
    let config_schema: Value =
        serde_json::from_str(&d.config_schema).context("read plugin form JSON")?;
    ensure!(
        config_schema.get("fields").is_some_and(Value::is_array),
        "plugin form requires a fields array"
    );
    Ok(NodeDescriptor {
        kind: d.kind.into(),
        display_name: d.display_name.into(),
        category: d.category.into(),
        description: d.description.into(),
        icon: d.icon.into(),
        inputs: d.inputs,
        outputs: d.outputs,
        dynamic_outputs: d.dynamic_outputs,
        trigger: config_schema.get(callback::SCHEMA_KEY).is_some(),
        config_schema,
        credentials: &[],
    })
}

// Check at admission, not when recompiling previously installed packages:
// one bad legacy form must not make the entire tenant catalog unavailable.
fn validate_forms(descriptors: &[NodeDescriptor]) -> Result<()> {
    for descriptor in descriptors {
        validate_fields(&descriptor.config_schema)
            .with_context(|| format!("invalid plugin form for {}", descriptor.kind))?;
    }
    Ok(())
}

fn validate_fields(schema: &Value) -> Result<()> {
    let fields = schema["fields"]
        .as_array()
        .context("expected fields array")?;
    for (index, field) in fields.iter().enumerate() {
        for key in ["name", "type"] {
            ensure!(
                field[key].as_str().is_some_and(|s| !s.trim().is_empty()),
                "field {index} requires a nonempty string {key}"
            );
        }
        if let Some(options) = field.get("options") {
            ensure!(
                options.as_array().is_some_and(|values| values
                    .iter()
                    .all(|v| { v["value"].is_string() && v["label"].is_string() })),
                "field {index} requires options with string labels and values"
            );
        }
    }
    Ok(())
}

#[test]
fn malformed_forms_are_rejected_but_future_controls_remain_loadable() {
    use serde_json::json;
    for field in [
        Value::Null,
        json!({"type":"string"}),
        json!({"name":"mode","type":"select","options":[null]}),
    ] {
        assert!(validate_fields(&json!({"fields":[field]})).is_err());
    }
    assert!(validate_fields(&json!({"fields":[{"name":"color","type":"guestColor"}]})).is_ok());
}

fn validate_ports(ports: &[String]) -> Result<()> {
    ensure!(ports.len() <= MAX_PORTS, "too many plugin ports");
    let mut unique = HashSet::new();
    for port in ports {
        ensure!(
            port.len() <= 64 && valid_identifier(port) && unique.insert(port),
            "invalid or repeated port `{port}`"
        );
    }
    Ok(())
}

fn valid_identifier(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

/// Loads directory plugins only when configured. An invalid component does not
/// prevent other components or built-ins from running.
pub fn load_directory(registry: &mut Registry, http: HttpOptions) -> Result<()> {
    let mut paths = match std::env::var_os("WORMATION_PLUGIN_DIR").filter(|value| !value.is_empty())
    {
        Some(directory) => std::fs::read_dir(directory)?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<std::io::Result<Vec<_>>>()?,
        None => Vec::new(),
    };
    let code = std::env::var_os("WORMATION_CODE_COMPONENT").filter(|value| !value.is_empty());
    paths.retain(|path| path.extension() == Some(OsStr::new("wasm")));
    if paths.is_empty() && code.is_none() {
        return Ok(());
    }
    paths.sort_unstable();
    let limits = Limits {
        timeout: Duration::from_millis(env_limit("WORMATION_PLUGIN_TIMEOUT_MS", 30_000, 120_000)?),
        memory: env_limit("WORMATION_PLUGIN_MAX_MEMORY_MB", 128, 512)? as usize * 1024 * 1024,
        output: env_limit("WORMATION_PLUGIN_MAX_OUTPUT_MB", 32, 128)? as usize * 1024 * 1024,
        ..Limits::default()
    };
    let cache = std::env::var_os("WORMATION_PLUGIN_CACHE_CONFIG").filter(|value| !value.is_empty());
    let runtime = Runtime::new(limits, http, cache.as_deref().map(Path::new))?;
    let hosts =
        http::parse_allowlist(&std::env::var("WORMATION_PLUGIN_HTTP_ALLOW").unwrap_or_default())?;
    if let Some(path) = code {
        tracing::info!(component = %Path::new(&path).display(), "loading Code node runtime");
        let bytes = read_component(Path::new(&path)).context("read Code node component")?;
        runtime
            .register_code(
                registry,
                &bytes,
                hosts.get("core.code").cloned().unwrap_or_default(),
            )
            .context("register Code node component")?;
    }
    for path in paths {
        match read_component(&path)
            .and_then(|bytes| runtime.register_component(registry, &bytes, &hosts))
        {
            Ok(()) => tracing::info!(plugin = %path.display(), "loaded component"),
            Err(error) => {
                tracing::warn!(plugin = %path.display(), %error, "skipping invalid component")
            }
        }
    }
    Ok(())
}

fn read_component(path: &Path) -> Result<Vec<u8>> {
    let metadata = path.metadata()?;
    ensure!(
        metadata.is_file() && metadata.len() <= MAX_COMPONENT_BYTES,
        "expected a binary component of up to 32 MiB"
    );
    Ok(std::fs::read(path)?)
}

fn env_limit(name: &str, default: u64, max: u64) -> Result<u64> {
    let value = std::env::var(name)
        .ok()
        .filter(|value| !value.is_empty())
        .map(|value| value.parse::<u64>())
        .transpose()
        .with_context(|| format!("invalid {name}"))?
        .unwrap_or(default);
    ensure!(
        (1..=max).contains(&value),
        "{name} must be between 1 and {max}"
    );
    Ok(value)
}
