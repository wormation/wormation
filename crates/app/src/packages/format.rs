use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use wormation_db::Uuid;
use wormation_engine::{FlowDefinition, NodeCatalog};
use wormation_nodes::Registry;
use wormation_triggers::{
    package::{self, Reference, Release},
    subflow::{self, InputSchema},
};

use crate::{Error, Result, bundles, environments};

pub const FORMAT: u32 = 1;
pub type Path = Vec<String>;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Draft {
    pub title: String,
    pub description: String,
    pub folders: BTreeSet<Path>,
    pub placement: BTreeMap<Uuid, Path>,
    pub entries: BTreeMap<String, Entry>,
    pub variables: BTreeSet<String>,
    /// Omitted when unset, so releases without an icon keep their digest.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub title: String,
    pub description: String,
    pub member: Uuid,
    pub trigger_node: String,
    pub result_node: String,
    pub result_port: String,
    pub output: InputSchema,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Contract {
    pub title: String,
    pub description: String,
    pub input: InputSchema,
    pub output: InputSchema,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    pub format: u32,
    pub package: String,
    pub version: String,
    pub draft: Draft,
    pub inputs: BTreeMap<String, InputSchema>,
    pub members: Vec<bundles::Workflow>,
    pub node_types: BTreeSet<String>,
    pub dependencies: BTreeSet<Release>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Summary {
    pub release: Release,
    pub title: String,
    pub description: String,
    pub entries: BTreeMap<String, Contract>,
    pub member_count: usize,
    pub dependencies: BTreeSet<Release>,
    #[serde(default)]
    pub deprecated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

pub fn hash(bytes: &str) -> String {
    hex::encode(Sha256::digest(bytes.as_bytes()))
}

fn slug(part: &str) -> bool {
    !part.is_empty()
        && part.len() <= 64
        && !part.starts_with('-')
        && !part.ends_with('-')
        && part
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

pub fn name(name: &str) -> Result<()> {
    if name
        .split_once('/')
        .is_some_and(|(namespace, package)| slug(namespace) && slug(package))
    {
        Ok(())
    } else {
        Err(Error::Invalid(
            "use a namespace/name with lowercase letters, digits and hyphens".into(),
        ))
    }
}

pub fn version(value: &str) -> Result<(i64, i64, i64)> {
    let parsed = semver::Version::parse(value)
        .ok()
        .filter(|version| version.pre.is_empty() && version.build.is_empty())
        .filter(|version| {
            [version.major, version.minor, version.patch]
                .iter()
                .all(|p| i64::try_from(*p).is_ok())
        })
        .ok_or_else(|| Error::Invalid("use an exact MAJOR.MINOR.PATCH package version".into()))?;
    Ok((
        parsed.major as i64,
        parsed.minor as i64,
        parsed.patch as i64,
    ))
}

pub fn draft(draft: &Draft) -> Result<()> {
    if draft.title.trim().is_empty() || draft.title.len() > 120 || draft.description.len() > 4_096 {
        return Err(Error::Invalid(
            "provide a title up to 120 bytes and a description up to 4 KiB".into(),
        ));
    }
    // An imported release can use an icon from a newer catalog. The UI then shows the default.
    if draft.icon.as_ref().is_some_and(|icon| icon.len() > 120) {
        return Err(Error::Invalid(
            "a package icon ID may be at most 120 bytes".into(),
        ));
    }
    if draft.folders.len() > 100
        || draft.placement.len() > 50
        || draft.entries.len() > 16
        || draft.variables.len() > 128
    {
        return Err(Error::Invalid(
            "a package supports up to 100 folders, 50 flows, 16 entries and 128 variables".into(),
        ));
    }
    for path in &draft.folders {
        if path.is_empty()
            || path.len() > 10
            || path
                .iter()
                .any(|name| name.trim().is_empty() || name.trim() != name || name.len() > 120)
        {
            return Err(Error::Invalid(
                "package folder names must be trimmed and paths may be at most ten levels deep"
                    .into(),
            ));
        }
        if path.len() > 1 && !draft.folders.contains(&path[..path.len() - 1]) {
            return Err(Error::Invalid(format!(
                "folder {path:?} has no parent folder"
            )));
        }
    }
    for path in draft.placement.values() {
        if !path.is_empty() && !draft.folders.contains(path) {
            return Err(Error::Invalid(format!(
                "member folder {path:?} does not exist"
            )));
        }
    }
    for (key, entry) in &draft.entries {
        if !slug(key)
            || entry.title.trim().is_empty()
            || entry.title.len() > 120
            || entry.description.len() > 4_096
        {
            return Err(Error::Invalid(format!(
                "entry {key:?} requires a stable key, title and bounded description"
            )));
        }
        entry
            .output
            .validate()
            .map_err(|error| Error::Invalid(format!("entry {key}: {error}")))?;
    }
    for variable in &draft.variables {
        environments::validate_variable(&wormation_db::environments::Variable {
            environment: environments::DEFAULT.into(),
            name: variable.clone(),
            value: sqlx::types::Json(Value::Null),
        })?;
    }
    Ok(())
}

pub fn contracts(
    draft: &Draft,
    members: &[bundles::Workflow],
    registry: &Registry,
) -> Result<BTreeMap<String, InputSchema>> {
    draft
        .entries
        .iter()
        .map(|(key, entry)| {
            let invalid = |message| Error::Invalid(format!("entry {key}: {message}"));
            let member = members
                .iter()
                .find(|member| member.key == entry.member)
                .ok_or_else(|| invalid("select a member of this package"))?;
            let trigger = member
                .definition
                .node(&entry.trigger_node)
                .filter(|node| node.kind == subflow::KIND && !node.disabled)
                .ok_or_else(|| invalid("select an enabled Sub-flow trigger"))?;
            let result = member
                .definition
                .node(&entry.result_node)
                .filter(|node| {
                    !node.disabled
                        && member
                            .definition
                            .path_to(&node.id)
                            .contains(trigger.id.as_str())
                })
                .ok_or_else(|| {
                    invalid("select an enabled result node reachable from the entry trigger")
                })?;
            if registry.resolve(result).is_some()
                && !registry.output_ports(result).contains(&entry.result_port)
            {
                return Err(invalid("the selected result port is unavailable"));
            }
            let schema = subflow::Trigger::parse(&trigger.config)
                .map_err(|error| Error::Invalid(format!("entry {key}: {error}")))?
                .input_schema;
            Ok((key.clone(), schema))
        })
        .collect()
}

fn inline_secrets(value: &Value) -> bool {
    match value {
        Value::Array(values) => values.iter().any(inline_secrets),
        Value::Object(object) => {
            let secret_header = object
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(|name| {
                    ["authorization", "proxy-authorization", "x-api-key"]
                        .iter()
                        .any(|header| name.eq_ignore_ascii_case(header))
                })
                && object
                    .get("value")
                    .and_then(Value::as_str)
                    .is_some_and(|text| !text.trim().is_empty());
            secret_header
                || object.iter().any(|(key, value)| {
                    (matches!(
                        key.to_ascii_lowercase().as_str(),
                        "password"
                            | "apikey"
                            | "api_key"
                            | "clientsecret"
                            | "client_secret"
                            | "accesstoken"
                            | "access_token"
                            | "refreshtoken"
                            | "refresh_token"
                            | "privatekey"
                            | "private_key"
                            | "authorization"
                            | "proxy-authorization"
                    ) && value.as_str().is_some_and(|text| !text.trim().is_empty()))
                        || inline_secrets(value)
                })
        }
        _ => false,
    }
}

pub(super) fn validate_local_node(
    registry: &Registry,
    member: &str,
    node: &wormation_engine::Node,
) -> Result<()> {
    let invalid =
        |message: &str| Error::Invalid(format!("member {}, node {}: {message}", member, node.id));
    if (node.kind.starts_with("trigger.") || registry.is_trigger(&node.kind))
        && node.kind != subflow::KIND
    {
        return Err(invalid("only Sub-flow triggers belong in a package"));
    }
    if node.kind == "core.variable" && node.config["scope"] != "tenant" {
        return Err(invalid("flow variables require a saved standalone flow"));
    }
    if node.kind == "ai.agent" {
        let tools = &node.config["tools"];
        let tools = if let Some(text) = tools.as_str().filter(|text| !text.trim().is_empty()) {
            serde_json::from_str(text).map_err(|_| invalid("invalid agent tools JSON"))?
        } else {
            tools.clone()
        };
        if tools
            .as_array()
            .is_some_and(|tools| tools.iter().any(|tool| tool["kind"] == "flow"))
        {
            return Err(invalid("remove agent flow tools"));
        }
    }
    if node.kind == subflow::EXECUTE_KIND && helper_target(node).is_none() {
        return Err(invalid("select a fixed member as the Execute Flow target"));
    }
    Ok(())
}

pub(super) fn helper_target(node: &wormation_engine::Node) -> Option<Uuid> {
    if node.kind != subflow::EXECUTE_KIND || node.config["mode"] == subflow::DYNAMIC_MODE {
        return None;
    }
    node.config["flowId"].as_str()?.parse().ok()
}

pub fn member_is_supported(registry: &Registry, member: &bundles::Workflow) -> Result<()> {
    let invalid = |message: &str| Error::Invalid(format!("member {}: {message}", member.name));
    if member.settings.error_flow_id.is_some() {
        return Err(invalid("remove the error-flow reference"));
    }
    if member.settings.environment.is_some() || !member.settings.folder.is_empty() {
        return Err(invalid(
            "use the package configuration for environment and folder",
        ));
    }
    for node in &member.definition.nodes {
        if node.kind == wormation_engine::cache::KIND {
            return Err(invalid("Cache requires a standalone flow"));
        }
        validate_local_node(registry, &member.name, node)?;
        let invalid_node = |message| {
            Error::Invalid(format!(
                "member {}, node {}: {message}",
                member.name, node.id
            ))
        };
        if !node.pin_data.is_empty() {
            return Err(invalid_node("package artifacts cannot carry pinned data"));
        }
        if inline_secrets(&node.config) {
            return Err(invalid_node(
                "move inline secrets to credentials before sharing",
            ));
        }
        if node.behavior_version.is_some() {
            registry.check_node(node).map_err(Error::Invalid)?;
        }
        if let Some(implementation) = registry.resolve(node) {
            for field in implementation.descriptor().credentials {
                let value = &node.config[field.field];
                if !value.is_null()
                    && value.as_str() != Some("")
                    && value
                        .as_str()
                        .and_then(bundles::placeholder::strip_prefix)
                        .and_then(|value| value.parse::<usize>().ok())
                        .is_none_or(|index| index >= member.credentials.len())
                {
                    return Err(invalid_node("credential fields must use package aliases"));
                }
            }
        }
    }
    Ok(())
}

pub fn references(definition: &FlowDefinition) -> Result<Vec<Reference>> {
    definition
        .nodes
        .iter()
        .filter(|node| node.kind == package::CALL_KIND)
        .map(|node| {
            Reference::from_config(&node.config).map_err(|_| {
                Error::Invalid(format!(
                    "node {} needs an exact package release and entry",
                    node.id
                ))
            })
        })
        .collect()
}

impl Artifact {
    pub fn decode(text: &str, registry: &Registry) -> Result<Self> {
        if text.len() > bundles::MAX_BYTES {
            return Err(Error::Invalid("package exceeds 2 MiB".into()));
        }
        let artifact: Self = serde_json::from_str(text)
            .map_err(|error| Error::Invalid(format!("invalid package JSON: {error}")))?;
        artifact.validate(registry)?;
        Ok(artifact)
    }

    pub fn canonical(&self) -> Result<String> {
        let content = bundles::canonical_json(self)
            .map_err(|error| Error::Invalid(format!("could not serialize package: {error}")))?;
        if content.len() > bundles::MAX_BYTES {
            return Err(Error::Invalid("canonical package exceeds 2 MiB".into()));
        }
        Ok(content)
    }

    pub fn validate(&self, registry: &Registry) -> Result<()> {
        if !registry.versioned_writes() && bundles::pinned(&self.members) {
            return Err(Error::Invalid(
                "versioned packages require a coordinated cutover".into(),
            ));
        }
        name(&self.package)?;
        version(&self.version)?;
        draft(&self.draft)?;
        if self.format
            != (if bundles::skills::included(&self.members) {
                3
            } else if bundles::pinned(&self.members) {
                2
            } else {
                FORMAT
            })
            || !(1..=50).contains(&self.members.len())
            || self.draft.entries.is_empty()
            || self.dependencies.len() > 16
        {
            return Err(Error::Invalid(
                "unsupported package format or number of members, entries or dependencies".into(),
            ));
        }
        let keys: BTreeSet<_> = self.members.iter().map(|member| member.key).collect();
        if keys.len() != self.members.len()
            || !self.draft.placement.keys().all(|key| keys.contains(key))
        {
            return Err(Error::Invalid(
                "duplicate package member or folder placement for a missing member".into(),
            ));
        }
        let mut node_types = BTreeSet::new();
        let mut dependencies = BTreeSet::new();
        for member in &self.members {
            member_is_supported(registry, member)?;
            for node in &member.definition.nodes {
                node_types.insert(node.kind.clone());
                if node.kind == subflow::EXECUTE_KIND {
                    let id = node.config["flowId"]
                        .as_str()
                        .and_then(|id| id.parse::<Uuid>().ok());
                    if !self.members.iter().any(|target| {
                        Some(target.key) == id
                            && target
                                .definition
                                .nodes
                                .iter()
                                .any(|node| node.kind == subflow::KIND && !node.disabled)
                    }) {
                        return Err(Error::Invalid(format!(
                            "member {}, node {} must call a member with an enabled Sub-flow trigger",
                            member.name, node.id
                        )));
                    }
                }
            }
            if member
                .definition
                .nodes
                .iter()
                .all(|node| registry.resolve(node).is_some())
            {
                bundles::validate_portable_graph(registry, member)
                    .map_err(|error| Error::Invalid(format!("member {}: {error}", member.name)))?;
            }
            for reference in references(&member.definition)? {
                name(&reference.release.package)?;
                version(&reference.release.version)?;
                if !slug(&reference.entry)
                    || reference.release.digest.len() != 64
                    || !reference
                        .release
                        .digest
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                    || (reference.release.package == self.package
                        && reference.release.version == self.version)
                {
                    return Err(Error::Invalid(
                        "invalid or circular package dependency".into(),
                    ));
                }
                dependencies.insert(reference.release);
            }
        }
        if dependencies != self.dependencies || node_types != self.node_types {
            return Err(Error::Invalid(
                "the dependency and node type inventories must match the member graphs".into(),
            ));
        }
        let inputs = contracts(&self.draft, &self.members, registry)?;
        if serde_json::to_value(inputs).ok() != serde_json::to_value(&self.inputs).ok() {
            return Err(Error::Invalid(
                "the entry input contracts must match their Sub-flow triggers".into(),
            ));
        }
        if serde_json::to_vec(&self.summary(String::new()))
            .map_or(true, |summary| summary.len() > 32 * 1024)
        {
            return Err(Error::Invalid(
                "package release metadata and entry contracts must fit in 32 KiB".into(),
            ));
        }
        Ok(())
    }

    pub fn summary(&self, digest: String) -> Summary {
        Summary {
            release: Release {
                package: self.package.clone(),
                version: self.version.clone(),
                digest,
            },
            title: self.draft.title.clone(),
            description: self.draft.description.clone(),
            icon: self.draft.icon.clone(),
            entries: self
                .draft
                .entries
                .iter()
                .filter_map(|(key, entry)| {
                    self.inputs.get(key).map(|input| {
                        (
                            key.clone(),
                            Contract {
                                title: entry.title.clone(),
                                description: entry.description.clone(),
                                input: input.clone(),
                                output: entry.output.clone(),
                            },
                        )
                    })
                })
                .collect(),
            member_count: self.members.len(),
            dependencies: self.dependencies.clone(),
            deprecated: false,
        }
    }

    pub fn credentials(&self) -> BTreeSet<bundles::Credential> {
        self.members
            .iter()
            .flat_map(|member| member.credentials.iter().cloned())
            .collect()
    }
}

pub fn compatible(earlier: &Summary, later: &Summary) -> Result<()> {
    for (key, old) in &earlier.entries {
        if later.entries.get(key).is_none_or(|new| {
            old.input.shape() != new.input.shape() || old.output.shape() != new.output.shape()
        }) {
            return Err(Error::Invalid(format!(
                "entry {key} changes its contract; use a different major release"
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Artifact, Registry, Uuid, Value, bundles};
    use serde_json::json;
    use wormation_nodes::{
        BuiltinOptions, CredentialField, Node, NodeContext, NodeDescriptor, NodeError, NodeResult,
    };

    struct PluginApi(NodeDescriptor);

    #[async_trait::async_trait]
    impl Node for PluginApi {
        fn descriptor(&self) -> NodeDescriptor {
            self.0.clone()
        }

        fn check_config(&self, config: &Value) -> Result<(), String> {
            if !config["credential"]
                .as_str()
                .is_some_and(|id| id.parse::<Uuid>().is_ok())
            {
                return Err("select a valid plugin credential".into());
            }
            Ok(())
        }

        async fn execute(&self, _: NodeContext<'_>) -> Result<NodeResult, NodeError> {
            unreachable!()
        }
    }

    #[test]
    fn package_review_validates_plugin_credentials_without_changing_the_artifact() {
        let mut registry = Registry::with_builtins(&BuiltinOptions::default());
        registry.register(std::sync::Arc::new(PluginApi(NodeDescriptor {
            kind: "plugin.example.api".into(),
            credentials: &[CredentialField {
                field: "credential",
                types: &[],
                required: true,
            }],
            config_schema: json!({"pluginCredential": {"type": "exampleApi"}}),
            ..registry.get("core.noop").unwrap().descriptor()
        })));
        let mut artifact = Artifact::decode(
            include_str!(
                "../../../../examples/node-smoke-tests/fixtures/48-echo.wormation-package.json"
            ),
            &registry,
        )
        .unwrap();
        artifact.node_types.remove("core.set");
        artifact.node_types.insert("plugin.example.api".into());
        let member = &mut artifact.members[0];
        member.credentials.push(bundles::Credential {
            name: "Bookmarks".into(),
            kind: "exampleApi".into(),
        });
        member.definition.nodes[1].kind = "plugin.example.api".into();
        for prefix in ["wormation", "rustmation"] {
            artifact.members[0].definition.nodes[1].config =
                json!({"credential": format!("{prefix}:credential:0")});
            let text = artifact.canonical().unwrap();
            let reviewed = Artifact::decode(&text, &registry).unwrap();
            assert_eq!(reviewed.canonical().unwrap(), text);
        }
        for invalid in [json!("wormation:credential:1"), json!(Uuid::new_v4())] {
            artifact.members[0].definition.nodes[1].config = json!({"credential": invalid});
            assert!(artifact.validate(&registry).is_err());
        }
        artifact.members[0].definition.nodes[1].config = json!({});
        let error = artifact.validate(&registry).unwrap_err().to_string();
        assert!(
            error.contains("Echo message") && error.contains("select a valid plugin credential")
        );
    }
}
