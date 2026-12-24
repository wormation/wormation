use chrono::{DateTime, Utc};

use crate::{PgPool, Result, Uuid};

#[derive(Debug, sqlx::FromRow)]
pub struct Metadata {
    pub id: Uuid,
    pub name: String,
    pub user_id: Option<Uuid>,
    pub scopes: Vec<String>,
    pub expires_at: Option<DateTime<Utc>>,
    pub last_used_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

macro_rules! columns {
    () => {
        "id, name, user_id, scopes, expires_at, last_used_at, created_at"
    };
}

pub struct Issue<'a> {
    pub tenant: Uuid,
    pub user: Option<Uuid>,
    pub name: &'a str,
    pub token_hash: &'a [u8],
    pub scopes: &'a [String],
    pub expires_at: Option<DateTime<Utc>>,
}

pub async fn issue(pool: &PgPool, token: Issue<'_>) -> Result<Option<Metadata>> {
    Ok(sqlx::query_as(concat!(
        "INSERT INTO api_tokens (tenant_id, user_id, name, token_hash, scopes, expires_at)
         SELECT $1, $2, $3, $4, $5, $6
         WHERE $2::uuid IS NULL OR EXISTS (SELECT 1 FROM memberships WHERE tenant_id = $1 AND user_id = $2)
         RETURNING ",
        columns!()
    ))
    .bind(token.tenant)
    .bind(token.user)
    .bind(token.name)
    .bind(token.token_hash)
    .bind(token.scopes)
    .bind(token.expires_at)
    .fetch_optional(pool)
    .await?)
}

pub async fn list(pool: &PgPool, tenant: Uuid, user: Uuid, service: bool) -> Result<Vec<Metadata>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM api_tokens WHERE tenant_id = $1 AND resource IS NULL
         AND (user_id = $2 OR (user_id IS NULL AND $3)) ORDER BY created_at DESC, id",
    ))
    .bind(tenant)
    .bind(user)
    .bind(service)
    .fetch_all(pool)
    .await?)
}

pub async fn revoke(
    pool: &PgPool,
    tenant: Uuid,
    user: Uuid,
    service: bool,
    id: Uuid,
) -> Result<bool> {
    let result = sqlx::query(
        "DELETE FROM api_tokens WHERE tenant_id = $1 AND id = $4
         AND (user_id = $2 OR (user_id IS NULL AND $3))",
    )
    .bind(tenant)
    .bind(user)
    .bind(service)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() != 0)
}

#[derive(sqlx::FromRow)]
pub struct Authenticated {
    pub mcp_tools: Option<Vec<String>>,
    pub tenant_name: String,
    pub id: Uuid,
    pub tenant_id: Uuid,
    pub user_id: Option<Uuid>,
    pub scopes: Vec<String>,
    pub display_name: String,
    pub email: String,
    pub role: String,
}

pub async fn authenticate(
    pool: &PgPool,
    hash: &[u8],
    resource: Option<&str>,
) -> Result<Option<Authenticated>> {
    Ok(sqlx::query_as(
        "WITH identified AS (
             SELECT t.id, t.tenant_id, t.user_id, t.scopes, t.mcp_tools, tenant.name AS tenant_name,
                     coalesce(u.display_name, t.name) AS display_name, coalesce(u.email, '') AS email,
                     coalesce(m.role, 'owner') AS role
              FROM api_tokens t JOIN tenants tenant ON tenant.id=t.tenant_id
              LEFT JOIN users u ON u.id = t.user_id
              LEFT JOIN memberships m ON m.tenant_id = t.tenant_id AND m.user_id = t.user_id
              WHERE t.token_hash = $1 AND (t.expires_at IS NULL OR t.expires_at > now())
                AND (t.resource IS NULL OR t.resource = $2)
                AND (t.resource IS NULL OR t.mcp_tools IS NOT NULL
                     OR NOT (t.scopes && ARRAY['admin','flows:purge']::text[]))
                AND (t.user_id IS NULL OR m.user_id IS NOT NULL)
         ), touched AS (
             UPDATE api_tokens t SET last_used_at = now() FROM identified i
             WHERE t.id = i.id AND t.tenant_id = i.tenant_id
               AND (t.last_used_at IS NULL OR t.last_used_at < now() - interval '1 minute')
         )
          SELECT * FROM identified",
    )
    .bind(hash)
    .bind(resource)
    .fetch_optional(pool)
    .await?)
}
