use tonic::{Request, Response, Status};
use wormation_app::dashboards::{self, DashboardAppError, PanelPermissions, PanelQueryOutcome};
use wormation_auth::{Role, Scope};
use wormation_dashboards::{DashboardDefinition, DashboardPanel, TimeRange};

use super::{parse_id, pb};
use crate::{AppState, auth};

pub struct DashboardApi(pub AppState);

fn map_err(error: DashboardAppError) -> Status {
    match error {
        DashboardAppError::Invalid(m) => Status::invalid_argument(m),
        DashboardAppError::NotFound(m) => Status::not_found(m),
        DashboardAppError::Conflict(m) => Status::failed_precondition(m),
        DashboardAppError::Limit(m) => Status::resource_exhausted(m),
        DashboardAppError::Permission(m) => Status::permission_denied(m),
        DashboardAppError::Database(e) => super::db_err(e),
    }
}

fn panel_perms(caller: &auth::Principal) -> PanelPermissions {
    PanelPermissions {
        kv_read: caller.allows(Scope::KvRead),
        tables_read: caller.allows(Scope::TablesRead),
        database_read: caller.role >= Role::Operator && caller.allows(Scope::RunsRead),
        database_preview: caller.allows(Scope::DashboardsWrite)
            && caller.allows(Scope::CredentialsRead),
    }
}

fn record_to_proto(
    record: wormation_db::dashboards::Record,
    redacted: bool,
    kv_panels_redacted: bool,
) -> Result<pb::DashboardRecord, Status> {
    let definition_json = serde_json::to_string(&record.definition.0)
        .map_err(|_| Status::internal("could not encode dashboard definition"))?;
    Ok(pb::DashboardRecord {
        id: record.id.to_string(),
        name: record.name,
        description: record.description,
        revision: record.revision,
        definition_json,
        created_at: record.created_at.to_rfc3339(),
        updated_at: record.updated_at.to_rfc3339(),
        database_panels_redacted: redacted,
        kv_panels_redacted,
    })
}

fn outcome_to_proto(outcome: PanelQueryOutcome) -> Result<pb::PanelQueryOutcome, Status> {
    match outcome {
        PanelQueryOutcome::Ready(result) => Ok(pb::PanelQueryOutcome {
            status: pb::PanelQueryStatus::Ready as i32,
            result_json: serde_json::to_string(&result)
                .map_err(|_| Status::internal("could not encode query result"))?,
            query_id: result.query_id.map(|id| id.to_string()).unwrap_or_default(),
            error_kind: String::new(),
            error_message: String::new(),
        }),
        PanelQueryOutcome::Pending { query_id } => Ok(pb::PanelQueryOutcome {
            status: pb::PanelQueryStatus::Pending as i32,
            result_json: String::new(),
            query_id: query_id.to_string(),
            error_kind: String::new(),
            error_message: String::new(),
        }),
        PanelQueryOutcome::Failed { kind, message } => {
            let error_kind = serde_json::to_value(kind)
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_else(|| "unavailable".into());
            Ok(pb::PanelQueryOutcome {
                status: pb::PanelQueryStatus::Failed as i32,
                result_json: String::new(),
                query_id: String::new(),
                error_kind,
                error_message: message,
            })
        }
    }
}

fn parse_range(raw: &str) -> Result<Option<TimeRange>, Status> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    serde_json::from_str::<TimeRange>(raw)
        .map(Some)
        .map_err(|e| Status::invalid_argument(format!("invalid time range: {e}")))
}

#[tonic::async_trait]
impl pb::dashboard_service_server::DashboardService for DashboardApi {
    async fn list_dashboards(
        &self,
        req: Request<pb::ListDashboardsRequest>,
    ) -> Result<Response<pb::ListDashboardsResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let search = req.get_ref().search.as_str();
        let rows = dashboards::list(&self.0.pool, tenant, Some(search))
            .await
            .map_err(map_err)?;
        Ok(Response::new(pb::ListDashboardsResponse {
            dashboards: rows
                .into_iter()
                .map(|r| pb::DashboardSummary {
                    id: r.id.to_string(),
                    name: r.name,
                    description: r.description,
                    revision: r.revision,
                    panel_count: r.panel_count,
                    created_at: r.created_at.to_rfc3339(),
                    updated_at: r.updated_at.to_rfc3339(),
                })
                .collect(),
        }))
    }

    async fn get_dashboard(
        &self,
        req: Request<pb::GetDashboardRequest>,
    ) -> Result<Response<pb::GetDashboardResponse>, Status> {
        let caller = auth::principal(&req)?;
        let id = parse_id(&req.get_ref().id)?;
        let mut record = dashboards::get(&self.0.pool, caller.tenant_id, id)
            .await
            .map_err(map_err)?;
        let can_db = caller.role >= Role::Operator && caller.allows(Scope::RunsRead);
        let has_db = record.definition.0.has_database_panels();
        let redacted = has_db && !can_db;
        let kv = caller.allows(Scope::KvRead);
        let kv_redacted = !kv && record.definition.0.has_kv_panels();
        dashboards::redact_for_viewer(&mut record, can_db, kv);
        Ok(Response::new(pb::GetDashboardResponse {
            dashboard: Some(record_to_proto(record, redacted, kv_redacted)?),
        }))
    }

    async fn save_dashboard(
        &self,
        req: Request<pb::SaveDashboardRequest>,
    ) -> Result<Response<pb::SaveDashboardResponse>, Status> {
        let caller = auth::principal(&req)?;
        let input = req.get_ref();
        let id = if input.id.trim().is_empty() {
            None
        } else {
            Some(parse_id(&input.id)?)
        };
        let definition: DashboardDefinition = serde_json::from_str(&input.definition_json)
            .map_err(|e| Status::invalid_argument(format!("invalid dashboard definition: {e}")))?;
        let record = dashboards::save(
            &self.0.pool,
            caller.tenant_id,
            caller.user_id,
            id,
            input.expected_revision,
            &input.name,
            &input.description,
            &definition,
            caller.allows(Scope::CredentialsRead),
            caller.allows(Scope::KvRead),
        )
        .await
        .map_err(map_err)?;
        super::audit(
            &self.0.pool,
            caller,
            if id.is_some() {
                "dashboard.updated"
            } else {
                "dashboard.created"
            },
            Some(record.id),
        )
        .await;
        Ok(Response::new(pb::SaveDashboardResponse {
            dashboard: Some(record_to_proto(record, false, false)?),
        }))
    }

    async fn duplicate_dashboard(
        &self,
        req: Request<pb::DuplicateDashboardRequest>,
    ) -> Result<Response<pb::DuplicateDashboardResponse>, Status> {
        let caller = auth::principal(&req)?;
        let input = req.get_ref();
        let source_id = parse_id(&input.source_id)?;
        let record = dashboards::duplicate(
            &self.0.pool,
            caller.tenant_id,
            caller.user_id,
            source_id,
            Some(&input.name),
            caller.allows(Scope::CredentialsRead),
            caller.allows(Scope::KvRead),
        )
        .await
        .map_err(map_err)?;
        super::audit(
            &self.0.pool,
            caller,
            "dashboard.duplicated",
            Some(record.id),
        )
        .await;
        Ok(Response::new(pb::DuplicateDashboardResponse {
            dashboard: Some(record_to_proto(record, false, false)?),
        }))
    }

    async fn delete_dashboard(
        &self,
        req: Request<pb::DeleteDashboardRequest>,
    ) -> Result<Response<pb::DeleteDashboardResponse>, Status> {
        let caller = auth::principal(&req)?;
        let id = parse_id(&req.get_ref().id)?;
        let deleted = dashboards::delete(&self.0.pool, caller.tenant_id, id)
            .await
            .map_err(map_err)?;
        if deleted {
            super::audit(&self.0.pool, caller, "dashboard.deleted", Some(id)).await;
        }
        Ok(Response::new(pb::DeleteDashboardResponse { deleted }))
    }

    async fn query_panel(
        &self,
        req: Request<pb::QueryPanelRequest>,
    ) -> Result<Response<pb::QueryPanelResponse>, Status> {
        let caller = auth::principal(&req)?;
        let input = req.get_ref();
        let dashboard_id = parse_id(&input.dashboard_id)?;
        let panel_id = parse_id(&input.panel_id)?;
        let range = parse_range(&input.range_json)?;
        let outcome = dashboards::query_saved_panel(
            &self.0.pool,
            caller.tenant_id,
            dashboard_id,
            panel_id,
            (input.expected_revision > 0).then_some(input.expected_revision),
            range.as_ref(),
            input.page as usize,
            input.bypass_cache,
            &panel_perms(caller),
        )
        .await
        .map_err(map_err)?;
        Ok(Response::new(pb::QueryPanelResponse {
            outcome: Some(outcome_to_proto(outcome)?),
        }))
    }

    async fn query_kv_panels(
        &self,
        req: Request<pb::QueryKvPanelsRequest>,
    ) -> Result<Response<pb::QueryKvPanelsResponse>, Status> {
        let caller = auth::principal(&req)?;
        let input = req.get_ref();
        let ids = input
            .panel_ids
            .iter()
            .map(|s| parse_id(s))
            .collect::<Result<Vec<_>, _>>()?;
        let results = dashboards::query_kv_panels(
            &self.0.pool,
            caller.tenant_id,
            parse_id(&input.dashboard_id)?,
            input.expected_revision,
            &ids,
            &panel_perms(caller),
        )
        .await
        .map_err(map_err)?;
        Ok(Response::new(pb::QueryKvPanelsResponse {
            outcomes: results
                .into_iter()
                .map(outcome_to_proto)
                .collect::<Result<_, _>>()?,
        }))
    }

    async fn preview_panel(
        &self,
        req: Request<pb::PreviewPanelRequest>,
    ) -> Result<Response<pb::PreviewPanelResponse>, Status> {
        let caller = auth::principal(&req)?;
        let input = req.get_ref();
        let panel: DashboardPanel = serde_json::from_str(&input.panel_json)
            .map_err(|e| Status::invalid_argument(format!("invalid panel definition: {e}")))?;
        let range = parse_range(&input.range_json)?;
        let outcome = dashboards::preview_panel(
            &self.0.pool,
            caller.tenant_id,
            Some(&input.dashboard_time_zone),
            &panel,
            range.as_ref(),
            input.page as usize,
            input.bypass_cache,
            &panel_perms(caller),
        )
        .await
        .map_err(map_err)?;
        Ok(Response::new(pb::PreviewPanelResponse {
            outcome: Some(outcome_to_proto(outcome)?),
        }))
    }

    async fn get_dashboard_query_result(
        &self,
        req: Request<pb::GetDashboardQueryResultRequest>,
    ) -> Result<Response<pb::GetDashboardQueryResultResponse>, Status> {
        let caller = auth::principal(&req)?;
        let query_id = parse_id(&req.get_ref().query_id)?;
        let outcome = dashboards::get_query_result(
            &self.0.pool,
            caller.tenant_id,
            query_id,
            &panel_perms(caller),
        )
        .await
        .map_err(map_err)?;
        Ok(Response::new(pb::GetDashboardQueryResultResponse {
            outcome: Some(outcome_to_proto(outcome)?),
        }))
    }

    async fn list_credential_dashboards(
        &self,
        req: Request<pb::ListCredentialDashboardsRequest>,
    ) -> Result<Response<pb::ListCredentialDashboardsResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let credential_id = parse_id(&req.get_ref().credential_id)?;
        let refs =
            wormation_db::dashboards::credential_references(&self.0.pool, tenant, credential_id)
                .await
                .map_err(super::db_err)?;
        Ok(Response::new(pb::ListCredentialDashboardsResponse {
            dashboards: refs
                .into_iter()
                .map(|r| pb::CredentialDashboardRef {
                    id: r.id.to_string(),
                    name: r.name,
                })
                .collect(),
        }))
    }
}
