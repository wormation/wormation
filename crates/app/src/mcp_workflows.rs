use std::collections::HashSet;

use serde_json::Value;
use wormation_db::{
    DbError, PgPool, Uuid,
    mcp_workflows::{self as store, CallStatus, Endpoint, Identity, Publish, Tool},
    queue::{self, RunMode, Start},
};
use wormation_engine::{FlowDefinition, NodeCatalog};
use wormation_nodes::Registry;

use crate::{Error, Result, events::RunEvents, flows, runs};

pub const STATUS_TOOL: &str = "get_call_status";
const MAX_SCHEMA_BYTES: usize = 4096;
const MAX_ARGUMENT_BYTES: usize = 16 * 1024;
const WAIT_SECONDS: u32 = 10;

fn schema(tool: &Tool) -> Result<jsonschema::Validator> {
    let value = &tool.input_schema;
    if value["type"] != "object" || value.to_string().len() > MAX_SCHEMA_BYTES {
        return Err(Error::Invalid(
            "tool input requires an object JSON Schema of at most 4 KiB".into(),
        ));
    }
    let mut pending = vec![value];
    while let Some(value) = pending.pop() {
        if let Some(object) = value.as_object() {
            if ["$ref", "$dynamicRef", "$recursiveRef", "$schema"]
                .iter()
                .any(|key| object.contains_key(*key))
            {
                return Err(Error::Invalid(
                    "tool schemas use JSON Schema 2020-12 without references".into(),
                ));
            }
            pending.extend(object.values());
        } else if let Some(array) = value.as_array() {
            pending.extend(array);
        }
    }
    jsonschema::draft202012::options()
        .with_pattern_options(jsonschema::PatternOptions::regex())
        .build(value)
        .map_err(|error| Error::Invalid(format!("invalid input schema: {error}")))
}

/// Ownership edges are present in the graph but never produce result items.
pub fn result_ports(
    registry: &Registry,
    definition: &FlowDefinition,
    node: &wormation_engine::Node,
) -> Vec<String> {
    if definition.is_cache_body(&node.id) {
        return Vec::new();
    }
    let mut ports = registry.output_ports(node);
    if node.kind == wormation_engine::cache::KIND {
        ports.retain(|port| port != "body");
    }
    ports
}

fn check_tool(registry: &Registry, definition: &FlowDefinition, tool: &Tool) -> Result<()> {
    flows::validate(registry, definition)?;
    let trigger = definition
        .node(&tool.trigger_node)
        .filter(|node| !node.disabled && node.kind == "trigger.start")
        .ok_or_else(|| Error::Invalid("select an enabled Start trigger for the tool".into()))?;
    let node = definition
        .node(&tool.result_node)
        .filter(|node| !node.disabled)
        .ok_or_else(|| Error::Invalid("select an enabled result node for the tool".into()))?;
    if !result_ports(registry, definition, node).contains(&tool.result_port)
        || !definition.path_to(&node.id).contains(trigger.id.as_str())
    {
        return Err(Error::Invalid(
            "the tool result port must be reachable from its Start trigger".into(),
        ));
    }
    Ok(())
}

pub async fn publish(
    pool: &PgPool,
    registry: &Registry,
    publication: Publish<'_>,
) -> Result<Endpoint> {
    let Publish {
        tenant,
        tools,
        name,
        ..
    } = publication;
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 120 || !(1..=16).contains(&tools.len()) {
        return Err(Error::Invalid(
            "provide a name of at most 120 characters and 1 to 16 tools".into(),
        ));
    }
    if serde_json::to_vec(tools)
        .map_err(|_| Error::Invalid("invalid tool definitions".into()))?
        .len()
        > 32 * 1024
    {
        return Err(Error::Invalid(
            "tool definitions are limited to 32 KiB per endpoint".into(),
        ));
    }
    let mut names = HashSet::new();
    for tool in tools {
        if tool.name.is_empty()
            || tool.name.len() > 64
            || tool.name == STATUS_TOOL
            || !tool
                .name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
            || !names.insert(&tool.name)
        {
            return Err(Error::Invalid("tool names must be distinct, not reserved, and use 1–64 ASCII letters, numbers, underscores, hyphens or dots".into()));
        }
        if tool.description.trim().is_empty() || tool.description.len() > 512 {
            return Err(Error::Invalid(
                "each tool needs a description of at most 512 bytes".into(),
            ));
        }
        schema(tool)?;
    }
    let mut tx = pool.begin().await.map_err(DbError::from)?;
    wormation_db::workflow_archive::lock_published_dependencies(&mut tx, tenant).await?;
    if let Some((endpoint, revision)) = publication.existing
        && !store::lock_revision(&mut tx, tenant, endpoint, revision).await?
    {
        return Err(Error::Conflict(
            "endpoint revision changed; reload before publishing",
        ));
    }
    for tool in tools {
        let definition = store::published_definition(&mut tx, tenant, tool.flow, tool.flow_version)
            .await?
            .ok_or(Error::Conflict(
                "select an enabled flow and its current published version",
            ))?;
        check_tool(registry, &definition, tool)?;
    }
    let endpoint = store::publish(
        &mut tx,
        Publish {
            name,
            ..publication
        },
    )
    .await?
    .ok_or(Error::Conflict(
        "endpoint revision changed; reload before publishing",
    ))?;
    tx.commit().await.map_err(DbError::from)?;
    Ok(endpoint)
}

pub async fn call(
    pool: &PgPool,
    registry: &Registry,
    events: &RunEvents,
    identity: Identity,
    name: &str,
    arguments: &Value,
) -> Result<(Uuid, CallStatus)> {
    if !arguments.is_object() || arguments.to_string().len() > MAX_ARGUMENT_BYTES {
        return Err(Error::Invalid(
            "tool arguments must be a JSON object of at most 16 KiB".into(),
        ));
    }
    let mut tx = pool.begin().await.map_err(DbError::from)?;
    let tool = store::lock_tool(&mut tx, identity, name)
        .await?
        .ok_or(Error::NotFound("tool"))?;
    let definition =
        store::published_definition(&mut tx, identity.tenant, tool.flow, tool.flow_version)
            .await?
            .ok_or(Error::NotFound("tool"))?;
    check_tool(registry, &definition, &tool)?;
    let validator = schema(&tool)?;
    if let Err(failure) = validator.validate(arguments) {
        return Err(Error::Invalid(format!(
            "arguments do not match the input schema at `{}`",
            failure.instance_path()
        )));
    }
    if !store::within_rate(&mut *tx, identity).await? {
        return Err(Error::Conflict(
            "this endpoint accepts up to 60 calls per minute",
        ));
    }
    let run = queue::enqueue(
        &mut *tx,
        identity.tenant,
        tool.flow,
        Start {
            node: Some(&tool.trigger_node),
            ..Start::new("mcp_workflow", RunMode::Trigger)
        },
        arguments,
        None,
    )
    .await?
    .ok_or(Error::NotFound("tool"))?;
    store::record_call(&mut tx, identity, run, &tool).await?;
    tx.commit().await.map_err(DbError::from)?;
    runs::wait(pool, events, identity.tenant, run, WAIT_SECONDS).await?;
    Ok((run, status(pool, identity, run).await?))
}

pub async fn status(pool: &PgPool, identity: Identity, run: Uuid) -> Result<CallStatus> {
    store::call_status(pool, identity, run)
        .await?
        .ok_or(Error::NotFound("call"))
}
