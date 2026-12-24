use std::{
    collections::{HashMap, HashSet},
    path::Path,
    time::Duration,
};

use axum::{
    body::to_bytes,
    extract::Request,
    http::{HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
};
use hmac::{Hmac, KeyInit, Mac};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use wormation_db::{
    PgPool, Uuid,
    triggers::{self, GitHubDelivery, GitHubIssuesRoute},
};
use zeroize::Zeroizing;

#[cfg(test)]
mod tests;

const GITHUB_MAX_BYTES: usize = 1024 * 1024;
const BODY_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Default)]
pub(crate) struct SigningKeys(HashMap<Uuid, HashMap<String, Zeroizing<String>>>);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Entry {
    tenant_id: Uuid,
    path: String,
    secret: String,
}

impl SigningKeys {
    pub(crate) fn load(path: Option<&Path>) -> anyhow::Result<Self> {
        let Some(path) = path else {
            return Ok(Self::default());
        };
        let bytes = Zeroizing::new(std::fs::read(path)?);
        Self::parse(&bytes)
    }

    fn parse(bytes: &[u8]) -> anyhow::Result<Self> {
        let entries: Vec<Entry> = serde_json::from_slice(bytes).map_err(|_| {
            anyhow::anyhow!("expected a JSON array of tenantId, path, and secret entries")
        })?;
        let mut keys = Self::default();
        let mut fingerprints = HashSet::new();
        for entry in entries {
            let secret = Zeroizing::new(entry.secret);
            anyhow::ensure!(
                wormation_triggers::valid_path(&entry.path) && (16..=1024).contains(&secret.len()),
                "GitHub signing key entries require a valid path and a secret of 16 to 1024 bytes"
            );
            anyhow::ensure!(
                fingerprints.insert(Sha256::digest(secret.as_bytes())),
                "GitHub signing keys must be distinct across routes"
            );
            let replaced = keys
                .0
                .entry(entry.tenant_id)
                .or_default()
                .insert(entry.path, secret);
            anyhow::ensure!(replaced.is_none(), "duplicate GitHub signing key route");
        }
        Ok(keys)
    }

    pub(crate) fn contains(&self, tenant: Uuid, path: &str) -> bool {
        self.0
            .get(&tenant)
            .is_some_and(|paths| paths.contains_key(path))
    }

    pub(crate) fn paths(&self) -> HashMap<Uuid, HashSet<String>> {
        self.0
            .iter()
            .map(|(tenant, paths)| (*tenant, paths.keys().cloned().collect()))
            .collect()
    }

    fn secret(&self, route: &GitHubIssuesRoute) -> Option<&[u8]> {
        self.0
            .get(&route.tenant_id)?
            .get(&route.config.path)
            .map(|key| key.as_bytes())
    }
}

fn header<'a>(headers: &'a HeaderMap, name: &'static str) -> Option<&'a str> {
    let values = headers.get_all(name);
    let mut values = values.iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

#[derive(Deserialize)]
struct Event {
    action: String,
    repository: Repository,
    issue: Value,
    #[serde(default)]
    sender: Value,
}

#[derive(serde::Serialize, Deserialize)]
struct Repository {
    id: u64,
    full_name: String,
}

pub(super) async fn receive(
    pool: &PgPool,
    route: GitHubIssuesRoute,
    keys: &SigningKeys,
    max_bytes: usize,
    request: Request,
) -> Result<Response, StatusCode> {
    if request.method() != Method::POST {
        return Err(StatusCode::METHOD_NOT_ALLOWED);
    }
    let mut signature = [0; 32];
    let signed = header(request.headers(), "x-hub-signature-256")
        .and_then(|value| value.strip_prefix("sha256="))
        .filter(|value| value.len() == 64)
        .ok_or(StatusCode::UNAUTHORIZED)?;
    hex::decode_to_slice(signed, &mut signature).map_err(|_| StatusCode::UNAUTHORIZED)?;
    let secret = keys.secret(&route).ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let (parts, body) = request.into_parts();
    let bytes = tokio::time::timeout(
        BODY_TIMEOUT,
        to_bytes(body, max_bytes.min(GITHUB_MAX_BYTES)),
    )
    .await
    .map_err(|_| StatusCode::REQUEST_TIMEOUT)?
    .map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?;
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).expect("HMAC accepts any key length");
    mac.update(&bytes);
    mac.verify_slice(&signature)
        .map_err(|_| StatusCode::UNAUTHORIZED)?;
    let delivery: Uuid = header(&parts.headers, "x-github-delivery")
        .and_then(|value| value.parse().ok())
        .filter(|id: &Uuid| !id.is_nil())
        .ok_or(StatusCode::BAD_REQUEST)?;
    let event = header(&parts.headers, "x-github-event").ok_or(StatusCode::BAD_REQUEST)?;
    let input =
        if event == "issues" {
            let event: Event =
                serde_json::from_slice(&bytes).map_err(|_| StatusCode::BAD_REQUEST)?;
            if !event.issue.is_object() {
                return Err(StatusCode::BAD_REQUEST);
            }
            route.config.matches(&event.repository.full_name, &event.action).then(|| json!({
            "deliveryId": delivery, "action": event.action, "repository": event.repository,
            "issue": event.issue, "sender": event.sender,
        }))
        } else {
            None
        };
    let key = Sha256::digest(delivery.as_bytes()).into();
    let result =
        triggers::deliver_github_issues(pool, &route, input.as_ref().map(|input| (&key, input)))
            .await
            .map_err(super::webhooks::internal)?
            .ok_or(StatusCode::NOT_FOUND)?;
    Ok(match result {
        GitHubDelivery::Enqueued(run) => super::webhooks::accepted(run),
        GitHubDelivery::Duplicate | GitHubDelivery::Ignored => {
            StatusCode::NO_CONTENT.into_response()
        }
    })
}
