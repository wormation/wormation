mod edits;
mod managers;
mod reports;
use edits::{Edit, configured_secrets};
use std::{collections::BTreeMap, time::Duration};
use wormation_credentials::edit;
use wormation_db::secret_managers;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::DateTime;
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Request, Response, Status};
use wormation_app::{
    agent_library as library, credential_inventory, database_catalog, mcp_servers,
};
use wormation_auth::Scope;
use wormation_credentials::{Address, Error, SealKey, SecretFields, descriptor, oauth, presets};
use wormation_db::{Uuid, credential_jobs, credentials, oauth_apps, webhook_verifiers};

use super::{
    app_err, db_err, parse_id,
    pb::{self, credential_service_server::CredentialService},
};
use crate::{AppState, auth};

const DIFFERENT_CREDENTIAL_KEY: &str = "This credential was saved under a different encryption key. Restore the original key or re-enter the secrets in Credentials.";

pub struct CredentialApi {
    state: AppState,
}

fn skill_access<T>(req: &Request<T>, write: bool) -> Result<(Uuid, Uuid), Status> {
    let p = auth::principal(req)?;
    if !p.allows(Scope::FlowsRead) || (write && !p.allows(Scope::FlowsWrite)) {
        return Err(Status::permission_denied("insufficient flow permissions"));
    }
    let actor = p
        .api_token
        .as_ref()
        .map(|t| t.id)
        .or(p.user_id)
        .ok_or_else(|| Status::permission_denied("missing actor"))?;
    Ok((p.tenant_id, actor))
}

fn skill(s: library::Skill) -> pb::AgentSkill {
    pb::AgentSkill {
        id: s.id.to_string(),
        name: s.name,
        description: s.description,
        instructions: s.instructions,
        aliases: s.aliases,
        purposes: s.purposes,
        revision: s.revision,
        version: s.version,
        archived: s.archived,
        updated_at: s.updated_at.to_rfc3339(),
        folder_id: s.folder_id.map(|id| id.to_string()).unwrap_or_default(),
        folder_path: s.folder_path,
    }
}

fn skill_folder(f: library::folders::Folder) -> pb::AgentSkillFolder {
    pb::AgentSkillFolder {
        id: f.id.to_string(),
        parent_id: f.parent_id.map(|id| id.to_string()).unwrap_or_default(),
        name: f.name,
        path: f.path,
        has_contents: f.has_contents,
    }
}

fn optional_id(id: &str) -> Result<Option<Uuid>, Status> {
    (!id.is_empty()).then(|| parse_id(id)).transpose()
}

enum Schema {
    Builtin(&'static descriptor::CredentialType),
    Plugin(Box<wormation_db::plugins::Grant>),
}

struct Kind<'a> {
    id: &'a str,
    schema: Schema,
}

impl<'a> Kind<'a> {
    async fn lookup_saved(
        pool: &wormation_db::PgPool,
        tenant: Uuid,
        id: &'a str,
    ) -> Result<Self, Status> {
        if let Some(b) = descriptor::saved_only(id) {
            return Ok(Self {
                id,
                schema: Schema::Builtin(b),
            });
        }
        Self::resolve(pool, tenant, id).await
    }

    async fn lookup(
        pool: &wormation_db::PgPool,
        tenant: Uuid,
        id: &'a str,
    ) -> Result<Self, Status> {
        if id.starts_with("plugin:")
            && wormation_db::plugins_dev::saved_only_types(pool, tenant)
                .await
                .map_err(db_err)?
                .iter()
                .any(|ty| ty == id)
        {
            return Err(Status::failed_precondition(
                wormation_db::plugins::GOOGLE_PROVIDER_RETIRED,
            ));
        }
        Self::resolve(pool, tenant, id).await
    }

    async fn resolve(
        pool: &wormation_db::PgPool,
        tenant: Uuid,
        id: &'a str,
    ) -> Result<Self, Status> {
        let schema = if let Some(b) = descriptor::by_id(id) {
            Schema::Builtin(b)
        } else if id.starts_with("plugin:") {
            Schema::Plugin(Box::new(
                wormation_db::plugins::granted_recipe(pool, tenant, id)
                    .await
                    .map_err(db_err)?
                    .ok_or_else(|| {
                        Status::failed_precondition(
                            "plugin credential type is unavailable or not approved",
                        )
                    })?,
            ))
        } else {
            return Err(Status::invalid_argument("unknown credential type"));
        };
        Ok(Self { id, schema })
    }

    fn testable(&self) -> bool {
        match &self.schema {
            Schema::Builtin(b) => b.testable(),
            Schema::Plugin(g) => g.recipe.definition.test_path.is_some(),
        }
    }

    fn required_secrets(&self) -> Vec<&str> {
        match &self.schema {
            Schema::Builtin(b) => b
                .fields
                .iter()
                .filter(|f| f.required && f.secret)
                .map(|f| f.name)
                .collect(),
            Schema::Plugin(g) => g
                .recipe
                .definition
                .fields
                .iter()
                .filter(|f| f.secret)
                .map(|f| f.name.as_str())
                .collect(),
        }
    }

    fn split_with_sources(
        &self,
        fields: credentials::PublicMeta,
        creating: bool,
        references: &wormation_credentials::ExternalFields,
        managed: &secret_managers::Bindings,
        sources: &wormation_credentials::ExternalFields,
        app: bool,
    ) -> Result<(credentials::PublicMeta, SecretFields), Error> {
        match &self.schema {
            Schema::Builtin(b) => {
                let managed: std::collections::BTreeSet<String> = managed.keys().cloned().collect();
                b.split_with_sources(fields, creating, references, &managed, app)
            }
            Schema::Plugin(g) => {
                g.recipe
                    .definition
                    .split_with_app(fields, creating, sources, g.destinations(), app)
            }
        }
    }
}

impl CredentialApi {
    pub fn new(state: AppState) -> Self {
        Self { state }
    }

    fn key(&self) -> Result<&SealKey, Status> {
        self.state.credential_key.as_deref().ok_or_else(|| {
            Status::failed_precondition("the credential encryption public key is not configured")
        })
    }

    fn check_key(&self, credential: &credentials::Metadata) -> Result<(), Status> {
        if self
            .state
            .credential_key
            .as_deref()
            .is_some_and(|key| credential.has_sealed_fields && credential.key_id != key.id())
        {
            return Err(Status::failed_precondition(DIFFERENT_CREDENTIAL_KEY));
        }
        Ok(())
    }
}

fn grpc_definition(definition: wormation_integrations::grpc::Definition) -> pb::GrpcDefinition {
    pb::GrpcDefinition {
        descriptor: definition.descriptor,
        methods: definition
            .methods
            .into_iter()
            .map(|method| pb::GrpcMethod {
                name: method.name,
                streaming: method.streaming,
            })
            .collect(),
        message_json: definition
            .message
            .map(|message| message.to_string())
            .unwrap_or_default(),
    }
}

fn builtin_type(kind: &descriptor::CredentialType) -> pb::CredentialType {
    pb::CredentialType {
        r#type: kind.id.into(),
        authorization_code: kind.id == oauth::AUTHORIZATION_CODE,
        display_name: kind.label.into(),
        testable: kind.testable(),
        supports_external_fields: kind.allows_external_fields(),
        supports_managed_fields: kind.allows_managed_fields(),
        fields: kind
            .fields
            .iter()
            .map(|field| {
                let (policy, reason) = edit::builtin(kind.id, field.name).wire();
                pb::CredentialField {
                    name: field.name.into(),
                    label: field.label.into(),
                    edit_policy: policy.into(),
                    lock_reason: reason.into(),
                    secret: field.secret,
                    required: field.required,
                    ..Default::default()
                }
            })
            .collect(),
        ..Default::default()
    }
}

fn plugin_types(
    mut versions: Vec<wormation_db::plugins::Version>,
    saved_only: bool,
) -> Vec<pb::CredentialType> {
    let mut types = Vec::new();
    versions.retain(|version| version.legacy_google() == saved_only);
    // Linked consumers share the types of their provider. List each type
    // once, from the provider if it is linked too.
    versions.sort_by_key(|v| v.version == "dev" && !v.kinds.is_empty());
    let mut provider_types = std::collections::HashMap::new();
    for version in &versions {
        if version.kinds.is_empty()
            && version.version != "dev"
            && let Some(pin) = &version.provider_pin
        {
            for (id, recipe) in &version.credential_recipes {
                if recipe.definition.auth.selectable_access() {
                    provider_types.insert((pin.clone(), recipe.definition.id.clone()), id.clone());
                }
            }
        }
    }
    let mut linked = std::collections::HashSet::new();
    for version in versions {
        let retired = version.requires_retired_operation();
        for (id, recipe) in version.credential_recipes {
            if version.version == "dev" && !linked.insert(id.clone()) {
                continue;
            }
            let d = recipe.definition;
            let credential_provider = version.kinds.is_empty();
            let unavailable = retired
                || (!version.enabled && !credential_provider)
                || !version.approved_types.contains(&id)
                || !d.granted(wormation_credentials::plugin::Destinations {
                    hosts: &version.approved_hosts,
                    from_credentials: version.hosts_from_credentials,
                });
            types.push(pb::CredentialType {
                oauth_app_provider: d.oauth_app_provider().unwrap_or_default().into(),
                provider_type: version
                    .provider_pin
                    .as_ref()
                    .filter(|_| !credential_provider && version.version != "dev")
                    .and_then(|pin| provider_types.get(&(pin.clone(), d.id.clone())))
                    .cloned()
                    .unwrap_or_default(),
                authorization_code: d.requires_consent() && !unavailable,
                credential_provider,
                r#type: id,
                display_name: format!(
                    "{} · {}{} {}{}",
                    d.label,
                    if credential_provider {
                        "Provider: "
                    } else {
                        ""
                    },
                    version.package,
                    version.version,
                    if unavailable {
                        " (unavailable)"
                    } else if saved_only {
                        " (legacy)"
                    } else {
                        ""
                    }
                ),
                fields: d
                    .credential_origin()
                    .then(|| {
                        let url = d.service_url.clone().unwrap_or_default();
                        pb::CredentialField {
                            name: wormation_credentials::plugin::ORIGIN_FIELD.into(),
                            edit_policy: edit::Policy::Destination.wire().0.into(),
                            label: url.label.unwrap_or_else(|| "Service URL".into()),
                            secret: false,
                            required: true,
                            description: url.description.unwrap_or_default(),
                            placeholder: url.placeholder.unwrap_or_default(),
                            ..Default::default()
                        }
                    })
                    .into_iter()
                    .chain(d.fields.iter().map(|f| {
                        let (policy, reason) = edit::plugin(&d.auth, &f.name, f.secret).wire();
                        pb::CredentialField {
                            name: f.name.clone(),
                            label: f.label.clone(),
                            edit_policy: policy.into(),
                            lock_reason: reason.into(),
                            secret: f.secret,
                            required: f.required,
                            options: f
                                .options
                                .iter()
                                .map(|o| pb::CredentialFieldOption {
                                    value: o.value.clone(),
                                    label: o.label.clone(),
                                })
                                .collect(),
                            default_value: f.default.clone().unwrap_or_default(),
                            description: f.description.clone().unwrap_or_default(),
                            placeholder: f.placeholder.clone().unwrap_or_default(),
                        }
                    }))
                    .collect(),
                testable: !unavailable && d.test_path.is_some(),
                supports_external_fields: true,
                supports_managed_fields: true,
                plugin_package: version.package.clone(),
                plugin_version: version.version.clone(),
                plugin_hosts: if d.credential_origin() {
                    version.approved_hosts.clone()
                } else {
                    Vec::new()
                },
                plugin_any_host: d.credential_origin() && version.hosts_from_credentials,
                plugin_origin: d.origin.unwrap_or_default(),
                unavailable,
            });
        }
    }
    types
}

fn legacy_edit_type(row: &credentials::Metadata) -> Option<pb::CredentialType> {
    let kind = descriptor::saved_only(&row.kind).or_else(|| {
        row.public_meta.get(presets::PRESET_ID_FIELD)?;
        descriptor::by_id(&row.kind)
    })?;
    let mut schema = builtin_type(kind);
    for field in &mut schema.fields {
        if edit::fixed(&row.public_meta, &field.name) {
            field.edit_policy = "locked".into();
            field.lock_reason = "This setting is fixed by the original service preset.".into();
        }
    }
    Some(schema)
}

#[tonic::async_trait]
impl CredentialService for CredentialApi {
    async fn get_ai_overview(
        &self,
        req: Request<pb::GetAiOverviewRequest>,
    ) -> Result<Response<pb::GetAiOverviewResponse>, Status> {
        let report = wormation_app::ai_reports::read(
            &self.state.pool,
            auth::tenant(&req)?,
            reports::View::Overview,
            Default::default(),
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(reports::overview(report)))
    }

    async fn list_used_models(
        &self,
        req: Request<pb::ListUsedModelsRequest>,
    ) -> Result<Response<pb::ListUsedModelsResponse>, Status> {
        let page = self
            .report(
                auth::tenant(&req)?,
                reports::View::Models,
                req.into_inner().query,
            )
            .await?;
        Ok(Response::new(pb::ListUsedModelsResponse {
            page: Some(page),
        }))
    }

    async fn list_ai_model_references(
        &self,
        req: Request<pb::ListAiModelReferencesRequest>,
    ) -> Result<Response<pb::ListAiModelReferencesResponse>, Status> {
        let page = self
            .report(
                auth::tenant(&req)?,
                reports::View::References,
                req.into_inner().query,
            )
            .await?;
        Ok(Response::new(pb::ListAiModelReferencesResponse {
            page: Some(page),
        }))
    }

    async fn get_ai_usage_details(
        &self,
        req: Request<pb::GetAiUsageDetailsRequest>,
    ) -> Result<Response<pb::GetAiUsageDetailsResponse>, Status> {
        let page = self
            .report(
                auth::tenant(&req)?,
                reports::View::Usage,
                req.into_inner().query,
            )
            .await?;
        Ok(Response::new(pb::GetAiUsageDetailsResponse {
            page: Some(page),
        }))
    }

    async fn get_ai_usage(
        &self,
        req: Request<pb::GetAiUsageRequest>,
    ) -> Result<Response<pb::GetAiUsageResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let usage = wormation_app::ai_usage::get(&self.state.pool, tenant, req.get_ref().offset)
            .await
            .map_err(app_err)?;
        Ok(Response::new(pb::GetAiUsageResponse {
            budget: usage.budget,
            usd_limit_micros: usage.usd_limit_micros,
            more: usage.more,
            months: usage.months.into_iter().map(reports::month).collect(),
        }))
    }

    async fn set_ai_budget(
        &self,
        req: Request<pb::SetAiBudgetRequest>,
    ) -> Result<Response<pb::SetAiBudgetResponse>, Status> {
        use pb::set_ai_budget_request::Change;
        use wormation_app::ai_usage::Limit;
        let tenant = auth::tenant(&req)?;
        let budget = match req.into_inner().change {
            Some(Change::Budget(n)) => Limit::Tokens(Some(n)),
            Some(Change::Remove(true)) => Limit::Tokens(None),
            Some(Change::UsdLimitMicros(n)) => Limit::UsdMicros(Some(n)),
            Some(Change::RemoveUsdLimit(true)) => Limit::UsdMicros(None),
            _ => {
                return Err(Status::invalid_argument(
                    "Provide a budget or explicitly remove it",
                ));
            }
        };
        wormation_app::ai_usage::set(&self.state.pool, tenant, budget)
            .await
            .map_err(app_err)?;
        Ok(Response::new(pb::SetAiBudgetResponse {}))
    }
    async fn list_agent_skills(
        &self,
        req: Request<pb::ListAgentSkillsRequest>,
    ) -> Result<Response<pb::ListAgentSkillsResponse>, Status> {
        let (tenant, _) = skill_access(&req, false)?;
        let q = req.into_inner();
        let location = library::Location {
            folder: optional_id(&q.folder_id)?,
            subfolders: q.include_subfolders,
            unfiled: q.unfiled,
        };
        let (rows, more) = library::directory(
            &self.state.pool,
            tenant,
            &q.search,
            q.archived,
            q.offset,
            location,
        )
        .await
        .map_err(app_err)?;
        let skills = rows
            .into_iter()
            .map(|s| pb::AgentSkillSummary {
                id: s.id.to_string(),
                name: s.name,
                description: s.description,
                latest: s.latest,
                changed: s.changed,
                flows: s.flows,
                updated_at: s.updated_at.to_rfc3339(),
                folder_id: s.folder_id.map(|id| id.to_string()).unwrap_or_default(),
                folder_path: s.folder_path,
            })
            .collect();
        Ok(Response::new(pb::ListAgentSkillsResponse { skills, more }))
    }

    async fn get_agent_skill_history(
        &self,
        req: Request<pb::GetAgentSkillHistoryRequest>,
    ) -> Result<Response<pb::GetAgentSkillHistoryResponse>, Status> {
        let (tenant, _) = skill_access(&req, false)?;
        let q = req.into_inner();
        let (rows, more) = library::history(&self.state.pool, tenant, &q.name, &q.id, q.offset)
            .await
            .map_err(app_err)?;
        Ok(Response::new(pb::GetAgentSkillHistoryResponse {
            skills: rows.into_iter().map(skill).collect(),
            more,
        }))
    }

    async fn get_agent_skill_usage(
        &self,
        req: Request<pb::GetAgentSkillUsageRequest>,
    ) -> Result<Response<pb::GetAgentSkillUsageResponse>, Status> {
        let (tenant, _) = skill_access(&req, false)?;
        let q = req.into_inner();
        let (rows, more) = library::usage(&self.state.pool, tenant, &q.name, q.offset)
            .await
            .map_err(app_err)?;
        let uses = rows
            .into_iter()
            .map(|u| pb::AgentSkillUse {
                flow_id: u.flow_id.to_string(),
                flow_name: u.flow_name,
                node_id: u.node_id,
                node_name: u.node_name,
                revision: u.revision,
                draft: u.draft,
                published: u.published,
            })
            .collect();
        Ok(Response::new(pb::GetAgentSkillUsageResponse { uses, more }))
    }

    async fn preview_agent_skill_upload(
        &self,
        req: Request<pb::PreviewAgentSkillUploadRequest>,
    ) -> Result<Response<pb::PreviewAgentSkillUploadResponse>, Status> {
        skill_access(&req, false)?;
        let input = req.into_inner();
        let preview = library::upload::preview(input.filename, input.content)
            .await
            .map_err(app_err)?;
        Ok(Response::new(pb::PreviewAgentSkillUploadResponse {
            name: preview.name,
            description: preview.description,
            instructions: preview.instructions,
            ignored: preview.ignored,
            omitted: preview.omitted,
        }))
    }

    async fn save_agent_skill(
        &self,
        req: Request<pb::SaveAgentSkillRequest>,
    ) -> Result<Response<pb::SaveAgentSkillResponse>, Status> {
        let (tenant, actor) = skill_access(&req, true)?;
        let req = req.into_inner();
        let folder_id = optional_id(&req.folder_id)?;
        let d = req
            .draft
            .filter(|d| d.revision == 0)
            .ok_or_else(|| Status::invalid_argument("expected a skill draft"))?;
        let row = library::save(
            &self.state.pool,
            tenant,
            actor,
            library::Request {
                name: d.name,
                id: d.id,
                description: d.description,
                instructions: d.instructions,
                aliases: d.aliases,
                purposes: d.purposes,
                version: Some(d.version),
                folder_id,
                ..Default::default()
            },
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::SaveAgentSkillResponse {
            draft: Some(skill(row)),
        }))
    }

    async fn publish_agent_skill(
        &self,
        req: Request<pb::PublishAgentSkillRequest>,
    ) -> Result<Response<pb::PublishAgentSkillResponse>, Status> {
        let (tenant, actor) = skill_access(&req, true)?;
        let q = req.into_inner();
        let row = library::publish(
            &self.state.pool,
            tenant,
            actor,
            &q.name,
            &q.id,
            Some(q.version),
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::PublishAgentSkillResponse {
            skill: Some(skill(row)),
        }))
    }

    async fn archive_agent_skill(
        &self,
        req: Request<pb::ArchiveAgentSkillRequest>,
    ) -> Result<Response<pb::ArchiveAgentSkillResponse>, Status> {
        let (tenant, _) = skill_access(&req, true)?;
        library::set_archived(&self.state.pool, tenant, &req.get_ref().name, true)
            .await
            .map_err(app_err)?;
        Ok(Response::new(pb::ArchiveAgentSkillResponse {}))
    }

    async fn restore_agent_skill(
        &self,
        req: Request<pb::RestoreAgentSkillRequest>,
    ) -> Result<Response<pb::RestoreAgentSkillResponse>, Status> {
        let (tenant, _) = skill_access(&req, true)?;
        library::set_archived(&self.state.pool, tenant, &req.get_ref().name, false)
            .await
            .map_err(app_err)?;
        Ok(Response::new(pb::RestoreAgentSkillResponse {}))
    }

    async fn move_agent_skill(
        &self,
        req: Request<pb::MoveAgentSkillRequest>,
    ) -> Result<Response<pb::MoveAgentSkillResponse>, Status> {
        let (tenant, _) = skill_access(&req, true)?;
        let q = req.get_ref();
        let id = parse_id(&q.id)?.to_string();
        let folder = optional_id(&q.folder_id)?;
        library::folders::move_skill(&self.state.pool, tenant, "", &id, folder)
            .await
            .map_err(app_err)?;
        Ok(Response::new(pb::MoveAgentSkillResponse {}))
    }

    async fn list_agent_skill_folders(
        &self,
        req: Request<pb::ListAgentSkillFoldersRequest>,
    ) -> Result<Response<pb::ListAgentSkillFoldersResponse>, Status> {
        let (tenant, _) = skill_access(&req, false)?;
        let folders = library::folders::list(&self.state.pool, tenant)
            .await
            .map_err(app_err)?;
        Ok(Response::new(pb::ListAgentSkillFoldersResponse {
            folders: folders.into_iter().map(skill_folder).collect(),
        }))
    }

    async fn save_agent_skill_folder(
        &self,
        req: Request<pb::SaveAgentSkillFolderRequest>,
    ) -> Result<Response<pb::SaveAgentSkillFolderResponse>, Status> {
        let (tenant, _) = skill_access(&req, true)?;
        let q = req.get_ref();
        let folder = library::folders::save(
            &self.state.pool,
            tenant,
            optional_id(&q.id)?,
            optional_id(&q.parent_id)?,
            (!q.keep_name).then_some(q.name.as_str()),
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::SaveAgentSkillFolderResponse {
            folder: Some(skill_folder(folder)),
        }))
    }

    async fn delete_agent_skill_folder(
        &self,
        req: Request<pb::DeleteAgentSkillFolderRequest>,
    ) -> Result<Response<pb::DeleteAgentSkillFolderResponse>, Status> {
        let (tenant, _) = skill_access(&req, true)?;
        library::folders::delete(&self.state.pool, tenant, parse_id(&req.get_ref().id)?)
            .await
            .map_err(app_err)?;
        Ok(Response::new(pb::DeleteAgentSkillFolderResponse {}))
    }

    async fn agent_library(
        &self,
        req: Request<pb::AgentLibraryRequest>,
    ) -> Result<Response<pb::AgentLibraryResponse>, Status> {
        let input = req.get_ref();
        // This request has no folder fields, so a move would silently unfile the skill.
        if matches!(
            input.operation.as_str(),
            "save_folder" | "delete_folder" | "move"
        ) {
            return Err(Status::invalid_argument(
                "use the dedicated skill folder methods",
            ));
        }
        let command = wormation_app::agent_library::Request {
            operation: input.operation.clone(),
            name: input.name.clone(),
            id: input.id.clone(),
            aliases: input.aliases.clone(),
            description: input.description.clone(),
            instructions: input.instructions.clone(),
            offset: input.offset,
            ..Default::default()
        };
        let (tenant, actor) = skill_access(&req, command.writes())?;
        let result = library::execute(&self.state.pool, tenant, actor, command)
            .await
            .map_err(app_err)?;
        Ok(Response::new(pb::AgentLibraryResponse {
            result_json: result.to_string(),
        }))
    }

    async fn discover_mcp_tools(
        &self,
        req: Request<pb::DiscoverMcpToolsRequest>,
    ) -> Result<Response<pb::DiscoverMcpToolsResponse>, Status> {
        let p = auth::principal(&req)?;
        if !p.allows(Scope::CredentialsRead) || !p.allows(Scope::FlowsWrite) {
            return Err(Status::permission_denied(
                "MCP discovery requires credential read and flow write access",
            ));
        }
        let result =
            mcp_servers::check(&self.state.pool, p.tenant_id, &req.get_ref().credential_id)
                .await
                .map_err(app_err)?;
        Ok(Response::new(pb::DiscoverMcpToolsResponse {
            tools_json: result.tools.to_string(),
            check_id: result.id.to_string(),
            protocol: result.protocol,
        }))
    }

    async fn set_mcp_policy(
        &self,
        req: Request<pb::SetMcpPolicyRequest>,
    ) -> Result<Response<pb::SetMcpPolicyResponse>, Status> {
        let p = auth::principal(&req)?;
        if !p.allows(Scope::Admin) || p.api_token.is_some() {
            return Err(Status::permission_denied("administrator session required"));
        }
        let actor = p
            .user_id
            .ok_or_else(|| Status::permission_denied("missing actor"))?;
        let r = req.get_ref();
        mcp_servers::set_policy(
            &self.state.pool,
            p.tenant_id,
            actor,
            &r.credential_id,
            &r.check_id,
            &r.tools,
            r.automatic,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::SetMcpPolicyResponse {}))
    }

    async fn get_mcp_policy(
        &self,
        req: Request<pb::GetMcpPolicyRequest>,
    ) -> Result<Response<pb::GetMcpPolicyResponse>, Status> {
        let p = auth::principal(&req)?;
        let r = req.get_ref();
        let tools = serde_json::from_str(&r.tools_json)
            .map_err(|_| Status::invalid_argument("invalid MCP tools"))?;
        let automatic =
            mcp_servers::automatic(&self.state.pool, p.tenant_id, &r.credential_id, &tools)
                .await
                .map_err(app_err)?;
        Ok(Response::new(pb::GetMcpPolicyResponse { automatic }))
    }

    async fn try_mcp_tool(
        &self,
        req: Request<pb::TryMcpToolRequest>,
    ) -> Result<Response<pb::TryMcpToolResponse>, Status> {
        let p = auth::principal(&req)?;
        if !p.allows(Scope::CredentialsRead)
            || !p.allows(Scope::FlowsWrite)
            || !p.allows(Scope::RunsExecute)
        {
            return Err(Status::permission_denied(
                "credential read, flow write and run access required",
            ));
        }
        let r = req.get_ref();
        let args = serde_json::from_str(&r.arguments_json)
            .map_err(|_| Status::invalid_argument("invalid arguments"))?;
        let result = mcp_servers::try_tool(
            &self.state.pool,
            p.tenant_id,
            p.user_id,
            &r.credential_id,
            &r.check_id,
            &r.tool,
            args,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::TryMcpToolResponse {
            result_json: result.to_string(),
        }))
    }

    async fn check_mcp_bindings(
        &self,
        req: Request<pb::CheckMcpBindingsRequest>,
    ) -> Result<Response<pb::CheckMcpBindingsResponse>, Status> {
        let p = auth::principal(&req)?;
        let r = req.get_ref();
        let rows = mcp_servers::changes(
            &self.state.pool,
            p.tenant_id,
            &r.credential_id,
            &r.check_id,
            r.offset,
        )
        .await
        .map_err(app_err)?;
        let more = rows.len() > 50;
        let changes = rows
            .into_iter()
            .take(50)
            .map(|row| pb::McpBindingChange {
                flow_id: row.flow_id.to_string(),
                flow_name: row.flow_name,
                node_id: row.node_id,
                node_name: row.node_name,
                tool: row.tool,
                draft: row.draft,
                published: row.published,
            })
            .collect();
        Ok(Response::new(pb::CheckMcpBindingsResponse {
            changes,
            more,
        }))
    }
    async fn list_credential_types(
        &self,
        req: Request<pb::ListCredentialTypesRequest>,
    ) -> Result<Response<pb::ListCredentialTypesResponse>, Status> {
        let tenant = auth::principal(&req)?.tenant_id;
        let mut types: Vec<_> = descriptor::TYPES.iter().map(builtin_type).collect();
        let versions = wormation_db::plugins_dev::runtime_versions(&self.state.pool, tenant)
            .await
            .map_err(db_err)?;
        types.extend(plugin_types(versions, false));
        let oauth_redirect_uri = self
            .state
            .oauth_redirect
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_default();
        let oauth_providers = presets::OAUTH_PROVIDERS
            .iter()
            .map(|provider| pb::OAuthProviderDescriptor {
                id: provider.id.into(),
                display_name: provider.display_name.into(),
                authorization_url: provider.authorization_url.into(),
                token_url: provider.token_url.into(),
            })
            .collect();
        Ok(Response::new(pb::ListCredentialTypesResponse {
            types,
            presets: Vec::new(),
            oauth_redirect_uri,
            oauth_providers,
        }))
    }

    async fn list_credentials(
        &self,
        req: Request<pb::ListCredentialsRequest>,
    ) -> Result<Response<pb::ListCredentialsResponse>, Status> {
        let principal = auth::principal(&req)?;
        let tenant = principal.tenant_id;
        let include_usage = req.get_ref().include_usage;
        if include_usage {
            require_flow_usage(principal)?;
        }
        let rows = credentials::list(&self.state.pool, tenant)
            .await
            .map_err(db_err)?;
        let saved_only_plugin_types =
            wormation_db::plugins_dev::saved_only_types(&self.state.pool, tenant)
                .await
                .map_err(db_err)?;
        let legacy = if rows
            .iter()
            .any(|r| saved_only_plugin_types.contains(&r.kind))
        {
            let versions = wormation_db::plugins_dev::runtime_versions(&self.state.pool, tenant)
                .await
                .map_err(db_err)?;
            plugin_types(versions, true)
                .into_iter()
                .filter(|t| saved_only_plugin_types.contains(&t.r#type))
                .collect()
        } else {
            Vec::new()
        };
        let plugin_ids: Vec<_> = rows
            .iter()
            .filter(|r| r.kind.starts_with("plugin:"))
            .map(|r| r.id)
            .collect();
        let mut active = wormation_db::plugin_links::active(&self.state.pool, tenant, &plugin_ids)
            .await
            .map_err(db_err)?;
        let counts = credential_inventory::flow_counts(
            &self.state.pool,
            tenant,
            include_usage,
            rows.iter().map(|row| row.id),
        )
        .await
        .map_err(app_err)?;
        let ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
        let verifiers = webhook_verifiers::list(&self.state.pool, tenant, &ids)
            .await
            .map_err(db_err)?;
        let key_id = self.state.credential_key.as_deref().map(SealKey::id);
        Ok(Response::new(pb::ListCredentialsResponse {
            saved_only_plugin_types,
            credentials: rows
                .into_iter()
                .map(|row| {
                    let flow_count = counts
                        .as_ref()
                        .map(|counts| counts.get(&row.id).copied().unwrap_or_default() as u64);
                    let verification = webhook_verification(&row, verifiers.get(&row.id));
                    let mut credential = pb::Credential {
                        linked_plugin_types: active.remove(&row.id).unwrap_or_default(),
                        flow_count,
                        ..to_pb(row, key_id.as_deref(), verification)
                    };
                    if let Some(schema) = legacy.iter().find(|t| t.r#type == credential.r#type) {
                        credential.edit_type = Some(schema.clone());
                    }
                    credential
                })
                .collect(),
        }))
    }

    async fn list_credential_flows(
        &self,
        req: Request<pb::ListCredentialFlowsRequest>,
    ) -> Result<Response<pb::ListCredentialFlowsResponse>, Status> {
        let principal = auth::principal(&req)?;
        require_flow_usage(principal)?;
        let tenant = principal.tenant_id;
        let req = req.into_inner();
        let page = credential_inventory::list_flows(
            &self.state.pool,
            tenant,
            parse_id(&req.credential_id)?,
            req.offset,
            req.limit,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::ListCredentialFlowsResponse {
            flows: page
                .flows
                .into_iter()
                .map(|flow| pb::CredentialFlowReference {
                    id: flow.id.to_string(),
                    name: flow.name,
                    draft: flow.draft,
                    published: flow.published,
                    active: flow.active,
                    archived: flow.archived,
                    package_name: flow.package_name.unwrap_or_default(),
                    package_version: flow.package_version.unwrap_or_default(),
                    package_test: flow.package_test,
                })
                .collect(),
            flow_count: page.flow_count,
            next_offset: page.next_offset,
        }))
    }

    async fn create_credential(
        &self,
        req: Request<pb::CreateCredentialRequest>,
    ) -> Result<Response<pb::CreateCredentialResponse>, Status> {
        let principal = auth::principal(&req)?.clone();
        let address = Address {
            tenant: principal.tenant_id,
            credential: Uuid::new_v4(),
        };
        let owner = auth::session_user(&req)?;
        let req = req.into_inner();
        let name = validate_name(&req.name)?;
        if name.is_empty() {
            return Err(Status::invalid_argument("credential name is required"));
        }
        reject_preset(req.preset_id.as_deref())?;
        let kind = Kind::lookup(&self.state.pool, principal.tenant_id, &req.r#type).await?;
        let key = self.key()?;
        let key_id = key.id();
        let oauth_app = match req
            .oauth_app_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            Some(app_id) => {
                let app_uuid = parse_id(app_id)?;
                let app = oauth_apps::get(
                    &self.state.pool,
                    Address {
                        tenant: principal.tenant_id,
                        credential: app_uuid,
                    },
                )
                .await
                .map_err(db_err)?
                .ok_or_else(|| Status::not_found("OAuth app not found"))?;
                if kind.id != oauth::AUTHORIZATION_CODE
                    && !matches!(&kind.schema, Schema::Plugin(grant)
                        if grant.recipe.definition.oauth_app_provider() == Some(app.provider_id.as_str()))
                {
                    return Err(invalid_field(Error::InvalidOAuthApp));
                }
                if app.has_sealed_fields && app.key_id != key_id {
                    return Err(Status::failed_precondition(
                        "This OAuth app was saved under a different encryption key. Update its secret in Admin settings → OAuth apps.",
                    ));
                }
                Some(app)
            }
            None => None,
        };
        let managed = managers::bindings(&principal, req.managed_fields)?;
        let references: wormation_credentials::ExternalFields =
            req.external_fields.into_iter().collect();
        let sources = managers::validation_sources(&references, &managed)?;
        let (public_meta, secrets) = kind
            .split_with_sources(
                req.fields.into_iter().collect(),
                true,
                &references,
                &managed,
                &sources,
                oauth_app.is_some(),
            )
            .map_err(invalid_field)?;
        let verifier = inbound_verifier(&kind, &secrets, &public_meta).await?;
        let sealed_fields = key
            .seal_fields(address, &secrets)
            .map_err(|_| Status::internal("credential encryption failed"))?;
        let credential = credentials::create_with_sources_and_app(
            &self.state.pool,
            credentials::Create {
                address,
                owner,
                name,
                kind: kind.id,
                key_id: &key_id,
                sealed_fields: &sealed_fields,
                public_meta: &public_meta,
                inbound_verifier: verifier.as_deref(),
            },
            &references,
            &managed,
            oauth_app.as_ref().map(|app| app.id),
        )
        .await
        .map_err(db_err)?;
        if let Some((field, reference)) =
            inbound_binding(&credential.kind, &credential.managed_fields.0)
        {
            webhook_verifiers::queue(
                &self.state.pool,
                address.tenant,
                address.credential,
                field,
                reference,
            )
            .await
            .map_err(db_err)?;
        }
        super::audit(
            &self.state.pool,
            &principal,
            "credential.create",
            Some(address.credential),
        )
        .await;
        Ok(Response::new(pb::CreateCredentialResponse {
            credential: Some(
                saved_credential(&self.state.pool, address, credential, &key_id).await?,
            ),
        }))
    }

    async fn update_credential(
        &self,
        req: Request<pb::UpdateCredentialRequest>,
    ) -> Result<Response<pb::UpdateCredentialResponse>, Status> {
        let principal = auth::principal(&req)?.clone();
        managers::admin(&principal)?;
        let address = Address {
            tenant: principal.tenant_id,
            credential: parse_id(&req.get_ref().id)?,
        };
        let req = req.into_inner();
        let pool = &self.state.pool;
        let current = credentials::get(pool, address)
            .await
            .map_err(db_err)?
            .ok_or_else(|| Status::not_found("credential not found"))?;
        let target = if req.plugin_target.is_empty() {
            &current.kind
        } else {
            &req.plugin_target
        };
        if (target != &current.kind || current.kind.starts_with("plugin:"))
            && !wormation_db::plugin_links::management_allowed(
                pool,
                address.tenant,
                address.credential,
                target,
            )
            .await
            .map_err(db_err)?
        {
            return Err(Status::failed_precondition(
                "plugin credential link is unavailable",
            ));
        }
        let kind = Kind::lookup_saved(pool, address.tenant, target).await?;
        let name = validate_name(&req.name)?;
        let key = self.key()?;
        let key_id = key.id();
        let managed = managers::bindings(&principal, req.managed_fields)?;
        let references: wormation_credentials::ExternalFields =
            req.external_fields.into_iter().collect();
        let sources = managers::validation_sources(&references, &managed)?;
        let (mut public_meta, secrets) = kind
            .split_with_sources(
                req.fields.into_iter().collect(),
                false,
                &references,
                &managed,
                &sources,
                current.oauth_app_id.is_some(),
            )
            .map_err(invalid_field)?;
        if let Some(expected) = req.replace_secrets_at {
            validate_legacy_webhook(&current, &secrets)?;
            if !req.name.is_empty()
                || !public_meta.is_empty()
                || !sources.is_empty()
                || req.expected_updated_at.is_some()
                || req.draft_host_key.is_some()
            {
                return Err(Status::invalid_argument(
                    "only secret fields can be supplied when replacing secrets",
                ));
            }
            let expected = DateTime::parse_from_rfc3339(&expected)
                .map_err(|_| Status::invalid_argument("invalid credential update timestamp"))?
                .to_utc();
            if current.key_id == key_id || current.updated_at != expected {
                return Err(Status::failed_precondition(
                    "credential changed or no longer needs secret replacement; reload Credentials",
                ));
            }
            for field in kind.required_secrets() {
                if secrets.get(field).is_none()
                    && !current.external_fields.0.contains_key(field)
                    && !current.managed_fields.0.contains_key(field)
                {
                    return Err(Status::invalid_argument(format!(
                        "credential field `{field}` is required"
                    )));
                }
            }
            let verifier = inbound_verifier(&kind, &secrets, &public_meta).await?;
            let sealed = key
                .seal_fields(address, &secrets)
                .map_err(|_| Status::internal("credential encryption failed"))?;
            let updated = credentials::replace_secrets(
                pool,
                address,
                expected,
                &key_id,
                &sealed,
                verifier.as_deref(),
            )
            .await
            .map_err(db_err)?
            .ok_or_else(|| {
                Status::failed_precondition("credential changed; reload Credentials and try again")
            })?;
            super::audit(
                pool,
                &principal,
                "credential.replace_secrets",
                Some(address.credential),
            )
            .await;
            return Ok(Response::new(pb::UpdateCredentialResponse {
                credential: Some(saved_credential(pool, address, updated, &key_id).await?),
            }));
        }
        managers::validate_bindings(pool, address.tenant, &managed).await?;
        let verifier = inbound_verifier(&kind, &secrets, &public_meta).await?;
        let inbound_field = descriptor::by_id(kind.id).and_then(|kind| kind.inbound_secret());
        let managed_inbound = inbound_field.is_some_and(|field| managed.contains_key(field));
        let local_inbound = inbound_field.is_some_and(|field| secrets.get(field).is_some());
        let clear_webhook_verifier = managed_inbound || local_inbound;
        self.check_key(&current)?;
        let checked = kind
            .check_edit(
                pool,
                address,
                Edit {
                    public: &mut public_meta,
                    current: &current,
                    secrets: &secrets,
                    sources: &sources,
                    expected: req.expected_updated_at.as_deref(),
                    approval: req.draft_host_key,
                    testing: false,
                },
            )
            .await?;
        let sealed_fields = key
            .seal_fields(address, &secrets)
            .map_err(|_| Status::internal("credential encryption failed"))?;
        if !sealed_fields.is_empty() && current.has_sealed_fields && current.key_id != key_id {
            return Err(Status::failed_precondition(DIFFERENT_CREDENTIAL_KEY));
        }
        let updated = credentials::update_at(
            pool,
            address,
            credentials::Changes {
                name,
                key_id: &key_id,
                fields: &sealed_fields,
                public: &public_meta,
                inbound_verifier: verifier.as_deref(),
                clear_inbound_verifier: managed_inbound,
                clear_webhook_verifier,
                references: &references,
                managed: &managed,
            },
            Some(current.updated_at),
            checked.reset_oauth,
            (checked.snapshot && matches!(kind.schema, Schema::Plugin(_))).then_some(kind.id),
        )
        .await
        .map_err(db_err)?
        .ok_or_else(|| {
            Status::failed_precondition(
                "Credential changed or is unavailable; reload Credentials and try again",
            )
        })?;
        if clear_webhook_verifier {
            webhook_verifiers::cancel_pending(pool, address.tenant, address.credential)
                .await
                .map_err(db_err)?;
        }
        if managed_inbound
            && let Some((field, reference)) =
                inbound_binding(&updated.kind, &updated.managed_fields.0)
        {
            webhook_verifiers::queue(pool, address.tenant, address.credential, field, reference)
                .await
                .map_err(db_err)?;
        }
        super::audit(
            pool,
            &principal,
            "credential.update",
            Some(address.credential),
        )
        .await;
        Ok(Response::new(pb::UpdateCredentialResponse {
            credential: Some(saved_credential(pool, address, updated, &key_id).await?),
        }))
    }

    async fn delete_credential(
        &self,
        req: Request<pb::DeleteCredentialRequest>,
    ) -> Result<Response<pb::DeleteCredentialResponse>, Status> {
        let principal = auth::principal(&req)?;
        let address = Address {
            tenant: principal.tenant_id,
            credential: parse_id(&req.get_ref().id)?,
        };
        match credentials::delete(&self.state.pool, address, req.get_ref().force)
            .await
            .map_err(db_err)?
        {
            credentials::Delete::Deleted => {
                super::audit(
                    &self.state.pool,
                    principal,
                    "credential.delete",
                    Some(address.credential),
                )
                .await;
                Ok(Response::new(pb::DeleteCredentialResponse {}))
            }
            credentials::Delete::Referenced => Err(Status::failed_precondition(
                "a saved flow uses this credential",
            )),
            credentials::Delete::NotFound => Err(Status::not_found("credential not found")),
        }
    }

    async fn test_credential(
        &self,
        req: Request<pb::TestCredentialRequest>,
    ) -> Result<Response<pb::TestCredentialResponse>, Status> {
        let principal = auth::principal(&req)?;
        let request = req.get_ref();
        let address = Address {
            tenant: principal.tenant_id,
            credential: parse_id(&request.id)?,
        };
        let pool = &self.state.pool;
        let current = credentials::get(pool, address)
            .await
            .map_err(db_err)?
            .ok_or_else(|| Status::not_found("credential not found"))?;
        if !Kind::lookup_saved(pool, address.tenant, &current.kind)
            .await?
            .testable()
        {
            return Err(Status::failed_precondition(
                "this credential type has no connection test",
            ));
        }
        self.check_key(&current)?;
        let id = Uuid::new_v4();
        if let Some(approval) = &request.sftp_host_key_approval {
            let discovery = parse_id(&approval.job_id)?;
            let approved = credential_jobs::approve_sftp_host_key(
                pool,
                address,
                discovery,
                &approval.fingerprint,
                id,
            )
            .await
            .map_err(db_err)?;
            if !approved {
                return Err(Status::failed_precondition(
                    "This SFTP host key is no longer awaiting approval. Run a new connection test.",
                ));
            }
            super::audit(
                pool,
                principal,
                "credential.sftp_host_key_approved",
                Some(address.credential),
            )
            .await;
            return Ok(Response::new(pb::TestCredentialResponse {
                job_id: id.to_string(),
            }));
        }
        credential_jobs::test(pool, address, id)
            .await
            .map_err(db_err)?;
        Ok(Response::new(pb::TestCredentialResponse {
            job_id: id.to_string(),
        }))
    }

    async fn test_draft_credential(
        &self,
        req: Request<pb::TestDraftCredentialRequest>,
    ) -> Result<Response<pb::TestDraftCredentialResponse>, Status> {
        let principal = auth::principal(&req)?.clone();
        managers::admin(&principal)?;
        let tenant = principal.tenant_id;
        let input = req.into_inner();
        reject_preset(input.preset_id.as_deref())?;
        let kind = if input.credential_id.is_some() {
            Kind::lookup_saved(&self.state.pool, tenant, &input.r#type).await?
        } else {
            Kind::lookup(&self.state.pool, tenant, &input.r#type).await?
        };
        if !kind.testable() {
            return Err(Status::failed_precondition(
                "this credential type has no connection test",
            ));
        }
        let pool = &self.state.pool;
        let current = match input.credential_id.as_deref() {
            Some(id) => {
                let address = Address {
                    tenant,
                    credential: parse_id(id)?,
                };
                let existing = credentials::get(pool, address)
                    .await
                    .map_err(db_err)?
                    .ok_or_else(|| Status::not_found("credential not found"))?;
                if (existing.kind != kind.id || existing.kind.starts_with("plugin:"))
                    && !wormation_db::plugin_links::management_allowed(
                        pool,
                        tenant,
                        address.credential,
                        kind.id,
                    )
                    .await
                    .map_err(db_err)?
                {
                    return Err(Status::invalid_argument(
                        "credential type cannot be changed",
                    ));
                }
                self.check_key(&existing)?;
                Some(existing)
            }
            None => {
                if kind.id == oauth::AUTHORIZATION_CODE
                    || matches!(&kind.schema, Schema::Plugin(grant) if grant.recipe.definition.requires_consent())
                {
                    return Err(Status::failed_precondition(
                        "authorize this credential before testing its connection",
                    ));
                }
                None
            }
        };
        let key = self.key()?;
        let managed = managers::bindings(&principal, input.managed_fields)?;
        managers::validate_bindings(pool, tenant, &managed).await?;
        let references: wormation_credentials::ExternalFields =
            input.external_fields.into_iter().collect();
        let sources = managers::validation_sources(&references, &managed)?;
        let (mut public_meta, secrets) = kind
            .split_with_sources(
                input.fields.into_iter().collect(),
                current.is_none(),
                &references,
                &managed,
                &sources,
                current.as_ref().is_some_and(|c| c.oauth_app_id.is_some()),
            )
            .map_err(invalid_field)?;
        let saved = current
            .as_ref()
            .map(|existing| (existing.id, existing.updated_at));
        let mut snapshot = false;
        if let Some(existing) = current {
            let address = Address {
                tenant,
                credential: existing.id,
            };
            snapshot = kind
                .check_edit(
                    pool,
                    address,
                    Edit {
                        public: &mut public_meta,
                        current: &existing,
                        secrets: &secrets,
                        sources: &sources,
                        expected: input.expected_updated_at.as_deref(),
                        approval: input.draft_host_key,
                        testing: true,
                    },
                )
                .await?
                .snapshot;
        } else if input.expected_updated_at.is_some() || input.draft_host_key.is_some() {
            return Err(Status::invalid_argument("Expected a saved credential"));
        }
        let id = Uuid::new_v4();
        let payload = key
            .seal_fields(
                Address {
                    tenant,
                    credential: id,
                },
                &secrets,
            )
            .map_err(|_| Status::internal("credential encryption failed"))?;
        let draft_meta = credential_jobs::DraftTestMeta {
            kind: kind.id.into(),
            public_meta,
            external_fields: references,
            managed_fields: managed,
            probe: None,
        };
        if !credential_jobs::draft_at(pool, tenant, saved, id, &draft_meta, &payload, snapshot)
            .await
            .map_err(db_err)?
        {
            return Err(Status::failed_precondition(
                "Credential changed; reload Credentials and try again",
            ));
        }
        Ok(Response::new(pb::TestDraftCredentialResponse {
            job_id: id.to_string(),
        }))
    }

    async fn recheck_webhook_credential(
        &self,
        req: Request<pb::RecheckWebhookCredentialRequest>,
    ) -> Result<Response<pb::RecheckWebhookCredentialResponse>, Status> {
        let principal = auth::principal(&req)?;
        let address = Address {
            tenant: principal.tenant_id,
            credential: parse_id(&req.get_ref().id)?,
        };
        let current = credentials::get(&self.state.pool, address)
            .await
            .map_err(db_err)?
            .ok_or_else(|| Status::not_found("credential not found"))?;
        let (field, reference) = inbound_binding(&current.kind, &current.managed_fields.0)
            .ok_or_else(|| {
                Status::failed_precondition(
                    "choose Secret manager for this webhook secret before rechecking",
                )
            })?;
        let job_id = webhook_verifiers::queue(
            &self.state.pool,
            address.tenant,
            address.credential,
            field,
            reference,
        )
        .await
        .map_err(db_err)?
        .ok_or_else(|| {
            Status::failed_precondition("this webhook credential no longer uses that secret")
        })?;
        super::audit(
            &self.state.pool,
            principal,
            "credential.recheck_webhook",
            Some(address.credential),
        )
        .await;
        Ok(Response::new(pb::RecheckWebhookCredentialResponse {
            job_id: job_id.to_string(),
        }))
    }

    async fn begin_o_auth(
        &self,
        req: Request<pb::BeginOAuthRequest>,
    ) -> Result<Response<pb::BeginOAuthResponse>, Status> {
        let address = Address {
            tenant: auth::tenant(&req)?,
            credential: parse_id(&req.get_ref().id)?,
        };
        let pool = &self.state.pool;
        let metadata = credentials::get(pool, address)
            .await
            .map_err(db_err)?
            .ok_or_else(|| Status::not_found("credential not found"))?;
        let consent = if metadata.kind.starts_with("plugin:") {
            if !wormation_db::plugin_links::management_allowed(
                pool,
                address.tenant,
                address.credential,
                &metadata.kind,
            )
            .await
            .map_err(db_err)?
            {
                return Err(Status::failed_precondition(
                    "plugin credential is not approved",
                ));
            }
            let grant = wormation_db::plugins::granted_recipe(pool, address.tenant, &metadata.kind)
                .await
                .map_err(db_err)?
                .filter(|g| g.recipe.definition.granted(g.destinations()))
                .ok_or_else(|| {
                    Status::failed_precondition("plugin OAuth destinations unavailable")
                })?;
            grant.recipe.definition.consent(&metadata.public_meta.0)
        } else {
            None
        };
        if metadata.kind != oauth::AUTHORIZATION_CODE && consent.is_none() {
            return Err(Status::failed_precondition(
                "the credential does not use authorization code",
            ));
        }
        self.check_key(&metadata)?;
        let redirect = self.state.oauth_redirect.as_ref().ok_or_else(|| {
            Status::failed_precondition("WORMATION_PUBLIC_BASE_URL is not configured")
        })?;
        let key = self.key()?;
        let public = consent.as_ref().unwrap_or(&metadata.public_meta.0);
        let mut provider = public
            .get("authorizationUrl")
            .and_then(|value| url::Url::parse(value).ok())
            .ok_or_else(|| {
                Status::failed_precondition("the credential has no authorization URL")
            })?;
        let client_id = if let Some(app_id) = metadata.oauth_app_id {
            let app = oauth_apps::get(
                pool,
                Address {
                    tenant: address.tenant,
                    credential: app_id,
                },
            )
            .await
            .map_err(db_err)?
            .ok_or_else(|| Status::failed_precondition("the linked OAuth app was not found"))?;
            if app.has_sealed_fields && app.key_id != key.id() {
                return Err(Status::failed_precondition(
                    "The linked OAuth app was saved under a different encryption key. Update its secret in Admin settings → OAuth apps.",
                ));
            }
            app.client_id
        } else {
            public
                .get("clientId")
                .cloned()
                .ok_or_else(|| Status::failed_precondition("the credential has no client ID"))?
        };
        let state = hex::encode(rand::random::<[u8; 32]>());
        let verifier = hex::encode(rand::random::<[u8; 32]>());
        let digest = Sha256::digest(state.as_bytes());
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        provider.query_pairs_mut().extend_pairs([
            ("response_type", "code"),
            ("client_id", client_id.as_str()),
            ("redirect_uri", redirect.as_str()),
            ("state", &state),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
        ]);
        if let Some(scope) = public.get("scope").filter(|value| !value.is_empty()) {
            provider.query_pairs_mut().append_pair("scope", scope);
        }
        if presets::legacy_google_consent(public) {
            let existing: std::collections::HashSet<String> = provider
                .query_pairs()
                .map(|(key, _)| key.into_owned())
                .collect();
            let mut pairs = provider.query_pairs_mut();
            for (key, value) in [("access_type", "offline"), ("prompt", "consent")] {
                if !existing.contains(key) {
                    pairs.append_pair(key, value);
                }
            }
        }
        let id = Uuid::new_v4();
        let mut fields = BTreeMap::from([("verifier".into(), verifier)]);
        fields.insert("credentialVersion".into(), metadata.updated_at.to_rfc3339());
        let fields = SecretFields::from_strings(fields);
        let payload = key
            .seal_fields(
                Address {
                    tenant: address.tenant,
                    credential: id,
                },
                &fields,
            )
            .map_err(|_| Status::internal("credential encryption failed"))?;
        if !credential_jobs::begin_oauth(
            pool,
            address,
            metadata.updated_at,
            id,
            &digest,
            redirect.as_str(),
            &payload,
        )
        .await
        .map_err(db_err)?
        {
            return Err(Status::failed_precondition(
                "Credential changed; reload Credentials and reconnect",
            ));
        }
        Ok(Response::new(pb::BeginOAuthResponse {
            authorization_url: provider.into(),
            job_id: id.to_string(),
        }))
    }

    type WatchCredentialJobStream = ReceiverStream<Result<pb::WatchCredentialJobResponse, Status>>;

    async fn begin_graphql_schema(
        &self,
        req: Request<pb::BeginGraphqlSchemaRequest>,
    ) -> Result<Response<pb::BeginGraphqlSchemaResponse>, Status> {
        let p = auth::principal(&req)?;
        let actor = p
            .user_id
            .ok_or_else(|| Status::permission_denied("missing actor"))?;
        let input = req.get_ref();
        let id = wormation_app::graphql::begin(
            &self.state.pool,
            p.tenant_id,
            actor,
            wormation_db::graphql::Kind::Graphql,
            &input.endpoint,
            input.credential_id.as_deref().map(parse_id).transpose()?,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::BeginGraphqlSchemaResponse {
            job_id: id.to_string(),
        }))
    }

    async fn get_graphql_schema(
        &self,
        req: Request<pb::GetGraphqlSchemaRequest>,
    ) -> Result<Response<pb::GetGraphqlSchemaResponse>, Status> {
        let p = auth::principal(&req)?;
        let actor = p
            .user_id
            .ok_or_else(|| Status::permission_denied("missing actor"))?;
        let page = wormation_app::graphql::get(
            &self.state.pool,
            p.tenant_id,
            actor,
            wormation_db::graphql::Kind::Graphql,
            parse_id(&req.get_ref().job_id)?,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::GetGraphqlSchemaResponse {
            schema_json: page.schema_json.unwrap_or_default(),
            error: page.error.unwrap_or_default(),
        }))
    }

    async fn begin_grpc_reflection(
        &self,
        req: Request<pb::BeginGrpcReflectionRequest>,
    ) -> Result<Response<pb::BeginGrpcReflectionResponse>, Status> {
        let p = auth::principal(&req)?;
        let actor = p
            .user_id
            .ok_or_else(|| Status::permission_denied("missing actor"))?;
        let input = req.get_ref();
        let id = wormation_app::graphql::begin(
            &self.state.pool,
            p.tenant_id,
            actor,
            wormation_db::graphql::Kind::Grpc,
            &input.endpoint,
            input.credential_id.as_deref().map(parse_id).transpose()?,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::BeginGrpcReflectionResponse {
            job_id: id.to_string(),
        }))
    }

    async fn get_grpc_reflection(
        &self,
        req: Request<pb::GetGrpcReflectionRequest>,
    ) -> Result<Response<pb::GetGrpcReflectionResponse>, Status> {
        let p = auth::principal(&req)?;
        let actor = p
            .user_id
            .ok_or_else(|| Status::permission_denied("missing actor"))?;
        let page = wormation_app::graphql::get(
            &self.state.pool,
            p.tenant_id,
            actor,
            wormation_db::graphql::Kind::Grpc,
            parse_id(&req.get_ref().job_id)?,
        )
        .await
        .map_err(app_err)?;
        let definition = page
            .schema_json
            .map(|json| serde_json::from_str(&json))
            .transpose()
            .map_err(|_| Status::internal("invalid service definition"))?;
        Ok(Response::new(pb::GetGrpcReflectionResponse {
            definition: definition.map(grpc_definition),
            error: page.error.unwrap_or_default(),
        }))
    }

    async fn inspect_grpc_definition(
        &self,
        req: Request<pb::InspectGrpcDefinitionRequest>,
    ) -> Result<Response<pb::InspectGrpcDefinitionResponse>, Status> {
        use wormation_integrations::grpc;
        let input = req.into_inner();
        let definition = tokio::task::spawn_blocking(move || {
            let method = Some(input.method.as_str()).filter(|method| !method.is_empty());
            if input.files.is_empty() {
                return grpc::select(&input.descriptor, method);
            }
            let files = input.files.into_iter().map(|file| (file.name, file.text));
            let all = grpc::compile(files.collect())?;
            match method {
                Some(_) => grpc::select(&all.descriptor, method),
                None => Ok(all),
            }
        })
        .await
        .map_err(|_| Status::internal("could not read the service definition"))?
        .map_err(Status::invalid_argument)?;
        Ok(Response::new(pb::InspectGrpcDefinitionResponse {
            definition: Some(grpc_definition(definition)),
        }))
    }

    async fn browse_remote_directory(
        &self,
        req: Request<pb::BrowseRemoteDirectoryRequest>,
    ) -> Result<Response<pb::BrowseRemoteDirectoryResponse>, Status> {
        use wormation_app::remote_directories;
        let tenant = auth::tenant(&req)?;
        let input = req.into_inner();
        let list = remote_directories::browse(
            &self.state.pool,
            tenant,
            remote_directories::Request {
                protocol: input.protocol,
                credential_id: input.credential_id,
                jump_id: input.jump_id,
                include_files: input.include_files,
                path: input.path,
            },
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::BrowseRemoteDirectoryResponse {
            path: list.path,
            ancestors: list.ancestors,
            directories: list.directories,
            files_included: list.files.is_some(),
            files: list.files.unwrap_or_default(),
        }))
    }

    async fn begin_database_catalog(
        &self,
        req: Request<pb::BeginDatabaseCatalogRequest>,
    ) -> Result<Response<pb::BeginDatabaseCatalogResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let input = req.into_inner();
        let credential = parse_id(&input.credential_id)?;
        let current = credentials::get(&self.state.pool, Address { tenant, credential })
            .await
            .map_err(db_err)?
            .filter(|row| matches!(row.kind.as_str(), "postgres" | "mysql" | "mssql" | "oracle"))
            .ok_or_else(|| Status::not_found("database credential not found"))?;
        self.check_key(&current)?;
        let request = database_catalog::Request {
            namespace: input.namespace,
            relation: input.relation,
            search: input.search,
            offset: input.offset,
            limit: input.limit.unwrap_or(50),
        };
        let id = database_catalog::begin(&self.state.pool, tenant, credential, &request)
            .await
            .map_err(app_err)?;
        Ok(Response::new(pb::BeginDatabaseCatalogResponse {
            job_id: id.to_string(),
        }))
    }

    async fn get_database_catalog(
        &self,
        req: Request<pb::GetDatabaseCatalogRequest>,
    ) -> Result<Response<pb::GetDatabaseCatalogResponse>, Status> {
        let job = database_catalog::get(
            &self.state.pool,
            auth::tenant(&req)?,
            parse_id(&req.get_ref().job_id)?,
        )
        .await
        .map_err(app_err)?;
        let (names, next_offset, columns) = job
            .page
            .map(|page| (page.0.names, page.0.next_offset, page.0.columns))
            .unwrap_or_default();
        Ok(Response::new(pb::GetDatabaseCatalogResponse {
            columns: columns
                .into_iter()
                .map(|column| pb::DatabaseColumn {
                    name: column.name,
                    native_type: column.native_type,
                    nullable: column.nullable,
                    has_default: column.has_default,
                    generated: column.generated,
                })
                .collect(),
            status: job.status,
            error: job.error.unwrap_or_default(),
            names,
            next_offset,
        }))
    }

    async fn begin_model_list(
        &self,
        req: Request<pb::BeginModelListRequest>,
    ) -> Result<Response<pb::BeginModelListResponse>, Status> {
        let purpose = match pb::ModelListPurpose::try_from(req.get_ref().purpose) {
            Ok(pb::ModelListPurpose::Unspecified) => None,
            Ok(pb::ModelListPurpose::Chat) => Some(wormation_ai::ModelPurpose::Chat),
            Ok(pb::ModelListPurpose::Embedding) => Some(wormation_ai::ModelPurpose::Embedding),
            Ok(pb::ModelListPurpose::Decision) => Some(wormation_ai::ModelPurpose::Decision),
            Err(_) => return Err(Status::invalid_argument("invalid model list purpose")),
        };
        let address = Address {
            tenant: auth::tenant(&req)?,
            credential: parse_id(&req.get_ref().id)?,
        };
        let current = credentials::get(&self.state.pool, address)
            .await
            .map_err(db_err)?
            .ok_or_else(|| Status::not_found("credential not found"))?;
        let (allowed, message) = if purpose == Some(wormation_ai::ModelPurpose::Decision) {
            (
                wormation_ai::DECISION_CREDENTIALS,
                "select a credential that supports decisions",
            )
        } else if purpose == Some(wormation_ai::ModelPurpose::Embedding) {
            (
                wormation_ai::EMBEDDING_CREDENTIALS,
                "select a credential that supports embeddings",
            )
        } else {
            (
                wormation_ai::CHAT_CREDENTIALS,
                "select an AI provider credential",
            )
        };
        if !allowed.contains(&current.kind.as_str()) {
            return Err(Status::invalid_argument(message));
        }
        self.check_key(&current)?;
        let id = Uuid::new_v4();
        credential_jobs::models(&self.state.pool, address, id, purpose)
            .await
            .map_err(db_err)?;
        Ok(Response::new(pb::BeginModelListResponse {
            job_id: id.to_string(),
        }))
    }

    async fn watch_credential_job(
        &self,
        req: Request<pb::WatchCredentialJobRequest>,
    ) -> Result<Response<Self::WatchCredentialJobStream>, Status> {
        let tenant = auth::tenant(&req)?;
        let id = parse_id(&req.get_ref().job_id)?;
        let pool = self.state.pool.clone();
        let first = credential_jobs::status(&pool, tenant, id)
            .await
            .map_err(db_err)?
            .ok_or_else(|| Status::not_found("credential operation not found"))?;
        let (send, receive) = mpsc::channel(4);
        tokio::spawn(async move {
            let mut current = first;
            let mut last = String::new();
            loop {
                if last != current.status {
                    last.clone_from(&current.status);
                    let job = pb::CredentialJob {
                        id: id.to_string(),
                        status: current.status,
                        error: current.error.unwrap_or_default(),
                        models: current.models,
                        sftp_host_key_fingerprint: current.sftp_host_key_fingerprint,
                    };
                    if send
                        .send(Ok(pb::WatchCredentialJobResponse { job: Some(job) }))
                        .await
                        .is_err()
                        || matches!(last.as_str(), "succeeded" | "failed")
                    {
                        break;
                    }
                }
                tokio::select! {
                    _ = send.closed() => break,
                    _ = tokio::time::sleep(Duration::from_millis(500)) => {}
                }
                current = match credential_jobs::status(&pool, tenant, id).await {
                    Ok(Some(current)) => current,
                    Ok(None) => {
                        let _ = send
                            .send(Err(Status::not_found(
                                "credential operation no longer exists",
                            )))
                            .await;
                        break;
                    }
                    Err(err) => {
                        let _ = send.send(Err(db_err(err))).await;
                        break;
                    }
                };
            }
        });
        Ok(Response::new(ReceiverStream::new(receive)))
    }

    async fn list_secret_managers(
        &self,
        req: Request<pb::ListSecretManagersRequest>,
    ) -> Result<Response<pb::ListSecretManagersResponse>, Status> {
        let p = auth::principal(&req)?;
        managers::admin(p)?;
        let managers = secret_managers::list(&self.state.pool, p.tenant_id)
            .await
            .map_err(db_err)?
            .into_iter()
            .map(managers::metadata)
            .collect();
        let references = secret_managers::references(&self.state.pool, p.tenant_id)
            .await
            .map_err(db_err)?
            .into_iter()
            .map(|r| pb::ManagedSecret {
                id: r.id.to_string(),
                manager_id: r.manager_id.to_string(),
                path: r.path.unwrap_or_default(),
                key: r.field_key.unwrap_or_default(),
                connect: r.connect_locator.map(|selector| pb::ConnectLocator {
                    vault_id: selector.0.vault_id,
                    item_id: selector.0.item_id,
                    field_id: selector.0.field_id,
                }),
                label: r.label,
                usage: r.usage,
            })
            .collect();
        Ok(Response::new(pb::ListSecretManagersResponse {
            managers,
            references,
        }))
    }
    async fn save_secret_manager(
        &self,
        req: Request<pb::SaveSecretManagerRequest>,
    ) -> Result<Response<pb::SaveSecretManagerResponse>, Status> {
        let p = auth::principal(&req)?.clone();
        managers::admin(&p)?;
        let (c, _) = self.prepare(p.tenant_id, req.into_inner()).await?;
        let row = secret_managers::save(&self.state.pool, p.tenant_id, &c)
            .await
            .map_err(db_err)?
            .ok_or_else(|| {
                Status::aborted("Name already in use or settings changed. Reload and retry.")
            })?;
        super::audit(&self.state.pool, &p, "secret_manager.save", Some(row.id)).await;
        Ok(Response::new(pb::SaveSecretManagerResponse {
            manager: Some(managers::metadata(row)),
        }))
    }
    async fn delete_secret_manager(
        &self,
        req: Request<pb::DeleteSecretManagerRequest>,
    ) -> Result<Response<pb::DeleteSecretManagerResponse>, Status> {
        let p = auth::principal(&req)?;
        managers::admin(p)?;
        let r = req.get_ref();
        let id = parse_id(&r.id)?;
        if !secret_managers::delete(&self.state.pool, p.tenant_id, id, r.revision, r.reference)
            .await
            .map_err(db_err)?
        {
            return Err(Status::failed_precondition(
                "Still in use or changed. Reload and check references.",
            ));
        }
        super::audit(
            &self.state.pool,
            p,
            if r.reference {
                "secret_reference.delete"
            } else {
                "secret_manager.delete"
            },
            Some(id),
        )
        .await;
        Ok(Response::new(pb::DeleteSecretManagerResponse {}))
    }
    async fn check_secret_manager(
        &self,
        req: Request<pb::CheckSecretManagerRequest>,
    ) -> Result<Response<pb::CheckSecretManagerResponse>, Status> {
        let p = auth::principal(&req)?.clone();
        managers::admin(&p)?;
        Ok(Response::new(self.probe(&p, req.into_inner()).await?))
    }
    async fn list_o_auth_apps(
        &self,
        req: Request<pb::ListOAuthAppsRequest>,
    ) -> Result<Response<pb::ListOAuthAppsResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let rows = oauth_apps::list(&self.state.pool, tenant)
            .await
            .map_err(db_err)?;
        let key_id = self.state.credential_key.as_deref().map(SealKey::id);
        Ok(Response::new(pb::ListOAuthAppsResponse {
            apps: rows
                .into_iter()
                .map(|row| oauth_app_to_pb(row, key_id.as_deref()))
                .collect(),
        }))
    }

    async fn create_o_auth_app(
        &self,
        req: Request<pb::CreateOAuthAppRequest>,
    ) -> Result<Response<pb::CreateOAuthAppResponse>, Status> {
        let principal = auth::principal(&req)?.clone();
        let owner = auth::session_user(&req)?;
        let input = req.into_inner();
        let name = validate_name(&input.name)?;
        if name.is_empty() {
            return Err(Status::invalid_argument("OAuth app name is required"));
        }
        let provider_id = input.provider_id.trim();
        if provider_id != "custom" && presets::provider_by_id(provider_id).is_none() {
            return Err(Status::invalid_argument("unknown OAuth provider"));
        }
        let client_id = input.client_id.trim();
        if client_id.is_empty() || client_id.len() > 16 * 1024 {
            return Err(Status::invalid_argument("OAuth client ID is required"));
        }
        let key = self.key()?;
        let key_id = key.id();
        let address = Address {
            tenant: principal.tenant_id,
            credential: Uuid::new_v4(),
        };
        let managed = managers::oauth(
            &principal,
            input.managed_fields,
            &input.client_secret,
            input.external_secret_alias.as_deref(),
        )?;
        let (sealed_fields, external_fields) = build_oauth_app_secret(
            key,
            address,
            &input.client_secret,
            input.external_secret_alias.as_deref(),
            managed.is_empty(),
        )?;
        let app = oauth_apps::create(
            &self.state.pool,
            oauth_apps::Create {
                address,
                owner,
                provider_id,
                name,
                client_id,
                key_id: &key_id,
                sealed_fields: &sealed_fields,
                external_fields: &external_fields,
                managed: &managed,
                public_meta: &BTreeMap::new(),
            },
        )
        .await
        .map_err(db_err)?;
        super::audit(
            &self.state.pool,
            &principal,
            "oauth_app.create",
            Some(address.credential),
        )
        .await;
        Ok(Response::new(pb::CreateOAuthAppResponse {
            app: Some(oauth_app_to_pb(app, Some(&key_id))),
        }))
    }

    async fn update_o_auth_app(
        &self,
        req: Request<pb::UpdateOAuthAppRequest>,
    ) -> Result<Response<pb::UpdateOAuthAppResponse>, Status> {
        let principal = auth::principal(&req)?.clone();
        let input = req.into_inner();
        let address = Address {
            tenant: principal.tenant_id,
            credential: parse_id(&input.id)?,
        };
        let pool = &self.state.pool;
        let current = oauth_apps::get(pool, address)
            .await
            .map_err(db_err)?
            .ok_or_else(|| Status::not_found("OAuth app not found"))?;
        let key = self.key()?;
        let key_id = key.id();
        if let Some(expected) = input.replace_secrets_at {
            if !input.name.trim().is_empty()
                || input.external_secret_alias.is_some()
                || !input.managed_fields.is_empty()
            {
                return Err(Status::invalid_argument(
                    "only the client secret can be supplied when replacing secrets",
                ));
            }
            let expected = DateTime::parse_from_rfc3339(&expected)
                .map_err(|_| Status::invalid_argument("invalid OAuth app update timestamp"))?
                .to_utc();
            if current.key_id == key_id || current.updated_at != expected {
                return Err(Status::failed_precondition(
                    "OAuth app changed or no longer needs secret replacement; reload OAuth apps",
                ));
            }
            let (sealed_fields, _) =
                build_oauth_app_secret(key, address, &input.client_secret, None, true)?;
            let updated =
                oauth_apps::replace_secrets(pool, address, expected, &key_id, &sealed_fields)
                    .await
                    .map_err(db_err)?
                    .ok_or_else(|| {
                        Status::failed_precondition(
                            "OAuth app changed; reload OAuth apps and try again",
                        )
                    })?;
            super::audit(
                pool,
                &principal,
                "oauth_app.replace_secrets",
                Some(address.credential),
            )
            .await;
            return Ok(Response::new(pb::UpdateOAuthAppResponse {
                app: Some(oauth_app_to_pb(updated, Some(&key_id))),
            }));
        }
        let name = validate_name(&input.name)?;
        let managed = managers::oauth(
            &principal,
            input.managed_fields,
            &input.client_secret,
            input.external_secret_alias.as_deref(),
        )?;
        let (sealed_fields, external_fields) = build_oauth_app_secret(
            key,
            address,
            &input.client_secret,
            input.external_secret_alias.as_deref(),
            false,
        )?;
        if !sealed_fields.is_empty() && current.has_sealed_fields && current.key_id != key_id {
            return Err(Status::failed_precondition(DIFFERENT_CREDENTIAL_KEY));
        }
        let updated = oauth_apps::update(
            pool,
            address,
            oauth_apps::Changes {
                name,
                key_id: &key_id,
                fields: &sealed_fields,
                references: &external_fields,
                managed: &managed,
            },
        )
        .await
        .map_err(db_err)?
        .ok_or_else(|| {
            Status::failed_precondition("OAuth app was deleted or requires key rotation")
        })?;
        super::audit(
            pool,
            &principal,
            "oauth_app.update",
            Some(address.credential),
        )
        .await;
        Ok(Response::new(pb::UpdateOAuthAppResponse {
            app: Some(oauth_app_to_pb(updated, Some(&key_id))),
        }))
    }

    async fn delete_o_auth_app(
        &self,
        req: Request<pb::DeleteOAuthAppRequest>,
    ) -> Result<Response<pb::DeleteOAuthAppResponse>, Status> {
        let principal = auth::principal(&req)?;
        let address = Address {
            tenant: principal.tenant_id,
            credential: parse_id(&req.get_ref().id)?,
        };
        match oauth_apps::delete(&self.state.pool, address)
            .await
            .map_err(db_err)?
        {
            oauth_apps::Delete::Deleted => {
                super::audit(
                    &self.state.pool,
                    principal,
                    "oauth_app.delete",
                    Some(address.credential),
                )
                .await;
                Ok(Response::new(pb::DeleteOAuthAppResponse {}))
            }
            oauth_apps::Delete::Referenced => Err(Status::failed_precondition(
                "one or more credentials still use this OAuth app",
            )),
            oauth_apps::Delete::NotFound => Err(Status::not_found("OAuth app not found")),
        }
    }
}

async fn inbound_verifier(
    kind: &Kind<'_>,
    secrets: &SecretFields,
    public: &credentials::PublicMeta,
) -> Result<Option<String>, Status> {
    if kind.id == "webhookHeader"
        && let Some(name) = public.get("header")
        && axum::http::HeaderName::from_bytes(name.as_bytes()).is_err()
    {
        return Err(Status::invalid_argument("invalid webhook header name"));
    }
    let Some(value) = descriptor::by_id(kind.id)
        .and_then(|b| b.inbound_secret())
        .and_then(|field| secrets.get(field))
    else {
        return Ok(None);
    };
    if value.len() < 12 {
        return Err(Status::invalid_argument(
            "webhook secrets must be at least 12 bytes",
        ));
    }
    let value = zeroize::Zeroizing::new(value.to_owned());
    let hash = tokio::task::spawn_blocking(move || wormation_auth::hash_password(&value))
        .await
        .map_err(|_| Status::internal("hashing the webhook secret failed"))?
        .map_err(|_| Status::internal("hashing the webhook secret failed"))?;
    Ok(Some(hash))
}

fn validate_name(value: &str) -> Result<&str, Status> {
    let name = value.trim();
    if name.chars().count() > 200 {
        return Err(Status::invalid_argument(
            "credential name exceeds 200 characters",
        ));
    }
    Ok(name)
}

fn invalid_field(err: Error) -> Status {
    Status::invalid_argument(err.to_string())
}

fn validate_legacy_webhook(
    current: &credentials::Metadata,
    secrets: &SecretFields,
) -> Result<(), Status> {
    if current.kind == "webhookUrl"
        && current.public_meta.contains_key(presets::PRESET_ID_FIELD)
        && secrets.get("url").is_some()
    {
        return Err(Status::failed_precondition(
            "Create a plugin credential to change a retired webhook destination.",
        ));
    }
    Ok(())
}

fn reject_preset(preset_id: Option<&str>) -> Result<(), Status> {
    if preset_id.is_some_and(|id| !id.trim().is_empty()) {
        return Err(Status::invalid_argument(
            "Service presets have been retired. Choose a credential from an approved plugin or provider.",
        ));
    }
    Ok(())
}

fn require_flow_usage(principal: &auth::Principal) -> Result<(), Status> {
    if principal.allows(Scope::FlowsRead) && principal.allows(Scope::FlowsWrite) {
        Ok(())
    } else {
        Err(Status::permission_denied(
            "credential flow usage requires flows:read and flows:write",
        ))
    }
}

async fn saved_credential(
    pool: &wormation_db::PgPool,
    address: Address,
    row: credentials::Metadata,
    key_id: &str,
) -> Result<pb::Credential, Status> {
    let snapshot = webhook_verifiers::get(pool, address.tenant, row.id)
        .await
        .map_err(db_err)?;
    let verification = webhook_verification(&row, snapshot.as_ref());
    let mut credential = to_pb(row, Some(key_id), verification);
    if credential.r#type.starts_with("plugin:") {
        if wormation_db::plugins_dev::saved_only_types(pool, address.tenant)
            .await
            .map_err(db_err)?
            .contains(&credential.r#type)
        {
            let versions = wormation_db::plugins_dev::runtime_versions(pool, address.tenant)
                .await
                .map_err(db_err)?;
            credential.edit_type = plugin_types(versions, true)
                .into_iter()
                .find(|ty| ty.r#type == credential.r#type);
        }
        credential.linked_plugin_types =
            wormation_db::plugin_links::active(pool, address.tenant, &[address.credential])
                .await
                .map_err(db_err)?
                .remove(&address.credential)
                .unwrap_or_default();
    }
    Ok(credential)
}

fn inbound_binding(
    kind: &str,
    managed: &secret_managers::Approved,
) -> Option<(&'static str, Uuid)> {
    let field = descriptor::by_id(kind)?.inbound_secret()?;
    managed
        .get(field)
        .copied()
        .map(|reference| (field, reference))
}

fn webhook_verification(
    row: &credentials::Metadata,
    snapshot: Option<&webhook_verifiers::Snapshot>,
) -> Option<pb::WebhookVerification> {
    let field = descriptor::by_id(&row.kind)?.inbound_secret()?;
    let Some(reference) = row.managed_fields.0.get(field).copied() else {
        return Some(pb::WebhookVerification {
            state: "local".into(),
            checked_at: row.updated_at.to_rfc3339(),
            message: String::new(),
        });
    };
    match snapshot {
        Some(snapshot)
            if snapshot.reference_id == reference
                && snapshot.result.is_none()
                && snapshot.verifier.is_some() =>
        {
            Some(pb::WebhookVerification {
                state: "ready".into(),
                checked_at: snapshot
                    .resolved_at
                    .map(|at| at.to_rfc3339())
                    .unwrap_or_default(),
                message: String::new(),
            })
        }
        Some(snapshot) if snapshot.reference_id == reference => Some(pb::WebhookVerification {
            state: "unavailable".into(),
            checked_at: snapshot.last_attempt_at.to_rfc3339(),
            message: snapshot
                .result
                .clone()
                .unwrap_or_else(|| "Waiting for a worker to verify the secret.".into()),
        }),
        _ => Some(pb::WebhookVerification {
            state: "pending".into(),
            checked_at: String::new(),
            message: "Waiting for a worker to verify the secret.".into(),
        }),
    }
}

fn to_pb(
    row: credentials::Metadata,
    key_id: Option<&str>,
    webhook_verification: Option<pb::WebhookVerification>,
) -> pb::Credential {
    use credential_inventory::{OAuthStatus, SecretStorage};
    let storage = SecretStorage::from_sources(
        row.has_sealed_fields,
        !row.external_fields.0.is_empty() || !row.managed_fields.0.is_empty(),
    );
    let oauth_status = OAuthStatus::from_tokens(
        row.authorization_code,
        row.has_oauth_access_token,
        row.has_oauth_refresh_token,
    );
    pb::Credential {
        edit_type: legacy_edit_type(&row),
        edit_lock_reason: if row.protected_only {
            "This credential is managed by a protected operation. Review its binding in Plugins."
                .into()
        } else {
            String::new()
        },
        configured_secrets: configured_secrets(&row),
        linked_plugin_types: Vec::new(),
        id: row.id.to_string(),
        name: row.name,
        r#type: row.kind,
        public_meta: row.public_meta.0.into_iter().collect(),
        created_at: row.created_at.to_rfc3339(),
        updated_at: row.updated_at.to_rfc3339(),
        encryption_key_mismatch: row.has_sealed_fields
            && key_id.is_some_and(|key_id| row.key_id != key_id),
        managed_fields: managers::output(row.managed_fields.0),
        external_fields: row.external_fields.0.into_iter().collect(),
        secret_storage: match storage {
            SecretStorage::Local => pb::CredentialSecretStorage::Local,
            SecretStorage::External => pb::CredentialSecretStorage::External,
            SecretStorage::Mixed => pb::CredentialSecretStorage::Mixed,
            SecretStorage::None => pb::CredentialSecretStorage::None,
        }
        .into(),
        flow_count: None,
        oauth_app_id: row.oauth_app_id.map(|id| id.to_string()),
        oauth_status: match oauth_status {
            None => pb::CredentialOAuthStatus::Unspecified,
            Some(OAuthStatus::NotAuthorized) => pb::CredentialOAuthStatus::NotAuthorized,
            Some(OAuthStatus::Authorized) => pb::CredentialOAuthStatus::Authorized,
            Some(OAuthStatus::AuthorizedNoRefresh) => {
                pb::CredentialOAuthStatus::AuthorizedNoRefresh
            }
        }
        .into(),
        oauth_authorized_at: row.oauth_authorized_at.map(|ts| ts.to_rfc3339()),
        webhook_verification,
    }
}

fn build_oauth_app_secret(
    key: &SealKey,
    address: Address,
    client_secret: &str,
    external_alias: Option<&str>,
    creating: bool,
) -> Result<
    (
        wormation_credentials::SealedFields,
        wormation_credentials::ExternalFields,
    ),
    Status,
> {
    let secret = zeroize::Zeroizing::new(client_secret.to_owned());
    let alias = external_alias
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if secret.len() > 16 * 1024 {
        return Err(invalid_field(Error::FieldTooLong("clientSecret")));
    }
    if !secret.is_empty() && alias.is_some() {
        return Err(invalid_field(Error::DuplicateSecretSource("clientSecret")));
    }
    let mut external_fields = wormation_credentials::ExternalFields::new();
    let mut secrets = SecretFields::default();
    if let Some(alias) = alias {
        if !descriptor::valid_external_alias(alias) {
            return Err(invalid_field(Error::InvalidExternalField));
        }
        external_fields.insert("clientSecret".into(), alias.into());
    } else if !secret.is_empty() {
        secrets = SecretFields::from_strings(BTreeMap::from([(
            "clientSecret".into(),
            secret.as_str().to_owned(),
        )]));
    } else if creating {
        return Err(invalid_field(Error::RequiredField("clientSecret")));
    }
    let sealed_fields = key
        .seal_fields(address, &secrets)
        .map_err(|_| Status::internal("credential encryption failed"))?;
    Ok((sealed_fields, external_fields))
}

fn oauth_app_to_pb(row: oauth_apps::Metadata, key_id: Option<&str>) -> pb::OAuthApp {
    use credential_inventory::SecretStorage;
    let storage = SecretStorage::from_sources(
        row.has_sealed_fields,
        !row.external_fields.0.is_empty() || !row.managed_fields.0.is_empty(),
    );
    pb::OAuthApp {
        id: row.id.to_string(),
        provider_id: row.provider_id,
        name: row.name,
        client_id: row.client_id,
        secret_storage: match storage {
            SecretStorage::Local => pb::CredentialSecretStorage::Local,
            SecretStorage::External => pb::CredentialSecretStorage::External,
            SecretStorage::Mixed => pb::CredentialSecretStorage::Mixed,
            SecretStorage::None => pb::CredentialSecretStorage::None,
        }
        .into(),
        managed_fields: managers::output(row.managed_fields.0),
        external_fields: row.external_fields.0.into_iter().collect(),
        encryption_key_mismatch: row.has_sealed_fields
            && key_id.is_some_and(|key_id| row.key_id != key_id),
        credential_count: row.credential_count.max(0) as u64,
        created_at: row.created_at.to_rfc3339(),
        updated_at: row.updated_at.to_rfc3339(),
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::HashMap, sync::Arc};

    use wormation_credentials::OpenKey;
    use wormation_db::{DEFAULT_TENANT_ID, PgPool, users};

    use super::*;

    #[test]
    fn database_target_and_tls_edits_require_reentry() {
        for kind in ["postgres", "mssql", "oracle", "mysql"] {
            for name in ["tls", "host", "port"] {
                assert_eq!(edit::builtin(kind, name), edit::Policy::Destination);
            }
        }
    }

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn recover_credential_saved_under_another_key(pool: PgPool) {
        let tenant_id = DEFAULT_TENANT_ID;
        let user = users::create(&pool, tenant_id, "admin@example.invalid", "Admin", "unused")
            .await
            .unwrap();
        let principal = auth::Principal {
            user_id: Some(user.id),
            tenant_id,
            email: "admin@example.invalid".into(),
            display_name: "Admin".into(),
            api_token: None,
            role: wormation_auth::Role::Admin,
            super_admin: false,
        };
        fn request<T>(message: T, principal: &auth::Principal) -> Request<T> {
            let mut req = Request::new(message);
            req.extensions_mut().insert(principal.clone());
            req
        }

        let address = Address {
            tenant: tenant_id,
            credential: Uuid::new_v4(),
        };
        let old_key = OpenKey::generate().public();
        let key = OpenKey::generate();
        let old_fields = SecretFields::from_strings(BTreeMap::from([
            ("password".into(), "old-password".into()),
            ("obsolete".into(), "must not survive".into()),
        ]));
        let public_meta = BTreeMap::from([
            ("host".into(), "postgres.example.invalid".into()),
            ("database".into(), "datasets".into()),
            ("username".into(), "test".into()),
        ]);
        let saved = credentials::create(
            &pool,
            credentials::Create {
                address,
                owner: user.id,
                name: "Datasets",
                kind: "postgres",
                key_id: &old_key.id(),
                sealed_fields: &old_key.seal_fields(address, &old_fields).unwrap(),
                public_meta: &public_meta,
                inbound_verifier: None,
            },
        )
        .await
        .unwrap();
        let api = CredentialApi::new(AppState {
            pool: pool.clone(),
            registry: wormation_nodes::Registry::with_builtins(&Default::default()),
            plugins: Default::default(),
            events: wormation_app::events::RunEvents::start(pool.clone()),
            login_limiter: Arc::new(wormation_auth::RateLimiter::new(
                10,
                Duration::from_secs(60),
            )),
            credential_key: Some(Arc::new(key.public())),
            oauth_redirect: None,
            oidc: None,
            passkeys: None,
            public_url: None,
            webhook_max_body_bytes: 1024,
            trusted_proxies: Default::default(),
            editor_trace_detail: false,
            webhook_auth_slots: Arc::new(tokio::sync::Semaphore::new(1)),
            github_signing_keys: Default::default(),
            node_preview_slots: Arc::new(tokio::sync::Semaphore::new(1)),
        });
        let listed = api
            .list_credentials(request(pb::ListCredentialsRequest::default(), &principal))
            .await
            .unwrap()
            .into_inner();
        assert!(listed.credentials[0].encryption_key_mismatch);
        assert_eq!(
            listed.credentials[0].secret_storage(),
            pb::CredentialSecretStorage::Local
        );
        assert_eq!(listed.credentials[0].flow_count, None);
        let test = || {
            request(
                pb::TestCredentialRequest {
                    id: address.credential.to_string(),
                    ..Default::default()
                },
                &principal,
            )
        };
        assert_eq!(
            api.test_credential(test()).await.unwrap_err().message(),
            DIFFERENT_CREDENTIAL_KEY
        );
        assert!(credential_jobs::claim(&pool).await.unwrap().is_none());

        let replace = |fields: HashMap<String, String>, version| {
            request(
                pb::UpdateCredentialRequest {
                    id: address.credential.to_string(),
                    fields,
                    replace_secrets_at: Some(version),
                    ..Default::default()
                },
                &principal,
            )
        };
        let version = saved.updated_at.to_rfc3339();
        let new_fields = HashMap::from([("password".into(), "new-password".into())]);
        let stale = (saved.updated_at - chrono::Duration::seconds(1)).to_rfc3339();
        assert_eq!(
            api.update_credential(replace(new_fields.clone(), stale))
                .await
                .unwrap_err()
                .code(),
            tonic::Code::FailedPrecondition
        );
        assert_eq!(
            api.update_credential(replace(HashMap::new(), version.clone()))
                .await
                .unwrap_err()
                .code(),
            tonic::Code::InvalidArgument
        );
        let updated = api
            .update_credential(replace(new_fields.clone(), version.clone()))
            .await
            .unwrap()
            .into_inner()
            .credential
            .unwrap();
        assert_eq!(updated.id, address.credential.to_string());
        assert_eq!(updated.name, saved.name);
        assert_eq!(updated.public_meta, HashMap::from_iter(public_meta));
        assert!(!updated.encryption_key_mismatch);
        assert_eq!(
            api.update_credential(replace(new_fields, version))
                .await
                .unwrap_err()
                .code(),
            tonic::Code::FailedPrecondition
        );

        api.update_credential(request(
            pb::UpdateCredentialRequest {
                id: updated.id,
                name: "Renamed".into(),
                fields: HashMap::from([("password".into(), String::new())]),
                ..Default::default()
            },
            &principal,
        ))
        .await
        .unwrap();
        let encrypted = credentials::sealed(&pool, address).await.unwrap().unwrap();
        assert_eq!(encrypted.metadata.key_id, key.public().id());
        assert_eq!(encrypted.sealed_fields.0.len(), 1);
        assert_eq!(
            key.open_fields(address, &encrypted.sealed_fields.0)
                .unwrap()
                .get("password"),
            Some("new-password")
        );

        let id = api
            .test_credential(test())
            .await
            .unwrap()
            .into_inner()
            .job_id;
        let job = credential_jobs::claim(&pool).await.unwrap().unwrap();
        assert_eq!(job.id.to_string(), id);
        assert_eq!(job.credential_id, Some(address.credential));
    }

    async fn draft_api(pool: &PgPool) -> (CredentialApi, auth::Principal, OpenKey) {
        let tenant_id = DEFAULT_TENANT_ID;
        let user = users::create(pool, tenant_id, "draft@example.invalid", "Draft", "unused")
            .await
            .unwrap();
        let key = OpenKey::generate();
        let api = CredentialApi::new(AppState {
            pool: pool.clone(),
            registry: wormation_nodes::Registry::with_builtins(&Default::default()),
            plugins: Default::default(),
            events: wormation_app::events::RunEvents::start(pool.clone()),
            login_limiter: Arc::new(wormation_auth::RateLimiter::new(
                10,
                Duration::from_secs(60),
            )),
            credential_key: Some(Arc::new(key.public())),
            oauth_redirect: None,
            oidc: None,
            passkeys: None,
            public_url: None,
            webhook_max_body_bytes: 1024,
            trusted_proxies: Default::default(),
            editor_trace_detail: false,
            webhook_auth_slots: Arc::new(tokio::sync::Semaphore::new(1)),
            github_signing_keys: Default::default(),
            node_preview_slots: Arc::new(tokio::sync::Semaphore::new(1)),
        });
        (
            api,
            auth::Principal {
                user_id: Some(user.id),
                tenant_id,
                email: user.email.clone(),
                display_name: user.display_name.clone(),
                api_token: None,
                role: wormation_auth::Role::Admin,
                super_admin: false,
            },
            key,
        )
    }

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn edits_require_new_authentication_for_the_loaded_target(pool: PgPool) {
        let (api, principal, key) = draft_api(&pool).await;
        fn req<T>(body: T, p: &auth::Principal) -> Request<T> {
            let mut r = Request::new(body);
            r.extensions_mut().insert(p.clone());
            r
        }
        let fields = |pairs: &[(&str, &str)]| {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect::<HashMap<_, _>>()
        };
        for (kind, initial, target, required) in [
            (
                "openAiApi",
                vec![("apiKey", "old"), ("model", "fixture")],
                ("baseUrl", "https://other.invalid/v1"),
                vec!["apiKey"],
            ),
            (
                "mcpServer",
                vec![("baseUrl", "https://one.invalid")],
                ("baseUrl", "https://two.invalid"),
                vec![],
            ),
            (
                "ollama",
                vec![("baseUrl", "https://one.invalid"), ("apiKey", "old")],
                ("baseUrl", "https://two.invalid"),
                vec!["apiKey"],
            ),
            (
                "s3",
                vec![
                    ("baseUrl", "https://s3.invalid"),
                    ("region", "x"),
                    ("bucket", "data"),
                    ("accessKeyId", "one"),
                    ("secretAccessKey", "two"),
                    ("sessionToken", "three"),
                ],
                ("bucket", "archive"),
                vec!["accessKeyId", "secretAccessKey", "sessionToken"],
            ),
            (
                "postgres",
                vec![
                    ("host", "db"),
                    ("database", "sales"),
                    ("username", "reader"),
                    ("password", "old"),
                ],
                ("database", "orders"),
                vec!["password"],
            ),
            (
                "httpBearer",
                vec![("origin", "https://one.invalid")],
                ("origin", "https://two.invalid"),
                vec!["token"],
            ),
        ] {
            let external = if kind == "httpBearer" {
                fields(&[("token", "fixture")])
            } else {
                HashMap::new()
            };
            let saved = api
                .create_credential(req(
                    pb::CreateCredentialRequest {
                        name: kind.into(),
                        r#type: kind.into(),
                        fields: fields(&initial),
                        external_fields: external.clone(),
                        ..Default::default()
                    },
                    &principal,
                ))
                .await
                .unwrap()
                .into_inner()
                .credential
                .unwrap();
            let address = Address {
                tenant: principal.tenant_id,
                credential: parse_id(&saved.id).unwrap(),
            };
            let update = |values, revision| {
                req(
                    pb::UpdateCredentialRequest {
                        id: saved.id.clone(),
                        expected_updated_at: revision,
                        fields: values,
                        ..Default::default()
                    },
                    &principal,
                )
            };
            let draft = |values| {
                req(
                    pb::TestDraftCredentialRequest {
                        credential_id: Some(saved.id.clone()),
                        r#type: kind.into(),
                        expected_updated_at: Some(saved.updated_at.clone()),
                        fields: values,
                        ..Default::default()
                    },
                    &principal,
                )
            };
            let mut values = fields(&[target]);
            if kind == "openAiApi" {
                let replacement = fields(&[("apiKey", "replacement-only")]);
                let mut legacy = draft(replacement.clone());
                legacy.get_mut().expected_updated_at = None;
                let error = api.test_draft_credential(legacy).await.unwrap_err();
                assert!(error.message().contains("Upgrade"));
                assert!(!error.message().contains("replacement-only"));
                assert!(
                    api.update_credential(update(replacement, None))
                        .await
                        .is_err()
                );
                for url in [
                    "https://user@other.invalid",
                    "https://other.invalid/?q=x",
                    "https://other.invalid/#x",
                    "file:///tmp",
                ] {
                    let invalid = fields(&[("apiKey", "secret-sentinel"), ("baseUrl", url)]);
                    let error = api
                        .test_draft_credential(draft(invalid.clone()))
                        .await
                        .unwrap_err();
                    assert!(!error.message().contains("secret-sentinel"));
                    assert!(
                        api.update_credential(update(invalid, Some(saved.updated_at.clone())))
                            .await
                            .is_err()
                    );
                }
            }
            for name in &required {
                assert!(saved.configured_secrets.iter().any(|key| key == name));
                let mut missing = update(values.clone(), Some(saved.updated_at.clone()));
                missing.get_mut().external_fields = external.clone();
                assert!(api.update_credential(missing).await.is_err());
                assert!(
                    api.test_draft_credential(draft(values.clone()))
                        .await
                        .is_err()
                );
                values.insert(name.to_string(), "fresh".to_string());
            }
            assert!(
                api.update_credential(update(values.clone(), None))
                    .await
                    .is_err()
            );
            assert!(credential_jobs::claim(&pool).await.unwrap().is_none());
            api.test_draft_credential(draft(values.clone()))
                .await
                .unwrap();
            let job = credential_jobs::claim(&pool).await.unwrap().unwrap();
            assert!(job.edit_snapshot);
            let before = credentials::get(&pool, address).await.unwrap().unwrap();
            assert_eq!(job.credential_version, Some(before.updated_at));
            let payload = key
                .open_fields(job.payload(), &job.sealed_payload.0)
                .unwrap();
            for name in required {
                assert_eq!(payload.get(name), Some("fresh"));
            }
            let snapshot = &job.draft_meta.as_ref().unwrap().public_meta;
            assert_eq!(snapshot[target.0], target.1);
            assert_ne!(before.public_meta.get(target.0), snapshot.get(target.0));
            if kind == "openAiApi" {
                assert_eq!(snapshot["model"], "fixture");
            }
            let saved_edit = api
                .update_credential(update(values.clone(), Some(saved.updated_at.clone())))
                .await
                .unwrap()
                .into_inner()
                .credential
                .unwrap();
            assert_eq!(saved_edit.id, saved.id);
            assert_eq!(saved_edit.public_meta[target.0], target.1);
            assert!(saved_edit.external_fields.is_empty());
            assert!(
                api.test_draft_credential(draft(values.clone()))
                    .await
                    .is_err()
            );
            assert!(
                api.update_credential(update(values, Some(saved.updated_at.clone())))
                    .await
                    .is_err()
            );
            assert!(credential_jobs::claim(&pool).await.unwrap().is_none());
        }
    }

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn moved_ssh_approval_is_only_for_the_exact_draft(pool: PgPool) {
        let (api, principal, _) = draft_api(&pool).await;
        fn req<T>(body: T, p: &auth::Principal) -> Request<T> {
            let mut r = Request::new(body);
            r.extensions_mut().insert(p.clone());
            r
        }
        let saved = api
            .create_credential(req(
                pb::CreateCredentialRequest {
                    name: "Files".into(),
                    r#type: "sftp".into(),
                    fields: HashMap::from([
                        ("host".into(), "first.invalid".into()),
                        ("username".into(), "reader".into()),
                        ("password".into(), "original".into()),
                        ("fingerprint".into(), "SHA256:first".into()),
                    ]),
                    ..Default::default()
                },
                &principal,
            ))
            .await
            .unwrap()
            .into_inner()
            .credential
            .unwrap();
        let fields = HashMap::from([
            ("host".into(), "second.invalid".into()),
            ("password".into(), "replacement".into()),
        ]);
        let draft = pb::TestDraftCredentialRequest {
            credential_id: Some(saved.id.clone()),
            r#type: saved.r#type.clone(),
            fields: fields.clone(),
            expected_updated_at: Some(saved.updated_at.clone()),
            ..Default::default()
        };
        let job_id = api
            .test_draft_credential(req(draft, &principal))
            .await
            .unwrap()
            .into_inner()
            .job_id;
        let job = credential_jobs::claim(&pool).await.unwrap().unwrap();
        assert!(
            !job.draft_meta
                .as_ref()
                .unwrap()
                .public_meta
                .contains_key("fingerprint")
        );
        credential_jobs::finish_sftp_host_key_discovery(&pool, &job, "SHA256:second")
            .await
            .unwrap();
        let mut update = pb::UpdateCredentialRequest {
            id: saved.id,
            fields,
            expected_updated_at: Some(saved.updated_at),
            ..Default::default()
        };
        assert!(
            api.update_credential(req(update.clone(), &principal))
                .await
                .is_err()
        );
        update.draft_host_key = Some(pb::SftpHostKeyApproval {
            job_id,
            fingerprint: "SHA256:second".into(),
        });
        let mut other = update.clone();
        other.fields.insert("port".into(), "2222".into());
        assert!(api.update_credential(req(other, &principal)).await.is_err());
        let result = api
            .update_credential(req(update, &principal))
            .await
            .unwrap()
            .into_inner()
            .credential
            .unwrap();
        assert_eq!(result.public_meta["fingerprint"], "SHA256:second");
        assert_eq!(result.public_meta["host"], "second.invalid");
    }

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn mqtt_tls_edits_never_reuse_passwords(pool: PgPool) {
        let (api, principal, _) = draft_api(&pool).await;
        fn req<T>(body: T, p: &auth::Principal) -> Request<T> {
            let mut r = Request::new(body);
            r.extensions_mut().insert(p.clone());
            r
        }
        let saved = api
            .create_credential(req(
                pb::CreateCredentialRequest {
                    name: "Broker".into(),
                    r#type: "mqtt".into(),
                    fields: HashMap::from([
                        ("host".into(), "broker.example".into()),
                        ("port".into(), "1883".into()),
                    ]),
                    ..Default::default()
                },
                &principal,
            ))
            .await
            .unwrap()
            .into_inner()
            .credential
            .unwrap();
        let revision = std::cell::RefCell::new(saved.updated_at.clone());
        let update = |fields: &[(&str, &str)]| {
            req(
                pb::UpdateCredentialRequest {
                    id: saved.id.clone(),
                    expected_updated_at: Some(revision.borrow().clone()),
                    fields: fields.iter().map(|&(k, v)| (k.into(), v.into())).collect(),
                    ..Default::default()
                },
                &principal,
            )
        };
        let draft = |tls: &str| {
            req(
                pb::TestDraftCredentialRequest {
                    credential_id: Some(saved.id.clone()),
                    r#type: "mqtt".into(),
                    expected_updated_at: Some(revision.borrow().clone()),
                    fields: HashMap::from([("tls".into(), tls.into())]),
                    ..Default::default()
                },
                &principal,
            )
        };

        api.test_draft_credential(draft("disable")).await.unwrap();
        let job = credential_jobs::claim(&pool).await.unwrap().unwrap();
        assert!(job.edit_snapshot);
        assert_eq!(job.credential_id, Some(parse_id(&saved.id).unwrap()));
        let meta = job.draft_meta.unwrap().0.public_meta;
        assert_eq!(meta["tls"], "disable");
        assert_eq!(meta["host"], "broker.example");
        for fields in [
            vec![("tls", "disable")],
            vec![("username", "reader"), ("password", "original")],
            vec![("tls", "disable")],
        ] {
            let result = api
                .update_credential(update(&fields))
                .await
                .unwrap()
                .into_inner()
                .credential
                .unwrap();
            revision.replace(result.updated_at);
        }
        assert_eq!(
            api.test_draft_credential(draft("verify-full"))
                .await
                .unwrap_err()
                .code(),
            tonic::Code::InvalidArgument
        );
        for fields in [
            vec![("tls", ""), ("password", "")],
            vec![("tls", "verify-full"), ("username", "")],
            vec![("tls", "require"), ("password", "fresh")],
            vec![
                ("tls", "verify-full"),
                ("password", "********"),
                ("host", "other.example"),
            ],
            vec![("tls", "verify-full"), ("password", ""), ("port", "8883")],
        ] {
            assert_eq!(
                api.update_credential(update(&fields))
                    .await
                    .unwrap_err()
                    .code(),
                tonic::Code::InvalidArgument
            );
        }
        let updated = api
            .update_credential(update(&[("tls", "verify-full"), ("password", "fresh")]))
            .await
            .unwrap()
            .into_inner()
            .credential
            .unwrap();
        assert_eq!(updated.id, saved.id);
        assert_eq!(updated.public_meta["tls"], "verify-full");
        assert_eq!(updated.public_meta["port"], "1883");
        revision.replace(updated.updated_at);
        assert_eq!(
            api.test_draft_credential(draft("disable"))
                .await
                .unwrap_err()
                .code(),
            tonic::Code::InvalidArgument
        );
    }

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn webhook_credentials_accept_managed_sources_and_clear_stale_state(pool: PgPool) {
        let (api, principal, key) = draft_api(&pool).await;
        fn req<T>(body: T, p: &auth::Principal) -> Request<T> {
            let mut r = Request::new(body);
            r.extensions_mut().insert(p.clone());
            r
        }
        let tenant = principal.tenant_id;
        let manager_id = Uuid::new_v4();
        secret_managers::save(
            &pool,
            tenant,
            &wormation_db::secret_managers::Connection {
                config: wormation_db::secret_managers::Manager {
                    id: manager_id,
                    name: "Fixture".into(),
                    provider: "openbao".into(),
                    origin: "https://vault.example.invalid".into(),
                    mount: "secret".into(),
                    auth_mount: String::new(),
                    revision: 0,
                    checked_at: None,
                    result: None,
                },
                key_id: key.public().id(),
                sealed_fields: sqlx::types::Json(Default::default()),
            },
        )
        .await
        .unwrap()
        .unwrap();
        let alias_error = api
            .create_credential(req(
                pb::CreateCredentialRequest {
                    name: "Webhook alias".into(),
                    r#type: "webhookBearer".into(),
                    external_fields: HashMap::from([("token".into(), "alias".into())]),
                    ..Default::default()
                },
                &principal,
            ))
            .await
            .unwrap_err();
        assert_eq!(alias_error.code(), tonic::Code::InvalidArgument);

        let managed_field = pb::ManagedSecret {
            manager_id: manager_id.to_string(),
            path: "webhooks/orders".into(),
            key: "token".into(),
            label: "Orders webhook".into(),
            ..Default::default()
        };
        let created = api
            .create_credential(req(
                pb::CreateCredentialRequest {
                    name: "Orders webhook".into(),
                    r#type: "webhookBasic".into(),
                    fields: HashMap::from([("username".into(), "orders".into())]),
                    managed_fields: HashMap::from([(
                        "password".to_string(),
                        managed_field.clone(),
                    )]),
                    ..Default::default()
                },
                &principal,
            ))
            .await
            .unwrap()
            .into_inner()
            .credential
            .unwrap();
        assert_eq!(
            created
                .webhook_verification
                .as_ref()
                .map(|status| status.state.as_str()),
            Some("pending")
        );
        assert_eq!(created.public_meta["username"], "orders");
        let reference_id = created.managed_fields["password"].id.clone();
        assert!(!reference_id.is_empty());
        let address = Address {
            tenant,
            credential: parse_id(&created.id).unwrap(),
        };
        let saved = credentials::get(&pool, address).await.unwrap().unwrap();
        assert!(
            secret_managers::lookup(&pool, tenant, parse_id(&reference_id).unwrap())
                .await
                .is_ok()
        );
        let job = credential_jobs::claim(&pool).await.unwrap().unwrap();
        assert_eq!(job.kind, "webhook_verifier");
        assert_eq!(job.credential_id, Some(address.credential));
        credential_jobs::finish(&pool, &job, None).await.unwrap();
        let still_pending = api
            .list_credentials(req(pb::ListCredentialsRequest::default(), &principal))
            .await
            .unwrap()
            .into_inner()
            .credentials
            .into_iter()
            .find(|row| row.id == created.id)
            .unwrap();
        assert_eq!(
            still_pending
                .webhook_verification
                .map(|status| status.state),
            Some("pending".into())
        );

        let switched_local = api
            .update_credential(req(
                pb::UpdateCredentialRequest {
                    id: created.id.clone(),
                    fields: HashMap::from([("password".into(), "local-webhook-secret".into())]),
                    ..Default::default()
                },
                &principal,
            ))
            .await
            .unwrap()
            .into_inner()
            .credential
            .unwrap();
        assert!(switched_local.managed_fields.is_empty());
        assert_eq!(
            switched_local
                .webhook_verification
                .map(|status| status.state),
            Some("local".into())
        );
        let local = credentials::inbound(&pool, address).await.unwrap().unwrap();
        assert!(local.verifier.is_some());
        assert!(local.managed_fields.0.is_empty());
        assert!(
            webhook_verifiers::get(&pool, tenant, address.credential)
                .await
                .unwrap()
                .is_none()
        );

        let switched_managed = api
            .update_credential(req(
                pb::UpdateCredentialRequest {
                    id: created.id.clone(),
                    managed_fields: HashMap::from([(
                        "password".to_string(),
                        pb::ManagedSecret {
                            id: reference_id.clone(),
                            ..Default::default()
                        },
                    )]),
                    ..Default::default()
                },
                &principal,
            ))
            .await
            .unwrap()
            .into_inner()
            .credential
            .unwrap();
        assert_eq!(switched_managed.managed_fields["password"].id, reference_id);
        assert_eq!(
            switched_managed
                .webhook_verification
                .map(|status| status.state),
            Some("pending".into())
        );
        let local = credentials::inbound(&pool, address).await.unwrap().unwrap();
        assert!(local.verifier.is_none());
        assert_eq!(local.managed_fields.0["password"].to_string(), reference_id);

        let queued = credential_jobs::claim(&pool).await.unwrap().unwrap();
        let recheck = api
            .recheck_webhook_credential(req(
                pb::RecheckWebhookCredentialRequest {
                    id: created.id.clone(),
                },
                &principal,
            ))
            .await
            .unwrap()
            .into_inner();
        assert_eq!(recheck.job_id, queued.id.to_string());
        credential_jobs::finish(&pool, &queued, None).await.unwrap();
        let local_webhook = api
            .create_credential(req(
                pb::CreateCredentialRequest {
                    name: "Local webhook".into(),
                    r#type: "webhookHeader".into(),
                    fields: HashMap::from([
                        ("header".into(), "X-Orders-Key".into()),
                        ("value".into(), "local-webhook-secret".into()),
                    ]),
                    ..Default::default()
                },
                &principal,
            ))
            .await
            .unwrap()
            .into_inner()
            .credential
            .unwrap();
        assert_eq!(
            local_webhook
                .webhook_verification
                .map(|status| status.state),
            Some("local".into())
        );
        assert!(
            api.recheck_webhook_credential(req(
                pb::RecheckWebhookCredentialRequest {
                    id: local_webhook.id,
                },
                &principal,
            ))
            .await
            .is_err()
        );
        assert!(saved.managed_fields.0.contains_key("password"));
    }

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn plugin_oauth_api_binds_callback_to_reviewed_account(pool: PgPool) {
        use axum::{
            extract::{Query, State},
            http::StatusCode,
            response::IntoResponse,
        };
        use wormation_db::plugins;
        let (mut api, p, key) = draft_api(&pool).await;
        let redirect = "https://wormation.example/oauth/callback";
        api.state.oauth_redirect = Some(redirect.parse().unwrap());
        fn req<T>(body: T, p: &auth::Principal) -> Request<T> {
            let mut r = Request::new(body);
            r.extensions_mut().insert(p.clone());
            r
        }
        let tenant = p.tenant_id;
        let kind = "plugin:files";
        let hosts = ["auth.example".to_owned(), "shared.example".to_owned()];
        let recipe=serde_json::from_value(serde_json::json!({"definition":{
            "id":"files","label":"Files","origin":"https://shared.example",
            "fields":[{"name":"client_id","label":"Client ID","secret":false},{"name":"client_secret","label":"Client secret","secret":true}],
            "auth":{"kind":"oauth2_authorization_code","authorization_url":"https://auth.example/authorize",
              "token_url":"https://auth.example/token","client_id":"client_id","client_secret":"client_secret",
              "scope":"files.read","offline":true,"routes":[{"method":"GET","path":"/files/v1"}]}
        },"bindings":[]})).unwrap();
        let mut tx = pool.begin().await.unwrap();
        plugins::install(
            &mut tx,
            tenant,
            plugins::Upload {
                package: "accounts",
                version: "1.0.0",
                digest: &[4; 32],
                kinds: &[],
                hosts: &hosts,
                tenant_hosts: false,
                hosts_from_credentials: false,
                credential: false,
                component: &[],
                recipes: [(kind.to_owned(), recipe)].into(),
                icon: "",
                icons: serde_json::json!({}),
            },
            &[4; 32],
            None,
            None,
            plugins::Provider::Contract("accounts@1.0.0#fixture"),
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let approve = async |types: &[String]| {
            plugins::activate(
                &pool,
                tenant,
                plugins::Activation {
                    package: "accounts",
                    version: "1.0.0",
                    enabled: false,
                    hosts: &hosts,
                    credential: false,
                    approved_types: types,
                },
            )
            .await
            .unwrap()
            .unwrap();
        };
        approve(&[kind.into()]).await;
        let types = api
            .list_credential_types(req(pb::ListCredentialTypesRequest {}, &p))
            .await
            .unwrap()
            .into_inner()
            .types;
        assert!(
            types
                .iter()
                .any(|t| t.r#type == kind && t.authorization_code)
        );
        let saved = api
            .create_credential(req(
                pb::CreateCredentialRequest {
                    r#type: kind.into(),
                    name: "Files".into(),
                    fields: [
                        ("client_id".into(), "client".into()),
                        ("client_secret".into(), "sentinel-secret".into()),
                    ]
                    .into(),
                    ..Default::default()
                },
                &p,
            ))
            .await
            .unwrap()
            .into_inner()
            .credential
            .unwrap();
        let begin = || {
            api.begin_o_auth(req(
                pb::BeginOAuthRequest {
                    id: saved.id.clone(),
                },
                &p,
            ))
        };
        let started = begin().await.unwrap().into_inner();
        assert!(!started.authorization_url.contains("sentinel"));
        let url = url::Url::parse(&started.authorization_url).unwrap();
        assert_eq!(url.origin().ascii_serialization(), "https://auth.example");
        assert_eq!(url.path(), "/authorize");
        let pairs: BTreeMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(pairs.len(), url.query_pairs().count());
        for (field, expected) in [
            ("client_id", "client"),
            ("scope", "files.read"),
            ("code_challenge_method", "S256"),
            ("access_type", "offline"),
            ("prompt", "consent"),
            ("redirect_uri", redirect),
        ] {
            assert_eq!(pairs[field], expected);
        }
        let callback = async |state: &str| {
            let query =
                serde_json::from_value(serde_json::json!({"state":state,"code":"sentinel-code"}))
                    .unwrap();
            let response = crate::oauth_callback::callback(State(api.state.clone()), Query(query))
                .await
                .into_response();
            assert_eq!(response.headers()["cache-control"], "no-store");
            response.status()
        };
        assert_eq!(callback(&"0".repeat(64)).await, StatusCode::BAD_REQUEST);
        assert_eq!(callback(&pairs["state"]).await, StatusCode::ACCEPTED);
        assert_eq!(callback(&pairs["state"]).await, StatusCode::BAD_REQUEST);
        let job = credential_jobs::claim(&pool).await.unwrap().unwrap();
        assert_eq!(job.id.to_string(), started.job_id);
        assert_eq!(job.credential_id.unwrap().to_string(), saved.id);
        let fields = key
            .open_fields(
                Address {
                    tenant,
                    credential: job.id,
                },
                &job.sealed_payload.0,
            )
            .unwrap();
        assert_eq!(fields.get("code"), Some("sentinel-code"));
        assert_eq!(
            URL_SAFE_NO_PAD.encode(Sha256::digest(fields.get("verifier").unwrap().as_bytes())),
            pairs["code_challenge"]
        );
        assert!(fields.get("credentialVersion").is_some());
        approve(&[]).await;
        assert_eq!(
            begin().await.unwrap_err().code(),
            tonic::Code::FailedPrecondition
        );
    }

    /// Plan 371: accounts of linked providers use the same consent flow.
    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn linked_provider_accounts_authorize_while_linked(pool: PgPool) {
        use wormation_db::{plugins, plugins_dev};
        let (mut api, p, _) = draft_api(&pool).await;
        api.state.oauth_redirect =
            Some("https://wormation.example/oauth/callback".parse().unwrap());
        fn req<T>(body: T, p: &auth::Principal) -> Request<T> {
            let mut r = Request::new(body);
            r.extensions_mut().insert(p.clone());
            r
        }
        plugins_dev::configure(&pool, true).await.unwrap();
        let kind = "plugin:devlink.accounts.files:fixture";
        let hosts = ["auth.example".to_owned(), "shared.example".to_owned()];
        let recipe: wormation_credentials::plugin::Recipe = serde_json::from_value(serde_json::json!({"definition":{
            "id":"files","label":"Files","origin":"https://shared.example",
            "fields":[{"name":"client_id","label":"Client ID","secret":false},{"name":"client_secret","label":"Client secret","secret":true}],
            "auth":{"kind":"oauth2_authorization_code","authorization_url":"https://auth.example/authorize",
              "token_url":"https://auth.example/token","client_id":"client_id","client_secret":"client_secret",
              "scope":"files.read","offline":true,"routes":[{"method":"GET","path":"/files/v1"}]}
        },"bindings":[]})).unwrap();
        let policy = serde_json::json!({"provider":true});
        let nodes = ["devlink.reader.files.read".to_owned()];
        for (package, kinds, component) in [
            ("reader", &nodes[..], &b"wasm"[..]),
            ("accounts", &[][..], &[][..]),
        ] {
            let build = plugins_dev::Build {
                upload: plugins::Upload {
                    package,
                    version: "dev",
                    digest: &[4; 32],
                    kinds,
                    hosts: &hosts,
                    tenant_hosts: false,
                    hosts_from_credentials: false,
                    credential: false,
                    component,
                    recipes: [(kind.to_owned(), recipe.clone())].into(),
                    icon: "",
                    icons: serde_json::json!({}),
                },
                manifest: serde_json::json!({"id":package,"hosts":hosts}),
                root: package,
                path: package,
                component_path: "",
                extra_hosts: &[],
                actor: None,
                policy: Some(&policy),
                lookups: serde_json::json!({}),
                callback_triggers: Default::default(),
            };
            assert!(
                plugins_dev::publish(&pool, p.tenant_id, build, None)
                    .await
                    .unwrap()
            );
        }
        // Two links share the type, but it is offered once, by the provider.
        let types = api
            .list_credential_types(req(pb::ListCredentialTypesRequest {}, &p))
            .await
            .unwrap()
            .into_inner()
            .types;
        let types: Vec<_> = types.iter().filter(|t| t.r#type == kind).collect();
        assert_eq!(types.len(), 1);
        assert!(types[0].authorization_code && types[0].credential_provider);
        assert_eq!(types[0].plugin_package, "accounts");
        let saved = api
            .create_credential(req(
                pb::CreateCredentialRequest {
                    r#type: kind.into(),
                    name: "Files".into(),
                    fields: [
                        ("client_id".into(), "client".into()),
                        ("client_secret".into(), "sentinel-secret".into()),
                    ]
                    .into(),
                    ..Default::default()
                },
                &p,
            ))
            .await
            .unwrap()
            .into_inner()
            .credential
            .unwrap();
        let begin = || {
            api.begin_o_auth(req(
                pb::BeginOAuthRequest {
                    id: saved.id.clone(),
                },
                &p,
            ))
        };
        for package in ["accounts", "reader"] {
            let url = begin().await.unwrap().into_inner().authorization_url;
            assert!(url.starts_with("https://auth.example/authorize?"), "{url}");
            assert!(!url.contains("sentinel"));
            plugins_dev::unlink(&pool, p.tenant_id, package)
                .await
                .unwrap();
        }
        assert_eq!(
            begin().await.unwrap_err().code(),
            tonic::Code::FailedPrecondition
        );
    }

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn plugin_credential_lifecycle(pool: PgPool) {
        use wormation_db::plugins;
        let (api, p, key) = draft_api(&pool).await;
        let tenant = p.tenant_id;
        fn req<T>(body: T, p: &auth::Principal) -> Request<T> {
            let mut req = Request::new(body);
            req.extensions_mut().insert(p.clone());
            req
        }
        let hosts = ["example.org".to_owned()];
        let id = "plugin:demo";
        let recipe = serde_json::from_value(serde_json::json!({
            "definition":{"id":"account","label":"Example","origin":"https://example.org",
                "fields":[{"name":"key","label":"Secret","secret":true}],"test_path":"/me",
                "auth":{"kind":"bearer","token":"key"}},
            "bindings":[{"type":"account","kinds":["example.demo"]}]
        }))
        .unwrap();
        plugins::upload(
            &pool,
            tenant,
            plugins::Upload {
                package: "demo",
                version: "1.0.0",
                digest: &[1; 32],
                kinds: &["example.demo".into()],
                hosts: &hosts,
                tenant_hosts: false,
                hosts_from_credentials: false,
                credential: false,
                component: b"fixture",
                icon: "",
                icons: serde_json::json!({}),
                recipes: std::collections::BTreeMap::from([(id.to_owned(), recipe)]),
            },
        )
        .await
        .unwrap();
        let create = || {
            req(
                pb::CreateCredentialRequest {
                    r#type: id.into(),
                    name: "Example account".into(),
                    fields: HashMap::from([("key".into(), "sentinel".into())]),
                    ..Default::default()
                },
                &p,
            )
        };
        assert!(api.create_credential(create()).await.is_err());
        let approved = [id.to_owned()];
        let activation = |enabled| plugins::Activation {
            package: "demo",
            version: "1.0.0",
            enabled,
            hosts: &hosts,
            credential: false,
            approved_types: &approved,
        };
        plugins::activate(&pool, tenant, activation(true))
            .await
            .unwrap()
            .unwrap();
        let types = api
            .list_credential_types(req(pb::ListCredentialTypesRequest {}, &p))
            .await
            .unwrap()
            .into_inner()
            .types;
        let ty = types.iter().find(|t| t.r#type == id).unwrap();
        assert!(ty.testable && ty.fields[0].secret && !ty.unavailable);
        let saved = api
            .create_credential(create())
            .await
            .unwrap()
            .into_inner()
            .credential
            .unwrap();
        assert!(saved.public_meta.is_empty());
        let address = Address {
            tenant,
            credential: saved.id.parse().unwrap(),
        };
        for (replacement, expected) in [("", "sentinel"), ("rotated", "rotated")] {
            api.update_credential(req(
                pb::UpdateCredentialRequest {
                    id: saved.id.clone(),
                    name: "Example".into(),
                    fields: HashMap::from([("key".into(), replacement.into())]),
                    ..Default::default()
                },
                &p,
            ))
            .await
            .unwrap();
            let encrypted = credentials::sealed(&pool, address).await.unwrap().unwrap();
            assert_eq!(
                key.open_fields(address, &encrypted.sealed_fields.0)
                    .unwrap()
                    .get("key"),
                Some(expected)
            );
        }
        let test = || {
            req(
                pb::TestCredentialRequest {
                    id: saved.id.clone(),
                    sftp_host_key_approval: None,
                },
                &p,
            )
        };
        api.test_credential(test()).await.unwrap();
        plugins::activate(&pool, tenant, activation(false))
            .await
            .unwrap()
            .unwrap();
        assert!(api.test_credential(test()).await.is_err());
        assert!(
            !plugins::delete(&pool, tenant, "demo", "1.0.0")
                .await
                .unwrap()
        );
        use wormation_app::plugin_credentials::{self as links, Change, Preview, Review};
        use wormation_db::{plugin_links, workers};
        let target = "plugin:upgrade";
        let mut recipe =
            plugins::list(&pool, tenant).await.unwrap()[0].credential_recipes[id].clone();
        recipe.definition.label = "New label".into();
        plugins::upload(
            &pool,
            tenant,
            plugins::Upload {
                package: "demo",
                version: "1.1.0",
                digest: &[2; 32],
                kinds: &["tenantpkg.demo.example.demo@1.1.0:fixture".into()],
                hosts: &hosts,
                tenant_hosts: false,
                hosts_from_credentials: false,
                credential: false,
                component: b"upgrade",
                icon: "",
                icons: serde_json::json!({}),
                recipes: std::collections::BTreeMap::from([(target.into(), recipe)]),
            },
        )
        .await
        .unwrap();
        let preview = || {
            links::preview(
                &pool,
                tenant,
                Preview {
                    package: "demo".into(),
                    version: "1.1.0".into(),
                    after: None,
                },
            )
        };
        let page = preview().await.unwrap();
        assert_eq!(page.candidates.len(), 1);
        assert!(page.candidates[0].reason.is_empty());
        assert!(!page.candidates[0].linked);
        let review = |page: &links::Page, grant| Review {
            installation: page.installation.to_string(),
            acknowledge_unsigned: true,
            changes: vec![Change {
                id: saved.id.clone(),
                target_type: target.into(),
                grant,
                revision: page.candidates[0].revision.clone(),
                route_review: None,
                move_here: false,
            }],
        };
        let types = [target.to_string()];
        let upgrade = |enabled| plugins::Activation {
            package: "demo",
            version: "1.1.0",
            enabled,
            hosts: &hosts,
            credential: false,
            approved_types: &types,
        };
        let share = || {
            links::apply(
                &pool,
                tenant,
                p.user_id,
                review(&page, true),
                Some((upgrade(true), Default::default())),
            )
        };
        assert!(share().await.is_err());
        let worker = Uuid::new_v4();
        workers::heartbeat(&pool, worker, "upgrade", "test", None, "", None)
            .await
            .unwrap();
        workers::report_capabilities(
            &pool,
            worker,
            &[
                workers::PLUGIN_REUSE.into(),
                workers::PLUGIN_CREDENTIALS.into(),
            ],
        )
        .await
        .unwrap();
        let allowed = || plugin_links::allowed(&pool, tenant, address.credential, target);
        assert!(!allowed().await.unwrap());
        let mut unconfirmed = review(&page, true);
        unconfirmed.acknowledge_unsigned = false;
        assert!(
            links::apply(
                &pool,
                tenant,
                p.user_id,
                unconfirmed,
                Some((upgrade(true), Default::default()))
            )
            .await
            .is_err()
        );
        assert!(
            plugins::granted_recipe(&pool, tenant, target)
                .await
                .unwrap()
                .is_none(),
            "failed review rolls back activation"
        );
        share().await.unwrap();
        assert!(allowed().await.unwrap());
        assert!(
            !plugin_links::allowed(&pool, Uuid::new_v4(), address.credential, target)
                .await
                .unwrap()
        );
        let draft_test = || {
            req(
                pb::TestDraftCredentialRequest {
                    r#type: target.into(),
                    credential_id: Some(saved.id.clone()),
                    ..Default::default()
                },
                &p,
            )
        };
        api.test_draft_credential(draft_test()).await.unwrap();
        plugins::activate(&pool, tenant, activation(true))
            .await
            .unwrap();
        assert_eq!(
            plugin_links::active(&pool, tenant, &[address.credential])
                .await
                .unwrap()[&address.credential]
                .len(),
            2
        );
        let linked = preview().await.unwrap();
        let definition=serde_json::from_value(serde_json::json!({"nodes":[
            {"id":"one","type":"tenantpkg.demo.example.demo@1.1.0:fixture","config":{"credential":saved.id}},
            {"id":"two","type":"tenantpkg.demo.example.demo@1.1.0:fixture","config":{"credential":saved.id}}
        ]})).unwrap();
        let flow = wormation_db::flows::save(
            &pool,
            tenant,
            wormation_db::flows::Save {
                id: None,
                name: "Shop orders",
                definition: &definition,
                enabled: true,
                settings: None,
                credentials: &[wormation_credentials::Reference {
                    id: address.credential,
                    allowed_types: types.to_vec(),
                }],
                registrations: &[],
            },
        )
        .await
        .unwrap()
        .unwrap();
        let usage = plugin_links::usage(&pool, tenant).await.unwrap();
        assert_eq!(usage.len(), 2);
        assert!(usage.iter().all(|u| u.shared && u.available));
        for row in usage {
            assert_eq!(
                row.flow_count,
                i64::from(row.installation == linked.installation)
            );
        }
        links::apply(&pool, tenant, p.user_id, review(&linked, false), None)
            .await
            .unwrap();
        assert!(!allowed().await.unwrap());
        let revoked = plugin_links::usage(&pool, tenant)
            .await
            .unwrap()
            .into_iter()
            .find(|row| row.installation == linked.installation)
            .unwrap();
        assert!(!revoked.available && !revoked.shared);
        assert_eq!(revoked.flow_count, 1);
        wormation_db::flows::delete(&pool, tenant, flow.id)
            .await
            .unwrap();
        assert!(api.test_draft_credential(draft_test()).await.is_err());
        assert!(
            plugin_links::allowed(&pool, tenant, address.credential, id)
                .await
                .unwrap()
        );
        assert!(
            share().await.is_err(),
            "a stale review must not undo revocation"
        );
        links::apply(
            &pool,
            tenant,
            p.user_id,
            review(&preview().await.unwrap(), true),
            None,
        )
        .await
        .unwrap();
        plugins::activate(&pool, tenant, activation(false))
            .await
            .unwrap();
        assert!(
            plugins::delete(&pool, tenant, "demo", "1.0.0")
                .await
                .unwrap()
        );
        api.update_credential(req(
            pb::UpdateCredentialRequest {
                id: saved.id.clone(),
                plugin_target: target.into(),
                name: "Survivor".into(),
                fields: HashMap::from([("key".into(), "after retirement".into())]),
                ..Default::default()
            },
            &p,
        ))
        .await
        .unwrap();
        let encrypted = credentials::sealed(&pool, address).await.unwrap().unwrap();
        assert_eq!(encrypted.metadata.kind, id);
        assert_eq!(
            key.open_fields(address, &encrypted.sealed_fields.0)
                .unwrap()
                .get("key"),
            Some("after retirement")
        );
        assert!(allowed().await.unwrap());
        let after = preview().await.unwrap();
        assert!(after.candidates[0].linked);
        assert_eq!(after.candidates[0].source_version, "1.0.0");
        plugins::activate(&pool, tenant, upgrade(false))
            .await
            .unwrap();
        assert!(
            !plugins::delete(&pool, tenant, "demo", "1.1.0")
                .await
                .unwrap()
        );
    }

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn plugin_credential_external_reference_and_reinstall(pool: PgPool) {
        use wormation_app::plugin_credentials::{self as links, Change, Preview, Review};
        use wormation_db::{plugin_links, plugins, workers};
        let (api, p, _) = draft_api(&pool).await;
        let tenant = p.tenant_id;
        let worker = Uuid::new_v4();
        workers::heartbeat(&pool, worker, "reuse", "test", None, "", None)
            .await
            .unwrap();
        workers::report_capabilities(
            &pool,
            worker,
            &[
                workers::PLUGIN_REUSE.into(),
                workers::PLUGIN_CREDENTIALS.into(),
            ],
        )
        .await
        .unwrap();
        let install = async |version: &str, signer: &str| {
            let recipe=serde_json::from_value(serde_json::json!({
                "definition":{"id":"account","label":"Shop","fields":[{"name":"key","label":"Key","secret":true}],
                    "auth":{"kind":"bearer","token":"key"}},
                "bindings":[{"type":"account","kinds":["shop.orders"]}]
            })).unwrap();
            let mut tx = pool.begin().await.unwrap();
            plugins::install(
                &mut tx,
                tenant,
                plugins::Upload {
                    package: "shop",
                    version,
                    digest: &[4; 32],
                    kinds: &["shop.orders".into()],
                    hosts: &[],
                    tenant_hosts: true,
                    hosts_from_credentials: false,
                    credential: false,
                    component: b"fixture",
                    icon: "",
                    icons: serde_json::json!({}),
                    recipes: std::collections::BTreeMap::from([(
                        format!("plugin:{version}"),
                        recipe,
                    )]),
                },
                &[1; 32],
                None,
                Some(signer),
                plugins::Provider::Standalone,
            )
            .await
            .unwrap();
            tx.commit().await.unwrap();
        };
        let activate = async |version: &str, enabled: bool, host: &str| {
            plugins::activate(
                &pool,
                tenant,
                plugins::Activation {
                    package: "shop",
                    version,
                    enabled,
                    hosts: &[host.into()],
                    credential: false,
                    approved_types: &[format!("plugin:{version}")],
                },
            )
            .await
            .unwrap()
            .unwrap();
        };
        install("1.0.0", "publisher").await;
        activate("1.0.0", true, "shop.example").await;
        let mut req = Request::new(pb::CreateCredentialRequest {
            r#type: "plugin:1.0.0".into(),
            name: "Production".into(),
            fields: HashMap::from([("origin".into(), "https://shop.example".into())]),
            external_fields: HashMap::from([("key".into(), "shop-key".into())]),
            ..Default::default()
        });
        req.extensions_mut().insert(p.clone());
        let saved = api
            .create_credential(req)
            .await
            .unwrap()
            .into_inner()
            .credential
            .unwrap();
        let id = saved.id.parse().unwrap();
        let preview = async |version: &str| {
            links::preview(
                &pool,
                tenant,
                Preview {
                    package: "shop".into(),
                    version: version.into(),
                    after: None,
                },
            )
            .await
            .unwrap()
        };
        let grant = async |page: &links::Page| {
            let c = &page.candidates[0];
            links::apply(
                &pool,
                tenant,
                p.user_id,
                Review {
                    installation: page.installation.to_string(),
                    acknowledge_unsigned: false,
                    changes: vec![Change {
                        id: saved.id.clone(),
                        target_type: c.target_type.clone(),
                        grant: true,
                        revision: c.revision.clone(),
                        route_review: None,
                        move_here: false,
                    }],
                },
                None,
            )
            .await
        };
        install("1.1.0", "publisher").await;
        activate("1.1.0", true, "different.example").await;
        let first = preview("1.1.0").await;
        assert!(grant(&first).await.is_err());
        activate("1.1.0", true, "shop.example").await;
        grant(&preview("1.1.0").await).await.unwrap();
        activate("1.0.0", false, "shop.example").await;
        assert!(
            plugins::delete(&pool, tenant, "shop", "1.0.0")
                .await
                .unwrap()
        );
        install("1.2.0", "other").await;
        activate("1.2.0", true, "shop.example").await;
        assert!(grant(&preview("1.2.0").await).await.is_err());
        install("1.3.0", "publisher").await;
        activate("1.3.0", true, "shop.example").await;
        grant(&preview("1.3.0").await).await.unwrap();
        activate("1.1.0", false, "shop.example").await;
        assert!(
            plugins::delete(&pool, tenant, "shop", "1.1.0")
                .await
                .unwrap()
        );
        install("1.1.0", "publisher").await;
        activate("1.1.0", true, "shop.example").await;
        assert!(grant(&first).await.is_err());
        assert!(
            !plugin_links::allowed(&pool, tenant, id, "plugin:1.1.0")
                .await
                .unwrap()
        );
        let rows = credentials::list(&pool, tenant).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert!(!rows[0].has_sealed_fields);
        assert_eq!(rows[0].external_fields.0["key"], "shop-key");
        assert_eq!(
            credentials::kinds(&pool, tenant, Some(&[id]))
                .await
                .unwrap()[&id],
            ["plugin:1.3.0"]
        );
    }

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn plugin_credentials_supply_origins_on_approved_hosts(pool: PgPool) {
        use wormation_db::plugins;
        let (api, p, _key) = draft_api(&pool).await;
        let tenant = p.tenant_id;
        fn req<T>(body: T, p: &auth::Principal) -> Request<T> {
            let mut req = Request::new(body);
            req.extensions_mut().insert(p.clone());
            req
        }
        let id = "plugin:shop";
        let recipe = serde_json::from_value(serde_json::json!({
            "definition":{"id":"token","label":"Shop token",
                "service_url":{"path":true},
                "fields":[{"name":"token","label":"Token","secret":true}],"test_path":"/rest/V1/store/storeViews",
                "auth":{"kind":"bearer","token":"token"}},
            "bindings":[{"type":"token","kinds":["shop.api"]}]
        }))
        .unwrap();
        plugins::upload(
            &pool,
            tenant,
            plugins::Upload {
                package: "shop",
                version: "1.0.0",
                digest: &[2; 32],
                kinds: &["shop.api".into()],
                hosts: &[],
                tenant_hosts: true,
                hosts_from_credentials: false,
                credential: false,
                component: b"fixture",
                icon: "",
                icons: serde_json::json!({}),
                recipes: std::collections::BTreeMap::from([(id.to_owned(), recipe)]),
            },
        )
        .await
        .unwrap();
        let hosts = ["a.example".to_owned(), "b.example".to_owned()];
        let approved = [id.to_owned()];
        plugins::activate(
            &pool,
            tenant,
            plugins::Activation {
                package: "shop",
                version: "1.0.0",
                enabled: true,
                hosts: &hosts,
                credential: false,
                approved_types: &approved,
            },
        )
        .await
        .unwrap()
        .unwrap();
        let types = api
            .list_credential_types(req(pb::ListCredentialTypesRequest {}, &p))
            .await
            .unwrap()
            .into_inner()
            .types;
        let ty = types.iter().find(|t| t.r#type == id).unwrap();
        assert_eq!(ty.plugin_origin, "");
        assert_eq!(ty.plugin_hosts, hosts);
        assert_eq!(ty.fields[0].name, "origin");
        assert!(!ty.fields[0].secret && ty.fields[0].required);

        let create = |origin: &str| {
            req(
                pb::CreateCredentialRequest {
                    r#type: id.into(),
                    name: format!("Shop {origin}"),
                    fields: HashMap::from([
                        ("origin".into(), origin.into()),
                        ("token".into(), "sentinel".into()),
                    ]),
                    ..Default::default()
                },
                &p,
            )
        };
        for bad in [
            "https://c.example",
            "http://a.example",
            "https://a.example:8443",
            "https://a.example/rest/../invalid",
        ] {
            let error = api.create_credential(create(bad)).await.unwrap_err();
            assert_eq!(error.code(), tonic::Code::InvalidArgument, "{bad}");
        }
        let saved = api
            .create_credential(create("https://B.example/"))
            .await
            .unwrap()
            .into_inner()
            .credential
            .unwrap();
        assert_eq!(
            saved.public_meta.get("origin").map(String::as_str),
            Some("https://b.example")
        );

        // Changing the destination needs the secret again, and an approved host.
        let update = |fields: &[(&str, &str)]| {
            req(
                pb::UpdateCredentialRequest {
                    id: saved.id.clone(),
                    name: "Shop".into(),
                    expected_updated_at: Some(saved.updated_at.clone()),
                    fields: fields
                        .iter()
                        .map(|(k, v)| ((*k).into(), (*v).into()))
                        .collect(),
                    ..Default::default()
                },
                &p,
            )
        };
        let moved = api
            .update_credential(update(&[("origin", "https://a.example")]))
            .await
            .unwrap_err();
        assert_eq!(moved.code(), tonic::Code::InvalidArgument);
        assert!(moved.message().contains("re-enter the secrets"));
        let elsewhere = api
            .update_credential(update(&[
                ("origin", "https://c.example"),
                ("token", "new-secret"),
            ]))
            .await
            .unwrap_err();
        assert_eq!(
            elsewhere.code(),
            tonic::Code::InvalidArgument,
            "unapproved host"
        );
        let moved = api
            .update_credential(update(&[
                ("origin", "https://a.example"),
                ("token", "new-secret"),
            ]))
            .await
            .unwrap()
            .into_inner()
            .credential
            .unwrap();
        assert_eq!(
            moved.public_meta.get("origin").map(String::as_str),
            Some("https://a.example")
        );
        // A linked consumer accepts a base path but only on the current host.
        let target = "plugin:shop-next";
        let recipe = plugins::list(&pool, tenant).await.unwrap()[0].credential_recipes[id].clone();
        plugins::upload(
            &pool,
            tenant,
            plugins::Upload {
                package: "shop",
                version: "1.1.0",
                digest: &[3; 32],
                kinds: &["shop.next".into()],
                hosts: &[],
                tenant_hosts: true,
                hosts_from_credentials: false,
                credential: false,
                component: b"next",
                icon: "",
                icons: serde_json::json!({}),
                recipes: [(target.into(), recipe)].into(),
            },
        )
        .await
        .unwrap();
        let consumer = plugins::activate(
            &pool,
            tenant,
            plugins::Activation {
                package: "shop",
                version: "1.1.0",
                enabled: true,
                hosts: &hosts[..1],
                credential: false,
                approved_types: &[target.into()],
            },
        )
        .await
        .unwrap()
        .unwrap();
        sqlx::query(
            "INSERT INTO plugin_credential_links (tenant_id,credential_id,installation,recipe)
            VALUES ($1,$2,$3,$4)",
        )
        .bind(tenant)
        .bind(parse_id(&saved.id).unwrap())
        .bind(consumer.installation)
        .bind(target)
        .execute(&pool)
        .await
        .unwrap();
        let mut denied = update(&[("origin", "https://b.example"), ("token", "fresh")]);
        denied.get_mut().expected_updated_at = Some(moved.updated_at.clone());
        let error = api.update_credential(denied).await.unwrap_err();
        assert!(error.message().contains("shop@1.1.0"));
        let mut revision = moved.updated_at;
        for path in ["/store", ""] {
            let url = format!("https://a.example{path}");
            let mut change = update(&[("origin", &url)]);
            change.get_mut().expected_updated_at = Some(revision);
            assert!(
                api.update_credential(req(change.get_ref().clone(), &p))
                    .await
                    .is_err()
            );
            change
                .get_mut()
                .fields
                .insert("token".into(), "new-secret".into());
            let changed = api
                .update_credential(change)
                .await
                .unwrap()
                .into_inner()
                .credential
                .unwrap();
            assert_eq!(changed.public_meta["service_path"], path);
            assert_eq!(changed.linked_plugin_types.len(), 2);
            revision = changed.updated_at;
        }
        api.test_credential(req(
            pb::TestCredentialRequest {
                id: saved.id.clone(),
                sftp_host_key_approval: None,
            },
            &p,
        ))
        .await
        .unwrap();
    }

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn plugin_connection_fields_offer_options_and_defaults(pool: PgPool) {
        use wormation_db::plugins;
        let (api, p, _key) = draft_api(&pool).await;
        let tenant = p.tenant_id;
        fn req<T>(body: T, p: &auth::Principal) -> Request<T> {
            let mut req = Request::new(body);
            req.extensions_mut().insert(p.clone());
            req
        }
        let id = "plugin:connection";
        let recipe = serde_json::from_value(serde_json::json!({
            "definition":{"id":"connection","label":"Shop connection","expose":true,
                "fields":[{"name":"token","label":"Token","secret":true},
                    {"name":"platform","label":"Platform","secret":false,"default":"paas",
                     "options":[{"value":"paas","label":"PaaS"},{"value":"saas","label":"SaaS"}]},
                    {"name":"store_code","label":"Store code","secret":false,"required":false}],
                "auth":{"kind":"bearer","token":"token"}},
            "bindings":[{"type":"connection","kinds":["shop.api"]}]
        }))
        .unwrap();
        plugins::upload(
            &pool,
            tenant,
            plugins::Upload {
                package: "connection",
                version: "1.0.0",
                digest: &[6; 32],
                kinds: &["shop.api".into()],
                hosts: &[],
                tenant_hosts: false,
                hosts_from_credentials: true,
                credential: false,
                component: b"fixture",
                recipes: std::collections::BTreeMap::from([(id.to_owned(), recipe)]),
                icon: "",
                icons: serde_json::json!({}),
            },
        )
        .await
        .unwrap();
        plugins::activate(
            &pool,
            tenant,
            plugins::Activation {
                package: "connection",
                version: "1.0.0",
                enabled: true,
                hosts: &[],
                credential: false,
                approved_types: &[id.to_owned()],
            },
        )
        .await
        .unwrap()
        .unwrap();
        let types = api
            .list_credential_types(req(pb::ListCredentialTypesRequest {}, &p))
            .await
            .unwrap()
            .into_inner()
            .types;
        let ty = types.iter().find(|t| t.r#type == id).unwrap();
        let platform = ty.fields.iter().find(|f| f.name == "platform").unwrap();
        assert_eq!(platform.default_value, "paas");
        assert_eq!(
            platform
                .options
                .iter()
                .map(|o| o.value.as_str())
                .collect::<Vec<_>>(),
            ["paas", "saas"]
        );
        assert!(
            !ty.fields
                .iter()
                .find(|f| f.name == "store_code")
                .unwrap()
                .required
        );

        let create = |fields: &[(&str, &str)]| {
            req(
                pb::CreateCredentialRequest {
                    r#type: id.into(),
                    name: "Shop".into(),
                    fields: fields
                        .iter()
                        .map(|(k, v)| ((*k).into(), (*v).into()))
                        .collect(),
                    ..Default::default()
                },
                &p,
            )
        };
        let base = [("origin", "https://shop.example"), ("token", "sentinel")];
        let saved = api
            .create_credential(create(&base))
            .await
            .unwrap()
            .into_inner()
            .credential
            .unwrap();
        assert_eq!(
            saved.public_meta.get("platform").map(String::as_str),
            Some("paas")
        );
        assert!(!saved.public_meta.contains_key("store_code"));
        let error = api
            .create_credential(create(&[base[0], base[1], ("platform", "cloud")]))
            .await
            .unwrap_err();
        assert_eq!(error.code(), tonic::Code::InvalidArgument);
        let saas = api
            .create_credential(create(&[
                base[0],
                base[1],
                ("platform", "saas"),
                ("store_code", "default"),
            ]))
            .await
            .unwrap()
            .into_inner()
            .credential
            .unwrap();
        assert_eq!(
            saas.public_meta.get("store_code").map(String::as_str),
            Some("default")
        );
        assert!(!saas.public_meta.contains_key("token"));
    }

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn plugin_credentials_may_point_anywhere_with_hosts_from_credentials(pool: PgPool) {
        use wormation_db::plugins;
        let (api, p, _key) = draft_api(&pool).await;
        let tenant = p.tenant_id;
        fn req<T>(body: T, p: &auth::Principal) -> Request<T> {
            let mut req = Request::new(body);
            req.extensions_mut().insert(p.clone());
            req
        }
        let id = "plugin:any";
        let recipe = serde_json::from_value(serde_json::json!({
            "definition":{"id":"token","label":"Shop token",
                "fields":[{"name":"token","label":"Token","secret":true}],
                "auth":{"kind":"bearer","token":"token"}},
            "bindings":[{"type":"token","kinds":["shop.api"]}]
        }))
        .unwrap();
        plugins::upload(
            &pool,
            tenant,
            plugins::Upload {
                package: "any",
                version: "1.0.0",
                digest: &[4; 32],
                kinds: &["shop.api".into()],
                hosts: &[],
                tenant_hosts: false,
                hosts_from_credentials: true,
                credential: false,
                component: b"fixture",
                icon: "",
                icons: serde_json::json!({}),
                recipes: std::collections::BTreeMap::from([(id.to_owned(), recipe)]),
            },
        )
        .await
        .unwrap();
        plugins::activate(
            &pool,
            tenant,
            plugins::Activation {
                package: "any",
                version: "1.0.0",
                enabled: true,
                hosts: &[],
                credential: false,
                approved_types: &[id.to_owned()],
            },
        )
        .await
        .unwrap()
        .unwrap();
        let types = api
            .list_credential_types(req(pb::ListCredentialTypesRequest {}, &p))
            .await
            .unwrap()
            .into_inner()
            .types;
        let ty = types.iter().find(|t| t.r#type == id).unwrap();
        assert!(ty.plugin_any_host && !ty.unavailable);
        let create = |origin: &str| {
            req(
                pb::CreateCredentialRequest {
                    r#type: id.into(),
                    name: origin.into(),
                    fields: HashMap::from([
                        ("origin".into(), origin.into()),
                        ("token".into(), "sentinel".into()),
                    ]),
                    ..Default::default()
                },
                &p,
            )
        };
        for origin in ["https://shop-a.example.com", "https://shop-b.example.de"] {
            let saved = api
                .create_credential(create(origin))
                .await
                .unwrap()
                .into_inner()
                .credential
                .unwrap();
            assert_eq!(
                saved.public_meta.get("origin").map(String::as_str),
                Some(origin)
            );
        }
        for bad in [
            "http://shop.example",
            "https://shop.example:8443",
            "https://shop.example/rest",
        ] {
            assert!(api.create_credential(create(bad)).await.is_err(), "{bad}");
        }
    }

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn oauth1_destination_changes_need_all_three_secrets(pool: PgPool) {
        use wormation_db::plugins;
        let (api, p, _key) = draft_api(&pool).await;
        fn req<T>(body: T, p: &auth::Principal) -> Request<T> {
            let mut req = Request::new(body);
            req.extensions_mut().insert(p.clone());
            req
        }
        fn fields(values: &[(&str, &str)]) -> HashMap<String, String> {
            values
                .iter()
                .map(|(k, v)| ((*k).into(), (*v).into()))
                .collect()
        }
        let id = "plugin:oauth1";
        let recipe = serde_json::from_value(serde_json::json!({
            "definition":{"id":"oauth1","label":"Shop",
                "fields":[{"name":"consumer_key","label":"Key","secret":false},
                    {"name":"consumer_secret","label":"Secret","secret":true},
                    {"name":"token","label":"Token","secret":true},
                    {"name":"token_secret","label":"Token secret","secret":true},
                    {"name":"method","label":"Method","secret":false,"default":"HMAC-SHA256","options":[
                        {"value":"HMAC-SHA256","label":"SHA-256"},{"value":"HMAC-SHA1","label":"SHA-1"}]}],
                "auth":{"kind":"oauth1","consumer_key":"consumer_key","consumer_secret":"consumer_secret",
                    "token":"token","token_secret":"token_secret","signature_method":"method"}},
            "bindings":[{"type":"oauth1","kinds":["shop.api"]}]
        }))
        .unwrap();
        plugins::upload(
            &pool,
            p.tenant_id,
            plugins::Upload {
                package: "oauth1",
                version: "1.0.0",
                digest: &[7; 32],
                kinds: &["shop.api".into()],
                hosts: &[],
                tenant_hosts: false,
                hosts_from_credentials: true,
                credential: false,
                component: b"fixture",
                recipes: [(id.to_owned(), recipe)].into(),
                icon: "",
                icons: serde_json::json!({}),
            },
        )
        .await
        .unwrap();
        plugins::activate(
            &pool,
            p.tenant_id,
            plugins::Activation {
                package: "oauth1",
                version: "1.0.0",
                enabled: true,
                hosts: &[],
                credential: false,
                approved_types: &[id.to_owned()],
            },
        )
        .await
        .unwrap()
        .unwrap();
        let secrets = [
            ("consumer_secret", "SENTINEL-1"),
            ("token", "SENTINEL-2"),
            ("token_secret", "SENTINEL-3"),
        ];
        let create = |values: &[(&str, &str)]| {
            let mut fields = fields(values);
            fields.insert("origin".into(), "https://shop.example".into());
            fields.insert("consumer_key".into(), "ck".into());
            req(
                pb::CreateCredentialRequest {
                    r#type: id.into(),
                    name: "Shop".into(),
                    fields,
                    ..Default::default()
                },
                &p,
            )
        };
        assert!(api.create_credential(create(&secrets[..2])).await.is_err());
        let mut saved = api
            .create_credential(create(&secrets))
            .await
            .unwrap()
            .into_inner()
            .credential
            .unwrap();
        assert_eq!(saved.public_meta["method"], "HMAC-SHA256");
        assert!(!format!("{:?}", saved.public_meta).contains("SENTINEL"));

        let update = async |saved: &pb::Credential, values: &[(&str, &str)]| {
            api.update_credential(req(
                pb::UpdateCredentialRequest {
                    id: saved.id.clone(),
                    fields: fields(values),
                    expected_updated_at: Some(saved.updated_at.clone()),
                    ..Default::default()
                },
                &p,
            ))
            .await
        };
        for moved in [
            ("origin", "https://other.example"),
            ("consumer_key", "other"),
        ] {
            assert!(update(&saved, &[moved]).await.is_err());
            assert!(
                update(&saved, &[moved, secrets[0], secrets[1]])
                    .await
                    .is_err(),
                "{} without the token secret",
                moved.0
            );
            saved = update(&saved, &[moved, secrets[0], secrets[1], secrets[2]])
                .await
                .unwrap()
                .into_inner()
                .credential
                .unwrap();
            assert_eq!(saved.public_meta[moved.0], moved.1);
        }
        // The method and a single secret can change on their own.
        for change in [("method", "HMAC-SHA1"), ("token", "SENTINEL-4")] {
            saved = update(&saved, &[change])
                .await
                .unwrap()
                .into_inner()
                .credential
                .unwrap();
        }
        assert_eq!(saved.public_meta["method"], "HMAC-SHA1");
        assert!(update(&saved, &[("method", "PLAINTEXT")]).await.is_err());
    }

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn draft_credential_test_validates_scope_and_enqueues_job(pool: PgPool) {
        let (api, principal, key) = draft_api(&pool).await;
        let tenant_id = principal.tenant_id;
        let req = |body: pb::TestDraftCredentialRequest, tenant: Uuid| {
            let mut req = Request::new(body);
            req.extensions_mut().insert(auth::Principal {
                tenant_id: tenant,
                ..principal.clone()
            });
            req
        };

        // Unsaved OAuth authorization-code credential must be authorized first.
        let oauth_err = api
            .test_draft_credential(req(
                pb::TestDraftCredentialRequest {
                    r#type: oauth::AUTHORIZATION_CODE.into(),
                    fields: HashMap::new(),
                    external_fields: HashMap::new(),
                    managed_fields: Default::default(),
                    credential_id: None,
                    preset_id: None,
                    ..Default::default()
                },
                tenant_id,
            ))
            .await
            .unwrap_err();
        assert_eq!(oauth_err.code(), tonic::Code::FailedPrecondition);

        // Non-testable type is rejected.
        let webhook_err = api
            .test_draft_credential(req(
                pb::TestDraftCredentialRequest {
                    r#type: "webhookBearer".into(),
                    fields: HashMap::from([("token".into(), "a-long-webhook-secret".into())]),
                    external_fields: HashMap::new(),
                    managed_fields: Default::default(),
                    credential_id: None,
                    preset_id: None,
                    ..Default::default()
                },
                tenant_id,
            ))
            .await
            .unwrap_err();
        assert_eq!(webhook_err.code(), tonic::Code::FailedPrecondition);

        // Valid unsaved HTTP Bearer draft test queues a draft_test job without creating a credential.
        let job_id = api
            .test_draft_credential(req(
                pb::TestDraftCredentialRequest {
                    r#type: "httpBearer".into(),
                    fields: HashMap::from([
                        ("origin".into(), "https://api.example.invalid".into()),
                        ("token".into(), "unsaved-secret-token".into()),
                        ("testPath".into(), "/v1/me".into()),
                    ]),
                    external_fields: HashMap::new(),
                    managed_fields: Default::default(),
                    credential_id: None,
                    preset_id: None,
                    ..Default::default()
                },
                tenant_id,
            ))
            .await
            .unwrap()
            .into_inner()
            .job_id;
        assert!(
            credentials::list(&pool, tenant_id)
                .await
                .unwrap()
                .is_empty()
        );
        let job = credential_jobs::claim(&pool).await.unwrap().unwrap();
        assert_eq!(job.id.to_string(), job_id);
        assert_eq!(job.kind, "draft_test");
        assert_eq!(job.credential_id, None);
        let opened = key
            .open_fields(job.payload(), &job.sealed_payload.0)
            .unwrap();
        assert_eq!(opened.get("token"), Some("unsaved-secret-token"));
        credential_jobs::finish(&pool, &job, None).await.unwrap();

        // Create a saved credential and verify edit draft test checks destination and tenant.
        let address = Address {
            tenant: tenant_id,
            credential: Uuid::new_v4(),
        };
        let secrets =
            SecretFields::from_strings(BTreeMap::from([("token".into(), "saved-secret".into())]));
        credentials::create(
            &pool,
            credentials::Create {
                address,
                owner: principal.user_id.unwrap(),
                name: "Saved HTTP",
                kind: "httpBearer",
                key_id: &key.public().id(),
                sealed_fields: &key.public().seal_fields(address, &secrets).unwrap(),
                public_meta: &BTreeMap::from([(
                    "origin".into(),
                    "https://api.example.invalid".into(),
                )]),
                inbound_verifier: None,
            },
        )
        .await
        .unwrap();

        let dest_err = api
            .test_draft_credential(req(
                pb::TestDraftCredentialRequest {
                    r#type: "httpBearer".into(),
                    fields: HashMap::from([(
                        "origin".into(),
                        "https://other.example.invalid".into(),
                    )]),
                    external_fields: HashMap::new(),
                    managed_fields: Default::default(),
                    credential_id: Some(address.credential.to_string()),
                    preset_id: None,
                    ..Default::default()
                },
                tenant_id,
            ))
            .await
            .unwrap_err();
        assert_eq!(dest_err.code(), tonic::Code::InvalidArgument);

        let foreign_err = api
            .test_draft_credential(req(
                pb::TestDraftCredentialRequest {
                    r#type: "httpBearer".into(),
                    fields: HashMap::from([("testPath".into(), "/check".into())]),
                    external_fields: HashMap::new(),
                    managed_fields: Default::default(),
                    credential_id: Some(address.credential.to_string()),
                    preset_id: None,
                    ..Default::default()
                },
                Uuid::new_v4(),
            ))
            .await
            .unwrap_err();
        assert_eq!(foreign_err.code(), tonic::Code::NotFound);

        let edit_job_id = api
            .test_draft_credential(req(
                pb::TestDraftCredentialRequest {
                    r#type: "httpBearer".into(),
                    fields: HashMap::from([("testPath".into(), "/check".into())]),
                    external_fields: HashMap::new(),
                    managed_fields: Default::default(),
                    credential_id: Some(address.credential.to_string()),
                    preset_id: None,
                    ..Default::default()
                },
                tenant_id,
            ))
            .await
            .unwrap()
            .into_inner()
            .job_id;
        let edit_job = credential_jobs::claim(&pool).await.unwrap().unwrap();
        assert_eq!(edit_job.id.to_string(), edit_job_id);
        assert_eq!(edit_job.credential_id, Some(address.credential));
        assert_eq!(
            edit_job.draft_meta.as_ref().unwrap().0.public_meta["testPath"],
            "/check"
        );
    }

    async fn mark_legacy_calendar(pool: &PgPool, address: Address) {
        sqlx::query("UPDATE credentials SET public_meta = public_meta || '{\"presetId\":\"google-calendar\"}'::jsonb WHERE tenant_id=$1 AND id=$2")
            .bind(address.tenant).bind(address.credential).execute(pool).await.unwrap();
    }

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn retired_service_credentials_are_saved_only(pool: PgPool) {
        let tenant_id = DEFAULT_TENANT_ID;
        let user = users::create(
            &pool,
            tenant_id,
            "preset@example.invalid",
            "Preset",
            "unused",
        )
        .await
        .unwrap();
        let key = OpenKey::generate();
        let redirect = url::Url::parse("https://wormation.example.test/oauth/callback").unwrap();
        let api = CredentialApi::new(AppState {
            pool: pool.clone(),
            registry: wormation_nodes::Registry::with_builtins(&Default::default()),
            plugins: Default::default(),
            events: wormation_app::events::RunEvents::start(pool.clone()),
            login_limiter: Arc::new(wormation_auth::RateLimiter::new(
                10,
                Duration::from_secs(60),
            )),
            credential_key: Some(Arc::new(key.public())),
            oauth_redirect: Some(redirect.clone()),
            oidc: None,
            passkeys: None,
            public_url: None,
            webhook_max_body_bytes: 1024,
            trusted_proxies: Default::default(),
            editor_trace_detail: false,
            webhook_auth_slots: Arc::new(tokio::sync::Semaphore::new(1)),
            github_signing_keys: Default::default(),
            node_preview_slots: Arc::new(tokio::sync::Semaphore::new(1)),
        });
        let principal = auth::Principal {
            user_id: Some(user.id),
            tenant_id,
            email: user.email.clone(),
            display_name: user.display_name.clone(),
            api_token: None,
            role: wormation_auth::Role::Admin,
            super_admin: false,
        };
        fn req<T>(body: T, principal: &auth::Principal) -> Request<T> {
            let mut req = Request::new(body);
            req.extensions_mut().insert(principal.clone());
            req
        }

        let listed = api
            .list_credential_types(req(pb::ListCredentialTypesRequest {}, &principal))
            .await
            .unwrap()
            .into_inner();
        assert_eq!(listed.oauth_redirect_uri, redirect.as_str());
        assert!(listed.presets.is_empty());
        for id in ["telegramBot", "webhookUrl"] {
            assert!(!listed.types.iter().any(|t| t.r#type == id));
            let err = api
                .create_credential(req(
                    pb::CreateCredentialRequest {
                        name: "Old service".into(),
                        r#type: id.into(),
                        ..Default::default()
                    },
                    &principal,
                ))
                .await
                .unwrap_err();
            assert_eq!(err.message(), "unknown credential type");
        }
        let err = api
            .test_draft_credential(req(
                pb::TestDraftCredentialRequest {
                    r#type: "telegramBot".into(),
                    ..Default::default()
                },
                &principal,
            ))
            .await
            .unwrap_err();
        assert_eq!(err.message(), "unknown credential type");
        let err = api
            .test_draft_credential(req(
                pb::TestDraftCredentialRequest {
                    r#type: "httpBearer".into(),
                    preset_id: Some("home-assistant".into()),
                    ..Default::default()
                },
                &principal,
            ))
            .await
            .unwrap_err();
        assert!(err.message().contains("retired"));

        // Even a previously valid preset/type combination is rejected.
        let bad = api
            .create_credential(req(
                pb::CreateCredentialRequest {
                    name: "Bad".into(),
                    r#type: "httpBearer".into(),
                    fields: HashMap::from([
                        ("origin".into(), "https://api.example.invalid".into()),
                        ("token".into(), "secret".into()),
                    ]),
                    external_fields: HashMap::new(),
                    managed_fields: Default::default(),
                    preset_id: Some("home-assistant".into()),
                    oauth_app_id: None,
                },
                &principal,
            ))
            .await
            .unwrap_err();
        assert_eq!(bad.code(), tonic::Code::InvalidArgument);

        // Simulate an existing credential from before retirement.
        let created = api
            .create_credential(req(
                pb::CreateCredentialRequest {
                    name: "Calendar".into(),
                    r#type: oauth::AUTHORIZATION_CODE.into(),
                    fields: HashMap::from([
                        ("origin".into(), "https://www.googleapis.com".into()),
                        (
                            "authorizationUrl".into(),
                            "https://accounts.google.com/o/oauth2/v2/auth".into(),
                        ),
                        (
                            "tokenUrl".into(),
                            "https://oauth2.googleapis.com/token".into(),
                        ),
                        ("clientId".into(), "google-cid".into()),
                        ("clientSecret".into(), "google-secret".into()),
                        (
                            "scope".into(),
                            "https://www.googleapis.com/auth/calendar.events.readonly".into(),
                        ),
                    ]),
                    external_fields: HashMap::new(),
                    managed_fields: Default::default(),
                    preset_id: None,
                    oauth_app_id: None,
                },
                &principal,
            ))
            .await
            .unwrap()
            .into_inner()
            .credential
            .unwrap();
        assert!(created.edit_type.is_none());
        let address = Address {
            tenant: tenant_id,
            credential: parse_id(&created.id).unwrap(),
        };
        mark_legacy_calendar(&pool, address).await;
        let saved = credentials::get(&pool, address).await.unwrap().unwrap();
        let schema = to_pb(saved, None, None).edit_type.unwrap();
        assert!(
            schema
                .fields
                .iter()
                .any(|f| f.name == "tokenUrl" && f.edit_policy == "locked")
        );
        let auth = api
            .begin_o_auth(req(pb::BeginOAuthRequest { id: created.id }, &principal))
            .await
            .unwrap()
            .into_inner();
        let parsed = url::Url::parse(&auth.authorization_url).unwrap();
        let pairs: HashMap<_, _> = parsed.query_pairs().into_owned().collect();
        assert_eq!(
            pairs.get("access_type").map(String::as_str),
            Some("offline")
        );
        assert_eq!(pairs.get("prompt").map(String::as_str), Some("consent"));
        assert_eq!(
            pairs.get("code_challenge_method").map(String::as_str),
            Some("S256")
        );

        let address = Address {
            tenant: tenant_id,
            credential: Uuid::new_v4(),
        };
        let public_meta = BTreeMap::from([
            ("origin".into(), "https://api.telegram.org".into()),
            ("presetId".into(), "telegram-bot".into()),
        ]);
        let sealed = key
            .public()
            .seal_fields(
                address,
                &SecretFields::from_strings(BTreeMap::from([("token".into(), "123:old".into())])),
            )
            .unwrap();
        let saved = credentials::create(
            &pool,
            credentials::Create {
                address,
                owner: user.id,
                name: "Saved bot",
                kind: "telegramBot",
                key_id: &key.public().id(),
                sealed_fields: &sealed,
                public_meta: &public_meta,
                inbound_verifier: None,
            },
        )
        .await
        .unwrap();
        let updated = api
            .update_credential(req(
                pb::UpdateCredentialRequest {
                    id: saved.id.to_string(),
                    expected_updated_at: Some(saved.updated_at.to_rfc3339()),
                    fields: HashMap::from([("token".into(), "123:new".into())]),
                    ..Default::default()
                },
                &principal,
            ))
            .await
            .unwrap()
            .into_inner()
            .credential
            .unwrap();
        assert_eq!(updated.id, saved.id.to_string());
        let edit = updated.edit_type.unwrap();
        assert!(edit.testable);
        assert!(
            edit.fields
                .iter()
                .any(|f| f.name == "origin" && f.edit_policy == "locked")
        );
    }

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn managed_fields_are_atomic_tenant_bound_and_rotatable(pool: PgPool) {
        let tenant_id = DEFAULT_TENANT_ID;
        let user = users::create(
            &pool,
            tenant_id,
            "oauth-app@example.invalid",
            "OAuth Admin",
            "unused",
        )
        .await
        .unwrap();
        let key = OpenKey::generate();
        let redirect = url::Url::parse("https://wormation.example.test/oauth/callback").unwrap();
        let api = CredentialApi::new(AppState {
            pool: pool.clone(),
            registry: wormation_nodes::Registry::with_builtins(&Default::default()),
            plugins: Default::default(),
            events: wormation_app::events::RunEvents::start(pool.clone()),
            login_limiter: Arc::new(wormation_auth::RateLimiter::new(
                10,
                Duration::from_secs(60),
            )),
            credential_key: Some(Arc::new(key.public())),
            oauth_redirect: Some(redirect),
            oidc: None,
            passkeys: None,
            public_url: None,
            webhook_max_body_bytes: 1024,
            trusted_proxies: Default::default(),
            editor_trace_detail: false,
            webhook_auth_slots: Arc::new(tokio::sync::Semaphore::new(1)),
            github_signing_keys: Default::default(),
            node_preview_slots: Arc::new(tokio::sync::Semaphore::new(1)),
        });
        let principal = auth::Principal {
            user_id: Some(user.id),
            tenant_id,
            email: user.email.clone(),
            display_name: user.display_name.clone(),
            api_token: None,
            role: wormation_auth::Role::Admin,
            super_admin: false,
        };
        fn req<T>(body: T, principal: &auth::Principal) -> Request<T> {
            let mut req = Request::new(body);
            req.extensions_mut().insert(principal.clone());
            req
        }

        let draft = pb::SaveSecretManagerRequest {
            manager: Some(pb::SecretManager {
                name: "Production".into(),
                origin: "https://bao.example.test".into(),
                provider: "openbao".into(),
                mount: "secret".into(),
                ..Default::default()
            }),
            secret: "sentinel-login".into(),
            ..Default::default()
        };
        let mut editor = principal.clone();
        editor.role = wormation_auth::Role::Editor;
        assert_eq!(
            api.save_secret_manager(req(draft.clone(), &editor))
                .await
                .unwrap_err()
                .code(),
            tonic::Code::PermissionDenied
        );
        let m = api
            .save_secret_manager(req(draft, &principal))
            .await
            .unwrap()
            .into_inner()
            .manager
            .unwrap();
        let id = parse_id(&m.id).unwrap();
        let mut changed = m.clone();
        changed.origin = "https://other.invalid".into();
        assert!(
            api.save_secret_manager(req(
                pb::SaveSecretManagerRequest {
                    manager: Some(changed),
                    ..Default::default()
                },
                &principal
            ))
            .await
            .is_err()
        );
        let fields = HashMap::from([(
            "token".into(),
            pb::ManagedSecret {
                manager_id: m.id.clone(),
                path: "orders/api".into(),
                key: "token".into(),
                label: "Orders".into(),
                ..Default::default()
            },
        )]);
        let input = pb::CreateCredentialRequest {
            name: "Orders".into(),
            r#type: "httpBearer".into(),
            fields: HashMap::from([("origin".into(), "https://orders.example.test".into())]),
            managed_fields: fields.clone(),
            ..Default::default()
        };
        let forged = pb::TestDraftCredentialRequest {
            r#type: input.r#type.clone(),
            fields: input.fields.clone(),
            managed_fields: fields,
            ..Default::default()
        };
        assert_eq!(
            api.test_draft_credential(req(forged, &editor))
                .await
                .unwrap_err()
                .code(),
            tonic::Code::PermissionDenied
        );
        let cred = api
            .create_credential(req(input, &principal))
            .await
            .unwrap()
            .into_inner()
            .credential
            .unwrap();
        let rid = parse_id(&cred.managed_fields["token"].id).unwrap();
        let change = HashMap::from([("origin".into(), "https://new.example.test".into())]);
        for bindings in [
            HashMap::new(),
            cred.managed_fields.clone(),
            HashMap::from([(
                "token".into(),
                pb::ManagedSecret {
                    id: Uuid::new_v4().to_string(),
                    ..Default::default()
                },
            )]),
        ] {
            let draft = pb::TestDraftCredentialRequest {
                credential_id: Some(cred.id.clone()),
                r#type: cred.r#type.clone(),
                fields: change.clone(),
                expected_updated_at: Some(cred.updated_at.clone()),
                managed_fields: bindings.clone(),
                ..Default::default()
            };
            assert!(
                api.test_draft_credential(req(draft, &principal))
                    .await
                    .is_err()
            );
            let update = pb::UpdateCredentialRequest {
                id: cred.id.clone(),
                fields: change.clone(),
                expected_updated_at: Some(cred.updated_at.clone()),
                managed_fields: bindings,
                ..Default::default()
            };
            assert!(
                api.update_credential(req(update, &principal))
                    .await
                    .is_err()
            );
        }
        assert!(credential_jobs::claim(&pool).await.unwrap().is_none());
        assert_eq!(
            cred.secret_storage,
            pb::CredentialSecretStorage::External as i32
        );
        assert!(
            secret_managers::lookup(&pool, Uuid::new_v4(), rid)
                .await
                .is_err()
        );
        assert!(
            !secret_managers::delete(&pool, tenant_id, rid, 0, true)
                .await
                .unwrap()
        );
        assert!(
            !secret_managers::delete(&pool, tenant_id, id, 1, false)
                .await
                .unwrap()
        );
        assert_eq!(
            secret_managers::references(&pool, tenant_id).await.unwrap()[0].usage,
            vec!["Orders"]
        );
        let connect = api
            .save_secret_manager(req(
                pb::SaveSecretManagerRequest {
                    manager: Some(pb::SecretManager {
                        name: "Connect".into(),
                        provider: "onepassword".into(),
                        origin: "https://connect.example.test".into(),
                        ..Default::default()
                    }),
                    secret: "connect-bootstrap".into(),
                    ..Default::default()
                },
                &principal,
            ))
            .await
            .unwrap()
            .into_inner()
            .manager
            .unwrap();
        let connect_id = parse_id(&connect.id).unwrap();
        let selector = pb::ConnectLocator {
            vault_id: "a".repeat(26),
            item_id: "b".repeat(26),
            field_id: "password".into(),
        };
        let probe = |manager| pb::CheckSecretManagerRequest {
            draft: Some(pb::SaveSecretManagerRequest {
                manager: Some(manager),
                ..Default::default()
            }),
            connect: Some(selector.clone()),
            ..Default::default()
        };
        assert_eq!(
            api.check_secret_manager(req(probe(connect.clone()), &editor))
                .await
                .unwrap_err()
                .code(),
            tonic::Code::PermissionDenied
        );
        for invalid in [
            pb::SecretManager {
                revision: 42,
                ..connect.clone()
            },
            pb::SecretManager {
                origin: "https://new.example.test".into(),
                ..connect.clone()
            },
            pb::SecretManager {
                provider: "vault".into(),
                mount: "secret".into(),
                ..connect.clone()
            },
        ] {
            assert!(
                api.check_secret_manager(req(probe(invalid), &principal))
                    .await
                    .is_err()
            );
        }
        let reference = pb::ManagedSecret {
            manager_id: connect.id.clone(),
            label: "Connect label".into(),
            connect: Some(selector.clone()),
            ..Default::default()
        };
        let create = |name: &str, reference| pb::CreateCredentialRequest {
            name: name.into(),
            r#type: "httpBearer".into(),
            fields: HashMap::from([("origin".into(), "https://orders.example.test".into())]),
            managed_fields: HashMap::from([("token".into(), reference)]),
            ..Default::default()
        };
        assert!(
            api.create_credential(req(
                create(
                    "Wrong manager",
                    pb::ManagedSecret {
                        manager_id: m.id.clone(),
                        ..reference.clone()
                    }
                ),
                &principal
            ))
            .await
            .is_err()
        );
        assert_eq!(
            secret_managers::references(&pool, tenant_id)
                .await
                .unwrap()
                .len(),
            1
        );
        let mut approved = String::new();
        for name in ["Connect first", "Connect second"] {
            let saved = api
                .create_credential(req(create(name, reference.clone()), &principal))
                .await
                .unwrap()
                .into_inner()
                .credential
                .unwrap();
            let binding = &saved.managed_fields["token"];
            assert!(binding.connect.is_none() && binding.manager_id.is_empty());
            if approved.is_empty() {
                approved.clone_from(&binding.id);
            }
            assert_eq!(approved, binding.id);
        }
        let app = api
            .create_o_auth_app(req(
                pb::CreateOAuthAppRequest {
                    provider_id: "custom".into(),
                    name: "Connect app".into(),
                    client_id: "app".into(),
                    managed_fields: HashMap::from([(
                        "clientSecret".into(),
                        pb::ManagedSecret {
                            id: approved.clone(),
                            ..Default::default()
                        },
                    )]),
                    ..Default::default()
                },
                &principal,
            ))
            .await
            .unwrap()
            .into_inner()
            .app
            .unwrap();
        assert_eq!(app.managed_fields["clientSecret"].id, approved);
        let mapping = secret_managers::references(&pool, tenant_id)
            .await
            .unwrap()
            .into_iter()
            .find(|r| r.manager_id == connect_id)
            .unwrap();
        assert!(mapping.path.is_none() && mapping.field_key.is_none());
        assert_eq!(mapping.usage.len(), 3);
        assert!(
            !secret_managers::delete(&pool, tenant_id, mapping.id, 0, true)
                .await
                .unwrap()
        );
        assert!(
            secret_managers::lookup(&pool, Uuid::new_v4(), mapping.id)
                .await
                .is_err()
        );
        let next = OpenKey::generate();
        credentials::rotate(&pool, &key, &next).await.unwrap();
        let rotated = secret_managers::get(&pool, tenant_id, connect_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            next.open_fields(
                Address {
                    tenant: tenant_id,
                    credential: connect_id
                },
                &rotated.sealed_fields.0
            )
            .unwrap()
            .get("secret"),
            Some("connect-bootstrap")
        );
        let c = secret_managers::get(&pool, tenant_id, id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            next.open_fields(
                Address {
                    tenant: tenant_id,
                    credential: id
                },
                &c.sealed_fields.0
            )
            .unwrap()
            .get("secret"),
            Some("sentinel-login")
        );
        let revision = credentials::get(
            &pool,
            Address {
                tenant: tenant_id,
                credential: parse_id(&cred.id).unwrap(),
            },
        )
        .await
        .unwrap()
        .unwrap()
        .updated_at
        .to_rfc3339();
        let updated = api
            .update_credential(req(
                pb::UpdateCredentialRequest {
                    id: cred.id,
                    expected_updated_at: Some(revision),
                    external_fields: HashMap::from([("token".into(), "file-token".into())]),
                    ..Default::default()
                },
                &principal,
            ))
            .await
            .unwrap()
            .into_inner()
            .credential
            .unwrap();
        assert!(updated.managed_fields.is_empty());
        assert!(
            secret_managers::delete(&pool, tenant_id, rid, 0, true)
                .await
                .unwrap()
        );
        assert!(
            !secret_managers::delete(&pool, tenant_id, id, 1, false)
                .await
                .unwrap()
        );
        assert!(
            secret_managers::delete(&pool, tenant_id, id, c.config.revision, false)
                .await
                .unwrap()
        );
    }

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn tenant_oauth_apps_link_credentials_block_delete_and_rotate(pool: PgPool) {
        let tenant_id = DEFAULT_TENANT_ID;
        let user = users::create(
            &pool,
            tenant_id,
            "oauth-app@example.invalid",
            "OAuth Admin",
            "unused",
        )
        .await
        .unwrap();
        let key = OpenKey::generate();
        let redirect = url::Url::parse("https://wormation.example.test/oauth/callback").unwrap();
        let api = CredentialApi::new(AppState {
            pool: pool.clone(),
            registry: wormation_nodes::Registry::with_builtins(&Default::default()),
            plugins: Default::default(),
            events: wormation_app::events::RunEvents::start(pool.clone()),
            login_limiter: Arc::new(wormation_auth::RateLimiter::new(
                10,
                Duration::from_secs(60),
            )),
            credential_key: Some(Arc::new(key.public())),
            oauth_redirect: Some(redirect),
            oidc: None,
            passkeys: None,
            public_url: None,
            webhook_max_body_bytes: 1024,
            trusted_proxies: Default::default(),
            editor_trace_detail: false,
            webhook_auth_slots: Arc::new(tokio::sync::Semaphore::new(1)),
            github_signing_keys: Default::default(),
            node_preview_slots: Arc::new(tokio::sync::Semaphore::new(1)),
        });
        let principal = auth::Principal {
            user_id: Some(user.id),
            tenant_id,
            email: user.email.clone(),
            display_name: user.display_name.clone(),
            api_token: None,
            role: wormation_auth::Role::Admin,
            super_admin: false,
        };
        fn req<T>(body: T, principal: &auth::Principal) -> Request<T> {
            let mut req = Request::new(body);
            req.extensions_mut().insert(principal.clone());
            req
        }

        let app = api
            .create_o_auth_app(req(
                pb::CreateOAuthAppRequest {
                    provider_id: "google".into(),
                    name: "Workspace Google".into(),
                    client_id: "google-app-cid".into(),
                    client_secret: "google-app-secret".into(),
                    managed_fields: Default::default(),
                    external_secret_alias: None,
                },
                &principal,
            ))
            .await
            .unwrap()
            .into_inner()
            .app
            .unwrap();
        assert_eq!(app.provider_id, "google");
        assert_eq!(app.credential_count, 0);

        // Reject supplying clientSecret alongside oauth_app_id.
        let dup_err = api
            .create_credential(req(
                pb::CreateCredentialRequest {
                    name: "Bad".into(),
                    r#type: oauth::AUTHORIZATION_CODE.into(),
                    fields: HashMap::from([
                        ("origin".into(), "https://www.googleapis.com".into()),
                        (
                            "authorizationUrl".into(),
                            "https://accounts.google.com/o/oauth2/v2/auth".into(),
                        ),
                        (
                            "tokenUrl".into(),
                            "https://oauth2.googleapis.com/token".into(),
                        ),
                        ("clientSecret".into(), "should-not-be-here".into()),
                    ]),
                    external_fields: HashMap::new(),
                    managed_fields: Default::default(),
                    preset_id: None,
                    oauth_app_id: Some(app.id.clone()),
                },
                &principal,
            ))
            .await
            .unwrap_err();
        assert_eq!(dup_err.code(), tonic::Code::InvalidArgument);

        // Create a Google Calendar credential linked to the OAuth App without clientId/clientSecret.
        let cred = api
            .create_credential(req(
                pb::CreateCredentialRequest {
                    name: "One-Click Calendar".into(),
                    r#type: oauth::AUTHORIZATION_CODE.into(),
                    fields: HashMap::from([
                        ("origin".into(), "https://www.googleapis.com".into()),
                        (
                            "authorizationUrl".into(),
                            "https://accounts.google.com/o/oauth2/v2/auth".into(),
                        ),
                        (
                            "tokenUrl".into(),
                            "https://oauth2.googleapis.com/token".into(),
                        ),
                        (
                            "scope".into(),
                            "https://www.googleapis.com/auth/calendar.events.readonly".into(),
                        ),
                    ]),
                    external_fields: HashMap::new(),
                    managed_fields: Default::default(),
                    preset_id: None,
                    oauth_app_id: Some(app.id.clone()),
                },
                &principal,
            ))
            .await
            .unwrap()
            .into_inner()
            .credential
            .unwrap();
        assert_eq!(cred.oauth_app_id.as_deref(), Some(app.id.as_str()));

        // BeginOAuth uses the linked app's client_id.
        let auth = api
            .begin_o_auth(req(
                pb::BeginOAuthRequest {
                    id: cred.id.clone(),
                },
                &principal,
            ))
            .await
            .unwrap()
            .into_inner();
        let parsed = url::Url::parse(&auth.authorization_url).unwrap();
        let pairs: HashMap<_, _> = parsed.query_pairs().into_owned().collect();
        assert_eq!(
            pairs.get("client_id").map(String::as_str),
            Some("google-app-cid")
        );

        // Deleting the OAuth App is blocked while linked credential exists.
        let del_err = api
            .delete_o_auth_app(req(
                pb::DeleteOAuthAppRequest { id: app.id.clone() },
                &principal,
            ))
            .await
            .unwrap_err();
        assert_eq!(del_err.code(), tonic::Code::FailedPrecondition);

        // Key rotation re-encrypts oauth_apps atomically alongside credentials.
        let new_key = OpenKey::generate();
        let rotated = credentials::rotate(&pool, &key, &new_key).await.unwrap();
        assert!(rotated >= 1);
        let app_addr = Address {
            tenant: tenant_id,
            credential: parse_id(&app.id).unwrap(),
        };
        let rotated_app = oauth_apps::sealed(&pool, app_addr).await.unwrap().unwrap();
        assert_eq!(rotated_app.metadata.key_id, new_key.public().id());
        let opened = new_key
            .open_fields(app_addr, &rotated_app.sealed_fields.0)
            .unwrap();
        assert_eq!(opened.get("clientSecret"), Some("google-app-secret"));

        // Removing the credential unblocks deleting the OAuth App.
        api.delete_credential(req(
            pb::DeleteCredentialRequest {
                id: cred.id,
                force: false,
            },
            &principal,
        ))
        .await
        .unwrap();
        api.delete_o_auth_app(req(pb::DeleteOAuthAppRequest { id: app.id }, &principal))
            .await
            .unwrap();
    }

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn oauth_status_reflects_tokens_and_resets_on_secret_replacement(pool: PgPool) {
        let tenant_id = DEFAULT_TENANT_ID;
        let user = users::create(
            &pool,
            tenant_id,
            "oauth-status@example.invalid",
            "Status",
            "unused",
        )
        .await
        .unwrap();
        let old_key = OpenKey::generate();
        let new_key = OpenKey::generate();
        let api = CredentialApi::new(AppState {
            pool: pool.clone(),
            registry: wormation_nodes::Registry::with_builtins(&Default::default()),
            plugins: Default::default(),
            events: wormation_app::events::RunEvents::start(pool.clone()),
            login_limiter: Arc::new(wormation_auth::RateLimiter::new(
                10,
                Duration::from_secs(60),
            )),
            credential_key: Some(Arc::new(old_key.public())),
            oauth_redirect: None,
            oidc: None,
            passkeys: None,
            public_url: None,
            webhook_max_body_bytes: 1024,
            trusted_proxies: Default::default(),
            editor_trace_detail: false,
            webhook_auth_slots: Arc::new(tokio::sync::Semaphore::new(1)),
            github_signing_keys: Default::default(),
            node_preview_slots: Arc::new(tokio::sync::Semaphore::new(1)),
        });
        let principal = auth::Principal {
            user_id: Some(user.id),
            tenant_id,
            email: user.email.clone(),
            display_name: user.display_name.clone(),
            api_token: None,
            role: wormation_auth::Role::Admin,
            super_admin: false,
        };
        fn req<T>(body: T, principal: &auth::Principal) -> Request<T> {
            let mut req = Request::new(body);
            req.extensions_mut().insert(principal.clone());
            req
        }

        // 1. Non-OAuth credential reports Unspecified.
        let bearer = api
            .create_credential(req(
                pb::CreateCredentialRequest {
                    name: "Bearer".into(),
                    r#type: "httpBearer".into(),
                    fields: HashMap::from([
                        ("origin".into(), "https://api.example.invalid".into()),
                        ("token".into(), "secret".into()),
                    ]),
                    external_fields: HashMap::new(),
                    managed_fields: Default::default(),
                    preset_id: None,
                    oauth_app_id: None,
                },
                &principal,
            ))
            .await
            .unwrap()
            .into_inner()
            .credential
            .unwrap();
        assert_eq!(
            bearer.oauth_status,
            pb::CredentialOAuthStatus::Unspecified as i32
        );

        // 2. Fresh OAuth credential reports NotAuthorized.
        let created = api
            .create_credential(req(
                pb::CreateCredentialRequest {
                    name: "Calendar Status".into(),
                    r#type: oauth::AUTHORIZATION_CODE.into(),
                    fields: HashMap::from([
                        ("origin".into(), "https://www.googleapis.com".into()),
                        (
                            "authorizationUrl".into(),
                            "https://accounts.google.com/o/oauth2/v2/auth".into(),
                        ),
                        (
                            "tokenUrl".into(),
                            "https://oauth2.googleapis.com/token".into(),
                        ),
                        ("clientId".into(), "cid".into()),
                        ("clientSecret".into(), "csec".into()),
                    ]),
                    external_fields: HashMap::new(),
                    managed_fields: Default::default(),
                    preset_id: None,
                    oauth_app_id: None,
                },
                &principal,
            ))
            .await
            .unwrap()
            .into_inner()
            .credential
            .unwrap();
        assert_eq!(
            created.oauth_status,
            pb::CredentialOAuthStatus::NotAuthorized as i32
        );
        assert!(created.oauth_authorized_at.is_none());

        // 3. Access token without refresh token reports AuthorizedNoRefresh (even when oauth_authorized_at is null).
        let cred_addr = Address {
            tenant: tenant_id,
            credential: parse_id(&created.id).unwrap(),
        };
        mark_legacy_calendar(&pool, cred_addr).await;
        let meta = credentials::get(&pool, cred_addr).await.unwrap().unwrap();
        let no_refresh = old_key
            .public()
            .seal_fields(
                cred_addr,
                &SecretFields::from_strings(BTreeMap::from([(
                    "accessToken".into(),
                    "at-1".into(),
                )])),
            )
            .unwrap();
        assert!(
            credentials::store_tokens(
                &pool,
                cred_addr,
                meta.updated_at,
                &old_key.public().id(),
                &no_refresh,
            )
            .await
            .unwrap()
        );
        let listed = api
            .list_credentials(req(pb::ListCredentialsRequest::default(), &principal))
            .await
            .unwrap()
            .into_inner()
            .credentials;
        let current = listed.iter().find(|c| c.id == created.id).unwrap();
        assert_eq!(
            current.oauth_status,
            pb::CredentialOAuthStatus::AuthorizedNoRefresh as i32
        );

        // 4. Completing finish_oauth with refresh token reports Authorized and sets oauth_authorized_at.
        let meta = credentials::get(&pool, cred_addr).await.unwrap().unwrap();
        let job_id = Uuid::new_v4();
        credential_jobs::begin_oauth(
            &pool,
            cred_addr,
            meta.updated_at,
            job_id,
            &Sha256::digest(b"state-1"),
            "https://wormation.example.test/oauth/callback",
            &Default::default(),
        )
        .await
        .unwrap();
        assert!(
            credential_jobs::callback(
                &pool,
                Address {
                    tenant: tenant_id,
                    credential: job_id,
                },
                &Sha256::digest(b"state-1"),
                Some(Default::default()),
            )
            .await
            .unwrap()
        );
        let job = credential_jobs::claim(&pool).await.unwrap().unwrap();
        let full_tokens = old_key
            .public()
            .seal_fields(
                cred_addr,
                &SecretFields::from_strings(BTreeMap::from([
                    ("accessToken".into(), "at-2".into()),
                    ("refreshToken".into(), "rt-2".into()),
                ])),
            )
            .unwrap();
        credential_jobs::finish_oauth(
            &pool,
            &job,
            meta.updated_at,
            &old_key.public().id(),
            &full_tokens,
        )
        .await
        .unwrap();
        let listed = api
            .list_credentials(req(pb::ListCredentialsRequest::default(), &principal))
            .await
            .unwrap()
            .into_inner()
            .credentials;
        let current = listed.iter().find(|c| c.id == created.id).unwrap();
        assert_eq!(
            current.oauth_status,
            pb::CredentialOAuthStatus::Authorized as i32
        );
        assert!(current.oauth_authorized_at.is_some());

        // MCP list_page surfaces non-secret flags and preset_id.
        let briefs = credentials::list_page(&pool, tenant_id, 0, 50)
            .await
            .unwrap();
        let brief = briefs
            .iter()
            .find(|b| b.id == cred_addr.credential)
            .unwrap();
        assert!(brief.has_oauth_access_token);
        assert!(brief.has_oauth_refresh_token);
        assert_eq!(brief.preset_id.as_deref(), Some("google-calendar"));

        let pending = Sha256::digest(b"pending-consent");
        credential_jobs::begin_oauth(
            &pool,
            cred_addr,
            credentials::get(&pool, cred_addr)
                .await
                .unwrap()
                .unwrap()
                .updated_at,
            Uuid::new_v4(),
            &pending,
            "https://wormation.example.test/oauth/callback",
            &Default::default(),
        )
        .await
        .unwrap();
        assert!(
            credential_jobs::callback_address(&pool, &pending)
                .await
                .unwrap()
                .is_some()
        );
        let fields = HashMap::from([
            ("clientId".into(), "new-client".into()),
            ("clientSecret".into(), "new-secret".into()),
        ]);
        let draft = pb::TestDraftCredentialRequest {
            credential_id: Some(created.id.clone()),
            r#type: created.r#type.clone(),
            fields: fields.clone(),
            expected_updated_at: Some(current.updated_at.clone()),
            ..Default::default()
        };
        assert_eq!(
            api.test_draft_credential(req(draft, &principal))
                .await
                .unwrap_err()
                .code(),
            tonic::Code::FailedPrecondition
        );
        let mut update = pb::UpdateCredentialRequest {
            id: created.id.clone(),
            fields,
            expected_updated_at: Some(current.updated_at.clone()),
            ..Default::default()
        };
        update
            .fields
            .insert("tokenUrl".into(), "https://other.invalid/token".into());
        assert!(
            api.update_credential(req(update.clone(), &principal))
                .await
                .is_err()
        );
        update.fields.remove("tokenUrl");
        let changed = api
            .update_credential(req(update, &principal))
            .await
            .unwrap()
            .into_inner()
            .credential
            .unwrap();
        assert_eq!(
            changed.oauth_status,
            pb::CredentialOAuthStatus::NotAuthorized as i32
        );
        assert!(changed.oauth_authorized_at.is_none());
        assert!(
            credential_jobs::callback_address(&pool, &pending)
                .await
                .unwrap()
                .is_none()
        );
        let encrypted = credentials::sealed(&pool, cred_addr)
            .await
            .unwrap()
            .unwrap();
        assert!(
            !encrypted.metadata.has_oauth_access_token
                && !encrypted.metadata.has_oauth_refresh_token
        );

        // 5. replace_secrets resets oauth_status to NotAuthorized and clears oauth_authorized_at.
        let meta = credentials::get(&pool, cred_addr).await.unwrap().unwrap();
        let replaced = new_key
            .public()
            .seal_fields(
                cred_addr,
                &SecretFields::from_strings(BTreeMap::from([(
                    "clientSecret".into(),
                    "csec-new".into(),
                )])),
            )
            .unwrap();
        let after = credentials::replace_secrets(
            &pool,
            cred_addr,
            meta.updated_at,
            &new_key.public().id(),
            &replaced,
            None,
        )
        .await
        .unwrap()
        .unwrap();
        assert!(!after.has_oauth_access_token);
        assert!(after.oauth_authorized_at.is_none());
    }
}
