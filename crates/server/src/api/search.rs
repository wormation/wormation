use tonic::{Request, Response, Status};
use wormation_app::search::{self, Error, Kind};
use wormation_auth::Scope;

use super::{parse_id, pb};
use crate::{AppState, auth};

pub struct SearchApi(pub AppState);

fn kind(value: pb::SearchKind) -> Option<Kind> {
    Some(match value {
        pb::SearchKind::Unspecified => return None,
        pb::SearchKind::Flow => Kind::Flow,
        pb::SearchKind::Folder => Kind::Folder,
        pb::SearchKind::Package => Kind::Package,
        pb::SearchKind::PackageDraft => Kind::PackageDraft,
        pb::SearchKind::Table => Kind::Table,
        pb::SearchKind::Dashboard => Kind::Dashboard,
        pb::SearchKind::Credential => Kind::Credential,
        pb::SearchKind::Execution => Kind::Execution,
    })
}

fn group(value: search::Group) -> pb::SearchResultGroup {
    let kind = match value.kind {
        Kind::Flow => pb::SearchKind::Flow,
        Kind::Folder => pb::SearchKind::Folder,
        Kind::Package => pb::SearchKind::Package,
        Kind::PackageDraft => pb::SearchKind::PackageDraft,
        Kind::Table => pb::SearchKind::Table,
        Kind::Dashboard => pb::SearchKind::Dashboard,
        Kind::Credential => pb::SearchKind::Credential,
        Kind::Execution => pb::SearchKind::Execution,
    };
    pb::SearchResultGroup {
        kind: kind as i32,
        has_more: value.has_more,
        results: value
            .results
            .into_iter()
            .map(|hit| pb::SearchResult {
                id: hit.id,
                name: hit.name,
                folder_path: hit.folder_path,
                credential_type: hit.credential_type.unwrap_or_default(),
                flow_id: hit.flow_id.map(|id| id.to_string()).unwrap_or_default(),
                execution_status: hit.execution_status.unwrap_or_default(),
                execution_created_at: hit
                    .execution_created_at
                    .map(|date| date.to_rfc3339())
                    .unwrap_or_default(),
            })
            .collect(),
    }
}

#[tonic::async_trait]
impl pb::search_service_server::SearchService for SearchApi {
    async fn search_tenant(
        &self,
        req: Request<pb::SearchTenantRequest>,
    ) -> Result<Response<pb::SearchTenantResponse>, Status> {
        let principal = auth::principal(&req)?;
        let input = req.get_ref();
        if (principal.session_user().is_some() || !input.expected_tenant_id.is_empty())
            && parse_id(&input.expected_tenant_id)? != principal.tenant_id
        {
            return Err(Status::failed_precondition(
                "The active tenant changed. Refresh to continue.",
            ));
        }
        let selected = kind(
            pb::SearchKind::try_from(input.kind)
                .map_err(|_| Status::invalid_argument("unknown search kind"))?,
        );
        let allowed: Vec<_> = principal.search_kinds().collect();
        let groups = search::find(
            &self.0.pool,
            principal.tenant_id,
            &allowed,
            principal.allows(Scope::FlowsWrite),
            &input.query,
            selected,
        )
        .await
        .map_err(|error| {
            let message = error.to_string();
            match error {
                Error::InvalidQuery => Status::invalid_argument(message),
                Error::Forbidden => Status::permission_denied(message),
                Error::Timeout => Status::deadline_exceeded(message),
                Error::Database => Status::unavailable(message),
            }
        })?;
        Ok(Response::new(pb::SearchTenantResponse {
            groups: groups.into_iter().map(group).collect(),
        }))
    }
}
