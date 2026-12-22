//! Folders organize the skill directory. Placement lives on the draft row and
//! never changes its version, so moving a skill cannot conflict with an edit.
use super::{Error, PgPool, Result, Uuid};
use sqlx::{Postgres, Transaction};

#[derive(Debug, serde::Serialize, sqlx::FromRow)]
pub struct Folder {
    pub id: Uuid,
    pub parent_id: Option<Uuid>,
    pub name: String,
    pub path: Vec<String>,
    /// Counts archived skills too, because they keep their folder.
    pub has_contents: bool,
}

const MISSING: Error = Error::NotFound("skill folder");

macro_rules! select_folders {
    ($suffix:literal) => {
        concat!(
            "SELECT d.id,d.parent_id,d.name,d.path,
             (EXISTS (SELECT 1 FROM agent_skills s WHERE s.tenant_id=$1 AND s.folder_id=d.id)
              OR EXISTS (SELECT 1 FROM agent_skill_folders f WHERE f.tenant_id=$1 AND f.parent_id=d.id))
              AS has_contents
             FROM agent_skill_folder_tree($1) d ",
            $suffix
        )
    };
}

pub async fn list(pool: &PgPool, tenant: Uuid) -> Result<Vec<Folder>> {
    Ok(
        sqlx::query_as(select_folders!("ORDER BY lower(d.name),d.name,d.id"))
            .bind(tenant)
            .fetch_all(pool)
            .await?,
    )
}

async fn lock(tx: &mut Transaction<'_, Postgres>, tenant: Uuid) -> Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('wormation.agent_skill_folders:' || $1::uuid::text, 0))")
        .bind(tenant)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// Locks the folder row, so a concurrent deletion waits and then fails.
pub(super) async fn require(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    folder: Option<Uuid>,
) -> Result<()> {
    let Some(id) = folder else { return Ok(()) };
    sqlx::query("SELECT 1 FROM agent_skill_folders WHERE tenant_id=$1 AND id=$2 FOR KEY SHARE")
        .bind(tenant)
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?
        .map(|_| ())
        .ok_or(MISSING)
}

/// Creates a folder without an ID. A missing name keeps the current one.
pub async fn save(
    pool: &PgPool,
    tenant: Uuid,
    id: Option<Uuid>,
    parent: Option<Uuid>,
    name: Option<&str>,
) -> Result<Folder> {
    let name = name.map(str::trim);
    if name.map_or(id.is_none(), |n| {
        n.is_empty() || n.chars().count() > 120 || n.contains('\0')
    }) {
        return Err(Error::Invalid(
            "provide a folder name of 1–120 characters".into(),
        ));
    }
    let mut tx = pool.begin().await?;
    lock(&mut tx, tenant).await?;
    require(&mut tx, tenant, parent).await?;
    let saved: std::result::Result<Option<Uuid>, sqlx::Error> = if let Some(id) = id {
        let cycle: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM agent_skill_folder_tree($1) WHERE id=$2 AND $3=ANY(ancestors))",
        )
        .bind(tenant)
        .bind(parent)
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
        if cycle {
            return Err(Error::Invalid(
                "a folder cannot be moved inside itself or one of its subfolders".into(),
            ));
        }
        sqlx::query_scalar(
            "UPDATE agent_skill_folders SET parent_id=$3,name=coalesce($4,name)
             WHERE tenant_id=$1 AND id=$2 RETURNING id",
        )
        .bind(tenant)
        .bind(id)
        .bind(parent)
        .bind(name)
        .fetch_optional(&mut *tx)
        .await
    } else {
        sqlx::query_scalar(
            "INSERT INTO agent_skill_folders(tenant_id,parent_id,name) VALUES ($1,$2,$3) RETURNING id",
        )
        .bind(tenant)
        .bind(parent)
        .bind(name)
        .fetch_optional(&mut *tx)
        .await
    };
    let id = saved
        .map_err(|e| {
            if e.as_database_error()
                .is_some_and(|db| db.is_unique_violation())
            {
                Error::AlreadyExists("a folder with that name already exists here")
            } else {
                e.into()
            }
        })?
        .ok_or(MISSING)?;
    let folder = sqlx::query_as(select_folders!("WHERE d.id=$2"))
        .bind(tenant)
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(folder)
}

pub async fn delete(pool: &PgPool, tenant: Uuid, id: Uuid) -> Result<()> {
    let mut tx = pool.begin().await?;
    lock(&mut tx, tenant).await?;
    let deleted = sqlx::query("DELETE FROM agent_skill_folders WHERE tenant_id=$1 AND id=$2")
        .bind(tenant)
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(|e| {
            if e.as_database_error()
                .is_some_and(|db| db.is_foreign_key_violation())
            {
                Error::Conflict(
                    "move the skills and subfolders out before deleting this folder. Archived skills also count",
                )
            } else {
                e.into()
            }
        })?;
    if deleted.rows_affected() == 0 {
        return Err(MISSING);
    }
    tx.commit().await?;
    Ok(())
}

/// Moves a skill, found by name or any of its revision IDs. No folder unfiles it.
pub async fn move_skill(
    pool: &PgPool,
    tenant: Uuid,
    name: &str,
    id: &str,
    folder: Option<Uuid>,
) -> Result<()> {
    let id = super::optional_id(id)?;
    let mut tx = pool.begin().await?;
    lock(&mut tx, tenant).await?;
    require(&mut tx, tenant, folder).await?;
    let moved = sqlx::query(
        "UPDATE agent_skills SET folder_id=$4 WHERE tenant_id=$1 AND revision=0
         AND name=CASE WHEN $2::uuid IS NULL THEN $3
         ELSE (SELECT name FROM agent_skills WHERE tenant_id=$1 AND id=$2) END",
    )
    .bind(tenant)
    .bind(id)
    .bind(name)
    .bind(folder)
    .execute(&mut *tx)
    .await?;
    if moved.rows_affected() == 0 {
        return Err(Error::NotFound("skill"));
    }
    tx.commit().await?;
    Ok(())
}
