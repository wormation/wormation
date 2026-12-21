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
        "WITH registered AS (
             UPDATE mcp_oauth_clients
             SET expires_at = greatest(expires_at, now() + interval '720 hours')
             WHERE id = $2 AND expires_at > now() RETURNING id
         )
         INSERT INTO mcp_oauth_codes
             (code_hash, client_id, tenant_id, user_id, redirect_uri, resource, challenge, scopes, tools, refresh_until)
         SELECT $1, id, $3, $4, $5, $6, $7, $8, $9, now() + interval '720 hours'
         FROM registered RETURNING client_id",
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
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

#[derive(Clone, Copy)]
pub struct TokenHashes<'a> {
    pub access: &'a [u8],
    pub refresh: &'a [u8],
}

#[derive(sqlx::FromRow)]
pub struct Issued {
    id: Uuid,
    tenant_id: Uuid,
    user_id: Uuid,
    pub scopes: Vec<String>,
    pub expires_in: i64,
}

pub async fn exchange(
    pool: &PgPool,
    grant: Grant<'_>,
    code: &[u8],
    tokens: TokenHashes<'_>,
) -> Result<Option<Issued>> {
    let mut tx = pool.begin().await?;
    let issued: Option<Issued> = sqlx::query_as(
        "WITH redeemed AS (
             DELETE FROM mcp_oauth_codes c USING mcp_oauth_clients client
             WHERE c.code_hash = $1 AND c.client_id = $2 AND c.redirect_uri = $3
               AND c.resource = $4 AND c.challenge = $5 AND c.expires_at > now()
               AND client.id = c.client_id AND client.expires_at > now()
               AND c.tools IS NOT NULL AND c.refresh_until > now()
             RETURNING c.tenant_id, c.user_id, c.resource, c.scopes, client.name, c.client_id, c.tools, c.refresh_until
         )
         INSERT INTO api_tokens (tenant_id, user_id, name, token_hash, scopes, expires_at,
                                 resource, mcp_client_id, mcp_tools, mcp_refresh_hash, mcp_refresh_until)
         SELECT tenant_id, user_id, 'MCP OAuth: ' || name, $6, scopes, now() + interval '1 hour',
                resource, client_id, tools, $7, refresh_until
         FROM redeemed RETURNING id, tenant_id, user_id, scopes, extract(epoch FROM expires_at - now())::bigint AS expires_in",
    )
    .bind(code)
    .bind(grant.client)
    .bind(grant.redirect_uri)
    .bind(grant.resource)
    .bind(grant.challenge)
    .bind(tokens.access)
    .bind(tokens.refresh)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(issued) = issued else {
        return Ok(None);
    };
    team::audit(
        &mut *tx,
        issued.tenant_id,
        Some(issued.user_id),
        "token.oauth_issue",
        Some(issued.id),
        &serde_json::Value::Null,
    )
    .await?;
    tx.commit().await?;
    Ok(Some(issued))
}

pub enum Refresh {
    Issued(Issued),
    InvalidGrant,
    InvalidScope,
}

pub async fn refresh(
    pool: &PgPool,
    client: Uuid,
    resource: &str,
    presented: &[u8],
    scopes: Option<&[String]>,
    tokens: TokenHashes<'_>,
) -> Result<Refresh> {
    let mut tx = pool.begin().await?;
    let current: Option<(Uuid, Uuid, Vec<String>)> = sqlx::query_as(
        "SELECT t.tenant_id, t.id, t.scopes FROM api_tokens t
         JOIN memberships m ON m.tenant_id=t.tenant_id AND m.user_id=t.user_id
         JOIN mcp_oauth_clients c ON c.id=t.mcp_client_id
         WHERE t.mcp_refresh_hash=$1 AND t.mcp_client_id=$2 AND t.resource=$3
           AND c.expires_at > now() AND t.mcp_refresh_until > now()
           AND t.mcp_tools IS NOT NULL
         FOR UPDATE OF t",
    )
    .bind(presented)
    .bind(client)
    .bind(resource)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((tenant, id, approved)) = current else {
        // A separate statement sees a racing rotation that committed while
        // SELECT FOR UPDATE waited. Never revoke on a client/resource mismatch.
        let replay: Option<(Uuid, Uuid, Uuid)> = sqlx::query_as(
            "DELETE FROM api_tokens t USING mcp_consumed_refresh_tokens r
             WHERE r.token_hash=$1 AND t.mcp_client_id=$2 AND t.resource=$3
               AND t.tenant_id=r.tenant_id AND t.id=r.connection_id
             RETURNING t.tenant_id,t.user_id,t.id",
        )
        .bind(presented)
        .bind(client)
        .bind(resource)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some((tenant, user, id)) = replay {
            team::audit(
                &mut *tx,
                tenant,
                Some(user),
                "token.oauth_replay",
                Some(id),
                &serde_json::Value::Null,
            )
            .await?;
            tx.commit().await?;
        }
        return Ok(Refresh::InvalidGrant);
    };
    if scopes.is_some_and(|requested| requested != approved) {
        return Ok(Refresh::InvalidScope);
    }
    sqlx::query(
        "INSERT INTO mcp_consumed_refresh_tokens (tenant_id,connection_id,token_hash)
         VALUES ($1,$2,$3)",
    )
    .bind(tenant)
    .bind(id)
    .bind(presented)
    .execute(&mut *tx)
    .await?;
    let issued = sqlx::query_as(
        "UPDATE api_tokens SET token_hash=$3, mcp_refresh_hash=$4,
             expires_at=least(now()+interval '1 hour',mcp_refresh_until)
         WHERE tenant_id=$1 AND id=$2
         RETURNING id, tenant_id, user_id, scopes,
                   floor(extract(epoch FROM expires_at - now()))::bigint AS expires_in",
    )
    .bind(tenant)
    .bind(id)
    .bind(tokens.access)
    .bind(tokens.refresh)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Refresh::Issued(issued))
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
    Ok(sqlx::query_as("SELECT id,name,scopes,mcp_tools,coalesce(mcp_refresh_until,expires_at) AS expires_at,last_used_at FROM api_tokens
        WHERE tenant_id=$1 AND user_id=$2 AND resource IS NOT NULL AND coalesce(mcp_refresh_until,expires_at)>now() ORDER BY created_at DESC")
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
        WHERE tenant_id=$1 AND user_id=$2 AND id=$3 AND coalesce(mcp_refresh_until,expires_at)>now() AND $4 <@ mcp_tools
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
    sqlx::query("DELETE FROM api_tokens WHERE resource IS NOT NULL AND coalesce(mcp_refresh_until,expires_at) <= now()")
        .execute(pool)
        .await?;
    Ok(())
}
