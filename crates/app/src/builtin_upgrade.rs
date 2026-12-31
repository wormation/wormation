//! Deterministic behavior upgrades for the editor and saved flow drafts.
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use wormation_db::{PgPool, Uuid, flows as store, internal_tables::Authority, packages};
use wormation_engine::{NodeCatalog, row_exists};
use wormation_nodes::Registry;

use crate::{Error, Result, flows};

#[derive(Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    pub node_id: String,
    pub source: u32,
    pub target: u32,
}

#[derive(Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub flow_id: String,
    pub draft_version: i64,
    pub selection: Vec<Selection>,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Apply {
    pub request: Request,
    pub review: String,
}

#[derive(Serialize)]
pub struct Preview {
    pub changes: BTreeMap<String, String>,
    pub review: String,
}

fn take_binding(config: &mut Value, key: &str) -> Option<Value> {
    let fields = config.as_object_mut()?;
    let bindings = fields.get_mut("$expressions")?.as_object_mut()?;
    let value = bindings.remove(key)?;
    if bindings.is_empty() {
        fields.remove("$expressions");
    }
    Some(value)
}

/// Keep the migration and its explanation together. The unsaved canvas may
/// preview a previous insertion default during a coordinated worker rollout.
pub fn migrate(kind: &str, source: u32, target: u32, config: &mut Value) -> Result<String> {
    if source == 0 || source >= target || !(config.is_object() || config.is_null()) {
        return Err(Error::Invalid("invalid built-in node upgrade".into()));
    }
    let mut change = match (kind, target) {
        ("core.log", 2) => {
            config["includeItems"] = json!(true);
            "Set Include item contents to on to preserve debug logging."
        }
        ("core.log", 3) => {
            take_binding(config, "includeItems");
            if let Some(fields) = config.as_object_mut() {
                fields.remove("includeItems");
            }
            "Log v3 removes Include item contents and stops writing item payloads to worker debug logs. Set a message to see matches in Debug → Logs."
        }
        ("core.mapFields", 2) => {
            config["version"] = json!(2);
            "Keep rules and schema snapshots. Set mapping version to 2."
        }
        ("core.internal_table", 2..=4) if source == 1 => {
            let list = config["operation"].is_null() || config["operation"] == "list";
            config["pagination"] = json!(list);
            if let Some(cursor) = take_binding(config, "cursor") {
                config["cursor"] = cursor;
            }
            if list {
                "Enable Paginate results to preserve the cursor and page output."
            } else {
                "Keep the selected operation with pagination off."
            }
        }
        ("core.loop", 2) => {
            config["mode"] = json!("forEach");
            "Keep For each and all existing batch options."
        }
        ("core.approval", 2) => "Keep existing routes and forward the original batch. Reviewers must sign in and decide in Approvals.",
        ("core.set" | "core.code", 2) => {
            let subject = if kind == "core.code" { "JavaScript results" } else { "Number assignments" };
            return Ok(format!("{subject} will emit safe whole numbers as integers. A URL such as /bookmarks/1543.0/ becomes /bookmarks/1543/. Fractions stay unchanged."));
        }
        ("core.transformText", 2) => {
            take_binding(config, "language");
            if let Some(fields) = config.as_object_mut() {
                fields.remove("language");
            }
            "Slugify keeps Unicode letters. Choose German under Language to turn Müller into mueller."
        }
        ("trigger.webhook" | "trigger.kafka", 2) => {
            let field = if kind == "trigger.webhook" {
                config["useRawData"] = json!(false);
                "body"
            } else {
                "payload"
            };
            return Ok(format!("Each element of a JSON array in {field} becomes an item. Downstream actions may run multiple times. An empty array sends no items."));
        }
        ("core.http", 2) => {
            config["useRawData"] = json!(false);
            "HTTP Request will return the parsed body directly. Each array element becomes an item. Review downstream expressions and Split Out steps, or enable Raw data (full response) to keep status, headers and body. Binary downloads keep their metadata."
        }
        ("core.splitOut", 2) => "Keep splitting the same array. Object entries becomes available under Split for listings keyed by ID.",
        ("integration.smtp", 2) => "Keep sending plain text, now with an explicit UTF-8 charset. HTML, Cc, Bcc, Reply-To, attachments and replies become available. The output adds messageId. Message text is limited to 1 MiB and each email to 100 recipients.",
        ("ai.agent", 2) => "Use native structured results when the provider supports them.",
        _ => "Keep the current configuration.",
    }.to_owned();
    if kind == "core.internal_table" && target >= 3 && source < 3 {
        change.push_str(" Row Exists becomes available. The selected operation stays the same.");
    }
    if row_exists::filter_version(kind).is_some_and(|v| target >= v) {
        change.push_str(" Row Exists can also filter items on one output, for example in a loop.");
    }
    Ok(change)
}

async fn prepare(
    pool: &PgPool,
    registry: &Registry,
    tenant: Uuid,
    input: Request,
) -> Result<(store::FlowRow, flows::Prepared, Preview)> {
    let id =
        Uuid::parse_str(&input.flow_id).map_err(|_| Error::Invalid("invalid flow ID".into()))?;
    if !(1..=100).contains(&input.selection.len()) {
        return Err(Error::Invalid(
            "select between 1 and 100 built-in nodes".into(),
        ));
    }
    let mut row = flows::get(pool, tenant, id).await?;
    if row.draft_version != input.draft_version
        || row.archived_at.is_some()
        || packages::membership(pool, tenant, id).await?.is_some()
    {
        return Err(Error::Conflict("reload the current editable draft"));
    }
    let targets = flows::update_targets(pool, registry).await?;
    let mut changes = BTreeMap::new();
    for choice in &input.selection {
        let node = row
            .definition
            .nodes
            .iter_mut()
            .find(|n| n.id == choice.node_id)
            .ok_or(Error::Conflict("node changed; review again"))?;
        if changes.contains_key(&node.id)
            || node.behavior_version.unwrap_or(1) != choice.source
            || registry.resolve(node).is_none()
            || targets.get(&node.kind) != Some(&choice.target)
        {
            return Err(Error::Conflict(
                "node or available version changed; review again",
            ));
        }
        let change = migrate(&node.kind, choice.source, choice.target, &mut node.config)?;
        node.behavior_version = Some(choice.target);
        registry.check_config(node).map_err(|_| {
            Error::Invalid(format!(
                "Review the configuration of node {} in the editor",
                node.id
            ))
        })?;
        changes.insert(node.id.clone(), change);
    }
    flows::require_capabilities(pool, &row.definition).await?;
    let prepared = flows::prepare(registry, &row.name, &row.definition, Some(&row.settings))
        .map_err(|_| {
            Error::Invalid("Check connections, configuration and credentials in the editor".into())
        })?;
    let review = hex::encode(Sha256::digest(
        serde_json::to_vec(&(tenant, &input, &row.definition.0, &changes))
            .map_err(|_| Error::Invalid("cannot review this draft".into()))?,
    ));
    Ok((row, prepared, Preview { changes, review }))
}

pub async fn review(
    pool: &PgPool,
    registry: &Registry,
    tenant: Uuid,
    input: Request,
) -> Result<Preview> {
    let (_, prepared, preview) = prepare(pool, registry, tenant, input).await?;
    let mut tx = pool.begin().await?;
    store::lock_credentials(&mut tx, tenant, &prepared.credentials).await?;
    Ok(preview)
}

pub async fn apply(
    pool: &PgPool,
    registry: &Registry,
    tenant: Uuid,
    input: Apply,
    authority: Authority,
) -> Result<i64> {
    let (row, prepared, preview) = prepare(pool, registry, tenant, input.request).await?;
    if input.review != preview.review {
        return Err(Error::Conflict("upgrade changed; review again"));
    }
    flows::save_upgrade(
        pool.begin().await?,
        &row,
        prepared,
        authority,
        "Apply reviewed built-in node upgrade",
    )
    .await
}
