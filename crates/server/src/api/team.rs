mod authentication;
mod recovery;
use tonic::{Request, Response, Status};
use wormation_auth::{Role, Scope, new_token, token_hash};
use wormation_db::team::{self, Invitee};

use super::{
    auth::{attach_cookies, identity_pb},
    db_err, parse_id,
    pb::{self, team_service_server::TeamService},
};
use crate::{AppState, auth};

pub struct TeamApi(pub AppState);

fn membership_pb(tenant: team::Membership, password: bool) -> pb::TenantMembership {
    let m = tenant.metadata;
    pb::TenantMembership {
        id: tenant.id.to_string(),
        slug: tenant.slug,
        name: tenant.name,
        role: tenant.role,
        local_login: tenant.local_login,
        timezone: tenant.timezone,
        can_switch: tenant.local_login || !password,
        description: m.description,
        tags: m.tags,
        icon: m.icon,
        has_logo: !m.logo_version.is_empty(),
        logo_version: m.logo_version,
        created_at: m.created_at.to_rfc3339(),
        updated_at: m.updated_at.to_rfc3339(),
    }
}

fn logo_pb(logo: team::TenantLogo) -> pb::TenantLogo {
    pb::TenantLogo {
        data: logo.data,
        mime_type: logo.mime_type,
        version: logo.version,
    }
}

fn invite_hash(token: &str) -> Result<Vec<u8>, Status> {
    if token.len() != 64 || !token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(Status::invalid_argument("invalid invitation"));
    }
    Ok(token_hash(token))
}

#[tonic::async_trait]
impl TeamService for TeamApi {
    async fn get_authentication(
        &self,
        req: Request<pb::GetAuthenticationRequest>,
    ) -> Result<Response<pb::GetAuthenticationResponse>, Status> {
        authentication::read(&self.0, req).await
    }
    async fn configure_authentication(
        &self,
        req: Request<pb::ConfigureAuthenticationRequest>,
    ) -> Result<Response<pb::ConfigureAuthenticationResponse>, Status> {
        authentication::configure(&self.0, req).await
    }
    async fn get_login_policy(
        &self,
        req: Request<pb::GetLoginPolicyRequest>,
    ) -> Result<Response<pb::GetLoginPolicyResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let actor = auth::session_user(&req)?;
        let effective = crate::oidc_login::live(&self.0)
            .await
            .ok()
            .flatten()
            .filter(|e| e.config.tenant == tenant);
        let (tenant_name, local_login, verified) = wormation_db::oidc_settings::policy(
            &self.0.pool,
            tenant,
            actor,
            &authentication::session(&req)?,
            effective.as_ref().map_or("", |e| &e.revision),
        )
        .await
        .map_err(db_err)?;
        Ok(Response::new(pb::GetLoginPolicyResponse {
            tenant_name,
            local_login,
            verified,
            configured: effective.is_some(),
        }))
    }
    async fn list_tenants(
        &self,
        req: Request<pb::ListTenantsRequest>,
    ) -> Result<Response<pb::ListTenantsResponse>, Status> {
        let user = auth::session_user(&req)?;
        let password = wormation_db::sessions::password_login(
            &self.0.pool,
            &authentication::session(&req)?,
            user,
        )
        .await
        .map_err(db_err)?;
        let tenants = team::memberships(&self.0.pool, user)
            .await
            .map_err(db_err)?;
        Ok(Response::new(pb::ListTenantsResponse {
            tenants: tenants
                .into_iter()
                .map(|tenant| membership_pb(tenant, password))
                .collect(),
        }))
    }

    async fn list_tenant_icon_choices(
        &self,
        req: Request<pb::ListTenantIconChoicesRequest>,
    ) -> Result<Response<pb::ListTenantIconChoicesResponse>, Status> {
        auth::session_user(&req)?;
        if !auth::installation_admin(auth::principal(&req)?) {
            auth::require_scope(&req, Scope::Admin)?;
        }
        Ok(Response::new(pb::ListTenantIconChoicesResponse {
            icon_choices: wormation_db::resource_icons::choices().to_vec(),
        }))
    }

    async fn get_tenant_logo(
        &self,
        req: Request<pb::GetTenantLogoRequest>,
    ) -> Result<Response<pb::GetTenantLogoResponse>, Status> {
        let actor = auth::session_user(&req)?;
        let missing = || Status::not_found("tenant logo not found");
        let tenant = parse_id(&req.get_ref().tenant_id).map_err(|_| missing())?;
        let logo = team::tenant_logo(&self.0.pool, tenant, actor)
            .await
            .map_err(db_err)?
            .ok_or_else(missing)?;
        Ok(Response::new(pb::GetTenantLogoResponse {
            logo: Some(logo_pb(logo)),
        }))
    }

    async fn set_tenant_logo(
        &self,
        req: Request<pb::SetTenantLogoRequest>,
    ) -> Result<Response<pb::SetTenantLogoResponse>, Status> {
        use pb::set_tenant_logo_request::Change;
        let actor = auth::session_user(&req)?;
        let tenant = auth::require_scope(&req, Scope::Admin)?.tenant_id;
        let logo = match req.into_inner().change {
            Some(Change::Upload(bytes)) => Some(super::system::logo::validate_upload(bytes).await?),
            Some(Change::Reset(())) => None,
            None => return Err(Status::invalid_argument("choose a logo to upload or reset")),
        };
        if !team::set_tenant_logo(&self.0.pool, tenant, actor, logo.as_ref())
            .await
            .map_err(db_err)?
        {
            return Err(Status::permission_denied("tenant administrator required"));
        }
        let logo = team::tenant_logo(&self.0.pool, tenant, actor)
            .await
            .map_err(db_err)?
            .map(logo_pb);
        Ok(Response::new(pb::SetTenantLogoResponse { logo }))
    }

    async fn update_tenant_profile(
        &self,
        req: Request<pb::UpdateTenantProfileRequest>,
    ) -> Result<Response<pb::UpdateTenantProfileResponse>, Status> {
        use pb::update_tenant_profile_request::IconChange;
        let actor = auth::session_user(&req)?;
        let tenant = auth::require_scope(&req, Scope::Admin)?.tenant_id;
        let input = req.into_inner();
        let icon = input.icon_change.map(|change| match change {
            IconChange::SetIcon(icon) => Some(icon),
            IconChange::ClearIcon(()) => None,
        });
        let mut profile =
            team::Profile::validate(&input.name, &input.description, &input.tags, icon)
                .map_err(Status::invalid_argument)?;
        profile.timezone = input
            .timezone
            .as_deref()
            .map(str::parse)
            .transpose()
            .map_err(|_| Status::invalid_argument("expected an IANA time zone"))?;
        if !team::update_profile(&self.0.pool, tenant, actor, profile)
            .await
            .map_err(db_err)?
        {
            return Err(Status::permission_denied("tenant administrator required"));
        }
        let current = team::memberships(&self.0.pool, actor)
            .await
            .map_err(db_err)?
            .into_iter()
            .find(|m| m.id == tenant)
            .ok_or_else(|| Status::permission_denied("membership removed"))?;
        Ok(Response::new(pb::UpdateTenantProfileResponse {
            tenant: Some(membership_pb(current, false)),
        }))
    }

    async fn list_installation_tenants(
        &self,
        req: Request<pb::ListInstallationTenantsRequest>,
    ) -> Result<Response<pb::ListInstallationTenantsResponse>, Status> {
        if !auth::installation_admin(auth::principal(&req)?) {
            return Err(Status::permission_denied(
                "installation administrator required",
            ));
        }
        let headers = req.metadata().clone().into_headers();
        let token = auth::session_token(&headers)
            .ok_or_else(|| Status::unauthenticated("login required"))?;
        let tenants = team::installation_tenants(&self.0.pool, &token_hash(token))
            .await
            .map_err(db_err)?;
        Ok(Response::new(pb::ListInstallationTenantsResponse {
            tenants: tenants
                .into_iter()
                .map(|tenant| pb::InstallationTenant {
                    id: tenant.id.to_string(),
                    slug: tenant.slug,
                    name: tenant.name,
                    role: tenant.role,
                    can_switch: tenant.can_switch,
                    description: tenant.metadata.description,
                    tags: tenant.metadata.tags,
                    icon: tenant.metadata.icon,
                    has_logo: !tenant.metadata.logo_version.is_empty(),
                    logo_version: tenant.metadata.logo_version,
                    created_at: tenant.metadata.created_at.to_rfc3339(),
                    updated_at: tenant.metadata.updated_at.to_rfc3339(),
                })
                .collect(),
        }))
    }

    async fn switch_tenant(
        &self,
        req: Request<pb::SwitchTenantRequest>,
    ) -> Result<Response<pb::SwitchTenantResponse>, Status> {
        let user = auth::session_user(&req)?;
        let headers = req.metadata().clone().into_headers();
        let token = auth::session_token(&headers)
            .ok_or_else(|| Status::unauthenticated("login required"))?;
        let target = parse_id(&req.get_ref().tenant_id)?;
        if !wormation_db::sessions::switch(&self.0.pool, &token_hash(token), user, target)
            .await
            .map_err(db_err)?
        {
            return Err(Status::permission_denied(
                "tenant is unavailable for this session",
            ));
        }
        let session =
            wormation_db::sessions::touch(&self.0.pool, &token_hash(token), chrono::Utc::now())
                .await
                .map_err(db_err)?
                .filter(|s| s.tenant_id == Some(target))
                .ok_or_else(|| Status::permission_denied("tenant selection changed"))?;
        Ok(Response::new(pb::SwitchTenantResponse {
            user: Some(pb::User {
                id: user.to_string(),
                email: session.email,
                display_name: session.display_name,
                tenant_id: target.to_string(),
                role: session.role.unwrap_or_default(),
                super_admin: session.super_admin,
                tenant_selection_required: false,
            }),
        }))
    }

    async fn activate_restored_tenant(
        &self,
        req: Request<pb::ActivateRestoredTenantRequest>,
    ) -> Result<Response<pb::ActivateRestoredTenantResponse>, Status> {
        recovery::activate(&self.0.pool, req)
            .await
            .map(Response::new)
    }

    async fn preview_tenant_deletion(
        &self,
        req: Request<pb::PreviewTenantDeletionRequest>,
    ) -> Result<Response<pb::PreviewTenantDeletionResponse>, Status> {
        recovery::preview_delete(&self.0.pool, req)
            .await
            .map(Response::new)
    }
    async fn prepare_tenant_deletion(
        &self,
        req: Request<pb::PrepareTenantDeletionRequest>,
    ) -> Result<Response<pb::PrepareTenantDeletionResponse>, Status> {
        recovery::prepare_delete(&self.0.pool, req)
            .await
            .map(Response::new)
    }
    async fn confirm_tenant_deletion(
        &self,
        req: Request<pb::ConfirmTenantDeletionRequest>,
    ) -> Result<Response<pb::ConfirmTenantDeletionResponse>, Status> {
        recovery::confirm_delete(&self.0.pool, req)
            .await
            .map(Response::new)
    }
    async fn start_tenant_backup(
        &self,
        req: Request<pb::StartTenantBackupRequest>,
    ) -> Result<Response<pb::StartTenantBackupResponse>, Status> {
        recovery::start(&self.0.pool, req).await.map(Response::new)
    }
    async fn get_recovery_operation(
        &self,
        req: Request<pb::GetRecoveryOperationRequest>,
    ) -> Result<Response<pb::GetRecoveryOperationResponse>, Status> {
        recovery::status(&self.0.pool, req).await.map(Response::new)
    }
    async fn cancel_recovery_operation(
        &self,
        req: Request<pb::CancelRecoveryOperationRequest>,
    ) -> Result<Response<pb::CancelRecoveryOperationResponse>, Status> {
        recovery::cancel(&self.0.pool, req).await.map(Response::new)
    }
    async fn list_tenant_backups(
        &self,
        req: Request<pb::ListTenantBackupsRequest>,
    ) -> Result<Response<pb::ListTenantBackupsResponse>, Status> {
        recovery::list(&self.0.pool, req).await.map(Response::new)
    }
    async fn download_tenant_backup(
        &self,
        req: Request<pb::DownloadTenantBackupRequest>,
    ) -> Result<Response<pb::DownloadTenantBackupResponse>, Status> {
        recovery::download(&self.0.pool, req)
            .await
            .map(Response::new)
    }
    async fn upload_tenant_backup(
        &self,
        req: Request<pb::UploadTenantBackupRequest>,
    ) -> Result<Response<pb::UploadTenantBackupResponse>, Status> {
        recovery::upload(&self.0.pool, req).await.map(Response::new)
    }
    async fn validate_tenant_backup(
        &self,
        req: Request<pb::ValidateTenantBackupRequest>,
    ) -> Result<Response<pb::ValidateTenantBackupResponse>, Status> {
        recovery::validate(&self.0.pool, req)
            .await
            .map(Response::new)
    }
    async fn confirm_tenant_restore(
        &self,
        req: Request<pb::ConfirmTenantRestoreRequest>,
    ) -> Result<Response<pb::ConfirmTenantRestoreResponse>, Status> {
        recovery::confirm(&self.0.pool, req)
            .await
            .map(Response::new)
    }
    async fn create_tenant(
        &self,
        req: Request<pb::CreateTenantRequest>,
    ) -> Result<Response<pb::CreateTenantResponse>, Status> {
        let owner = auth::session_user(&req)?;
        if !auth::principal(&req)?.super_admin {
            return Err(Status::permission_denied(
                "installation administrator required",
            ));
        }
        let req = req.into_inner();
        let slug = req.slug.trim();
        let profile =
            team::Profile::validate(&req.name, &req.description, &req.tags, Some(req.icon))
                .map_err(Status::invalid_argument)?;
        if slug.is_empty()
            || slug.len() > 63
            || !slug
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
            || slug.starts_with('-')
            || slug.ends_with('-')
        {
            return Err(Status::invalid_argument(
                "provide a name and a lowercase tenant slug",
            ));
        }
        let tenant = team::create_with_profile(&self.0.pool, owner, slug, &profile)
            .await
            .map_err(db_err)?
            .ok_or_else(|| Status::already_exists("tenant slug is unavailable"))?;
        Ok(Response::new(pb::CreateTenantResponse {
            tenant_id: tenant.to_string(),
        }))
    }

    async fn list_members(
        &self,
        req: Request<pb::ListMembersRequest>,
    ) -> Result<Response<pb::ListMembersResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let members = team::members(&self.0.pool, tenant).await.map_err(db_err)?;
        Ok(Response::new(pb::ListMembersResponse {
            members: members
                .into_iter()
                .map(|member| pb::TeamMember {
                    id: member.id.to_string(),
                    email: member.email,
                    display_name: member.display_name,
                    role: member.role,
                })
                .collect(),
        }))
    }

    async fn set_member(
        &self,
        req: Request<pb::SetMemberRequest>,
    ) -> Result<Response<pb::SetMemberResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let actor = auth::session_user(&req)?;
        let req = req.into_inner();
        let user = parse_id(&req.user_id)?;
        let role = (!req.role.is_empty())
            .then(|| req.role.parse::<Role>())
            .transpose()
            .map_err(Status::invalid_argument)?;
        if !team::update_member(&self.0.pool, tenant, actor, user, role.map(Role::as_str))
            .await
            .map_err(db_err)?
        {
            return Err(Status::failed_precondition(
                "membership cannot be changed; keep at least one owner",
            ));
        }
        Ok(Response::new(pb::SetMemberResponse {}))
    }

    async fn invite(
        &self,
        req: Request<pb::InviteRequest>,
    ) -> Result<Response<pb::InviteResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let actor = auth::session_user(&req)?;
        let req = req.into_inner();
        let email = req.email.trim();
        let role: Role = req.role.parse().map_err(Status::invalid_argument)?;
        if !email.contains('@')
            || email.len() > 254
            || email.contains(char::is_whitespace)
            || role == Role::Owner
        {
            return Err(Status::invalid_argument(
                "provide an email and an invitation role other than owner",
            ));
        }
        let token = new_token();
        if !team::invite(
            &self.0.pool,
            tenant,
            actor,
            email,
            role.as_str(),
            &token_hash(&token),
        )
        .await
        .map_err(db_err)?
        {
            return Err(Status::permission_denied(
                "cannot invite a member with this role",
            ));
        }
        Ok(Response::new(pb::InviteResponse { token }))
    }

    async fn accept_invitation(
        &self,
        req: Request<pb::AcceptInvitationRequest>,
    ) -> Result<Response<pb::AcceptInvitationResponse>, Status> {
        let actor = auth::session_user(&req)?;
        let hash = invite_hash(&req.get_ref().token)?;
        let (tenant, _) = team::accept(
            &self.0.pool,
            &hash,
            Invitee::Existing(actor, &authentication::session(&req)?),
        )
        .await
        .map_err(db_err)?
        .ok_or_else(|| {
            Status::failed_precondition("invitation is expired or does not match your account")
        })?;
        Ok(Response::new(pb::AcceptInvitationResponse {
            tenant_id: tenant.to_string(),
        }))
    }

    async fn redeem_invitation(
        &self,
        req: Request<pb::RedeemInvitationRequest>,
    ) -> Result<Response<pb::RedeemInvitationResponse>, Status> {
        let req = req.into_inner();
        let hash = invite_hash(&req.token)?;
        let display = req.display_name.trim();
        if req.password.chars().count() < wormation_auth::MIN_PASSWORD_LEN
            || req.password.len() > 1024
            || display.len() > 120
        {
            return Err(Status::invalid_argument(
                "provide a password of at least eight characters and a short display name",
            ));
        }
        if !team::invitation_exists(&self.0.pool, &hash)
            .await
            .map_err(db_err)?
        {
            return Err(Status::failed_precondition(
                "invitation is expired or unavailable",
            ));
        }
        if !self.0.login_limiter.check(&req.token) {
            return Err(Status::resource_exhausted(
                "too many attempts, try again later",
            ));
        }
        let password =
            tokio::task::spawn_blocking(move || wormation_auth::hash_password(&req.password))
                .await
                .map_err(|_| Status::internal("password worker stopped"))?
                .map_err(|_| Status::internal("password could not be stored"))?;
        let (tenant, user) = team::accept(
            &self.0.pool,
            &hash,
            Invitee::New {
                display,
                password_hash: &password,
            },
        )
        .await
        .map_err(db_err)?
        .ok_or_else(|| {
            Status::failed_precondition(
                "sign in if you already have an account; this tenant may require SSO",
            )
        })?;
        let session = wormation_auth::open_session(&self.0.pool, user, tenant, true, true)
            .await
            .map_err(|_| Status::internal("could not create session"))?
            .ok_or_else(|| Status::unauthenticated("login unavailable"))?;
        let mut response = Response::new(pb::RedeemInvitationResponse {
            user: Some(identity_pb(&session.identity)),
        });
        attach_cookies(&mut response, &session);
        Ok(response)
    }

    async fn set_local_login(
        &self,
        req: Request<pb::SetLocalLoginRequest>,
    ) -> Result<Response<pb::SetLocalLoginResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let actor = auth::session_user(&req)?;
        let effective = crate::oidc_login::live(&self.0)
            .await
            .ok()
            .flatten()
            .filter(|e| e.config.tenant == tenant);
        let hash = authentication::session(&req)?;
        let proof = effective.as_ref().map(|e| {
            (
                e.config.issuer.as_str(),
                e.revision.as_str(),
                hash.as_slice(),
            )
        });
        if !team::set_local_login(&self.0.pool, tenant, actor, req.get_ref().enabled, proof)
            .await
            .map_err(db_err)?
        {
            return Err(Status::permission_denied(
                "tenant owner required; verify with the active SSO provider as owner within ten minutes",
            ));
        }
        Ok(Response::new(pb::SetLocalLoginResponse {}))
    }

    async fn list_audit_events(
        &self,
        req: Request<pb::ListAuditEventsRequest>,
    ) -> Result<Response<pb::ListAuditEventsResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let input = req.into_inner();
        let events = team::audit_page(
            &self.0.pool,
            tenant,
            i64::from(input.offset),
            i64::from(input.limit.clamp(1, 200)),
        )
        .await
        .map_err(db_err)?;
        Ok(Response::new(pb::ListAuditEventsResponse {
            events: events
                .into_iter()
                .map(|event| pb::AuditEvent {
                    id: event.id.to_string(),
                    actor_id: event.actor_id.map(|id| id.to_string()).unwrap_or_default(),
                    action: event.action,
                    target_id: event.target_id.map(|id| id.to_string()).unwrap_or_default(),
                    created_at: event.created_at.to_rfc3339(),
                    details_json: event.details.0.to_string(),
                    access_channel: event.access_channel,
                })
                .collect(),
        }))
    }
}
