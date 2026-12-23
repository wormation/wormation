//! MCP client shared by AI Agent, MCP Tool Call and the credential jobs.

use std::{collections::BTreeSet, error::Error, time::Duration};

use reqwest::Url;
use rmcp::{
    ClientLifecycleMode, ClientServiceExt,
    model::{
        CallToolRequestParams, CallToolResponse, ErrorCode, PaginatedRequestParams, ProtocolVersion,
    },
    service::ServiceError,
    transport::{
        StreamableHttpClientTransport,
        streamable_http_client::{StreamableHttpClientTransportConfig, StreamableHttpError},
    },
};
use serde_json::{Value, json};
use wormation_credentials::Resolved;

use super::http_auth;
use crate::HttpOptions;

pub(super) const CREDENTIALS: &[&str] = &["mcpServer"];
/// Fits a model's context. Data steps set their own limit.
pub(super) const AGENT_RESULT_BYTES: usize = 16 * 1024;
const MAX_ERROR_BYTES: usize = 2 * 1024;

pub(super) type Client = rmcp::service::RunningService<rmcp::RoleClient, ()>;

pub(super) fn tool_url(network: &HttpOptions, value: &str) -> Result<Url, String> {
    let url = Url::parse(value).map_err(|_| "invalid tool URL")?;
    if !network.allows(&url)
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err("tool URL is blocked by network policy".into());
    }
    Ok(url)
}

/// Compiles a remote schema without references, so validation never fetches
/// anything and its cost cannot grow through nested definitions.
pub(super) fn mcp_schema(schema: &Value) -> Result<jsonschema::Validator, String> {
    if schema["type"] != "object" {
        return Err("it must declare type object".into());
    }
    let mut pending = vec![schema];
    while let Some(value) = pending.pop() {
        match value {
            Value::Object(object) => {
                if ["$ref", "$dynamicRef", "$recursiveRef"]
                    .iter()
                    .any(|key| object.get(*key).is_some_and(Value::is_string))
                {
                    return Err("schema references are not supported".into());
                }
                pending.extend(object.values());
            }
            Value::Array(array) => pending.extend(array),
            _ => {}
        }
    }
    jsonschema::options()
        .with_pattern_options(jsonschema::PatternOptions::regex())
        .build(schema)
        .map_err(|error| error.to_string())
}

/// Masked errors keep argument values out of run errors.
pub(super) fn check_arguments(
    validator: &jsonschema::Validator,
    arguments: &Value,
) -> Result<(), String> {
    validator
        .validate(arguments)
        .map_err(|error| format!("${}: {}", error.instance_path(), error.masked()))
}

/// Opens one connection. The transport rejects any reply above `limit` bytes.
pub(super) async fn connect(
    http: &reqwest::Client,
    network: &HttpOptions,
    credential: &Resolved,
    limit: usize,
) -> Result<Client, String> {
    if credential.kind != "mcpServer" {
        return Err("select an MCP Server credential".into());
    }
    let url = tool_url(
        network,
        credential.public.get("baseUrl").ok_or("missing MCP URL")?,
    )?;
    let mut config = StreamableHttpClientTransportConfig::with_uri(url.to_string())
        .reinit_on_expired_session(false)
        .max_json_response_size(limit)
        .max_error_response_size(0)
        .max_sse_event_size(limit)
        .control_request_timeout(Duration::from_secs(10));
    if let Some(token) = credential.secrets.get("token") {
        config = config.auth_header(token.to_owned());
    }
    let transport = StreamableHttpClientTransport::with_client(http.clone(), config);
    ().serve_with_lifecycle(
        transport,
        ClientLifecycleMode::Auto {
            preferred_versions: vec![ProtocolVersion::V_2026_07_28],
            legacy_version: Some(ProtocolVersion::V_2025_11_25),
        },
    )
    .await
    .map_err(|_| "could not connect to MCP tool server".into())
}

fn request(tool: &str, arguments: &Value) -> Result<CallToolRequestParams, String> {
    let arguments = arguments
        .as_object()
        .cloned()
        .ok_or("MCP arguments must be an object")?;
    Ok(CallToolRequestParams::new(tool.to_owned()).with_arguments(arguments))
}

/// A call made by a model: tool errors stay generic and become a tool reply.
pub(super) async fn agent_call(
    client: &Client,
    credential: &Resolved,
    tool: &str,
    arguments: &Value,
) -> Result<Value, String> {
    let response = client
        .call_tool(request(tool, arguments)?)
        .await
        .map_err(|_| "MCP outcome unknown; reconcile before retrying")?;
    if response.is_error == Some(true) {
        return Ok(json!({"isError":true,"error":"MCP tool reported an error"}));
    }
    let response = serde_json::to_value(response).map_err(|_| "could not read MCP tool result")?;
    Ok(http_auth::redact_json(
        &credential.secrets.redactor(&[]),
        response,
    ))
}

/// A call chosen by the author. Sends exactly one `tools/call` request, so
/// follow-up rounds and long-running tasks are errors. Tool errors keep their text.
pub(super) async fn call_once(
    client: &Client,
    credential: &Resolved,
    tool: &str,
    arguments: &Value,
) -> Result<Value, String> {
    let response = match client.call_tool_once(request(tool, arguments)?).await {
        Ok(CallToolResponse::Complete(result)) => result,
        Ok(CallToolResponse::InputRequired(_)) => {
            return Err("MCP tool asked for more input, which this node cannot provide".into());
        }
        Ok(CallToolResponse::Task(_)) => {
            return Err(
                "MCP tool started a long-running task, which this node cannot follow".into(),
            );
        }
        Ok(_) => return Err("MCP tool returned an unsupported reply; outcome unknown".into()),
        Err(error) => return Err(call_error(&error, credential)),
    };
    let failed = response.is_error == Some(true);
    let response = serde_json::to_value(response).map_err(|_| "could not read MCP tool result")?;
    let response = http_auth::redact_json(&credential.secrets.redactor(&[]), response);
    if failed {
        let text: Vec<_> = response["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|part| part["text"].as_str())
            .collect();
        let text = text.join("\n");
        return Err(if text.trim().is_empty() {
            "MCP tool reported an error without details".into()
        } else {
            format!("MCP tool reported an error: {}", shorten(text.trim()))
        });
    }
    Ok(response)
}

fn call_error(error: &ServiceError, credential: &Resolved) -> String {
    if let ServiceError::McpError(error) = error
        && [
            ErrorCode::INVALID_REQUEST,
            ErrorCode::METHOD_NOT_FOUND,
            ErrorCode::INVALID_PARAMS,
        ]
        .contains(&error.code)
    {
        // Redact first, so that shortening cannot leave part of a secret.
        let message = credential.secrets.redact(&error.message);
        return format!("MCP server rejected the call: {}", shorten(&message));
    }
    let mut source: Option<&(dyn Error + 'static)> = Some(error);
    while let Some(current) = source {
        if let Some(StreamableHttpError::ResponseBodyTooLarge { max_size }) =
            current.downcast_ref::<StreamableHttpError<reqwest::Error>>()
        {
            return format!(
                "MCP tool result exceeds {} KiB; the call may have taken effect",
                max_size / 1024
            );
        }
        source = current.source();
    }
    "MCP call ended without a complete result; its outcome is unknown. Check the server before retrying".into()
}

fn shorten(text: &str) -> &str {
    &text[..text.floor_char_boundary(MAX_ERROR_BYTES)]
}

pub async fn discover_mcp_tools(
    network: &HttpOptions,
    credential: &wormation_credentials::Resolved,
) -> Result<Vec<Value>, String> {
    Ok(inspect_mcp_server(network, credential).await?.0)
}

pub async fn try_mcp_tool(
    network: &HttpOptions,
    credential: &wormation_credentials::Resolved,
    call: &Value,
) -> Result<Value, String> {
    let http = network.authenticated_client();
    let name = call["name"].as_str().ok_or("missing MCP tool name")?;
    let args = &call["arguments"];
    let schema = mcp_schema(&call["schema"])
        .map_err(|error| format!("unsupported MCP input schema: {error}"))?;
    if !schema.is_valid(args) {
        return Err("arguments do not match this tool's schema".into());
    }
    let send = async {
        let client = connect(&http, network, credential, AGENT_RESULT_BYTES).await?;
        agent_call(&client, credential, name, args).await
    };
    tokio::time::timeout(Duration::from_secs(10), send)
        .await
        .map_err(|_| "MCP outcome unknown; check the external service before trying again")?
}

pub async fn inspect_mcp_server(
    network: &HttpOptions,
    credential: &wormation_credentials::Resolved,
) -> Result<(Vec<Value>, String), String> {
    const LIMIT: usize = 256 * 1024;
    let http = network.authenticated_client();
    let discover = async {
        let client = connect(&http, network, credential, LIMIT)
            .await
            .map_err(|_| "Could not connect to MCP server. Check the URL and network policy. For authorization, use a bearer token; OAuth sign-in is unavailable.")?;
        let protocol = client
            .peer_info()
            .map(|p| p.protocol_version.as_str().to_owned())
            .unwrap_or_default();
        let mut cursors = BTreeSet::new();
        let mut names = BTreeSet::new();
        let mut cursor = None;
        let mut result = Vec::new();
        let mut bytes = 0;
        let redactor = credential.secrets.redactor(&[]);
        for _ in 0..10 {
            let params = PaginatedRequestParams::default().with_cursor(cursor);
            let page = client
                .list_tools(Some(params))
                .await
                .map_err(|_| "MCP tools/list failed. Check permissions and the bearer token; OAuth sign-in is unavailable.")?;
            bytes += serde_json::to_vec(&page)
                .map_err(|_| "invalid MCP tools")?
                .len();
            if bytes > LIMIT || result.len() + page.tools.len() > 100 {
                return Err("MCP catalogue exceeds 100 tools or 256 KiB".into());
            }
            for tool in page.tools {
                if !names.insert(tool.name.to_string()) {
                    return Err("duplicate MCP tool name".into());
                }
                let value = json!({
                    "name":tool.name, "description":tool.description.unwrap_or_default(),
                    "schema":tool.input_schema,
                    "readOnlyHint":tool.annotations.as_ref().and_then(|a|a.read_only_hint)
                });
                result.push(http_auth::redact_json(&redactor, value));
            }
            cursor = page.next_cursor;
            let Some(next) = &cursor else {
                return Ok((result, protocol));
            };
            if !cursors.insert(next.clone()) {
                return Err("repeated MCP catalogue cursor".into());
            }
        }
        Err("MCP catalogue exceeds ten pages".into())
    };
    tokio::time::timeout(Duration::from_secs(10), discover)
        .await
        .map_err(|_| "MCP discovery timed out")?
}
