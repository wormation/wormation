use serde::de::DeserializeOwned;
use tonic::{Request, Response, Status};
use wormation_app::packages;
use wormation_auth::{Principal, Scope, publish_scope};
use wormation_triggers::package::Release;

use super::{
    app_err,
    convert::{definition_from_pb, settings_from_pb},
    parse_id,
    pb::{self, flow_package_service_server::FlowPackageService},
};
use crate::{AppState, auth};

pub struct FlowPackageApi(pub AppState);

fn release(key: Release) -> pb::PackageReleaseKey {
    pb::PackageReleaseKey {
        package_name: key.package,
        version: key.version,
        digest: key.digest,
    }
}

fn release_key(key: Option<pb::PackageReleaseKey>) -> Result<Release, Status> {
    let key = key.ok_or_else(|| Status::invalid_argument("select an exact release"))?;
    Ok(Release {
        package: key.package_name,
        version: key.version,
        digest: key.digest,
    })
}

fn deployment(value: packages::Deployment) -> pb::PackageDeployment {
    pb::PackageDeployment {
        number: value.number as u32,
        digest: value.digest,
        created_at: value.created_at.to_rfc3339(),
        author: value.author,
    }
}

fn suggested(value: packages::Bindings) -> pb::PackageBindings {
    pb::PackageBindings {
        environment: value.environment,
        credentials: value
            .credentials
            .into_iter()
            .map(|b| pb::PackageCredentialBinding {
                alias: Some(pb::PackageCredentialAlias {
                    alias: b.alias,
                    credential_type: b.kind,
                }),
                credential_id: b.credential.to_string(),
            })
            .collect(),
        ..Default::default()
    }
}

fn update_target(
    input: pb::ReviewPackageUpdateRequest,
    principal: &Principal,
) -> Result<packages::Update, Status> {
    Ok(packages::Update {
        release: release_key(input.release)?,
        restore: input.restore,
        bindings: input
            .bindings
            .map(|b| bindings(Some(b), principal))
            .transpose()?,
    })
}

fn summary(value: packages::Summary) -> pb::PackageReleaseSummary {
    pb::PackageReleaseSummary {
        release: Some(release(value.release)),
        title: value.title,
        description: value.description,
        entries: value
            .entries
            .into_iter()
            .map(|(key, contract)| pb::PackageEntryContract {
                key,
                title: contract.title,
                description: contract.description,
                input_schema_json: serde_json::to_string(&contract.input)
                    .expect("serializable contract"),
                output_schema_json: serde_json::to_string(&contract.output)
                    .expect("serializable contract"),
            })
            .collect(),
        member_count: value.member_count as u32,
        dependencies: value.dependencies.into_iter().map(release).collect(),
        deprecated: value.deprecated,
        icon: value.icon,
    }
}

fn preview(value: packages::Preview) -> pb::PackagePreview {
    pb::PackagePreview {
        summary: Some(summary(value.summary)),
        credentials: value
            .credentials
            .into_iter()
            .map(|credential| pb::PackageCredentialAlias {
                alias: credential.name,
                credential_type: credential.kind,
            })
            .collect(),
        variables: value.variables.into_iter().collect(),
        problems: value.problems,
    }
}

fn draft(value: packages::DraftState) -> pb::PackageDraft {
    pb::PackageDraft {
        discard_token: value.discard_token,
        package_name: value.package,
        revision: value.revision,
        manifest: Some(pb::PackageDraftManifest {
            title: value.draft.title,
            description: value.draft.description,
            icon: value.draft.icon,
            folders: value
                .draft
                .folders
                .into_iter()
                .map(|segments| pb::PackageFolderPath { segments })
                .collect(),
            placement: value
                .draft
                .placement
                .into_iter()
                .map(|(key, segments)| (key.to_string(), pb::PackageFolderPath { segments }))
                .collect(),
            entries: value
                .draft
                .entries
                .into_iter()
                .map(|(key, entry)| {
                    (
                        key,
                        pb::PackageDraftEntry {
                            title: entry.title,
                            description: entry.description,
                            member_key: entry.member.to_string(),
                            trigger_node: entry.trigger_node,
                            result_node: entry.result_node,
                            result_port: entry.result_port,
                            output_schema_json: serde_json::to_string(&entry.output)
                                .expect("serializable schema"),
                        },
                    )
                })
                .collect(),
            variables: value.draft.variables.into_iter().collect(),
        }),
        members: value
            .members
            .into_iter()
            .map(|member| pb::PackageMember {
                id: member.id.to_string(),
                key: member.key.to_string(),
                name: member.name,
                draft_version: member.draft_version,
            })
            .collect(),
    }
}

fn manifest(value: Option<pb::PackageDraftManifest>) -> Result<packages::Draft, Status> {
    let value =
        value.ok_or_else(|| Status::invalid_argument("the package manifest is required"))?;
    let placement = value
        .placement
        .into_iter()
        .map(|(key, path)| Ok((parse_id(&key)?, path.segments)))
        .collect::<Result<_, Status>>()?;
    let entries = value
        .entries
        .into_iter()
        .map(|(key, entry)| {
            Ok((
                key,
                packages::Entry {
                    title: entry.title,
                    description: entry.description,
                    member: parse_id(&entry.member_key)?,
                    trigger_node: entry.trigger_node,
                    result_node: entry.result_node,
                    result_port: entry.result_port,
                    output: parse(&entry.output_schema_json, 16 * 1024)?,
                },
            ))
        })
        .collect::<Result<_, Status>>()?;
    Ok(packages::Draft {
        title: value.title,
        description: value.description,
        icon: value.icon,
        folders: value
            .folders
            .into_iter()
            .map(|path| path.segments)
            .collect(),
        placement,
        entries,
        variables: value.variables.into_iter().collect(),
    })
}

fn bindings(
    input: Option<pb::PackageBindings>,
    principal: &Principal,
) -> Result<packages::Bindings, Status> {
    let input = input.ok_or_else(|| {
        Status::invalid_argument("select an environment and bind the package credentials")
    })?;
    if !input.skill_choices.is_empty() && !principal.allows(Scope::FlowsRead) {
        return Err(Status::permission_denied(
            "binding skills requires flow read access",
        ));
    }
    if !input.credentials.is_empty() && !principal.allows(Scope::CredentialsRead) {
        return Err(Status::permission_denied(
            "binding requires credential access",
        ));
    }
    let credentials = input
        .credentials
        .into_iter()
        .map(|binding| {
            let alias = binding
                .alias
                .ok_or_else(|| Status::invalid_argument("missing package credential alias"))?;
            Ok(packages::Binding {
                alias: alias.alias,
                kind: alias.credential_type,
                credential: parse_id(&binding.credential_id)?,
            })
        })
        .collect::<Result<_, Status>>()?;
    Ok(packages::Bindings {
        skill_choices: input.skill_choices.into_iter().collect(),
        environment: input.environment,
        credentials,
    })
}

fn parse<T: DeserializeOwned>(input: &str, max_bytes: usize) -> Result<T, Status> {
    if input.len() > max_bytes {
        return Err(Status::invalid_argument(
            "package input exceeds the size limit",
        ));
    }
    serde_json::from_str(input).map_err(|error| Status::invalid_argument(error.to_string()))
}

fn artifact(bytes: &[u8]) -> Result<&str, Status> {
    std::str::from_utf8(bytes)
        .map_err(|_| Status::invalid_argument("the package must be UTF-8 JSON"))
}

fn page<T>(items: &mut Vec<T>, offset: u32) -> Option<u32> {
    let next = (items.len() > 50).then(|| offset.saturating_add(50));
    items.truncate(50);
    next
}

#[tonic::async_trait]
impl FlowPackageService for FlowPackageApi {
    async fn list_library_packages(
        &self,
        req: Request<pb::ListLibraryPackagesRequest>,
    ) -> Result<Response<pb::ListLibraryPackagesResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let include_drafts = auth::principal(&req)?.allows(Scope::FlowsWrite);
        let input = req.into_inner();
        let mut packages = packages::library_packages(
            &self.0.pool,
            tenant,
            &input.search,
            &input.package_name,
            input.offset,
            include_drafts,
        )
        .await
        .map_err(app_err)?;
        let next_offset = page(&mut packages, input.offset);
        Ok(Response::new(pb::ListLibraryPackagesResponse {
            packages: packages
                .into_iter()
                .map(|item| pb::LibraryPackageSummary {
                    package_name: item.package_name,
                    version: item.version,
                    title: item.title,
                    description: item.description,
                    icon: item.icon,
                    member_count: item.member_count as u32,
                    entry_count: item.entry_count as u32,
                    all_releases_deprecated: item.all_releases_deprecated,
                    has_draft: item.has_draft,
                    latest_available: item.latest_available.map(release),
                })
                .collect(),
            next_offset,
        }))
    }

    async fn list_library_drafts(
        &self,
        req: Request<pb::ListLibraryDraftsRequest>,
    ) -> Result<Response<pb::ListLibraryDraftsResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let input = req.into_inner();
        let mut drafts =
            packages::library_drafts(&self.0.pool, tenant, &input.search, input.offset)
                .await
                .map_err(app_err)?;
        let next_offset = page(&mut drafts, input.offset);
        Ok(Response::new(pb::ListLibraryDraftsResponse {
            drafts: drafts
                .into_iter()
                .map(|item| pb::LibraryDraftSummary {
                    package_name: item.package_name,
                    title: item.title,
                    description: item.description,
                    icon: item.icon,
                    has_installed_release: item.has_installed_release,
                    latest_available: item.latest_available.map(release),
                })
                .collect(),
            next_offset,
        }))
    }

    async fn list_package_releases(
        &self,
        req: Request<pb::ListPackageReleasesRequest>,
    ) -> Result<Response<pb::ListPackageReleasesResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let input = req.into_inner();
        let (mut releases, hidden_count) = packages::release_page(
            &self.0.pool,
            tenant,
            &input.search,
            &input.package_name,
            input.offset,
            input.hide_unused,
            &input.visible_version,
        )
        .await
        .map_err(app_err)?;
        let next_offset = page(&mut releases, input.offset);
        Ok(Response::new(pb::ListPackageReleasesResponse {
            releases: releases.into_iter().map(summary).collect(),
            next_offset,
            hidden_count,
        }))
    }

    async fn list_package_drafts(
        &self,
        req: Request<pb::ListPackageDraftsRequest>,
    ) -> Result<Response<pb::ListPackageDraftsResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let input = req.into_inner();
        let mut package_names =
            packages::draft_names(&self.0.pool, tenant, &input.search, input.offset)
                .await
                .map_err(app_err)?;
        let next_offset = page(&mut package_names, input.offset);
        Ok(Response::new(pb::ListPackageDraftsResponse {
            package_names,
            next_offset,
        }))
    }

    async fn get_package_draft(
        &self,
        req: Request<pb::GetPackageDraftRequest>,
    ) -> Result<Response<pb::GetPackageDraftResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let state = packages::get_draft(&self.0.pool, tenant, &req.get_ref().package_name)
            .await
            .map_err(app_err)?;
        Ok(Response::new(pb::GetPackageDraftResponse {
            draft: Some(draft(state)),
        }))
    }

    async fn save_package_draft(
        &self,
        req: Request<pb::SavePackageDraftRequest>,
    ) -> Result<Response<pb::SavePackageDraftResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let input = req.into_inner();
        let manifest = manifest(input.manifest)?;
        let state = packages::save_draft(
            &self.0.pool,
            tenant,
            &input.package_name,
            input.expected_revision,
            manifest,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::SavePackageDraftResponse {
            draft: Some(draft(state)),
        }))
    }

    async fn discard_package_draft(
        &self,
        req: Request<pb::DiscardPackageDraftRequest>,
    ) -> Result<Response<pb::DiscardPackageDraftResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let input = req.into_inner();
        let has_installed_release = packages::discard_draft(
            &self.0.pool,
            tenant,
            &input.package_name,
            &input.discard_token,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::DiscardPackageDraftResponse {
            has_installed_release,
        }))
    }

    async fn add_package_members(
        &self,
        req: Request<pb::AddPackageMembersRequest>,
    ) -> Result<Response<pb::AddPackageMembersResponse>, Status> {
        let principal = auth::principal(&req)?;
        let input = req.get_ref();
        let copy = input
            .copy_flow_ids
            .iter()
            .map(|value| parse_id(value))
            .collect::<Result<Vec<_>, _>>()?;
        let registry = self
            .0
            .tenant_nodes(principal.tenant_id, None)
            .await?
            .with_credential_access(principal.allows(Scope::CredentialsRead));
        let state = packages::add_members(
            &self.0.pool,
            &registry,
            principal.tenant_id,
            packages::AddMembers {
                table_access: principal.internal_table_authority().access,
                package: &input.package_name,
                expected: input.expected_revision,
                title: &input.member_title,
                copy: &copy,
                folder: input
                    .folder
                    .as_ref()
                    .map_or(&[], |path| path.segments.as_slice()),
                actor: principal.user_id,
            },
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::AddPackageMembersResponse {
            draft: Some(draft(state)),
        }))
    }

    async fn remove_package_member(
        &self,
        req: Request<pb::RemovePackageMemberRequest>,
    ) -> Result<Response<pb::RemovePackageMemberResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let input = req.get_ref();
        let state = packages::remove_member(
            &self.0.pool,
            tenant,
            &input.package_name,
            input.expected_revision,
            parse_id(&input.member_key)?,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::RemovePackageMemberResponse {
            draft: Some(draft(state)),
        }))
    }

    async fn review_package(
        &self,
        req: Request<pb::ReviewPackageRequest>,
    ) -> Result<Response<pb::ReviewPackageResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let input = req.get_ref();
        let registry = self.0.tenant_nodes(tenant, None).await?;
        let mut review = packages::review(
            &self.0.pool,
            &registry,
            tenant,
            &input.package_name,
            &input.version,
        )
        .await
        .map_err(app_err)?;
        review.restrict(auth::principal(&req)?.allows(Scope::CredentialsRead));
        let (base_version, base_deployment, base_digest) = review.base.unwrap_or_default();
        Ok(Response::new(pb::ReviewPackageResponse {
            revision: review.revision,
            preview: Some(preview(review.preview)),
            entry_changes: review.entry_changes,
            suggested: review.suggested.map(suggested),
            test_bindings: review.test_bindings.map(suggested),
            base_version,
            base_deployment: base_deployment as u32,
            base_digest,
        }))
    }

    async fn list_package_deployments(
        &self,
        req: Request<pb::ListPackageDeploymentsRequest>,
    ) -> Result<Response<pb::ListPackageDeploymentsResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let input = req.into_inner();
        let mut rows = packages::history(
            &self.0.pool,
            tenant,
            &release_key(input.release)?,
            input.offset,
        )
        .await
        .map_err(app_err)?;
        let next_offset = page(&mut rows, input.offset);
        Ok(Response::new(pb::ListPackageDeploymentsResponse {
            deployments: rows.into_iter().map(deployment).collect(),
            next_offset,
        }))
    }

    async fn review_package_update(
        &self,
        req: Request<pb::ReviewPackageUpdateRequest>,
    ) -> Result<Response<pb::ReviewPackageUpdateResponse>, Status> {
        let principal = auth::require_scope(&req, publish_scope())?.clone();
        let tenant = principal.tenant_id;
        let registry = self
            .0
            .tenant_nodes(tenant, None)
            .await?
            .with_credential_access(principal.allows(Scope::CredentialsRead));
        let review = packages::review_update(
            &self.0.pool,
            &registry,
            tenant,
            update_target(req.into_inner(), &principal)?,
        )
        .await
        .map_err(app_err)?;
        if !review.preview.credentials.is_empty() && !principal.allows(Scope::CredentialsRead) {
            return Err(Status::permission_denied(
                "binding requires credential access",
            ));
        }
        Ok(Response::new(pb::ReviewPackageUpdateResponse {
            revision: review.revision,
            preview: Some(preview(review.preview)),
            entry_changes: review.entry_changes,
            changes: review.changes,
            suggested: Some(suggested(review.suggested)),
            current: review.current as u32,
            unchanged: review.unchanged,
            base_matches: review.base_matches,
        }))
    }

    async fn update_package(
        &self,
        req: Request<pb::UpdatePackageRequest>,
    ) -> Result<Response<pb::UpdatePackageResponse>, Status> {
        let principal = auth::require_scope(&req, publish_scope())?.clone();
        let input = req.into_inner();
        let target = update_target(
            input
                .target
                .ok_or_else(|| Status::invalid_argument("select a reviewed deployment"))?,
            &principal,
        )?;
        if target.bindings.is_none() {
            return Err(Status::invalid_argument("supply reviewed bindings"));
        }
        let registry = self
            .0
            .tenant_nodes(principal.tenant_id, None)
            .await?
            .with_credential_access(principal.allows(Scope::CredentialsRead));
        let value = packages::update(
            &self.0.pool,
            &registry,
            principal.tenant_id,
            target,
            &input.revision,
            principal.internal_table_authority(),
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::UpdatePackageResponse {
            deployment: Some(deployment(value)),
        }))
    }

    async fn publish_package(
        &self,
        req: Request<pb::PublishPackageRequest>,
    ) -> Result<Response<pb::PublishPackageResponse>, Status> {
        let principal = auth::require_scope(&req, publish_scope())?.clone();
        let input = req.into_inner();
        let registry = self
            .0
            .tenant_nodes(principal.tenant_id, None)
            .await?
            .with_credential_access(principal.allows(Scope::CredentialsRead));
        let published = packages::publish(
            &self.0.pool,
            &registry,
            principal.tenant_id,
            packages::Publish {
                table_access: principal.internal_table_authority().access,
                package: &input.package_name,
                version: &input.version,
                revision: &input.revision,
                bindings: bindings(input.bindings, &principal)?,
                actor: principal.user_id,
            },
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::PublishPackageResponse {
            summary: Some(summary(published)),
        }))
    }

    async fn test_package_draft(
        &self,
        req: Request<pb::TestPackageDraftRequest>,
    ) -> Result<Response<pb::TestPackageDraftResponse>, Status> {
        let principal = auth::require_scope(&req, Scope::RunsExecute)?.clone();
        let input = req.into_inner();
        let draft = input
            .reviewed_draft
            .ok_or_else(|| Status::invalid_argument("review the draft first"))?;
        let registry = self
            .0
            .tenant_nodes(principal.tenant_id, None)
            .await?
            .with_credential_access(principal.allows(Scope::CredentialsRead));
        let (run_id, flow_id) = packages::test_draft(
            &self.0.pool,
            &registry,
            principal.tenant_id,
            packages::Publish {
                table_access: principal.internal_table_authority().access,
                package: &draft.package_name,
                version: &draft.version,
                revision: &draft.revision,
                bindings: bindings(draft.bindings, &principal)?,
                actor: principal.user_id,
            },
            &input.entry_key,
            parse(&input.items_json, 64 * 1024)?,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::TestPackageDraftResponse {
            run_id: run_id.to_string(),
            flow_id: flow_id.to_string(),
        }))
    }

    async fn review_package_member_test(
        &self,
        req: Request<pb::ReviewPackageMemberTestRequest>,
    ) -> Result<Response<pb::ReviewPackageMemberTestResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let can_read = auth::principal(&req)?.allows(Scope::CredentialsRead);
        let input = req
            .into_inner()
            .target
            .ok_or_else(|| Status::invalid_argument("select a package member and trigger"))?;
        let registry = self.0.tenant_nodes(tenant, None).await?;
        let mut review = packages::review_member_test(
            &self.0.pool,
            &registry,
            tenant,
            &input.package_name,
            packages::MemberTest {
                flow_id: parse_id(&input.flow_id)?,
                trigger_node: &input.trigger_node,
            },
        )
        .await
        .map_err(app_err)?;
        review.restrict(can_read);
        Ok(Response::new(pb::ReviewPackageMemberTestResponse {
            revision: review.revision,
            preview: Some(preview(review.preview)),
            suggested: review.suggested.map(suggested),
        }))
    }

    async fn test_package_member(
        &self,
        req: Request<pb::TestPackageMemberRequest>,
    ) -> Result<Response<pb::TestPackageMemberResponse>, Status> {
        let principal = auth::require_scope(&req, Scope::RunsExecute)?.clone();
        let input = req.into_inner();
        let target = input
            .target
            .ok_or_else(|| Status::invalid_argument("select a package member and trigger"))?;
        let registry = self
            .0
            .tenant_nodes(principal.tenant_id, None)
            .await?
            .with_credential_access(principal.allows(Scope::CredentialsRead));
        let (run_id, flow_id) = packages::test_member(
            &self.0.pool,
            &registry,
            principal.tenant_id,
            packages::Publish {
                table_access: principal.internal_table_authority().access,
                package: &target.package_name,
                version: "",
                revision: &input.revision,
                bindings: bindings(input.bindings, &principal)?,
                actor: principal.user_id,
            },
            packages::MemberTest {
                flow_id: parse_id(&target.flow_id)?,
                trigger_node: &target.trigger_node,
            },
            parse(&input.items_json, 64 * 1024)?,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::TestPackageMemberResponse {
            run_id: run_id.to_string(),
            flow_id: flow_id.to_string(),
        }))
    }

    async fn test_package_member_node(
        &self,
        req: Request<pb::TestPackageMemberNodeRequest>,
    ) -> Result<Response<pb::TestPackageMemberNodeResponse>, Status> {
        let principal = auth::require_scope(&req, Scope::RunsExecute)?;
        auth::require_scope(&req, Scope::CredentialsRead)?;
        let tenant = principal.tenant_id;
        let actor = principal.user_id;
        let target = req
            .get_ref()
            .target
            .as_ref()
            .ok_or_else(|| Status::invalid_argument("select a package member and trigger"))?;
        let draft = req
            .get_ref()
            .draft
            .as_ref()
            .ok_or_else(|| Status::invalid_argument("the member canvas is required"))?;
        let definition = definition_from_pb(draft)?;
        let settings = draft.settings.as_ref().map(settings_from_pb).transpose()?;
        let flow_id = parse_id(&target.flow_id)?;
        let input = match req.get_ref().input.as_ref() {
            Some(pb::test_package_member_node_request::Input::Load(load)) => {
                let items = if load.trigger_sample_id.is_empty() {
                    parse(&load.items_json, 64 * 1024)?
                } else {
                    if !load.items_json.trim().is_empty() {
                        return Err(Status::invalid_argument(
                            "the selected trigger sample supplies the input",
                        ));
                    }
                    let caller = super::trigger_sample::caller(principal)?;
                    wormation_app::trigger_samples::load_package_items(
                        &self.0.pool,
                        caller,
                        wormation_app::trigger_samples::Draft {
                            flow: flow_id,
                            definition: &definition,
                            trigger: &target.trigger_node,
                            settings: settings.as_ref(),
                        },
                        &req.get_ref().node_id,
                        parse_id(&load.trigger_sample_id)?,
                        &load.environment,
                    )
                    .await
                    .map_err(app_err)?
                };
                packages::NodeInput::Load {
                    items,
                    environment: &load.environment,
                }
            }
            Some(pb::test_package_member_node_request::Input::ReuseRunId(id)) => {
                auth::require_scope(&req, Scope::RunsRead)?;
                packages::NodeInput::Reuse(parse_id(id)?)
            }
            None => {
                return Err(Status::invalid_argument(
                    "provide sample items or reuse a completed input run",
                ));
            }
        };
        let registry = self
            .0
            .tenant_nodes(tenant, None)
            .await?
            .with_credential_access(principal.allows(Scope::CredentialsRead));
        let run_id = packages::test_member_node(
            &self.0.pool,
            &registry,
            tenant,
            packages::NodeTest {
                timezone: settings.and_then(|s| s.timezone),
                table_access: principal.internal_table_authority().access,
                package: &target.package_name,
                member: packages::MemberTest {
                    flow_id,
                    trigger_node: &target.trigger_node,
                },
                definition,
                target_node: &req.get_ref().node_id,
                input,
                actor,
                trace_detail: self.0.editor_trace_detail,
            },
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::TestPackageMemberNodeResponse {
            run_id: run_id.to_string(),
        }))
    }

    async fn seed_package_draft(
        &self,
        req: Request<pb::SeedPackageDraftRequest>,
    ) -> Result<Response<pb::SeedPackageDraftResponse>, Status> {
        let principal = auth::principal(&req)?;
        let input = req.get_ref();
        let registry = self
            .0
            .tenant_nodes(principal.tenant_id, None)
            .await?
            .with_credential_access(principal.allows(Scope::CredentialsRead));
        let state = packages::seed_authorized(
            &self.0.pool,
            &registry,
            principal.tenant_id,
            &input.package_name,
            &input.version,
            principal.internal_table_authority(),
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::SeedPackageDraftResponse {
            draft: Some(draft(state)),
        }))
    }

    async fn export_package(
        &self,
        req: Request<pb::ExportPackageRequest>,
    ) -> Result<Response<pb::ExportPackageResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let input = req.get_ref();
        let text = packages::export(&self.0.pool, tenant, &input.package_name, &input.version)
            .await
            .map_err(app_err)?;
        if packages::export_requires_skill_read(&text) {
            auth::require_scope(&req, Scope::FlowsRead)?;
        }
        Ok(Response::new(pb::ExportPackageResponse {
            artifact: text.into_bytes(),
        }))
    }

    async fn preview_package_import(
        &self,
        req: Request<pb::PreviewPackageImportRequest>,
    ) -> Result<Response<pb::PreviewPackageImportResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let registry = self.0.tenant_nodes(tenant, None).await?;
        let value = packages::preview(
            &self.0.pool,
            &registry,
            tenant,
            artifact(&req.get_ref().artifact)?,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::PreviewPackageImportResponse {
            preview: Some(preview(value)),
        }))
    }

    async fn install_package(
        &self,
        req: Request<pb::InstallPackageRequest>,
    ) -> Result<Response<pb::InstallPackageResponse>, Status> {
        let principal = auth::require_scope(&req, publish_scope())?.clone();
        let input = req.into_inner();
        let registry = self
            .0
            .tenant_nodes(principal.tenant_id, None)
            .await?
            .with_credential_access(principal.allows(Scope::CredentialsRead));
        let value = packages::install_authorized(
            &self.0.pool,
            &registry,
            principal.tenant_id,
            artifact(&input.artifact)?,
            bindings(input.bindings, &principal)?,
            principal.internal_table_authority(),
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::InstallPackageResponse {
            summary: Some(summary(value)),
        }))
    }

    async fn deprecate_package(
        &self,
        req: Request<pb::DeprecatePackageRequest>,
    ) -> Result<Response<pb::DeprecatePackageResponse>, Status> {
        let principal = auth::require_scope(&req, publish_scope())?;
        let input = req.get_ref();
        packages::deprecate(
            &self.0.pool,
            principal.tenant_id,
            &input.package_name,
            &input.version,
            principal.user_id,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::DeprecatePackageResponse {}))
    }

    async fn review_package_dependencies(
        &self,
        req: Request<pb::ReviewPackageDependenciesRequest>,
    ) -> Result<Response<pb::ReviewPackageDependenciesResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let input = req.into_inner();
        let page = packages::review_dependencies(
            &self.0.pool,
            tenant,
            &release_key(input.release)?,
            &input.group,
            input.offset,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::ReviewPackageDependenciesResponse {
            counts: page.counts.into_iter().collect(),
            group: page.group,
            next_offset: page.next_offset,
            items: page
                .items
                .into_iter()
                .map(|row| pb::PackageDependency {
                    name: row.name,
                    flow_id: row.flow_id.map(|id| id.to_string()).unwrap_or_default(),
                    revision: row.revision.map(|v| v.to_string()).unwrap_or_default(),
                    run_id: row.run_id.map(|id| id.to_string()).unwrap_or_default(),
                    status: row.status.unwrap_or_default(),
                    created_at: row.created_at.map(|t| t.to_rfc3339()).unwrap_or_default(),
                    deployment: row.deployment_number.unwrap_or_default() as u32,
                    entry: row.entry.unwrap_or_default(),
                    parent_flow_id: row
                        .parent_flow_id
                        .map(|id| id.to_string())
                        .unwrap_or_default(),
                    parent_run_id: row
                        .parent_run_id
                        .map(|id| id.to_string())
                        .unwrap_or_default(),
                    parent_name: row.parent_name.unwrap_or_default(),
                })
                .collect(),
        }))
    }

    async fn clean_up_package_executions(
        &self,
        req: Request<pb::CleanUpPackageExecutionsRequest>,
    ) -> Result<Response<pb::CleanUpPackageExecutionsResponse>, Status> {
        let principal = auth::require_scope(&req, Scope::Admin)?.clone();
        let input = req.into_inner();
        let key = release_key(input.release)?;
        let deleted = packages::clean_up_package_executions(
            &self.0.pool,
            principal.tenant_id,
            principal.user_id,
            packages::CleanUpPackageExecutions {
                package: key.package,
                version: key.version,
                digest: key.digest,
                offset: input.offset,
                run_ids: input
                    .run_ids
                    .iter()
                    .map(|id| parse_id(id))
                    .collect::<Result<_, _>>()?,
                confirm: input.confirm,
                ignore_retention: input.ignore_retention,
            },
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::CleanUpPackageExecutionsResponse {
            deleted,
        }))
    }

    async fn delete_package_release(
        &self,
        req: Request<pb::DeletePackageReleaseRequest>,
    ) -> Result<Response<pb::DeletePackageReleaseResponse>, Status> {
        let principal = auth::require_scope(&req, publish_scope())?;
        let target = req
            .get_ref()
            .release
            .as_ref()
            .ok_or_else(|| Status::invalid_argument("select an exact package release"))?;
        packages::delete_release(
            &self.0.pool,
            principal.tenant_id,
            &target.package_name,
            &target.version,
            &target.digest,
            principal.user_id,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::DeletePackageReleaseResponse {}))
    }
}
