//! Short-lived worker checks bind reviews and single calls to a credential version.
use crate::{Error, Result};
use serde_json::{Value, json};
use wormation_db::{PgPool, Uuid, team};

pub struct Check {
    pub id: Uuid,
    pub tools: Value,
    pub protocol: String,
}

fn uuid(id: &str) -> Result<Uuid> {
    id.parse()
        .map_err(|_| Error::Invalid("invalid MCP credential or check ID".into()))
}

async fn wait(pool: &PgPool, tenant: Uuid, id: Uuid, calling: bool) -> Result<Check> {
    #[derive(sqlx::FromRow)]
    struct Job {
        status: String,
        mcp_tools: Option<Value>,
        error: Option<String>,
        mcp_protocol: Option<String>,
    }
    for _ in 0..60 {
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        let job=sqlx::query_as::<_,Job>(
            "SELECT j.status,j.mcp_tools,j.error,j.mcp_protocol FROM credential_jobs j JOIN credentials c
            ON c.tenant_id=j.tenant_id AND c.id=j.credential_id AND c.updated_at=j.credential_version
            WHERE j.tenant_id=$1 AND j.id=$2 AND j.expires_at>now()")
            .bind(tenant).bind(id).fetch_optional(pool).await?.ok_or(Error::NotFound("MCP job"))?;
        if let Some(tools) = job.mcp_tools {
            return Ok(Check {
                id,
                tools,
                protocol: job.mcp_protocol.unwrap_or_default(),
            });
        }
        if job.status == "failed" {
            return Err(Error::Invalid(
                job.error.unwrap_or_else(|| "MCP request failed".into()),
            ));
        }
    }
    Err(Error::Invalid(
        if calling {
            "MCP outcome unknown; check the external service before trying again"
        } else {
            "MCP discovery timed out; check the worker"
        }
        .into(),
    ))
}

pub async fn check(pool: &PgPool, tenant: Uuid, credential: &str) -> Result<Check> {
    let credential = uuid(credential)?;
    let id = Uuid::new_v4();
    let created=sqlx::query("INSERT INTO credential_jobs(tenant_id,credential_id,id,kind,status,credential_version,expires_at)
        SELECT tenant_id,id,$3,'mcp_tools','queued',updated_at,now()+interval '5 minutes'
        FROM credentials WHERE tenant_id=$1 AND id=$2 AND type='mcpServer' AND NOT protected_only")
        .bind(tenant).bind(credential).bind(id).execute(pool).await?;
    if created.rows_affected() == 0 {
        return Err(Error::NotFound("MCP credential"));
    }
    let mut check = wait(pool, tenant, id, false).await?;
    let allowed = automatic(pool, tenant, &credential.to_string(), &check.tools).await?;
    for tool in check
        .tools
        .as_array_mut()
        .ok_or(Error::Invalid("Invalid MCP catalogue".into()))?
    {
        tool["automatic"] = json!(allowed.iter().any(|name| tool["name"] == *name));
    }
    Ok(check)
}

pub async fn automatic(
    pool: &PgPool,
    tenant: Uuid,
    credential: &str,
    tools: &Value,
) -> Result<Vec<String>> {
    if !tools.as_array().is_some_and(|a| a.len() <= 100) {
        return Err(Error::Invalid("Expected up to 100 MCP tools".into()));
    }
    Ok(sqlx::query_scalar(
        "SELECT t->>'name' FROM credentials c CROSS JOIN jsonb_array_elements($3) t
        WHERE c.tenant_id=$1 AND c.id=$2 AND c.type='mcpServer' AND NOT c.protected_only
        AND c.mcp_automatic->>(t->>'name')=mcp_contract(t)",
    )
    .bind(tenant)
    .bind(uuid(credential)?)
    .bind(tools)
    .fetch_all(pool)
    .await?)
}

const EXPIRED: &str = "This check expired or the server changed. Check the connection again.";

pub async fn set_policy(
    pool: &PgPool,
    tenant: Uuid,
    actor: Uuid,
    credential: &str,
    check: &str,
    names: &[String],
    allow: bool,
) -> Result<()> {
    if names.is_empty() || names.len() > 100 {
        return Err(Error::Invalid("Select one to 100 tools".into()));
    }
    let credential = uuid(credential)?;
    let mut tx = pool.begin().await?;
    let updated=sqlx::query("WITH review AS (
        SELECT j.credential_version,jsonb_object_agg(t->>'name',mcp_contract(t)) AS hashes
        FROM credential_jobs j CROSS JOIN LATERAL jsonb_array_elements(j.mcp_tools) t
        WHERE j.tenant_id=$1 AND j.credential_id=$2 AND j.id=$3 AND j.kind='mcp_tools'
        AND j.status='succeeded' AND j.expires_at>now() AND t->>'name'=ANY($4::text[])
        GROUP BY j.credential_version HAVING count(*)=cardinality($4))
        UPDATE credentials c SET mcp_automatic=CASE WHEN $5 THEN coalesce(c.mcp_automatic,'{}') || review.hashes
            ELSE coalesce(c.mcp_automatic,'{}') - $4 END FROM review
        WHERE c.tenant_id=$1 AND c.id=$2 AND c.type='mcpServer' AND c.updated_at=review.credential_version
        AND NOT c.protected_only")
        .bind(tenant).bind(credential).bind(uuid(check)?).bind(names).bind(allow).execute(&mut *tx).await?;
    if updated.rows_affected() == 0 {
        return Err(Error::Conflict(EXPIRED));
    }
    team::audit(
        &mut *tx,
        tenant,
        Some(actor),
        "mcp.policy",
        Some(credential),
        &json!({"tools":names,"automatic":allow}),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn try_tool(
    pool: &PgPool,
    tenant: Uuid,
    actor: Option<Uuid>,
    credential: &str,
    check: &str,
    tool: &str,
    arguments: Value,
) -> Result<Value> {
    if !arguments.is_object() || arguments.to_string().len() > 32768 {
        return Err(Error::Invalid("Provide a JSON object up to 32 KiB".into()));
    }
    let credential = uuid(credential)?;
    let id = Uuid::new_v4();
    let mut tx = pool.begin().await?;
    let created=sqlx::query("INSERT INTO credential_jobs(tenant_id,credential_id,id,kind,status,credential_version,expires_at,mcp_call)
        SELECT c.tenant_id,c.id,$4,'mcp_try','queued',c.updated_at,now()+interval '15 seconds',
            jsonb_build_object('name',t->'name','schema',t->'schema','arguments',$6::jsonb)
        FROM credentials c JOIN credential_jobs j ON j.tenant_id=c.tenant_id AND j.credential_id=c.id AND j.credential_version=c.updated_at
        CROSS JOIN LATERAL jsonb_array_elements(j.mcp_tools) t
        WHERE c.tenant_id=$1 AND c.id=$2 AND c.type='mcpServer' AND NOT c.protected_only AND j.id=$3
        AND j.kind='mcp_tools' AND j.status='succeeded' AND j.expires_at>now() AND t->>'name'=$5")
        .bind(tenant).bind(credential).bind(uuid(check)?).bind(id).bind(tool).bind(arguments).execute(&mut *tx).await?;
    if created.rows_affected() == 0 {
        return Err(Error::Conflict(EXPIRED));
    }
    team::audit(
        &mut *tx,
        tenant,
        actor,
        "mcp.try",
        Some(credential),
        &json!({"tool":tool,"job":id}),
    )
    .await?;
    tx.commit().await?;
    Ok(wait(pool, tenant, id, true).await?.tools)
}

#[derive(sqlx::FromRow, serde::Serialize)]
pub struct Change {
    pub flow_id: Uuid,
    pub flow_name: String,
    pub node_id: String,
    pub node_name: String,
    pub tool: String,
    pub draft: bool,
    pub published: bool,
}

pub async fn changes(
    pool: &PgPool,
    tenant: Uuid,
    credential: &str,
    check: &str,
    offset: u32,
) -> Result<Vec<Change>> {
    let credential = uuid(credential)?;
    let tools:Value=sqlx::query_scalar("SELECT j.mcp_tools FROM credential_jobs j JOIN credentials c
        ON c.tenant_id=j.tenant_id AND c.id=j.credential_id AND c.updated_at=j.credential_version
        WHERE j.tenant_id=$1 AND j.credential_id=$2 AND j.id=$3 AND j.kind='mcp_tools' AND j.status='succeeded' AND j.expires_at>now()")
        .bind(tenant).bind(credential).bind(uuid(check)?).fetch_optional(pool).await?.ok_or(Error::Conflict(EXPIRED))?;
    Ok(sqlx::query_as("SELECT flow_id,flow_name,node_id,node_name,coalesce(tool->>'remoteTool','') AS tool,draft,published
        FROM agent_mcp_bindings b WHERE tenant_id=$1 AND tool->>'credential'=$2
        AND NOT EXISTS (SELECT 1 FROM jsonb_array_elements($3) t WHERE t->'name'=tool->'remoteTool'
            AND t->'schema'=tool->'schema' AND t->>'description'=coalesce(tool->>'description',''))
        ORDER BY flow_id,node_id,draft,b.tool->>'name' OFFSET $4 LIMIT 51")
        .bind(tenant).bind(credential.to_string()).bind(tools).bind(i64::from(offset)).fetch_all(pool).await?)
}
