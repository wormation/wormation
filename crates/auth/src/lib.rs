//! Authentication for the Admin UI: local users with argon2id password
//! hashes and opaque bearer-token sessions stored in Postgres (only the
//! token's SHA-256 is persisted). OIDC will later be a second way to obtain a
//! [`Principal`].

pub mod api_tokens;
pub mod oidc;
pub mod passkeys;
mod rate_limit;
mod roles;

use std::time::Duration;

use argon2::Argon2;
use argon2::password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash};
use chrono::Utc;
use sha2::{Digest, Sha256};
use wormation_db::{DbError, PgPool, Uuid, sessions, users};

pub use api_tokens::{ApiToken, Scope};
pub use rate_limit::RateLimiter;
pub use roles::Role;

pub fn publish_scope() -> Scope {
    if std::env::var("WORMATION_PUBLISH_ADMIN_ONLY").as_deref() == Ok("true") {
        Scope::Admin
    } else {
        Scope::FlowsWrite
    }
}
use subtle::ConstantTimeEq;

/// Sessions live this long after their last use.
pub const SESSION_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
pub const MIN_PASSWORD_LEN: usize = 8;

/// The authenticated caller.
#[derive(Debug, Clone, PartialEq)]
pub struct Principal {
    pub user_id: Option<Uuid>,
    pub tenant_id: Uuid,
    pub email: String,
    pub display_name: String,
    pub api_token: Option<ApiToken>,
    pub role: Role,
    pub super_admin: bool,
}

impl Principal {
    pub fn environment_access(&self) -> wormation_db::environments::Access {
        use wormation_db::environments::Access;
        if self.allows(Scope::Admin) {
            Access::Admin
        } else if self.allows(Scope::EnvironmentVariablesWrite) {
            Access::Editor
        } else {
            Access::ReadOnly
        }
    }

    pub fn internal_table_authority(&self) -> wormation_db::internal_tables::Authority {
        use wormation_db::internal_tables::{Access, Authority};
        let access = if !self.allows(Scope::TablesRead) {
            Access::None
        } else if self.allows(Scope::TablesWrite) {
            Access::Write
        } else {
            Access::Read
        };
        Authority {
            access: access.with_kv(self.allows(Scope::KvRead), self.allows(Scope::KvWrite)),
            actor: self.user_id,
        }
    }

    pub fn allows(&self, scope: Scope) -> bool {
        self.role.allows(scope)
            && self
                .api_token
                .as_ref()
                .is_none_or(|token| token.scopes.contains(&scope))
    }

    pub fn search_kinds(&self) -> impl Iterator<Item = wormation_db::search::Kind> + '_ {
        use wormation_db::search::Kind;
        Kind::ALL.into_iter().filter(|kind| match kind {
            Kind::Flow | Kind::Folder | Kind::Package => self.allows(Scope::FlowsRead),
            Kind::PackageDraft => self.allows(Scope::FlowsWrite),
            Kind::Table => self.allows(Scope::TablesRead),
            Kind::Dashboard => self.allows(Scope::DashboardsRead),
            Kind::Credential => self.allows(Scope::CredentialsRead),
            Kind::Execution => self.allows(Scope::RunsRead) && self.allows(Scope::FlowsRead),
        })
    }

    pub fn session_user(&self) -> Option<Uuid> {
        self.user_id.filter(|_| self.api_token.is_none())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    #[error("no tenant is accessible for password sign-in")]
    NoAccessibleTenant,
    #[error(transparent)]
    Db(#[from] DbError),
    #[error("password hashing failed: {0}")]
    Hash(String),
    #[error("password must be at least {MIN_PASSWORD_LEN} characters")]
    WeakPassword,
    #[error("a user with this email already exists")]
    DuplicateEmail,
    #[error("invalid email address")]
    InvalidEmail,
    #[error("unknown tenant `{0}`")]
    UnknownTenant(String),
    #[error("unknown API token scope `{0}`")]
    InvalidScope(String),
    #[error("provide a token name, at least one scope, and an expiry in the future if specified")]
    InvalidApiToken,
    #[error("a signed-in user with these permissions must issue the token")]
    TokenPermission,
}

pub type Result<T> = std::result::Result<T, AuthError>;

pub fn hash_password(password: &str) -> Result<String> {
    Ok(Argon2::default()
        .hash_password(password.as_bytes())
        .map_err(|e| AuthError::Hash(e.to_string()))?
        .to_string())
}

/// Constant-time check of a password against a PHC hash string.
pub fn verify_password(hash: &str, password: &str) -> bool {
    PasswordHash::new(hash).is_ok_and(|parsed| {
        Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok()
    })
}

pub fn token_hash(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

pub fn new_token() -> String {
    hex::encode(rand::random::<[u8; 32]>())
}

fn session_expiry() -> chrono::DateTime<Utc> {
    Utc::now() + chrono::Duration::from_std(SESSION_TTL).expect("constant fits")
}

/// Hash compared against when the email is unknown, so a login takes the
/// same time whether or not the account exists.
fn dummy_hash() -> &'static str {
    static HASH: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    HASH.get_or_init(|| hash_password("wormation-timing-equalizer").expect("hashing works"))
}

/// Checks credentials and opens a session. Returns the bearer token, or
/// `None` for a wrong email or password (deliberately indistinguishable).
pub async fn login(
    pool: &PgPool,
    email: &str,
    password: &str,
) -> Result<Option<(String, Principal)>> {
    Ok(local_login(pool, email, password, false)
        .await?
        .and_then(|session| session.identity.active().map(|p| (session.token, p))))
}

#[derive(Debug, Clone)]
pub struct UnselectedSession {
    pub user_id: Uuid,
    pub email: String,
    pub display_name: String,
    pub super_admin: bool,
    pub password_login: bool,
}

pub enum AuthIdentity {
    Active(Principal),
    Unselected(UnselectedSession),
}

impl AuthIdentity {
    pub fn active(self) -> Option<Principal> {
        match self {
            Self::Active(p) => Some(p),
            Self::Unselected(_) => None,
        }
    }
}

pub struct LoginSession {
    pub token: String,
    pub csrf: Option<String>,
    pub identity: AuthIdentity,
}

async fn password_failure(pool: &PgPool, account: Option<&users::UserRow>, reason: &'static str) {
    use wormation_db::team::{AccessChannel, audit_password_failure};

    // Keep the public failure identical even when the audit store is unavailable.
    let channel = AccessChannel::current().as_str();
    match audit_password_failure(pool, account, reason).await {
        Ok(true) => {}
        Ok(false) => tracing::warn!(
            action = "auth.password_login_failed",
            channel,
            reason,
            "no unambiguous tenant"
        ),
        Err(error) => {
            tracing::error!(%error, channel, reason, "could not audit failed password sign-in")
        }
    }
}

pub async fn local_login(
    pool: &PgPool,
    email: &str,
    password: &str,
    browser: bool,
) -> Result<Option<LoginSession>> {
    let user = users::find_by_email(pool, email.trim()).await?;
    let hash = user
        .as_ref()
        .filter(|user| !user.password_hash.is_empty())
        .map_or_else(|| dummy_hash().to_owned(), |u| u.password_hash.clone());
    let password = password.to_owned();
    // Argon2 is deliberately slow; keep it off the async executor threads.
    let valid = tokio::task::spawn_blocking(move || verify_password(&hash, &password))
        .await
        .map_err(|e| AuthError::Hash(e.to_string()))?;
    let Some(user) = user
        .as_ref()
        .filter(|u| valid && !u.password_hash.is_empty())
    else {
        password_failure(pool, user.as_ref(), "invalid_credentials").await;
        return Ok(None);
    };
    if browser {
        return local_browser(pool, user.id, None).await;
    }
    let memberships = wormation_db::team::memberships(pool, user.id).await?;
    let mut accessible = memberships.iter().filter(|m| m.local_login);
    let first = accessible.next();
    let Some(membership) = accessible.find(|m| m.id == user.tenant_id).or(first) else {
        password_failure(pool, Some(user), "no_accessible_tenant").await;
        return Err(AuthError::NoAccessibleTenant);
    };
    let session = open_session(pool, user.id, membership.id, false, true).await?;
    if let Some(LoginSession {
        identity: AuthIdentity::Active(p),
        ..
    }) = &session
    {
        wormation_db::team::audit(
            pool,
            p.tenant_id,
            Some(user.id),
            "auth.password_login",
            Some(user.id),
            &serde_json::Value::Null,
        )
        .await?;
    }
    Ok(session)
}

async fn local_browser(
    pool: &PgPool,
    user: Uuid,
    key: Option<wormation_db::passkeys::VerifiedKey>,
) -> Result<Option<LoginSession>> {
    let token = new_token();
    let csrf = new_token();
    let hash = token_hash(&token);
    let is_passkey = key.is_some();
    let Some(row) =
        sessions::local_browser(pool, user, &hash, &token_hash(&csrf), session_expiry(), key)
            .await?
    else {
        return Ok(None);
    };
    if is_passkey && row.tenant_id.is_none() {
        tracing::info!(
            action = "auth.passkey_login",
            "passkey sign-in awaiting tenant selection"
        );
    }
    Ok(Some(LoginSession {
        token,
        csrf: Some(csrf),
        identity: identity(row),
    }))
}

pub async fn open_session(
    pool: &PgPool,
    user: Uuid,
    tenant: impl Into<Option<Uuid>>,
    browser: bool,
    password_login: bool,
) -> Result<Option<LoginSession>> {
    let token = new_token();
    let csrf = browser.then(new_token);
    let csrf_hash = csrf.as_deref().map(token_hash);
    let hash = token_hash(&token);
    sessions::create(
        pool,
        &hash,
        user,
        tenant,
        csrf_hash.as_deref(),
        password_login,
        session_expiry(),
    )
    .await?;
    Ok(sessions::touch(pool, &hash, session_expiry())
        .await?
        .map(|session| LoginSession {
            token,
            csrf,
            identity: identity(session),
        }))
}

fn identity(user: sessions::SessionUser) -> AuthIdentity {
    let (Some(tenant_id), Some(role)) = (user.tenant_id, user.role) else {
        return AuthIdentity::Unselected(UnselectedSession {
            user_id: user.user_id,
            email: user.email,
            display_name: user.display_name,
            super_admin: user.super_admin,
            password_login: user.password_login,
        });
    };
    AuthIdentity::Active(Principal {
        user_id: Some(user.user_id),
        tenant_id,
        email: user.email,
        display_name: user.display_name,
        api_token: None,
        role: role.parse().unwrap_or(Role::Viewer),
        super_admin: user.super_admin,
    })
}

pub async fn authenticate_cookie(
    pool: &PgPool,
    token: &str,
    csrf: &str,
) -> Result<Option<AuthIdentity>> {
    if token.len() != 64 || csrf.len() != 64 {
        return Ok(None);
    }
    let session = sessions::touch(pool, &token_hash(token), session_expiry()).await?;
    Ok(session
        .filter(|session| {
            session
                .csrf_hash
                .as_deref()
                .is_some_and(|expected| bool::from(expected.ct_eq(&token_hash(csrf))))
        })
        .map(identity))
}

/// Resolves a bearer token to its user and extends the session.
pub async fn authenticate(pool: &PgPool, token: &str) -> Result<Option<Principal>> {
    if api_tokens::has_api_token_prefix(token) {
        return api_tokens::authenticate(pool, token).await;
    }
    if token.len() != 64 {
        return Ok(None);
    }
    Ok(sessions::touch(pool, &token_hash(token), session_expiry())
        .await?
        .filter(|s| s.csrf_hash.is_none())
        .and_then(|s| identity(s).active()))
}

/// Recheck an already authenticated stream without extending idle sessions.
pub async fn recheck_stream(
    pool: &PgPool,
    hash: &[u8],
    original: &Principal,
) -> Result<Option<Principal>> {
    let current = if original.api_token.is_some() {
        api_tokens::authenticate_hash(pool, hash, None).await?
    } else {
        sessions::touch(pool, hash, Utc::now())
            .await?
            .and_then(|s| identity(s).active())
    };
    Ok(current.filter(|p| p.tenant_id == original.tenant_id && p.user_id == original.user_id))
}

pub async fn logout(pool: &PgPool, token: &str) -> Result<()> {
    sessions::delete(pool, &token_hash(token)).await?;
    Ok(())
}

/// Creates a local user in the tenant with the given slug.
pub async fn create_user(
    pool: &PgPool,
    tenant_slug: &str,
    email: &str,
    display_name: &str,
    password: &str,
) -> Result<users::UserRow> {
    let email = validate_local_user(email, password)?;
    let tenant = users::tenant_by_slug(pool, tenant_slug)
        .await?
        .ok_or_else(|| AuthError::UnknownTenant(tenant_slug.into()))?;
    let hash = hash_password(password)?;
    users::create(pool, tenant, email, display_name.trim(), &hash)
        .await
        .map_err(|e| {
            if e.is_unique_violation() {
                AuthError::DuplicateEmail
            } else {
                e.into()
            }
        })
}

fn validate_local_user<'a>(email: &'a str, password: &str) -> Result<&'a str> {
    let email = email.trim();
    if !email.contains('@') || email.len() < 3 {
        return Err(AuthError::InvalidEmail);
    }
    if password.chars().count() < MIN_PASSWORD_LEN {
        return Err(AuthError::WeakPassword);
    }
    Ok(email)
}

pub async fn setup_first_admin(pool: &PgPool, email: &str, password: &str) -> Result<bool> {
    let email = validate_local_user(email, password)?;
    let hash = hash_password(password)?;
    Ok(users::create_first_from_browser(pool, email, &hash).await?)
}

/// Creates the first user in the default tenant if there are no users yet.
/// Returns whether a user was created.
pub async fn bootstrap_admin(pool: &PgPool, email: &str, password: &str) -> Result<bool> {
    if users::count(pool).await? > 0 {
        return Ok(false);
    }
    let email = validate_local_user(email, password)?;
    let tenant = users::tenant_by_slug(pool, "default")
        .await?
        .ok_or_else(|| AuthError::UnknownTenant("default".into()))?;
    Ok(users::create_first(pool, tenant, email, &hash_password(password)?).await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_and_verifies() {
        let hash = hash_password("correct horse").unwrap();
        assert!(hash.starts_with("$argon2id$"));
        assert!(verify_password(&hash, "correct horse"));
        assert!(!verify_password(&hash, "wrong"));
        assert!(!verify_password("not a hash", "x"));
    }

    #[test]
    fn tokens_are_random_and_hashed() {
        let (a, b) = (new_token(), new_token());
        assert_ne!(a, b);
        assert_eq!(a.len(), 64);
        assert_eq!(token_hash(&a).len(), 32);
    }

    /// Needs Postgres: `just test-db`.
    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn concurrent_bootstrap_creates_one_user(pool: PgPool) {
        let (first, second) = tokio::join!(
            bootstrap_admin(&pool, "first@example.com", "s3cret-pass"),
            bootstrap_admin(&pool, "other@example.com", "s3cret-pass"),
        );
        assert_ne!(first.unwrap(), second.unwrap());
        assert_eq!(users::count(&pool).await.unwrap(), 1);
    }

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn browser_selection_follows_membership_and_sign_in_policy(pool: PgPool) {
        use wormation_db::{DEFAULT_TENANT_ID as home, team};
        let email = "member@example.test";
        let password = "s3cret-pass";
        let owner = users::create(&pool, home, "owner@example.test", "", "unused")
            .await
            .unwrap()
            .id;
        let member = users::create(&pool, home, email, "", &hash_password(password).unwrap())
            .await
            .unwrap()
            .id;
        let browser = || local_login(&pool, email, password, true);
        assert!(matches!(
            browser().await.unwrap().unwrap().identity,
            AuthIdentity::Active(_)
        ));
        let other = team::create_tenant(&pool, owner, "another", "Another")
            .await
            .unwrap()
            .unwrap();
        sqlx::query("INSERT INTO memberships (tenant_id,user_id,role) VALUES ($1,$2,'admin')")
            .bind(other)
            .bind(member)
            .execute(&pool)
            .await
            .unwrap();
        let session = browser().await.unwrap().unwrap();
        assert!(matches!(session.identity, AuthIdentity::Unselected(_)));
        let hash = token_hash(&session.token);
        let cookie =
            || authenticate_cookie(&pool, &session.token, session.csrf.as_deref().unwrap());
        assert_eq!(
            login(&pool, email, password)
                .await
                .unwrap()
                .unwrap()
                .1
                .tenant_id,
            home
        );
        assert!(
            !sessions::switch(&pool, &hash, member, Uuid::new_v4())
                .await
                .unwrap()
        );
        assert!(matches!(
            cookie().await.unwrap(),
            Some(AuthIdentity::Unselected(_))
        ));
        assert!(sessions::switch(&pool, &hash, member, other).await.unwrap());
        assert!(
            matches!(cookie().await.unwrap(),Some(AuthIdentity::Active(p)) if p.role == Role::Admin)
        );
        assert!(
            team::update_member(&pool, other, owner, member, None)
                .await
                .unwrap()
        );
        assert!(!sessions::switch(&pool, &hash, member, other).await.unwrap());
        assert!(matches!(
            cookie().await.unwrap(),
            Some(AuthIdentity::Unselected(_))
        ));
        assert!(matches!(
            browser().await.unwrap().unwrap().identity,
            AuthIdentity::Active(_)
        ));
        assert!(sessions::switch(&pool, &hash, member, home).await.unwrap());
        sqlx::query("UPDATE tenants SET local_login=false WHERE id=$1")
            .bind(home)
            .execute(&pool)
            .await
            .unwrap();
        assert!(matches!(
            cookie().await.unwrap(),
            Some(AuthIdentity::Unselected(_))
        ));
        assert!(!sessions::switch(&pool, &hash, member, home).await.unwrap());
        assert!(matches!(
            browser().await.unwrap().unwrap().identity,
            AuthIdentity::Unselected(_)
        ));
        assert!(matches!(
            login(&pool, email, password).await,
            Err(AuthError::NoAccessibleTenant)
        ));
        assert!(
            team::update_member(&pool, home, owner, member, None)
                .await
                .unwrap()
        );
        assert!(team::memberships(&pool, member).await.unwrap().is_empty());
        assert!(matches!(
            browser().await.unwrap().unwrap().identity,
            AuthIdentity::Unselected(_)
        ));
    }

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn login_session_lifecycle(pool: PgPool) {
        assert!(
            bootstrap_admin(&pool, "admin@example.com", "s3cret-pass")
                .await
                .unwrap()
        );
        assert!(
            !bootstrap_admin(&pool, "other@example.com", "s3cret-pass")
                .await
                .unwrap()
        );
        assert!(matches!(
            create_user(&pool, "default", "ADMIN@example.com", "", "s3cret-pass").await,
            Err(AuthError::DuplicateEmail)
        ));

        assert!(
            login(&pool, "admin@example.com", "nope")
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            login(&pool, "ghost@example.com", "s3cret-pass")
                .await
                .unwrap()
                .is_none()
        );
        let (token, principal) = login(&pool, "Admin@Example.com", "s3cret-pass")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(principal.tenant_id, wormation_db::DEFAULT_TENANT_ID);
        let audit = wormation_db::team::audit_page(&pool, principal.tenant_id, 0, 10)
            .await
            .unwrap();
        assert_eq!(audit.len(), 3);
        assert_eq!(audit[0].action, "auth.password_login");
        assert_eq!(audit[1].target_id, None);
        assert_eq!(audit[2].target_id, principal.user_id);
        for event in &audit[1..] {
            assert_eq!(event.action, "auth.password_login_failed");
            assert_eq!(event.actor_id, None);
            assert_eq!(
                event.details.0,
                serde_json::json!({"reason": "invalid_credentials"})
            );
        }

        assert_eq!(authenticate(&pool, &token).await.unwrap(), Some(principal));
        logout(&pool, &token).await.unwrap();
        assert_eq!(authenticate(&pool, &token).await.unwrap(), None);
    }
}
