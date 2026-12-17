use crate::{PgPool, Result, Uuid, team};

#[derive(sqlx::FromRow)]
pub struct Client {
    pub id: Uuid,
    pub name: String,
    pub redirect_uris: Vec<String>,
}

pub async fn register(pool: &PgPool, name: &str, redirect_uris: &[String]) -> Result<Client> {
    Ok(sqlx::query_as(
        "INSERT INTO mcp_oauth_clients (name, redirect_uris) VALUES ($1, $2)
         RETURNING id, name, redirect_uris",
    )
    .bind(name)
    .bind(redirect_uris)
    .fetch_one(pool)
    .await?)
}

pub async fn client(pool: &PgPool, id: Uuid) -> Result<Option<Client>> {
    Ok(sqlx::query_as(
        "SELECT id, name, redirect_uris FROM mcp_oauth_clients WHERE id = $1 AND expires_at > now()",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?)
}

pub struct Grant<'a> {
    pub client: Uuid,
    pub redirect_uri: &'a str,
    pub resource: &'a str,
    pub challenge: &'a str,
}

pub async fn authorize(
    pool: &PgPool,
    grant: Grant<'_>,
    code: &[u8],
    tenant: Uuid,
    user: Uuid,
    scopes: &[String],
    tools: &[String],
) -> Result<()> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO mcp_tool_preferences (tenant_id,user_id,client_id,tools)
        VALUES ($1,$2,$3,$4) ON CONFLICT (tenant_id,user_id,client_id)
        DO UPDATE SET tools=EXCLUDED.tools",
    )
    .bind(tenant)
    .bind(user)
    .bind(grant.client)
    .bind(tools)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO mcp_oauth_codes
             (code_hash, client_id, tenant_id, user_id, redirect_uri, resource, challenge, scopes, tools)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(code)
    .bind(grant.client)
    .bind(tenant)
    .bind(user)
    .bind(grant.redirect_uri)
    .bind(grant.resource)
    .bind(grant.challenge)
    .bind(scopes)
    .bind(tools)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn exchange(
    pool: &PgPool,
    grant: Grant<'_>,
    code: &[u8],
    token: &[u8],
) -> Result<Option<Vec<String>>> {
    let mut tx = pool.begin().await?;
    let issued: Option<(Uuid, Uuid, Uuid, Vec<String>)> = sqlx::query_as(
        "WITH redeemed AS (
             DELETE FROM mcp_oauth_codes c USING mcp_oauth_clients client
             WHERE c.code_hash = $1 AND c.client_id = $2 AND c.redirect_uri = $3
               AND c.resource = $4 AND c.challenge = $5 AND c.expires_at > now()
               AND client.id = c.client_id AND client.expires_at > now()
               AND c.tools IS NOT NULL
             RETURNING c.tenant_id, c.user_id, c.resource, c.scopes, client.name, c.client_id, c.tools
         )
         INSERT INTO api_tokens (tenant_id, user_id, name, token_hash, scopes, expires_at, resource, mcp_client_id, mcp_tools)
         SELECT tenant_id, user_id, 'MCP OAuth: ' || name, $6, scopes, now() + interval '1 hour', resource, client_id, tools
         FROM redeemed RETURNING id, tenant_id, user_id, scopes",
    )
    .bind(code)
    .bind(grant.client)
    .bind(grant.redirect_uri)
    .bind(grant.resource)
    .bind(grant.challenge)
    .bind(token)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((id, tenant, user, scopes)) = issued else {
        return Ok(None);
    };
    team::audit(
        &mut *tx,
        tenant,
        Some(user),
        "token.oauth_issue",
        Some(id),
        &serde_json::Value::Null,
    )
    .await?;
    tx.commit().await?;
    Ok(Some(scopes))
}

pub async fn preferences(
    pool: &PgPool,
    tenant: Uuid,
    user: Uuid,
    client: Uuid,
) -> Result<Option<Vec<String>>> {
    Ok(sqlx::query_scalar(
        "SELECT tools FROM mcp_tool_preferences WHERE tenant_id=$1 AND user_id=$2 AND client_id=$3",
    )
    .bind(tenant)
    .bind(user)
    .bind(client)
    .fetch_optional(pool)
    .await?)
}

#[derive(sqlx::FromRow)]
pub struct Connection {
    pub id: Uuid,
    pub name: String,
    pub scopes: Vec<String>,
    pub mcp_tools: Option<Vec<String>>,
    pub expires_at: chrono::DateTime<chrono::Utc>,
    pub last_used_at: Option<chrono::DateTime<chrono::Utc>>,
}

pub async fn connections(pool: &PgPool, tenant: Uuid, user: Uuid) -> Result<Vec<Connection>> {
    Ok(sqlx::query_as("SELECT id,name,scopes,mcp_tools,expires_at,last_used_at FROM api_tokens
        WHERE tenant_id=$1 AND user_id=$2 AND resource IS NOT NULL AND expires_at>now() ORDER BY created_at DESC")
        .bind(tenant).bind(user).fetch_all(pool).await?)
}

pub async fn restrict(
    pool: &PgPool,
    tenant: Uuid,
    user: Uuid,
    id: Uuid,
    tools: &[String],
) -> Result<bool> {
    let mut tx = pool.begin().await?;
    let client: Option<Uuid> = sqlx::query_scalar(
        "UPDATE api_tokens SET mcp_tools=$4
        WHERE tenant_id=$1 AND user_id=$2 AND id=$3 AND expires_at>now() AND $4 <@ mcp_tools
        RETURNING mcp_client_id",
    )
    .bind(tenant)
    .bind(user)
    .bind(id)
    .bind(tools)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(client) = client else {
        return Ok(false);
    };
    sqlx::query("UPDATE mcp_tool_preferences SET tools=ARRAY(SELECT unnest(tools) INTERSECT SELECT unnest($4::text[]))
        WHERE tenant_id=$1 AND user_id=$2 AND client_id=$3")
        .bind(tenant).bind(user).bind(client).bind(tools).execute(&mut *tx).await?;
    team::audit(
        &mut *tx,
        tenant,
        Some(user),
        "token.oauth_restrict",
        Some(id),
        &serde_json::json!({"tools":tools}),
    )
    .await?;
    tx.commit().await?;
    Ok(true)
}

pub async fn prune(pool: &PgPool) -> Result<()> {
    sqlx::query("DELETE FROM mcp_oauth_codes WHERE expires_at <= now()")
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM mcp_oauth_clients WHERE expires_at <= now()")
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM api_tokens WHERE resource IS NOT NULL AND expires_at <= now()")
        .execute(pool)
        .await?;
    Ok(())
}
