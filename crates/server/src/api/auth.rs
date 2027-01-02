use tonic::{Request, Response, Status};
use wormation_auth::{AuthIdentity, Principal, Scope, UnselectedSession, api_tokens};
use wormation_db::team::AccessChannel;

use super::pb::{self, auth_service_server::AuthService};
use crate::{AppState, auth};
use wormation_auth::{
    passkeys::{Error as PasskeyError, RelyingParty},
    token_hash,
};
use wormation_db::{
    Uuid,
    passkeys::{Browser, Change, Outcome},
};

const ATTEMPT_COOKIE: &str = "__Host-wormation-passkey";

fn unavailable() -> Status {
    Status::unavailable("Passkey service unavailable.")
}
fn rejected() -> Status {
    Status::permission_denied("Passkey verification failed. Try again.")
}
fn passkey_error(error: PasskeyError) -> Status {
    match error {
        PasskeyError::Unavailable => unavailable(),
        PasskeyError::Full => Status::resource_exhausted("Too many passkeys or pending attempts."),
        PasskeyError::Rejected => rejected(),
    }
}

fn name(input: &str) -> Result<&str, Status> {
    let value = input.trim();
    if !(1..=64).contains(&value.chars().count()) || value.chars().any(char::is_control) {
        return Err(Status::invalid_argument(
            "Enter a passkey name of 1–64 characters.",
        ));
    }
    Ok(value)
}

fn browser<T>(req: &Request<T>) -> Result<Browser, Status> {
    let headers = req.metadata().clone().into_headers();
    let cookie = auth::cookie(&headers, auth::SESSION_COOKIE).ok_or_else(rejected)?;
    Ok(Browser {
        user: auth::session_user(req)?,
        tenant: auth::tenant(req)?,
        session_hash: token_hash(cookie),
    })
}

fn set_cookie<T>(response: &mut Response<T>, name: &str, value: &str, ttl: u64, http_only: bool) {
    let cookie = auth::cookie_value(name, value, ttl, http_only);
    response.metadata_mut().append(
        "set-cookie",
        cookie
            .to_str()
            .expect("ASCII cookie")
            .parse()
            .expect("cookie metadata"),
    );
}

fn login_response(session: &wormation_auth::LoginSession, browser: bool) -> pb::LoginResponse {
    pb::LoginResponse {
        token: if browser {
            String::new()
        } else {
            session.token.clone()
        },
        user: Some(identity_pb(&session.identity)),
        tenant_selection_required: matches!(session.identity, AuthIdentity::Unselected(_)),
    }
}

pub struct AuthApi {
    state: AppState,
    browser_setup: bool,
}

impl AuthApi {
    fn rp(&self) -> Result<&RelyingParty, Status> {
        self.state.passkeys.as_deref().ok_or_else(unavailable)
    }

    async fn recheck(
        &self,
        actor: &Browser,
        password: String,
        registering: bool,
    ) -> Result<(), Status> {
        let limiter = &self.state.login_limiter;
        let key = format!("passkey-change:{}", actor.user);
        if !limiter.check(&key) {
            return Err(Status::resource_exhausted(
                "Too many attempts. Try again later.",
            ));
        }
        let Some((hash, local)) = actor
            .account(&self.state.pool)
            .await
            .map_err(|_| unavailable())?
        else {
            return Err(rejected());
        };
        if registering && !local {
            return Err(rejected());
        }
        if password.is_empty()
            || password.len() > 1024
            || !tokio::task::spawn_blocking(move || {
                wormation_auth::verify_password(&hash, &password)
            })
            .await
            .map_err(|_| unavailable())?
        {
            return Err(Status::permission_denied("Check your current password."));
        }
        limiter.reset(&key);
        Ok(())
    }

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
                let mut response = Response::new(login_response(&session, req.browser_session));
                if req.browser_session {
                    attach_cookies(&mut response, &session);
                }
                Ok(response)
            }
            None => Err(Status::unauthenticated("invalid email or password")),
        }
    }

    async fn begin_passkey_login(
        &self,
        _: Request<pb::BeginPasskeyLoginRequest>,
    ) -> Result<Response<pb::BeginPasskeyLoginResponse>, Status> {
        let secret = wormation_auth::new_token();
        let options = self
            .rp()?
            .begin_login(&self.state.pool, &token_hash(&secret))
            .await
            .map_err(passkey_error)?;
        let mut response = Response::new(pb::BeginPasskeyLoginResponse {
            attempt_id: options.id.to_string(),
            options_json: options.json,
        });
        set_cookie(&mut response, ATTEMPT_COOKIE, &secret, 300, true);
        Ok(response)
    }

    async fn finish_passkey_login(
        &self,
        req: Request<pb::FinishPasskeyLoginRequest>,
    ) -> Result<Response<pb::FinishPasskeyLoginResponse>, Status> {
        let headers = req.metadata().clone().into_headers();
        let binding = auth::cookie(&headers, ATTEMPT_COOKIE)
            .filter(|c| c.len() == 64)
            .ok_or_else(rejected)?;
        let input = req.into_inner();
        let id = Uuid::parse_str(&input.attempt_id).map_err(|_| rejected())?;
        let session = self
            .rp()?
            .finish_login(
                &self.state.pool,
                &token_hash(binding),
                id,
                &input.credential_json,
            )
            .await
            .map_err(|error| {
                tracing::warn!(
                    action = "auth.passkey_login_failed",
                    "passkey sign-in failed"
                );
                passkey_error(error)
            })?;
        let mut response = Response::new(pb::FinishPasskeyLoginResponse {
            login: Some(login_response(&session, true)),
        });
        attach_cookies(&mut response, &session);
        set_cookie(&mut response, ATTEMPT_COOKIE, "", 0, true);
        Ok(response)
    }

    async fn list_passkeys(
        &self,
        req: Request<pb::ListPasskeysRequest>,
    ) -> Result<Response<pb::ListPasskeysResponse>, Status> {
        let actor = browser(&req)?;
        let pool = &self.state.pool;
        let can_register = self.state.passkeys.is_some()
            && actor
                .account(pool)
                .await
                .map_err(|_| unavailable())?
                .is_some_and(|(_, local)| local);
        let passkeys = actor
            .list(pool)
            .await
            .map_err(|_| unavailable())?
            .into_iter()
            .map(|p| pb::Passkey {
                id: p.id.to_string(),
                name: p.name,
                created_at: p.created_at.to_rfc3339(),
                last_used_at: super::convert::time(p.last_used_at),
                current: p.current,
            })
            .collect();
        Ok(Response::new(pb::ListPasskeysResponse {
            passkeys,
            can_register,
        }))
    }

    async fn begin_passkey_registration(
        &self,
        req: Request<pb::BeginPasskeyRegistrationRequest>,
    ) -> Result<Response<pb::BeginPasskeyRegistrationResponse>, Status> {
        let actor = browser(&req)?;
        let email = auth::principal(&req)?.email.clone();
        let input = req.into_inner();
        let label = name(&input.name)?;
        self.recheck(&actor, input.password, true).await?;
        let options = self
            .rp()?
            .begin_registration(&self.state.pool, &actor, &email, label)
            .await
            .map_err(passkey_error)?;
        Ok(Response::new(pb::BeginPasskeyRegistrationResponse {
            attempt_id: options.id.to_string(),
            options_json: options.json,
        }))
    }

    async fn finish_passkey_registration(
        &self,
        req: Request<pb::FinishPasskeyRegistrationRequest>,
    ) -> Result<Response<pb::FinishPasskeyRegistrationResponse>, Status> {
        let actor = browser(&req)?;
        let input = req.into_inner();
        let id = Uuid::parse_str(&input.attempt_id).map_err(|_| rejected())?;
        self.rp()?
            .finish_registration(&self.state.pool, &actor, id, &input.credential_json)
            .await
            .map_err(passkey_error)?;
        Ok(Response::new(pb::FinishPasskeyRegistrationResponse {}))
    }

    async fn rename_passkey(
        &self,
        req: Request<pb::RenamePasskeyRequest>,
    ) -> Result<Response<pb::RenamePasskeyResponse>, Status> {
        let actor = browser(&req)?;
        let input = req.into_inner();
        let id = Uuid::parse_str(&input.id).map_err(|_| rejected())?;
        let label = name(&input.name)?;
        self.recheck(&actor, input.password, false).await?;
        if actor
            .change(&self.state.pool, Change::Rename(id, label))
            .await
            .map_err(|_| unavailable())?
            != Outcome::Saved
        {
            return Err(rejected());
        }
        Ok(Response::new(pb::RenamePasskeyResponse {}))
    }

    async fn remove_passkey(
        &self,
        req: Request<pb::RemovePasskeyRequest>,
    ) -> Result<Response<pb::RemovePasskeyResponse>, Status> {
        let actor = browser(&req)?;
        let input = req.into_inner();
        let id = Uuid::parse_str(&input.id).map_err(|_| rejected())?;
        self.recheck(&actor, input.password, false).await?;
        let signed_out = match actor
            .change(&self.state.pool, Change::Remove(id))
            .await
            .map_err(|_| unavailable())?
        {
            Outcome::Rejected => return Err(rejected()),
            Outcome::SignedOut => true,
            Outcome::Saved => false,
        };
        let mut response = Response::new(pb::RemovePasskeyResponse { signed_out });
        if signed_out {
            set_cookie(&mut response, auth::SESSION_COOKIE, "", 0, true);
            set_cookie(&mut response, auth::CSRF_COOKIE, "", 0, false);
        }
        Ok(response)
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
            set_cookie(&mut response, name, "", 0, http_only);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn disabling_passkeys_keeps_password_recovery(pool: wormation_db::PgPool) {
        let api = AuthApi::new(crate::webhooks::tests::state(&pool), false);
        assert!(api.rp().is_err());
        let email = "local@example.test";
        let password = "test password";
        let account = wormation_auth::create_user(&pool, "default", email, "Local", password)
            .await
            .unwrap();
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO passkeys(user_id,rp_id,credential_id,verifier,name)
             VALUES ($1,'example.test','fixture','{}','Old host') RETURNING id",
        )
        .bind(account.id)
        .fetch_one(&pool)
        .await
        .unwrap();
        let session = wormation_auth::local_login(&pool, email, password, true)
            .await
            .unwrap()
            .unwrap();
        let caller = session.identity.active().unwrap();
        let cookie = format!("{}={}", auth::SESSION_COOKIE, session.token);
        let mut list = Request::new(pb::ListPasskeysRequest {});
        list.extensions_mut().insert(caller.clone());
        list.metadata_mut()
            .insert("cookie", cookie.parse().unwrap());
        let result = api.list_passkeys(list).await.unwrap().into_inner();
        assert!(!result.can_register);
        assert_eq!(result.passkeys.len(), 1);
        let mut remove = Request::new(pb::RemovePasskeyRequest {
            id: id.to_string(),
            password: password.into(),
        });
        remove.extensions_mut().insert(caller);
        remove
            .metadata_mut()
            .insert("cookie", cookie.parse().unwrap());
        assert!(
            !api.remove_passkey(remove)
                .await
                .unwrap()
                .into_inner()
                .signed_out
        );
        assert!(
            wormation_auth::authenticate_cookie(&pool, &session.token, &session.csrf.unwrap())
                .await
                .unwrap()
                .is_some()
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM passkeys WHERE user_id=$1")
                .bind(account.id)
                .fetch_one(&pool)
                .await
                .unwrap(),
            0
        );
    }
}
