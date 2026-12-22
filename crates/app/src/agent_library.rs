use crate::{Error, Result};
use serde_json::{Value, json};
use std::collections::HashMap;
use wormation_db::{PgPool, Uuid};

#[cfg(test)]
mod tests;

#[derive(serde::Serialize, sqlx::FromRow)]
pub struct Skill {
    pub id: Uuid,
    pub name: String,
    pub description: String,
    pub instructions: String,
    pub aliases: Vec<String>,
    #[sqlx(json)]
    pub purposes: HashMap<String, String>,
    pub revision: i32,
    pub version: i32,
    pub archived: bool,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

#[derive(serde::Serialize, sqlx::FromRow)]
pub struct Summary {
    pub id: Uuid,
    pub name: String,
    pub description: String,
    pub latest: i32,
    pub changed: bool,
    pub flows: i32,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

#[derive(serde::Serialize, sqlx::FromRow)]
pub struct Usage {
    pub flow_id: Uuid,
    pub flow_name: String,
    pub node_id: String,
    pub node_name: String,
    pub revision: i32,
    pub draft: bool,
    pub published: bool,
}

fn page<T>(mut rows: Vec<T>) -> (Vec<T>, bool) {
    let more = rows.len() > 20;
    rows.truncate(20);
    (rows, more)
}

#[derive(serde::Deserialize, schemars::JsonSchema, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Request {
    /// directory, history, usage, list (flat), get, save, publish, archive or restore.
    pub operation: String,
    pub id: String,
    pub name: String,
    pub description: String,
    pub instructions: String,
    pub aliases: Vec<String>,
    pub offset: u32,
    pub search: String,
    pub archived: bool,
    /// Loaded draft version for save and publish. Zero creates only.
    pub version: Option<i32>,
    /// Tool alias to purpose for the editor. Never sent to a model.
    pub purposes: HashMap<String, String>,
}

impl Request {
    pub fn writes(&self) -> bool {
        !matches!(
            self.operation.as_str(),
            "get" | "list" | "directory" | "history" | "usage"
        )
    }
}

fn valid_name(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

pub async fn directory(
    pool: &PgPool,
    tenant: Uuid,
    search: &str,
    archived: bool,
    offset: u32,
) -> Result<(Vec<Summary>, bool)> {
    Ok(page(
        sqlx::query_as(
            "WITH drafts AS (
            SELECT * FROM agent_skills WHERE tenant_id=$1 AND revision=0 AND archived=$2
            AND (strpos(lower(name),lower($3))>0 OR strpos(lower(description),lower($3))>0)
            ORDER BY name LIMIT 21 OFFSET $4
        ), counts AS (
            SELECT name,count(DISTINCT flow_id)::int AS flows FROM agent_skill_usage
            WHERE tenant_id=$1 AND name IN (SELECT name FROM drafts) GROUP BY name
        )
        SELECT d.id,d.name,d.description,coalesce(p.revision,0) AS latest,
        (d.description,d.instructions,d.aliases,d.purposes) IS DISTINCT FROM
        (p.description,p.instructions,p.aliases,p.purposes) AS changed,
        coalesce(c.flows,0) AS flows,greatest(d.updated_at,p.updated_at) AS updated_at
        FROM drafts d LEFT JOIN counts c USING(name)
        LEFT JOIN LATERAL (SELECT * FROM agent_skills WHERE tenant_id=$1 AND name=d.name
            AND revision>0 ORDER BY revision DESC LIMIT 1) p ON true ORDER BY d.name",
        )
        .bind(tenant)
        .bind(archived)
        .bind(search.trim())
        .bind(i64::from(offset))
        .fetch_all(pool)
        .await?,
    ))
}

pub async fn history(
    pool: &PgPool,
    tenant: Uuid,
    name: &str,
    id: &str,
    offset: u32,
) -> Result<(Vec<Skill>, bool)> {
    let id = if id.is_empty() {
        None
    } else {
        Some(
            id.parse::<Uuid>()
                .map_err(|_| Error::Invalid("invalid skill ID".into()))?,
        )
    };
    Ok(page(sqlx::query_as(
        "SELECT * FROM agent_skills WHERE tenant_id=$1 AND name=CASE WHEN $2::uuid IS NULL THEN $3
         ELSE (SELECT name FROM agent_skills WHERE tenant_id=$1 AND id=$2) END
         ORDER BY (revision=0) DESC, revision DESC LIMIT 21 OFFSET $4"
    ).bind(tenant).bind(id).bind(name).bind(i64::from(offset)).fetch_all(pool).await?))
}

pub async fn usage(
    pool: &PgPool,
    tenant: Uuid,
    name: &str,
    offset: u32,
) -> Result<(Vec<Usage>, bool)> {
    Ok(page(
        sqlx::query_as(
            "SELECT * FROM agent_skill_usage WHERE tenant_id=$1 AND name=$2
         ORDER BY flow_name,flow_id,node_id,revision,draft DESC LIMIT 21 OFFSET $3",
        )
        .bind(tenant)
        .bind(name)
        .bind(i64::from(offset))
        .fetch_all(pool)
        .await?,
    ))
}

const CHANGED: Error =
    Error::Conflict("The draft changed. Review the saved draft before continuing.");

pub async fn save(pool: &PgPool, tenant: Uuid, actor: Uuid, mut req: Request) -> Result<Skill> {
    req.aliases.sort();
    if !valid_name(&req.name)
        || req.description.trim().is_empty()
        || req.description.len() > 512
        || req.instructions.trim().is_empty()
        || req.instructions.len() > 16384
        || req.aliases.len() > 15
        || req
            .aliases
            .iter()
            .any(|a| !valid_name(a) || a == "load_skill")
        || req.aliases.windows(2).any(|p| p[0] == p[1])
        || req
            .purposes
            .iter()
            .any(|(a, p)| !req.aliases.contains(a) || p.len() > 512)
    {
        return Err(Error::Invalid("use a 1–64 character tool-safe name, description and tool purposes up to 512 bytes, instructions up to 16 KiB and up to 15 unique aliases".into()));
    }
    let purposes = sqlx::types::Json(req.purposes);
    if let Some(version) = req.version
        && (version != 0 || !req.id.is_empty())
    {
        let id = req.id.parse::<Uuid>().map_err(|_| CHANGED)?;
        return sqlx::query_as(
            "UPDATE agent_skills d SET name=$4,description=$5,instructions=$6,aliases=$7,purposes=$8,
             actor=$9,version=version+1,updated_at=now()
             WHERE tenant_id=$1 AND id=$2 AND revision=0 AND version=$3 AND NOT archived
             AND (name=$4 OR NOT EXISTS (SELECT 1 FROM agent_skills
                  WHERE tenant_id=$1 AND name=d.name AND revision>0)) RETURNING *"
        ).bind(tenant).bind(id).bind(version).bind(req.name).bind(req.description)
            .bind(req.instructions).bind(req.aliases).bind(purposes).bind(actor.to_string())
            .fetch_optional(pool).await.map_err(|e| {
                if e.as_database_error().is_some_and(|db| db.is_unique_violation()) {
                    Error::AlreadyExists("skill name already in use")
                } else { e.into() }
            })?.ok_or(CHANGED);
    }
    // Legacy callers save by name. Versioned callers must never overwrite on create.
    sqlx::query_as(
        "INSERT INTO agent_skills(tenant_id,name,revision,description,instructions,aliases,actor,purposes)
         VALUES ($1,$2,0,$3,$4,$5,$6,$7) ON CONFLICT(tenant_id,name,revision) DO UPDATE SET
         description=excluded.description,instructions=excluded.instructions,aliases=excluded.aliases,
         purposes=excluded.purposes,version=agent_skills.version+1,actor=excluded.actor,
         updated_at=now(),archived=false WHERE $8 RETURNING *"
    ).bind(tenant).bind(req.name).bind(req.description).bind(req.instructions).bind(req.aliases)
        .bind(actor.to_string()).bind(purposes).bind(req.version.is_none())
        .fetch_optional(pool).await?.ok_or(CHANGED)
}

pub async fn publish(
    pool: &PgPool,
    tenant: Uuid,
    actor: Uuid,
    name: &str,
    id: &str,
    version: Option<i32>,
) -> Result<Skill> {
    let mut tx = pool.begin().await?;
    let (draft, current): (Uuid, i32) = sqlx::query_as(
        "SELECT id,version FROM agent_skills WHERE tenant_id=$1 AND name=$2
         AND revision=0 AND NOT archived FOR UPDATE",
    )
    .bind(tenant)
    .bind(name)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(Error::NotFound("skill draft"))?;
    if (version.is_some() || !id.is_empty()) && id != draft.to_string()
        || version.is_some_and(|v| v != current)
    {
        return Err(CHANGED);
    }
    let row = sqlx::query_as(
        "INSERT INTO agent_skills(tenant_id,name,revision,description,instructions,aliases,actor,purposes)
         SELECT tenant_id,name,(SELECT max(revision)+1 FROM agent_skills WHERE tenant_id=$1 AND name=$2),
         description,instructions,aliases,$3,purposes FROM agent_skills WHERE tenant_id=$1 AND name=$2 AND revision=0
         RETURNING *"
    ).bind(tenant).bind(name).bind(actor.to_string()).fetch_one(&mut *tx).await?;
    sqlx::query("UPDATE agent_skills SET version=version+1 WHERE tenant_id=$1 AND id=$2")
        .bind(tenant)
        .bind(draft)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(row)
}

pub async fn set_archived(pool: &PgPool, tenant: Uuid, name: &str, archived: bool) -> Result<u64> {
    let mut tx = pool.begin().await?;
    // Serialize with publication before taking the snapshot of revisions to hide.
    sqlx::query(
        "SELECT id FROM agent_skills WHERE tenant_id=$1 AND name=$2 AND revision=0 FOR UPDATE",
    )
    .bind(tenant)
    .bind(name)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(Error::NotFound("skill"))?;
    let count = sqlx::query(
        "UPDATE agent_skills SET archived=$3,version=version+(revision=0)::int
         WHERE tenant_id=$1 AND name=$2 AND archived<>$3",
    )
    .bind(tenant)
    .bind(name)
    .bind(archived)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    tx.commit().await?;
    Ok(count)
}

pub async fn execute(pool: &PgPool, tenant: Uuid, actor: Uuid, req: Request) -> Result<Value> {
    match req.operation.as_str() {
        "directory" => {
            let (skills, more) =
                directory(pool, tenant, &req.search, req.archived, req.offset).await?;
            Ok(json!({ "skills": skills, "more": more }))
        }
        "history" => {
            let (skills, more) = history(pool, tenant, &req.name, &req.id, req.offset).await?;
            Ok(json!({ "skills": skills, "more": more }))
        }
        "usage" => {
            let (uses, more) = usage(pool, tenant, &req.name, req.offset).await?;
            Ok(json!({ "uses": uses, "more": more }))
        }
        "list" => {
            let mut rows: Vec<Value> = sqlx::query_scalar(
                "SELECT jsonb_build_object('id',id,'name',name,
                'description',description,'revision',revision,'aliases',aliases) FROM agent_skills
                WHERE tenant_id=$1 AND NOT archived ORDER BY name,revision DESC LIMIT 21 OFFSET $2",
            )
            .bind(tenant)
            .bind(i64::from(req.offset))
            .fetch_all(pool)
            .await?;
            let more = rows.len() > 20;
            rows.truncate(20);
            Ok(json!({"skills":rows,"more":more}))
        }
        "get" => {
            let id: Uuid = req
                .id
                .parse()
                .map_err(|_| Error::Invalid("invalid skill ID".into()))?;
            sqlx::query_scalar(
                "SELECT to_jsonb(s)-'tenant_id' FROM agent_skills s WHERE tenant_id=$1 AND id=$2",
            )
            .bind(tenant)
            .bind(id)
            .fetch_optional(pool)
            .await?
            .ok_or(Error::NotFound("skill"))
        }
        "save" => {
            let draft = save(pool, tenant, actor, req).await?;
            Ok(json!({"id":draft.id,"version":draft.version,"revision":0}))
        }
        "publish" => {
            let row = publish(pool, tenant, actor, &req.name, &req.id, req.version).await?;
            Ok(json!({"id":row.id,"revision":row.revision}))
        }
        "archive" | "restore" => {
            let hide = req.operation == "archive";
            let count = set_archived(pool, tenant, &req.name, hide).await?;
            Ok(if hide {
                json!({"archived":count})
            } else {
                json!({"restored":count})
            })
        }
        _ => Err(Error::Invalid("unknown skill operation".into())),
    }
}

// Keep the job ID private to this request. Results are never exposed via WatchCredentialJob.
pub async fn discover(pool: &PgPool, tenant: Uuid, credential: &str) -> Result<Value> {
    let credential: Uuid = credential
        .parse()
        .map_err(|_| Error::Invalid("invalid MCP credential".into()))?;
    let id = Uuid::new_v4();
    let created = sqlx::query(
        "INSERT INTO credential_jobs(tenant_id,credential_id,id,kind,status,credential_version,expires_at)
        SELECT tenant_id,id,$3,'mcp_tools','queued',updated_at,now()+interval '5 minutes'
        FROM credentials WHERE tenant_id=$1 AND id=$2 AND type='mcpServer'",
    )
        .bind(tenant).bind(credential).bind(id).execute(pool).await?;
    if created.rows_affected() == 0 {
        return Err(Error::NotFound("MCP credential"));
    }
    for _ in 0..60 {
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        let (status, result, error): (String, Option<Value>, Option<String>) = sqlx::query_as(
            "SELECT j.status,j.mcp_tools,j.error FROM credential_jobs j JOIN credentials c
            ON c.tenant_id=j.tenant_id AND c.id=j.credential_id AND c.updated_at=j.credential_version
            WHERE j.tenant_id=$1 AND j.id=$2 AND j.expires_at>now()")
            .bind(tenant).bind(id).fetch_optional(pool).await?.ok_or(Error::NotFound("discovery job"))?;
        if let Some(result) = result {
            return Ok(result);
        }
        if status == "failed" {
            return Err(Error::Invalid(
                error.unwrap_or_else(|| "MCP discovery failed".into()),
            ));
        }
    }
    Err(Error::Invalid(
        "MCP discovery timed out; check the worker".into(),
    ))
}
