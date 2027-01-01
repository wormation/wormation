use axum::{
    Form, Json, Router,
    extract::{DefaultBodyLimit, OriginalUri, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use url::Url;
use wormation_auth::{
    AuthIdentity, Principal, Scope, api_tokens, new_token, oidc::public_http_url, token_hash,
};
use wormation_db::{
    Uuid,
    mcp_oauth::{self, Client, Grant, Refresh, TokenHashes},
};

use crate::{AppState, auth};

mod profiles;
use profiles::{Profile, profiles};
use wormation_mcp::ManagementTool;

const READ: &str = "flows:read";
const GRANTS: [&str; 2] = ["authorization_code", "refresh_token"];
const SCOPES: [(Scope, &str); 15] = [
    (Scope::FlowsRead, "Read and validate flows"),
    (
        Scope::FlowsWrite,
        "Edit and publish flows and manage triggers",
    ),
    (Scope::RunsRead, "View run history, data and traces"),
    (Scope::RunsExecute, "Start, retry and cancel runs"),
    (
        Scope::CredentialsRead,
        "Read credential metadata and use approved connections",
    ),
    (Scope::TablesRead, "Read tables, rows and saved views"),
    (Scope::TablesWrite, "Create, edit and delete rows"),
    (Scope::TablesManage, "Change table schemas"),
    (Scope::KvRead, "Read Test and Live key-value entries"),
    (
        Scope::EnvironmentVariablesWrite,
        "Add, edit and remove variables in registered, unprotected environments",
    ),
    (
        Scope::KvWrite,
        "Change Test and Live key-value entries (requires kv:read)",
    ),
    (
        Scope::DashboardsRead,
        "View dashboards and run saved panels",
    ),
    (
        Scope::DashboardsWrite,
        "Create, edit, duplicate and delete dashboards",
    ),
    (
        Scope::Admin,
        "Administer plugins, environments and workflow endpoints",
    ),
    (
        Scope::FlowsPurge,
        "Permanently delete archived flows and their history",
    ),
];

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/.well-known/oauth-protected-resource/mcp",
            get(protected_resource),
        )
        .route(
            "/.well-known/oauth-protected-resource",
            get(protected_resource),
        )
        .route("/.well-known/oauth-authorization-server", get(metadata))
        .route("/oauth/register", post(register))
        .route("/oauth/authorize", get(authorize).post(consent))
        .route("/oauth/token", post(exchange))
        .layer(DefaultBodyLimit::max(16 * 1024))
}

pub fn resource(base: &Url) -> Option<Url> {
    public_http_url(base).then(|| base.join("/mcp").expect("public URL has a host"))
}

fn issuer(state: &AppState) -> Result<&Url, StatusCode> {
    state
        .public_url
        .as_ref()
        .filter(|url| public_http_url(url))
        .ok_or(StatusCode::NOT_FOUND)
}

async fn protected_resource(State(state): State<AppState>) -> Result<Json<Value>, StatusCode> {
    let base = issuer(&state)?;
    Ok(Json(json!({
        "resource": base.join("/mcp").expect("public URL"),
        "authorization_servers": [base.origin().ascii_serialization()],
        "bearer_methods_supported": ["header"],
        "scopes_supported": SCOPES.map(|(scope, _)| scope.as_str())
    })))
}

async fn metadata(State(state): State<AppState>) -> Result<Json<Value>, StatusCode> {
    let base = issuer(&state)?;
    Ok(Json(json!({
        "issuer": base.origin().ascii_serialization(),
        "authorization_endpoint": base.join("/oauth/authorize").expect("public URL"),
        "token_endpoint": base.join("/oauth/token").expect("public URL"),
        "registration_endpoint": base.join("/oauth/register").expect("public URL"),
        "response_types_supported": ["code"],
        "grant_types_supported": GRANTS,
        "token_endpoint_auth_methods_supported": ["none"],
        "code_challenge_methods_supported": ["S256"],
        "scopes_supported": SCOPES.map(|(scope, _)| scope.as_str())
    })))
}

fn protocol_error(status: StatusCode, error: &str) -> Response {
    (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({ "error": error })),
    )
        .into_response()
}

fn internal(error: impl std::fmt::Display) -> StatusCode {
    tracing::error!(%error, "MCP OAuth storage error");
    StatusCode::INTERNAL_SERVER_ERROR
}

#[derive(Deserialize)]
struct Registration {
    client_name: Option<String>,
    redirect_uris: Vec<String>,
    token_endpoint_auth_method: Option<String>,
}

async fn register(
    State(state): State<AppState>,
    Json(input): Json<Registration>,
) -> Result<Response, StatusCode> {
    issuer(&state)?;
    if input
        .token_endpoint_auth_method
        .as_deref()
        .is_some_and(|method| method != "none")
    {
        return Ok(protocol_error(
            StatusCode::BAD_REQUEST,
            "invalid_client_metadata",
        ));
    }
    if input.redirect_uris.is_empty()
        || input.redirect_uris.len() > 8
        || input.redirect_uris.iter().any(|raw| {
            raw.len() > 2048
                || Url::parse(raw).ok().is_none_or(|url| {
                    !public_http_url(&url)
                        || url
                            .query_pairs()
                            .any(|(key, _)| matches!(key.as_ref(), "code" | "state" | "error"))
                })
        })
    {
        return Ok(protocol_error(
            StatusCode::BAD_REQUEST,
            "invalid_redirect_uri",
        ));
    }
    let name = input
        .client_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("MCP client");
    if name.len() > 96 {
        return Ok(protocol_error(
            StatusCode::BAD_REQUEST,
            "invalid_client_metadata",
        ));
    }
    let client = mcp_oauth::register(&state.pool, name, &input.redirect_uris)
        .await
        .map_err(internal)?;
    Ok((
        StatusCode::CREATED,
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({
            "client_id": client.id,
            "client_name": client.name,
            "redirect_uris": client.redirect_uris,
            "token_endpoint_auth_method": "none",
            "grant_types": GRANTS,
            "response_types": ["code"]
        })),
    )
        .into_response())
}

#[derive(Deserialize)]
struct Authorization {
    client_id: Uuid,
    redirect_uri: String,
    resource: String,
    response_type: String,
    code_challenge_method: String,
    code_challenge: String,
    scope: Option<String>,
    state: Option<String>,
}

fn valid_resource(base: &Url, input: &str) -> bool {
    Url::parse(input).ok() == resource(base)
}

async fn request_client(state: &AppState, input: &Authorization) -> Result<Client, StatusCode> {
    if input.response_type != "code"
        || input.code_challenge_method != "S256"
        || input
            .state
            .as_deref()
            .is_some_and(|value| value.len() > 1024)
        || input.code_challenge.len() != 43
        || URL_SAFE_NO_PAD.decode(&input.code_challenge).is_err()
        || !valid_resource(issuer(state)?, &input.resource)
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    mcp_oauth::client(&state.pool, input.client_id)
        .await
        .map_err(internal)?
        .filter(|client| client.redirect_uris.contains(&input.redirect_uri))
        .ok_or(StatusCode::BAD_REQUEST)
}

fn requested_scopes(
    requested: Option<&str>,
    principal: &Principal,
) -> Result<Vec<String>, StatusCode> {
    let mut scopes = vec![];
    for raw in requested
        .filter(|scope| !scope.is_empty())
        .unwrap_or(READ)
        .split_ascii_whitespace()
    {
        let scope = raw.parse::<Scope>().map_err(|_| StatusCode::BAD_REQUEST)?;
        if !SCOPES.iter().any(|(allowed, _)| *allowed == scope) || !principal.allows(scope) {
            return Err(StatusCode::FORBIDDEN);
        }
        scopes.push(scope.as_str().to_owned());
    }
    scopes.sort_unstable();
    scopes.dedup();
    if scopes.is_empty() {
        return Err(StatusCode::BAD_REQUEST);
    }
    Ok(scopes)
}

async fn browser(
    state: &AppState,
    headers: &HeaderMap,
    csrf: &str,
) -> Result<Option<AuthIdentity>, StatusCode> {
    let Some(token) = auth::cookie(headers, auth::SESSION_COOKIE) else {
        return Ok(None);
    };
    wormation_auth::authenticate_cookie(&state.pool, token, csrf)
        .await
        .map_err(internal)
}

fn html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn has(scopes: &[String], scope: Scope) -> bool {
    scopes.iter().any(|name| name == scope.as_str())
}

pub(crate) fn connection_profiles(
    tools: &[ManagementTool],
    caller: &Principal,
) -> Vec<wormation_api_proto::McpProfile> {
    profiles(tools)
        .into_iter()
        .filter(|p| p.scopes.iter().all(|s| caller.allows(*s)))
        .map(|p| wormation_api_proto::McpProfile {
            name: p.name.into(),
            description: p.description.into(),
            scopes: p.scopes.iter().map(|s| s.as_str().into()).collect(),
        })
        .collect()
}

fn profile_button(profile: &Profile<'_>, scopes: &[String], initial: bool) -> String {
    let missing: Vec<_> = profile
        .scopes
        .iter()
        .filter(|s| !has(scopes, **s))
        .map(|s| s.as_str())
        .collect();
    let (attributes, hint) = if missing.is_empty() {
        (
            format!("data-tools=\"{}\"", html(&profile.tools.join(" "))),
            String::new(),
        )
    } else {
        (
            "disabled".to_owned(),
            format!("<span>Missing: <code>{}</code></span>", missing.join(" ")),
        )
    };
    let id = profile.name.replace(' ', "-");
    format!(
        "<div><button type=\"button\" {attributes} aria-pressed=\"{initial}\" \
         aria-describedby=\"{id}-hint\">{}</button>\
         <div id=\"{id}-hint\">{}{hint}</div></div>",
        profile.name, profile.description,
    )
}

fn picker(tools: &[ManagementTool], scopes: &[String], selected: &[String]) -> String {
    let mut result = String::new();
    let mut category = "";
    for tool in tools.iter().filter(|t| {
        t.scopes
            .iter()
            .all(|s| wormation_mcp::satisfies_tool_scope(*s, |s| has(scopes, s)))
    }) {
        if tool.category != category {
            if !category.is_empty() {
                result.push_str("</section>");
            }
            category = tool.category;
            result.push_str(&format!("<section><h3>{category}</h3>"));
        }
        let checked = if selected.contains(&tool.name) {
            "checked"
        } else {
            ""
        };
        let name = html(&tool.name);
        result.push_str(&format!(
            "<label><input type=\"checkbox\" name=\"{name}\" {checked}> \
             <code>{name}</code><small class=\"scopes\">{}</small><small>{}</small></label>",
            tool.scopes
                .iter()
                .map(
                    |s| if *s == Scope::EnvironmentVariablesWrite && !has(scopes, *s) {
                        "admin"
                    } else {
                        s.as_str()
                    }
                )
                .collect::<Vec<_>>()
                .join(" "),
            html(&tool.description)
        ));
    }
    if !category.is_empty() {
        result.push_str("</section>");
    }
    result
}

async fn authorize(
    State(state): State<AppState>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    Query(input): Query<Authorization>,
) -> Result<Response, StatusCode> {
    let client = request_client(&state, &input).await?;
    let csrf = auth::cookie(&headers, auth::CSRF_COOKIE).unwrap_or_default();
    let identity = browser(&state, &headers, csrf).await?;
    let Some(AuthIdentity::Active(principal)) = identity else {
        let path = if identity.is_some() {
            "/select-tenant"
        } else {
            "/login"
        };
        let next = uri.path_and_query().map_or("", |path| path.as_str());
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("redirect", next)
            .finish();
        return Ok(Redirect::to(&format!("{path}?{query}")).into_response());
    };
    let scopes = requested_scopes(input.scope.as_deref(), &principal)?;
    let tenant = wormation_db::team::memberships(
        &state.pool,
        principal.user_id.ok_or(StatusCode::UNAUTHORIZED)?,
    )
    .await
    .map_err(internal)?
    .into_iter()
    .find(|tenant| tenant.id == principal.tenant_id)
    .ok_or(StatusCode::UNAUTHORIZED)?;
    let permissions: String = SCOPES
        .iter()
        .filter(|(scope, _)| scopes.iter().any(|name| name == scope.as_str()))
        .map(|(scope, label)| {
            format!(
                "<li><span>{label}</span><code>{}</code></li>",
                scope.as_str()
            )
        })
        .collect();
    let user = principal.user_id.ok_or(StatusCode::UNAUTHORIZED)?;
    let previous = mcp_oauth::preferences(&state.pool, tenant.id, user, client.id)
        .await
        .map_err(internal)?;
    let catalogue = wormation_mcp::management_tools();
    let first_visit = previous.is_none();
    let mut selected = previous.unwrap_or_default();
    let mut buttons = String::new();
    for profile in profiles(&catalogue) {
        let initial = first_visit
            && profile.name == "Inspect flows"
            && profile.scopes.iter().all(|s| has(&scopes, *s));
        if initial {
            selected.extend(profile.tools.iter().map(|name| name.to_string()));
        }
        buttons.push_str(&profile_button(&profile, &scopes, initial));
    }
    let mut confirmations = String::new();
    for (scope, field, warning) in [
        (
            Scope::Admin,
            "confirm_admin",
            "Allow administrative changes, including production, tenant settings and plugin credential links.",
        ),
        (
            Scope::FlowsPurge,
            "confirm_purge",
            "Allow permanent deletion of archived flows and their history. This cannot be undone.",
        ),
    ] {
        if has(&scopes, scope) {
            confirmations.push_str(&format!(
                "<label><input type=\"checkbox\" autocomplete=\"off\" name=\"{field}\" \
                 value=\"yes\" data-scope=\"{}\"> {warning} <code>{}</code></label>",
                scope.as_str(),
                scope.as_str()
            ));
        }
    }
    let nonce = new_token();
    let body = format!(
        include_str!("mcp_oauth/consent.html"),
        nonce = nonce,
        styles = include_str!("mcp_oauth/consent.css"),
        client = html(&client.name),
        redirect = html(&input.redirect_uri),
        tenant = html(&tenant.name),
        slug = html(&tenant.slug),
        permissions = permissions,
        csrf = html(csrf),
        tenant_id = tenant.id,
        user_id = user,
        email = html(&principal.email),
        tools = picker(&catalogue, &scopes, &selected),
        profiles = buttons,
        confirmations = confirmations,
        script = include_str!("mcp_oauth/consent.js"),
    );
    // Chromium applies form-action to redirects after a form submission.
    let callback = Url::parse(&input.redirect_uri).map_err(|_| StatusCode::BAD_REQUEST)?;
    let policy = format!(
        "default-src 'none'; style-src 'nonce-{nonce}'; script-src 'nonce-{nonce}'; img-src 'self'; \
         form-action 'self' {}; frame-ancestors 'none'; base-uri 'none'",
        callback.origin().ascii_serialization()
    );
    Ok((
        [
            (header::CACHE_CONTROL, "no-store".to_owned()),
            (header::CONTENT_SECURITY_POLICY, policy),
            (header::REFERRER_POLICY, "no-referrer".to_owned()),
        ],
        Html(body),
    )
        .into_response())
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Decision {
    Approve,
    Deny,
}

#[derive(Deserialize)]
struct Consent {
    renewal: Option<String>,
    csrf: String,
    tenant: Uuid,
    user: Uuid,
    confirm_admin: Option<String>,
    confirm_purge: Option<String>,
    #[serde(flatten)]
    tools: std::collections::BTreeMap<String, String>,
    decision: Decision,
}

fn approved_access(
    mut scopes: Vec<String>,
    form: &Consent,
) -> Result<(Vec<String>, Vec<String>), StatusCode> {
    for (scope, confirmation) in [
        (Scope::Admin, &form.confirm_admin),
        (Scope::FlowsPurge, &form.confirm_purge),
    ] {
        match confirmation.as_deref() {
            Some("yes") if has(&scopes, scope) => {}
            None => scopes.retain(|name| name != scope.as_str()),
            _ => return Err(StatusCode::BAD_REQUEST),
        }
    }
    let tools: Vec<_> = wormation_mcp::management_tools()
        .into_iter()
        .filter(|t| {
            form.tools.contains_key(&t.name)
                && t.scopes
                    .iter()
                    .all(|s| wormation_mcp::satisfies_tool_scope(*s, |s| has(&scopes, s)))
        })
        .map(|t| t.name)
        .collect();
    if scopes.is_empty() || tools.is_empty() || tools.len() != form.tools.len() {
        return Err(StatusCode::BAD_REQUEST);
    }
    Ok((scopes, tools))
}

async fn consent(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(input): Query<Authorization>,
    Form(form): Form<Consent>,
) -> Result<Response, StatusCode> {
    let client = request_client(&state, &input).await?;
    let principal = browser(&state, &headers, &form.csrf)
        .await?
        .and_then(AuthIdentity::active)
        .ok_or(StatusCode::FORBIDDEN)?;
    if principal.tenant_id != form.tenant || principal.user_id != Some(form.user) {
        return Err(StatusCode::CONFLICT);
    }
    let mut redirect = Url::parse(&input.redirect_uri).map_err(|_| StatusCode::BAD_REQUEST)?;
    if form.decision == Decision::Approve {
        // A form opened before the upgrade promised only one hour of access.
        if form.renewal.as_deref() != Some("30d") {
            return Err(StatusCode::CONFLICT);
        }
        let (scopes, tools) =
            approved_access(requested_scopes(input.scope.as_deref(), &principal)?, &form)?;
        let code = new_token();
        let resource = resource(issuer(&state)?).ok_or(StatusCode::NOT_FOUND)?;
        mcp_oauth::authorize(
            &state.pool,
            Grant {
                client: client.id,
                redirect_uri: &input.redirect_uri,
                resource: resource.as_str(),
                challenge: &input.code_challenge,
            },
            &token_hash(&code),
            principal.tenant_id,
            principal.user_id.ok_or(StatusCode::UNAUTHORIZED)?,
            &scopes,
            &tools,
        )
        .await
        .map_err(internal)?;
        redirect.query_pairs_mut().append_pair("code", &code);
    } else {
        redirect
            .query_pairs_mut()
            .append_pair("error", "access_denied");
    }
    if let Some(state) = input.state {
        redirect.query_pairs_mut().append_pair("state", &state);
    }
    Ok((
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
        Redirect::to(redirect.as_str()),
    )
        .into_response())
}

#[derive(Deserialize)]
struct Exchange {
    grant_type: String,
    client_id: Uuid,
    resource: Option<String>,
    code: Option<String>,
    redirect_uri: Option<String>,
    code_verifier: Option<String>,
    refresh_token: Option<String>,
    scope: Option<String>,
}

async fn exchange(
    State(state): State<AppState>,
    form: Result<Form<Exchange>, axum::extract::rejection::FormRejection>,
) -> Result<Response, StatusCode> {
    let base = issuer(&state)?;
    let bad = |error| protocol_error(StatusCode::BAD_REQUEST, error);
    let Ok(Form(input)) = form else {
        return Ok(bad("invalid_request"));
    };
    let resource = resource(base).ok_or(StatusCode::NOT_FOUND)?;
    if input
        .resource
        .as_deref()
        .is_some_and(|url| !valid_resource(base, url))
    {
        return Ok(bad("invalid_target"));
    }
    let secret = api_tokens::generate();
    let refresh = format!("wmr_{}", new_token());
    let tokens = TokenHashes {
        access: &token_hash(&secret),
        refresh: &token_hash(&refresh),
    };
    let channel = wormation_db::team::AccessChannel::Mcp;
    let issued = match input.grant_type.as_str() {
        "authorization_code" => {
            let (Some(code), Some(redirect), Some(verifier), Some(_)) = (
                input.code,
                input.redirect_uri,
                input.code_verifier,
                input.resource,
            ) else {
                return Ok(bad("invalid_request"));
            };
            if !(43..=128).contains(&verifier.len())
                || !verifier
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-._~".contains(&c))
                || code.len() != 64
            {
                return Ok(bad("invalid_grant"));
            }
            let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
            let grant = Grant {
                client: input.client_id,
                redirect_uri: &redirect,
                resource: resource.as_str(),
                challenge: &challenge,
            };
            let Some(issued) = channel
                .scope(mcp_oauth::exchange(
                    &state.pool,
                    grant,
                    &token_hash(&code),
                    tokens,
                ))
                .await
                .map_err(internal)?
            else {
                return Ok(bad("invalid_grant"));
            };
            issued
        }
        "refresh_token" => {
            let Some(presented) = input.refresh_token else {
                return Ok(bad("invalid_request"));
            };
            if !presented.starts_with("wmr_") || presented.len() != 68 {
                return Ok(bad("invalid_grant"));
            }
            let scopes = input.scope.map(|scope| {
                let mut names: Vec<_> = scope.split_ascii_whitespace().map(str::to_owned).collect();
                names.sort_unstable();
                names.dedup();
                names
            });
            match channel
                .scope(mcp_oauth::refresh(
                    &state.pool,
                    input.client_id,
                    resource.as_str(),
                    &token_hash(&presented),
                    scopes.as_deref(),
                    tokens,
                ))
                .await
                .map_err(internal)?
            {
                Refresh::Issued(issued) => issued,
                Refresh::InvalidGrant => return Ok(bad("invalid_grant")),
                Refresh::InvalidScope => return Ok(bad("invalid_scope")),
            }
        }
        _ => return Ok(bad("unsupported_grant_type")),
    };
    Ok((
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::PRAGMA, "no-cache"),
        ],
        Json(json!({
            "access_token": secret, "refresh_token": refresh, "token_type": "Bearer",
            "expires_in": issued.expires_in, "scope": issued.scopes.join(" ")
        })),
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wormation_auth::Role;

    #[test]
    fn only_tenant_admins_and_owners_can_request_privileged_scopes() {
        let mut caller = Principal {
            user_id: Some(Uuid::new_v4()),
            tenant_id: Uuid::new_v4(),
            email: String::new(),
            display_name: String::new(),
            api_token: None,
            role: Role::Viewer,
            super_admin: false,
        };
        let tools = wormation_mcp::management_tools();
        for role in [
            Role::Viewer,
            Role::Operator,
            Role::Editor,
            Role::Admin,
            Role::Owner,
        ] {
            caller.role = role;
            assert_eq!(requested_scopes(None, &caller).unwrap(), [READ]);
            let admin = matches!(role, Role::Admin | Role::Owner);
            assert_eq!(
                connection_profiles(&tools, &caller)
                    .iter()
                    .any(|p| p.name == "Admin"),
                admin
            );
            for scope in ["admin", "flows:purge"] {
                let result = requested_scopes(Some(scope), &caller);
                if admin {
                    assert_eq!(result.unwrap(), [scope]);
                } else {
                    assert_eq!(result.unwrap_err(), StatusCode::FORBIDDEN);
                }
            }
        }
    }

    #[test]
    fn custom_grants_require_independent_requested_confirmations() {
        let mut form = Consent {
            renewal: Some("30d".into()),
            csrf: String::new(),
            user: Uuid::new_v4(),
            tenant: Uuid::new_v4(),
            confirm_admin: None,
            confirm_purge: None,
            decision: Decision::Approve,
            tools: Default::default(),
        };
        let requested = || vec![READ.into(), "admin".into(), "flows:purge".into()];
        assert!(approved_access(requested(), &form).is_err());
        form.tools
            .insert("set_environment_variable".into(), "on".into());
        assert!(approved_access(vec!["flows:write".into()], &form).is_err());
        assert!(approved_access(requested(), &form).is_err());
        let write = "environment-variables:write";
        assert_eq!(
            approved_access(vec![write.into()], &form).unwrap().0,
            [write]
        );
        form.confirm_admin = Some("yes".into());
        assert_eq!(
            approved_access(requested(), &form).unwrap().0,
            [READ, "admin"]
        );
        form.confirm_admin = None;
        form.tools.clear();
        form.tools.insert("get_flow".into(), "on".into());
        assert_eq!(approved_access(requested(), &form).unwrap().0, [READ]);
        form.confirm_admin = Some("yes".into());
        assert!(approved_access(vec![READ.into()], &form).is_err());
        form.tools.insert("create_environment".into(), "on".into());
        assert_eq!(
            approved_access(requested(), &form).unwrap().0,
            [READ, "admin"]
        );
        form.tools
            .insert("purge_archived_flows".into(), "on".into());
        assert!(approved_access(requested(), &form).is_err());
        form.confirm_purge = Some("yes".into());
        form.confirm_admin = None;
        assert!(approved_access(requested(), &form).is_err());
        form.tools.remove("create_environment");
        assert_eq!(
            approved_access(requested(), &form).unwrap().0,
            [READ, "flows:purge"]
        );
        form.tools.insert("unknown".into(), "on".into());
        assert!(approved_access(requested(), &form).is_err());
    }
}
