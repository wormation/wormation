use std::{sync::Arc, time::Duration};

use axum::{
    Json,
    body::{Body, to_bytes},
    extract::{Path, Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::sync::{Semaphore, broadcast};
use wormation_credentials::Address;
use wormation_db::{DbError, Uuid, credentials, runs, trigger_samples, triggers};
use wormation_triggers::{ResponseMode, Webhook, WebhookResponse};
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
    let (kind, metadata, hash) = credentials::inbound(&state.pool, address)
        .await
        .map_err(internal)?
        .ok_or(StatusCode::UNAUTHORIZED)?;
    let (secret_header, secret) = match kind.as_str() {
        "webhookBearer" => (
            None,
            credential_header(headers, "Bearer").map(str::to_owned),
        ),
        "webhookHeader" => {
            let name = metadata
                .0
                .get("header")
                .and_then(|value| HeaderName::from_bytes(value.as_bytes()).ok())
                .ok_or(StatusCode::UNAUTHORIZED)?;
            let value = headers
                .get(&name)
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned);
            (Some(name), value)
        }
        "webhookBasic" => {
            let encoded = credential_header(headers, "Basic").ok_or(StatusCode::UNAUTHORIZED)?;
            let decoded = Zeroizing::new(
                STANDARD
                    .decode(encoded)
                    .map_err(|_| StatusCode::UNAUTHORIZED)?,
            );
            let plain = std::str::from_utf8(&decoded).map_err(|_| StatusCode::UNAUTHORIZED)?;
            let (user, secret) = plain.split_once(':').ok_or(StatusCode::UNAUTHORIZED)?;
            if metadata
                .0
                .get("username")
                .is_none_or(|expected| expected != user)
            {
                return Err(StatusCode::UNAUTHORIZED);
            }
            (None, Some(secret.to_owned()))
        }
        _ => return Err(StatusCode::UNAUTHORIZED),
    };
    let secret = Zeroizing::new(
        secret
            .filter(|value| value.len() <= 16_384)
            .ok_or(StatusCode::UNAUTHORIZED)?,
    );
    let permit = Arc::<Semaphore>::clone(&state.webhook_auth_slots)
        .try_acquire_owned()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let matches = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        wormation_auth::verify_password(&hash, &secret)
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if matches {
        Ok(secret_header)
    } else {
        Err(StatusCode::UNAUTHORIZED)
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
