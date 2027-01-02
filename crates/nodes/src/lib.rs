//! Node abstraction executed by workers. Built-in nodes live here; WASM
//! plugin nodes (see `wormation-plugin-sdk`) are adapted to the same trait.
//!
//! Nodes exchange lists of items (JSON objects) over named ports; see
//! `wormation_engine` for the graph model.

mod builtin;
mod json_template;
mod parameters;
mod util;

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;
use wormation_credentials::CredentialResolver;
use wormation_engine::{MAIN_PORT, NodeCatalog};

pub mod binary;

pub use builtin::http_auth::{
    HTTP_CREDENTIALS, apply as apply_http_credential, forge_types, redact_json as redact_http_json,
};
pub use builtin::log::preview_log;
pub use builtin::mapping::{preview_mapping, preview_mapping_in_zone};
pub use builtin::mcp::{discover_mcp_tools, inspect_mcp_server, try_mcp_tool};
pub use builtin::network::NetworkPolicy;
pub use builtin::parsers::{preview_document, xml_text, xml_values};
pub use builtin::{HttpOptions, SHELL_KIND, download_metadata, is_public};
pub use builtin::{Lookup, LookupResult};
pub use json_template::JsonTemplate;
pub use parameters::{execute_with_parameters, has_parameter_expressions, parameter_input_port};
pub use wormation_engine::MAIN_PORT as MAIN;

/// A list of items; every item is a JSON object.
pub type Items = Vec<Value>;
/// Items keyed by port name.
pub type PortItems = BTreeMap<String, Items>;

/// An item on a declared input port (both indexes are zero-based).
pub type InputItem = (usize, usize);

/// Input items that contributed to an output row. The common single-input and
/// two-input cases are stored inline.
#[derive(Debug, PartialEq, Eq)]
pub enum ItemParents {
    One(InputItem),
    Two([InputItem; 2]),
    Many(Box<[InputItem]>),
}

impl ItemParents {
    pub fn as_slice(&self) -> &[InputItem] {
        match self {
            Self::One(item) => std::slice::from_ref(item),
            Self::Two(items) => items,
            Self::Many(items) => items,
        }
    }
}
pub type PortParents = BTreeMap<String, Vec<ItemParents>>;

/// A no-op when the run does not use linked references.
pub struct OutputSources(Option<PortParents>);

impl OutputSources {
    pub fn record(&mut self, output: &str, parent: InputItem, other: Option<InputItem>) {
        let parents = match other {
            Some(other) => ItemParents::Two([parent, other]),
            None => ItemParents::One(parent),
        };
        self.push(output, parents);
    }

    pub fn record_many(&mut self, output: &str, items: &[InputItem]) {
        if self.track()
            && let Some(parents) = match items {
                [] => None,
                [one] => Some(ItemParents::One(*one)),
                [first, second] => Some(ItemParents::Two([*first, *second])),
                many => Some(ItemParents::Many(many.into())),
            }
        {
            self.push(output, parents);
        }
    }

    fn push(&mut self, output: &str, parents: ItemParents) {
        if let Some(ports) = &mut self.0 {
            if let Some(rows) = ports.get_mut(output) {
                rows.push(parents);
            } else {
                ports.insert(output.to_owned(), vec![parents]);
            }
        }
    }

    pub fn track(&self) -> bool {
        self.0.is_some()
    }
}

pub struct LineageContext<'a> {
    pub linked: wormation_expr::LinkedItems<'a>,
    pub parents: &'a mut PortParents,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ItemError {
    pub item: Value,
    pub error: String,
    /// Input port ordinal and row index, when the failed row may be forwarded.
    pub origin: Option<InputItem>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DedupBatch {
    /// One serialized scalar key for each item, in the same order.
    pub keys: Vec<String>,
    pub items: Items,
    pub policy: wormation_engine::state::DedupPolicy,
    pub generation: i32,
}

/// What a node execution produced.
#[derive(Debug, Clone, PartialEq)]
pub enum NodeResult {
    /// Items per output port. Ports may be missing or empty; downstream nodes
    /// connected only to empty ports are skipped.
    Output(PortItems),
    Log {
        output: PortItems,
        summary: wormation_engine::log::LogSummary,
    },
    OutputWithErrors {
        output: PortItems,
        errors: Vec<ItemError>,
    },
    Respond {
        response: wormation_triggers::WebhookResponse,
        output: PortItems,
    },
    /// Pause the run until `until`, then execute the node again with
    /// `NodeContext::resumed` set.
    Suspend {
        until: DateTime<Utc>,
    },
    /// Ask the worker to open or resume a human approval for this batch.
    Approval {
        approver_email: String,
        prompt: String,
        timeout_seconds: i32,
        review: Option<Box<wormation_engine::approval::Stored>>,
        items: Items,
    },
    /// Ask the worker to enqueue saved sub-flows through the run queue.
    CallFlow {
        target: wormation_triggers::subflow::Target,
        wait: bool,
        inputs: Vec<Value>,
    },
    /// Ask the worker to claim keys and checkpoint the accepted items together.
    Deduplicate(DedupBatch),
    State(wormation_engine::state::Batch),
    /// Ask the worker to execute internal table reads or a fenced write batch.
    InternalTable(wormation_engine::internal_table::Batch),
    /// Ask the worker to access the current run's durable file workspace.
    Workspace(wormation_engine::workspace::Action),
    /// Ask the worker to operate on an HTTPS Git checkout in this run.
    WorkflowGit(wormation_engine::workflow_git::Request),
    Ai {
        output: PortItems,
        errors: Vec<ItemError>,
        usage: wormation_ai::Usage,
    },
    /// The host has already committed the waiting transition.
    Parked,
}

impl NodeResult {
    pub fn main(items: Items) -> Self {
        Self::Output(BTreeMap::from([(MAIN_PORT.to_owned(), items)]))
    }

    pub fn with_errors(output: PortItems, errors: Vec<ItemError>) -> Self {
        if errors.is_empty() {
            Self::Output(output)
        } else {
            Self::OutputWithErrors { output, errors }
        }
    }
}

/// Plan 313: a run met a development build other than the one it was
/// admitted with. Never retried; earlier effects are never replayed.
pub const DEV_BUILD_CHANGED: &str = "Development build changed. Start a new run.";

#[derive(Debug, thiserror::Error)]
pub enum NodeError {
    #[error("invalid config: {0}")]
    Config(String),
    #[error("{0}")]
    Execution(String),
}

impl NodeError {
    pub fn item(index: usize, err: impl std::fmt::Display) -> Self {
        Self::Execution(format!("item {index}: {err}"))
    }
}

impl From<wormation_expr::ExprError> for NodeError {
    fn from(err: wormation_expr::ExprError) -> Self {
        Self::Execution(err.to_string())
    }
}

/// Facts about the run a node executes in.
#[derive(Debug, Clone, Copy)]
pub struct RunInfo<'a> {
    pub timezone: chrono_tz::Tz,
    pub run_id: &'a str,
    pub tenant_id: Option<uuid::Uuid>,
    /// True for a manual run, including editor tests.
    pub manual: bool,
    /// Run input (what the trigger received).
    pub input: &'a Value,
    pub variables: &'a Value,
}

pub struct ExpressionInputs<'a> {
    pub outputs: Option<&'a BTreeMap<String, Vec<Value>>>,
    pub kv: &'a BTreeMap<String, Value>,
}

pub struct NodeContext<'a> {
    pub node_id: &'a str,
    pub config: &'a Value,
    /// Items per input port, gathered from active incoming edges.
    pub inputs: PortItems,
    pub run: RunInfo<'a>,
    /// True when the node suspended earlier and is now executed again.
    pub resumed: bool,
    pub credentials: &'a dyn CredentialResolver,
    pub collect_item_errors: bool,
    pub cancellation: tokio_util::sync::CancellationToken,
    pub node_outputs: Option<ExpressionInputs<'a>>,
    pub lineage: Option<LineageContext<'a>>,
    pub ai: Option<&'a dyn wormation_ai::Runtime>,
}

impl NodeContext<'_> {
    /// Takes the items of the `main` input.
    pub fn take_main(&mut self) -> Items {
        self.inputs.remove(MAIN_PORT).unwrap_or_default()
    }

    /// For nodes that return every main input unchanged, in input order.
    pub fn pass_through_main(&mut self) -> Items {
        let items = self.take_main();
        let mut sources = self.output_sources();
        if sources.track() {
            for index in 0..items.len() {
                sources.record(MAIN_PORT, (0, index), None);
            }
            self.record_sources(sources);
        }
        items
    }

    pub fn scope(&self) -> wormation_expr::Scope<'_> {
        let mut scope = wormation_expr::Scope::bare(self.run.run_id, self.run.input);
        scope.node_outputs = self.node_outputs.as_ref().and_then(|i| i.outputs);
        scope.kv = self.node_outputs.as_ref().map(|i| i.kv);
        scope.variables = self.run.variables;
        scope.timezone = self.run.timezone;
        scope.linked_items = self.lineage.as_ref().map(|lineage| lineage.linked);
        scope
    }

    pub fn output_sources(&self) -> OutputSources {
        OutputSources(self.lineage.as_ref().map(|_| PortParents::new()))
    }

    pub fn record_sources(&mut self, sources: OutputSources) {
        if let (Some(lineage), Some(parents)) = (&mut self.lineage, sources.0) {
            *lineage.parents = parents;
        }
    }

    pub fn item_error(
        &self,
        errors: &mut Vec<ItemError>,
        index: usize,
        item: &Value,
        error: impl std::fmt::Display,
    ) -> Result<(), NodeError> {
        self.item_error_from(errors, (0, index), item, error)
    }

    pub fn item_error_from(
        &self,
        errors: &mut Vec<ItemError>,
        origin: InputItem,
        item: &Value,
        error: impl std::fmt::Display,
    ) -> Result<(), NodeError> {
        let error = NodeError::item(origin.1, error);
        if !self.collect_item_errors {
            return Err(error);
        }
        errors.push(ItemError {
            item: item.clone(),
            error: error.to_string(),
            origin: item.is_object().then_some(origin),
        });
        Ok(())
    }
}

/// Static description of a node type, used by validation and the editor.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeDescriptor {
    pub kind: Cow<'static, str>,
    pub display_name: Cow<'static, str>,
    pub category: Cow<'static, str>,
    pub description: Cow<'static, str>,
    /// Lucide icon name (kebab-case), e.g. `globe`.
    pub icon: Cow<'static, str>,
    pub inputs: Vec<String>,
    /// Static outputs; see `dynamic_outputs`.
    pub outputs: Vec<String>,
    /// Output ports depend on the config (`Node::output_ports`).
    pub dynamic_outputs: bool,
    pub trigger: bool,
    /// Form description rendered by the editor (see `builtin::schema`).
    pub config_schema: Value,
    pub credentials: &'static [CredentialField],
}

impl NodeDescriptor {
    /// Include the same runtime parameter metadata as the editor catalogue.
    pub fn with_parameters(self) -> Self {
        parameters::describe(self)
    }

    pub fn trigger_input(&self) -> Option<wormation_triggers::sample::Contract> {
        if !self.trigger {
            return None;
        }
        self.callback_trigger()
            .map(|declaration| declaration.contract())
            .or_else(|| wormation_triggers::sample::contract(&self.kind))
    }

    /// Set only for triggers that an installed plugin declares.
    pub fn callback_trigger(&self) -> Option<wormation_triggers::callback::Declaration> {
        self.trigger
            .then(|| wormation_triggers::callback::Declaration::from_schema(&self.config_schema))
            .flatten()
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct CredentialField {
    pub field: &'static str,
    pub types: &'static [&'static str],
    pub required: bool,
}

impl NodeDescriptor {
    /// Only the host creates a credential field with runtime-owned type metadata.
    /// A plugin node may accept several credential types (plan 182).
    pub fn plugin_types(&self) -> Vec<&str> {
        if !self.credentials.iter().any(|f| f.types.is_empty()) {
            return Vec::new();
        }
        let binding = &self.config_schema["pluginCredential"];
        match binding["types"].as_array() {
            Some(types) => types.iter().filter_map(serde_json::Value::as_str).collect(),
            None => binding["type"].as_str().into_iter().collect(),
        }
    }
}

#[async_trait]
pub trait Node: Send + Sync {
    /// Recheck worker-local restrictions that may differ between runs.
    /// False always executes the ordinary node with its full authorization.
    async fn allows_cached_output(&self, _config: &Value) -> bool {
        !self.requires_credential_access()
    }

    fn runtime_kind(&self) -> &'static str {
        "native"
    }

    /// Whether a failed or worker-interrupted invocation can be repeated automatically.
    fn allows_automatic_retry(&self) -> bool {
        true
    }

    /// Whether an invocation interrupted by a lost worker is repeated when the
    /// author has not enabled Retry on failure. Return false for calls whose
    /// outcome is then unknown, such as a write to an external service.
    fn repeats_after_worker_loss(&self) -> bool {
        self.allows_automatic_retry()
    }

    /// Whether a node failure may forward input through the default error handling.
    fn forwards_failed_input(&self) -> bool {
        true
    }

    fn descriptor(&self) -> NodeDescriptor;

    fn requires_credential_access(&self) -> bool {
        false
    }

    fn check_config(&self, _config: &Value) -> Result<(), String> {
        Ok(())
    }

    /// Advisory checks for incomplete drafts, including fields normally
    /// validated only at execution time. Never perform I/O here.
    fn check_editor_config(&self, _config: &Value) -> Result<(), String> {
        Ok(())
    }

    /// Validate config that is already known before runtime bindings are resolved.
    fn check_config_with_bindings(
        &self,
        _config: &Value,
        _bindings: &serde_json::Map<String, Value>,
    ) -> Result<(), String> {
        Ok(())
    }

    /// Input ports for a given config. Defaults to the static inputs.
    fn input_ports(&self, _config: &Value) -> Vec<String> {
        self.descriptor().inputs
    }

    /// Output ports for a given config. Defaults to the static outputs.
    fn output_ports(&self, _config: &Value) -> Vec<String> {
        self.descriptor().outputs
    }

    fn credential_fields(&self, _config: &Value) -> &'static [CredentialField] {
        self.descriptor().credentials
    }

    fn additional_credentials(
        &self,
        _config: &Value,
    ) -> Result<Vec<wormation_credentials::Reference>, String> {
        Ok(Vec::new())
    }

    async fn execute(&self, ctx: NodeContext<'_>) -> Result<NodeResult, NodeError>;
}

/// Options for the built-in nodes, read from server and worker config.
#[derive(Debug, Clone, Default)]
pub struct BuiltinOptions {
    pub network: NetworkPolicy,
    /// Register the Shell Execute node (runs commands on the worker host).
    pub enable_shell: bool,
    pub http: HttpOptions,
    pub binary_store: Option<Arc<dyn binary::BinaryStore>>,
    pub enable_vector_store: bool,
}

#[derive(Clone, Default)]
pub struct Registry {
    versioned_writes: Arc<std::sync::OnceLock<()>>,
    nodes: HashMap<Cow<'static, str>, Arc<dyn Node>>,
    // Only built-ins have integer versions. `nodes` always holds the legacy
    // implementation (or the sole artifact-selected plugin implementation).
    versions: HashMap<Cow<'static, str>, BTreeMap<u32, Arc<dyn Node>>>,
    /// Known but switched-off types, with the reason shown to users.
    disabled: HashMap<&'static str, String>,
}

impl Registry {
    /// Restrict this request's snapshot before graph validation or admission.
    /// Installed plugin kinds are artifact-pinned and have no built-in versions.
    pub fn with_credential_access(mut self, allowed: bool) -> Self {
        if !allowed {
            self.nodes
                .retain(|_, node| !node.requires_credential_access());
        }
        self
    }

    /// Triggers to register on publication, including those of plugins.
    pub fn registrations(
        &self,
        definition: &wormation_engine::FlowDefinition,
    ) -> Result<Vec<wormation_triggers::Registration>, wormation_triggers::Error> {
        let mut result = wormation_triggers::registrations(definition)?;
        for node in definition.nodes.iter().filter(|node| !node.disabled) {
            let Some(declaration) = self
                .nodes
                .get(node.kind.as_str())
                .and_then(|node| node.descriptor().callback_trigger())
            else {
                continue;
            };
            let trigger = declaration
                .resolve(&node.kind, &node.config)
                .map_err(|error| wormation_triggers::Error::Node {
                    node: node.id.clone(),
                    error: Box::new(error),
                })?;
            result.push(wormation_triggers::Registration {
                node_id: node.id.clone(),
                kind: wormation_triggers::Kind::Callback(trigger),
            });
        }
        Ok(result)
    }

    /// Tenant registries and service clones share the one-way database cutover.
    pub fn enable_versioned_writes(&self) {
        self.versioned_writes.get_or_init(|| ());
    }

    pub fn versioned_writes(&self) -> bool {
        self.versioned_writes.get().is_some()
    }

    pub fn with_builtins(options: &BuiltinOptions) -> Self {
        let mut registry = Self::default();
        builtin::register(&mut registry, options);
        registry
    }

    pub fn register(&mut self, node: Arc<dyn Node>) {
        self.register_version(1, node)
            .expect("built-in node kind must be unique");
    }

    pub fn register_version(&mut self, version: u32, node: Arc<dyn Node>) -> Result<(), String> {
        let descriptor = node.descriptor();
        let kind = descriptor.kind;
        if version == 1 {
            self.register_all(vec![node.clone()])?;
        } else {
            let Some(versions) = self.versions.get(&kind) else {
                return Err(format!("register built-in `{kind}` v1 first"));
            };
            if version == 0 || versions.contains_key(&version) {
                return Err(format!("invalid or duplicate `{kind}` behavior v{version}"));
            }
            let trigger = versions[&1].descriptor().trigger;
            if descriptor.trigger != trigger
                || (trigger
                    && (version != 2
                        || !wormation_triggers::input::VERSIONED.contains(&kind.as_ref())))
                || matches!(
                    kind.as_ref(),
                    "core.wait" | "core.deduplicate" | wormation_triggers::subflow::EXECUTE_KIND
                )
                || (kind == wormation_engine::LOOP_KIND && version != 2)
                || (kind == wormation_engine::APPROVAL_KIND && version != 2)
                || (kind == "ai.agent" && version != 2)
            {
                return Err(format!(
                    "`{kind}` requires version-aware runtime dispatch first"
                ));
            }
        }
        self.versions.entry(kind).or_default().insert(version, node);
        Ok(())
    }

    pub fn lookup(&self, kind: &str, version: Option<u32>) -> Option<Arc<dyn Node>> {
        match version {
            None => self.get(kind),
            Some(v) => self.versions.get(kind)?.get(&v).cloned(),
        }
    }

    pub fn resolve(&self, node: &wormation_engine::Node) -> Option<Arc<dyn Node>> {
        self.lookup(&node.kind, node.behavior_version)
    }

    pub fn latest(&self, kind: &str) -> Option<u32> {
        self.versions.get(kind)?.keys().next_back().copied()
    }

    pub fn insertion_version(&self, kind: &str) -> Option<u32> {
        self.versioned_writes().then(|| self.latest(kind)).flatten()
    }

    /// Process-wide catalog only; tenant artifacts are resolved per run.
    pub fn capabilities(&self) -> Vec<String> {
        let mut keys = Vec::new();
        if self.nodes.contains_key(wormation_engine::state::KV_KIND) {
            keys.push(wormation_engine::state::SHARED_KV_CAPABILITY.into());
            keys.push(wormation_engine::state::KV_VALUE_ONLY_CAPABILITY.into());
        }
        for kind in self.nodes.keys() {
            if let Some(versions) = self.versions.get(kind) {
                keys.extend(versions.keys().map(|version| format!("{kind}@{version}")));
            } else {
                keys.push(kind.to_string());
            }
        }
        keys.sort_unstable();
        keys
    }

    pub fn versioned_descriptors(&self) -> Vec<(NodeDescriptor, Option<u32>, bool)> {
        let mut result = Vec::new();
        for descriptor in self.descriptors() {
            // Cache has no unversioned behavior.
            if descriptor.kind == wormation_engine::cache::KIND && !self.versioned_writes() {
                continue;
            }
            if let Some(versions) = self.versions.get(&descriptor.kind) {
                for (&version, implementation) in versions {
                    result.push((
                        parameters::describe(implementation.descriptor()),
                        Some(version),
                        Some(version) == self.latest(&descriptor.kind),
                    ));
                }
            } else {
                result.push((descriptor, None, true));
            }
        }
        result
    }

    /// Validate every kind before adding any node from a component.
    pub fn register_all(&mut self, nodes: Vec<Arc<dyn Node>>) -> Result<(), String> {
        let entries: Vec<_> = nodes
            .into_iter()
            .map(|node| (node.descriptor().kind, node))
            .collect();
        let mut kinds = HashSet::new();
        for (kind, _) in &entries {
            if self.nodes.contains_key(kind.as_ref())
                || self.disabled.contains_key(kind.as_ref())
                || !kinds.insert(kind)
            {
                return Err(format!("node type `{kind}` is already registered"));
            }
        }
        self.nodes.extend(entries);
        Ok(())
    }

    pub fn disable(&mut self, kind: &'static str, reason: impl Into<String>) {
        self.nodes.remove(kind);
        self.versions.remove(kind);
        self.disabled.insert(kind, reason.into());
    }

    /// Compatibility lookup for unversioned callers. Never follows the latest version.
    pub fn get(&self, kind: &str) -> Option<Arc<dyn Node>> {
        self.nodes.get(kind).cloned()
    }

    /// Why a type cannot be used, if it cannot.
    pub fn unavailable(&self, kind: &str) -> Option<String> {
        if self.nodes.contains_key(kind) {
            None
        } else if let Some(id) = kind
            .strip_prefix("devlink.")
            .and_then(|s| s.split('.').next())
        {
            Some(format!(
                "Development plugin `{id}` is not linked on this installation"
            ))
        } else {
            Some(
                self.disabled
                    .get(kind)
                    .cloned()
                    .unwrap_or_else(|| format!("unknown node type `{kind}`")),
            )
        }
    }

    /// Descriptors of all usable types, sorted by category and name.
    pub fn descriptors(&self) -> Vec<NodeDescriptor> {
        let mut all: Vec<_> = self
            .nodes
            .values()
            .map(|n| parameters::describe(n.descriptor()))
            .collect();
        all.sort_by(|a, b| {
            (!a.trigger, &a.category, &a.display_name).cmp(&(
                !b.trigger,
                &b.category,
                &b.display_name,
            ))
        });
        all
    }

    pub fn credential_references(
        &self,
        definition: &wormation_engine::FlowDefinition,
    ) -> Result<Vec<wormation_credentials::Reference>, String> {
        let mut references = Vec::new();
        for node in &definition.nodes {
            references.extend(self.node_credentials(node)?);
        }
        Ok(references)
    }

    pub fn node_credentials(
        &self,
        node: &wormation_engine::Node,
    ) -> Result<Vec<wormation_credentials::Reference>, String> {
        let mut references = Vec::new();
        if node.behavior_version.is_some() {
            self.check_node(node)?;
        }
        if let Some(implementation) = self.resolve(node) {
            for field in implementation.credential_fields(&node.config) {
                let value = node.config.get(field.field);
                let id = value.and_then(Value::as_str).filter(|s| !s.is_empty());
                if node.disabled && value.is_none_or(|value| value.is_null() || value == "") {
                    continue;
                }
                if !node.disabled && id.is_none() && !field.required {
                    continue;
                }
                let id = id.and_then(|id| id.parse().ok()).ok_or_else(|| {
                    format!(
                        "node `{}`: select a credential for `{}`",
                        node.id, field.field
                    )
                })?;
                references.push(wormation_credentials::Reference {
                    id,
                    allowed_types: if field.types.is_empty() {
                        let descriptor = implementation.descriptor();
                        let types: Vec<String> = descriptor
                            .plugin_types()
                            .into_iter()
                            .map(str::to_owned)
                            .collect();
                        if types.is_empty() {
                            return Err("missing plugin credential type".into());
                        }
                        types
                    } else {
                        field.types.iter().map(|s| s.to_string()).collect()
                    },
                });
            }
            references.extend(
                implementation
                    .additional_credentials(&node.config)
                    .map_err(|error| format!("node `{}`: {error}", node.id))?,
            );
        }
        Ok(references)
    }
}

impl NodeCatalog for Registry {
    fn check_cache_request(&self, node: &wormation_engine::Node) -> Result<(), String> {
        self.check_node(node)?;
        Lookup::validate(&node.config)
    }

    fn check_node(&self, node: &wormation_engine::Node) -> Result<(), String> {
        self.check(&node.kind)?;
        if let Some(version) = node.behavior_version
            && self.resolve(node).is_none()
        {
            return Err(format!(
                "unavailable behavior v{version} for `{}`; install a compatible build. Plugins use their artifact identity only",
                node.kind
            ));
        }
        Ok(())
    }
    fn check(&self, kind: &str) -> Result<(), String> {
        self.unavailable(kind).map_or(Ok(()), Err)
    }

    fn references(&self, node: &wormation_engine::Node) -> Vec<String> {
        wormation_expr::referenced_nodes(&node.config)
            .into_iter()
            .collect()
    }

    fn check_config(&self, node: &wormation_engine::Node) -> Result<(), String> {
        let keys =
            wormation_expr::kv_references(&node.kind, &node.config).map_err(|e| e.to_string())?;
        if keys.iter().any(|k| !wormation_engine::state::valid_key(k)) {
            return Err("Invalid KV Store key".into());
        }
        if wormation_triggers::subflow::is_batched(node)
            && (node.settings.retry.is_some()
                || node.settings.on_error != wormation_engine::OnError::Stop)
        {
            return Err("serial batches use the On failed batch policy; keep On error set to Stop and disable Retry on failure".into());
        }
        if node.kind == "core.deduplicate"
            && matches!(
                node.config["scope"].as_str(),
                Some("acrossRuns" | "valueChanges")
            )
            && (node.settings.retry.is_some()
                || node.settings.on_error != wormation_engine::OnError::Stop)
        {
            return Err("across-run deduplication requires On error set to Stop and Retry on failure disabled".into());
        }
        if node.kind == wormation_engine::APPROVAL_KIND
            && (node.settings.retry.is_some()
                || node.settings.on_error != wormation_engine::OnError::Stop)
        {
            return Err(
                "Approval requires On error set to Stop and Retry on failure disabled".into(),
            );
        }
        self.resolve(node).map_or(Ok(()), |implementation| {
            if node.settings.retry.is_some() && !implementation.allows_automatic_retry() {
                return Err("this node requires Retry on failure to be disabled".into());
            }
            parameters::validate(implementation.as_ref(), &node.config)
        })
    }

    fn is_trigger(&self, kind: &str) -> bool {
        self.nodes.get(kind).is_some_and(|n| n.descriptor().trigger)
    }

    fn input_ports(&self, node: &wormation_engine::Node) -> Vec<String> {
        self.resolve(node)
            .map(|n| n.input_ports(&node.config))
            .unwrap_or_default()
    }

    fn declared_output_ports(&self, node: &wormation_engine::Node) -> Vec<String> {
        self.resolve(node)
            .map(|n| n.output_ports(&node.config))
            .unwrap_or_default()
    }
}

#[test]
fn plugin_descriptors_report_all_bound_credential_types() {
    let mut descriptor = NodeDescriptor {
        kind: "tenantpkg.shop.shop.api@1.0.0:abc".into(),
        display_name: "Shop".into(),
        category: "Plugins".into(),
        description: "".into(),
        icon: "package".into(),
        inputs: vec![],
        outputs: vec![],
        dynamic_outputs: false,
        trigger: false,
        config_schema: serde_json::json!({"pluginCredential": {"type": "plugin:a", "types": ["plugin:a", "plugin:b"]}}),
        credentials: &[CredentialField {
            field: "credential",
            types: &[],
            required: true,
        }],
    };
    assert_eq!(descriptor.plugin_types(), ["plugin:a", "plugin:b"]);
    descriptor.config_schema = serde_json::json!({"pluginCredential": {"type": "plugin:a"}});
    assert_eq!(
        descriptor.plugin_types(),
        ["plugin:a"],
        "descriptors from older hosts"
    );
    descriptor.credentials = &[CredentialField {
        field: "credential",
        types: &["httpBearer"],
        required: false,
    }];
    assert!(descriptor.plugin_types().is_empty());
}
