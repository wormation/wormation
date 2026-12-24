use tonic::Status;
use wormation_app::webhook_endpoints::{
    self as webhooks, Access, Authentication, Endpoint, Page, Protection, Query, Reason, Source,
};
use wormation_auth::{Principal, Scope};
use wormation_db::Uuid;

use super::{app_err, parse_id, pb};
use crate::AppState;

#[cfg(test)]
mod tests;

pub async fn list(
    state: &AppState,
    principal: &Principal,
    input: pb::ListWebhookEndpointsRequest,
) -> Result<pb::ListWebhookEndpointsResponse, Status> {
    let protection = match pb::WebhookProtection::try_from(input.protection) {
        Ok(pb::WebhookProtection::Unspecified) => None,
        Ok(pb::WebhookProtection::Open) => Some(Protection::Open),
        Ok(pb::WebhookProtection::Protected) => Some(Protection::Protected),
        Ok(pb::WebhookProtection::Unavailable) => Some(Protection::Unavailable),
        Err(_) => return Err(Status::invalid_argument("invalid webhook protection")),
    };
    let query = Query {
        cursor: (!input.cursor.is_empty()).then_some(input.cursor),
        limit: (input.limit > 0).then_some(input.limit),
        search: input.search,
        protection,
        flow: (!input.flow_id.is_empty())
            .then(|| parse_id(&input.flow_id))
            .transpose()?,
    };
    let tenant = principal.tenant_id;
    let signing_key = |path: &str| state.github_signing_keys.contains(tenant, path);
    let page = webhooks::list(
        &state.pool,
        tenant,
        access(state, principal, &signing_key),
        query,
    )
    .await
    .map_err(app_err)?;
    let Page {
        endpoints,
        next_cursor,
        open_count,
    } = page;
    Ok(pb::ListWebhookEndpointsResponse {
        endpoints: endpoints.into_iter().map(endpoint).collect(),
        next_cursor: next_cursor.unwrap_or_default(),
        open_count,
    })
}

pub async fn for_flow(
    state: &AppState,
    principal: &Principal,
    flow: Uuid,
) -> Result<Vec<pb::WebhookEndpoint>, Status> {
    let tenant = principal.tenant_id;
    let signing_key = |path: &str| state.github_signing_keys.contains(tenant, path);
    let endpoints = webhooks::for_flow(
        &state.pool,
        tenant,
        access(state, principal, &signing_key),
        flow,
    )
    .await
    .map_err(app_err)?;
    Ok(endpoints.into_iter().map(endpoint).collect())
}

fn access<'a>(
    state: &'a AppState,
    principal: &Principal,
    signing_key: &'a (dyn Fn(&str) -> bool + Sync),
) -> Access<'a> {
    Access {
        public_url: state.public_url.as_ref(),
        signing_key,
        credentials: principal.allows(Scope::CredentialsRead),
    }
}

fn endpoint(row: Endpoint) -> pb::WebhookEndpoint {
    let (credential_id, credential_name) = row
        .credential
        .map(|credential| (credential.id.to_string(), credential.name))
        .unwrap_or_default();
    pb::WebhookEndpoint {
        flow_id: row.flow_id.to_string(),
        flow_name: row.flow_name,
        node_id: row.node_id,
        node_name: row.node_name,
        source: match row.source {
            Source::Webhook => pb::WebhookSource::Webhook,
            Source::GithubIssues => pb::WebhookSource::GithubIssues,
            Source::Legacy => pb::WebhookSource::Legacy,
        } as i32,
        url: row.url,
        methods: row.methods.into_iter().map(str::to_owned).collect(),
        protection: match row.protection {
            Protection::Open => pb::WebhookProtection::Open,
            Protection::Protected => pb::WebhookProtection::Protected,
            Protection::Unavailable => pb::WebhookProtection::Unavailable,
        } as i32,
        authentication: match row.authentication {
            Authentication::None => pb::WebhookAuthentication::None,
            Authentication::Bearer => pb::WebhookAuthentication::Bearer,
            Authentication::Basic => pb::WebhookAuthentication::Basic,
            Authentication::Header => pb::WebhookAuthentication::Header,
            Authentication::GithubSignature => pb::WebhookAuthentication::GithubSignature,
            Authentication::Legacy => pb::WebhookAuthentication::Legacy,
            Authentication::Unknown => pb::WebhookAuthentication::Unspecified,
        } as i32,
        reason: match row.reason {
            None => pb::WebhookProtectionReason::Unspecified,
            Some(Reason::CredentialMissing) => pb::WebhookProtectionReason::CredentialMissing,
            Some(Reason::CredentialUnusable) => pb::WebhookProtectionReason::CredentialUnusable,
            Some(Reason::SigningKeyMissing) => pb::WebhookProtectionReason::SigningKeyMissing,
            Some(Reason::InvalidConfiguration) => pb::WebhookProtectionReason::InvalidConfiguration,
            Some(Reason::SecretCheckFailed) => pb::WebhookProtectionReason::SecretCheckFailed,
        } as i32,
        secret_manager: row.secret_manager,
        requests_per_minute: row.requests_per_minute.unwrap_or_default(),
        credential_id,
        credential_name,
        allowed_ips: row.allowed_ips,
    }
}
