//! Calls one chosen MCP tool per item, without a language model.

use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};
use wormation_credentials::Resolved;
use wormation_expr::{Scope, is_template, render, render_bounded_value, value_size};

use super::{descriptor, mcp};
use crate::{
    CredentialField, HttpOptions, Items, MAIN, Node, NodeContext, NodeDescriptor, NodeError,
    NodeResult, PortItems, util::schema,
};

#[cfg(test)]
mod tests;

pub(crate) const KIND: &str = "integration.mcpTool";
const MAX_ARGUMENT_BYTES: usize = 32 * 1024;
/// Matches the limit of a server's whole tool list.
const MAX_SCHEMA_BYTES: usize = 256 * 1024;
const MAX_RESULT_BYTES: usize = 1024 * 1024;
const MAX_OUTPUT_BYTES: usize = 8 * 1024 * 1024;

pub(super) struct McpToolCall {
    http: reqwest::Client,
    network: HttpOptions,
}

impl McpToolCall {
    pub(super) fn new(network: &HttpOptions) -> Self {
        Self {
            http: network.authenticated_client(),
            network: network.clone(),
        }
    }
}

struct Config {
    tool: String,
    schema: jsonschema::Validator,
    arguments: Value,
    timeout: Duration,
    raw: bool,
}

impl Config {
    fn new(config: &Value) -> Result<Self, String> {
        let tool = &config["tool"];
        let name = tool["name"]
            .as_str()
            .filter(|name| !name.trim().is_empty())
            .ok_or("choose a tool from the MCP server")?;
        let schema = &tool["schema"];
        if !value_size(schema).is_ok_and(|bytes| bytes <= MAX_SCHEMA_BYTES) {
            return Err("tool input schema exceeds 256 KiB".into());
        }
        let schema = mcp::mcp_schema(schema)
            .map_err(|error| format!("unsupported input schema for `{name}`: {error}"))?;
        let seconds = match config.get("timeoutSeconds") {
            None | Some(Value::Null) => 30,
            Some(value) => value
                .as_u64()
                .or_else(|| {
                    value
                        .as_f64()
                        .filter(|n| n.fract() == 0.0)
                        .map(|n| n as u64)
                })
                .filter(|seconds| (1..=300).contains(seconds))
                .ok_or("timeout must be an integer from 1 to 300 seconds")?,
        };
        let raw = match config.get("useRawData") {
            None | Some(Value::Null) => false,
            Some(value) => value
                .as_bool()
                .ok_or("Raw data (full result) must be a boolean")?,
        };
        Ok(Self {
            tool: name.to_owned(),
            schema,
            arguments: arguments(config.get("arguments"))?,
            timeout: Duration::from_secs(seconds),
            raw,
        })
    }

    fn render(&self, scope: &Scope<'_>) -> Result<Value, String> {
        let arguments = match &self.arguments {
            Value::String(template) => render(template, scope),
            object => render_bounded_value(object, scope, MAX_ARGUMENT_BYTES),
        }
        .map_err(|error| format!("could not map arguments: {error}"))?;
        if !arguments.is_object() {
            return Err("arguments must be a JSON object".into());
        }
        if serde_json::to_vec(&arguments).map_or(usize::MAX, |json| json.len()) > MAX_ARGUMENT_BYTES
        {
            return Err("arguments exceed 32 KiB".into());
        }
        mcp::check_arguments(&self.schema, &arguments)
            .map_err(|error| format!("arguments do not match the tool's schema: {error}"))?;
        Ok(arguments)
    }

    fn items(&self, mut result: Value) -> Items {
        let content = result["content"].take();
        let structured = result.get_mut("structuredContent").map(Value::take);
        if self.raw {
            return vec![json!({"content": content, "structuredContent": structured})];
        }
        let wrap = |value: Value| match value {
            Value::Object(_) => value,
            value => json!({"value": value}),
        };
        match structured {
            None | Some(Value::Null) => vec![json!({"content": content})],
            Some(Value::Array(values)) => values.into_iter().map(wrap).collect(),
            Some(value) => vec![wrap(value)],
        }
    }
}

/// An object with templates in its values, or one template for the whole object.
fn arguments(value: Option<&Value>) -> Result<Value, String> {
    let invalid =
        "arguments must be a JSON object. Put expressions in quotes, such as \"{{ $json.id }}\"";
    let object = match value {
        None | Some(Value::Null) => json!({}),
        Some(Value::String(text)) if text.len() > MAX_ARGUMENT_BYTES => {
            return Err("arguments exceed 32 KiB".into());
        }
        Some(Value::String(text)) if text.trim().is_empty() => json!({}),
        Some(Value::String(text)) => match serde_json::from_str(text) {
            Ok(object) => object,
            Err(_) if is_template(text) && text.trim_start().starts_with("{{") => {
                return Ok(Value::String(text.trim().to_owned()));
            }
            Err(_) => return Err(invalid.into()),
        },
        Some(value) => value.clone(),
    };
    if !object.is_object() {
        return Err(invalid.into());
    }
    if !value_size(&object).is_ok_and(|bytes| bytes <= MAX_ARGUMENT_BYTES) {
        return Err("arguments exceed 32 KiB".into());
    }
    Ok(object)
}

/// One connection per execution, opened for the first valid call. It is only
/// replaced after it broke, and a failed attempt is not repeated for each item.
enum Connection {
    New,
    Open(mcp::Client),
    Failed(String),
}

impl McpToolCall {
    async fn call(
        &self,
        connection: &mut Connection,
        config: &Config,
        credential: &Resolved,
        arguments: &Value,
    ) -> Result<Value, String> {
        if matches!(connection, Connection::Open(client) if client.is_transport_closed()) {
            *connection = Connection::New;
        }
        if matches!(connection, Connection::New) {
            let opened = tokio::time::timeout(
                config.timeout,
                mcp::connect(&self.http, &self.network, credential, MAX_RESULT_BYTES),
            )
            .await
            .unwrap_or_else(|_| Err("connecting to the MCP server timed out".into()));
            *connection = match opened {
                Ok(client) => Connection::Open(client),
                Err(error) => Connection::Failed(format!("{error}. The tool was not called")),
            };
        }
        let client = match connection {
            Connection::Open(client) => client,
            Connection::Failed(error) => return Err(error.clone()),
            Connection::New => unreachable!("opened above"),
        };
        tokio::time::timeout(
            config.timeout,
            mcp::call_once(client, credential, &config.tool, arguments),
        )
        .await
        .map_err(|_| {
            format!(
                "MCP tool did not answer within {} seconds; its outcome is unknown. Check the server before retrying",
                config.timeout.as_secs()
            )
        })?
    }
}

#[async_trait]
impl Node for McpToolCall {
    fn descriptor(&self) -> NodeDescriptor {
        let mut node = descriptor(
            KIND,
            "MCP Tool Call",
            "Integrations",
            "Call one chosen tool on an MCP server for each item, without a language model.",
            "wrench",
            schema::form(vec![
                schema::with(
                    schema::field("credential", "MCP server", "credential"),
                    "required",
                    json!(true),
                ),
                schema::with(
                    schema::with(
                        schema::with(
                            schema::field("tool", "Tool", "code"),
                            "widget",
                            json!("mcpTool"),
                        ),
                        "required",
                        json!(true),
                    ),
                    "runtimeExpression",
                    json!(false),
                ),
                schema::with(
                    schema::with(
                        schema::field("arguments", "Arguments (JSON)", "code"),
                        "expression",
                        json!(true),
                    ),
                    "default",
                    json!("{}"),
                ),
                schema::with(
                    schema::field("timeoutSeconds", "Timeout (seconds)", "number"),
                    "default",
                    json!(30),
                ),
                schema::with(
                    schema::field("useRawData", "Raw data (full result)", "boolean"),
                    "default",
                    json!(false),
                ),
            ]),
        );
        node.credentials = &[CredentialField {
            field: "credential",
            types: mcp::CREDENTIALS,
            required: true,
        }];
        node
    }

    fn check_config(&self, config: &Value) -> Result<(), String> {
        Config::new(config).map(|_| ())
    }

    // The tool may already have acted. Only the author's retry setting repeats it.
    fn repeats_after_worker_loss(&self) -> bool {
        false
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let config = Config::new(ctx.config).map_err(NodeError::Config)?;
        let id = ctx.config["credential"]
            .as_str()
            .and_then(|id| id.parse().ok())
            .ok_or_else(|| NodeError::Config("select an MCP Server credential".into()))?;
        let credential = ctx
            .credentials
            .resolve(id)
            .await
            .map_err(|error| NodeError::Execution(error.to_string()))?;
        let items = ctx.take_main();
        let mut connection = Connection::New;
        let mut output = Vec::new();
        let mut errors = Vec::new();
        let mut sources = ctx.output_sources();
        let mut remaining = MAX_OUTPUT_BYTES;
        for (index, item) in items.iter().enumerate() {
            let result = match config.render(&ctx.scope().item(item, &items, index)) {
                Ok(arguments) => {
                    self.call(&mut connection, &config, &credential, &arguments)
                        .await
                }
                Err(error) => Err(error),
            }
            .and_then(|result| {
                let rows = config.items(result);
                let bytes = serde_json::to_vec(&rows).map_or(usize::MAX, |json| json.len());
                remaining = remaining.checked_sub(bytes).ok_or(
                    "results of this execution exceed 8 MiB; the call may have taken effect",
                )?;
                Ok(rows)
            });
            match result {
                Ok(rows) => {
                    for row in rows {
                        sources.record(MAIN, (0, index), None);
                        output.push(row);
                    }
                }
                Err(error) => {
                    ctx.item_error(&mut errors, index, item, credential.secrets.redact(&error))?
                }
            }
        }
        ctx.record_sources(sources);
        Ok(NodeResult::with_errors(
            PortItems::from([(MAIN.into(), output)]),
            errors,
        ))
    }
}
