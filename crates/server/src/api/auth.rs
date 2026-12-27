use tonic::{Request, Response, Status};
use wormation_auth::{AuthIdentity, Principal, Scope, UnselectedSession, api_tokens};
use wormation_db::team::AccessChannel;

use super::pb::{self, auth_service_server::AuthService};
use crate::{AppState, auth};

pub struct AuthApi {
    state: AppState,
    browser_setup: bool,
}

impl AuthApi {
    pub fn new(state: AppState, browser_setup: bool) -> Self {
        Self {
            state,
            browser_setup,
        }
    }

    async fn setup_available(&self) -> Result<bool, Status> {
        Ok(self.browser_setup
            && wormation_db::users::setup_available(&self.state.pool)
                .await
                .map_err(|_| Status::unavailable("cannot check setup status"))?)
    }
}

pub fn user_pb(p: &Principal) -> pb::User {
    pb::User {
        id: p.user_id.map(|id| id.to_string()).unwrap_or_default(),
        email: p.email.clone(),
        display_name: p.display_name.clone(),
        tenant_id: p.tenant_id.to_string(),
        role: p.role.as_str().into(),
        super_admin: p.super_admin,
        tenant_selection_required: false,
    }
}

fn unselected_pb(s: &UnselectedSession) -> pb::User {
    pb::User {
        id: s.user_id.to_string(),
        email: s.email.clone(),
        display_name: s.display_name.clone(),
        super_admin: s.super_admin,
        tenant_selection_required: true,
        ..Default::default()
    }
}

pub fn identity_pb(identity: &AuthIdentity) -> pb::User {
    match identity {
        AuthIdentity::Active(p) => user_pb(p),
        AuthIdentity::Unselected(s) => unselected_pb(s),
    }
}

pub fn attach_cookies<T>(response: &mut Response<T>, session: &wormation_auth::LoginSession) {
    for cookie in auth::browser_cookies(session) {
        response.metadata_mut().append(
            "set-cookie",
            cookie
                .to_str()
                .expect("cookie is ASCII")
                .parse()
                .expect("cookie metadata"),
        );
    }
}

fn token_pb(token: wormation_db::api_tokens::Metadata) -> pb::ApiToken {
    pb::ApiToken {
        id: token.id.to_string(),
        name: token.name,
        service: token.user_id.is_none(),
        scopes: token.scopes,
        expires_at: super::convert::time(token.expires_at),
        last_used_at: super::convert::time(token.last_used_at),
        created_at: token.created_at.to_rfc3339(),
    }
}

fn auth_err(err: wormation_auth::AuthError) -> Status {
    use wormation_auth::AuthError;
    match err {
        AuthError::InvalidApiToken | AuthError::InvalidScope(_) => {
            return Status::invalid_argument(err.to_string());
        }
        AuthError::TokenPermission | AuthError::NoAccessibleTenant => {
            return Status::permission_denied(err.to_string());
        }
        _ => {}
    }
    tracing::error!(%err, "auth error");
    Status::internal("authentication failed")
}

#[tonic::async_trait]
impl AuthService for AuthApi {
    async fn get_setup_status(
        &self,
        _: Request<pb::GetSetupStatusRequest>,
    ) -> Result<Response<pb::GetSetupStatusResponse>, Status> {
        Ok(Response::new(pb::GetSetupStatusResponse {
            available: self.setup_available().await?,
        }))
    }

    async fn create_first_admin(
        &self,
        req: Request<pb::CreateFirstAdminRequest>,
    ) -> Result<Response<pb::CreateFirstAdminResponse>, Status> {
        use wormation_auth::AuthError;
        let closed = || Status::failed_precondition("setup unavailable");
        if !self.setup_available().await? {
            return Err(closed());
        }
        if !self.state.login_limiter.check("first-admin-setup") {
            return Err(Status::resource_exhausted(
                "Too many attempts. Try again in a few minutes.",
            ));
        }
        let input = req.into_inner();
        if input.email.len() > 254 || input.password.len() > 1024 {
            return Err(Status::invalid_argument("Email or password is too long."));
        }
        match wormation_auth::setup_first_admin(&self.state.pool, &input.email, &input.password)
            .await
        {
            Ok(true) => Ok(Response::new(pb::CreateFirstAdminResponse {})),
            Ok(false) => Err(closed()),
            Err(err @ (AuthError::InvalidEmail | AuthError::WeakPassword)) => {
                Err(Status::invalid_argument(err.to_string()))
            }
            Err(_) => Err(Status::unavailable("cannot create administrator")),
        }
    }

    async fn login(
        &self,
        req: Request<pb::LoginRequest>,
    ) -> Result<Response<pb::LoginResponse>, Status> {
        let req = req.into_inner();
        let channel = if req.browser_session {
            AccessChannel::AdminUi
        } else {
            AccessChannel::current()
        };
        let key = req.email.trim().to_lowercase();
        if !self.state.login_limiter.check(&key) {
            // Throttled requests must not turn into unbounded database work.
            tracing::warn!(
                action = "auth.password_login_failed",
                channel = channel.as_str(),
                reason = "rate_limited",
                "password sign-in throttled"
            );
            return Err(Status::resource_exhausted(
                "too many login attempts, try again in a few minutes",
            ));
        }
        match channel
            .scope(wormation_auth::local_login(
                &self.state.pool,
                &req.email,
                &req.password,
                req.browser_session,
            ))
            .await
            .map_err(auth_err)?
        {
            Some(session) => {
                self.state.login_limiter.reset(&key);
                let mut response = Response::new(pb::LoginResponse {
                    token: if req.browser_session {
                        String::new()
                    } else {
                        session.token.clone()
                    },
                    user: Some(identity_pb(&session.identity)),
                    tenant_selection_required: matches!(
                        session.identity,
                        AuthIdentity::Unselected(_)
                    ),
                });
                if req.browser_session {
                    attach_cookies(&mut response, &session);
                }
                Ok(response)
            }
            None => Err(Status::unauthenticated("invalid email or password")),
        }
    }

    async fn logout(
        &self,
        req: Request<pb::LogoutRequest>,
    ) -> Result<Response<pb::LogoutResponse>, Status> {
        let user = auth::session_user(&req)?;
        if let Ok(device) = wormation_db::Uuid::parse_str(&req.get_ref().device_id) {
            wormation_db::notifications::logout(&self.state.pool, user, device)
                .await
                .map_err(super::db_err)?;
        }
        let headers = req.metadata().clone().into_headers();
        if let Some(token) = auth::session_token(&headers) {
            wormation_auth::logout(&self.state.pool, token)
                .await
                .map_err(auth_err)?;
        }
        let mut response = Response::new(pb::LogoutResponse {});
        for (name, http_only) in [(auth::SESSION_COOKIE, true), (auth::CSRF_COOKIE, false)] {
            let cookie = auth::cookie_value(name, "", 0, http_only);
            response.metadata_mut().append(
                "set-cookie",
                cookie
                    .to_str()
                    .expect("ASCII cookie")
                    .parse()
                    .expect("cookie metadata"),
            );
        }
        Ok(response)
    }

    async fn get_current_user(
        &self,
        req: Request<pb::GetCurrentUserRequest>,
    ) -> Result<Response<pb::GetCurrentUserResponse>, Status> {
        Ok(Response::new(pb::GetCurrentUserResponse {
            user: Some(match req.extensions().get::<UnselectedSession>() {
                Some(s) => unselected_pb(s),
                None => user_pb(auth::principal(&req)?),
            }),
        }))
    }

    async fn list_mcp_connections(
        &self,
        req: Request<pb::ListMcpConnectionsRequest>,
    ) -> Result<Response<pb::ListMcpConnectionsResponse>, Status> {
        let caller = auth::principal(&req)?;
        let user = auth::session_user(&req)?;
        let connections =
            wormation_db::mcp_oauth::connections(&self.state.pool, caller.tenant_id, user)
                .await
                .map_err(super::db_err)?
                .into_iter()
                .map(|row| pb::McpConnection {
                    id: row.id.to_string(),
                    name: row.name.trim_start_matches("MCP OAuth: ").to_owned(),
                    scopes: row.scopes,
                    legacy: row.mcp_tools.is_none(),
                    tools: row.mcp_tools.unwrap_or_default(),
                    expires_at: row.expires_at.to_rfc3339(),
                    last_used_at: super::convert::time(row.last_used_at),
                })
                .collect();
        let catalogue = wormation_mcp::management_tools();
        let profiles = crate::mcp_oauth::connection_profiles(&catalogue, caller);
        let tools = catalogue
            .into_iter()
            .map(|tool| pb::McpTool {
                name: tool.name,
                description: tool.description,
                category: tool.category.to_owned(),
                permitted: tool.scopes.iter().all(|s| caller.allows(*s)),
                required_scopes: tool.scopes.iter().map(|s| s.as_str().to_owned()).collect(),
            })
            .collect();
        let url = self
            .state
            .public_url
            .as_ref()
            .and_then(crate::mcp_oauth::resource)
            .map(String::from)
            .unwrap_or_default();
        Ok(Response::new(pb::ListMcpConnectionsResponse {
            connections,
            tools,
            profiles,
            url,
        }))
    }

    async fn restrict_mcp_connection(
        &self,
        req: Request<pb::RestrictMcpConnectionRequest>,
    ) -> Result<Response<pb::RestrictMcpConnectionResponse>, Status> {
        let caller = auth::principal(&req)?;
        let user = auth::session_user(&req)?;
        let input = req.get_ref();
        if input.tools.len() > wormation_mcp::management_tools().len()
            || !wormation_db::mcp_oauth::restrict(
                &self.state.pool,
                caller.tenant_id,
                user,
                super::parse_id(&input.id)?,
                &input.tools,
            )
            .await
            .map_err(super::db_err)?
        {
            return Err(Status::failed_precondition(
                "Connection unavailable or changed. Reload; adding tools requires new consent.",
            ));
        }
        Ok(Response::new(pb::RestrictMcpConnectionResponse {}))
    }

    async fn list_api_tokens(
        &self,
        req: Request<pb::ListApiTokensRequest>,
    ) -> Result<Response<pb::ListApiTokensResponse>, Status> {
        let caller = auth::principal(&req)?;
        let user = auth::session_user(&req)?;
        let service = caller.allows(Scope::Admin);
        let tokens =
            wormation_db::api_tokens::list(&self.state.pool, caller.tenant_id, user, service)
                .await
                .map_err(super::db_err)?;
        Ok(Response::new(pb::ListApiTokensResponse {
            tokens: tokens.into_iter().map(token_pb).collect(),
            available_scopes: Scope::ALL
                .into_iter()
                .filter(|scope| caller.allows(*scope))
                .map(|scope| scope.as_str().into())
                .collect(),
            can_issue_service_tokens: service,
        }))
    }

    async fn issue_api_token(
        &self,
        req: Request<pb::IssueApiTokenRequest>,
    ) -> Result<Response<pb::IssueApiTokenResponse>, Status> {
        let caller = auth::principal(&req)?;
        let token = req.get_ref();
        let scopes = token
            .scopes
            .iter()
            .map(|value| value.parse::<Scope>())
            .collect::<Result<_, _>>()
            .map_err(auth_err)?;
        let expires_at = if token.expires_at.is_empty() {
            None
        } else {
            Some(
                chrono::DateTime::parse_from_rfc3339(&token.expires_at)
                    .map_err(|_| Status::invalid_argument("expiry must be an RFC 3339 timestamp"))?
                    .to_utc(),
            )
        };
        let (secret, record) = api_tokens::issue(
            &self.state.pool,
            caller,
            &token.name,
            token.service,
            scopes,
            expires_at,
        )
        .await
        .map_err(auth_err)?;
        super::audit(&self.state.pool, caller, "token.issue", Some(record.id)).await;
        Ok(Response::new(pb::IssueApiTokenResponse {
            metadata: Some(token_pb(record)),
            token: secret,
        }))
    }

    async fn revoke_api_token(
        &self,
        req: Request<pb::RevokeApiTokenRequest>,
    ) -> Result<Response<pb::RevokeApiTokenResponse>, Status> {
        let caller = auth::principal(&req)?;
        let user = auth::session_user(&req)?;
        let id = super::parse_id(&req.get_ref().id)?;
        if !wormation_db::api_tokens::revoke(
            &self.state.pool,
            caller.tenant_id,
            user,
            caller.allows(Scope::Admin),
            id,
        )
        .await
        .map_err(super::db_err)?
        {
            return Err(Status::not_found("API token not found"));
        }
        Ok(Response::new(pb::RevokeApiTokenResponse {}))
    }
}
