use std::{collections::BTreeSet, str::FromStr};

use chrono::{DateTime, Utc};
use wormation_db::{PgPool, Uuid, api_tokens};

use crate::{AuthError, Principal, Result, token_hash};

pub const PREFIX: &str = "wmt_";
const LEGACY_PREFIX: &str = "rmt_";

pub fn has_api_token_prefix(token: &str) -> bool {
    token_payload(token).is_some()
}

fn token_payload(token: &str) -> Option<&str> {
    token
        .strip_prefix(PREFIX)
        .or_else(|| token.strip_prefix(LEGACY_PREFIX))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Ord, PartialOrd)]
pub enum Scope {
    FlowsRead,
    FlowsWrite,
    FlowsPurge,
    RunsRead,
    RunsExecute,
    CredentialsRead,
    Admin,
    TablesRead,
    TablesWrite,
    TablesManage,
    DashboardsRead,
    DashboardsWrite,
    KvRead,
    KvWrite,
    EnvironmentVariablesWrite,
}

impl Scope {
    pub const ALL: [Self; 15] = [
        Self::FlowsRead,
        Self::FlowsWrite,
        Self::FlowsPurge,
        Self::RunsRead,
        Self::RunsExecute,
        Self::CredentialsRead,
        Self::Admin,
        Self::TablesRead,
        Self::TablesWrite,
        Self::TablesManage,
        Self::DashboardsRead,
        Self::DashboardsWrite,
        Self::KvRead,
        Self::KvWrite,
        Self::EnvironmentVariablesWrite,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::FlowsRead => "flows:read",
            Self::FlowsWrite => "flows:write",
            Self::FlowsPurge => "flows:purge",
            Self::RunsRead => "runs:read",
            Self::RunsExecute => "runs:execute",
            Self::CredentialsRead => "credentials:read",
            Self::Admin => "admin",
            Self::TablesRead => "tables:read",
            Self::TablesWrite => "tables:write",
            Self::TablesManage => "tables:manage",
            Self::DashboardsRead => "dashboards:read",
            Self::DashboardsWrite => "dashboards:write",
            Self::KvRead => "kv:read",
            Self::KvWrite => "kv:write",
            Self::EnvironmentVariablesWrite => "environment-variables:write",
        }
    }
}

impl FromStr for Scope {
    type Err = AuthError;

    fn from_str(name: &str) -> Result<Self> {
        Self::ALL
            .into_iter()
            .find(|scope| scope.as_str() == name)
            .ok_or_else(|| AuthError::InvalidScope(name.to_owned()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiToken {
    pub id: Uuid,
    pub scopes: BTreeSet<Scope>,
}

pub fn generate() -> String {
    generate_with_prefix(PREFIX)
}

pub const WORKFLOW_PREFIX: &str = "rme_";

pub fn generate_workflow_token() -> String {
    generate_with_prefix(WORKFLOW_PREFIX)
}

fn generate_with_prefix(prefix: &str) -> String {
    const BASE62: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let length = prefix.len() + 43;
    let mut token = String::with_capacity(length);
    token.push_str(prefix);
    while token.len() < length {
        for random in rand::random::<[u8; 32]>() {
            // Reject the last eight values so every character is equiprobable.
            if random < 248 {
                token.push(char::from(BASE62[usize::from(random) % BASE62.len()]));
                if token.len() == length {
                    break;
                }
            }
        }
    }
    token
}

pub async fn issue(
    pool: &PgPool,
    caller: &Principal,
    name: &str,
    service: bool,
    scopes: BTreeSet<Scope>,
    expires: Option<DateTime<Utc>>,
) -> Result<(String, api_tokens::Metadata)> {
    let name = name.trim();
    if name.is_empty()
        || name.chars().count() > 120
        || scopes.is_empty()
        || expires.is_some_and(|time| time <= Utc::now())
    {
        return Err(AuthError::InvalidApiToken);
    }
    // API tokens cannot mint other tokens; a user must be signed in.
    let issuer = caller.session_user().ok_or(AuthError::TokenPermission)?;
    if service && !caller.allows(Scope::Admin) || scopes.iter().any(|scope| !caller.allows(*scope))
    {
        return Err(AuthError::TokenPermission);
    }
    let token = generate();
    let scopes: Vec<String> = scopes
        .into_iter()
        .map(|scope| scope.as_str().into())
        .collect();
    let record = api_tokens::issue(
        pool,
        api_tokens::Issue {
            tenant: caller.tenant_id,
            user: (!service).then_some(issuer),
            name,
            token_hash: &token_hash(&token),
            scopes: &scopes,
            expires_at: expires,
        },
    )
    .await?
    .ok_or(AuthError::TokenPermission)?;
    Ok((token, record))
}

pub async fn authenticate(pool: &PgPool, token: &str) -> Result<Option<Principal>> {
    Ok(authenticate_for(pool, token, None)
        .await?
        .map(|access| access.principal))
}

pub struct Access {
    pub principal: Principal,
    pub tools: Option<Vec<String>>,
    pub tenant_name: String,
}

pub async fn authenticate_for(
    pool: &PgPool,
    token: &str,
    resource: Option<&str>,
) -> Result<Option<Access>> {
    let Some(value) = token_payload(token) else {
        return Ok(None);
    };
    if value.len() != 43 || !value.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        return Ok(None);
    }
    access(pool, &token_hash(token), resource).await
}

pub(crate) async fn authenticate_hash(
    pool: &PgPool,
    hash: &[u8],
    resource: Option<&str>,
) -> Result<Option<Principal>> {
    Ok(access(pool, hash, resource)
        .await?
        .map(|access| access.principal))
}

async fn access(pool: &PgPool, hash: &[u8], resource: Option<&str>) -> Result<Option<Access>> {
    let Some(token) = api_tokens::authenticate(pool, hash, resource).await? else {
        return Ok(None);
    };
    Ok(Some(Access {
        tools: token.mcp_tools,
        tenant_name: token.tenant_name,
        principal: Principal {
            user_id: token.user_id,
            tenant_id: token.tenant_id,
            email: token.email,
            display_name: token.display_name,
            role: token.role.parse().unwrap_or(crate::Role::Viewer),
            super_admin: false,
            api_token: Some(ApiToken {
                id: token.id,
                scopes: token
                    .scopes
                    .iter()
                    .map(|scope| scope.parse())
                    .collect::<Result<_>>()?,
            }),
        },
    }))
}
