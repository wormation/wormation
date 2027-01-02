//! Flow model shared by server (validation on save) and worker (execution).
//!
//! Data flows between nodes as lists of *items* (JSON objects). Every node has
//! named input and output *ports*; edges connect an output port of one node to
//! an input port of another. Single-port nodes use [`MAIN_PORT`].

use std::collections::{BTreeMap, HashMap, HashSet};

pub const LOOP_KIND: &str = "core.loop";
pub const MAX_LOOP_DEPTH: usize = 10;

use serde::{Deserialize, Serialize};

pub mod approval;
pub mod cache;
pub mod internal_table;
pub mod iteration;
pub mod link;
pub mod log;
mod node_settings;
pub mod row_exists;
pub mod state;
pub mod workflow_git;
pub mod workspace;
pub use node_settings::{Backoff, ERROR_PORT, MAX_NODE_TIMEOUT_MS, NodeSettings, OnError, Retry};

/// Default port name for nodes with one input or output.
pub const MAIN_PORT: &str = "main";
pub const APPROVAL_KIND: &str = "core.approval";
pub const MAX_PIN_BYTES: usize = 1024 * 1024;

fn main_port() -> String {
    MAIN_PORT.to_owned()
}

fn is_main(port: &str) -> bool {
    port == MAIN_PORT
}

fn is_false(value: &bool) -> bool {
    !value
}

/// A flow definition: a directed acyclic graph of nodes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FlowDefinition {
    pub nodes: Vec<Node>,
    #[serde(default)]
    pub edges: Vec<Edge>,
}

pub const PIN_INPUT_CAPABILITY: &str = "draft:pinned-input:v1";
pub const AGENT_PREVIEW_CAPABILITY: &str = "draft:agent-preview:v1";

/// A structural plan only. Item payloads stay in the snapshot and per-port store.
pub struct PinPlan<'a> {
    pub sources: HashSet<&'a str>,
    pub steps: HashSet<&'a str>,
    pub direct: bool,
    pub has_items: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Node {
    /// Unique within the flow.
    pub id: String,
    /// Node type, resolved against the node registry (e.g. `core.set`).
    #[serde(rename = "type")]
    pub kind: String,
    /// Omitted for legacy built-ins (fixed v1) and artifact-selected plugins.
    #[serde(
        default,
        rename = "behaviorVersion",
        skip_serializing_if = "Option::is_none",
        deserialize_with = "behavior_version"
    )]
    pub behavior_version: Option<u32>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// Author documentation for this step. Never part of executable config.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "read_description"
    )]
    pub description: Option<NodeDescription>,
    #[serde(default)]
    pub config: serde_json::Value,
    /// Skip execution and forward incoming items unchanged.
    #[serde(default, skip_serializing_if = "is_false")]
    pub disabled: bool,
    #[serde(default, skip_serializing_if = "NodeSettings::is_default")]
    pub settings: NodeSettings,
    /// Editor canvas position; ignored by execution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<Position>,
    /// Per-port editor fixtures, ignored in production runs.
    #[serde(
        default,
        rename = "pinData",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub pin_data: BTreeMap<String, Vec<serde_json::Value>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeDescription {
    pub text: String,
    #[serde(default = "hidden_display")]
    pub display: String,
}

fn hidden_display() -> String {
    "hidden".into()
}

impl NodeDescription {
    pub fn new(
        node: &str,
        text: String,
        display: Option<String>,
    ) -> Result<Option<Self>, ValidationError> {
        let value = Self {
            text,
            display: display.unwrap_or_else(hidden_display),
        };
        value.validate(node)?;
        Ok((!value.text.trim().is_empty()).then_some(value))
    }

    fn problem(&self) -> Option<&'static str> {
        if self.text.len() > 32_768 {
            Some("description exceeds 32768 UTF-8 bytes")
        } else if !matches!(
            self.display.as_str(),
            "hidden" | "hover" | "icon" | "sticky"
        ) {
            Some("description display must be hidden, hover, icon or sticky")
        } else {
            None
        }
    }

    fn validate(&self, node: &str) -> Result<(), ValidationError> {
        if let Some(reason) = self.problem() {
            return Err(ValidationError::InvalidSettings {
                node: node.into(),
                reason,
            });
        }
        Ok(())
    }
}

fn read_description<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<NodeDescription>, D::Error> {
    // Keep malformed metadata until graph validation can identify its owner.
    Ok(Option::<NodeDescription>::deserialize(d)?
        .filter(|value| !value.text.trim().is_empty() || value.problem().is_some()))
}

fn behavior_version<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<u32>, D::Error> {
    std::num::NonZeroU32::deserialize(d).map(|version| Some(version.get()))
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Position {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Edge {
    pub from: String,
    pub to: String,
    /// Output port of `from`. Older definitions called this `branch`.
    #[serde(
        default = "main_port",
        alias = "branch",
        skip_serializing_if = "is_main"
    )]
    pub from_port: String,
    /// Input port of `to`.
    #[serde(default = "main_port", skip_serializing_if = "is_main")]
    pub to_port: String,
}

impl Edge {
    pub fn new(from: impl Into<String>, to: impl Into<String>) -> Self {
        Self {
            from: from.into(),
            to: to.into(),
            from_port: main_port(),
            to_port: main_port(),
        }
    }

    pub fn ports(mut self, from_port: &str, to_port: &str) -> Self {
        self.from_port = from_port.into();
        self.to_port = to_port.into();
        self
    }
}

/// What validation needs to know about node types. Implemented by the node
/// registry; kept as a trait so the engine does not depend on node code.
pub trait NodeCatalog {
    /// `Err(reason)` if the type is unknown or disabled on this installation.
    fn check(&self, kind: &str) -> Result<(), String>;
    fn check_node(&self, node: &Node) -> Result<(), String> {
        if node.behavior_version.is_some() {
            return Err("catalog does not support behavior versions".into());
        }
        self.check(&node.kind)
    }
    fn check_config(&self, _node: &Node) -> Result<(), String> {
        Ok(())
    }
    fn check_cache_request(&self, _node: &Node) -> Result<(), String> {
        Err("This catalog cannot validate Cache requests".into())
    }
    fn references(&self, _node: &Node) -> Vec<String> {
        Vec::new()
    }
    fn is_trigger(&self, kind: &str) -> bool;
    fn input_ports(&self, node: &Node) -> Vec<String>;
    /// Output ports, which may depend on the node's config (e.g. Switch).
    fn declared_output_ports(&self, node: &Node) -> Vec<String>;

    fn output_ports(&self, node: &Node) -> Vec<String> {
        let mut ports = self.declared_output_ports(node);
        let main = node.settings.on_error == OnError::Continue
            || (node.settings.emit_empty_success && ports.iter().any(|port| port != ERROR_PORT));
        let error = node.settings.on_error == OnError::ErrorOutput;
        for extra in [main.then_some(MAIN_PORT), error.then_some(ERROR_PORT)]
            .into_iter()
            .flatten()
        {
            if !ports.iter().any(|port| port == extra) {
                ports.push(extra.into());
            }
        }
        ports
    }

    /// Ignore synthetic ports when choosing the pass-through route.
    fn bypass_output(&self, node: &Node) -> Option<String> {
        let ports = self.declared_output_ports(node);
        let main = ports.iter().position(|port| port == MAIN_PORT);
        let index = main.or_else(|| ports.iter().position(|port| port != ERROR_PORT))?;
        ports.into_iter().nth(index)
    }
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum ValidationError {
    #[error("flow has no nodes")]
    Empty,
    #[error("duplicate node id `{0}`")]
    DuplicateNode(String),
    #[error("edge references unknown node `{0}`")]
    UnknownNode(String),
    #[error("flow contains a cycle")]
    Cycle,
    #[error("node `{node}`: {reason}")]
    InvalidType { node: String, reason: String },
    #[error("node `{node}`: {reason}")]
    InvalidSettings { node: String, reason: &'static str },
    #[error(
        "node `{0}` cannot be disabled: pass-through requires a non-trigger node with an input and a normal output"
    )]
    CannotDisable(String),
    #[error(
        "node `{0}` has invalid pinned data (expected object items on valid ports, at most 1 MiB)"
    )]
    InvalidPin(String),
    #[error("flow needs at least one trigger node")]
    MissingTrigger,
    #[error("node `{0}` is not a trigger in this flow")]
    InvalidTrigger(String),
    #[error("trigger node `{0}` cannot have incoming connections")]
    EdgeIntoTrigger(String),
    #[error("node `{node}` has no {direction} port `{port}`")]
    UnknownPort {
        node: String,
        direction: &'static str,
        port: String,
    },
    #[error("input `{port}` of node `{node}` accepts only one connection")]
    InputTaken { node: String, port: String },
    #[error("duplicate connection {0}")]
    DuplicateEdge(String),
    #[error("{0}")]
    Link(String),
}

impl FlowDefinition {
    /// Validates the graph structure and returns the nodes in a topological
    /// order. Use [`FlowDefinition::validate`] to also check node types.
    pub fn execution_order(&self) -> Result<Vec<&Node>, ValidationError> {
        if self.nodes.is_empty() {
            return Err(ValidationError::Empty);
        }
        let mut by_id: BTreeMap<&str, &Node> = BTreeMap::new();
        for node in &self.nodes {
            if by_id.insert(node.id.as_str(), node).is_some() {
                return Err(ValidationError::DuplicateNode(node.id.clone()));
            }
        }

        let mut in_degree: HashMap<&str, usize> = by_id.keys().map(|id| (*id, 0)).collect();
        let mut successors: HashMap<&str, Vec<&str>> = HashMap::new();
        for edge in &self.edges {
            for end in [&edge.from, &edge.to] {
                if !by_id.contains_key(end.as_str()) {
                    return Err(ValidationError::UnknownNode(end.clone()));
                }
            }
            successors.entry(&edge.from).or_default().push(&edge.to);
            *in_degree.get_mut(edge.to.as_str()).expect("checked above") += 1;
        }

        // Kahn's algorithm; BTreeMap order keeps the result deterministic.
        let mut ready: Vec<&str> = by_id
            .keys()
            .copied()
            .filter(|id| in_degree[id] == 0)
            .collect();
        ready.reverse();
        let mut order = Vec::with_capacity(self.nodes.len());
        while let Some(id) = ready.pop() {
            order.push(by_id[id]);
            for next in successors.get(id).into_iter().flatten() {
                let deg = in_degree.get_mut(next).expect("checked above");
                *deg -= 1;
                if *deg == 0 {
                    ready.push(next);
                }
            }
        }
        if order.len() != self.nodes.len() {
            // Links are hidden on the canvas, so name the pair to look for.
            if let Some(edge) = link::pair_on_cycle(self) {
                return Err(ValidationError::Link(format!(
                    "Link Out `{}` leads back to itself through Link In `{}`. Remove one of the connections between them.",
                    edge.from, edge.to
                )));
            }
            return Err(ValidationError::Cycle);
        }
        Ok(order)
    }

    pub fn select_trigger(
        &self,
        catalog: &dyn NodeCatalog,
        id: Option<&str>,
    ) -> Result<&Node, ValidationError> {
        let mut triggers = self
            .nodes
            .iter()
            .filter(|node| catalog.is_trigger(&node.kind));
        match id {
            Some(id) => triggers
                .find(|node| node.id == id)
                .ok_or_else(|| ValidationError::InvalidTrigger(id.into())),
            None => triggers.next().ok_or(ValidationError::MissingTrigger),
        }
    }

    /// The target and every node with an edge path to it.
    pub fn path_to<'a>(&'a self, target: &'a str) -> HashSet<&'a str> {
        let mut incoming = HashMap::<&str, Vec<&str>>::new();
        for edge in &self.edges {
            incoming.entry(&edge.to).or_default().push(&edge.from);
        }
        let mut seen = HashSet::new();
        let mut pending = vec![target];
        while let Some(node) = pending.pop() {
            if seen.insert(node) {
                pending.extend(incoming.get(node).into_iter().flatten().copied());
            }
        }
        seen
    }

    pub fn run_scope<'a>(&'a self, target: &'a str, stop_before: bool) -> HashSet<&'a str> {
        let mut path = self.path_to(target);
        if stop_before {
            path.remove(target);
        }
        path
    }

    /// Only draft input loads and their explicit tests opt into cutting edges.
    pub fn pin_plan<'a>(
        &'a self,
        trigger: &'a str,
        target: &'a str,
        include_target: bool,
    ) -> Option<PinPlan<'a>> {
        let nodes: HashMap<_, _> = self.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
        let mut incoming = HashMap::<&str, Vec<&Edge>>::new();
        let mut outgoing = HashMap::<&str, Vec<&str>>::new();
        for edge in &self.edges {
            incoming.entry(&edge.to).or_default().push(edge);
            outgoing.entry(&edge.from).or_default().push(&edge.to);
        }
        let mut reachable = HashSet::new();
        let mut pending = vec![trigger];
        while let Some(id) = pending.pop() {
            if reachable.insert(id) {
                pending.extend(outgoing.get(id).into_iter().flatten().copied());
            }
        }
        let mut sources = HashSet::new();
        let mut steps = HashSet::new();
        let parents = |id: &str| {
            incoming
                .get(id)
                .into_iter()
                .flatten()
                .filter(|e| reachable.contains(e.from.as_str()))
        };
        pending.extend(parents(target).map(|e| e.from.as_str()));
        while let Some(id) = pending.pop() {
            if !steps.insert(id) {
                continue;
            }
            let node = nodes.get(id)?;
            if !node.disabled && !node.pin_data.is_empty() {
                sources.insert(id);
            } else {
                pending.extend(parents(id).map(|e| e.from.as_str()));
            }
        }
        if sources.is_empty() {
            return None;
        }
        let direct = sources.len() == steps.len();
        let has_items = parents(target).any(|e| {
            nodes[e.from.as_str()]
                .pin_data
                .get(&e.from_port)
                .is_some_and(|items| !items.is_empty())
        });
        if include_target {
            steps.insert(target);
        }
        Some(PinPlan {
            sources,
            steps,
            direct,
            has_items,
        })
    }

    pub fn validate_pin_plan(
        &self,
        catalog: &dyn NodeCatalog,
        target: &str,
        plan: &PinPlan<'_>,
    ) -> Result<Vec<&Node>, ValidationError> {
        self.validate_scoped_plan(catalog, Some(target), false, Some(plan), false)
    }

    pub fn execution_scope<'a>(
        &'a self,
        trigger: Option<&'a str>,
        target: &'a str,
        before: bool,
        pinned: bool,
    ) -> HashSet<&'a str> {
        let mut scope = if pinned {
            trigger
                .and_then(|id| self.pin_plan(id, target, !before))
                .map(|p| p.steps)
                .unwrap_or_default()
        } else {
            self.run_scope(target, before)
        };
        // Invalid ownership is rejected by validation before any step runs.
        if let Ok(owners) = self.cache_owners() {
            for (step, frame) in owners {
                if scope.contains(frame) {
                    scope.insert(step);
                }
            }
        }
        scope
    }

    /// Full validation: graph structure, node types, trigger roots, and
    /// that every edge connects existing ports.
    pub fn validate(&self, catalog: &dyn NodeCatalog) -> Result<Vec<&Node>, ValidationError> {
        self.validate_scope(catalog, None, false)
    }

    /// Drafts can be saved between adding a decision and wiring its destination.
    pub fn validate_draft(&self, catalog: &dyn NodeCatalog) -> Result<Vec<&Node>, ValidationError> {
        self.validate_scoped_plan(catalog, None, false, None, true)
    }

    pub fn validate_before(
        &self,
        catalog: &dyn NodeCatalog,
        target: &str,
    ) -> Result<Vec<&Node>, ValidationError> {
        self.validate_scope(catalog, Some(target), true)
    }

    pub fn validate_through(
        &self,
        catalog: &dyn NodeCatalog,
        target: &str,
    ) -> Result<Vec<&Node>, ValidationError> {
        self.validate_scope(catalog, Some(target), false)
    }

    fn validate_scope(
        &self,
        catalog: &dyn NodeCatalog,
        target: Option<&str>,
        stop_before: bool,
    ) -> Result<Vec<&Node>, ValidationError> {
        self.validate_scoped_plan(catalog, target, stop_before, None, false)
    }

    fn validate_scoped_plan(
        &self,
        catalog: &dyn NodeCatalog,
        target: Option<&str>,
        stop_before: bool,
        plan: Option<&PinPlan<'_>>,
        draft: bool,
    ) -> Result<Vec<&Node>, ValidationError> {
        let mut order = self.execution_order()?;
        let mut bodies = self.private_bodies()?;
        let owned = self.validate_caches(catalog, draft, target, &mut bodies)?;
        order.retain(|node| !owned.contains(node.id.as_str()));
        let scope = target.map(|target| self.run_scope(target, stop_before));
        let mut output_ports = HashMap::new();
        for node in &self.nodes {
            if let Some(description) = &node.description {
                description.validate(&node.id)?;
            }
            if scope
                .as_ref()
                .is_some_and(|scope| !scope.contains(node.id.as_str()))
            {
                continue;
            }
            node.settings
                .validate()
                .map_err(|reason| ValidationError::InvalidSettings {
                    node: node.id.clone(),
                    reason,
                })?;
            catalog
                .check_node(node)
                .map_err(|reason| ValidationError::InvalidType {
                    node: node.id.clone(),
                    reason,
                })?;
            if node.kind == APPROVAL_KIND && (node.disabled || !node.pin_data.is_empty()) {
                return Err(ValidationError::InvalidSettings {
                    node: node.id.clone(),
                    reason: "Approval nodes cannot be disabled or pinned",
                });
            }
            if !draft && node.kind == APPROVAL_KIND && node.behavior_version == Some(2) {
                for port in catalog.declared_output_ports(node) {
                    if !approval::PORTS.contains(&port.as_str())
                        && !self
                            .edges
                            .iter()
                            .any(|e| e.from == node.id && e.from_port == port)
                    {
                        return Err(ValidationError::InvalidType {
                            node: node.id.clone(),
                            reason: format!("connect Approval output `{port}` before execution"),
                        });
                    }
                }
            }
            if node.disabled
                && (catalog.is_trigger(&node.kind)
                    || catalog.input_ports(node).is_empty()
                    || catalog.bypass_output(node).is_none())
            {
                return Err(ValidationError::CannotDisable(node.id.clone()));
            }
            if !node.disabled
                && plan.is_none_or(|p| {
                    p.steps.contains(node.id.as_str()) && !p.sources.contains(node.id.as_str())
                })
            {
                if let Some(plan) = plan {
                    for id in catalog.references(node) {
                        if !plan.steps.contains(id.as_str()) {
                            return Err(ValidationError::InvalidType {
                                node: node.id.clone(),
                                reason: format!(
                                    "Reference to `{id}` is unavailable behind a pin. Unpin the source or supply a different fixture."
                                ),
                            });
                        }
                    }
                }
                catalog
                    .check_config(node)
                    .map_err(|reason| ValidationError::InvalidType {
                        node: node.id.clone(),
                        reason,
                    })?;
            }
            if node.name.chars().count() > 120 {
                return Err(ValidationError::InvalidSettings {
                    node: node.id.clone(),
                    reason: "display name exceeds 120 characters",
                });
            }
            if !node.pin_data.is_empty() {
                let ports = output_ports
                    .entry(node.id.as_str())
                    .or_insert_with(|| catalog.output_ports(node));
                let invalid = node.pin_data.iter().any(|(port, items)| {
                    !ports.contains(port) || items.iter().any(|item| !item.is_object())
                });
                if invalid
                    || serde_json::to_vec(&node.pin_data)
                        .map_or(true, |value| value.len() > MAX_PIN_BYTES)
                {
                    return Err(ValidationError::InvalidPin(node.id.clone()));
                }
            }
        }
        self.select_trigger(catalog, None)?;

        let by_id: HashMap<&str, &Node> = self.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
        let mut seen_edges = HashSet::new();
        let mut taken_inputs = HashSet::new();
        for edge in &self.edges {
            if scope.as_ref().is_some_and(|scope| {
                !scope.contains(edge.to.as_str()) && target != Some(edge.to.as_str())
            }) {
                continue;
            }
            let (from, to) = (by_id[edge.from.as_str()], by_id[edge.to.as_str()]);
            if catalog.is_trigger(&to.kind) {
                return Err(ValidationError::EdgeIntoTrigger(to.id.clone()));
            }
            if !output_ports
                .entry(from.id.as_str())
                .or_insert_with(|| catalog.output_ports(from))
                .contains(&edge.from_port)
            {
                if edge.from_port == MAIN_PORT && row_exists::branches(from) {
                    return Err(ValidationError::InvalidType {
                        node: from.id.clone(),
                        reason: row_exists::HINT.into(),
                    });
                }
                return Err(ValidationError::UnknownPort {
                    node: from.id.clone(),
                    direction: "output",
                    port: edge.from_port.clone(),
                });
            }
            if !catalog.input_ports(to).contains(&edge.to_port) {
                return Err(ValidationError::UnknownPort {
                    node: to.id.clone(),
                    direction: "input",
                    port: edge.to_port.clone(),
                });
            }
            link::check_edge(edge, from, to).map_err(ValidationError::Link)?;
            if !seen_edges.insert(edge) {
                return Err(ValidationError::DuplicateEdge(format!(
                    "{}:{} -> {}:{}",
                    edge.from, edge.from_port, edge.to, edge.to_port
                )));
            }
            // Named inputs (e.g. Merge's input1/input2) take one edge each;
            // `main` concatenates everything connected to it.
            if edge.to_port != MAIN_PORT
                && !taken_inputs.insert((edge.to.as_str(), edge.to_port.as_str()))
            {
                return Err(ValidationError::InputTaken {
                    node: to.id.clone(),
                    port: edge.to_port.clone(),
                });
            }
        }
        // A partial run can stop at a Link Out, before its destinations.
        link::check_pairs(self, |node| {
            scope.as_ref().is_none_or(|scope| {
                scope.contains(node.id.as_str())
                    && (node.kind == link::IN_KIND || target != Some(node.id.as_str()))
            })
        })
        .map_err(ValidationError::Link)?;
        if !bodies.is_empty() {
            let owners: HashMap<_, _> = bodies
                .iter()
                .flat_map(|(&owner, steps)| steps.iter().map(move |n| (n.id.as_str(), owner)))
                .collect();
            for node in &self.nodes {
                let invalid = |reason| ValidationError::InvalidType {
                    node: node.id.clone(),
                    reason,
                };
                let mut ancestor = owners.get(node.id.as_str());
                if node.kind == cache::KIND && ancestor.is_some() {
                    return Err(invalid("Cache cannot be nested in a loop".into()));
                }
                let mut depth = usize::from(node.kind == LOOP_KIND);
                while let Some(id) = ancestor {
                    depth += 1;
                    if depth > MAX_LOOP_DEPTH {
                        return Err(invalid(format!(
                            "A loop can be nested at most {MAX_LOOP_DEPTH} levels deep."
                        )));
                    }
                    ancestor = owners.get(id);
                }
                if owners.contains_key(node.id.as_str())
                    && !catalog
                        .declared_output_ports(node)
                        .iter()
                        .any(|p| p == MAIN_PORT)
                {
                    return Err(invalid(if row_exists::branches(node) {
                        row_exists::HINT.into()
                    } else {
                        "A loop step needs a main output.".into()
                    }));
                }
                if node.kind == LOOP_KIND && !node.pin_data.is_empty() {
                    return Err(invalid("Pin the step before the loop instead.".into()));
                }
                if node.kind == LOOP_KIND
                    && node.behavior_version == Some(2)
                    && let Some(control) =
                        iteration::Control::parse(&node.config).map_err(invalid)?
                {
                    let first = bodies[node.id.as_str()]
                        .first()
                        .ok_or_else(|| invalid("Add a step to the loop body.".into()))?;
                    if control.mode == iteration::Mode::Pagination {
                        control
                            .validate_source(first, &catalog.declared_output_ports(first))
                            .map_err(invalid)?;
                    }
                }
                for id in catalog.references(node) {
                    if owners.get(node.id.as_str()) != owners.get(id.as_str()) {
                        return Err(invalid(format!(
                            "Reference to `{id}` crosses a loop boundary. Pass the value as an item field."
                        )));
                    }
                }
            }
        }
        Ok(order)
    }

    /// Body edges describe ownership, not a second output of the parent run.
    /// Keep steps in the ordinary graph for versioning, permissions and exports.
    pub fn loop_bodies(&self) -> Result<HashMap<&str, Vec<&Node>>, ValidationError> {
        let mut bodies = self.private_bodies()?;
        for node in self.nodes.iter().filter(|n| n.kind == cache::KIND) {
            bodies.remove(node.id.as_str());
        }
        Ok(bodies)
    }

    fn private_bodies(&self) -> Result<HashMap<&str, Vec<&Node>>, ValidationError> {
        let mut bodies = HashMap::new();
        let container_kind = |n: &Node| matches!(n.kind.as_str(), LOOP_KIND | cache::KIND);
        if !self.nodes.iter().any(container_kind) {
            return Ok(bodies);
        }
        let nodes: HashMap<_, _> = self.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
        let mut incoming = HashMap::new();
        let mut outgoing = HashMap::<_, Vec<_>>::new();
        for edge in &self.edges {
            *incoming.entry(edge.to.as_str()).or_insert(0) += 1;
            outgoing.entry(edge.from.as_str()).or_default().push(edge);
        }
        let mut owned = HashSet::new();
        for container in self.nodes.iter().filter(|n| container_kind(n)) {
            let invalid = || ValidationError::InvalidType {
                node: container.id.clone(),
                reason: format!(
                    "{} steps must form one private main-port chain without branches or shared inputs.",
                    if container.kind == cache::KIND {
                        "Cache"
                    } else {
                        "Loop"
                    }
                ),
            };
            let mut steps = Vec::new();
            let mut starts = outgoing
                .get(container.id.as_str())
                .into_iter()
                .flatten()
                .filter(|e| e.from_port == "body");
            let mut next = starts.next();
            if starts.next().is_some() {
                return Err(invalid());
            }
            while let Some(edge) = next {
                let step = *nodes.get(edge.to.as_str()).ok_or_else(invalid)?;
                if edge.to_port != MAIN_PORT
                    || incoming.get(step.id.as_str()) != Some(&1)
                    || !owned.insert(step.id.as_str())
                {
                    return Err(invalid());
                }
                steps.push(step);
                let mut links = outgoing
                    .get(step.id.as_str())
                    .into_iter()
                    .flatten()
                    .filter(|e| !container_kind(step) || e.from_port != "body");
                next = links.next();
                if container.kind == cache::KIND && container_kind(step) {
                    return Err(invalid());
                }
                if row_exists::branches(step) && next.is_some() {
                    return Err(ValidationError::InvalidType {
                        node: step.id.clone(),
                        reason: row_exists::HINT.into(),
                    });
                }
                if next.is_some_and(|e| e.from_port != MAIN_PORT) || links.next().is_some() {
                    return Err(invalid());
                }
            }
            bodies.insert(container.id.as_str(), steps);
        }
        Ok(bodies)
    }

    /// Incoming edges of a node, in definition order.
    pub fn incoming<'a>(&'a self, node_id: &'a str) -> impl Iterator<Item = &'a Edge> {
        self.edges.iter().filter(move |e| e.to == node_id)
    }

    pub fn node(&self, id: &str) -> Option<&Node> {
        self.nodes.iter().find(|n| n.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str, kind: &str) -> Node {
        Node {
            id: id.into(),
            behavior_version: None,
            kind: kind.into(),
            name: String::new(),
            description: None,
            pin_data: Default::default(),
            config: serde_json::Value::Null,
            disabled: false,
            settings: NodeSettings::default(),
            position: None,
        }
    }

    fn edge(from: &str, to: &str) -> Edge {
        Edge::new(from, to)
    }

    #[test]
    fn draft_pin_plans_match_editor() {
        #[derive(Deserialize)]
        struct Case {
            edges: Vec<String>,
            pins: Vec<String>,
            disabled: Option<String>,
            steps: HashSet<String>,
            direct: bool,
        }
        let fixtures = include_str!("../../../admin-ui/src/flow/pin-fixtures.json");
        for case in serde_json::from_str::<Vec<Case>>(fixtures).unwrap() {
            let graph = FlowDefinition {
                nodes: ["s", "a", "b", "p", "q", "t", "c", "other"]
                    .map(|id| {
                        let mut n = node(id, "noop");
                        if case.pins.contains(&n.id) {
                            n.pin_data
                                .insert("main".into(), vec![serde_json::json!({})]);
                        }
                        n.disabled = case.disabled.as_deref() == Some(id);
                        n
                    })
                    .into(),
                edges: case
                    .edges
                    .iter()
                    .map(|e| {
                        let (a, b) = e.split_once(':').unwrap();
                        edge(a, b)
                    })
                    .collect(),
            };
            let plan = graph.pin_plan("s", "t", false);
            assert_eq!(plan.as_ref().is_some_and(|p| p.direct), case.direct);
            assert_eq!(
                plan.map(|p| p.steps).unwrap_or_default(),
                case.steps.iter().map(String::as_str).collect()
            );
        }
    }

    #[test]
    fn pinned_merge_keeps_edge_order_and_never_falls_back_to_live_ports() {
        let mut graph = FlowDefinition {
            nodes: vec![node("s", "start"), node("p", "if"), node("t", "merge")],
            edges: vec![
                edge("s", "p"),
                edge("p", "t").ports("false", "input2"),
                edge("p", "t").ports("true", "input1"),
            ],
        };
        graph.nodes[1].pin_data.insert("false".into(), vec![]);
        let plan = graph.pin_plan("s", "t", true).unwrap();
        assert!(plan.direct && !plan.has_items);
        assert_eq!(
            graph
                .incoming("t")
                .map(|e| e.to_port.as_str())
                .collect::<Vec<_>>(),
            ["input2", "input1"]
        );
        graph.nodes[1]
            .pin_data
            .insert("true".into(), vec![serde_json::json!({})]);
        assert!(graph.pin_plan("s", "t", true).unwrap().has_items);
    }

    #[test]
    fn loop_steps_cannot_be_shared_or_branch_into_the_parent() {
        let mut graph = FlowDefinition {
            nodes: vec![
                node("loop", LOOP_KIND),
                node("step", "core.noop"),
                node("done", "core.noop"),
            ],
            edges: vec![
                edge("loop", "step").ports("body", "main"),
                edge("loop", "done"),
            ],
        };
        assert_eq!(graph.loop_bodies().unwrap()["loop"][0].id, "step");
        for conflict in [
            edge("step", "done"),
            edge("done", "step"),
            edge("loop", "done").ports("body", "main"),
        ] {
            graph.edges.push(conflict);
            assert!(graph.loop_bodies().is_err());
            graph.edges.pop();
        }
        for kind in ["integration.postgres", internal_table::KIND, state::KV_KIND] {
            graph.nodes[1].kind = kind.into();
            graph.nodes[1].config = serde_json::json!({"operation":"exists"});
            graph.edges.push(edge("step", "done").ports("true", "main"));
            graph.nodes[2].kind = "core.noop".into();
            let error = graph.loop_bodies().unwrap_err().to_string();
            assert!(error.contains(row_exists::HINT), "{error}");
            graph.edges.pop();
            graph.nodes[1].config["existsOutput"] = "filter".into();
            assert_eq!(graph.loop_bodies().unwrap()["loop"].len(), 1);
        }
    }

    /// `start` is the trigger, `if` has true/false, `merge` has input1/input2.
    struct Catalog;

    #[test]
    fn description_metadata_in_stored_definitions() {
        use serde_json::json;
        let decode = |description| {
            serde_json::from_value::<FlowDefinition>(json!({
                "nodes": [{"id":"invoices", "type":"start", "description":description}],
                "edges": []
            }))
            .unwrap()
        };
        let blank = decode(json!({"text":" \n\t", "display":"sticky"}));
        assert!(
            serde_json::to_value(blank).unwrap()["nodes"][0]
                .get("description")
                .is_none()
        );
        let valid = decode(json!({"text":"  Late orders  "}));
        assert!(valid.validate_draft(&Catalog).is_ok());
        assert_eq!(
            serde_json::to_value(valid).unwrap()["nodes"][0]["description"],
            json!({"text":"  Late orders  ", "display":"hidden"})
        );
        for invalid in [
            json!({"text":" ", "display":"unknown"}),
            json!({"text":"é".repeat(16_385)}),
        ] {
            let error = decode(invalid).validate_draft(&Catalog).unwrap_err();
            assert!(error.to_string().contains("invoices"));
        }
    }

    impl NodeCatalog for Catalog {
        fn check(&self, kind: &str) -> Result<(), String> {
            match kind {
                "start" | "noop" | "if" | "merge" | "note" => Ok(()),
                "shell" => Err("node type `shell` is disabled".into()),
                other => Err(format!("unknown node type `{other}`")),
            }
        }
        fn is_trigger(&self, kind: &str) -> bool {
            kind == "start"
        }
        fn input_ports(&self, node: &Node) -> Vec<String> {
            match node.kind.as_str() {
                "start" | "note" => vec![],
                "merge" => vec!["input1".into(), "input2".into()],
                _ => vec![MAIN_PORT.into()],
            }
        }
        fn declared_output_ports(&self, node: &Node) -> Vec<String> {
            match node.kind.as_str() {
                "if" => vec!["true".into(), "false".into()],
                "note" => vec![],
                _ => vec![MAIN_PORT.into()],
            }
        }
    }

    #[test]
    fn disabled_nodes_keep_their_declared_ports_and_legacy_nodes_default_to_enabled() {
        let mut flow: FlowDefinition = serde_json::from_value(serde_json::json!({
            "nodes": [{"id":"start","type":"start"}, {"id":"branch","type":"if","disabled":true},
                      {"id":"note","type":"note"}, {"id":"next","type":"noop"}],
            "edges": [{"from":"start","to":"branch"}, {"from":"branch","from_port":"false","to":"next"}]
        }))
        .unwrap();
        assert!(!flow.nodes[0].disabled);
        assert!(flow.nodes[1].disabled);
        let json = serde_json::to_value(&flow).unwrap();
        assert!(json["nodes"][0].get("disabled").is_none());
        assert_eq!(json["nodes"][1]["disabled"], true);
        flow.nodes[1].settings.on_error = OnError::Continue;
        assert_eq!(
            Catalog.bypass_output(&flow.nodes[1]).as_deref(),
            Some("true")
        );
        assert!(flow.validate(&Catalog).is_ok());

        flow.nodes[0].disabled = true;
        assert_eq!(
            flow.validate(&Catalog).unwrap_err(),
            ValidationError::CannotDisable("start".into())
        );
        flow.nodes[0].disabled = false;
        flow.nodes[2].disabled = true;
        assert_eq!(
            flow.validate(&Catalog).unwrap_err(),
            ValidationError::CannotDisable("note".into())
        );
    }

    #[test]
    fn orders_diamond() {
        let mut flow = FlowDefinition {
            nodes: vec![
                node("d", "noop"),
                node("b", "noop"),
                node("c", "noop"),
                node("a", "noop"),
            ],
            edges: vec![
                edge("a", "b"),
                edge("a", "c"),
                edge("b", "d"),
                edge("c", "d"),
            ],
        };
        let order = |graph: &FlowDefinition| {
            graph
                .execution_order()
                .unwrap()
                .iter()
                .map(|n| n.id.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(order(&flow), ["a", "c", "b", "d"]);
        flow.edges.swap(0, 1);
        assert_eq!(order(&flow), ["a", "b", "c", "d"]);
        flow.edges[0].from_port = "true".into();
        flow.edges[1].from_port = "false".into();
        assert_eq!(order(&flow), ["a", "b", "c", "d"]);
        // Even the last connection cannot release a join that's waiting on b.
        flow.edges.push(edge("a", "d"));
        assert_eq!(order(&flow), ["a", "b", "c", "d"]);
    }

    #[test]
    fn rejects_cycle() {
        let flow = FlowDefinition {
            nodes: vec![node("a", "noop"), node("b", "noop")],
            edges: vec![edge("a", "b"), edge("b", "a")],
        };
        assert_eq!(flow.execution_order().unwrap_err(), ValidationError::Cycle);
    }

    #[test]
    fn rejects_unknown_node() {
        let flow = FlowDefinition {
            nodes: vec![node("a", "noop")],
            edges: vec![edge("a", "x")],
        };
        assert_eq!(
            flow.execution_order().unwrap_err(),
            ValidationError::UnknownNode("x".into())
        );
    }

    #[test]
    fn rejects_duplicates() {
        let flow = FlowDefinition {
            nodes: vec![node("a", "noop"), node("a", "noop")],
            edges: vec![],
        };
        assert_eq!(
            flow.execution_order().unwrap_err(),
            ValidationError::DuplicateNode("a".into())
        );
    }

    #[test]
    fn validates_ports_and_merge_inputs() {
        let mut flow = FlowDefinition {
            nodes: vec![node("s", "start"), node("i", "if"), node("m", "merge")],
            edges: vec![
                edge("s", "i"),
                edge("i", "m").ports("true", "input1"),
                edge("i", "m").ports("false", "input2"),
            ],
        };
        assert!(flow.validate(&Catalog).is_ok());

        flow.edges[2] = edge("i", "m").ports("false", "input1");
        assert_eq!(
            flow.validate(&Catalog).unwrap_err(),
            ValidationError::InputTaken {
                node: "m".into(),
                port: "input1".into()
            }
        );

        flow.edges[2] = edge("i", "m").ports("maybe", "input2");
        assert!(matches!(
            flow.validate(&Catalog).unwrap_err(),
            ValidationError::UnknownPort {
                direction: "output",
                ..
            }
        ));
    }

    #[test]
    fn requires_a_trigger_without_inputs() {
        let none = FlowDefinition {
            nodes: vec![node("a", "noop")],
            edges: vec![],
        };
        assert_eq!(
            none.validate(&Catalog).unwrap_err(),
            ValidationError::MissingTrigger
        );

        let into_trigger = FlowDefinition {
            nodes: vec![node("a", "noop"), node("s", "start")],
            edges: vec![edge("a", "s")],
        };
        assert_eq!(
            into_trigger.validate(&Catalog).unwrap_err(),
            ValidationError::EdgeIntoTrigger("s".into())
        );
    }

    #[test]
    fn supports_multiple_trigger_roots_and_selects_one() {
        let flow = FlowDefinition {
            nodes: vec![
                node("manual", "start"),
                node("web", "start"),
                node("work", "noop"),
            ],
            edges: vec![edge("manual", "work"), edge("web", "work")],
        };
        assert!(flow.validate(&Catalog).is_ok());
        assert_eq!(flow.select_trigger(&Catalog, None).unwrap().id, "manual");
        assert_eq!(
            flow.select_trigger(&Catalog, Some("web")).unwrap().id,
            "web"
        );
        assert!(matches!(
            flow.select_trigger(&Catalog, Some("work")),
            Err(ValidationError::InvalidTrigger(_))
        ));
    }

    #[test]
    fn rejects_disabled_and_unknown_types() {
        let flow = FlowDefinition {
            nodes: vec![node("s", "start"), node("x", "shell")],
            edges: vec![edge("s", "x")],
        };
        assert!(matches!(
            flow.validate(&Catalog).unwrap_err(),
            ValidationError::InvalidType { .. }
        ));
    }

    #[test]
    fn reads_legacy_branch_field() {
        let e: Edge = serde_json::from_str(r#"{"from":"a","to":"b","branch":"true"}"#).unwrap();
        assert_eq!(e.from_port, "true");
        assert_eq!(e.to_port, MAIN_PORT);
        let plain: Edge = serde_json::from_str(r#"{"from":"a","to":"b"}"#).unwrap();
        assert_eq!(
            serde_json::to_string(&plain).unwrap(),
            r#"{"from":"a","to":"b"}"#
        );
    }
}
