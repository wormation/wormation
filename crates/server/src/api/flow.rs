use prost::Message;
use sha2::{Digest, Sha256};
use tonic::{Request, Response, Status};
use wormation_app::{
    builtin_upgrade, flow_directory as directory, flows as application, node_rename,
    plugin_upgrade as upgrade, workflow_archive as archive,
};
use wormation_auth::Scope;
use wormation_db::triggers;
use wormation_db::{
    Uuid, event_triggers::Outcome, flow_directory::TargetStatus, flow_list_views, flows,
};

use super::convert::{
    definition_from_pb, definition_to_pb, flow_list_to_pb, flow_to_pb, folder_to_pb,
    node_type_to_pb, settings_from_pb,
};
use super::pb::{self, flow_service_server::FlowService};
use super::{app_err, db_err, parse_id};
use crate::{AppState, auth};

pub struct FlowApi {
    state: AppState,
    watches: tokio::sync::broadcast::Sender<wormation_db::flow_watch::Wake>,
}

impl FlowApi {
    pub fn new(state: AppState) -> Self {
        let watches = super::flow_watch::start(state.pool.clone());
        Self { state, watches }
    }
}

fn optional_id(value: &str) -> Result<Option<Uuid>, Status> {
    (!value.is_empty()).then(|| parse_id(value)).transpose()
}

fn built_in_request(input: pb::ReviewBuiltInUpgradeRequest) -> builtin_upgrade::Request {
    builtin_upgrade::Request {
        flow_id: input.flow_id,
        draft_version: input.draft_version,
        selection: input
            .selection
            .into_iter()
            .map(|s| builtin_upgrade::Selection {
                node_id: s.node_id,
                source: s.source,
                target: s.target,
            })
            .collect(),
    }
}

fn upgrade_selection(
    items: Vec<pb::PluginUpgradeSelection>,
) -> Result<Vec<upgrade::Selection>, Status> {
    items
        .into_iter()
        .map(|item| {
            Ok(upgrade::Selection {
                node_id: item.node_id,
                source: item.source,
                target: item.target,
                config: item
                    .config_json
                    .map(|s| serde_json::from_str(&s))
                    .transpose()
                    .map_err(|_| Status::invalid_argument("invalid target config"))?,
            })
        })
        .collect()
}

fn version_view(value: i32) -> Result<directory::VersionView, Status> {
    match pb::FlowVersionView::try_from(value) {
        Ok(pb::FlowVersionView::Unspecified | pb::FlowVersionView::Draft) => {
            Ok(directory::VersionView::Draft)
        }
        Ok(pb::FlowVersionView::Published) => Ok(directory::VersionView::Published),
        Err(_) => Err(Status::invalid_argument("invalid flow version view")),
    }
}

fn directory_filters(input: pb::FlowDirectoryFilters) -> Result<directory::Filters, Status> {
    let subflow_role = match pb::SubflowRole::try_from(input.subflow_role) {
        Ok(pb::SubflowRole::Unspecified) => directory::SubflowRole::Any,
        Ok(pb::SubflowRole::Caller) => directory::SubflowRole::Caller,
        Ok(pb::SubflowRole::Callable) => directory::SubflowRole::Callable,
        Err(_) => return Err(Status::invalid_argument("invalid sub-flow role")),
    };
    let activity = match pb::FlowActivityFilter::try_from(input.activity) {
        Ok(pb::FlowActivityFilter::Unspecified) => directory::ActivityFilter::Any,
        Ok(pb::FlowActivityFilter::Never) => directory::ActivityFilter::Never,
        Ok(pb::FlowActivityFilter::Idle) => directory::ActivityFilter::Idle,
        Err(_) => return Err(Status::invalid_argument("invalid activity filter")),
    };
    Ok(directory::Filters {
        search: input.search,
        folder_id: (!input.folder_id.is_empty()).then_some(input.folder_id),
        include_subfolders: input.include_subfolders,
        unfiled: input.unfiled,
        active: input.active,
        tags: input.tags,
        untagged: input.untagged,
        subflow_role,
        version: version_view(input.version)?,
        activity,
        idle_days: (input.idle_days != 0).then_some(input.idle_days),
        production_only: input.production_only,
        include_activity: input.include_activity,
    })
}

fn flow_list_owner<T>(req: &Request<T>) -> Result<(Uuid, Uuid), Status> {
    let principal = auth::principal(req)?;
    let user = principal
        .session_user()
        .ok_or_else(|| Status::permission_denied("flow list views require a user session"))?;
    Ok((principal.tenant_id, user))
}

fn checked_list_state(state: Option<pb::FlowListState>) -> Result<pb::FlowListState, Status> {
    let state = state.ok_or_else(|| Status::invalid_argument("provide a flow list state"))?;
    if state.encoded_len() > 8192 {
        return Err(Status::invalid_argument(
            "the flow list state exceeds 8 KiB",
        ));
    }
    directory_filters(state.filters.clone().unwrap_or_default())?
        .checked_selection()
        .map_err(app_err)?;
    Ok(state)
}

#[tonic::async_trait]
impl FlowService for FlowApi {
    type WatchFlowStream =
        tokio_stream::wrappers::ReceiverStream<Result<pb::WatchFlowResponse, Status>>;

    async fn watch_flow(
        &self,
        req: Request<pb::WatchFlowRequest>,
    ) -> Result<Response<Self::WatchFlowStream>, Status> {
        super::flow_watch::subscribe(self.state.pool.clone(), self.watches.subscribe(), req).await
    }

    async fn list_published_fleet(
        &self,
        req: Request<pb::ListPublishedFleetRequest>,
    ) -> Result<Response<pb::ListPublishedFleetResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let input = req.into_inner();
        let page = wormation_app::published_fleet::list(
            &self.state.pool,
            tenant,
            wormation_app::published_fleet::Query {
                after: optional_id(&input.after_flow_id)?,
                flow: optional_id(&input.flow_id)?,
                limit: (input.limit > 0).then_some(input.limit),
                detail_offset: input.detail_offset,
            },
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(super::published_fleet::page(page)))
    }

    async fn list_flow_health(
        &self,
        req: Request<pb::ListFlowHealthRequest>,
    ) -> Result<Response<pb::ListFlowHealthResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        super::flow_health::list(&self.state.pool, tenant, req.into_inner())
            .await
            .map(Response::new)
    }

    async fn get_data_flow_map(
        &self,
        req: Request<pb::GetDataFlowMapRequest>,
    ) -> Result<Response<pb::GetDataFlowMapResponse>, Status> {
        use wormation_app::data_flow_map as map;
        fn plugin(p: map::Plugin) -> pb::DataFlowPlugin {
            pb::DataFlowPlugin {
                source: p.source.into(),
                package: p.package,
                export_name: p.export_name,
                version: p.version,
                status: p.status.into(),
            }
        }
        let principal = auth::principal(&req)?;
        if req.get_ref().include_connections && !principal.allows(Scope::CredentialsRead) {
            return Err(Status::permission_denied(
                "credentials:read is required for connection names",
            ));
        }
        let tenant = principal.tenant_id;
        let table_names = principal.allows(Scope::TablesRead);
        let input = req.into_inner();
        let page = map::get(
            &self.state.pool,
            &self.state.registry,
            tenant,
            map::Query {
                search: input.search,
                active_only: input.active_only,
                plugins_only: input.plugins_only,
                system_key: input.system_key,
                flow_id: input.flow_id,
                cursor: input.cursor,
                limit: input.limit,
                include_connections: input.include_connections,
                include_routes: input.include_routes,
                table_names,
            },
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::GetDataFlowMapResponse {
            next_cursor: page.next_cursor,
            routes_included: page.routes_included,
            flows: page
                .flows
                .into_iter()
                .map(|g| pb::DataFlowGraph {
                    routes: g
                        .routes
                        .into_iter()
                        .map(|r| pb::DataFlowRoute {
                            from_node_id: r.from_node_id,
                            from_role: r.from_role.into(),
                            to_node_id: r.to_node_id,
                            to_role: r.to_role.into(),
                            directed: r.directed,
                        })
                        .collect(),
                    id: g.id,
                    name: g.name,
                    active: g.active,
                    version: g.version,
                    draft_version: g.draft_version,
                    warning: g.warning,
                    steps: g
                        .steps
                        .into_iter()
                        .map(|n| pb::DataFlowStep {
                            id: n.id,
                            name: n.name,
                            kind: n.kind,
                            trigger: n.trigger,
                            disabled: n.disabled,
                            reachable: n.reachable,
                            warning: n.warning,
                            plugin: n.plugin.map(plugin),
                        })
                        .collect(),
                    contacts: g
                        .contacts
                        .into_iter()
                        .map(|c| pb::DataFlowContact {
                            node_id: c.node_id,
                            node_name: c.node_name,
                            system_key: c.system_key,
                            system_name: c.system_name,
                            role: c.role.into(),
                            operation: c.operation.into(),
                            status: c.status,
                            target_flow_id: c.target_flow_id,
                            plugin: c.plugin.map(plugin),
                            basis: c.basis.into(),
                            category: c.category.into(),
                            connection_key: c.connection_key,
                            connection_name: c.connection_name,
                            endpoint: c.endpoint,
                            resource_key: c.resource_key,
                            resource_name: c.resource_name,
                            resource_kind: c.resource_kind.into(),
                        })
                        .collect(),
                    wires: g
                        .wires
                        .into_iter()
                        .map(|e| pb::DataFlowWire {
                            from: e.from,
                            from_port: e.from_port,
                            to: e.to,
                            to_port: e.to_port,
                        })
                        .collect(),
                })
                .collect(),
        }))
    }

    async fn list_node_updates(
        &self,
        req: Request<pb::ListNodeUpdatesRequest>,
    ) -> Result<Response<pb::ListNodeUpdatesResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        super::node_updates::list(&self.state, tenant, req.into_inner())
            .await
            .map(Response::new)
    }

    async fn list_flows(
        &self,
        req: Request<pb::ListFlowsRequest>,
    ) -> Result<Response<pb::ListFlowsResponse>, Status> {
        let principal = auth::principal(&req)?.clone();
        let filters = req
            .into_inner()
            .filters
            .map(directory_filters)
            .transpose()?;
        if filters
            .as_ref()
            .is_some_and(directory::Filters::needs_activity)
            && !principal.allows(Scope::RunsRead)
        {
            return Err(Status::permission_denied(
                "execution read permission is required for activity filters",
            ));
        }
        let rows = directory::list(&self.state.pool, principal.tenant_id, filters.as_ref())
            .await
            .map_err(app_err)?;
        Ok(Response::new(pb::ListFlowsResponse {
            flows: rows.into_iter().map(flow_list_to_pb).collect(),
        }))
    }

    async fn get_flow_list_views(
        &self,
        req: Request<pb::GetFlowListViewsRequest>,
    ) -> Result<Response<pb::GetFlowListViewsResponse>, Status> {
        let (tenant, user) = flow_list_owner(&req)?;
        let rows = flow_list_views::list(&self.state.pool, tenant, user)
            .await
            .map_err(db_err)?;
        let mut response = pb::GetFlowListViewsResponse::default();
        for row in rows {
            let state = Some(
                pb::FlowListState::decode(row.state.as_slice()).map_err(|error| {
                    tracing::error!(%error, "could not decode stored flow list view");
                    Status::internal("could not load flow list views")
                })?,
            );
            if let Some(name) = row.name {
                response.views.push(pb::SavedFlowListView {
                    id: row.id.to_string(),
                    name,
                    state,
                });
            } else {
                response.last = state;
            }
        }
        Ok(Response::new(response))
    }

    async fn remember_flow_list_view(
        &self,
        req: Request<pb::RememberFlowListViewRequest>,
    ) -> Result<Response<pb::RememberFlowListViewResponse>, Status> {
        let (tenant, user) = flow_list_owner(&req)?;
        let state = checked_list_state(req.into_inner().state)?;
        flow_list_views::remember(&self.state.pool, tenant, user, &state.encode_to_vec())
            .await
            .map_err(db_err)?;
        Ok(Response::new(pb::RememberFlowListViewResponse {}))
    }

    async fn create_flow_list_view(
        &self,
        req: Request<pb::CreateFlowListViewRequest>,
    ) -> Result<Response<pb::CreateFlowListViewResponse>, Status> {
        let (tenant, user) = flow_list_owner(&req)?;
        let input = req.into_inner();
        let name = input.name.trim();
        if name.is_empty() || name.chars().count() > 80 {
            return Err(Status::invalid_argument(
                "provide a view name up to 80 characters",
            ));
        }
        let state = checked_list_state(input.state)?;
        let id =
            flow_list_views::create(&self.state.pool, tenant, user, name, &state.encode_to_vec())
                .await
                .map_err(|error| {
                    if error.is_unique_violation() {
                        Status::already_exists("a saved view with that name already exists")
                    } else {
                        db_err(error)
                    }
                })?
                .ok_or_else(|| {
                    Status::resource_exhausted("you can save up to 50 views per tenant")
                })?;
        Ok(Response::new(pb::CreateFlowListViewResponse {
            view: Some(pb::SavedFlowListView {
                id: id.to_string(),
                name: name.into(),
                state: Some(state),
            }),
        }))
    }

    async fn update_flow_list_view(
        &self,
        req: Request<pb::UpdateFlowListViewRequest>,
    ) -> Result<Response<pb::UpdateFlowListViewResponse>, Status> {
        let (tenant, user) = flow_list_owner(&req)?;
        let input = req.into_inner();
        let id = parse_id(&input.id)?;
        let state = checked_list_state(input.state)?;
        let expected = checked_list_state(input.expected_state)?;
        let name = flow_list_views::update(
            &self.state.pool,
            tenant,
            user,
            id,
            &state.encode_to_vec(),
            &expected.encode_to_vec(),
        )
        .await
        .map_err(db_err)?
        .ok_or_else(|| Status::failed_precondition("the saved view changed or was deleted"))?;
        Ok(Response::new(pb::UpdateFlowListViewResponse {
            view: Some(pb::SavedFlowListView {
                id: id.to_string(),
                name,
                state: Some(state),
            }),
        }))
    }

    async fn delete_flow_list_view(
        &self,
        req: Request<pb::DeleteFlowListViewRequest>,
    ) -> Result<Response<pb::DeleteFlowListViewResponse>, Status> {
        let (tenant, user) = flow_list_owner(&req)?;
        let id = parse_id(&req.get_ref().id)?;
        if !flow_list_views::delete(&self.state.pool, tenant, user, id)
            .await
            .map_err(db_err)?
        {
            return Err(Status::not_found("saved view not found"));
        }
        Ok(Response::new(pb::DeleteFlowListViewResponse {}))
    }

    async fn list_flow_folders(
        &self,
        req: Request<pb::ListFlowFoldersRequest>,
    ) -> Result<Response<pb::ListFlowFoldersResponse>, Status> {
        let (folders, tags) = directory::folders(&self.state.pool, auth::tenant(&req)?)
            .await
            .map_err(app_err)?;
        Ok(Response::new(pb::ListFlowFoldersResponse {
            folders: folders.into_iter().map(folder_to_pb).collect(),
            tags,
        }))
    }

    async fn save_flow_folder(
        &self,
        req: Request<pb::SaveFlowFolderRequest>,
    ) -> Result<Response<pb::SaveFlowFolderResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let input = req.into_inner();
        let folder = directory::save_folder(
            &self.state.pool,
            tenant,
            optional_id(&input.id)?,
            optional_id(&input.parent_id)?,
            (!input.keep_name).then_some(input.name.as_str()),
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::SaveFlowFolderResponse {
            folder: Some(folder_to_pb(folder)),
        }))
    }

    async fn delete_flow_folder(
        &self,
        req: Request<pb::DeleteFlowFolderRequest>,
    ) -> Result<Response<pb::DeleteFlowFolderResponse>, Status> {
        directory::delete_folder(
            &self.state.pool,
            auth::tenant(&req)?,
            parse_id(&req.get_ref().id)?,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::DeleteFlowFolderResponse {}))
    }

    async fn move_flow(
        &self,
        req: Request<pb::MoveFlowRequest>,
    ) -> Result<Response<pb::MoveFlowResponse>, Status> {
        let input = req.get_ref();
        directory::move_flow(
            &self.state.pool,
            auth::tenant(&req)?,
            parse_id(&input.id)?,
            optional_id(&input.folder_id)?,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::MoveFlowResponse {}))
    }

    async fn move_flows(
        &self,
        req: Request<pb::MoveFlowsRequest>,
    ) -> Result<Response<pb::MoveFlowsResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let input = req.into_inner();
        let ids = input
            .ids
            .iter()
            .map(|id| parse_id(id))
            .collect::<Result<_, _>>()?;
        directory::move_flows(
            &self.state.pool,
            tenant,
            ids,
            optional_id(&input.folder_id)?,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::MoveFlowsResponse {}))
    }

    async fn update_flow_tags(
        &self,
        req: Request<pb::UpdateFlowTagsRequest>,
    ) -> Result<Response<pb::UpdateFlowTagsResponse>, Status> {
        let principal = auth::principal(&req)?;
        let input = req.get_ref();
        directory::update_tags(
            &self.state.pool,
            principal.tenant_id,
            parse_id(&input.id)?,
            input.expected_draft_version,
            &input.tags,
            principal.user_id,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::UpdateFlowTagsResponse {}))
    }

    async fn list_flow_icon_choices(
        &self,
        req: Request<pb::ListFlowIconChoicesRequest>,
    ) -> Result<Response<pb::ListFlowIconChoicesResponse>, Status> {
        auth::require_scope(&req, Scope::FlowsRead)?;
        Ok(Response::new(pb::ListFlowIconChoicesResponse {
            icon_choices: wormation_db::resource_icons::choices().to_vec(),
        }))
    }

    async fn update_flow_icon(
        &self,
        req: Request<pb::UpdateFlowIconRequest>,
    ) -> Result<Response<pb::UpdateFlowIconResponse>, Status> {
        use pb::update_flow_icon_request::Change;

        let principal = auth::require_scope(&req, Scope::FlowsWrite)?;
        let input = req.get_ref();
        let icon = match &input.change {
            Some(Change::SetIcon(icon)) => Some(icon.as_str()),
            Some(Change::ClearIcon(true)) => None,
            _ => return Err(Status::invalid_argument("specify set_icon or clear_icon")),
        };
        directory::update_icon(
            &self.state.pool,
            principal.tenant_id,
            parse_id(&input.id)?,
            icon,
            principal.user_id,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::UpdateFlowIconResponse {}))
    }

    async fn list_flow_subflows(
        &self,
        req: Request<pb::ListFlowSubflowsRequest>,
    ) -> Result<Response<pb::ListFlowSubflowsResponse>, Status> {
        let input = req.get_ref();
        let (rows, next_offset) = directory::subflows(
            &self.state.pool,
            auth::tenant(&req)?,
            parse_id(&input.id)?,
            version_view(input.version)?,
            input.offset,
            input.limit,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::ListFlowSubflowsResponse {
            subflows: rows
                .into_iter()
                .map(|row| pb::FlowSubflow {
                    id: row.id.map(|id| id.to_string()).unwrap_or_default(),
                    name: row.name.unwrap_or_default(),
                    folder_path: row.folder_path,
                    status: match row.status {
                        TargetStatus::Available => pb::SubflowTargetStatus::Available,
                        TargetStatus::Unavailable => pb::SubflowTargetStatus::Unavailable,
                        TargetStatus::Unpublished => pb::SubflowTargetStatus::Unpublished,
                        TargetStatus::MissingTrigger => pb::SubflowTargetStatus::MissingTrigger,
                    }
                    .into(),
                    call_sites: u32::try_from(row.call_sites).unwrap_or(u32::MAX),
                    subflow_count: u32::try_from(row.subflow_count).unwrap_or(u32::MAX),
                })
                .collect(),
            next_offset,
        }))
    }

    async fn get_flow(
        &self,
        req: Request<pb::GetFlowRequest>,
    ) -> Result<Response<pb::GetFlowResponse>, Status> {
        let principal = auth::principal(&req)?;
        let id = parse_id(&req.get_ref().id)?;
        let package = wormation_db::packages::membership(&self.state.pool, principal.tenant_id, id)
            .await
            .map_err(db_err)?;
        if package.is_some() && !principal.allows(wormation_auth::Scope::FlowsWrite) {
            return Err(Status::permission_denied(
                "package member inspection requires flow write access",
            ));
        }
        let mut row = application::get(&self.state.pool, principal.tenant_id, id)
            .await
            .map_err(app_err)?;
        if !principal.allows(wormation_auth::Scope::RunsRead) {
            for node in &mut row.definition.0.nodes {
                node.pin_data = Default::default();
            }
        }
        let mut flow = flow_to_pb(row);
        if let Some((name, release)) = package {
            flow.package_name = name;
            flow.package_snapshot = release.is_some();
        }
        if let Some(folder) =
            wormation_db::flow_directory::folder_for_flow(&self.state.pool, principal.tenant_id, id)
                .await
                .map_err(db_err)?
        {
            flow.folder_id = folder.id.to_string();
            flow.folder_path = folder.path;
        }
        let published_cache_nodes = if flow.published_version > 0
            && principal.allows(Scope::FlowsWrite)
            && flow
                .nodes
                .iter()
                .any(|n| n.r#type == wormation_engine::cache::KIND)
        {
            wormation_db::node_cache::published_nodes(
                &self.state.pool,
                principal.tenant_id,
                id,
                flow.published_version,
            )
            .await
            .map_err(db_err)?
        } else {
            Vec::new()
        };
        Ok(Response::new(pb::GetFlowResponse {
            flow: Some(flow),
            published_cache_nodes,
        }))
    }

    async fn create_flow(
        &self,
        req: Request<pb::CreateFlowRequest>,
    ) -> Result<Response<pb::CreateFlowResponse>, Status> {
        super::require_behavior_client(&req, self.state.registry.versioned_writes())?;
        let mut definition = application::default_definition();
        definition.nodes[0].behavior_version = self
            .state
            .registry
            .insertion_version(&definition.nodes[0].kind);
        let principal = auth::principal(&req)?.clone();
        let tenant = principal.tenant_id;
        let name = req.get_ref().name.trim();
        let name = if name.is_empty() {
            "Untitled flow"
        } else {
            name
        };
        let row = application::save_version(
            &self.state.pool,
            &self.state.registry,
            tenant,
            application::Save {
                id: None,
                name,
                definition: &definition,
                enabled: true,
                settings: None,
                expected_updated_at: None,
            },
            wormation_db::versions::Edit {
                actor: principal.user_id,
                message: "Create flow",
                folder: Some(optional_id(&req.get_ref().folder_id)?),
                ..Default::default()
            },
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::CreateFlowResponse {
            flow: Some(flow_to_pb(row)),
        }))
    }

    async fn save_flow(
        &self,
        req: Request<pb::SaveFlowRequest>,
    ) -> Result<Response<pb::SaveFlowResponse>, Status> {
        super::require_behavior_client(&req, self.state.registry.versioned_writes())?;
        let principal = auth::principal(&req)?.clone();
        let tenant = principal.tenant_id;
        let input = req.into_inner();
        let flow = input
            .flow
            .ok_or_else(|| Status::invalid_argument("flow is required"))?;
        let definition = definition_from_pb(&flow)?;
        let kinds = definition
            .nodes
            .iter()
            .map(|node| node.kind.as_str())
            .collect();
        let registry = self.state.tenant_nodes(tenant, Some(&kinds)).await?;
        let registry = registry.with_credential_access(principal.allows(Scope::CredentialsRead));
        let id = (!flow.id.is_empty())
            .then(|| parse_id(&flow.id))
            .transpose()?;
        let mut incoming_settings = flow.settings;
        if (id.is_some() || input.folder_id.is_some())
            && let Some(settings) = &mut incoming_settings
        {
            settings.folder.clear();
        }
        let mut settings = incoming_settings
            .as_ref()
            .map(settings_from_pb)
            .transpose()?;
        // Guard older full-graph writers against dropping fields they cannot represent.
        let mut expected_version =
            (input.expected_draft_version != 0).then_some(input.expected_draft_version);
        if let Some(id) = id
            && (!input.supports_node_descriptions
                || settings.as_ref().is_some_and(|s| s.timezone.is_none()))
        {
            let current = application::get(&self.state.pool, tenant, id)
                .await
                .map_err(app_err)?;
            if !input.supports_node_descriptions
                && current
                    .definition
                    .nodes
                    .iter()
                    .any(|n| n.description.is_some())
            {
                return Err(Status::failed_precondition(
                    "This flow has node descriptions. Refresh or update your client before saving.",
                ));
            }
            if let Some(settings) = &mut settings
                && settings.timezone.is_none()
            {
                settings.timezone = current.settings.timezone;
            }
            // The conditional update must match the exact revision inspected above.
            if expected_version.is_some_and(|version| version != current.draft_version) {
                return Err(Status::failed_precondition(
                    "flow changed while applying the edit; reload and try again",
                ));
            }
            expected_version = Some(current.draft_version);
        }
        if id.is_some() && input.folder_id.is_some() {
            return Err(Status::invalid_argument(
                "use MoveFlow to change an existing flow's folder",
            ));
        }
        if id.is_none() && flow.enabled && !principal.allows(wormation_auth::publish_scope()) {
            return Err(Status::permission_denied(
                "publishing requires a tenant administrator",
            ));
        }
        let table_authority = principal.internal_table_authority();
        wormation_app::internal_tables::require_author(&definition, table_authority.access)
            .map_err(app_err)?;
        let warnings =
            wormation_app::internal_tables::diagnostics(&self.state.pool, tenant, &definition)
                .await
                .map_err(app_err)?;
        let row = application::save_or_import(
            &self.state.pool,
            &registry,
            tenant,
            application::Save {
                id,
                name: flow.name.trim(),
                definition: &definition,
                enabled: flow.enabled,
                settings: settings.as_ref(),
                expected_updated_at: None,
            },
            wormation_db::versions::Edit {
                actor: principal.user_id,
                table_authority,
                message: &input.message,
                expected_version,
                folder: input.folder_id.as_deref().map(optional_id).transpose()?,
                ..Default::default()
            },
            input.import_draft,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::SaveFlowResponse {
            flow: Some(flow_to_pb(row)),
            warnings,
        }))
    }

    async fn review_node_rename(
        &self,
        req: Request<pb::ReviewNodeRenameRequest>,
    ) -> Result<Response<pb::ReviewNodeRenameResponse>, Status> {
        super::require_behavior_client(&req, self.state.registry.versioned_writes())?;
        let tenant = auth::require_scope(&req, Scope::FlowsWrite)?.tenant_id;
        let input = req.into_inner();
        let mut flow = input
            .flow
            .ok_or_else(|| Status::invalid_argument("flow required"))?;
        let mut definition = definition_from_pb(&flow)?;
        let result = node_rename::review(
            &self.state.pool,
            tenant,
            parse_id(&flow.id)?,
            &mut definition,
            &input.node_id,
            &input.new_id,
        )
        .await
        .map_err(app_err)?;
        (flow.nodes, flow.edges) = definition_to_pb(definition);
        let references = |list: Vec<node_rename::Reference>| {
            list.into_iter()
                .map(|item| pb::NodeReference {
                    node_id: item.node,
                    field: item.field,
                })
                .collect()
        };
        Ok(Response::new(pb::ReviewNodeRenameResponse {
            flow: Some(flow),
            connections: result.connections as u32,
            updated: references(result.updated),
            check: references(result.check),
            warnings: result.warnings,
        }))
    }

    async fn count_node_dedup_data(
        &self,
        req: Request<pb::CountNodeDedupDataRequest>,
    ) -> Result<Response<pb::CountNodeDedupDataResponse>, Status> {
        let principal = auth::require_scope(&req, Scope::FlowsWrite)?;
        let input = req.get_ref();
        let live_keys = application::count_node_dedup_data(
            &self.state.pool,
            principal.tenant_id,
            parse_id(&input.flow_id)?,
            &input.node_id,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::CountNodeDedupDataResponse { live_keys }))
    }

    async fn clear_node_cache(
        &self,
        req: Request<pb::ClearNodeCacheRequest>,
    ) -> Result<Response<pb::ClearNodeCacheResponse>, Status> {
        let principal = auth::require_scope(&req, Scope::FlowsWrite)?;
        let input = req.get_ref();
        let flow = parse_id(&input.flow_id)?;
        let deleted_entries = match (
            input.expected_published_version,
            input.expected_draft_version,
        ) {
            (published, 0) if published > 0 => {
                application::clear_node_cache(
                    &self.state.pool,
                    principal.tenant_id,
                    flow,
                    &input.node_id,
                    published,
                    principal.user_id,
                )
                .await
            }
            (0, draft) if draft > 0 => {
                application::clear_manual_node_cache(
                    &self.state.pool,
                    principal.tenant_id,
                    flow,
                    &input.node_id,
                    draft,
                    principal
                        .user_id
                        .ok_or_else(|| Status::permission_denied("Manual cache requires a user"))?,
                )
                .await
            }
            _ => {
                return Err(Status::invalid_argument(
                    "Specify one saved or published Cache version",
                ));
            }
        }
        .map_err(app_err)?;
        Ok(Response::new(pb::ClearNodeCacheResponse {
            deleted_entries,
        }))
    }

    async fn clear_node_dedup_data(
        &self,
        req: Request<pb::ClearNodeDedupDataRequest>,
    ) -> Result<Response<pb::ClearNodeDedupDataResponse>, Status> {
        let principal = auth::require_scope(&req, Scope::FlowsWrite)?;
        let input = req.get_ref();
        let deleted_keys = application::clear_node_dedup_data(
            &self.state.pool,
            principal.tenant_id,
            parse_id(&input.flow_id)?,
            &input.node_id,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::ClearNodeDedupDataResponse {
            deleted_keys,
        }))
    }

    async fn delete_flow(
        &self,
        req: Request<pb::DeleteFlowRequest>,
    ) -> Result<Response<pb::DeleteFlowResponse>, Status> {
        let principal = auth::principal(&req)?;
        archive::set_archived(
            &self.state.pool,
            principal.tenant_id,
            parse_id(&req.get_ref().id)?,
            principal.user_id,
            true,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::DeleteFlowResponse {}))
    }

    async fn archive_flow(
        &self,
        req: Request<pb::ArchiveFlowRequest>,
    ) -> Result<Response<pb::ArchiveFlowResponse>, Status> {
        let principal = auth::principal(&req)?;
        archive::set_archived(
            &self.state.pool,
            principal.tenant_id,
            parse_id(&req.get_ref().id)?,
            principal.user_id,
            true,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::ArchiveFlowResponse {}))
    }

    async fn restore_archived_flow(
        &self,
        req: Request<pb::RestoreArchivedFlowRequest>,
    ) -> Result<Response<pb::RestoreArchivedFlowResponse>, Status> {
        let principal = auth::principal(&req)?;
        archive::set_archived(
            &self.state.pool,
            principal.tenant_id,
            parse_id(&req.get_ref().id)?,
            principal.user_id,
            false,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::RestoreArchivedFlowResponse {}))
    }

    async fn preview_flow_purge(
        &self,
        req: Request<pb::PreviewFlowPurgeRequest>,
    ) -> Result<Response<pb::PreviewFlowPurgeResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let input = req.into_inner();
        let preview = archive::preview(
            &self.state.pool,
            tenant,
            optional_id(&input.after_flow_id)?,
            (input.limit > 0).then_some(input.limit),
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::PreviewFlowPurgeResponse {
            flows: preview
                .flows
                .into_iter()
                .map(|candidate| pb::ArchivedFlow {
                    id: candidate.flow.id.to_string(),
                    name: candidate.flow.name,
                    archive_id: candidate.flow.archive_id.to_string(),
                    archived_at: candidate.flow.archived_at.to_rfc3339(),
                    unfinished_runs: candidate.flow.unfinished_runs,
                    known_dependencies: candidate.dependencies.count,
                    dependency_examples: candidate.dependencies.examples,
                })
                .collect(),
            next_after_flow_id: preview
                .next_after
                .map(|id| id.to_string())
                .unwrap_or_default(),
            dynamic_references: preview.dynamic_references,
        }))
    }

    async fn purge_archived_flows(
        &self,
        req: Request<pb::PurgeArchivedFlowsRequest>,
    ) -> Result<Response<pb::PurgeArchivedFlowsResponse>, Status> {
        let principal = auth::principal(&req)?;
        let selections = req
            .get_ref()
            .selections
            .iter()
            .map(|selection| Ok((parse_id(&selection.id)?, parse_id(&selection.archive_id)?)))
            .collect::<Result<_, Status>>()?;
        let results = archive::purge(
            &self.state.pool,
            principal.tenant_id,
            principal.user_id,
            selections,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::PurgeArchivedFlowsResponse {
            results: results
                .into_iter()
                .map(|(id, outcome)| pb::FlowPurgeResult {
                    id: id.to_string(),
                    outcome: match outcome {
                        archive::Outcome::Purged => pb::FlowPurgeOutcome::Purged,
                        archive::Outcome::ArchiveChanged => pb::FlowPurgeOutcome::ArchiveChanged,
                        archive::Outcome::HasDependencies => pb::FlowPurgeOutcome::HasDependencies,
                        archive::Outcome::UnfinishedRuns => pb::FlowPurgeOutcome::UnfinishedRuns,
                    }
                    .into(),
                })
                .collect(),
        }))
    }

    async fn list_plugin_upgrade_flows(
        &self,
        req: Request<pb::ListPluginUpgradeFlowsRequest>,
    ) -> Result<Response<pb::ListPluginUpgradeFlowsResponse>, Status> {
        let principal = auth::require_scope(&req, Scope::FlowsRead)?;
        let tenant = principal.tenant_id;
        let members = principal.allows(Scope::FlowsWrite);
        let r = req.into_inner();
        let optional = |s: String| (!s.is_empty()).then_some(s);
        let page = upgrade::inventory(
            &self.state.pool,
            tenant,
            upgrade::Inventory {
                pin: upgrade::Pin {
                    package: r.package,
                    version: r.version,
                    digest: r.digest,
                },
                installation: optional(r.installation),
                after: optional(r.after),
                flow_id: optional(r.flow_id),
                search: r.search,
                filter: r.filter,
                node_offset: r.node_offset,
            },
            members,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::ListPluginUpgradeFlowsResponse {
            installation: page.installation.to_string(),
            total_flows: page.total_flows as u64,
            total_nodes: page.total_nodes as u64,
            published_flows: page.published_flows as u64,
            next: page.next.map(|id| id.to_string()).unwrap_or_default(),
            flows: page
                .flows
                .into_iter()
                .map(|f| pb::PluginUpgradeFlow {
                    id: f.id.to_string(),
                    name: f.name,
                    folder: f.folder,
                    draft_version: f.draft_version,
                    published_version: f.published_version.unwrap_or_default(),
                    archived: f.archived,
                    snapshot: f.snapshot,
                    draft_nodes: f.draft_nodes,
                    published_nodes: f.published_nodes,
                    placements: f.placements,
                    nodes: f
                        .nodes
                        .into_iter()
                        .map(|n| pb::PluginUpgradePlacement {
                            id: n.id,
                            name: n.name,
                            source: n.source,
                            draft: n.draft,
                            published: n.published,
                            disabled: n.disabled,
                            published_disabled: n.published_disabled,
                            published_name: n.published_name,
                        })
                        .collect(),
                })
                .collect(),
        }))
    }

    async fn preview_built_in_upgrade(
        &self,
        req: Request<pb::PreviewBuiltInUpgradeRequest>,
    ) -> Result<Response<pb::PreviewBuiltInUpgradeResponse>, Status> {
        auth::require_scope(&req, Scope::FlowsRead)?;
        let input = req.into_inner();
        if input.config_json.len() > 1024 * 1024 {
            return Err(Status::invalid_argument("node configuration exceeds 1 MiB"));
        }
        let registry = &self.state.registry;
        if registry.lookup(&input.r#type, Some(input.source)).is_none()
            || registry.lookup(&input.r#type, Some(input.target)).is_none()
        {
            return Err(Status::invalid_argument("unknown built-in version"));
        }
        let mut config = serde_json::from_str(&input.config_json)
            .map_err(|_| Status::invalid_argument("invalid node configuration"))?;
        let change =
            builtin_upgrade::migrate(&input.r#type, input.source, input.target, &mut config)
                .map_err(app_err)?;
        Ok(Response::new(pb::PreviewBuiltInUpgradeResponse {
            config_json: config.to_string(),
            change,
        }))
    }

    async fn review_built_in_upgrade(
        &self,
        req: Request<pb::ReviewBuiltInUpgradeRequest>,
    ) -> Result<Response<pb::ReviewBuiltInUpgradeResponse>, Status> {
        super::require_behavior_client(&req, self.state.registry.versioned_writes())?;
        let tenant = auth::require_scope(&req, Scope::FlowsRead)?.tenant_id;
        let registry = self.state.tenant_nodes_nonblocking(tenant, None).await?;
        let result = builtin_upgrade::review(
            &self.state.pool,
            &registry,
            tenant,
            built_in_request(req.into_inner()),
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::ReviewBuiltInUpgradeResponse {
            changes: result.changes.into_iter().collect(),
            review: result.review,
        }))
    }

    async fn apply_built_in_upgrade(
        &self,
        req: Request<pb::ApplyBuiltInUpgradeRequest>,
    ) -> Result<Response<pb::ApplyBuiltInUpgradeResponse>, Status> {
        super::require_behavior_client(&req, self.state.registry.versioned_writes())?;
        auth::require_scope(&req, Scope::FlowsRead)?;
        auth::require_scope(&req, Scope::CredentialsRead)?;
        let caller = auth::require_scope(&req, Scope::FlowsWrite)?;
        let tenant = caller.tenant_id;
        let authority = caller.internal_table_authority();
        let input = req.into_inner();
        let request = input
            .request
            .ok_or_else(|| Status::invalid_argument("request required"))?;
        let registry = self.state.tenant_nodes_nonblocking(tenant, None).await?;
        let draft_version = builtin_upgrade::apply(
            &self.state.pool,
            &registry,
            tenant,
            builtin_upgrade::Apply {
                request: built_in_request(request),
                review: input.review,
            },
            authority,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::ApplyBuiltInUpgradeResponse {
            draft_version,
        }))
    }

    async fn apply_plugin_upgrade(
        &self,
        req: Request<pb::ApplyPluginUpgradeRequest>,
    ) -> Result<Response<pb::ApplyPluginUpgradeResponse>, Status> {
        super::require_behavior_client(&req, self.state.registry.versioned_writes())?;
        auth::require_scope(&req, Scope::FlowsRead)?;
        auth::require_scope(&req, Scope::CredentialsRead)?;
        let caller = auth::require_scope(&req, Scope::FlowsWrite)?;
        let tenant = caller.tenant_id;
        let authority = caller.internal_table_authority();
        let input = req.into_inner();
        let registry = self.state.tenant_nodes_nonblocking(tenant, None).await?;
        let result = upgrade::review(
            &self.state.pool,
            &registry,
            tenant,
            upgrade::Request {
                flow_id: input.flow_id,
                draft_version: input.draft_version,
                selection: upgrade_selection(input.selection)?,
            },
            None,
            Some((authority, input.review)),
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::ApplyPluginUpgradeResponse {
            draft_version: result
                .saved_version
                .ok_or_else(|| Status::internal("missing saved revision"))?,
        }))
    }

    async fn review_plugin_upgrade(
        &self,
        req: Request<pb::ReviewPluginUpgradeRequest>,
    ) -> Result<Response<pb::ReviewPluginUpgradeResponse>, Status> {
        super::require_behavior_client(&req, self.state.registry.versioned_writes())?;
        let principal = auth::require_scope(&req, Scope::FlowsRead)?;
        let tenant = principal.tenant_id;
        let members = principal.allows(Scope::FlowsWrite);
        let input = req.into_inner();
        let flow = input
            .flow
            .ok_or_else(|| Status::invalid_argument("flow required"))?;
        if !members
            && wormation_db::packages::membership(&self.state.pool, tenant, parse_id(&flow.id)?)
                .await
                .map_err(db_err)?
                .is_some()
        {
            return Err(Status::permission_denied(
                "package member inspection requires flow write access",
            ));
        }
        let definition = (!input.saved_draft)
            .then(|| definition_from_pb(&flow))
            .transpose()?;
        let selection = upgrade_selection(input.selection)?;
        let registry = if input.saved_draft {
            self.state.tenant_nodes_nonblocking(tenant, None).await?
        } else {
            self.state.tenant_nodes(tenant, None).await?
        };
        let result = upgrade::review(
            &self.state.pool,
            &registry,
            tenant,
            upgrade::Request {
                flow_id: flow.id,
                draft_version: flow.draft_version,
                selection,
            },
            definition,
            None,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::ReviewPluginUpgradeResponse {
            candidates: result
                .candidates
                .into_iter()
                .map(|c| pb::PluginUpgradeCandidate {
                    node_id: c.node_id,
                    source: c.source,
                    package: c.package,
                    version: c.version,
                    target: c.target,
                    target_version: c.target_version,
                    enabled: c.enabled,
                    recommended: c.recommended,
                    origin: c.origin,
                    target_origin: c.target_origin,
                })
                .collect(),
            diagnostics: result
                .diagnostics
                .into_iter()
                .map(|d| pb::PluginUpgradeDiagnostic {
                    node_id: d.node_id,
                    status: d.status,
                    reasons: d.reasons,
                    changes: d.changes,
                })
                .collect(),
            patch: result
                .patch
                .into_iter()
                .map(|p| pb::PluginUpgradeSelection {
                    node_id: p.node_id,
                    source: p.source,
                    target: p.target,
                    config_json: p.config.map(|v| v.to_string()),
                })
                .collect(),
            review: result.review,
        }))
    }

    async fn list_native_references(
        &self,
        req: Request<pb::ListNativeReferencesRequest>,
    ) -> Result<Response<pb::ListNativeReferencesResponse>, Status> {
        auth::require_scope(&req, Scope::FlowsRead)?;
        auth::require_scope(&req, Scope::FlowsWrite)?;
        let tenant = auth::require_scope(&req, Scope::RunsRead)?.tenant_id;
        let page = wormation_app::native_retirement::list(
            &self.state.pool,
            &self.state.registry,
            tenant,
            &req.get_ref().cursor,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::ListNativeReferencesResponse {
            documents: page.documents,
            next_cursor: page.next_cursor,
            references: page
                .references
                .into_iter()
                .map(|r| pb::NativeReference {
                    source: r.source,
                    object_id: r.object_id.to_string(),
                    revision: r.revision,
                    member: r.member.map(|id| id.to_string()).unwrap_or_default(),
                    node_id: r.node_id,
                    kind: r.kind,
                    behavior: r.behavior,
                    implicit: r.implicit,
                    status: r.status.into(),
                    action: r.action.into(),
                    editable: r.editable,
                })
                .collect(),
        }))
    }

    async fn review_plugin_replacement(
        &self,
        req: Request<pb::ReviewPluginReplacementRequest>,
    ) -> Result<Response<pb::ReviewPluginReplacementResponse>, Status> {
        use wormation_app::plugin_replacement::{Selection, review};
        super::require_behavior_client(&req, self.state.registry.versioned_writes())?;
        auth::require_scope(&req, Scope::FlowsRead)?;
        auth::require_scope(&req, Scope::CredentialsRead)?;
        let caller = auth::require_scope(&req, Scope::FlowsWrite)?;
        let registry = self.state.tenant_nodes(caller.tenant_id, None).await?;
        let input = req.get_ref();
        let result = review(
            &self.state.pool,
            &registry,
            caller.tenant_id,
            caller.internal_table_authority(),
            Selection {
                flow_id: input.flow_id.clone(),
                node_id: input.node_id.clone(),
                draft_version: input.draft_version,
                credential_id: input.credential_id.clone(),
                review: input.review.clone(),
            },
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::ReviewPluginReplacementResponse {
            source: result.source,
            behavior_version: result.behavior_version,
            target: result.target.into(),
            required_type: result.required_type.into(),
            previous_credential: result.previous_credential,
            credential: result.credential,
            blockers: result.blockers,
            review: result.review,
            draft_version: result.draft_version,
            notes: result.notes,
        }))
    }

    async fn list_node_types(
        &self,
        req: Request<pb::ListNodeTypesRequest>,
    ) -> Result<Response<pb::ListNodeTypesResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let registry = self.state.tenant_nodes_nonblocking(tenant, None).await?;
        let can_read = auth::principal(&req)?.allows(Scope::CredentialsRead);
        let describe = |mut d: wormation_nodes::NodeDescriptor| {
            wormation_plugin_host::protected::restrict_catalog(&mut d.config_schema, can_read);
            node_type_to_pb(d)
        };
        Ok(Response::new(pb::ListNodeTypesResponse {
            retired_integrations: wormation_app::native_retirement::retired()
                .map(|(kind, _)| kind.to_owned())
                .collect(),
            guided_replacements: wormation_app::plugin_replacement::RELEASES
                .iter()
                .map(|release| release.native.to_owned())
                .collect(),
            types: if req.get_ref().include_behavior_versions && registry.versioned_writes() {
                let mut descriptors = registry.versioned_descriptors();
                let gated = wormation_app::flows::gate_catalog(&self.state.pool, &mut descriptors)
                    .await
                    .map_err(app_err)?;
                descriptors
                    .into_iter()
                    .map(|(d, version, default)| {
                        let gated = gated.contains(&d.kind.as_ref());
                        let mut ty = describe(d);
                        ty.behavior_version = version;
                        ty.insertion_default = default && ty.replacement.is_empty();
                        ty.deprecated = !ty.replacement.is_empty() || (!default && !gated);
                        ty
                    })
                    .collect()
            } else {
                registry
                    .descriptors()
                    .into_iter()
                    .filter(|node| node.kind != wormation_engine::cache::KIND)
                    .map(describe)
                    .collect()
            },
        }))
    }

    async fn inspect_node_configs(
        &self,
        req: Request<pb::InspectNodeConfigsRequest>,
    ) -> Result<Response<pb::InspectNodeConfigsResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let input = req.into_inner();
        let mut definition = wormation_engine::FlowDefinition::default();
        let mut warnings = std::collections::HashMap::new();
        for node in input.nodes {
            match super::convert::node_from_pb(&node) {
                Ok(node) => definition.nodes.push(node),
                Err(error) => {
                    warnings.insert(node.id, error.message().to_owned());
                }
            }
        }
        let kinds = definition
            .nodes
            .iter()
            .map(|node| node.kind.as_str())
            .collect();
        let registry = self.state.tenant_nodes(tenant, Some(&kinds)).await?;
        let permit = self
            .state
            .node_preview_slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| Status::resource_exhausted("node inspection busy"))?;
        warnings.extend(
            wormation_app::node_diagnostics::credentials_for_nodes(
                &self.state.pool,
                tenant,
                &registry,
                definition.nodes.iter(),
            )
            .await
            .map_err(app_err)?,
        );
        let warnings = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            for node in &definition.nodes {
                if !warnings.contains_key(&node.id)
                    && let Err(message) =
                        wormation_app::node_diagnostics::check_config(&registry, node)
                {
                    warnings.insert(node.id.clone(), message);
                }
            }
            warnings
        })
        .await
        .map_err(|_| Status::internal("could not inspect node configurations"))?;
        Ok(Response::new(pb::InspectNodeConfigsResponse { warnings }))
    }

    async fn inspect_node_ports(
        &self,
        req: Request<pb::InspectNodePortsRequest>,
    ) -> Result<Response<pb::InspectNodePortsResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let input = req.into_inner();
        let kinds = [input.r#type.as_str()].into_iter().collect();
        let registry = self.state.tenant_nodes(tenant, Some(&kinds)).await?;
        let node = registry
            .lookup(&input.r#type, input.behavior_version)
            .ok_or_else(|| Status::not_found("unknown node type"))?;
        if input.config_json.len() > 1024 * 1024 {
            return Err(Status::invalid_argument("node configuration exceeds 1 MiB"));
        }
        let config = if input.config_json.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::from_str(&input.config_json).map_err(|error| {
                Status::invalid_argument(format!("invalid config JSON: {error}"))
            })?
        };
        let permit = self
            .state
            .node_preview_slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| Status::resource_exhausted("too many node port requests"))?;
        let ports = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            // The decision editor needs ports before the credential, model and
            // questions are complete. InspectNodeConfigs still reports those errors.
            if (input.behavior_version.is_some() || input.r#type == "core.internal_table")
                && !matches!(input.r#type.as_str(), "ai.yesNo" | "ai.decide")
            {
                node.check_config(&config)
                    .map_err(Status::invalid_argument)?;
            }
            Ok::<_, Status>(pb::InspectNodePortsResponse {
                inputs: node.input_ports(&config),
                outputs: node.output_ports(&config),
            })
        })
        .await
        .map_err(|_| Status::internal("could not inspect node ports"))??;
        Ok(Response::new(ports))
    }

    async fn rotate_legacy_webhook_secret(
        &self,
        req: Request<pb::RotateLegacyWebhookSecretRequest>,
    ) -> Result<Response<pb::RotateLegacyWebhookSecretResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let flow = parse_id(&req.get_ref().flow_id)?;
        let secret = hex::encode(rand::random::<[u8; 32]>());
        let digest = Sha256::digest(secret.as_bytes());
        if !triggers::rotate_legacy_secret(&self.state.pool, tenant, flow, &digest)
            .await
            .map_err(db_err)?
        {
            return Err(Status::not_found("flow not found"));
        }
        Ok(Response::new(pb::RotateLegacyWebhookSecretResponse {
            secret,
        }))
    }

    async fn list_schedules(
        &self,
        req: Request<pb::ListSchedulesRequest>,
    ) -> Result<Response<pb::ListSchedulesResponse>, Status> {
        use wormation_app::schedules;
        let tenant = auth::tenant(&req)?;
        if !req.get_ref().activity.is_empty() {
            auth::require_scope(&req, Scope::RunsRead)?;
        }
        let input = req.into_inner();
        let page = schedules::list(
            &self.state.pool,
            tenant,
            schedules::Query {
                search: input.search,
                state: input.state,
                flow_id: input.flow_id,
                node_id: input.node_id,
                cursor: input.cursor,
                limit: input.limit,
                from: input.from,
                to: input.to,
                timezone: input.timezone,
                granularity: input.granularity,
                activity: input.activity,
                outcome: input.outcome,
            },
        )
        .await
        .map_err(app_err)?;
        let bucket = |b: schedules::Bucket| pb::ScheduleBucket {
            first_at: b.first_at,
            until: b.until,
            count: b.count,
            outcomes: b.outcomes,
        };
        Ok(Response::new(pb::ListSchedulesResponse {
            history_available: page.history_available,
            history_expired: page.history_expired,
            incomplete_intervals: page.incomplete_intervals,
            executions: page
                .executions
                .into_iter()
                .map(|r| pb::ScheduledRun {
                    id: r.id,
                    created_at: r.created_at,
                    status: r.status,
                    elapsed_seconds: r.elapsed_seconds,
                    node_name: r.node_name,
                })
                .collect(),
            next_cursor: page.next_cursor,
            server_time: page.server_time,
            incomplete: page.incomplete,
            schedules: page
                .schedules
                .into_iter()
                .map(|s| pb::PublishedSchedule {
                    flow_id: s.flow_id,
                    flow_name: s.flow_name,
                    version: s.version,
                    draft_version: s.draft_version,
                    in_draft: s.in_draft,
                    node_id: s.node_id,
                    node_name: s.node_name,
                    expression: s.expression,
                    timezone: s.timezone,
                    inherited: s.inherited,
                    missed: s.missed.into(),
                    state: s.state.into(),
                    next_fire_at: s.next_fire_at,
                    next_from: s.next_from,
                    starts: s.starts.into_iter().map(bucket).collect(),
                    runs: s.runs.into_iter().map(bucket).collect(),
                })
                .collect(),
        }))
    }

    async fn list_webhook_endpoints(
        &self,
        req: Request<pb::ListWebhookEndpointsRequest>,
    ) -> Result<Response<pb::ListWebhookEndpointsResponse>, Status> {
        let principal = auth::principal(&req)?.clone();
        super::webhook_endpoints::list(&self.state, &principal, req.into_inner())
            .await
            .map(Response::new)
    }

    async fn get_flow_triggers(
        &self,
        req: Request<pb::GetFlowTriggersRequest>,
    ) -> Result<Response<pb::GetFlowTriggersResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let flow = parse_id(&req.get_ref().flow_id)?;
        let pool = &self.state.pool;
        let status = application::trigger_status(pool, tenant, flow)
            .await
            .map_err(app_err)?;
        let slug = triggers::tenant_slug(pool, tenant)
            .await
            .map_err(db_err)?
            .ok_or_else(|| Status::not_found("tenant not found"))?;
        let mut webhooks =
            super::webhook_endpoints::for_flow(&self.state, auth::principal(&req)?, flow).await?;
        let registrations = status
            .registrations
            .into_iter()
            .map(|r| pb::TriggerRegistration {
                webhook: webhooks
                    .iter()
                    .position(|endpoint| endpoint.node_id == r.node_id)
                    .map(|index| webhooks.swap_remove(index)),
                node_id: r.node_id,
                path: if matches!(
                    r.kind.as_str(),
                    "webhook" | wormation_triggers::github::REGISTRATION
                ) {
                    r.key
                } else {
                    String::new()
                },
                delivery_health: matches!(
                    r.kind.as_str(),
                    wormation_triggers::github::REGISTRATION
                        | wormation_triggers::callback::REGISTRATION
                )
                .then(|| pb::WebhookDeliveryHealth {
                    last_received_at: super::convert::time(r.delivery.delivery_received_at),
                    outcome: r.delivery.delivery_outcome.unwrap_or_default(),
                }),
                kind: r.kind,
                next_fire_at: super::convert::time(r.next_fire_at),
                stream_health: r.stream.map(|stream| stream_health(stream.0)),
                poll_health: r.is_poll.then(|| pb::EventPollHealth {
                    outcome: match r.poll.outcome {
                        None => pb::EventPollOutcome::Unspecified,
                        Some(Outcome::NoRuns) => pb::EventPollOutcome::NoRuns,
                        Some(Outcome::RunsEnqueued) => pb::EventPollOutcome::RunsEnqueued,
                        Some(Outcome::SourceError) => pb::EventPollOutcome::SourceError,
                        Some(Outcome::TimedOut) => pb::EventPollOutcome::TimedOut,
                    } as i32,
                    last_attempt_at: super::convert::time(r.poll.last_attempt_at),
                    last_success_at: super::convert::time(r.poll.last_success_at),
                    next_poll_at: super::convert::time(r.poll.next_poll_at),
                    in_progress: r.poll.in_progress,
                    overdue: r.poll.overdue,
                    previously_polled: r.poll.previously_polled,
                }),
            })
            .collect();
        Ok(Response::new(pb::GetFlowTriggersResponse {
            tenant_slug: slug,
            registrations,
            active: status.active,
        }))
    }

    async fn listen_for_webhook(
        &self,
        req: Request<pb::ListenForWebhookRequest>,
    ) -> Result<Response<pb::ListenForWebhookResponse>, Status> {
        super::require_behavior_client(&req, self.state.registry.versioned_writes())?;
        let caller = auth::principal(&req)?;
        let (tenant, user) = (caller.tenant_id, auth::session_user(&req)?);
        let table_authority = caller.internal_table_authority();
        let req = req.into_inner();
        let flow = parse_id(&req.flow_id)?;
        let draft = req
            .draft
            .ok_or_else(|| Status::invalid_argument("draft is required"))?;
        let definition = definition_from_pb(&draft)?;
        let settings = draft.settings.as_ref().map(settings_from_pb).transpose()?;
        let kinds = definition
            .nodes
            .iter()
            .map(|node| node.kind.as_str())
            .collect();
        let registry = self.state.tenant_nodes(tenant, Some(&kinds)).await?;
        application::validate(&registry, &definition).map_err(app_err)?;
        application::require_capabilities(&self.state.pool, &definition)
            .await
            .map_err(app_err)?;
        wormation_app::internal_tables::check_execution(
            &self.state.pool,
            tenant,
            &definition,
            table_authority.access,
        )
        .await
        .map_err(app_err)?;
        let node = definition
            .select_trigger(&registry, Some(&req.node_id))
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
        if node.kind != wormation_triggers::WEBHOOK {
            return Err(Status::invalid_argument("select a Webhook trigger"));
        }
        let config = wormation_triggers::Webhook::parse(&node.config)
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
        let pool = &self.state.pool;
        flows::validate_error_flow(pool, tenant, Some(flow), settings.as_ref())
            .await
            .map_err(db_err)?;
        let slug = triggers::tenant_slug(pool, tenant)
            .await
            .map_err(db_err)?
            .ok_or_else(|| Status::not_found("tenant not found"))?;
        let token = hex::encode(rand::random::<[u8; 32]>());
        let hash = Sha256::digest(token.as_bytes());
        let id = triggers::listen(
            pool,
            triggers::Listen {
                tenant,
                user,
                flow,
                node: &node.id,
                config: &config,
                token_hash: &hash,
                definition: &definition,
                settings: settings.as_ref(),
                table_authority,
            },
        )
        .await
        .map_err(db_err)?
        .ok_or_else(|| Status::not_found("flow not found"))?;
        Ok(Response::new(pb::ListenForWebhookResponse {
            listener_id: id.to_string(),
            path: format!("/webhook-test/{slug}/{token}/{}", config.path),
        }))
    }

    async fn get_webhook_listener(
        &self,
        req: Request<pb::GetWebhookListenerRequest>,
    ) -> Result<Response<pb::GetWebhookListenerResponse>, Status> {
        let caller = auth::principal(&req)?;
        let id = parse_id(&req.get_ref().listener_id)?;
        let run = triggers::listener_status(
            &self.state.pool,
            caller.tenant_id,
            auth::session_user(&req)?,
            id,
        )
        .await
        .map_err(db_err)?
        .ok_or_else(|| Status::not_found("webhook listener expired"))?;
        Ok(Response::new(pb::GetWebhookListenerResponse {
            run_id: run.map(|id| id.to_string()).unwrap_or_default(),
        }))
    }

    async fn cancel_webhook_listener(
        &self,
        req: Request<pb::CancelWebhookListenerRequest>,
    ) -> Result<Response<pb::CancelWebhookListenerResponse>, Status> {
        let caller = auth::principal(&req)?;
        let id = parse_id(&req.get_ref().listener_id)?;
        triggers::cancel_listener(
            &self.state.pool,
            caller.tenant_id,
            auth::session_user(&req)?,
            id,
        )
        .await
        .map_err(db_err)?;
        Ok(Response::new(pb::CancelWebhookListenerResponse {}))
    }

    async fn prepare_trigger_sample(
        &self,
        req: Request<pb::PrepareTriggerSampleRequest>,
    ) -> Result<Response<pb::PrepareTriggerSampleResponse>, Status> {
        super::require_behavior_client(&req, self.state.registry.versioned_writes())?;
        use pb::prepare_trigger_sample_request::Action;
        use wormation_app::trigger_samples as samples;

        let caller = super::trigger_sample::caller(auth::principal(&req)?)?;
        let req = req.into_inner();
        let draft = req
            .draft
            .ok_or_else(|| Status::invalid_argument("the draft canvas is required"))?;
        let definition = definition_from_pb(&draft)?;
        let settings = draft.settings.as_ref().map(settings_from_pb).transpose()?;
        let action = match req.action {
            Some(Action::GenerateExample(true)) => samples::Action::Generate,
            Some(Action::ExampleJson(input)) => {
                if input.len() > wormation_triggers::sample::MAX_BYTES {
                    return Err(Status::resource_exhausted("sample exceeds 256 KiB"));
                }
                samples::Action::Example(
                    serde_json::from_str(&input)
                        .map_err(|_| Status::invalid_argument("invalid sample JSON"))?,
                )
            }
            Some(Action::Capture(true)) => samples::Action::Capture,
            Some(Action::RetainedRunId(id)) => samples::Action::Retained(parse_id(&id)?),
            _ => return Err(Status::invalid_argument("choose a trigger sample action")),
        };
        let prepared = samples::prepare(
            &self.state.pool,
            caller,
            samples::Draft {
                flow: parse_id(&req.flow_id)?,
                definition: &definition,
                trigger: &req.trigger_node_id,
                settings: settings.as_ref(),
            },
            action,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::PrepareTriggerSampleResponse {
            sample: Some(super::trigger_sample::into_pb(prepared.sample)),
            webhook_path: prepared.webhook_path.unwrap_or_default(),
        }))
    }

    async fn get_trigger_sample(
        &self,
        req: Request<pb::GetTriggerSampleRequest>,
    ) -> Result<Response<pb::GetTriggerSampleResponse>, Status> {
        let caller = super::trigger_sample::caller(auth::principal(&req)?)?;
        let sample = wormation_app::trigger_samples::get(
            &self.state.pool,
            caller,
            parse_id(&req.get_ref().sample_id)?,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::GetTriggerSampleResponse {
            sample: Some(super::trigger_sample::into_pb(sample)),
        }))
    }

    async fn cancel_trigger_sample(
        &self,
        req: Request<pb::CancelTriggerSampleRequest>,
    ) -> Result<Response<pb::CancelTriggerSampleResponse>, Status> {
        let caller = super::trigger_sample::caller(auth::principal(&req)?)?;
        wormation_app::trigger_samples::cancel(
            &self.state.pool,
            caller,
            parse_id(&req.get_ref().sample_id)?,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::CancelTriggerSampleResponse {}))
    }

    async fn list_expression_functions(
        &self,
        req: Request<pb::ListExpressionFunctionsRequest>,
    ) -> Result<Response<pb::ListExpressionFunctionsResponse>, Status> {
        auth::principal(&req)?;
        Ok(Response::new(super::expressions::catalog()))
    }

    async fn preview_mapping(
        &self,
        req: Request<pb::PreviewMappingRequest>,
    ) -> Result<Response<pb::PreviewMappingResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let input = req.into_inner();
        let config = serde_json::from_str(&input.config_json)
            .map_err(|_| Status::invalid_argument("invalid mapping"))?;
        let rows = serde_json::from_str(&input.rows_json)
            .map_err(|_| Status::invalid_argument("invalid rows"))?;
        let zone =
            super::expressions::draft_timezone(&self.state.pool, tenant, input.timezone.as_deref())
                .await?;
        let results = wormation_app::mapping::preview_in_zone(config, rows, zone)
            .await
            .map_err(app_err)?;
        Ok(Response::new(pb::PreviewMappingResponse {
            results_json: results.to_string(),
        }))
    }

    async fn suggest_mapping(
        &self,
        req: Request<pb::SuggestMappingRequest>,
    ) -> Result<Response<pb::SuggestMappingResponse>, Status> {
        let input = req.get_ref();
        let fields = serde_json::from_str(&input.fields_json)
            .map_err(|_| Status::invalid_argument("invalid fields"))?;
        let suggestions = wormation_app::mapping::suggest(
            &self.state.pool,
            auth::tenant(&req)?,
            auth::session_user(&req)?,
            parse_id(&input.flow_id)?,
            fields,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::SuggestMappingResponse {
            suggestions_json: suggestions.to_string(),
        }))
    }

    async fn preview_document(
        &self,
        req: Request<pb::PreviewDocumentRequest>,
    ) -> Result<Response<pb::PreviewDocumentResponse>, Status> {
        auth::tenant(&req)?;
        let input = req.into_inner();
        let mut config = serde_json::json!({"format":input.format});
        for (key, value) in [
            ("outputFormat", input.output_format),
            ("targetFormat", input.target_format),
            ("targetXmlShape", input.target_xml_shape),
        ] {
            if !value.is_empty() {
                config[key] = value.into();
            }
        }
        let result = wormation_app::document_preview::preview(config, input.text)
            .await
            .map_err(Status::invalid_argument)?;
        Ok(Response::new(pb::PreviewDocumentResponse {
            data_json: result["data"]["text"].as_str().unwrap_or_default().into(),
            data_truncated: result["data"]["truncated"] == true,
            output_json: result["output"]["text"].as_str().unwrap_or_default().into(),
            output_truncated: result["output"]["truncated"] == true,
            error: result["error"].as_str().unwrap_or_default().into(),
        }))
    }

    async fn preview_expression(
        &self,
        req: Request<pb::PreviewExpressionRequest>,
    ) -> Result<Response<pb::PreviewExpressionResponse>, Status> {
        if !req.get_ref().run_id.is_empty() {
            auth::require_scope(&req, wormation_auth::Scope::RunsRead)?;
        }
        let tenant = auth::tenant(&req)?;
        let allowed = auth::principal(&req)?.allows(wormation_auth::Scope::KvRead);
        super::expressions::preview(&self.state.pool, tenant, allowed, req.into_inner())
            .await
            .map(Response::new)
    }
}

fn stream_health(health: wormation_db::stream_triggers::Health) -> pb::EventStreamHealth {
    use pb::{EventStreamProblem as PbProblem, EventStreamStatus as PbStatus};
    use wormation_db::stream_triggers::{Problem, Status};
    pb::EventStreamHealth {
        status: match health.status {
            Status::Waiting => PbStatus::Waiting,
            Status::Connecting => PbStatus::Connecting,
            Status::Connected => PbStatus::Connected,
            Status::Reconnecting => PbStatus::Reconnecting,
            Status::Failed => PbStatus::Failed,
            Status::Stopped => PbStatus::Stopped,
        } as i32,
        problem: match health.problem {
            None => PbProblem::Unspecified,
            Some(Problem::Credential) => PbProblem::Credential,
            Some(Problem::Address) => PbProblem::Address,
            Some(Problem::Network) => PbProblem::Network,
            Some(Problem::Response) => PbProblem::Response,
            Some(Problem::Ended) => PbProblem::Ended,
        } as i32,
        http_status: health.http_status.unwrap_or_default().into(),
        connected_at: super::convert::time(health.connected_at),
        last_event_at: super::convert::time(health.last_event_at),
        reconnects: health.reconnects,
        possible_gaps: health.possible_gaps,
        skipped_events: health.skipped_events,
        resumable: health.resumable,
    }
}
