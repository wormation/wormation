use crate::{Error, Result};
use serde_json::{Value, json};
use std::collections::HashMap;
use wormation_db::{PgPool, Uuid};

pub mod folders;
#[cfg(test)]
mod tests;
pub mod upload;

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
    /// Only the draft has a folder. Published revisions never do.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder_id: Option<Uuid>,
    /// Filled when reading the history.
    #[sqlx(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub folder_path: Vec<String>,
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
    pub folder_id: Option<Uuid>,
    pub folder_path: Vec<String>,
}

/// The default covers every folder.
#[derive(Default, Clone, Copy)]
pub struct Location {
    pub folder: Option<Uuid>,
    pub subfolders: bool,
    pub unfiled: bool,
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
    /// directory, history, usage, list (flat), get, save, publish, archive, restore,
    /// folders, save_folder, delete_folder, move or preview_upload.
    pub operation: String,
    /// preview_upload only: .skill, .zip or SKILL.md and its standard base64 bytes.
    pub filename: String,
    pub content_base64: String,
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
    /// Directory: list this folder. Save: place a new skill. Move: destination, omit for
    /// Unfiled. Save_folder and delete_folder: the folder, omit to create one.
    #[schemars(with = "Option<String>")]
    pub folder_id: Option<Uuid>,
    /// Save_folder: the parent, omit for the top level.
    #[schemars(with = "Option<String>")]
    pub parent_id: Option<Uuid>,
    /// Directory: with folder_id, also list its subfolders.
    pub include_subfolders: bool,
    /// Directory: list only skills without a folder.
    pub unfiled: bool,
}

impl Request {
    pub fn writes(&self) -> bool {
        !matches!(
            self.operation.as_str(),
            "get" | "list" | "directory" | "history" | "usage" | "folders" | "preview_upload"
        )
    }
}

pub(crate) fn valid_name(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn optional_id(id: &str) -> Result<Option<Uuid>> {
    if id.is_empty() {
        return Ok(None);
    }
    id.parse()
        .map(Some)
        .map_err(|_| Error::Invalid("invalid skill ID".into()))
}

pub async fn directory(
    pool: &PgPool,
    tenant: Uuid,
    search: &str,
    archived: bool,
    offset: u32,
    location: Location,
) -> Result<(Vec<Summary>, bool)> {
    if location.unfiled && location.folder.is_some() {
        return Err(Error::Invalid("select a folder or Unfiled".into()));
    }
    Ok(page(
        sqlx::query_as(
            "WITH folders AS MATERIALIZED (
            SELECT id,path,ancestors FROM agent_skill_folder_tree($1)
        ), drafts AS (
            SELECT s.*,coalesce(f.path,'{}') AS folder_path
            FROM agent_skills s LEFT JOIN folders f ON f.id=s.folder_id
            WHERE s.tenant_id=$1 AND s.revision=0 AND s.archived=$2
            AND (strpos(lower(s.name),lower($3))>0 OR strpos(lower(s.description),lower($3))>0
                 OR strpos(lower(array_to_string(f.path,' › ')),lower($3))>0)
            AND ($5::uuid IS NULL OR s.folder_id=$5 OR ($6 AND $5=ANY(f.ancestors)))
            AND (NOT $7 OR s.folder_id IS NULL)
            ORDER BY s.name,s.id LIMIT 21 OFFSET $4
        ), counts AS (
            SELECT name,count(DISTINCT flow_id)::int AS flows FROM agent_skill_usage
            WHERE tenant_id=$1 AND name IN (SELECT name FROM drafts) GROUP BY name
        )
        SELECT d.id,d.name,d.description,coalesce(p.revision,0) AS latest,
        (d.description,d.instructions,d.aliases,d.purposes) IS DISTINCT FROM
        (p.description,p.instructions,p.aliases,p.purposes) AS changed,
        coalesce(c.flows,0) AS flows,greatest(d.updated_at,p.updated_at) AS updated_at,
        d.folder_id,d.folder_path
        FROM drafts d LEFT JOIN counts c USING(name)
        LEFT JOIN LATERAL (SELECT * FROM agent_skills WHERE tenant_id=$1 AND name=d.name
            AND revision>0 ORDER BY revision DESC LIMIT 1) p ON true ORDER BY d.name,d.id",
        )
        .bind(tenant)
        .bind(archived)
        .bind(search.trim())
        .bind(i64::from(offset))
        .bind(location.folder)
        .bind(location.subfolders)
        .bind(location.unfiled)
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
    let id = optional_id(id)?;
    Ok(page(
        sqlx::query_as(
            "SELECT s.*,coalesce((SELECT path FROM agent_skill_folder_tree($1) f
             WHERE f.id=s.folder_id),'{}') AS folder_path
         FROM agent_skills s WHERE tenant_id=$1 AND name=CASE WHEN $2::uuid IS NULL THEN $3
         ELSE (SELECT name FROM agent_skills WHERE tenant_id=$1 AND id=$2) END
         ORDER BY (revision=0) DESC, revision DESC LIMIT 21 OFFSET $4",
        )
        .bind(tenant)
        .bind(id)
        .bind(name)
        .bind(i64::from(offset))
        .fetch_all(pool)
        .await?,
    ))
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

const PLACED: Error = Error::Conflict("The skill already exists. Move it to change its folder.");

pub fn validate_text(name: &str, description: &str, instructions: &str) -> Result<()> {
    if !valid_name(name) {
        return Err(Error::Invalid(
            "Use 1–64 ASCII letters, digits, underscores or hyphens for the skill name.".into(),
        ));
    }
    if description.trim().is_empty() || description.contains('\0') {
        return Err(Error::Invalid(
            "Provide a nonblank description without NUL.".into(),
        ));
    }
    let length = description.chars().count();
    if length > 1024 {
        return Err(Error::Invalid(format!(
            "The description has {length} characters. Shorten it to 1,024 characters or fewer."
        )));
    }
    if instructions.trim().is_empty() || instructions.len() > 16384 || instructions.contains('\0') {
        return Err(Error::Invalid(
            "Provide Markdown instructions of up to 16,384 UTF-8 bytes without NUL.".into(),
        ));
    }
    Ok(())
}

pub(crate) fn validate(req: &mut Request) -> Result<()> {
    validate_text(&req.name, &req.description, &req.instructions)?;
    req.aliases.sort();
    if req.aliases.len() > 15
        || req
            .aliases
            .iter()
            .any(|a| !valid_name(a) || a == "load_skill")
        || req.aliases.windows(2).any(|p| p[0] == p[1])
        || req
            .purposes
            .iter()
            .any(|(a, p)| !req.aliases.contains(a) || p.len() > 512 || p.contains('\0'))
    {
        return Err(Error::Invalid("Use up to 15 unique tool aliases of 1–64 letters, digits, underscores or hyphens. Reserve load_skill and limit each tool purpose to 512 UTF-8 bytes without NUL.".into()));
    }
    Ok(())
}

pub async fn save(pool: &PgPool, tenant: Uuid, actor: Uuid, mut req: Request) -> Result<Skill> {
    validate(&mut req)?;
    let purposes = sqlx::types::Json(req.purposes);
    if let Some(version) = req.version
        && (version != 0 || !req.id.is_empty())
    {
        if req.folder_id.is_some() {
            return Err(PLACED);
        }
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
    let mut tx = pool.begin().await?;
    folders::require(&mut tx, tenant, req.folder_id).await?;
    // Legacy callers save by name. Versioned callers must never overwrite on create.
    let saved = sqlx::query_as(
        "INSERT INTO agent_skills(tenant_id,name,revision,description,instructions,aliases,actor,purposes,folder_id)
         VALUES ($1,$2,0,$3,$4,$5,$6,$7,$9) ON CONFLICT(tenant_id,name,revision) DO UPDATE SET
         description=excluded.description,instructions=excluded.instructions,aliases=excluded.aliases,
         purposes=excluded.purposes,version=agent_skills.version+1,actor=excluded.actor,
         updated_at=now(),archived=false WHERE $8 AND $9::uuid IS NULL RETURNING *"
    ).bind(tenant).bind(req.name).bind(req.description).bind(req.instructions).bind(req.aliases)
        .bind(actor.to_string()).bind(purposes).bind(req.version.is_none())
        .bind(req.folder_id).fetch_optional(&mut *tx).await?
        .ok_or(if req.version.is_none() { PLACED } else {
            Error::Conflict("Skill name already in use, including archived skills. Choose a new name.")
        })?;
    tx.commit().await?;
    Ok(saved)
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
    if req.operation != "preview_upload"
        && (!req.filename.is_empty() || !req.content_base64.is_empty())
    {
        return Err(Error::Invalid("File input requires preview_upload.".into()));
    }
    match req.operation.as_str() {
        "preview_upload" => {
            use base64::{Engine, engine::general_purpose::STANDARD};
            if req.content_base64.len() > upload::MAX_ARCHIVE.div_ceil(3) * 4 {
                return Err(Error::Invalid("Skill archive exceeds 1 MiB.".into()));
            }
            let bytes = STANDARD
                .decode(req.content_base64)
                .map_err(|_| Error::Invalid("Expected base64 file content.".into()))?;
            Ok(json!(upload::preview(req.filename, bytes).await?))
        }
        "directory" => {
            let location = Location {
                folder: req.folder_id,
                subfolders: req.include_subfolders,
                unfiled: req.unfiled,
            };
            let (skills, more) = directory(
                pool,
                tenant,
                &req.search,
                req.archived,
                req.offset,
                location,
            )
            .await?;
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
        "folders" => Ok(json!({ "folders": folders::list(pool, tenant).await? })),
        "save_folder" => {
            let name = Some(req.name.as_str()).filter(|n| !n.is_empty());
            let folder = folders::save(pool, tenant, req.folder_id, req.parent_id, name).await?;
            Ok(json!({ "folder": folder }))
        }
        "delete_folder" => {
            let id = req
                .folder_id
                .ok_or_else(|| Error::Invalid("provide a folder_id".into()))?;
            folders::delete(pool, tenant, id).await?;
            Ok(json!({ "deleted": true }))
        }
        "move" => {
            folders::move_skill(pool, tenant, &req.name, &req.id, req.folder_id).await?;
            Ok(json!({ "moved": true }))
        }
        _ => Err(Error::Invalid("unknown skill operation".into())),
    }
}

pub async fn discover(pool: &PgPool, tenant: Uuid, credential: &str) -> Result<Value> {
    Ok(crate::mcp_servers::check(pool, tenant, credential)
        .await?
        .tools)
}
