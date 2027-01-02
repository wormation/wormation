//! Login sessions keyed by the SHA-256 of an opaque bearer token.

use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::{PgPool, Result};

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct SessionUser {
    pub user_id: Uuid,
    pub tenant_id: Option<Uuid>,
    pub email: String,
    pub display_name: String,
    pub expires_at: DateTime<Utc>,
    pub role: Option<String>,
    pub password_login: bool,
    pub super_admin: bool,
    pub csrf_hash: Option<Vec<u8>>,
}

pub async fn create(
    pool: &PgPool,
    token_hash: &[u8],
    user_id: Uuid,
    tenant_id: impl Into<Option<Uuid>>,
    browser: Option<&[u8]>,
    password_login: bool,
    expires_at: DateTime<Utc>,
) -> Result<()> {
    sqlx::query("INSERT INTO sessions (token_hash, user_id, tenant_id, csrf_hash, expires_at, password_login) VALUES ($1, $2, $3, $4, $5, $6)")
        .bind(token_hash)
        .bind(user_id)
        .bind(tenant_id.into())
        .bind(browser)
        .bind(expires_at)
        .bind(password_login)
        .execute(pool)
        .await?;
    Ok(())
}

/// Both local browser methods use the same tenant selection and SSO policy.
/// A conditional UPDATE locks the key and rejects stale verification results.
pub async fn local_browser(
    pool: &PgPool,
    user: Uuid,
    hash: &[u8],
    csrf: &[u8],
    expires: DateTime<Utc>,
    key: Option<crate::passkeys::VerifiedKey>,
) -> Result<Option<SessionUser>> {
    let mut tx = pool.begin().await?;
    let (key_id, action) = if let Some(key) = key {
        let changed = sqlx::query(
            "UPDATE passkeys SET last_used_at=now(),verifier=$4,revision=revision+1
             WHERE id=$1 AND user_id=$2 AND revision=$3",
        )
        .bind(key.id)
        .bind(user)
        .bind(key.revision)
        .bind(key.verifier)
        .execute(&mut *tx)
        .await?;
        if changed.rows_affected() != 1 {
            return Ok(None);
        }
        (Some(key.id), "auth.passkey_login")
    } else {
        (None, "auth.password_login")
    };
    let tenants = sqlx::query_scalar::<_, Uuid>(
        "SELECT t.id FROM memberships m JOIN tenants t ON t.id=m.tenant_id
         WHERE m.user_id=$1 AND t.local_login LIMIT 2 FOR SHARE OF t,m",
    )
    .bind(user)
    .fetch_all(&mut *tx)
    .await?;
    let tenant = match tenants.as_slice() {
        [only] => Some(*only),
        _ => None,
    };
    // Resolve the identity in this transaction too: no fallible lookup after commit.
    let session = sqlx::query_as::<_, SessionUser>(
        "WITH s AS (
           INSERT INTO sessions(token_hash,user_id,tenant_id,csrf_hash,expires_at,password_login,passkey_id)
           SELECT $1,id,$3,$4,$5,true,$6 FROM users WHERE id=$2 AND password_hash<>''
           RETURNING user_id,tenant_id,csrf_hash,expires_at,password_login
         )
         SELECT s.*,u.email,u.display_name,u.super_admin,m.role
         FROM s JOIN users u ON u.id=s.user_id
         LEFT JOIN memberships m ON m.tenant_id=s.tenant_id AND m.user_id=s.user_id",
    )
    .bind(hash)
    .bind(user)
    .bind(tenant)
    .bind(csrf)
    .bind(expires)
    .bind(key_id)
    .fetch_optional(&mut *tx)
    .await?;
    if session.is_none() {
        return Ok(None);
    }
    if let Some(tenant) = tenant {
        crate::team::audit(
            &mut *tx,
            tenant,
            Some(user),
            action,
            Some(user),
            &serde_json::Value::Null,
        )
        .await?;
    }
    tx.commit().await?;
    Ok(session)
}

/// Resolves a live session and slides its expiry to `extend_to` (only
/// written when it moves by more than a minute, to limit writes).
pub async fn touch(
    pool: &PgPool,
    token_hash: &[u8],
    extend_to: DateTime<Utc>,
) -> Result<Option<SessionUser>> {
    let mut session: Option<SessionUser> = sqlx::query_as(
        "WITH s AS (
             UPDATE sessions SET last_seen_at = now(), expires_at = $2
             WHERE token_hash = $1 AND expires_at > now()
               AND expires_at < $2 - interval '1 minute'
              RETURNING user_id, tenant_id, csrf_hash, expires_at, password_login
         ), live AS (
              SELECT user_id, tenant_id, csrf_hash, expires_at, password_login FROM s
             UNION ALL
              SELECT user_id, tenant_id, csrf_hash, expires_at, password_login FROM sessions
             WHERE token_hash = $1 AND expires_at > now() AND NOT EXISTS (SELECT 1 FROM s)
         )
          SELECT u.id AS user_id, live.tenant_id, u.email, u.display_name, live.expires_at,
                 m.role, u.super_admin, live.csrf_hash, live.password_login
          FROM live JOIN users u ON u.id = live.user_id
          LEFT JOIN tenants t ON t.id = live.tenant_id
          LEFT JOIN memberships m ON m.tenant_id = live.tenant_id AND m.user_id = live.user_id
            AND (NOT live.password_login OR t.local_login)",
    )
    .bind(token_hash)
    .bind(extend_to)
    .fetch_optional(pool)
    .await?;
    if let Some(user) = &mut session
        && user.role.is_none()
    {
        if user.csrf_hash.is_none() {
            return Ok(None);
        }
        if let Some(stale) = user.tenant_id.take() {
            // A concurrent switch to a different tenant must win.
            sqlx::query(
                "UPDATE sessions SET tenant_id = NULL WHERE token_hash = $1 AND tenant_id = $2",
            )
            .bind(token_hash)
            .bind(stale)
            .execute(pool)
            .await?;
        }
    }
    Ok(session)
}

pub async fn password_login(pool: &PgPool, hash: &[u8], user: Uuid) -> Result<bool> {
    Ok(sqlx::query_scalar("SELECT password_login FROM sessions WHERE token_hash = $1 AND user_id = $2 AND expires_at > now()")
        .bind(hash).bind(user).fetch_one(pool).await?)
}

pub async fn switch(pool: &PgPool, hash: &[u8], user: Uuid, tenant: Uuid) -> Result<bool> {
    let mut tx = pool.begin().await?;
    let initial: Option<bool> = sqlx::query_scalar(
        "WITH prior AS (SELECT token_hash, tenant_id IS NULL AS initial FROM sessions
            WHERE token_hash = $1 AND user_id = $2 AND expires_at > now() FOR UPDATE)
         UPDATE sessions s SET tenant_id = $3 FROM prior WHERE s.token_hash = prior.token_hash
         AND EXISTS (SELECT 1 FROM memberships m JOIN tenants t ON t.id = m.tenant_id
           WHERE m.user_id = $2 AND m.tenant_id = $3 AND (t.local_login OR NOT s.password_login))
         RETURNING prior.initial",
    )
    .bind(hash)
    .bind(user)
    .bind(tenant)
    .fetch_optional(&mut *tx)
    .await?;
    if initial.is_some() {
        // A prompt from the previous tenant must stay invalid after switching back.
        sqlx::query(
            "DELETE FROM passkey_attempts WHERE user_id=$1 AND binding=$2 AND tenant_id<>$3",
        )
        .bind(user)
        .bind(hash)
        .bind(tenant)
        .execute(&mut *tx)
        .await?;
    }
    if initial == Some(true) {
        crate::team::audit(
            &mut *tx,
            tenant,
            Some(user),
            "auth.tenant_select",
            Some(user),
            &serde_json::Value::Null,
        )
        .await?;
    }
    tx.commit().await?;
    Ok(initial.is_some())
}

pub async fn delete(pool: &PgPool, token_hash: &[u8]) -> Result<()> {
    sqlx::query("DELETE FROM sessions WHERE token_hash = $1")
        .bind(token_hash)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn delete_expired(pool: &PgPool) -> Result<u64> {
    Ok(
        sqlx::query("DELETE FROM sessions WHERE expires_at <= now()")
            .execute(pool)
            .await?
            .rows_affected(),
    )
}
