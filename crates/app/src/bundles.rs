use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Postgres, Transaction, types::Json};
use wormation_db::{
    PgPool, Uuid, credentials, environments as store_env, flows as store, retention::FlowSettings,
    versions,
};
use wormation_engine::FlowDefinition;
use wormation_nodes::Registry;

use crate::{Error, Result, environments, flows};
pub(crate) mod placeholder;
pub mod skills;

pub const MAX_FLOWS: usize = 50;
pub const MAX_FLEET_FLOWS: usize = 200;
pub const MAX_BYTES: usize = 2 * 1024 * 1024;
const FORMAT: u32 = 1;
const FLEET_FORMAT: u32 = 2;
const PINNED: u32 = 3;
const PINNED_FLEET: u32 = 4;
pub const WITH_SKILLS: u32 = 5;
const FLEET_WITH_SKILLS: u32 = 6;

fn format(flows: &[Workflow]) -> u32 {
    if skills::included(flows) {
        WITH_SKILLS
    } else if pinned(flows) {
        PINNED
    } else {
        FORMAT
    }
}

pub(crate) fn pinned(flows: &[Workflow]) -> bool {
    flows.iter().any(|flow| {
        flow.definition
            .nodes
            .iter()
            .any(|n| n.behavior_version.is_some())
    })
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Credential {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Workflow {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub skills: BTreeMap<String, skills::Portable>,
    pub key: Uuid,
    pub name: String,
    pub definition: FlowDefinition,
    pub settings: FlowSettings,
    pub credentials: Vec<Credential>,
}

#[derive(Serialize, Deserialize)]
pub struct Bundle {
    pub format: u32,
    pub variables: BTreeMap<String, Value>,
    pub flows: Vec<Workflow>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FleetBundle {
    format: u32,
    batches: Vec<Vec<Workflow>>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum BundleFile {
    Fleet(FleetBundle),
    Single(Bundle),
}

pub fn bundle(flows: Vec<Workflow>, variables: BTreeMap<String, Value>) -> Bundle {
    Bundle {
        format: format(&flows),
        variables,
        flows,
    }
}

pub fn canonical_json(input: &impl Serialize) -> serde_json::Result<String> {
    let mut value = serde_json::to_value(input)?;
    value.sort_all_objects();
    serde_json::to_string_pretty(&value)
}

pub fn decode(text: &str) -> Result<Bundle> {
    if text.len() > MAX_BYTES {
        return Err(Error::Invalid("bundle exceeds 2 MiB".into()));
    }
    let file: BundleFile = serde_json::from_str(text)
        .map_err(|error| Error::Invalid(format!("invalid bundle JSON: {error}")))?;
    match file {
        BundleFile::Single(bundle)
            if bundle.format == format(&bundle.flows)
                && bundle.flows.len() <= MAX_FLOWS
                && bundle.variables.len() <= 128 =>
        {
            Ok(bundle)
        }
        BundleFile::Fleet(bundle)
            if bundle.format
                == (if bundle.batches.iter().any(|b| skills::included(b)) {
                    FLEET_WITH_SKILLS
                } else if bundle.batches.iter().any(|b| pinned(b)) {
                    PINNED_FLEET
                } else {
                    FLEET_FORMAT
                })
                && bundle
                    .batches
                    .iter()
                    .all(|batch| !batch.is_empty() && batch.len() <= MAX_FLOWS)
                && bundle.batches.iter().map(Vec::len).sum::<usize>() <= MAX_FLEET_FLOWS =>
        {
            Ok(Bundle {
                format: bundle.format,
                variables: BTreeMap::new(),
                flows: bundle.batches.into_iter().flatten().collect(),
            })
        }
        _ => Err(Error::Invalid(
            "unsupported bundle format or too many flows or variables".into(),
        )),
    }
}

fn walk_strings(
    value: &mut Value,
    replace: &mut impl FnMut(&mut String) -> Result<()>,
) -> Result<()> {
    match value {
        Value::Array(values) => values
            .iter_mut()
            .try_for_each(|value| walk_strings(value, replace)),
        Value::Object(object) => object
            .values_mut()
            .try_for_each(|value| walk_strings(value, replace)),
        Value::String(value) => replace(value),
        _ => Ok(()),
    }
}

fn linked_flow(raw: &mut Value, map: &BTreeMap<Uuid, Uuid>) -> Result<()> {
    let target: Uuid = raw
        .as_str()
        .and_then(|id| id.parse().ok())
        .ok_or_else(|| Error::Invalid("a bundled flow reference must be a saved flow ID".into()))?;
    let id = map
        .get(&target)
        .ok_or_else(|| Error::Invalid(format!("include referenced flow {target} in the bundle")))?;
    *raw = Value::String(id.to_string());
    Ok(())
}

pub(crate) fn credential_ids(
    registry: &Registry,
    definition: &FlowDefinition,
) -> Result<BTreeSet<Uuid>> {
    let mut ids = BTreeSet::new();
    for node in &definition.nodes {
        ids.extend(node_credential_ids(registry, node)?);
    }
    Ok(ids)
}

pub(crate) fn node_credential_ids(
    registry: &Registry,
    node: &wormation_engine::Node,
) -> Result<BTreeSet<Uuid>> {
    let mut ids = registry
        .node_credentials(node)
        .map_err(Error::Invalid)?
        .into_iter()
        .map(|reference| reference.id)
        .collect::<BTreeSet<_>>();
    // A credential can still be selected in a saved node whose authentication
    // mode is currently disabled. Make those fields portable too.
    if let Some(implementation) = registry.resolve(node) {
        for field in implementation.descriptor().credentials {
            if let Some(value) = node
                .config
                .get(field.field)
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
            {
                ids.insert(value.parse().map_err(|_| {
                    Error::Invalid(format!("invalid credential reference in node {}", node.id))
                })?);
            }
        }
    }
    Ok(ids)
}

fn rewrite_graph(
    definition: &mut FlowDefinition,
    settings: &mut FlowSettings,
    flow_ids: &BTreeMap<Uuid, Uuid>,
    mut credential: impl FnMut(&mut String) -> Result<()>,
) -> Result<()> {
    if let Some(target) = settings.error_flow_id {
        settings.error_flow_id =
            Some(*flow_ids.get(&target).ok_or_else(|| {
                Error::Invalid(format!("include error flow {target} in the bundle"))
            })?);
    }
    for node in &mut definition.nodes {
        node.pin_data.clear();
        if let Some(position) = &mut node.position {
            position.x = (position.x * 100.0).round() / 100.0;
            position.y = (position.y * 100.0).round() / 100.0;
        }
        if node.kind == wormation_triggers::subflow::EXECUTE_KIND {
            if node.config["mode"] == wormation_triggers::subflow::DYNAMIC_MODE {
                wormation_triggers::subflow::dynamic_targets(&node.config)
                    .map_err(|error| Error::Invalid(error.to_string()))?;
                for alias in node.config["targets"].as_array_mut().into_iter().flatten() {
                    linked_flow(&mut alias["value"], flow_ids)?;
                }
                if let Some(config) = node.config.as_object_mut() {
                    config.remove("flowId");
                }
            } else {
                let target = node.config.get_mut("flowId").ok_or_else(|| {
                    Error::Invalid("bundled Execute Flow node needs a target".into())
                })?;
                linked_flow(target, flow_ids)?;
                if let Some(config) = node.config.as_object_mut() {
                    config.remove("targets");
                    config.remove("selector");
                }
            }
        }
        if node.kind == "ai.agent" {
            // Agent tools accept either JSON text or a native array.
            if let Some(text) = node.config["tools"]
                .as_str()
                .filter(|text| !text.trim().is_empty())
            {
                node.config["tools"] = serde_json::from_str(text)
                    .map_err(|_| Error::Invalid("invalid agent tools JSON".into()))?;
            }
            if let Some(tools) = node.config.get_mut("tools").and_then(Value::as_array_mut) {
                for tool in tools {
                    if let Some(fields) = tool.as_object_mut() {
                        fields.remove("previewAutomatic");
                    }
                    if tool["kind"] == "flow" {
                        let target = tool.get_mut("flowId").ok_or_else(|| {
                            Error::Invalid("bundled flow tool needs a target".into())
                        })?;
                        linked_flow(target, flow_ids)?;
                    }
                }
            }
        }
        walk_strings(&mut node.config, &mut credential)?;
    }
    Ok(())
}

pub fn export_workflows(
    rows: Vec<versions::Portable>,
    credentials: &[credentials::Metadata],
    registry: &Registry,
) -> Result<Vec<Workflow>> {
    if rows.len() > MAX_FLOWS {
        return Err(Error::Invalid("select at most 50 flows".into()));
    }
    export(rows, credentials, registry)
}

pub async fn export_fleet(
    pool: &PgPool,
    tenant: Uuid,
    mut rows: Vec<versions::Portable>,
    credentials: &[credentials::Metadata],
    registry: &Registry,
) -> Result<String> {
    if rows.len() > MAX_FLEET_FLOWS {
        return Err(Error::Invalid(
            "a fleet bundle can contain at most 200 published workflows".into(),
        ));
    }
    rows.sort_unstable_by_key(|row| row.portable_id);
    let mut workflows = export(rows, credentials, registry)?;
    skills::attach(&mut *pool.acquire().await?, tenant, &mut workflows).await?;
    canonical_json(&serde_json::json!({
        "format": if skills::included(&workflows){FLEET_WITH_SKILLS}else if pinned(&workflows) { PINNED_FLEET } else { FLEET_FORMAT },
        "batches": workflows.chunks(MAX_FLOWS).collect::<Vec<_>>(),
    }))
    .map_err(|_| Error::Invalid("fleet bundle could not be serialized".into()))
}

fn export(
    rows: Vec<versions::Portable>,
    credentials: &[credentials::Metadata],
    registry: &Registry,
) -> Result<Vec<Workflow>> {
    let ids = rows
        .iter()
        .map(|flow| (flow.id, flow.portable_id))
        .collect();
    let metadata: BTreeMap<_, _> = credentials
        .iter()
        .map(|credential| (credential.id, credential))
        .collect();
    rows.into_iter()
        .map(|row| {
            let references = credential_ids(registry, &row.definition.0)?;
            let mut descriptors = BTreeMap::new();
            for id in references {
                let metadata = metadata
                    .get(&id)
                    .ok_or(Error::NotFound("referenced credential"))?;
                descriptors.insert(
                    id.to_string(),
                    Credential {
                        name: metadata.name.clone(),
                        kind: metadata.kind.clone(),
                    },
                );
            }
            let required = descriptors
                .values()
                .cloned()
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect::<Vec<_>>();
            let mut definition = row.definition.0;
            let mut settings = row.settings.0;
            // Environment assignment is supplied by the deployment importing this bundle.
            settings.environment = None;
            settings.folder.clear();
            rewrite_graph(&mut definition, &mut settings, &ids, |value| {
                if let Some(descriptor) = descriptors.get(value) {
                    let index = required
                        .binary_search(descriptor)
                        .expect("descriptor collected above");
                    *value = placeholder::encode(index);
                }
                Ok(())
            })?;
            Ok(Workflow {
                skills: Default::default(),
                key: row.portable_id,
                name: row.name,
                definition,
                settings,
                credentials: required,
            })
        })
        .collect()
}

pub struct Import {
    workflow: Workflow,
    local_id: Uuid,
    expected_version: Option<i64>,
    prepared: flows::Prepared,
}

pub type LocalFlows = BTreeMap<Uuid, (Uuid, i64)>;

pub async fn existing(pool: &PgPool, tenant: Uuid, keys: &[Uuid]) -> Result<LocalFlows> {
    Ok(versions::portable_ids(pool, tenant, keys)
        .await?
        .into_iter()
        .map(|(key, id, version)| (key, (id, version)))
        .collect())
}

fn unique_credential(credentials: &[credentials::Metadata], required: &Credential) -> Option<Uuid> {
    let mut matches = credentials
        .iter()
        .filter(|c| c.name == required.name && c.kind == required.kind);
    let id = matches.next()?.id;
    matches.next().is_none().then_some(id)
}

pub fn prepare_import(
    input: Vec<Workflow>,
    environment: Option<&str>,
    local: &LocalFlows,
    credentials: &[credentials::Metadata],
    registry: &Registry,
) -> Result<Vec<Import>> {
    prepare_import_with(input, environment, local, registry, |required| {
        unique_credential(credentials, required).ok_or_else(|| {
            Error::Invalid(format!(
                "configure exactly one {:?} credential named {:?}",
                required.kind, required.name
            ))
        })
    })
}

// Validate the full graph with temporary IDs (some triggers parse UUIDs).
// Only non-executable labels, never fabricated credential links, reach storage.
pub fn prepare_draft_import(
    input: Vec<Workflow>,
    environment: Option<&str>,
    credentials: &[credentials::Metadata],
    registry: &Registry,
) -> Result<Vec<Import>> {
    let mut missing = BTreeMap::new();
    let mut imports = prepare_import_with(
        input,
        environment,
        &LocalFlows::new(),
        registry,
        |required| {
            if let Some(id) = unique_credential(credentials, required) {
                return Ok(id);
            }
            let id = Uuid::new_v4();
            let label = format!("{} · {}", required.kind, required.name);
            missing.insert(id, label.chars().take(180).collect());
            Ok(id)
        },
    )?;
    for import in &mut imports {
        mark_missing(
            &mut import.workflow.definition,
            &mut import.prepared,
            &missing,
        )?;
    }
    Ok(imports)
}

pub(crate) const UNRESOLVED: &str = "unresolved credential: ";

pub(crate) fn prepare_single(
    registry: &Registry,
    name: &str,
    definition: &mut FlowDefinition,
    settings: Option<&FlowSettings>,
    credentials: &std::collections::HashMap<Uuid, Vec<String>>,
) -> Result<flows::Prepared> {
    let mut missing = BTreeMap::new();
    let mut check = |value: &mut Value, types: &[&str]| {
        let id = value.as_str().and_then(|s| s.parse::<Uuid>().ok());
        if id
            .and_then(|id| credentials.get(&id))
            .is_some_and(|kinds| kinds.iter().any(|kind| types.contains(&kind.as_str())))
        {
            return;
        }
        let temporary = Uuid::new_v4();
        missing.insert(temporary, types.join(" or "));
        *value = Value::String(temporary.to_string());
    };
    for node in &mut definition.nodes {
        let Some(implementation) = registry.resolve(node) else {
            continue;
        };
        for field in implementation.credential_fields(&node.config) {
            let value = &node.config[field.field];
            if (field.required && !node.disabled) || !(value.is_null() || value == "") {
                if !node.config.is_object() && !node.config.is_null() {
                    return Err(Error::Invalid(
                        "expected a node configuration object".into(),
                    ));
                }
                if field.types.is_empty() {
                    let descriptor = implementation.descriptor();
                    let kinds = descriptor.plugin_types();
                    if kinds.is_empty() {
                        return Err(Error::Invalid("missing plugin credential type".into()));
                    }
                    check(&mut node.config[field.field], &kinds);
                } else {
                    check(&mut node.config[field.field], field.types);
                }
            }
        }
        if node.kind == "ai.agent" {
            if let Some(text) = node.config["tools"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
            {
                node.config["tools"] = serde_json::from_str(text)
                    .map_err(|_| Error::Invalid("invalid agent tools JSON".into()))?;
            }
            for tool in node
                .config
                .get_mut("tools")
                .and_then(Value::as_array_mut)
                .into_iter()
                .flatten()
            {
                if tool["kind"] == "mcp" {
                    check(&mut tool["credential"], &["mcpServer"]);
                } else if tool["kind"] == "http" && !tool["credential"].is_null() {
                    check(&mut tool["credential"], wormation_nodes::HTTP_CREDENTIALS);
                }
            }
        }
    }
    let mut prepared = flows::prepare_graph(registry, name, definition, settings, true)?;
    mark_missing(definition, &mut prepared, &missing)?;
    Ok(prepared)
}

fn mark_missing(
    definition: &mut FlowDefinition,
    prepared: &mut flows::Prepared,
    missing: &BTreeMap<Uuid, String>,
) -> Result<()> {
    if missing.is_empty() {
        return Ok(());
    }
    prepared
        .credentials
        .retain(|r| !missing.contains_key(&r.id));
    for node in &mut definition.nodes {
        walk_strings(&mut node.config, &mut |value| {
            if let Ok(id) = value.parse::<Uuid>()
                && let Some(label) = missing.get(&id)
            {
                *value = format!("{UNRESOLVED}{label}");
            }
            Ok(())
        })?;
    }
    Ok(())
}

fn bind_credential(value: &mut String, choices: &[Uuid]) -> Result<()> {
    if let Some(index) = placeholder::strip_prefix(value) {
        let choice = index
            .parse::<usize>()
            .ok()
            .and_then(|index| choices.get(index))
            .ok_or_else(|| Error::Invalid("invalid credential placeholder".into()))?;
        *value = choice.to_string();
    }
    Ok(())
}

pub(crate) fn validate_portable_graph(registry: &Registry, workflow: &Workflow) -> Result<()> {
    if workflow.credentials.is_empty() {
        return flows::validate(registry, &workflow.definition);
    }
    // Plugin config checks expect UUIDs before deployment bindings are chosen.
    // Only the validation copy sees temporary IDs; the artifact keeps its aliases.
    let choices: Vec<_> = workflow
        .credentials
        .iter()
        .map(|_| Uuid::new_v4())
        .collect();
    let mut definition = workflow.definition.clone();
    for node in &mut definition.nodes {
        walk_strings(&mut node.config, &mut |value| {
            bind_credential(value, &choices)
        })?;
    }
    flows::validate(registry, &definition)
}

pub(crate) fn prepare_import_with(
    input: Vec<Workflow>,
    environment: Option<&str>,
    local: &LocalFlows,
    registry: &Registry,
    mut credential: impl FnMut(&Credential) -> Result<Uuid>,
) -> Result<Vec<Import>> {
    if !registry.versioned_writes() && pinned(&input) {
        return Err(Error::Invalid(
            "versioned imports require a coordinated cutover".into(),
        ));
    }
    if let Some(environment) = environment {
        environments::validate_name(environment)?;
    }
    let mut ids: BTreeMap<_, _> = local.iter().map(|(key, (id, _))| (*key, *id)).collect();
    let mut keys = BTreeSet::new();
    for workflow in &input {
        if !keys.insert(workflow.key) {
            return Err(Error::Invalid("duplicate bundle flow key".into()));
        }
        ids.entry(workflow.key).or_insert_with(Uuid::new_v4);
    }
    input
        .into_iter()
        .map(|mut workflow| {
            let choices: Vec<Uuid> = workflow
                .credentials
                .iter()
                .map(&mut credential)
                .collect::<Result<_>>()?;
            rewrite_graph(
                &mut workflow.definition,
                &mut workflow.settings,
                &ids,
                |value| bind_credential(value, &choices),
            )?;
            workflow.settings.environment = environment
                .filter(|environment| *environment != environments::DEFAULT)
                .map(str::to_owned);
            let prepared = flows::prepare(
                registry,
                &workflow.name,
                &workflow.definition,
                Some(&workflow.settings),
            )?;
            if credential_ids(registry, &workflow.definition)?
                .iter()
                .any(|id| !choices.contains(id))
            {
                return Err(Error::Invalid(
                    "bundle credential references must use placeholders".into(),
                ));
            }
            Ok(Import {
                local_id: ids[&workflow.key],
                expected_version: local.get(&workflow.key).map(|(_, version)| *version),
                workflow,
                prepared,
            })
        })
        .collect()
}

pub async fn write(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    imports: &[Import],
    actor: Option<Uuid>,
    message: &str,
) -> Result<Vec<(Uuid, Uuid, i64)>> {
    write_authorized(
        tx,
        tenant,
        imports,
        wormation_db::internal_tables::Authority {
            actor,
            ..Default::default()
        },
        message,
    )
    .await
}

pub async fn write_authorized(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    imports: &[Import],
    authority: wormation_db::internal_tables::Authority,
    message: &str,
) -> Result<Vec<(Uuid, Uuid, i64)>> {
    write_scoped(tx, tenant, imports, authority, message, None).await
}

pub(crate) async fn write_scoped(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    imports: &[Import],
    authority: wormation_db::internal_tables::Authority,
    message: &str,
    package_scope: Option<(&str, Option<Uuid>)>,
) -> Result<Vec<(Uuid, Uuid, i64)>> {
    let mut result = Vec::with_capacity(imports.len());
    for import in imports {
        crate::packages::check_references(tx, tenant, &import.workflow.definition).await?;
    }
    for import in imports {
        let flow = &import.workflow;
        let access = crate::internal_tables::require_author(&flow.definition, authority.access)?;
        if access.permits_kv(false)
            && !wormation_db::workers::supports(
                &mut **tx,
                crate::flows::kv_capability(&flow.definition),
            )
            .await?
        {
            return Err(Error::Conflict(
                "Upgrade all online workers before importing KV Store references",
            ));
        }
        let published = package_scope.is_some_and(|(_, release)| release.is_some());
        if published
            && let Some(problem) =
                crate::internal_tables::diagnostics_in(tx, tenant, &flow.definition)
                    .await?
                    .into_iter()
                    .next()
        {
            return Err(Error::Invalid(problem));
        }
        let edit = versions::Edit {
            actor: authority.actor,
            table_authority: if published {
                wormation_db::internal_tables::Authority {
                    access,
                    ..authority
                }
            } else {
                Default::default()
            },
            message,
            expected_version: import.expected_version,
            ..Default::default()
        };
        let row = store::save_in(
            tx,
            tenant,
            store::Save {
                id: import.expected_version.map(|_| import.local_id),
                name: flow.name.trim(),
                definition: &flow.definition,
                enabled: false,
                settings: Some(&flow.settings),
                credentials: &import.prepared.credentials,
                registrations: &import.prepared.registrations,
            },
            &edit,
            Some((
                import.local_id,
                if package_scope.is_some() {
                    Uuid::new_v4()
                } else {
                    flow.key
                },
            )),
        )
        .await?
        .ok_or(Error::Conflict("a flow changed while importing"))?;
        if let Some((package, release)) = package_scope {
            wormation_db::packages::own(tx, tenant, row.id, package, release, flow.key).await?;
        }
        result.push((flow.key, row.id, row.draft_version));
    }
    for import in imports {
        store::validate_error_flow(
            &mut **tx,
            tenant,
            Some(import.local_id),
            Some(&import.workflow.settings),
        )
        .await?;
    }
    Ok(result)
}

pub async fn write_variables(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    environment: &str,
    values: BTreeMap<String, Value>,
) -> Result<()> {
    store_env::lock(tx, tenant).await?;
    if !values.is_empty() {
        store_env::register(tx, tenant, environment, false).await?;
    }
    for (name, value) in values {
        let variable = store_env::Variable {
            environment: environment.into(),
            name,
            value: Json(value),
        };
        environments::validate_variable(&variable)?;
        if !store_env::change(tx, tenant, &variable, false).await? {
            return Err(Error::Conflict(
                "this environment already has 128 variables",
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wormation_nodes::BuiltinOptions;

    #[test]
    fn node_descriptions_survive_bundle_export() {
        let mut source = decode(include_str!(
            "../../../examples/agent-skills/order-support.json"
        ))
        .unwrap();
        source.flows[0].definition.nodes[0].description = wormation_engine::NodeDescription::new(
            "start",
            "  **literal** {{ $json.id }}  ".into(),
            Some("sticky".into()),
        )
        .unwrap();
        assert_eq!(
            decode(&canonical_json(&source).unwrap()).unwrap().flows,
            source.flows
        );
    }

    #[test]
    fn portable_database_routes_survive_export() {
        let smoke = decode(include_str!(
            "../../../examples/node-smoke-tests/20-databases-redis-and-s3-read-only-fixtures.json"
        ))
        .unwrap();
        let restored =
            decode(&canonical_json(&bundle(smoke.flows.clone(), smoke.variables)).unwrap())
                .unwrap();
        assert_eq!(restored.flows, smoke.flows);
        assert_eq!(
            restored.flows[0]
                .definition
                .nodes
                .iter()
                .find(|n| n.id == "probe")
                .unwrap()
                .behavior_version,
            Some(2)
        );
    }

    #[test]
    fn portable_versions_require_distinct_formats() {
        let mut legacy = decode(include_str!(
            "../../../examples/agent-skills/order-support.json"
        ))
        .unwrap();
        assert_eq!(legacy.format, FORMAT);
        legacy.flows[0].definition.nodes[0].behavior_version = Some(1);
        assert!(decode(&canonical_json(&legacy).unwrap()).is_err());
        let pinned = bundle(legacy.flows, legacy.variables);
        let restored = decode(&canonical_json(&pinned).unwrap()).unwrap();
        assert_eq!(restored.format, PINNED);
        assert_eq!(
            restored.flows[0].definition.nodes[0].behavior_version,
            Some(1)
        );
        let mut fleet = json!({"format":FLEET_FORMAT,"batches":[restored.flows]});
        assert!(decode(&fleet.to_string()).is_err());
        fleet["format"] = json!(PINNED_FLEET);
        assert_eq!(decode(&fleet.to_string()).unwrap().flows, pinned.flows);
    }

    #[test]
    fn approval_review_and_custom_edges_survive_export_and_import() {
        let registry = Registry::with_builtins(&BuiltinOptions::default());
        registry.enable_versioned_writes();
        let source = decode(include_str!(
            "../../../examples/node-smoke-tests/fixtures/09-approval-v2.json"
        ))
        .unwrap()
        .flows
        .remove(0);
        let rows = vec![versions::Portable {
            id: Uuid::new_v4(),
            portable_id: source.key,
            name: source.name.clone(),
            definition: sqlx::types::Json(source.definition.clone()),
            settings: sqlx::types::Json(source.settings.clone()),
            version: 7,
        }];
        let exported = export_workflows(rows, &[], &registry).unwrap();
        let encoded = canonical_json(&bundle(exported, Default::default())).unwrap();
        let mut imported =
            prepare_draft_import(decode(&encoded).unwrap().flows, None, &[], &registry)
                .unwrap()
                .remove(0)
                .workflow;
        assert_eq!(imported.definition, source.definition);
        flows::validate(&registry, &imported.definition).unwrap();
        imported
            .definition
            .edges
            .retain(|e| e.from_port != "request_changes");
        assert!(flows::validate(&registry, &imported.definition).is_err());
        imported.definition.nodes[2].config["review"]["includeAnswers"] = json!(false);
        assert!(prepare_draft_import(vec![imported], None, &[], &registry).is_err());
    }

    #[test]
    fn portable_mixed_conditions_preserve_rule_semantics() {
        let registry = Registry::with_builtins(&BuiltinOptions::default());
        let bundle = decode(include_str!(
            "../../../examples/node-smoke-tests/04-if-filter-and-switch.json"
        ))
        .unwrap();
        let source = &bundle.flows[0];
        let rows = vec![versions::Portable {
            id: Uuid::new_v4(),
            portable_id: source.key,
            name: source.name.clone(),
            definition: sqlx::types::Json(source.definition.clone()),
            settings: sqlx::types::Json(source.settings.clone()),
            version: 1,
        }];
        let exported = export_workflows(rows, &[], &registry).unwrap();
        let encoded = canonical_json(&super::bundle(exported, Default::default())).unwrap();
        let imports =
            prepare_draft_import(decode(&encoded).unwrap().flows, None, &[], &registry).unwrap();
        let rules = |workflow: &Workflow| {
            workflow
                .definition
                .nodes
                .iter()
                .find(|n| n.id == "switch")
                .unwrap()
                .config["rules"]
                .clone()
        };
        let saved = rules(&imports[0].workflow);
        assert_eq!(saved, rules(&bundle.flows[0]));
        assert_eq!(
            saved[0]["conditions"]["conditions"][0]["operator"],
            "stringEquals"
        );
        assert_eq!(
            saved[1]["conditions"]["conditions"][0]["operator"],
            "equals"
        );
    }

    #[test]
    fn only_draft_imports_defer_credential_resolution() {
        let registry = Registry::with_builtins(&BuiltinOptions::default());
        let mut workflow = decode(include_str!(
            "../../../examples/agent-skills/order-support.json"
        ))
        .unwrap()
        .flows
        .remove(0);
        workflow.credentials.push(Credential {
            name: "Lookup".into(),
            kind: "mcpServer".into(),
        });
        workflow.definition.nodes[1].config["tools"] = json!([{
            "kind":"mcp", "name":"lookup", "remoteTool":"lookup",
            "credential":"wormation:credential:1"
        }]);
        let batch = vec![workflow.clone()];
        assert!(prepare_import(batch.clone(), None, &LocalFlows::new(), &[], &registry).is_err());
        let imports = prepare_draft_import(batch, None, &[], &registry).unwrap();
        let draft = &imports[0];
        assert!(draft.prepared.credentials.is_empty());
        let config = &draft.workflow.definition.nodes[1].config;
        assert!(
            config["tools"][0]["credential"]
                .as_str()
                .unwrap()
                .contains("Lookup")
        );
        assert!(flows::prepare(&registry, "test", &draft.workflow.definition, None).is_err());
        workflow.definition.nodes[1].config["credential"] = json!("wormation:credential:99");
        assert!(prepare_draft_import(vec![workflow], None, &[], &registry).is_err());
    }

    #[test]
    fn mcp_tool_calls_keep_their_pin_and_map_the_credential() {
        let registry = Registry::with_builtins(&BuiltinOptions::default());
        let text = include_str!("../../../examples/node-smoke-tests/66-mcp-tool-call.json");
        let bundle = decode(text).unwrap();
        let pinned = |workflow: &Workflow| {
            let node = workflow.definition.nodes.iter().find(|n| n.id == "lookup");
            node.unwrap().config.clone()
        };
        let source = pinned(&bundle.flows[0]);
        let id = Uuid::new_v4();
        let imports = prepare_import_with(
            bundle.flows,
            None,
            &LocalFlows::new(),
            &registry,
            |credential| {
                assert_eq!(credential.kind, "mcpServer");
                Ok(id)
            },
        )
        .unwrap();
        let config = pinned(&imports[0].workflow);
        assert_eq!(config["tool"], source["tool"]);
        assert_eq!(config["credential"], id.to_string());
        assert_eq!(imports[0].prepared.credentials[0].id, id);
        assert_eq!(
            imports[0].prepared.credentials[0].allowed_types,
            ["mcpServer"]
        );
    }

    #[test]
    fn importing_a_webhook_does_not_bypass_other_trigger_checks() {
        let registry = Registry::with_builtins(&BuiltinOptions::default());
        let mut definition = flows::default_definition();
        let node = &mut definition.nodes[0];
        node.kind = wormation_triggers::WEBHOOK.into();
        node.config = json!({"auth":"credential","path":"orders"});
        let prepared = prepare_single(
            &registry,
            "test",
            &mut definition,
            None,
            &Default::default(),
        )
        .unwrap();
        assert!(prepared.credentials.is_empty());
        assert!(flows::prepare(&registry, "test", &definition, None).is_err());
        definition.nodes[0].config["path"] = json!("");
        assert!(
            prepare_single(
                &registry,
                "test",
                &mut definition,
                None,
                &Default::default()
            )
            .is_err()
        );
    }
}
