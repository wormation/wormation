use std::collections::{BTreeMap, BTreeSet};

use sqlx::types::Json;
use tonic::{Request, Response, Status};
use wormation_app::workflow_variables as state;
use wormation_app::{bundles, environments, flows, git, history, version_diff};
use wormation_auth::Scope;
use wormation_credentials::Address;
use wormation_db::{credentials, environments as variable_store, git_sync, versions};

use super::{
    app_err,
    convert::flow_to_pb,
    db_err, parse_id,
    pb::{self, version_service_server::VersionService},
};
use crate::{AppState, auth};

pub struct VersionApi(pub AppState);

fn require_skill_read(allowed: bool, rows: &[versions::Portable]) -> Result<(), Status> {
    if !allowed
        && rows
            .iter()
            .flat_map(|row| &row.definition.nodes)
            .any(|node| node.kind == "ai.agent" && !node.config["skills"].is_null())
    {
        return Err(Status::permission_denied(
            "exporting skills requires flow read access",
        ));
    }
    Ok(())
}

fn state_owner<T>(
    req: &Request<T>,
    scope: Option<&pb::WorkflowVariableScope>,
    access: Scope,
) -> Result<wormation_db::workflow_variables::Owner, Status> {
    let caller = auth::require_scope(req, access)?;
    let scope = scope.ok_or_else(|| Status::invalid_argument("choose a scope"))?;
    state::owner(
        caller.tenant_id,
        scope.flow_id.as_deref().map(parse_id).transpose()?,
        scope.live,
        caller.allows(Scope::Admin),
    )
    .map_err(app_err)
}

fn policy_pb(policy: history::Policy) -> pb::RetentionPolicy {
    pb::RetentionPolicy {
        name: policy.name,
        revision: policy.revision,
        legacy: policy.legacy,
        legacy_days: policy.legacy_days,
        legacy_count: policy.legacy_count,
        defaults: policy.defaults.into_iter().collect(),
        overrides: policy.overrides.into_iter().collect(),
        effective: policy.effective.into_iter().collect(),
        snapshots: policy.snapshots,
        measured: policy.measured,
        bytes: policy.bytes,
        more: policy.more,
        usage: policy
            .usage
            .into_iter()
            .map(|u| pb::RetentionUsage {
                flow_id: u.flow_id.to_string(),
                name: u.name,
                snapshots: u.snapshots,
                measured: u.measured,
                bytes: u.bytes,
                flow_mb: u.flow_mb,
            })
            .collect(),
    }
}

fn field(change: version_diff::Field) -> pb::VersionFieldChange {
    pb::VersionFieldChange {
        field: change.name,
        before_json: change.before,
        after_json: change.after,
    }
}

fn edge(edge: wormation_engine::Edge) -> pb::FlowEdge {
    pb::FlowEdge {
        from: edge.from,
        from_port: edge.from_port,
        to: edge.to,
        to_port: edge.to_port,
    }
}

fn database(error: sqlx::Error) -> Status {
    db_err(error.into())
}

fn job_pb(job: git_sync::Job) -> pb::GitSyncJob {
    pb::GitSyncJob {
        id: job.id.to_string(),
        direction: job.direction,
        status: job.status,
        result: job.result.unwrap_or_default(),
    }
}

#[tonic::async_trait]
impl VersionService for VersionApi {
    async fn get_retention(
        &self,
        req: Request<pb::GetRetentionRequest>,
    ) -> Result<Response<pb::GetRetentionResponse>, Status> {
        let input = req.get_ref();
        let flow_id = input.flow_id.as_deref().map(parse_id).transpose()?;
        let principal = auth::require_scope(
            &req,
            if flow_id.is_some() {
                Scope::FlowsRead
            } else {
                Scope::Admin
            },
        )?;
        let policy = history::read(
            &self.0.pool,
            principal.tenant_id,
            history::Query {
                flow_id,
                offset: input.offset,
            },
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::GetRetentionResponse {
            policy: Some(policy_pb(policy)),
        }))
    }

    async fn update_retention(
        &self,
        req: Request<pb::UpdateRetentionRequest>,
    ) -> Result<Response<pb::UpdateRetentionResponse>, Status> {
        let flow_id = req.get_ref().flow_id.as_deref().map(parse_id).transpose()?;
        let principal = auth::require_scope(
            &req,
            if flow_id.is_some() {
                Scope::FlowsWrite
            } else {
                Scope::Admin
            },
        )?
        .clone();
        let input = req.into_inner();
        let policy = history::update(
            &self.0.pool,
            principal.tenant_id,
            principal.user_id,
            history::Update {
                flow_id,
                revision: input.revision,
                changes: input.changes.into_iter().collect(),
                adopt: input.adopt,
            },
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::UpdateRetentionResponse {
            policy: Some(policy_pb(policy)),
        }))
    }

    async fn preview_revision_cleanup(
        &self,
        req: Request<pb::PreviewRevisionCleanupRequest>,
    ) -> Result<Response<pb::PreviewRevisionCleanupResponse>, Status> {
        let tenant = auth::require_scope(&req, Scope::FlowsRead)?.tenant_id;
        let input = req.into_inner();
        let preview = history::preview_cleanup(
            &self.0.pool,
            tenant,
            history::PreviewCleanup {
                flow_id: parse_id(&input.flow_id)?,
                pins_after: input.pins_after,
            },
        )
        .await
        .map_err(app_err)?;
        let review = preview.review;
        Ok(Response::new(pb::PreviewRevisionCleanupResponse {
            review: Some(pb::RevisionCleanupReview {
                flow_id: review.flow_id.to_string(),
                draft_version: review.draft_version,
                published_version: review.published_version,
                versions: review.versions,
            }),
            name: preview.name,
            pinned_versions: preview.pinned_versions,
            next_pins_after: preview.next_pins_after,
            more: preview.more,
        }))
    }

    async fn clean_up_revisions(
        &self,
        req: Request<pb::CleanUpRevisionsRequest>,
    ) -> Result<Response<pb::CleanUpRevisionsResponse>, Status> {
        let principal = auth::require_scope(&req, Scope::FlowsWrite)?.clone();
        let input = req.into_inner();
        let review = input
            .review
            .ok_or_else(|| Status::invalid_argument("Preview cleanup first"))?;
        let deleted = history::clean_up_revisions(
            &self.0.pool,
            principal.tenant_id,
            principal.user_id,
            history::CleanUpRevisions {
                review: history::CleanupReview {
                    flow_id: parse_id(&review.flow_id)?,
                    draft_version: review.draft_version,
                    published_version: review.published_version,
                    versions: review.versions,
                },
                confirm: input.confirm,
                ignore_retention: input.ignore_retention,
            },
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::CleanUpRevisionsResponse { deleted }))
    }

    async fn list_versions(
        &self,
        req: Request<pb::ListVersionsRequest>,
    ) -> Result<Response<pb::ListVersionsResponse>, Status> {
        let principal = auth::principal(&req)?.clone();
        let tenant = principal.tenant_id;
        let input = req.into_inner();
        let id = parse_id(&input.flow_id)?;
        if !principal.allows(Scope::FlowsWrite)
            && wormation_db::packages::membership(&self.0.pool, tenant, id)
                .await
                .map_err(db_err)?
                .is_some()
        {
            return Err(Status::permission_denied(
                "package member inspection requires flow write access",
            ));
        }
        flows::get(&self.0.pool, tenant, id)
            .await
            .map_err(app_err)?;
        let limit = if input.limit == 0 {
            20
        } else {
            input.limit.min(50)
        } as usize;
        let mut rows = versions::history(
            &self.0.pool,
            tenant,
            id,
            (input.before > 0).then_some(input.before),
            limit as i64 + 1,
        )
        .await
        .map_err(db_err)?;
        let more = rows.len() > limit;
        rows.truncate(limit);
        let next_before = if more {
            rows.last().map_or(0, |row| row.version)
        } else {
            0
        };
        Ok(Response::new(pb::ListVersionsResponse {
            next_before,
            versions: rows
                .into_iter()
                .map(|row| pb::VersionEntry {
                    version: row.version,
                    name: row.name,
                    author_id: row.author_id.map(|id| id.to_string()).unwrap_or_default(),
                    message: row.message,
                    created_at: row.created_at.to_rfc3339(),
                })
                .collect(),
        }))
    }

    async fn compare_versions(
        &self,
        req: Request<pb::CompareVersionsRequest>,
    ) -> Result<Response<pb::CompareVersionsResponse>, Status> {
        let principal = auth::principal(&req)?;
        let tenant = principal.tenant_id;
        let include_pins = principal.allows(Scope::RunsRead);
        let can_inspect_package = principal.allows(Scope::FlowsWrite);
        let publisher = can_inspect_package && principal.allows(wormation_auth::publish_scope());
        let input = req.into_inner();
        let flow = parse_id(&input.flow_id)?;
        if !can_inspect_package
            && wormation_db::packages::membership(&self.0.pool, tenant, flow)
                .await
                .map_err(db_err)?
                .is_some()
        {
            return Err(Status::permission_denied(
                "package member inspection requires flow write access",
            ));
        }
        if input.from_version < 0 || input.to_version <= 0 {
            return Err(Status::invalid_argument("invalid flow version"));
        }
        let pool = &self.0.pool;
        let before = if input.from_version == 0 {
            None
        } else {
            Some(
                versions::get(pool, tenant, flow, input.from_version)
                    .await
                    .map_err(db_err)?
                    .ok_or_else(|| Status::not_found("base version not found"))?,
            )
        };
        let after = versions::get(pool, tenant, flow, input.to_version)
            .await
            .map_err(db_err)?
            .ok_or_else(|| Status::not_found("version not found"))?;
        let (from_timezone, to_timezone, schedules) = if input.publication_review {
            let from = before
                .as_ref()
                .map(|version| version.published_timezone.as_deref().unwrap_or("UTC"))
                .unwrap_or_default();
            let zone = after
                .settings
                .draft_timezone(pool, tenant)
                .await
                .map_err(db_err)?;
            let schedules =
                version_diff::schedules(after.definition.nodes.iter(), zone, chrono::Utc::now())
                    .map_err(app_err)?
                    .into_iter()
                    .map(|schedule| pb::SchedulePreview {
                        node_id: schedule.node_id,
                        timezone: schedule.timezone,
                        next_at: schedule.next_at.unwrap_or_default(),
                    })
                    .collect();
            (from.to_owned(), zone.name().to_owned(), schedules)
        } else {
            // A tenant-only republication can have identical graph and settings.
            // Compare actual snapshots in history, independent of today's tenant.
            (
                before
                    .as_ref()
                    .and_then(|v| v.published_timezone.clone())
                    .unwrap_or_default(),
                after.published_timezone.clone().unwrap_or_default(),
                Vec::new(),
            )
        };
        let diff = version_diff::compare(before.as_ref(), &after, include_pins);
        Ok(Response::new(pb::CompareVersionsResponse {
            pending_approvals: if input.publication_review && publisher {
                wormation_db::approvals::pending_count(pool, tenant, flow)
                    .await
                    .ok()
            } else {
                None
            },
            from_timezone,
            to_timezone,
            schedules,
            added_nodes: diff.added_nodes,
            removed_nodes: diff.removed_nodes,
            changed_nodes: diff
                .changed_nodes
                .into_iter()
                .map(|(node_id, fields)| pb::NodeVersionChanges {
                    node_id,
                    fields: fields.into_iter().map(field).collect(),
                })
                .collect(),
            added_edges: diff.added_edges.into_iter().map(edge).collect(),
            removed_edges: diff.removed_edges.into_iter().map(edge).collect(),
            fields: diff.fields.into_iter().map(field).collect(),
            edge_order_changed: diff.edge_order_changed,
            node_order_changed: diff.node_order_changed,
        }))
    }

    async fn restore_version(
        &self,
        req: Request<pb::RestoreVersionRequest>,
    ) -> Result<Response<pb::RestoreVersionResponse>, Status> {
        let principal = auth::principal(&req)?.clone();
        let input = req.into_inner();
        if input.expected_draft_version <= 0 {
            return Err(Status::invalid_argument("expected draft version required"));
        }
        let id = parse_id(&input.flow_id)?;
        let tenant = principal.tenant_id;
        let pool = &self.0.pool;
        let row = versions::get(pool, tenant, id, input.version)
            .await
            .map_err(db_err)?
            .ok_or_else(|| Status::not_found("version not found"))?;
        let registry = self.0.tenant_nodes(tenant, None).await?;
        let registry = registry.with_credential_access(principal.allows(Scope::CredentialsRead));
        let flow = flows::save_version(
            pool,
            &registry,
            tenant,
            flows::Save {
                id: Some(id),
                name: &row.entry.name,
                enabled: false,
                definition: &row.definition.0,
                settings: Some(&row.settings.0),
                expected_updated_at: None,
            },
            versions::Edit {
                actor: principal.user_id,
                table_authority: principal.internal_table_authority(),
                message: &format!("Restore version {}", row.entry.version),
                expected_version: Some(input.expected_draft_version),
                ..Default::default()
            },
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::RestoreVersionResponse {
            flow: Some(flow_to_pb(flow)),
        }))
    }

    async fn publish_flow(
        &self,
        req: Request<pb::PublishFlowRequest>,
    ) -> Result<Response<pb::PublishFlowResponse>, Status> {
        let principal = auth::require_scope(&req, wormation_auth::publish_scope())?;
        let tenant = principal.tenant_id;
        let input = req.get_ref();
        let pool = &self.0.pool;
        let row = flows::get(pool, tenant, parse_id(&input.flow_id)?)
            .await
            .map_err(app_err)?;
        if row.draft_version != input.expected_draft_version
            || row.published_version.unwrap_or_default() != input.expected_published_version
        {
            return Err(Status::aborted(
                "flow changed; reload and review the diff before publishing",
            ));
        }
        let registry = self.0.tenant_nodes(tenant, None).await?;
        let registry = registry.with_credential_access(principal.allows(Scope::CredentialsRead));
        let flow = flows::publish_reviewed(
            pool,
            &registry,
            &row,
            principal.internal_table_authority(),
            input.expected_timezone.as_deref(),
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::PublishFlowResponse {
            flow: Some(flow_to_pb(flow)),
        }))
    }

    async fn set_flow_active(
        &self,
        req: Request<pb::SetFlowActiveRequest>,
    ) -> Result<Response<pb::SetFlowActiveResponse>, Status> {
        let principal = auth::principal(&req)?;
        let tenant = principal.tenant_id;
        let input = req.get_ref();
        let pool = &self.0.pool;
        let row = flows::get(pool, tenant, parse_id(&input.flow_id)?)
            .await
            .map_err(app_err)?;
        if row.published_version.unwrap_or_default() != input.expected_published_version {
            return Err(Status::aborted("publication changed; reload the flow"));
        }
        let registry = if input.enabled {
            self.0
                .tenant_nodes(tenant, None)
                .await?
                .with_credential_access(principal.allows(Scope::CredentialsRead))
        } else {
            self.0.registry.clone()
        };
        let flow = flows::set_active(
            pool,
            &registry,
            &row,
            principal.internal_table_authority(),
            input.enabled,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::SetFlowActiveResponse {
            flow: Some(flow_to_pb(flow)),
        }))
    }

    async fn list_environments(
        &self,
        req: Request<pb::ListEnvironmentsRequest>,
    ) -> Result<Response<pb::ListEnvironmentsResponse>, Status> {
        let caller = auth::principal(&req)?;
        let catalog =
            environments::catalog(&self.0.pool, caller.tenant_id, caller.environment_access())
                .await
                .map_err(app_err)?;
        let names = catalog.iter().map(|e| e.name.clone()).collect();
        let environments = catalog
            .into_iter()
            .map(|e| pb::EnvironmentInfo {
                name: e.name,
                registered: e.registered,
                protected: e.protected,
                can_write: e.can_write,
            })
            .collect();
        Ok(Response::new(pb::ListEnvironmentsResponse {
            names,
            environments,
        }))
    }

    async fn create_environment(
        &self,
        req: Request<pb::CreateEnvironmentRequest>,
    ) -> Result<Response<pb::CreateEnvironmentResponse>, Status> {
        let caller = auth::principal(&req)?;
        environments::create(
            &self.0.pool,
            caller.tenant_id,
            caller.user_id,
            &req.get_ref().name,
            req.get_ref().protected,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::CreateEnvironmentResponse {}))
    }

    async fn set_environment_protection(
        &self,
        req: Request<pb::SetEnvironmentProtectionRequest>,
    ) -> Result<Response<pb::SetEnvironmentProtectionResponse>, Status> {
        let caller = auth::principal(&req)?;
        let input = req.get_ref();
        let protected = input
            .protected
            .ok_or_else(|| Status::invalid_argument("protected required"))?;
        environments::set_protection(
            &self.0.pool,
            caller.tenant_id,
            caller.user_id,
            &input.name,
            protected,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::SetEnvironmentProtectionResponse {}))
    }

    async fn list_workflow_variables(
        &self,
        req: Request<pb::ListWorkflowVariablesRequest>,
    ) -> Result<Response<pb::ListWorkflowVariablesResponse>, Status> {
        let i = req.get_ref();
        let owner = state_owner(&req, i.scope.as_ref(), Scope::FlowsRead)?;
        let (rows, next) = state::list(&self.0.pool, owner, &i.search, &i.after, i.limit)
            .await
            .map_err(app_err)?;
        let entries = rows
            .into_iter()
            .map(|row| pb::WorkflowVariableMetadata {
                name: row.name,
                kind: row.kind,
                revision: row.revision.to_string(),
                writer: row.writer,
                bytes: row.bytes,
                updated_at: row.updated_at.to_rfc3339(),
            })
            .collect();
        Ok(Response::new(pb::ListWorkflowVariablesResponse {
            entries,
            next: next.unwrap_or_default(),
        }))
    }

    async fn get_workflow_variable(
        &self,
        req: Request<pb::GetWorkflowVariableRequest>,
    ) -> Result<Response<pb::GetWorkflowVariableResponse>, Status> {
        let i = req.get_ref();
        let owner = state_owner(&req, i.scope.as_ref(), Scope::FlowsRead)?;
        let value = state::get(&self.0.pool, owner, &i.name)
            .await
            .map_err(app_err)?;
        Ok(Response::new(pb::GetWorkflowVariableResponse {
            found: value["found"] == true,
            value_json: value["value"].to_string(),
            revision: value["revision"].as_str().unwrap_or_default().into(),
        }))
    }

    async fn set_workflow_variable(
        &self,
        req: Request<pb::SetWorkflowVariableRequest>,
    ) -> Result<Response<pb::SetWorkflowVariableResponse>, Status> {
        let i = req.get_ref();
        let owner = state_owner(&req, i.scope.as_ref(), Scope::FlowsWrite)?;
        let revision = state::set(&self.0.pool, owner, &i.name, &i.value_json, &i.revision)
            .await
            .map_err(app_err)?;
        Ok(Response::new(pb::SetWorkflowVariableResponse { revision }))
    }

    async fn delete_workflow_variable(
        &self,
        req: Request<pb::DeleteWorkflowVariableRequest>,
    ) -> Result<Response<pb::DeleteWorkflowVariableResponse>, Status> {
        let i = req.get_ref();
        let owner = state_owner(&req, i.scope.as_ref(), Scope::FlowsWrite)?;
        state::delete(&self.0.pool, owner, &i.name, &i.revision)
            .await
            .map_err(app_err)?;
        Ok(Response::new(pb::DeleteWorkflowVariableResponse {}))
    }

    async fn list_variables(
        &self,
        req: Request<pb::ListVariablesRequest>,
    ) -> Result<Response<pb::ListVariablesResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let variables = environments::list_variables(
            &self.0.pool,
            tenant,
            req.get_ref().environment.as_deref(),
        )
        .await
        .map_err(app_err)?
        .into_iter()
        .map(|row| pb::EnvironmentVariable {
            environment: row.environment,
            name: row.name,
            value_json: row.value.0.to_string(),
        })
        .collect();
        Ok(Response::new(pb::ListVariablesResponse { variables }))
    }

    async fn set_variable(
        &self,
        req: Request<pb::SetVariableRequest>,
    ) -> Result<Response<pb::SetVariableResponse>, Status> {
        let caller = auth::principal(&req)?;
        let input = req.get_ref();
        let variable = input
            .variable
            .as_ref()
            .ok_or_else(|| Status::invalid_argument("variable required"))?;
        let mode = environments::VariableChange::from_flags(input.remove, input.create_only)
            .map_err(app_err)?;
        let value = mode.parse_value(&variable.value_json).map_err(app_err)?;
        environments::change(
            &self.0.pool,
            caller.tenant_id,
            caller.user_id,
            caller.environment_access(),
            variable_store::Variable::new(
                variable.environment.clone(),
                variable.name.clone(),
                value,
            ),
            mode,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::SetVariableResponse {}))
    }

    async fn export_agent_draft(
        &self,
        req: Request<pb::ExportAgentDraftRequest>,
    ) -> Result<Response<pb::ExportAgentDraftResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let draft = req
            .get_ref()
            .draft
            .as_ref()
            .ok_or_else(|| Status::invalid_argument("Provide a draft"))?;
        let definition = super::convert::definition_from_pb(draft)?;
        let mut settings = draft
            .settings
            .as_ref()
            .map(super::convert::settings_from_pb)
            .transpose()?
            .unwrap_or_default();
        settings.error_flow_id = None;
        let row = versions::Portable {
            id: if draft.id.is_empty() {
                wormation_db::Uuid::new_v4()
            } else {
                parse_id(&draft.id)?
            },
            portable_id: wormation_db::Uuid::new_v4(),
            name: draft.name.clone(),
            definition: Json(definition),
            settings: Json(settings),
            version: 0,
        };
        let registry = self.0.tenant_nodes(tenant, None).await?;
        let pool = &self.0.pool;
        let metadata = credentials::list(pool, tenant).await.map_err(db_err)?;
        let mut flows =
            bundles::export_workflows(vec![row], &metadata, &registry).map_err(app_err)?;
        bundles::skills::attach(
            &mut *pool.acquire().await.map_err(database)?,
            tenant,
            &mut flows,
        )
        .await
        .map_err(app_err)?;
        let bundle_json = bundles::canonical_json(&bundles::bundle(flows, BTreeMap::new()))
            .map_err(|_| Status::internal("Cannot encode draft"))?;
        if bundle_json.len() > bundles::MAX_BYTES {
            return Err(Status::resource_exhausted("bundle exceeds 2 MiB"));
        }
        Ok(Response::new(pb::ExportAgentDraftResponse { bundle_json }))
    }

    async fn export_bundle(
        &self,
        req: Request<pb::ExportBundleRequest>,
    ) -> Result<Response<pb::ExportBundleResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let can_read_skills = auth::principal(&req)?.allows(Scope::FlowsRead);
        let input = req.into_inner();
        let pool = &self.0.pool;
        if input.published_fleet {
            if !input.flow_ids.is_empty() || !input.environment.is_empty() {
                return Err(Status::invalid_argument(
                    "fleet export takes all published flows and does not include variables",
                ));
            }
            let rows = versions::portable(
                pool,
                tenant,
                None,
                true,
                bundles::MAX_FLEET_FLOWS as i64 + 1,
            )
            .await
            .map_err(db_err)?;
            require_skill_read(can_read_skills, &rows)?;
            let registry = self.0.tenant_nodes(tenant, None).await?;
            let metadata = credentials::list(pool, tenant).await.map_err(db_err)?;
            let bundle_json = bundles::export_fleet(pool, tenant, rows, &metadata, &registry)
                .await
                .map_err(app_err)?;
            if bundle_json.len() > bundles::MAX_BYTES {
                return Err(Status::resource_exhausted("fleet bundle exceeds 2 MiB"));
            }
            return Ok(Response::new(pb::ExportBundleResponse { bundle_json }));
        }
        let ids = input
            .flow_ids
            .iter()
            .map(|id| parse_id(id))
            .collect::<Result<BTreeSet<_>, _>>()?
            .into_iter()
            .collect::<Vec<_>>();
        let filter = (!ids.is_empty()).then_some(ids.as_slice());
        let rows = versions::portable(pool, tenant, filter, false, bundles::MAX_FLOWS as i64 + 1)
            .await
            .map_err(db_err)?;
        if filter.is_some_and(|ids| ids.len() != rows.len()) {
            return Err(Status::not_found("one or more flows are unavailable"));
        }
        require_skill_read(can_read_skills, &rows)?;
        let registry = self.0.tenant_nodes(tenant, None).await?;
        let metadata = credentials::list(pool, tenant).await.map_err(db_err)?;
        let mut workflows =
            bundles::export_workflows(rows, &metadata, &registry).map_err(app_err)?;
        bundles::skills::attach(
            &mut *pool.acquire().await.map_err(database)?,
            tenant,
            &mut workflows,
        )
        .await
        .map_err(app_err)?;
        let variables = if input.environment.is_empty() {
            BTreeMap::new()
        } else {
            let values = environments::values(pool, tenant, Some(&input.environment))
                .await
                .map_err(app_err)?;
            serde_json::from_value(values)
                .map_err(|_| Status::internal("variable storage is invalid"))?
        };
        let bundle_json = bundles::canonical_json(&bundles::bundle(workflows, variables))
            .map_err(|_| Status::internal("bundle could not be serialized"))?;
        if bundle_json.len() > bundles::MAX_BYTES {
            return Err(Status::resource_exhausted(
                "bundle exceeds 2 MiB; select fewer flows",
            ));
        }
        Ok(Response::new(pb::ExportBundleResponse { bundle_json }))
    }

    async fn import_bundle(
        &self,
        req: Request<pb::ImportBundleRequest>,
    ) -> Result<Response<pb::ImportBundleResponse>, Status> {
        let caller = auth::principal(&req)?;
        let tenant = caller.tenant_id;
        let input = req.get_ref();
        let mut bundle = bundles::decode(&input.bundle_json).map_err(app_err)?;
        if bundles::skills::included(&bundle.flows) {
            auth::require_scope(&req, Scope::FlowsRead)?;
        }
        let environment = if input.environment.is_empty() {
            environments::DEFAULT
        } else {
            &input.environment
        };
        environments::validate_name(environment).map_err(app_err)?;
        let pool = &self.0.pool;
        let keys = bundle.flows.iter().map(|flow| flow.key).collect::<Vec<_>>();
        if !bundles::existing(pool, tenant, &keys)
            .await
            .map_err(app_err)?
            .is_empty()
        {
            return Err(Status::already_exists(
                "this tenant already has a flow from the bundle",
            ));
        }
        let metadata = credentials::list(pool, tenant).await.map_err(db_err)?;
        let registry = self.0.tenant_nodes(tenant, None).await?;
        let registry = registry.with_credential_access(caller.allows(Scope::CredentialsRead));
        let mut tx = pool.begin().await.map_err(database)?;
        let choices = input.skill_choices.clone().into_iter().collect();
        bundles::skills::resolve(
            &mut tx,
            tenant,
            caller.user_id,
            &mut bundle.flows,
            Some(&choices),
        )
        .await
        .map_err(app_err)?;
        let imports =
            bundles::prepare_draft_import(bundle.flows, Some(environment), &metadata, &registry)
                .map_err(app_err)?;
        if !bundle.variables.is_empty() {
            wormation_db::team::audit(
                &mut *tx,
                tenant,
                caller.user_id,
                "environment.variables_import",
                None,
                &serde_json::json!({"environment":environment, "count":bundle.variables.len()}),
            )
            .await
            .map_err(db_err)?;
            bundles::write_variables(&mut tx, tenant, environment, bundle.variables)
                .await
                .map_err(app_err)?;
        }
        let saved = bundles::write_authorized(
            &mut tx,
            tenant,
            &imports,
            caller.internal_table_authority(),
            "Import bundle",
        )
        .await
        .map_err(app_err)?;
        tx.commit().await.map_err(database)?;
        Ok(Response::new(pb::ImportBundleResponse {
            flow_ids: saved.into_iter().map(|(_, id, _)| id.to_string()).collect(),
        }))
    }

    async fn get_git_config(
        &self,
        req: Request<pb::GetGitConfigRequest>,
    ) -> Result<Response<pb::GetGitConfigResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let pool = &self.0.pool;
        let config = git_sync::config(pool, tenant)
            .await
            .map_err(db_err)?
            .map(|config| pb::GitConfig {
                repository_url: config.repository_url,
                branch: config.branch,
                credential_id: config.credential_id.to_string(),
                push_on_publish: config.push_on_publish,
                environment: config.environment,
            });
        let last_job = git_sync::status(pool, tenant, None)
            .await
            .map_err(db_err)?
            .map(job_pb);
        Ok(Response::new(pb::GetGitConfigResponse { config, last_job }))
    }

    async fn save_git_config(
        &self,
        req: Request<pb::SaveGitConfigRequest>,
    ) -> Result<Response<pb::SaveGitConfigResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let input = req
            .get_ref()
            .config
            .as_ref()
            .ok_or_else(|| Status::invalid_argument("Git configuration required"))?;
        let url = git::repository(&input.repository_url).map_err(app_err)?;
        git::validate_branch(&input.branch).map_err(app_err)?;
        let environment = if input.environment.is_empty() {
            environments::DEFAULT
        } else {
            &input.environment
        };
        environments::validate_name(environment).map_err(app_err)?;
        let credential_id = parse_id(&input.credential_id)?;
        let metadata = credentials::get(
            &self.0.pool,
            Address {
                tenant,
                credential: credential_id,
            },
        )
        .await
        .map_err(db_err)?
        .ok_or_else(|| Status::not_found("Git credential not found"))?;
        let origin = metadata
            .public_meta
            .0
            .get("origin")
            .and_then(|value| url::Url::parse(value).ok());
        if metadata.kind != "httpBasic"
            || !origin.is_some_and(|origin| origin.origin() == url.origin())
        {
            return Err(Status::invalid_argument(
                "select an HTTP Basic credential for the repository origin",
            ));
        }
        let configured = git_sync::configure(
            &self.0.pool,
            git_sync::Config {
                tenant_id: tenant,
                repository_url: url.to_string(),
                branch: input.branch.clone(),
                credential_id,
                environment: environment.into(),
                push_on_publish: input.push_on_publish,
                baseline: Json(BTreeMap::new()),
            },
        )
        .await
        .map_err(db_err)?;
        if !configured {
            return Err(Status::failed_precondition(
                "wait for the current Git sync job to finish",
            ));
        }
        Ok(Response::new(pb::SaveGitConfigResponse {}))
    }

    async fn start_git_sync(
        &self,
        req: Request<pb::StartGitSyncRequest>,
    ) -> Result<Response<pb::StartGitSyncResponse>, Status> {
        let caller = auth::principal(&req)?;
        let direction = match pb::GitSyncDirection::try_from(req.get_ref().direction) {
            Ok(pb::GitSyncDirection::Pull) => "pull",
            Ok(pb::GitSyncDirection::Push) => "push",
            _ => return Err(Status::invalid_argument("select push or pull")),
        };
        let id = git_sync::enqueue(
            &self.0.pool,
            caller.tenant_id,
            caller.user_id,
            direction,
            false,
        )
        .await
        .map_err(db_err)?
        .ok_or_else(|| Status::failed_precondition("configure a Git repository first"))?;
        Ok(Response::new(pb::StartGitSyncResponse {
            job_id: id.to_string(),
        }))
    }

    async fn get_git_sync(
        &self,
        req: Request<pb::GetGitSyncRequest>,
    ) -> Result<Response<pb::GetGitSyncResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let id = parse_id(&req.get_ref().job_id)?;
        let job = git_sync::status(&self.0.pool, tenant, Some(id))
            .await
            .map_err(db_err)?
            .ok_or_else(|| Status::not_found("Git sync job not found"))?;
        Ok(Response::new(pb::GetGitSyncResponse {
            job: Some(job_pb(job)),
        }))
    }
}
