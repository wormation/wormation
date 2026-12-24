use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgExecutor, Postgres, Transaction, types::Json};
use wormation_engine::FlowDefinition;

use crate::{PgPool, Result, RunStatus, Uuid, team};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tool {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    pub flow: Uuid,
    pub flow_version: i64,
    pub trigger_node: String,
    pub result_node: String,
    pub result_port: String,
}

#[derive(Debug, sqlx::FromRow)]
pub struct Endpoint {
    pub id: Uuid,
    pub name: String,
    pub revision: i64,
    pub published: bool,
    pub tools: Json<Vec<Tool>>,
    pub updated_at: DateTime<Utc>,
}

macro_rules! endpoint_columns {
    () => {
        "id, name, revision, published, tools, updated_at"
    };
}

pub async fn list(
    pool: &PgPool,
    tenant: Uuid,
    cursor: Option<Uuid>,
    limit: i64,
) -> Result<Vec<Endpoint>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        endpoint_columns!(),
        " FROM mcp_workflow_endpoints
         WHERE tenant_id = $1 AND ($2::uuid IS NULL OR id > $2)
         ORDER BY id LIMIT $3"
    ))
    .bind(tenant)
    .bind(cursor)
    .bind(limit)
    .fetch_all(pool)
    .await?)
}

pub async fn get(pool: &PgPool, tenant: Uuid, endpoint: Uuid) -> Result<Option<Endpoint>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        endpoint_columns!(),
        " FROM mcp_workflow_endpoints WHERE tenant_id = $1 AND id = $2"
    ))
    .bind(tenant)
    .bind(endpoint)
    .fetch_optional(pool)
    .await?)
}

pub async fn published_definition(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    flow: Uuid,
    version: i64,
) -> Result<Option<FlowDefinition>> {
    Ok(sqlx::query_scalar::<_, Json<FlowDefinition>>(
        "SELECT v.definition FROM flows f
         JOIN flow_versions v ON v.tenant_id = f.tenant_id AND v.flow_id = f.id
              AND v.version = f.published_version
         WHERE f.tenant_id = $1 AND f.id = $2 AND f.enabled AND v.version = $3
         FOR SHARE OF f",
    )
    .bind(tenant)
    .bind(flow)
    .bind(version)
    .fetch_optional(&mut **tx)
    .await?
    .map(|json| json.0))
}

/// Names of the published tools that start or end at this node.
pub async fn tools_using_node(
    pool: &PgPool,
    tenant: Uuid,
    flow: Uuid,
    node: &str,
) -> Result<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT DISTINCT tool->>'name' FROM mcp_workflow_endpoints e
         CROSS JOIN LATERAL jsonb_array_elements(e.tools) AS tool
         WHERE e.tenant_id = $1 AND e.published AND tool->>'flow' = $2::uuid::text
           AND $3 IN (tool->>'trigger_node', tool->>'result_node')
         ORDER BY 1",
    )
    .bind(tenant)
    .bind(flow)
    .bind(node)
    .fetch_all(pool)
    .await?)
}

pub struct Publish<'a> {
    pub tenant: Uuid,
    pub actor: Option<Uuid>,
    /// Existing endpoint and the revision reviewed by the publisher.
    pub existing: Option<(Uuid, i64)>,
    pub name: &'a str,
    pub tools: &'a [Tool],
}

pub async fn lock_revision(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    endpoint: Uuid,
    revision: i64,
) -> Result<bool> {
    Ok(sqlx::query_scalar::<_, bool>(
        "SELECT true FROM mcp_workflow_endpoints
         WHERE tenant_id = $1 AND id = $2 AND revision = $3 FOR UPDATE",
    )
    .bind(tenant)
    .bind(endpoint)
    .bind(revision)
    .fetch_optional(&mut **tx)
    .await?
    .unwrap_or(false))
}

pub async fn publish(
    tx: &mut Transaction<'_, Postgres>,
    publication: Publish<'_>,
) -> Result<Option<Endpoint>> {
    let Publish {
        tenant,
        actor,
        existing,
        name,
        tools,
    } = publication;
    let saved: Option<Endpoint> = if let Some((id, revision)) = existing {
        sqlx::query_as(concat!(
            "UPDATE mcp_workflow_endpoints SET name = $4, tools = $5, published = true,
                 revision = revision + 1, updated_at = clock_timestamp()
             WHERE tenant_id = $1 AND id = $2 AND revision = $3 RETURNING ",
            endpoint_columns!()
        ))
        .bind(tenant)
        .bind(id)
        .bind(revision)
        .bind(name)
        .bind(Json(tools))
        .fetch_optional(&mut **tx)
        .await?
    } else {
        Some(
            sqlx::query_as(concat!(
                "INSERT INTO mcp_workflow_endpoints (tenant_id, name, tools) VALUES ($1, $2, $3)
             RETURNING ",
                endpoint_columns!()
            ))
            .bind(tenant)
            .bind(name)
            .bind(Json(tools))
            .fetch_one(&mut **tx)
            .await?,
        )
    };
    if let Some(endpoint) = &saved {
        team::audit(
            &mut **tx,
            tenant,
            actor,
            "mcp_workflow.publish",
            Some(endpoint.id),
            &json!({"revision": endpoint.revision}),
        )
        .await?;
    }
    Ok(saved)
}

pub async fn unpublish(
    pool: &PgPool,
    tenant: Uuid,
    actor: Option<Uuid>,
    endpoint: Uuid,
    revision: i64,
) -> Result<Option<Endpoint>> {
    let mut tx = pool.begin().await?;
    let saved: Option<Endpoint> = sqlx::query_as(concat!(
        "UPDATE mcp_workflow_endpoints SET published = false, revision = revision + 1,
             updated_at = clock_timestamp()
         WHERE tenant_id = $1 AND id = $2 AND published AND revision = $3 RETURNING ",
        endpoint_columns!()
    ))
    .bind(tenant)
    .bind(endpoint)
    .bind(revision)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(endpoint) = &saved {
        team::audit(
            &mut *tx,
            tenant,
            actor,
            "mcp_workflow.unpublish",
            Some(endpoint.id),
            &json!({"revision": endpoint.revision}),
        )
        .await?;
    }
    tx.commit().await?;
    Ok(saved)
}

#[derive(Debug, sqlx::FromRow)]
pub struct Token {
    pub id: Uuid,
    pub name: String,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub revoked_at: Option<DateTime<Utc>>,
}

macro_rules! token_columns {
    () => {
        "id, name, created_at, expires_at, revoked_at"
    };
}

pub struct IssueToken<'a> {
    pub tenant: Uuid,
    pub endpoint: Uuid,
    pub actor: Uuid,
    pub name: &'a str,
    pub hash: &'a [u8],
    pub expires_at: DateTime<Utc>,
}

pub async fn issue_token(pool: &PgPool, issue: IssueToken<'_>) -> Result<Option<Token>> {
    let mut tx = pool.begin().await?;
    let token: Option<Token> = sqlx::query_as(concat!(
        "INSERT INTO mcp_workflow_tokens (tenant_id, endpoint_id, name, token_hash, expires_at)
         SELECT tenant_id, id, $3, $4, $5 FROM mcp_workflow_endpoints WHERE tenant_id = $1 AND id = $2
         RETURNING ", token_columns!()
    )).bind(issue.tenant).bind(issue.endpoint).bind(issue.name).bind(issue.hash)
        .bind(issue.expires_at).fetch_optional(&mut *tx).await?;
    if let Some(token) = &token {
        team::audit(
            &mut *tx,
            issue.tenant,
            Some(issue.actor),
            "mcp_workflow.issue_token",
            Some(issue.endpoint),
            &json!({"token_id": token.id}),
        )
        .await?;
    }
    tx.commit().await?;
    Ok(token)
}

pub async fn tokens(
    pool: &PgPool,
    tenant: Uuid,
    endpoint: Uuid,
    cursor: Option<Uuid>,
    limit: i64,
) -> Result<Vec<Token>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        token_columns!(),
        " FROM mcp_workflow_tokens
         WHERE tenant_id = $1 AND endpoint_id = $2 AND ($3::uuid IS NULL OR id > $3)
         ORDER BY id LIMIT $4"
    ))
    .bind(tenant)
    .bind(endpoint)
    .bind(cursor)
    .bind(limit)
    .fetch_all(pool)
    .await?)
}

pub async fn revoke_token(pool: &PgPool, identity: Identity, actor: Uuid) -> Result<bool> {
    let mut tx = pool.begin().await?;
    let updated = sqlx::query(
        "UPDATE mcp_workflow_tokens SET revoked_at = clock_timestamp()
         WHERE tenant_id = $1 AND endpoint_id = $2 AND id = $3 AND revoked_at IS NULL",
    )
    .bind(identity.tenant)
    .bind(identity.endpoint)
    .bind(identity.token)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() != 0 {
        team::audit(
            &mut *tx,
            identity.tenant,
            Some(actor),
            "mcp_workflow.revoke_token",
            Some(identity.endpoint),
            &json!({"token_id": identity.token}),
        )
        .await?;
    }
    tx.commit().await?;
    Ok(updated.rows_affected() != 0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    pub tenant: Uuid,
    pub endpoint: Uuid,
    pub token: Uuid,
}

pub async fn authenticate(
    pool: &PgPool,
    tenant: Uuid,
    endpoint: Uuid,
    hash: &[u8],
) -> Result<Option<Identity>> {
    let token = sqlx::query_scalar(
        "SELECT t.id FROM mcp_workflow_tokens t
         JOIN mcp_workflow_endpoints e ON e.tenant_id = t.tenant_id AND e.id = t.endpoint_id
         WHERE t.tenant_id = $1 AND t.endpoint_id = $2 AND t.token_hash = $3
           AND t.revoked_at IS NULL AND t.expires_at > clock_timestamp() AND e.published",
    )
    .bind(tenant)
    .bind(endpoint)
    .bind(hash)
    .fetch_optional(pool)
    .await?;
    Ok(token.map(|token| Identity {
        tenant,
        endpoint,
        token,
    }))
}

pub async fn available_tools(pool: &PgPool, identity: Identity) -> Result<Vec<Tool>> {
    let tools: Vec<Json<Tool>> = sqlx::query_scalar(
        "SELECT tool FROM mcp_workflow_endpoints e
         JOIN mcp_workflow_tokens t ON t.tenant_id = e.tenant_id AND t.endpoint_id = e.id
         CROSS JOIN LATERAL jsonb_array_elements(e.tools) AS tool
         JOIN flows f ON f.tenant_id = e.tenant_id AND f.id = (tool->>'flow')::uuid
             AND f.enabled AND f.published_version = (tool->>'flow_version')::bigint
         WHERE e.tenant_id = $1 AND e.id = $2 AND t.id = $3 AND e.published
           AND t.revoked_at IS NULL AND t.expires_at > clock_timestamp()
         ORDER BY tool->>'name'",
    )
    .bind(identity.tenant)
    .bind(identity.endpoint)
    .bind(identity.token)
    .fetch_all(pool)
    .await?;
    Ok(tools.into_iter().map(|value| value.0).collect())
}

pub async fn lock_tool(
    tx: &mut Transaction<'_, Postgres>,
    identity: Identity,
    name: &str,
) -> Result<Option<Tool>> {
    let tool: Option<Json<Tool>> = sqlx::query_scalar(
        "SELECT tool FROM mcp_workflow_endpoints e
         JOIN mcp_workflow_tokens t ON t.tenant_id = e.tenant_id AND t.endpoint_id = e.id
         CROSS JOIN LATERAL jsonb_array_elements(e.tools) AS tool
         WHERE e.tenant_id = $1 AND e.id = $2 AND t.id = $3 AND e.published
           AND t.revoked_at IS NULL AND t.expires_at > clock_timestamp() AND tool->>'name' = $4
         FOR UPDATE OF e FOR SHARE OF t",
    )
    .bind(identity.tenant)
    .bind(identity.endpoint)
    .bind(identity.token)
    .bind(name)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(tool.map(|value| value.0))
}

pub async fn within_rate<'e>(executor: impl PgExecutor<'e>, identity: Identity) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT count(*) < 60 FROM mcp_workflow_calls
         WHERE tenant_id = $1 AND endpoint_id = $2 AND created_at >= clock_timestamp() - interval '1 minute'"
    ).bind(identity.tenant).bind(identity.endpoint).fetch_one(executor).await?)
}

pub async fn record_call(
    tx: &mut Transaction<'_, Postgres>,
    identity: Identity,
    run: Uuid,
    tool: &Tool,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO mcp_workflow_calls (tenant_id, run_id, endpoint_id, token_id, result_node, result_port)
         VALUES ($1, $2, $3, $4, $5, $6)"
    ).bind(identity.tenant).bind(run).bind(identity.endpoint).bind(identity.token)
        .bind(&tool.result_node).bind(&tool.result_port).execute(&mut **tx).await?;
    Ok(())
}

#[derive(Debug, sqlx::FromRow)]
pub struct CallStatus {
    pub status: RunStatus,
    pub flow_version: Option<i64>,
    pub result: Option<Json<Value>>,
}

pub async fn call_status(
    pool: &PgPool,
    identity: Identity,
    run: Uuid,
) -> Result<Option<CallStatus>> {
    Ok(sqlx::query_as(
        "SELECT r.status, r.flow_version, c.result FROM mcp_workflow_calls c
         JOIN runs r ON r.tenant_id = c.tenant_id AND r.id = c.run_id
         JOIN mcp_workflow_endpoints e ON e.tenant_id = c.tenant_id AND e.id = c.endpoint_id
         JOIN mcp_workflow_tokens t ON t.tenant_id = c.tenant_id AND t.endpoint_id = c.endpoint_id AND t.id = c.token_id
         WHERE c.tenant_id = $1 AND c.endpoint_id = $2 AND c.token_id = $3 AND c.run_id = $4
           AND c.created_at > clock_timestamp() - interval '15 minutes'
           AND e.published AND t.revoked_at IS NULL AND t.expires_at > clock_timestamp()"
    ).bind(identity.tenant).bind(identity.endpoint).bind(identity.token).bind(run)
        .fetch_optional(pool).await?)
}

pub async fn prune_results(pool: &PgPool, limit: i64) -> Result<u64> {
    Ok(sqlx::query(
        "WITH expired AS (
             SELECT tenant_id, run_id FROM mcp_workflow_calls
             WHERE result IS NOT NULL AND created_at <= now() - interval '15 minutes'
             ORDER BY created_at LIMIT $1 FOR UPDATE SKIP LOCKED
         )
         UPDATE mcp_workflow_calls c SET result = NULL FROM expired e
         WHERE c.tenant_id = e.tenant_id AND c.run_id = e.run_id",
    )
    .bind(limit)
    .execute(pool)
    .await?
    .rows_affected())
}
