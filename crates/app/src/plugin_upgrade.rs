//! Inventory, review and explicitly apply upgrades without invoking guest execution.
use crate::{Error, Result, flows};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use wormation_db::{
    PgPool, Uuid, flows as store,
    internal_tables::Authority,
    plugins::{self, Version},
    versions,
};
use wormation_engine::{FlowDefinition, NodeCatalog};
use wormation_nodes::Registry;

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Pin {
    pub package: String,
    pub version: String,
    pub digest: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Inventory {
    pub pin: Pin,
    pub installation: Option<String>,
    pub after: Option<String>,
    pub flow_id: Option<String>,
    #[serde(default)]
    pub node_offset: u32,
    #[serde(default)]
    pub search: String,
    /// Empty, draft, published or archived.
    #[serde(default)]
    pub filter: String,
}

fn parse_id(value: &str) -> Result<Uuid> {
    Uuid::parse_str(value).map_err(|_| Error::Invalid("invalid identifier".into()))
}

const CHANGED: &str = "installation changed; reload plugins";

pub async fn inventory(
    pool: &PgPool,
    tenant: Uuid,
    input: Inventory,
    include_members: bool,
) -> Result<plugins::UpgradePage> {
    if input.search.len() > 512
        || !matches!(
            input.filter.as_str(),
            "" | "draft" | "published" | "archived"
        )
        || (input.flow_id.is_none() && input.node_offset > 0)
        || (input.flow_id.is_some() && input.after.is_some())
    {
        return Err(Error::Invalid("invalid flow filter or cursor".into()));
    }
    let installation = plugins::installation_for_pin(
        pool,
        tenant,
        &input.pin.package,
        &input.pin.version,
        &input.pin.digest,
    )
    .await?
    .ok_or(Error::Conflict(CHANGED))?;
    if input
        .installation
        .is_some_and(|s| s != installation.to_string())
    {
        return Err(Error::Conflict(CHANGED));
    }
    plugins::upgrade_flows(
        pool,
        tenant,
        installation,
        plugins::UpgradeQuery {
            after: input.after.as_deref().map(parse_id).transpose()?,
            flow: input.flow_id.as_deref().map(parse_id).transpose()?,
            node_offset: input.node_offset,
            search: input.search,
            filter: input.filter,
            include_members,
        },
    )
    .await?
    .ok_or(Error::Conflict(CHANGED))
}

pub async fn inspect(pool: &PgPool, tenant: Uuid, pin: &Pin) -> Result<plugins::Removal> {
    use wormation_db::workers;
    let reuse = workers::supports(pool, workers::PLUGIN_REUSE).await?;
    let mut db = pool.acquire().await?;
    plugins::inspect_removal(&mut db, tenant, &pin.package, &pin.version, reuse)
        .await?
        .filter(|c| hex::encode(&c.digest) == pin.digest)
        .ok_or(Error::Conflict(CHANGED))
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoveUnused {
    pub pin: Pin,
    pub installation: String,
    pub confirm: bool,
    #[serde(default)]
    pub acknowledge_history: bool,
}

pub async fn remove_unused(pool: &PgPool, tenant: Uuid, input: RemoveUnused) -> Result<()> {
    if !input.confirm {
        return Err(Error::Invalid(
            "explicit removal confirmation required".into(),
        ));
    }
    let id = parse_id(&input.installation)?;
    let check = inspect(pool, tenant, &input.pin).await?;
    if check.installation != id
        || check.blocked()
        || !plugins::remove(
            pool,
            tenant,
            &input.pin.package,
            &input.pin.version,
            Some(id),
            input.acknowledge_history,
            0,
        )
        .await?
    {
        return Err(Error::Conflict(
            "check usage, installation and history again",
        ));
    }
    Ok(())
}

#[derive(Clone, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    pub node_id: String,
    pub source: String,
    pub target: String,
    pub config: Option<Value>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct Request {
    pub flow_id: String,
    pub draft_version: i64,
    #[serde(default)]
    pub selection: Vec<Selection>,
}

#[derive(Deserialize, schemars::JsonSchema)]
pub struct Apply {
    pub request: Request,
    pub review: String,
}

#[derive(Serialize)]
pub struct Candidate {
    pub node_id: String,
    pub source: String,
    pub package: String,
    pub version: String,
    pub target: String,
    pub target_version: String,
    pub enabled: bool,
    pub recommended: bool,
    pub origin: String,
    pub target_origin: String,
}

#[derive(Serialize)]
pub struct Diagnostic {
    pub node_id: String,
    pub status: String,
    pub reasons: Vec<String>,
    pub changes: Vec<String>,
}

#[derive(Default, Serialize)]
pub struct Preview {
    pub candidates: Vec<Candidate>,
    pub diagnostics: Vec<Diagnostic>,
    pub patch: Vec<Selection>,
    pub review: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub saved_version: Option<i64>,
}

fn invalid() -> Error {
    Error::Invalid("select up to 100 distinct draft nodes and one exact package release".into())
}

fn guest<'a>(v: &Version, kind: &'a str) -> Option<&'a str> {
    if !v.kinds.iter().any(|k| k == kind) || v.digest.len() != 32 {
        return None;
    }
    kind.strip_prefix(&format!("tenantpkg.{}.", v.package))?
        .strip_suffix(&format!("@{}:{}", v.version, hex::encode(&v.digest)))
}

fn origin(v: &Version) -> String {
    v.provenance
        .as_ref()
        .and_then(|p| p["repository"].as_str())
        .filter(|s| s.len() <= 256 && !s.contains(['?', '#', '@']))
        .or(v.signer.as_deref())
        .unwrap_or("Unknown")
        .into()
}

fn fields(schema: &Value) -> BTreeMap<&str, &Value> {
    schema["fields"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| Some((f["name"].as_str()?, f)))
        .collect()
}

/// Draft-only conversion of the six legacy Forgejo keys. Never change a
/// published definition, an existing selection, or the user's retry policy.
fn forgejo_draft(
    config: &mut Value,
    legacy_envelope: bool,
    retry: bool,
    diagnostic: &mut Diagnostic,
) {
    let Some(fields) = config.as_object_mut() else {
        return;
    };
    let op = fields
        .get("operation")
        .map_or("issues", |v| v.as_str().unwrap_or(""));
    let resource = match op {
        "issues" | "createIssue" => "issues",
        "repository" => "repositories",
        "file" => "code",
        "pullRequests" | "pullRequest" => "pulls",
        _ => return,
    };
    let create = op == "createIssue";
    let download = op == "file";
    if retry {
        diagnostic
            .reasons
            .push("Remove the automatic retry setting and review downstream writes".into());
    }
    if let Some(pairs) = fields.get("query").and_then(Value::as_array) {
        let allowed: &[&str] = match op {
            "issues" => &[
                "state",
                "labels",
                "q",
                "type",
                "milestones",
                "since",
                "before",
                "created_by",
                "assigned_by",
                "mentioned_by",
                "page",
                "limit",
                "sort",
            ],
            "pullRequests" => &[
                "state",
                "sort",
                "milestone",
                "labels",
                "poster",
                "base",
                "head",
                "page",
                "limit",
            ],
            _ => &[],
        };
        if pairs.iter().any(|pair| {
            pair["name"]
                .as_str()
                .is_none_or(|key| !allowed.contains(&key))
        }) {
            diagnostic
                .reasons
                .push("Review unsupported or dynamic query names before upgrading Forgejo".into());
        }
    }
    fields.entry("resource").or_insert(json!(resource));
    if legacy_envelope && !download {
        fields.entry("useRawData").or_insert(json!(true));
    }
    if create && fields.contains_key("body") {
        fields.entry("payloadMode").or_insert(json!("json"));
    }
    diagnostic
        .changes
        .push("Review the Forgejo resource, item counts and fields before publishing".into());
}

#[test]
fn legacy_forgejo_review_preserves_drafts_and_flags_unsafe_settings() {
    for (op, resource) in [
        ("issues", "issues"),
        ("createIssue", "issues"),
        ("pullRequests", "pulls"),
        ("pullRequest", "pulls"),
        ("repository", "repositories"),
        ("file", "code"),
    ] {
        let mut d = Diagnostic {
            node_id: "n".into(),
            status: String::new(),
            changes: vec![],
            reasons: vec![],
        };
        let mut config = json!({"operation":op,"body":"{{ $json.payload }}","owner":"team","repository":"tools","number":"42"});
        let original = config.clone();
        forgejo_draft(&mut config, true, false, &mut d);
        assert_eq!(config["resource"], resource);
        assert_eq!(config["payloadMode"] == "json", op == "createIssue");
        assert_eq!(config["useRawData"] == true, op != "file");
        assert!(d.reasons.is_empty());
        for (key, value) in original.as_object().unwrap() {
            assert_eq!(config[key], *value)
        }
        let mut bad = json!({"query":[{"name":"sudo","value":"x"}]});
        forgejo_draft(&mut bad, false, true, &mut d);
        assert_eq!(bad["resource"], "issues");
        assert!(bad.get("useRawData").is_none());
        assert_eq!(d.reasons.len(), 2);
    }
}

fn compare(old: &Value, new: &Value, config: &Value, d: &mut Diagnostic) {
    let before = fields(old);
    let after = fields(new);
    let Some(values) = config.as_object() else {
        d.reasons.push("Expected a configuration object".into());
        return;
    };
    for key in values.keys() {
        if !after.contains_key(key.as_str()) {
            d.reasons.push(format!("Remove or map {key}"));
        }
    }
    for key in before.keys().filter(|k| !after.contains_key(*k)) {
        d.changes.push(format!("Removed: {key}"));
    }
    for (&name, &f) in &after {
        match before.get(name) {
            None => d.changes.push(format!("Added: {name}")),
            Some(prior) if prior["default"] != f["default"] && !values.contains_key(name) => {
                d.changes.push(format!("Default changed: {name}"))
            }
            Some(prior) if *prior != f => d.changes.push(format!("Changed: {name}")),
            _ => {}
        }
        // A hidden ID or recipient must not block an unrelated operation.
        // Require the field if a runtime value makes visibility uncertain.
        let required = || {
            let selected = |key: &str| {
                values
                    .get(key)
                    .or_else(|| after.get(key).and_then(|field| field.get("default")))
            };
            let hidden = f["hideIf"].as_object().is_some_and(|conditions| {
                !conditions.is_empty()
                    && conditions.iter().all(|(key, allowed)| {
                        selected(key).is_some_and(|v| {
                            !v.as_str().is_some_and(|s| s.contains("{{"))
                                && allowed
                                    .as_array()
                                    .is_some_and(|options| options.contains(v))
                        })
                    })
            });
            f["required"] == true
                && !hidden
                && f["showIf"].as_object().is_none_or(|conditions| {
                    let matches = |key: &str, allowed: &Value| {
                        allowed.as_array().is_none_or(|options| {
                            selected(key).is_some_and(|v| {
                                options.contains(v) || v.as_str().is_some_and(|s| s.contains("{{"))
                            })
                        })
                    };
                    if let Some(key) = f["showIf"]["field"].as_str() {
                        matches(key, &f["showIf"]["values"])
                    } else {
                        conditions
                            .iter()
                            .all(|(key, allowed)| matches(key, allowed))
                    }
                })
        };
        let Some(value) = values.get(name) else {
            if f["default"].is_null() && required() {
                d.reasons.push(format!("Supply {name}"));
            }
            continue;
        };
        let expression = value.as_str().is_some_and(|s| s.contains("{{"));
        let valid = if expression {
            f["expression"] == true && f["runtimeExpression"] != false && f["type"] != "credential"
        } else {
            match f["type"].as_str() {
                Some("number") => value.is_number(),
                Some("keyValue") => value.as_array().is_some_and(|pairs| {
                    pairs.iter().all(|p| {
                        p["name"].is_string()
                            && p["value"].as_str().is_some_and(|text| {
                                !text.contains("{{")
                                    || (f["expression"] == true && f["templateKeyValues"] == true)
                            })
                    })
                }),
                Some("boolean" | "switch") => value.is_boolean(),
                Some("select") => f["options"].as_array().is_some_and(|options| {
                    options.iter().any(|o| o.get("value").unwrap_or(o) == value)
                }),
                Some("text" | "string" | "textarea" | "code" | "credential" | "password") => {
                    value.is_string()
                }
                _ => {
                    d.reasons.push(format!("Unsupported schema: {name}"));
                    continue;
                }
            }
        };
        if !valid || (value == "" && required()) {
            d.reasons.push(format!("Check value or expression: {name}"));
        }
    }
}

#[test]
fn review_respects_conditional_ids_and_raw_mail() {
    let schema = json!({"fields":[
        {"name":"operation","type":"string","default":"list","expression":true},
        {"name":"mode","type":"string","default":"raw"},
        {"name":"id","type":"string","required":true,"hideIf":{"operation":["list","send"]}},
        {"name":"to","type":"string","required":true,"showIf":{"operation":["send"]},
         "hideIf":{"operation":["send"],"mode":["raw"]}}
    ]});
    for (config, reasons) in [
        (json!({}), vec![]),
        (json!({"operation":"send","to":""}), vec![]),
        (
            json!({"operation":"send","mode":"plain"}),
            vec!["Supply to"],
        ),
        (json!({"operation":"get"}), vec!["Supply id"]),
        (
            json!({"operation":"{{ $json.op }}"}),
            vec!["Supply id", "Supply to"],
        ),
    ] {
        let mut d = Diagnostic {
            node_id: "a".into(),
            status: String::new(),
            changes: vec![],
            reasons: vec![],
        };
        compare(&schema, &schema, &config, &mut d);
        assert_eq!(d.reasons, reasons);
    }
}

#[test]
fn review_renames_hidden_fields_and_expression_compatibility_without_values() {
    let old = json!({"fields":[{"name":"customerId","type":"string","expression":true},{"name":"mode","default":"manual"}]});
    let target = json!({"fields":[
        {"name":"accountId","type":"string","required":true,"expression":true},
        {"name":"mode","type":"select","default":"auto","options":[{"value":"auto"},{"value":"manual"}]},
        {"name":"manualValue","type":"string","required":true,"showIf":{"mode":["manual"]}}
    ]});
    let inspect = |config: Value| {
        let mut d = Diagnostic {
            node_id: "a".into(),
            status: String::new(),
            changes: vec![],
            reasons: vec![],
        };
        compare(&old, &target, &config, &mut d);
        assert!(!serde_json::to_string(&d).unwrap().contains("SENTINEL"));
        d
    };
    let original = inspect(json!({"customerId":"{{ $json.SENTINEL }}"}));
    assert_eq!(
        original.reasons,
        ["Remove or map customerId", "Supply accountId"]
    );
    assert!(
        original
            .changes
            .contains(&"Default changed: mode".to_owned())
    );
    assert!(
        inspect(json!({"accountId":"{{ $json.SENTINEL }}"}))
            .reasons
            .is_empty()
    );
    for mode in ["manual", "unknown", "{{ $json.SENTINEL }}"] {
        assert!(
            !inspect(json!({"accountId":"id","mode":mode}))
                .reasons
                .is_empty()
        );
    }
}

fn identify<'a>(catalog: &'a [Version], kind: &str) -> Option<&'a Version> {
    let mut matched = catalog.iter().filter(|v| guest(v, kind).is_some());
    let first = matched.next()?;
    matched.next().is_none().then_some(first)
}

/// Installed releases that export the same node, except its own, newest first.
fn releases<'a>(
    catalog: &'a [Version],
    source: &Version,
    kind: &str,
) -> Vec<(semver::Version, &'a Version, &'a str)> {
    let export = guest(source, kind);
    let mut found: Vec<_> = catalog
        .iter()
        .filter(|target| target.package == source.package && target.version != source.version)
        .filter(|target| !target.requires_retired_operation())
        .filter_map(|target| {
            let version = semver::Version::parse(&target.version).ok()?;
            let kind = target.kinds.iter().find(|k| guest(target, k) == export)?;
            Some((version, target, kind.as_str()))
        })
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0));
    found
}

/// Only newer stable releases are suggested. Others need an explicit choice.
fn suggested(target: &semver::Version, current: &semver::Version) -> bool {
    target.pre.is_empty() && target.cmp_precedence(current).is_gt()
}

pub(crate) struct Update<'a> {
    pub package: &'a str,
    pub export: &'a str,
    pub current: &'a str,
    pub available: &'a str,
}

/// The newest suggested release for a pinned node, from installed metadata only.
pub(crate) fn update<'a>(catalog: &'a [Version], kind: &'a str) -> Option<Update<'a>> {
    let source = identify(catalog, kind).filter(|source| source.enabled)?;
    let current = semver::Version::parse(&source.version).ok()?;
    let (_, target, _) = releases(catalog, source, kind)
        .into_iter()
        .find(|(version, target, _)| target.enabled && suggested(version, &current))?;
    Some(Update {
        package: &source.package,
        export: guest(source, kind)?,
        current: &source.version,
        available: &target.version,
    })
}

fn candidates(
    registry: &Registry,
    catalog: &[Version],
    definition: &FlowDefinition,
) -> Vec<Candidate> {
    let mut out = Vec::new();
    for node in &definition.nodes {
        let Some(source) = identify(catalog, &node.kind) else {
            continue;
        };
        let Ok(current) = semver::Version::parse(&source.version) else {
            continue;
        };
        for (version, target, kind) in releases(catalog, source, &node.kind) {
            let enabled = target.enabled
                && source.enabled
                && registry.get(kind).is_some()
                && registry.get(&node.kind).is_some();
            out.push(Candidate {
                node_id: node.id.clone(),
                source: node.kind.clone(),
                package: source.package.clone(),
                version: source.version.clone(),
                target: kind.to_owned(),
                target_version: target.version.clone(),
                enabled,
                recommended: enabled && suggested(&version, &current),
                origin: origin(source),
                target_origin: origin(target),
            });
        }
    }
    out
}

pub async fn review(
    pool: &PgPool,
    registry: &Registry,
    tenant: Uuid,
    input: Request,
    local: Option<FlowDefinition>,
    apply: Option<(Authority, String)>,
) -> Result<Preview> {
    let id = Uuid::parse_str(&input.flow_id).map_err(|_| invalid())?;
    let row = flows::get(pool, tenant, id).await?;
    if row.draft_version != input.draft_version || row.archived_at.is_some() {
        return Err(Error::Conflict("reload the current draft"));
    }
    if input.selection.len() > 100
        || (apply.is_some() && (local.is_some() || input.selection.is_empty()))
    {
        return Err(invalid());
    }
    let mut definition = local.unwrap_or(row.definition.0);
    if apply.is_some() {
        flows::require_draft_capabilities(pool, &definition).await?;
    }
    let mut tx = pool.begin().await?;
    let catalog = plugins::review_catalog(&mut tx, tenant).await?;
    let mut result = Preview {
        candidates: candidates(registry, &catalog, &definition),
        ..Default::default()
    };
    if input.selection.is_empty() {
        return Ok(result);
    }
    let mut selected = BTreeSet::new();
    let mut installation = None;
    let mut pins = Vec::new();
    let mut patch = Vec::new();
    for choice in input.selection {
        if choice.node_id.is_empty()
            || choice.source.is_empty()
            || choice.target.is_empty()
            || !selected.insert(choice.node_id.clone())
        {
            return Err(invalid());
        }
        let node = definition
            .nodes
            .iter_mut()
            .find(|n| n.id == choice.node_id)
            .ok_or_else(invalid)?;
        let mut d = Diagnostic {
            node_id: node.id.clone(),
            status: "Blocked".into(),
            changes: vec![],
            reasons: vec![],
        };
        let Some((source, target)) = identify(&catalog, &choice.source)
            .zip(identify(&catalog, &choice.target))
            .filter(|_| {
                node.kind == choice.source
                    && result
                        .candidates
                        .iter()
                        .any(|c| c.enabled && c.node_id == node.id && c.target == choice.target)
            })
        else {
            d.reasons
                .push("Check source pin, matching export and enabled target".into());
            result.diagnostics.push(d);
            continue;
        };
        if installation
            .replace(target.installation)
            .is_some_and(|i| i != target.installation)
        {
            return Err(invalid());
        }
        let old = registry
            .get(&choice.source)
            .ok_or_else(invalid)?
            .descriptor();
        let new = registry
            .get(&choice.target)
            .ok_or_else(invalid)?
            .descriptor();
        for v in [source, target] {
            pins.push(json!([
                v.installation,
                v.signer,
                v.provenance,
                v.provider_pin,
                v.operation_grants,
                v.approved_hosts,
                v.approved_types,
                v.allow_credential
            ]));
        }
        if source.approved_hosts != target.approved_hosts
            || source.operation_grants != target.operation_grants
            || source.approved_types != target.approved_types
            || source.allow_credential != target.allow_credential
        {
            d.changes
                .push("Permissions changed: check Manage capabilities".into());
        }
        if old
            .credentials
            .iter()
            .map(|c| (c.field, c.types, c.required))
            .ne(new
                .credentials
                .iter()
                .map(|c| (c.field, c.types, c.required)))
            || old.plugin_types() != new.plugin_types()
        {
            d.changes.push("Credential selectors changed".into());
        }
        let inputs = registry.input_ports(node);
        let outputs = registry.output_ports(node);
        node.kind = choice.target.clone();
        if let Some(config) = choice.config {
            node.config = config;
        }
        if source.package == "forgejo"
            && target.package == "forgejo"
            && matches!(source.version.as_str(), "0.1.0" | "0.2.0")
            && target.version == "1.0.0"
            && guest(source, &choice.source) == Some("forgejo.repository")
            && guest(target, &choice.target) == Some("forgejo.repository")
        {
            forgejo_draft(
                &mut node.config,
                source.version == "0.1.0",
                node.settings.retry.is_some(),
                &mut d,
            );
        }
        compare(&old.config_schema, &new.config_schema, &node.config, &mut d);
        d.status = if d.reasons.is_empty() {
            "Ready"
        } else {
            "Needs input"
        }
        .into();
        if inputs != registry.input_ports(node) || outputs != registry.output_ports(node) {
            d.changes.push("Input or output ports changed".into());
        }
        let grants = target.operation_grants.get(&node.kind);
        if let Some(requested) = target.operation_requests.get(&node.kind) {
            for operation in requested {
                if operation != "http-alternative"
                    && !operation.starts_with("lookup:")
                    && !operation.starts_with("choices:")
                    && !grants.is_some_and(|g| g.contains(operation))
                {
                    d.status = "Blocked".into();
                    d.reasons
                        .push(format!("Approve {operation} in Manage capabilities"));
                }
            }
        }
        if let Ok(references) = registry.node_credentials(node) {
            if let Err(error) = store::lock_credentials(&mut tx, tenant, &references).await {
                if !matches!(error, wormation_db::DbError::InvalidCredentialReference) {
                    return Err(error.into());
                }
                d.status = "Blocked".into();
                d.reasons
                    .push("Reselect credentials or approve reuse in Manage capabilities".into());
            }
        } else {
            d.status = "Needs input".into();
            d.reasons.push("Select a valid target credential".into());
        }
        for edge in &definition.edges {
            if (edge.from == node.id && !registry.output_ports(node).contains(&edge.from_port))
                || (edge.to == node.id && !registry.input_ports(node).contains(&edge.to_port))
            {
                d.status = "Blocked".into();
                d.reasons.push(format!(
                    "Disconnected edge {}:{} → {}:{}",
                    edge.from, edge.from_port, edge.to, edge.to_port
                ));
            }
        }
        patch.push(Selection {
            config: Some(node.config.clone()),
            ..choice
        });
        result.diagnostics.push(d);
    }
    if result.diagnostics.iter().any(|d| d.status != "Ready") {
        return if apply.is_some() {
            Err(Error::Conflict("upgrade blocked; review again"))
        } else {
            Ok(result)
        };
    }
    let prepared = match flows::prepare(registry, &row.name, &definition, Some(&row.settings)) {
        Ok(prepared) => prepared,
        Err(Error::Invalid(_)) if apply.is_none() => {
            for d in &mut result.diagnostics {
                d.status = "Blocked".into();
                d.reasons.push(
                    "Validate the complete draft and check required capabilities before applying"
                        .into(),
                );
            }
            return Ok(result);
        }
        Err(e) => return Err(e),
    };
    if let Err(e) = store::lock_credentials(&mut tx, tenant, &prepared.credentials).await {
        if !matches!(e, wormation_db::DbError::InvalidCredentialReference) {
            return Err(e.into());
        }
        if apply.is_some() {
            return Err(Error::Conflict("credential approval changed"));
        }
        for d in &mut result.diagnostics {
            d.status = "Blocked".into();
            d.reasons
                .push("Reselect credentials or approve reuse in Manage capabilities".into());
        }
        return Ok(result);
    }
    result.patch = patch;
    result.review = hex::encode(Sha256::digest(
        serde_json::to_vec(&(
            tenant,
            id,
            row.draft_version,
            &definition,
            &result.patch,
            pins,
        ))
        .map_err(|_| invalid())?,
    ));
    if let Some((mut authority, review)) = apply {
        if review != result.review {
            return Err(Error::Conflict("upgrade changed; review again"));
        }
        crate::internal_tables::require_author(&definition, authority.access)?;
        authority.access = Default::default();
        // A live editor may have unsaved changes. Local editor upgrades go
        // through its own undo/save path and never enter this branch.
        if wormation_db::flow_watch::has_viewers(&mut tx, tenant, id).await? {
            return Err(Error::Conflict(
                "draft open in an editor; close it and review again",
            ));
        }
        let saved = store::save_in(
            &mut tx,
            tenant,
            store::Save {
                id: Some(id),
                name: &row.name,
                definition: &definition,
                enabled: row.enabled,
                settings: None,
                credentials: &prepared.credentials,
                registrations: &prepared.registrations,
            },
            &versions::Edit {
                actor: authority.actor,
                table_authority: authority,
                expected_version: Some(row.draft_version),
                expected_updated_at: Some(row.updated_at),
                message: "Apply reviewed plugin upgrade",
                ..Default::default()
            },
            None,
        )
        .await?
        .ok_or(Error::Conflict("draft changed; review again"))?;
        tx.commit().await?;
        result.saved_version = Some(saved.draft_version);
        result.review.clear();
    }
    Ok(result)
}
