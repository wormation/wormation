use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use axum::{
    Router,
    extract::{Request, State},
    http::{StatusCode, header, request::Parts},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use rmcp::{
    ErrorData,
    handler::server::router::tool::ToolRouter,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use wormation_app::{Error, events::RunEvents};
use wormation_auth::{Principal, Scope, api_tokens};
use wormation_db::{PgPool, Uuid};
use wormation_nodes::Registry;

mod budget;
mod catalogue;
mod library;
mod permissions;
mod resources;
mod starter;
use permissions::Policy;
pub use permissions::{ManagementTool, management_tools, satisfies_tool_scope};
mod tools;
mod workflow_endpoints;

#[derive(Clone)]
pub(crate) struct Mcp {
    pool: PgPool,
    registry: Registry,
    plugins: wormation_plugin_host::tenant::Catalog,
    events: RunEvents,
    editor_trace_detail: bool,
    webhooks: Arc<WebhookContext>,
    tool_router: ToolRouter<Self>,
}

/// Server settings that the webhook list depends on. Never holds a signing key.
#[derive(Default)]
pub struct WebhookContext {
    pub public_url: Option<url::Url>,
    /// GitHub webhook paths with a signing key, by tenant.
    pub signed_paths: HashMap<Uuid, HashSet<String>>,
}

pub fn router(
    pool: PgPool,
    registry: Registry,
    events: RunEvents,
    allowed_hosts: Vec<String>,
) -> Router {
    router_with_resource(
        pool,
        registry,
        events,
        allowed_hosts,
        None,
        false,
        WebhookContext::default(),
    )
}

pub fn router_with_resource(
    pool: PgPool,
    registry: Registry,
    events: RunEvents,
    allowed_hosts: Vec<String>,
    resource: Option<url::Url>,
    editor_trace_detail: bool,
    webhooks: WebhookContext,
) -> Router {
    let mcp = Mcp::new(
        pool.clone(),
        registry,
        events,
        editor_trace_detail,
        webhooks,
    );
    let mut config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .enforce_origin_validation()
        // CSV can double in size when quoted in JSON. Smaller limits below for other calls.
        .with_max_request_body_bytes(21 * 1024 * 1024);
    if !allowed_hosts.is_empty() {
        config.allowed_hosts.extend(allowed_hosts);
    }
    let workflows = workflow_endpoints::router(mcp.clone(), config.allowed_hosts.clone());
    let service = StreamableHttpService::new(
        move || Ok(mcp.clone()),
        Arc::new(LocalSessionManager::default()),
        config,
    );
    Router::new()
        .route_service("/mcp", service)
        .route_layer(middleware::from_fn_with_state(
            (pool, resource),
            authenticate,
        ))
        .merge(workflows)
}

// Skip arguments without building a second copy of the large CSV string.
fn import_request(bytes: &[u8]) -> bool {
    #[derive(serde::Deserialize)]
    struct Call {
        method: String,
        params: Params,
    }
    #[derive(serde::Deserialize)]
    struct Params {
        name: String,
    }
    serde_json::from_slice::<Call>(bytes).is_ok_and(|rpc| {
        rpc.method == "tools/call"
            && matches!(
                rpc.params.name.as_str(),
                "preview_internal_table_import" | "import_internal_table_rows"
            )
    })
}

async fn authenticate(
    State((pool, resource)): State<(PgPool, Option<url::Url>)>,
    mut req: Request,
    next: Next,
) -> Response {
    let token = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|header| header.to_str().ok())
        .and_then(|header| header.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, token)| token.trim());
    if let Some(token) = token {
        match api_tokens::authenticate_for(&pool, token, resource.as_ref().map(url::Url::as_str))
            .await
        {
            Ok(Some(identity)) => {
                // Newer MCP clients identify calls in the HTTP headers. These
                // hints can only deny early; dispatch always checks the body.
                if identity.tools.is_some()
                    && req
                        .headers()
                        .get("Mcp-Method")
                        .is_some_and(|m| m == "tools/call")
                    && let Some(name) = req.headers().get("Mcp-Name").and_then(|v| v.to_str().ok())
                    && let Some((_, required)) = permissions::requirements(name)
                    && required.iter().any(|s| {
                        !satisfies_tool_scope(*s, |scope| identity.principal.allows(scope))
                    })
                    && required.iter().all(|s| identity.principal.role.allows(*s))
                    && let Some(url) = resource
                        .as_ref()
                        .and_then(|url| url.join("/.well-known/oauth-protected-resource/mcp").ok())
                {
                    let scopes = required
                        .iter()
                        .map(|s| s.as_str())
                        .collect::<Vec<_>>()
                        .join(" ");
                    let challenge = format!(
                        "Bearer resource_metadata=\"{url}\", error=\"insufficient_scope\", scope=\"{scopes}\""
                    );
                    return (
                        StatusCode::FORBIDDEN,
                        [(header::WWW_AUTHENTICATE, challenge)],
                        "Authorize again with the required scopes",
                    )
                        .into_response();
                }
                req.headers_mut().remove(header::AUTHORIZATION);
                req.extensions_mut().insert(Policy {
                    tools: identity.tools,
                    tenant_name: identity.tenant_name,
                });
                req.extensions_mut().insert(identity.principal);
                let (parts, body) = req.into_parts();
                let Ok(bytes) = axum::body::to_bytes(body, 21 * 1024 * 1024).await else {
                    return StatusCode::PAYLOAD_TOO_LARGE.into_response();
                };
                if bytes.len() > 5 * 1024 * 1024 && !import_request(&bytes) {
                    return StatusCode::PAYLOAD_TOO_LARGE.into_response();
                }
                return next.run(Request::from_parts(parts, bytes.into())).await;
            }
            Ok(None) => {}
            Err(error) => {
                tracing::error!(%error, "MCP authentication failed");
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
        }
    }
    let challenge = resource
        .and_then(|url| url.join("/.well-known/oauth-protected-resource/mcp").ok())
        .map_or_else(
            || "Bearer".to_owned(),
            |url| format!("Bearer resource_metadata=\"{url}\""),
        );
    (
        StatusCode::UNAUTHORIZED,
        [(header::WWW_AUTHENTICATE, challenge)],
        "Authorize this MCP client with Wormation or supply a valid API token",
    )
        .into_response()
}

pub(crate) fn tenant(parts: &Parts, scope: Scope) -> Result<Uuid, ErrorData> {
    let principal = parts
        .extensions
        .get::<Principal>()
        .ok_or_else(|| ErrorData::invalid_request("authentication required", None))?;
    if !principal.allows(scope) {
        return Err(ErrorData::invalid_request(
            format!(
                "API token needs scope `{}` for this operation; authorize again or check your tenant role",
                scope.as_str()
            ),
            None,
        ));
    }
    Ok(principal.tenant_id)
}

pub(crate) fn app_error(error: Error) -> ErrorData {
    if let Error::Database(error) = &error {
        tracing::error!(%error, "MCP application error");
        return ErrorData::internal_error("database operation failed", None);
    }
    ErrorData::invalid_params(error.to_string(), None)
}
