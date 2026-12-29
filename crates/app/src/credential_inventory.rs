use std::collections::HashMap;

use wormation_credentials::Address;
use wormation_db::{PgPool, Uuid, credentials};

use crate::{Error, Result};

#[derive(serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SecretStorage {
    Local,
    External,
    Mixed,
    None,
}

impl SecretStorage {
    pub fn from_sources(local: bool, external: bool) -> Self {
        match (local, external) {
            (true, false) => Self::Local,
            (false, true) => Self::External,
            (true, true) => Self::Mixed,
            (false, false) => Self::None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OAuthStatus {
    NotAuthorized,
    Authorized,
    AuthorizedNoRefresh,
}

impl OAuthStatus {
    pub fn from_tokens(
        authorization_code: bool,
        has_access: bool,
        has_refresh: bool,
    ) -> Option<Self> {
        if !authorization_code {
            return None;
        }
        Some(match (has_access, has_refresh) {
            (false, _) => Self::NotAuthorized,
            (true, true) => Self::Authorized,
            (true, false) => Self::AuthorizedNoRefresh,
        })
    }
}

pub async fn flow_counts(
    pool: &PgPool,
    tenant: Uuid,
    include_usage: bool,
    ids: impl Iterator<Item = Uuid>,
) -> Result<Option<HashMap<Uuid, i64>>> {
    if !include_usage {
        return Ok(None);
    }
    let ids: Vec<_> = ids.collect();
    Ok(Some(credentials::flow_counts(pool, tenant, &ids).await?))
}

pub struct FlowPage {
    pub flows: Vec<credentials::FlowReference>,
    pub flow_count: u64,
    pub next_offset: Option<u32>,
}

pub async fn list_flows(
    pool: &PgPool,
    tenant: Uuid,
    credential: Uuid,
    offset: u32,
    limit: Option<u32>,
) -> Result<FlowPage> {
    let limit = limit.unwrap_or(50).clamp(1, 100);
    let address = Address { tenant, credential };
    let (count, flows) = credentials::flow_page(pool, address, offset.into(), limit.into())
        .await?
        .ok_or(Error::NotFound("credential"))?;
    let next_offset = offset
        .checked_add(limit)
        .filter(|next| i64::from(*next) < count);
    Ok(FlowPage {
        flows: flows.0,
        flow_count: count as u64,
        next_offset,
    })
}
