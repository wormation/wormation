use std::collections::BTreeMap;

use axum::{
    extract::{Query, State},
    http::{StatusCode, header},
    response::IntoResponse,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use url::Url;
use wormation_credentials::SecretFields;
use wormation_db::credential_jobs;

use crate::AppState;

pub fn redirect_url(base: &str) -> anyhow::Result<Url> {
    let url = Url::parse(base)?;
    anyhow::ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "WORMATION_PUBLIC_BASE_URL must be an HTTP(S) URL without user information, query, or fragment",
    );
    Ok(url.join("/oauth/callback")?)
}

#[derive(Deserialize)]
pub struct Callback {
    state: String,
    code: Option<String>,
    error: Option<String>,
}

pub async fn callback(
    State(state): State<AppState>,
    Query(input): Query<Callback>,
) -> impl IntoResponse {
    let status = submit(state, input).await;
    let accepted = status == StatusCode::ACCEPTED;
    let (title, message, script) = if accepted {
        (
            "Authorization received",
            "You can close this window and return to Wormation.",
            "<script>if (window.opener && !window.opener.closed) { window.close(); }</script>",
        )
    } else {
        (
            "Authorization could not be accepted",
            "This authorization could not be accepted. Return to Wormation and start again.",
            "",
        )
    };
    let html = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <title>{title} · Wormation</title>\
         <style>:root{{color-scheme:light dark}}body{{font-family:system-ui,-apple-system,sans-serif;margin:0;padding:2rem;display:grid;place-items:center;min-height:100vh;box-sizing:border-box;background:#fafafa;color:#18181b}}\
         main{{max-width:28rem;padding:1.5rem;border:1px solid #e4e4e7;border-radius:.75rem;background:#fff}}\
         h1{{margin:0 0 .5rem;font-size:1.125rem}}p{{margin:0;line-height:1.5;font-size:.9375rem}}\
         @media(prefers-color-scheme:dark){{body{{background:#09090b;color:#f4f4f5}}main{{background:#18181b;border-color:#27272a}}}}</style>\
         </head><body><main><h1>{title}</h1><p>{message}</p></main>{script}</body></html>"
    );
    (
        status,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'",
            ),
        ],
        html,
    )
}

async fn submit(state: AppState, input: Callback) -> StatusCode {
    if input.state.len() != 64 || !input.state.bytes().all(|b| b.is_ascii_hexdigit()) {
        return StatusCode::BAD_REQUEST;
    }
    let Some(key) = &state.credential_key else {
        return StatusCode::SERVICE_UNAVAILABLE;
    };
    let digest = Sha256::digest(input.state.as_bytes());
    let address = match credential_jobs::callback_address(&state.pool, &digest).await {
        Ok(Some(address)) => address,
        Ok(None) => return StatusCode::BAD_REQUEST,
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR,
    };
    let code = if input.error.is_some() {
        None
    } else {
        let Some(code) = input
            .code
            .filter(|code| !code.is_empty() && code.len() <= 16_384)
        else {
            return StatusCode::BAD_REQUEST;
        };
        let fields = SecretFields::from_strings(BTreeMap::from([("code".into(), code)]));
        match key.seal_fields(address, &fields) {
            Ok(code) => Some(code),
            Err(_) => return StatusCode::INTERNAL_SERVER_ERROR,
        }
    };
    match credential_jobs::callback(&state.pool, address, &digest, code).await {
        Ok(true) => StatusCode::ACCEPTED,
        Ok(false) => StatusCode::BAD_REQUEST,
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR,
    }
}
