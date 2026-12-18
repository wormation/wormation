use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{Postgres, Transaction, types::Json};

use crate::{PgPool, Result, Uuid};

mod profile;
pub use profile::*;

#[derive(sqlx::FromRow)]
pub struct Metadata {
    pub description: String,
    pub tags: Vec<String>,
    pub icon: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub logo_version: String,
}

macro_rules! tenant_fields {
    () => {
        "t.id, t.slug, t.name, m.role, t.local_login, t.timezone, t.description, t.tags, t.icon,
         t.created_at, t.updated_at, COALESCE(left(encode(l.sha256, 'hex'), 16), '') AS logo_version"
    };
}

#[derive(sqlx::FromRow)]
pub struct Membership {
    pub id: Uuid,
    pub slug: String,
    pub name: String,
    pub role: String,
    pub local_login: bool,
    pub timezone: String,
    #[sqlx(flatten)]
    pub metadata: Metadata,
}

pub async fn memberships(pool: &PgPool, user: Uuid) -> Result<Vec<Membership>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        tenant_fields!(),
        " FROM memberships m JOIN tenants t ON t.id = m.tenant_id
         LEFT JOIN tenant_logos l ON l.tenant_id = t.id
         WHERE m.user_id = $1 ORDER BY t.name, t.id"
    ))
    .bind(user)
    .fetch_all(pool)
    .await?)
}

#[derive(sqlx::FromRow)]
pub struct InstallationTenant {
    pub id: Uuid,
    pub slug: String,
    pub name: String,
    pub role: Option<String>,
    pub can_switch: bool,
    #[sqlx(flatten)]
    pub metadata: Metadata,
}

pub async fn installation_tenants(
    pool: &PgPool,
    session_hash: &[u8],
) -> Result<Vec<InstallationTenant>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        tenant_fields!(),
        ",
                (m.role IS NOT NULL AND (t.local_login OR NOT s.password_login)) AS can_switch
         FROM sessions s JOIN users u ON u.id = s.user_id AND u.super_admin
         CROSS JOIN tenants t
         LEFT JOIN tenant_logos l ON l.tenant_id = t.id
         LEFT JOIN memberships m ON m.tenant_id = t.id AND m.user_id = s.user_id
         WHERE s.token_hash = $1 AND s.expires_at > now()
         ORDER BY lower(t.name), t.slug"
    ))
    .bind(session_hash)
    .fetch_all(pool)
    .await?)
}

#[derive(sqlx::FromRow)]
pub struct Member {
    pub id: Uuid,
    pub email: String,
    pub display_name: String,
    pub role: String,
}

pub async fn members(pool: &PgPool, tenant: Uuid) -> Result<Vec<Member>> {
    Ok(sqlx::query_as(
        "SELECT u.id, u.email, u.display_name, m.role
         FROM memberships m JOIN users u ON u.id = m.user_id
         WHERE m.tenant_id = $1 ORDER BY lower(u.email), u.id",
    )
    .bind(tenant)
    .fetch_all(pool)
    .await?)
}

pub async fn create_tenant(
    pool: &PgPool,
    owner: Uuid,
    slug: &str,
    name: &str,
) -> Result<Option<Uuid>> {
    create_with_profile(
        pool,
        owner,
        slug,
        &Profile {
            timezone: None,
            name: name.into(),
            description: String::new(),
            tags: vec![],
            icon: None,
        },
    )
    .await
}

pub async fn create_with_profile(
    pool: &PgPool,
    owner: Uuid,
    slug: &str,
    profile: &Profile,
) -> Result<Option<Uuid>> {
    let mut tx = pool.begin().await?;
    let tenant: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO tenants (slug, name, description, tags, icon)
         SELECT $2, $3, $4, $5, $6 FROM users WHERE id = $1 AND super_admin
         ON CONFLICT (slug) DO NOTHING RETURNING id",
    )
    .bind(owner)
    .bind(slug)
    .bind(&profile.name)
    .bind(&profile.description)
    .bind(&profile.tags)
    .bind(profile.icon.as_ref().and_then(|icon| icon.as_deref()))
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(tenant) = tenant {
        sqlx::query("INSERT INTO memberships (tenant_id, user_id, role) VALUES ($1, $2, 'owner')")
            .bind(tenant)
            .bind(owner)
            .execute(&mut *tx)
            .await?;
        audit(
            &mut *tx,
            tenant,
            Some(owner),
            "tenant.create",
            Some(tenant),
            &Value::Null,
        )
        .await?;
    }
    tx.commit().await?;
    Ok(tenant)
}

async fn lock_roles(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    actor: Uuid,
) -> Result<Option<String>> {
    sqlx::query("SELECT id FROM tenants WHERE id = $1 FOR NO KEY UPDATE")
        .bind(tenant)
        .fetch_optional(&mut **tx)
        .await?;
    Ok(
        sqlx::query_scalar("SELECT role FROM memberships WHERE tenant_id = $1 AND user_id = $2")
            .bind(tenant)
            .bind(actor)
            .fetch_optional(&mut **tx)
            .await?,
    )
}

pub async fn update_member(
    pool: &PgPool,
    tenant: Uuid,
    actor: Uuid,
    user: Uuid,
    role: Option<&str>,
) -> Result<bool> {
    let mut tx = pool.begin().await?;
    let actor_role = lock_roles(&mut tx, tenant, actor).await?;
    let current: Option<String> =
        sqlx::query_scalar("SELECT role FROM memberships WHERE tenant_id = $1 AND user_id = $2")
            .bind(tenant)
            .bind(user)
            .fetch_optional(&mut *tx)
            .await?;
    let Some(current) = current else {
        return Ok(false);
    };
    match (actor_role.as_deref(), current.as_str(), role) {
        (Some("owner"), "owner", Some("owner")) => {}
        (Some("owner"), "owner", _) => {
            let owners: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM memberships WHERE tenant_id = $1 AND role = 'owner'",
            )
            .bind(tenant)
            .fetch_one(&mut *tx)
            .await?;
            if owners <= 1 {
                return Ok(false);
            }
        }
        (Some("owner"), _, _) => {}
        (Some("admin"), "owner" | "admin", _) | (Some("admin"), _, Some("owner" | "admin")) => {
            return Ok(false);
        }
        (Some("admin"), _, _) => {}
        _ => return Ok(false),
    }
    if let Some(role) = role {
        sqlx::query("UPDATE memberships SET role = $3 WHERE tenant_id = $1 AND user_id = $2")
            .bind(tenant)
            .bind(user)
            .bind(role)
            .execute(&mut *tx)
            .await?;
    } else {
        sqlx::query("DELETE FROM memberships WHERE tenant_id = $1 AND user_id = $2")
            .bind(tenant)
            .bind(user)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "DELETE FROM sessions WHERE tenant_id = $1 AND user_id = $2 AND csrf_hash IS NULL",
        )
        .bind(tenant)
        .bind(user)
        .execute(&mut *tx)
        .await?;
        sqlx::query("UPDATE sessions SET tenant_id = NULL WHERE tenant_id = $1 AND user_id = $2 AND csrf_hash IS NOT NULL")
            .bind(tenant)
            .bind(user)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM api_tokens WHERE tenant_id = $1 AND user_id = $2")
            .bind(tenant)
            .bind(user)
            .execute(&mut *tx)
            .await?;
    }
    audit(
        &mut *tx,
        tenant,
        Some(actor),
        "membership.change",
        Some(user),
        &serde_json::json!({"role":role}),
    )
    .await?;
    tx.commit().await?;
    Ok(true)
}

pub async fn set_local_login(
    pool: &PgPool,
    tenant: Uuid,
    actor: Uuid,
    enabled: bool,
    proof: Option<(&str, &str, &[u8])>,
) -> Result<bool> {
    let mut tx = pool.begin().await?;
    let live: Option<Uuid> =
        sqlx::query_scalar("SELECT live_revision FROM oidc_settings WHERE singleton FOR UPDATE")
            .fetch_one(&mut *tx)
            .await?;
    if lock_roles(&mut tx, tenant, actor).await?.as_deref() != Some("owner") {
        return Ok(false);
    }
    if !enabled {
        let Some((issuer, revision, hash)) = proof else {
            return Ok(false);
        };
        if !crate::oidc::revision_matches(live, revision) {
            return Ok(false);
        }
        let verified: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM sessions s JOIN oidc_identities i ON i.user_id = s.user_id
             WHERE s.token_hash = $1 AND s.user_id = $2
             AND s.tenant_id = $3 AND s.oidc_tenant = $3 AND NOT s.password_login
             AND s.oidc_revision = $4 AND i.issuer = $5
             AND s.oidc_verified_at > now() - interval '10 minutes'
             AND s.expires_at>now())",
        )
        .bind(hash)
        .bind(actor)
        .bind(tenant)
        .bind(revision)
        .bind(issuer)
        .fetch_one(&mut *tx)
        .await?;
        if !verified {
            return Ok(false);
        }
    }
    sqlx::query("UPDATE tenants SET local_login = $2, updated_at = now() WHERE id = $1")
        .bind(tenant)
        .bind(enabled)
        .execute(&mut *tx)
        .await?;
    if !enabled {
        sqlx::query("UPDATE sessions SET tenant_id = NULL WHERE tenant_id = $1 AND password_login AND csrf_hash IS NOT NULL")
            .bind(tenant).execute(&mut *tx).await?;
    }
    audit(
        &mut *tx,
        tenant,
        Some(actor),
        "tenant.local_login",
        Some(tenant),
        &serde_json::json!({"enabled":enabled}),
    )
    .await?;
    tx.commit().await?;
    Ok(true)
}

/// Describes the entry point, never an authorization decision. Scope the future
/// that performs the work: spawned tasks do not inherit Tokio task locals.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccessChannel {
    AdminUi,
    Api,
    Cli,
    Mcp,
    Worker,
    System,
}

tokio::task_local! {
    static ACCESS_CHANNEL: AccessChannel;
}

impl AccessChannel {
    pub async fn scope<F: Future>(self, work: F) -> F::Output {
        ACCESS_CHANNEL.scope(self, work).await
    }

    pub fn current() -> Self {
        ACCESS_CHANNEL
            .try_with(|channel| *channel)
            .unwrap_or(Self::System)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::AdminUi => "admin_ui",
            Self::Api => "api",
            Self::Cli => "cli",
            Self::Mcp => "mcp",
            Self::Worker => "worker",
            Self::System => "system",
        }
    }
}

#[derive(sqlx::FromRow)]
pub struct AuditEvent {
    pub id: Uuid,
    pub access_channel: String,
    pub actor_id: Option<Uuid>,
    pub action: String,
    pub target_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub details: Json<Value>,
}

pub async fn audit<'e>(
    db: impl sqlx::PgExecutor<'e>,
    tenant: Uuid,
    actor: Option<Uuid>,
    action: &str,
    target: Option<Uuid>,
    details: &Value,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO audit_events (tenant_id, actor_id, action, target_id, details, access_channel)
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(tenant)
    .bind(actor)
    .bind(action)
    .bind(target)
    .bind(Json(details))
    .bind(AccessChannel::current().as_str())
    .execute(db)
    .await?;
    Ok(())
}

/// Password checks precede tenant selection. Prefer a current home membership,
/// otherwise only a single unambiguous membership. An unknown account can
/// only be attributed on a single-tenant installation, without a target.
pub async fn audit_password_failure(
    pool: &PgPool,
    account: Option<&crate::users::UserRow>,
    reason: &'static str,
) -> Result<bool> {
    let result = sqlx::query(
        "WITH candidates AS (
             SELECT tenant_id FROM memberships WHERE user_id = $1
             ORDER BY (tenant_id = $2) DESC LIMIT 2
         ), destination AS (
             SELECT tenant_id FROM candidates
             WHERE tenant_id = $2 OR (SELECT count(*) FROM candidates) = 1
             UNION ALL
             SELECT id FROM tenants WHERE $1 IS NULL AND NOT EXISTS (SELECT FROM tenants OFFSET 1)
         )
         INSERT INTO audit_events (tenant_id, action, target_id, details, access_channel)
         SELECT tenant_id, 'auth.password_login_failed', $1, jsonb_build_object('reason', $3::text), $4
         FROM destination",
    )
    .bind(account.map(|u| u.id))
    .bind(account.map(|u| u.tenant_id))
    .bind(reason)
    .bind(AccessChannel::current().as_str())
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

pub async fn audit_page(
    pool: &PgPool,
    tenant: Uuid,
    offset: i64,
    limit: i64,
) -> Result<Vec<AuditEvent>> {
    Ok(sqlx::query_as(
        "SELECT id, actor_id, action, target_id, created_at, details, access_channel
         FROM audit_events WHERE tenant_id = $1 ORDER BY created_at DESC, id DESC
         LIMIT $2 OFFSET $3",
    )
    .bind(tenant)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?)
}

pub async fn invite(
    pool: &PgPool,
    tenant: Uuid,
    actor: Uuid,
    email: &str,
    role: &str,
    token: &[u8],
) -> Result<bool> {
    let mut tx = pool.begin().await?;
    let actor_role = lock_roles(&mut tx, tenant, actor).await?;
    if !matches!(actor_role.as_deref(), Some("owner" | "admin"))
        || role == "admin" && actor_role.as_deref() != Some("owner")
    {
        return Ok(false);
    }
    sqlx::query("DELETE FROM invitations WHERE tenant_id = $1 AND (expires_at <= now() OR lower(email) = lower($2))")
        .bind(tenant).bind(email).execute(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO invitations (token_hash, tenant_id, email, role, created_by, expires_at)
         VALUES ($1, $2, $3, $4, $5, now() + interval '7 days')",
    )
    .bind(token)
    .bind(tenant)
    .bind(email)
    .bind(role)
    .bind(actor)
    .execute(&mut *tx)
    .await?;
    audit(
        &mut *tx,
        tenant,
        Some(actor),
        "membership.invite",
        None,
        &serde_json::json!({"email":email,"role":role}),
    )
    .await?;
    tx.commit().await?;
    Ok(true)
}

pub async fn invitation_exists(pool: &PgPool, token: &[u8]) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM invitations WHERE token_hash = $1 AND expires_at > now())",
    )
    .bind(token)
    .fetch_one(pool)
    .await?)
}

pub enum Invitee<'a> {
    Existing(Uuid, &'a [u8]),
    New {
        display: &'a str,
        password_hash: &'a str,
    },
}

pub async fn accept(
    pool: &PgPool,
    token: &[u8],
    invitee: Invitee<'_>,
) -> Result<Option<(Uuid, Uuid)>> {
    let mut tx = pool.begin().await?;
    let invite: Option<(Uuid, String, String)> = sqlx::query_as(
        "DELETE FROM invitations WHERE token_hash = $1 AND expires_at > now()
         RETURNING tenant_id, email, role",
    )
    .bind(token)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((tenant, email, role)) = invite else {
        return Ok(None);
    };
    let local: bool = sqlx::query_scalar("SELECT local_login FROM tenants WHERE id=$1 FOR SHARE")
        .bind(tenant)
        .fetch_one(&mut *tx)
        .await?;
    if !local && matches!(invitee, Invitee::New { .. }) {
        return Ok(None);
    }
    let user: Option<Uuid> = match invitee {
        Invitee::Existing(id, session) => {
            sqlx::query_scalar(
                "SELECT u.id FROM users u JOIN sessions s ON s.user_id = u.id
                 WHERE u.id = $1 AND lower(u.email) = lower($2)
                 AND s.token_hash = $3
                 AND s.expires_at>now() AND ($4 OR NOT s.password_login)",
            )
            .bind(id)
            .bind(&email)
            .bind(session)
            .bind(local)
            .fetch_optional(&mut *tx)
            .await?
        }
        Invitee::New {
            display,
            password_hash,
        } => {
            sqlx::query_scalar(
                "INSERT INTO users (tenant_id, email, display_name, password_hash)
                 SELECT id, $2, $3, $4 FROM tenants WHERE id = $1 AND local_login
                 ON CONFLICT DO NOTHING RETURNING id",
            )
            .bind(tenant)
            .bind(&email)
            .bind(display)
            .bind(password_hash)
            .fetch_optional(&mut *tx)
            .await?
        }
    };
    let Some(user) = user else {
        return Ok(None);
    };
    sqlx::query(
        "INSERT INTO memberships (tenant_id, user_id, role) VALUES ($1, $2, $3)
         ON CONFLICT (tenant_id, user_id) DO NOTHING",
    )
    .bind(tenant)
    .bind(user)
    .bind(role)
    .execute(&mut *tx)
    .await?;
    audit(
        &mut *tx,
        tenant,
        Some(user),
        "membership.accept",
        Some(user),
        &Value::Null,
    )
    .await?;
    tx.commit().await?;
    Ok(Some((tenant, user)))
}
