//! Live webhook addresses and what a caller needs to start a flow through them.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use url::Url;
use wormation_db::{
    PgPool, Uuid,
    credentials::{InboundScheme, InboundSecret},
    triggers,
    webhook_endpoints::{self as store, Registered},
};
use wormation_triggers::{AuthMode, Kind};

use crate::{Error, Result};

pub const DEFAULT_LIMIT: u32 = 50;
pub const MAX_LIMIT: u32 = 100;
const MAX_SEARCH: usize = 200;

/// Ordered by how soon someone should look at the endpoint.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Protection {
    /// Anyone who knows the URL can start the flow.
    Open,
    /// A secret is required, but no request can currently pass.
    Unavailable,
    /// Callers need a secret, a signature or an allowed IP address.
    Protected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Authentication {
    None,
    Bearer,
    Basic,
    Header,
    GithubSignature,
    /// The flow's legacy bearer secret or an API token that can start runs.
    Legacy,
    /// The credential is gone or the stored setting cannot be read.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    CredentialMissing,
    CredentialUnusable,
    SigningKeyMissing,
    InvalidConfiguration,
    /// The next request can still trigger a successful check.
    SecretCheckFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Webhook,
    GithubIssues,
    Legacy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Credential {
    pub id: Uuid,
    pub name: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Endpoint {
    pub flow_id: Uuid,
    pub flow_name: String,
    pub node_id: String,
    pub node_name: String,
    pub source: Source,
    /// Absolute if the installation has a public base URL, otherwise a path.
    pub url: String,
    pub methods: Vec<&'static str>,
    pub protection: Protection,
    pub authentication: Authentication,
    pub secret_manager: bool,
    pub reason: Option<Reason>,
    pub requests_per_minute: Option<u32>,
    /// Addresses and ranges that may call the endpoint. Empty allows all.
    pub allowed_ips: Vec<String>,
    /// Only for callers who can read credentials.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential: Option<Credential>,
    #[serde(skip)]
    path: String,
}

impl Endpoint {
    fn key(&self) -> (Protection, &str, Uuid, &str) {
        (self.protection, &self.path, self.flow_id, &self.node_id)
    }
}

#[derive(Serialize)]
pub struct Page {
    pub endpoints: Vec<Endpoint>,
    pub next_cursor: Option<String>,
    /// All open endpoints of the tenant, independent of the filters.
    pub open_count: u32,
}

/// What the caller may see and what only this server process knows.
pub struct Access<'a> {
    pub public_url: Option<&'a Url>,
    /// Whether this server has a signing key for a GitHub webhook path.
    pub signing_key: &'a (dyn Fn(&str) -> bool + Sync),
    pub credentials: bool,
}

#[derive(Default)]
pub struct Query {
    pub cursor: Option<String>,
    pub limit: Option<u32>,
    pub search: String,
    pub protection: Option<Protection>,
    pub flow: Option<Uuid>,
}

type Cursor = (Protection, String, Uuid, String);

fn decode(cursor: &str) -> Result<Cursor> {
    URL_SAFE_NO_PAD
        .decode(cursor)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .ok_or_else(|| Error::Invalid("invalid webhook cursor".into()))
}

pub async fn list(pool: &PgPool, tenant: Uuid, access: Access<'_>, query: Query) -> Result<Page> {
    let after = query.cursor.as_deref().map(decode).transpose()?;
    let search = query.search.trim().to_lowercase();
    if search.chars().count() > MAX_SEARCH {
        return Err(Error::Invalid(format!(
            "search text must not exceed {MAX_SEARCH} characters"
        )));
    }
    let limit = query.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT) as usize;
    let mut endpoints = load(pool, tenant, &access, None).await?;
    let open_count = endpoints
        .iter()
        .filter(|endpoint| endpoint.protection == Protection::Open)
        .count() as u32;
    endpoints.retain(|endpoint| {
        query.flow.is_none_or(|flow| endpoint.flow_id == flow)
            && query
                .protection
                .is_none_or(|protection| endpoint.protection == protection)
            && (search.is_empty()
                || endpoint.path.to_lowercase().contains(&search)
                || endpoint.flow_name.to_lowercase().contains(&search))
            && after.as_ref().is_none_or(|(protection, path, flow, node)| {
                endpoint.key() > (*protection, path.as_str(), *flow, node.as_str())
            })
    });
    endpoints.sort_by(|a, b| a.key().cmp(&b.key()));
    let more = endpoints.len() > limit;
    endpoints.truncate(limit);
    let next_cursor = endpoints
        .last()
        .filter(|_| more)
        .map(|last| URL_SAFE_NO_PAD.encode(serde_json::json!(last.key()).to_string()));
    Ok(Page {
        endpoints,
        next_cursor,
        open_count,
    })
}

/// The live endpoints of one flow, for its trigger settings.
pub async fn for_flow(
    pool: &PgPool,
    tenant: Uuid,
    access: Access<'_>,
    flow: Uuid,
) -> Result<Vec<Endpoint>> {
    load(pool, tenant, &access, Some(flow)).await
}

async fn load(
    pool: &PgPool,
    tenant: Uuid,
    access: &Access<'_>,
    flow: Option<Uuid>,
) -> Result<Vec<Endpoint>> {
    let slug = triggers::tenant_slug(pool, tenant)
        .await?
        .ok_or(Error::NotFound("tenant"))?;
    Ok(store::list(pool, tenant, flow)
        .await?
        .into_iter()
        .map(|row| endpoint(row, &slug, access))
        .collect())
}

struct Check {
    protection: Protection,
    authentication: Authentication,
    secret_manager: bool,
    reason: Option<Reason>,
}

impl Check {
    fn new(protection: Protection, authentication: Authentication) -> Self {
        Self {
            protection,
            authentication,
            secret_manager: false,
            reason: None,
        }
    }

    fn unavailable(authentication: Authentication, reason: Reason) -> Self {
        Self {
            reason: Some(reason),
            ..Self::new(Protection::Unavailable, authentication)
        }
    }
}

fn credential_check(row: &mut Registered) -> Check {
    let failed = row.failed_reference;
    let Some(inbound) = row.take_inbound() else {
        return Check::unavailable(Authentication::Unknown, Reason::CredentialMissing);
    };
    let Some((scheme, secret)) = inbound.requirement() else {
        return Check::unavailable(Authentication::Unknown, Reason::CredentialUnusable);
    };
    let authentication = match scheme {
        InboundScheme::Bearer => Authentication::Bearer,
        InboundScheme::Basic { .. } => Authentication::Basic,
        InboundScheme::Header { .. } => Authentication::Header,
    };
    let managed = match secret {
        InboundSecret::Local { .. } => None,
        InboundSecret::Managed { reference, .. } => Some(reference),
    };
    Check {
        secret_manager: managed.is_some(),
        reason: (managed.is_some() && managed == failed).then_some(Reason::SecretCheckFailed),
        ..Check::new(Protection::Protected, authentication)
    }
}

fn endpoint(mut row: Registered, slug: &str, access: &Access<'_>) -> Endpoint {
    let config = row
        .config
        .take()
        .map(|config| serde_json::from_value::<Kind>(config.0));
    let mut requests_per_minute = None;
    let mut allowed_ips = Vec::new();
    let mut methods = vec!["POST"];
    let (source, check) = match config {
        None => (
            Source::Legacy,
            Check::new(Protection::Protected, Authentication::Legacy),
        ),
        Some(Ok(Kind::Webhook(webhook) | Kind::RestrictedWebhook(webhook))) => {
            methods = webhook.methods.iter().map(|m| m.as_str()).collect();
            allowed_ips = webhook.allowed_ips.entries().map(str::to_owned).collect();
            requests_per_minute = webhook.requests_per_minute.filter(|limit| *limit != 0);
            let check = match webhook.auth {
                AuthMode::None if webhook.allowed_ips.is_empty() => {
                    Check::new(Protection::Open, Authentication::None)
                }
                AuthMode::None => Check::new(Protection::Protected, Authentication::None),
                AuthMode::Credential => credential_check(&mut row),
            };
            (Source::Webhook, check)
        }
        Some(Ok(Kind::GitHubIssues(issues))) => {
            let check = if (access.signing_key)(&issues.path) {
                Check::new(Protection::Protected, Authentication::GithubSignature)
            } else {
                Check::unavailable(Authentication::GithubSignature, Reason::SigningKeyMissing)
            };
            (Source::GithubIssues, check)
        }
        // Request handling fails for a registration that it cannot read.
        Some(_) => {
            methods = Vec::new();
            (
                Source::Webhook,
                Check::unavailable(Authentication::Unknown, Reason::InvalidConfiguration),
            )
        }
    };
    let path = if source == Source::Legacy {
        format!("/hooks/{}", row.path)
    } else {
        format!("/webhook/{slug}/{}", row.path)
    };
    let url = access
        .public_url
        .and_then(|base| base.join(&path).ok())
        .map_or(path, String::from);
    Endpoint {
        flow_id: row.flow_id,
        flow_name: row.flow_name,
        node_id: row.node_id,
        node_name: row.node_name,
        source,
        url,
        methods,
        protection: check.protection,
        authentication: check.authentication,
        secret_manager: check.secret_manager,
        reason: check.reason,
        requests_per_minute,
        allowed_ips,
        credential: row
            .credential_id
            .zip(row.credential_name)
            .filter(|_| access.credentials)
            .map(|(id, name)| Credential { id, name }),
        path: row.path,
    }
}
