use std::{net::SocketAddr, sync::Arc, time::Duration};

use axum::{
    Json,
    body::{Body, to_bytes},
    extract::{ConnectInfo, Path, Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::sync::{Semaphore, broadcast};
use wormation_credentials::Address;
use wormation_db::{
    DbError, Uuid, credential_jobs,
    credentials::{self, InboundScheme, InboundSecret},
    runs, trigger_samples, triggers, webhook_verifiers,
};
use wormation_triggers::{ResponseMode, Webhook, WebhookResponse, address};
use zeroize::Zeroizing;

use crate::AppState;

pub(super) fn internal(err: DbError) -> StatusCode {
    if matches!(&err, DbError::Sqlx(sqlx::Error::Database(e)) if e.code().as_deref()==Some("55P03"))
    {
        return StatusCode::SERVICE_UNAVAILABLE;
    }
    tracing::error!(%err, "webhook request failed");
    StatusCode::INTERNAL_SERVER_ERROR
}

pub(super) fn accepted(run: Uuid) -> Response {
    (StatusCode::ACCEPTED, Json(json!({ "run_id": run }))).into_response()
}

/// Compatibility endpoint: the old input shape is retained, and the flow's
/// separately issued bearer secret is now required.
pub async fn legacy(
    State(state): State<AppState>,
    Path(flow): Path<Uuid>,
    request: Request,
) -> Result<Response, StatusCode> {
    let supplied =
        credential_header(request.headers(), "Bearer").ok_or(StatusCode::UNAUTHORIZED)?;
    let (tenant, digest) = if wormation_auth::api_tokens::has_api_token_prefix(supplied) {
        let principal = wormation_auth::api_tokens::authenticate(&state.pool, supplied)
            .await
            .map_err(|error| {
                tracing::warn!(%error, "API token authentication failed");
                StatusCode::INTERNAL_SERVER_ERROR
            })?
            .ok_or(StatusCode::UNAUTHORIZED)?;
        if !principal.allows(wormation_auth::Scope::RunsExecute) {
            return Err(StatusCode::FORBIDDEN);
        }
        (principal.tenant_id, None)
    } else {
        let (tenant, expected) = triggers::legacy(&state.pool, flow)
            .await
            .map_err(internal)?
            .ok_or(StatusCode::NOT_FOUND)?;
        let digest = Sha256::digest(supplied.as_bytes());
        if !expected
            .as_deref()
            .is_some_and(|expected| bool::from(expected.ct_eq(digest.as_slice())))
        {
            return Err(StatusCode::UNAUTHORIZED);
        }
        (tenant, Some(digest))
    };

    let input = body_value(request, state.webhook_max_body_bytes, true).await?;
    let run = triggers::enqueue_legacy(
        &state.pool,
        tenant,
        flow,
        digest.as_ref().map(|value| value.as_slice()),
        &input,
    )
    .await
    .map_err(internal)?
    .ok_or(StatusCode::NOT_FOUND)?;
    state.events.wake_relay();
    Ok(accepted(run))
}

pub async fn webhook(
    State(state): State<AppState>,
    Path((tenant, path)): Path<(String, String)>,
    request: Request,
) -> Result<Response, StatusCode> {
    let route = triggers::lookup_ingress(&state.pool, &tenant, &path)
        .await
        .map_err(internal)?
        .ok_or(StatusCode::NOT_FOUND)?;
    let route = match route {
        triggers::Ingress::Webhook(route) => route,
        triggers::Ingress::GitHubIssues(route) => {
            return super::github_webhooks::receive(
                &state.pool,
                route,
                &state.github_signing_keys,
                state.webhook_max_body_bytes,
                request,
            )
            .await;
        }
    };
    let input = input(&state, route.tenant_id, &route.config, &path, request).await?;
    let events = state.events.subscribe();
    let run = triggers::enqueue_webhook(&state.pool, &route, &input)
        .await
        .map_err(|error| match error {
            DbError::WebhookRateLimited => StatusCode::TOO_MANY_REQUESTS,
            error => internal(error),
        })?
        .ok_or(StatusCode::NOT_FOUND)?;
    state.events.wake_relay();
    respond(&state, route.tenant_id, run, &route.config, events).await
}

pub async fn test(
    State(state): State<AppState>,
    Path((tenant, token, path)): Path<(String, String, String)>,
    request: Request,
) -> Result<Response, StatusCode> {
    if token.len() != 64 || !token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(StatusCode::NOT_FOUND);
    }
    let hash = Sha256::digest(token.as_bytes());
    let listener = triggers::lookup_listener(&state.pool, &tenant, &path, &hash)
        .await
        .map_err(internal)?
        .ok_or(StatusCode::NOT_FOUND)?;
    let tenant = listener.tenant_id;
    let config = listener.config.0;
    if let Some(sample) = listener.sample_id {
        let limit = state
            .webhook_max_body_bytes
            .min(wormation_triggers::sample::MAX_BYTES);
        let outcome = match input_with_limit(&state, tenant, &config, &path, request, limit).await {
            Ok(input) => trigger_samples::Outcome::from_input(input),
            Err(StatusCode::PAYLOAD_TOO_LARGE) => {
                trigger_samples::note_oversized(&state.pool, tenant, sample)
                    .await
                    .map_err(internal)?;
                return Err(StatusCode::PAYLOAD_TOO_LARGE);
            }
            Err(failure) => return Err(failure),
        };
        let oversized = matches!(outcome, trigger_samples::Outcome::Oversized);
        if !trigger_samples::webhook(&state.pool, tenant, sample, outcome)
            .await
            .map_err(internal)?
        {
            return Err(StatusCode::NOT_FOUND);
        }
        return Ok(if oversized {
            StatusCode::PAYLOAD_TOO_LARGE
        } else {
            StatusCode::NO_CONTENT
        }
        .into_response());
    }
    let input = input(&state, tenant, &config, &path, request).await?;
    let events = state.events.subscribe();
    let run = triggers::enqueue_listener(
        &state.pool,
        tenant,
        listener.id,
        &input,
        state.editor_trace_detail,
    )
    .await
    .map_err(internal)?
    .ok_or(StatusCode::NOT_FOUND)?;
    state.events.wake_relay();
    respond(&state, tenant, run, &config, events).await
}

async fn input(
    state: &AppState,
    tenant: Uuid,
    config: &Webhook,
    path: &str,
    request: Request,
) -> Result<Value, StatusCode> {
    input_with_limit(
        state,
        tenant,
        config,
        path,
        request,
        state.webhook_max_body_bytes,
    )
    .await
}

async fn input_with_limit(
    state: &AppState,
    tenant: Uuid,
    config: &Webhook,
    path: &str,
    request: Request,
    body_limit: usize,
) -> Result<Value, StatusCode> {
    check_address(state, tenant, config, &request)?;
    if !config
        .methods
        .iter()
        .any(|method| method.as_str() == request.method().as_str())
    {
        return Err(StatusCode::METHOD_NOT_ALLOWED);
    }
    let secret_header = authenticate(state, tenant, config, request.headers()).await?;
    let method = request.method().to_string();
    let mut headers = Map::new();
    for (name, value) in request.headers() {
        if matches!(
            name.as_str(),
            "authorization" | "proxy-authorization" | "cookie"
        ) || secret_header.as_ref() == Some(name)
        {
            continue;
        }
        if let Ok(value) = value.to_str() {
            append(&mut headers, name.as_str(), value.to_owned());
        }
    }
    let mut query = Map::new();
    for (key, value) in url::form_urlencoded::parse(request.uri().query().unwrap_or("").as_bytes())
    {
        append(&mut query, &key, value.into_owned());
    }
    let body = body_value(request, body_limit, false).await?;
    Ok(json!({ "headers": headers, "query": query, "body": body, "method": method, "path": path }))
}

/// Enforces the node's IP allowlist before anything else is read.
fn check_address(
    state: &AppState,
    tenant: Uuid,
    config: &Webhook,
    request: &Request,
) -> Result<(), StatusCode> {
    if config.allowed_ips.is_empty() {
        return Ok(());
    }
    let Some(ConnectInfo(peer)) = request.extensions().get::<ConnectInfo<SocketAddr>>() else {
        tracing::error!("connection address is missing; rejecting a restricted webhook");
        return Err(StatusCode::FORBIDDEN);
    };
    let lines = request.headers().get_all("x-forwarded-for");
    let client = address::client(
        peer.ip(),
        lines.iter().map(HeaderValue::as_bytes),
        &state.trusted_proxies,
    );
    if client.is_some_and(|client| config.allowed_ips.contains(client)) {
        return Ok(());
    }
    tracing::debug!(%tenant, path = %config.path, ?client, peer = %peer.ip(), "webhook caller is not in the IP allowlist");
    Err(StatusCode::FORBIDDEN)
}

fn append(map: &mut Map<String, Value>, key: &str, value: String) {
    let value = Value::String(value);
    match map.get_mut(key) {
        Some(Value::Array(values)) => values.push(value),
        Some(existing) => {
            let first = std::mem::take(existing);
            *existing = Value::Array(vec![first, value]);
        }
        None => {
            map.insert(key.to_owned(), value);
        }
    }
}

async fn body_value(request: Request, limit: usize, legacy: bool) -> Result<Value, StatusCode> {
    let content_type_is_json = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .is_some_and(|value| {
            value.trim().eq_ignore_ascii_case("application/json") || value.trim().ends_with("+json")
        });
    let bytes = to_bytes(request.into_body(), limit)
        .await
        .map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?;
    if bytes.is_empty() {
        return Ok(if legacy { json!({}) } else { Value::Null });
    }
    if content_type_is_json || legacy {
        return serde_json::from_slice(&bytes).map_err(|_| StatusCode::BAD_REQUEST);
    }
    std::str::from_utf8(&bytes)
        .map(|value| Value::String(value.to_owned()))
        .map_err(|_| StatusCode::UNSUPPORTED_MEDIA_TYPE)
}

fn credential_header<'a>(headers: &'a HeaderMap, scheme: &str) -> Option<&'a str> {
    let (actual, value) = headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .split_once(' ')?;
    actual
        .eq_ignore_ascii_case(scheme)
        .then(|| value.trim())
        .filter(|value| !value.is_empty())
}

async fn authenticate(
    state: &AppState,
    tenant: Uuid,
    config: &Webhook,
    headers: &HeaderMap,
) -> Result<Option<HeaderName>, StatusCode> {
    let Some(credential) = config
        .credential_id()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
    else {
        return Ok(None);
    };
    let address = Address { tenant, credential };
    let inbound = credentials::inbound(&state.pool, address)
        .await
        .map_err(internal)?
        .ok_or(StatusCode::UNAUTHORIZED)?;
    let (scheme, expected) = inbound.requirement().ok_or(StatusCode::UNAUTHORIZED)?;
    let (secret_header, secret) = match scheme {
        InboundScheme::Bearer => (
            None,
            credential_header(headers, "Bearer").map(str::to_owned),
        ),
        InboundScheme::Header { name } => {
            let name =
                HeaderName::from_bytes(name.as_bytes()).map_err(|_| StatusCode::UNAUTHORIZED)?;
            let value = headers
                .get(&name)
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned);
            (Some(name), value)
        }
        InboundScheme::Basic { username } => {
            let encoded = credential_header(headers, "Basic").ok_or(StatusCode::UNAUTHORIZED)?;
            let decoded = Zeroizing::new(
                STANDARD
                    .decode(encoded)
                    .map_err(|_| StatusCode::UNAUTHORIZED)?,
            );
            let plain = std::str::from_utf8(&decoded).map_err(|_| StatusCode::UNAUTHORIZED)?;
            let (user, secret) = plain.split_once(':').ok_or(StatusCode::UNAUTHORIZED)?;
            if username != user {
                return Err(StatusCode::UNAUTHORIZED);
            }
            (None, Some(secret.to_owned()))
        }
    };
    let secret = Zeroizing::new(
        secret
            .filter(|value| value.len() <= 16_384)
            .ok_or(StatusCode::UNAUTHORIZED)?,
    );
    let (field, reference) = match expected {
        InboundSecret::Local { verifier } => {
            return if verify_secret(state, verifier, &secret).await? {
                Ok(secret_header)
            } else {
                Err(StatusCode::UNAUTHORIZED)
            };
        }
        InboundSecret::Managed { field, reference } => (field, reference),
    };
    let hash = fresh_managed_hash(state, tenant, credential, field, reference).await?;
    if verify_secret(state, &hash, &secret).await? {
        return Ok(secret_header);
    }
    // One coalesced refresh per freshness window lets a rotated value take
    // effect without allowing provider reads on every failed request.
    if !webhook_verifiers::claim_mismatch_refresh(&state.pool, tenant, credential, reference)
        .await
        .map_err(internal)?
    {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let hash = refresh_and_wait(state, tenant, credential, field, reference).await?;
    if verify_secret(state, &hash, &secret).await? {
        Ok(secret_header)
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

async fn verify_secret(
    state: &AppState,
    hash: &str,
    secret: &Zeroizing<String>,
) -> Result<bool, StatusCode> {
    let permit = Arc::<Semaphore>::clone(&state.webhook_auth_slots)
        .try_acquire_owned()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let hash = hash.to_owned();
    let secret = Zeroizing::new(secret.as_str().to_owned());
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        wormation_auth::verify_password(&hash, &secret)
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

async fn fresh_managed_hash(
    state: &AppState,
    tenant: Uuid,
    credential: Uuid,
    field: &str,
    reference: Uuid,
) -> Result<String, StatusCode> {
    let now = chrono::Utc::now();
    let snapshot = webhook_verifiers::get(&state.pool, tenant, credential)
        .await
        .map_err(internal)?;
    if let Some(snapshot) = snapshot.as_ref()
        && snapshot.reference_id == reference
    {
        if let Some(hash) = snapshot.fresh_verifier(reference, now) {
            return Ok(hash.to_owned());
        }
        if snapshot.waiting_for_retry(now) {
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
    }
    refresh_and_wait(state, tenant, credential, field, reference).await
}

async fn refresh_and_wait(
    state: &AppState,
    tenant: Uuid,
    credential: Uuid,
    field: &str,
    reference: Uuid,
) -> Result<String, StatusCode> {
    let previous = webhook_verifiers::get(&state.pool, tenant, credential)
        .await
        .map_err(internal)?;
    let baseline = previous
        .as_ref()
        .filter(|snapshot| snapshot.reference_id == reference)
        .map(|snapshot| snapshot.last_attempt_at);
    let job = webhook_verifiers::queue(&state.pool, tenant, credential, field, reference)
        .await
        .map_err(internal)?
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let started = tokio::time::Instant::now();
    loop {
        if let Some(snapshot) = webhook_verifiers::get(&state.pool, tenant, credential)
            .await
            .map_err(internal)?
            && snapshot.reference_id == reference
            && Some(snapshot.last_attempt_at) != baseline
        {
            if snapshot.result.is_none()
                && let Some(hash) = snapshot.verifier
            {
                return Ok(hash);
            }
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
        if let Some(status) = credential_jobs::status(&state.pool, tenant, job)
            .await
            .map_err(internal)?
            && status.status == "failed"
        {
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
        if started.elapsed() >= Duration::from_secs(5) {
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn respond(
    state: &AppState,
    tenant: Uuid,
    run: Uuid,
    config: &Webhook,
    mut events: broadcast::Receiver<Uuid>,
) -> Result<Response, StatusCode> {
    if config.response_mode == ResponseMode::Immediately {
        return Ok(accepted(run));
    }
    let deadline = tokio::time::sleep(Duration::from_secs(config.timeout_seconds));
    tokio::pin!(deadline);
    let mut timed_out = false;
    loop {
        let (status, response) = runs::webhook_response(&state.pool, tenant, run)
            .await
            .map_err(internal)?
            .ok_or(StatusCode::NOT_FOUND)?;
        if let Some(response) = response {
            return output(response.0);
        }
        if status.is_final() {
            let message = if status == wormation_db::RunStatus::Succeeded {
                "flow finished without a webhook response"
            } else {
                "workflow did not succeed"
            };
            return Ok((
                StatusCode::BAD_GATEWAY,
                Json(json!({ "error": message, "run_id": run })),
            )
                .into_response());
        }
        if timed_out {
            return Ok(accepted(run));
        }
        loop {
            tokio::select! {
                signal = events.recv() => match signal {
                    Ok(id) if id == run => break,
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(_)) => break,
                    Err(broadcast::error::RecvError::Closed) => return Ok(accepted(run)),
                },
                _ = &mut deadline => { timed_out = true; break; }
            }
        }
    }
}

fn output(response: WebhookResponse) -> Result<Response, StatusCode> {
    let status = StatusCode::from_u16(response.status).map_err(|_| StatusCode::BAD_GATEWAY)?;
    let mut headers = HeaderMap::new();
    for (key, value) in response.headers {
        let name = HeaderName::from_bytes(key.as_bytes()).map_err(|_| StatusCode::BAD_GATEWAY)?;
        if matches!(
            name.as_str(),
            "connection"
                | "content-length"
                | "transfer-encoding"
                | "upgrade"
                | "trailer"
                | "keep-alive"
                | "proxy-authenticate"
                | "proxy-authorization"
                | "set-cookie"
                | "clear-site-data"
        ) {
            continue;
        }
        headers.append(
            name,
            HeaderValue::from_str(&value).map_err(|_| StatusCode::BAD_GATEWAY)?,
        );
    }
    let mut built = match (&response.body, headers.get(header::CONTENT_TYPE)) {
        _ if matches!(status, StatusCode::NO_CONTENT | StatusCode::NOT_MODIFIED) => {
            Response::new(Body::empty())
        }
        (Value::String(value), Some(content_type))
            if !content_type.as_bytes().starts_with(b"application/json") =>
        {
            value.clone().into_response()
        }
        _ => Json(response.body).into_response(),
    };
    *built.status_mut() = status;
    built.headers_mut().extend(headers);
    // Webhook responses can contain user-controlled HTML and can share the
    // Admin UI origin. Do not let a response act as an authenticated page.
    built.headers_mut().insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("sandbox; default-src 'none'"),
    );
    built.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    built.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    Ok(built)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Arc;

    use axum::{Router, routing::any};
    use wormation_credentials::{OpenKey, Reference};
    use wormation_db::secret_managers::{Binding, Bindings, Connection, Manager};
    use wormation_db::{DEFAULT_TENANT_ID, PgPool, flows, secret_managers, users};
    use wormation_engine::FlowDefinition;
    use wormation_triggers::WEBHOOK_CREDENTIAL_TYPES;

    use super::*;
    use crate::AppState;

    pub(crate) fn state(pool: &wormation_db::PgPool) -> AppState {
        AppState {
            pool: pool.clone(),
            registry: Default::default(),
            plugins: Default::default(),
            events: wormation_app::events::RunEvents::start(pool.clone()),
            login_limiter: Arc::new(wormation_auth::RateLimiter::new(1, Duration::from_secs(60))),
            credential_key: None,
            oauth_redirect: None,
            oidc: None,
            passkeys: None,
            public_url: None,
            webhook_max_body_bytes: 4096,
            trusted_proxies: Default::default(),
            github_signing_keys: Default::default(),
            editor_trace_detail: false,
            webhook_auth_slots: Arc::new(tokio::sync::Semaphore::new(1)),
            node_preview_slots: Arc::new(tokio::sync::Semaphore::new(1)),
        }
    }

    pub(crate) async fn managed_webhook_flow(pool: &wormation_db::PgPool) -> (Uuid, Uuid) {
        let tenant = DEFAULT_TENANT_ID;
        let user = users::create(
            pool,
            tenant,
            "webhook-test@example.invalid",
            "Webhook",
            "unused",
        )
        .await
        .unwrap();
        let key = OpenKey::generate();
        let manager_id = Uuid::new_v4();
        secret_managers::save(
            pool,
            tenant,
            &Connection {
                config: Manager {
                    id: manager_id,
                    name: "Fixture".into(),
                    provider: "openbao".into(),
                    origin: "https://vault.example.invalid".into(),
                    mount: "secret".into(),
                    auth_mount: String::new(),
                    revision: 0,
                    checked_at: None,
                    result: None,
                },
                key_id: key.public().id(),
                sealed_fields: sqlx::types::Json(Default::default()),
            },
        )
        .await
        .unwrap()
        .unwrap();
        let address = Address {
            tenant,
            credential: Uuid::new_v4(),
        };
        let managed = Bindings::from([(
            "token".to_string(),
            Binding::Draft {
                manager_id,
                path: "webhooks/orders".into(),
                key: "token".into(),
                label: "Orders webhook".into(),
            },
        )]);
        let metadata = credentials::create_with_sources_and_app(
            pool,
            credentials::Create {
                address,
                owner: user.id,
                name: "Orders webhook",
                kind: "webhookBearer",
                key_id: &key.public().id(),
                sealed_fields: &Default::default(),
                public_meta: &Default::default(),
                inbound_verifier: None,
            },
            &Default::default(),
            &managed,
            None,
        )
        .await
        .unwrap();
        let reference = metadata.managed_fields.0["token"];
        let definition: FlowDefinition = serde_json::from_value(serde_json::json!({
            "nodes": [{
                "id": "web",
                "type": "trigger.webhook",
                "config": {
                    "path": "managed",
                    "auth": "credential",
                    "credential": address.credential.to_string()
                }
            }]
        }))
        .unwrap();
        let registrations = wormation_triggers::registrations(&definition).unwrap();
        flows::save(
            pool,
            tenant,
            flows::Save {
                id: None,
                name: "Managed webhook",
                definition: &definition,
                enabled: true,
                settings: None,
                credentials: &[Reference {
                    id: address.credential,
                    allowed_types: WEBHOOK_CREDENTIAL_TYPES
                        .iter()
                        .map(|kind| (*kind).into())
                        .collect(),
                }],
                registrations: &registrations,
            },
        )
        .await
        .unwrap()
        .unwrap();
        (address.credential, reference)
    }

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn ip_allowlist_applies_before_authentication_and_limits(pool: PgPool) {
        let tenant = DEFAULT_TENANT_ID;
        let save = async |id: Option<Uuid>, enabled: bool, config: Value| {
            let definition: FlowDefinition = serde_json::from_value(json!({
                "nodes": [{"id": "web", "type": "trigger.webhook", "config": config}]
            }))
            .unwrap();
            flows::save(
                &pool,
                tenant,
                flows::Save {
                    id,
                    name: "Restricted",
                    definition: &definition,
                    enabled,
                    settings: None,
                    credentials: &[],
                    registrations: &wormation_triggers::registrations(&definition).unwrap(),
                },
            )
            .await
            .unwrap()
            .unwrap()
            .id
        };
        let serve = async |state: AppState| {
            let app = Router::new()
                .route("/webhook/{tenant}/{*path}", any(webhook))
                .route("/webhook-test/{tenant}/{token}/{*path}", any(test))
                .with_state(state)
                .into_make_service_with_connect_info::<SocketAddr>();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            (
                base,
                tokio::spawn(async move { axum::serve(listener, app).await.unwrap() }),
            )
        };
        let (direct, direct_task) = serve(state(&pool)).await;
        let mut behind_proxy = state(&pool);
        behind_proxy.trusted_proxies = Arc::new("127.0.0.0/8, 10.0.0.0/8".parse().unwrap());
        let (proxied, proxied_task) = serve(behind_proxy).await;
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let send = async |base: &str, path: &str, forwarded: &str| {
            client
                .post(format!("{base}/{path}"))
                .header("X-Forwarded-For", forwarded)
                .send()
                .await
                .unwrap()
                .status()
        };
        let runs = async || -> i64 {
            sqlx::query_scalar("SELECT count(*) FROM runs")
                .fetch_one(&pool)
                .await
                .unwrap()
        };

        let path = "webhook/default/restricted";
        let config =
            json!({"path": "restricted", "allowedIps": "203.0.113.0/24", "requestsPerMinute": 100});
        let flow = save(None, true, config.clone()).await;
        // Without trusted proxies the header has no effect.
        assert_eq!(
            send(&direct, path, "203.0.113.10").await,
            StatusCode::FORBIDDEN
        );
        for denied in [
            "198.51.100.7",
            "203.0.113.10, 198.51.100.7",
            "203.0.113.10, unknown",
        ] {
            assert_eq!(
                send(&proxied, path, denied).await,
                StatusCode::FORBIDDEN,
                "{denied}"
            );
        }
        assert_eq!(runs().await, 0);
        let counted: i64 = sqlx::query_scalar("SELECT count(*) FROM webhook_request_windows")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(counted, 0, "rejected calls must not use the rate limit");
        assert_eq!(
            send(&proxied, path, "198.51.100.7, 203.0.113.10, 10.0.0.2").await,
            StatusCode::ACCEPTED
        );
        assert_eq!(runs().await, 1);

        // The address is checked before a missing credential, and both apply.
        let mut secured = config.clone();
        secured["auth"] = json!("credential");
        secured["credential"] = json!(Uuid::new_v4());
        let tag = async || -> String {
            sqlx::query_scalar("SELECT config->>'kind' FROM trigger_registrations WHERE flow_id=$1")
                .bind(flow)
                .fetch_one(&pool)
                .await
                .unwrap()
        };
        assert_eq!(tag().await, "restricted_webhook");
        sqlx::query("UPDATE trigger_registrations SET config = $2 WHERE flow_id = $1")
            .bind(flow)
            .bind(sqlx::types::Json(wormation_triggers::Kind::from(
                Webhook::parse(&secured).unwrap(),
            )))
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            send(&proxied, path, "198.51.100.7").await,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            send(&proxied, path, "203.0.113.10").await,
            StatusCode::UNAUTHORIZED
        );

        // Only publishing a cleared list opens the webhook. Publishing the
        // earlier settings restricts it again.
        let publish = async |config: &Value| {
            save(Some(flow), true, config.clone()).await;
            let draft = flows::get(&pool, tenant, flow).await.unwrap().unwrap();
            wormation_db::versions::publish(
                &pool,
                tenant,
                wormation_db::versions::Publish {
                    table_authority: Default::default(),
                    flow,
                    draft_version: draft.draft_version,
                    published_version: draft.published_version,
                    actor: None,
                    registrations: &wormation_triggers::registrations(&draft.definition).unwrap(),
                    credentials: &[],
                },
            )
            .await
            .unwrap()
            .unwrap();
        };
        let open = json!({"path": "restricted", "allowedIps": ""});
        save(Some(flow), true, open.clone()).await;
        assert_eq!(
            send(&direct, path, "198.51.100.7").await,
            StatusCode::FORBIDDEN
        );
        publish(&open).await;
        assert_eq!(tag().await, "webhook");
        assert_eq!(
            send(&direct, path, "198.51.100.7").await,
            StatusCode::ACCEPTED
        );
        publish(&config).await;
        assert_eq!(
            send(&direct, path, "198.51.100.7").await,
            StatusCode::FORBIDDEN
        );

        // Test URLs apply the draft's list and survive a rejected call.
        let token = "ab".repeat(32);
        sqlx::query(
            "INSERT INTO webhook_listeners (tenant_id, user_id, flow_id, node_id, config, token_hash, definition)
             SELECT $1, $2, id, 'web', $4, $5, definition FROM flows WHERE id = $3",
        )
        .bind(tenant)
        .bind(users::create(&pool, tenant, "ip@example.invalid", "IP", "unused").await.unwrap().id)
        .bind(flow)
        .bind(sqlx::types::Json(Webhook::parse(&config).unwrap()))
        .bind(Sha256::digest(token.as_bytes()).as_slice())
        .execute(&pool)
        .await
        .unwrap();
        let path = format!("webhook-test/default/{token}/restricted");
        assert_eq!(
            send(&proxied, &path, "198.51.100.7").await,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            send(&proxied, &path, "203.0.113.10").await,
            StatusCode::ACCEPTED
        );
        direct_task.abort();
        proxied_task.abort();
    }

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn managed_webhook_verifier_authorizes_rotation_and_fails_closed(pool: PgPool) {
        let (credential, reference) = managed_webhook_flow(&pool).await;
        let tenant = DEFAULT_TENANT_ID;
        let first_hash = wormation_auth::hash_password("managed-webhook-initial").unwrap();
        assert!(
            webhook_verifiers::record_success(
                &pool,
                tenant,
                credential,
                "webhookBearer",
                "token",
                reference,
                &first_hash,
            )
            .await
            .unwrap()
        );
        sqlx::query("UPDATE webhook_verifiers SET mismatch_refreshed_at = clock_timestamp() WHERE tenant_id=$1 AND credential_id=$2")
            .bind(tenant)
            .bind(credential)
            .execute(&pool)
            .await
            .unwrap();
        let app = Router::new()
            .route("/webhook/{tenant}/{*path}", any(webhook))
            .with_state(state(&pool));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let send = |secret: Option<&str>| {
            let mut request = client.post(format!("{base}/webhook/default/managed"));
            if let Some(secret) = secret {
                request = request.header("Authorization", format!("Bearer {secret}"));
            }
            request.send()
        };

        assert_eq!(send(None).await.unwrap().status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            send(Some("managed-webhook-wrong")).await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            send(Some("managed-webhook-initial"))
                .await
                .unwrap()
                .status(),
            StatusCode::ACCEPTED
        );

        // A failed or unavailable worker result is a fail-closed 503 even if a
        // local verifier from an older credential happened to exist.
        let local_hash = wormation_auth::hash_password("local-fallback-must-not-work").unwrap();
        sqlx::query("UPDATE credentials SET inbound_verifier = $3 WHERE tenant_id=$1 AND id=$2")
            .bind(tenant)
            .bind(credential)
            .bind(&local_hash)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE webhook_verifiers SET verifier=NULL, resolved_at=NULL,
                    result='secret manager is unavailable',
                    retry_after=clock_timestamp() + interval '1 minute'
              WHERE tenant_id=$1 AND credential_id=$2",
        )
        .bind(tenant)
        .bind(credential)
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(
            send(Some("local-fallback-must-not-work"))
                .await
                .unwrap()
                .status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            send(Some("managed-webhook-initial"))
                .await
                .unwrap()
                .status(),
            StatusCode::SERVICE_UNAVAILABLE
        );

        let rotated_hash = wormation_auth::hash_password("managed-webhook-rotated").unwrap();
        assert!(
            webhook_verifiers::record_success(
                &pool,
                tenant,
                credential,
                "webhookBearer",
                "token",
                reference,
                &rotated_hash,
            )
            .await
            .unwrap()
        );
        sqlx::query("UPDATE webhook_verifiers SET mismatch_refreshed_at = clock_timestamp() WHERE tenant_id=$1 AND credential_id=$2")
            .bind(tenant)
            .bind(credential)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            send(Some("managed-webhook-rotated"))
                .await
                .unwrap()
                .status(),
            StatusCode::ACCEPTED
        );
        assert_eq!(
            send(Some("managed-webhook-initial"))
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        let stored: Option<bool> = sqlx::query_scalar(
            "SELECT inbound_verifier IS NOT NULL OR managed_fields ? 'token'
               FROM credentials WHERE tenant_id=$1 AND id=$2",
        )
        .bind(tenant)
        .bind(credential)
        .fetch_optional(&pool)
        .await
        .unwrap();
        assert_eq!(stored, Some(true));
        let jobs: Vec<(String, Option<String>)> = sqlx::query_as(
            "SELECT status, error FROM credential_jobs WHERE tenant_id=$1 AND credential_id=$2",
        )
        .bind(tenant)
        .bind(credential)
        .fetch_all(&pool)
        .await
        .unwrap();
        assert!(jobs.iter().all(|(_, error)| {
            !error
                .as_deref()
                .is_some_and(|error| error.contains("managed-webhook"))
        }));
        server.abort();
    }
}
