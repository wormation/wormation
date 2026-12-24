use serde::Serialize;
use serde_json::json;
use sqlx::{PgExecutor, Postgres, Transaction};

use super::{Error, Result, Table, catalog, set_timeouts};
use crate::{PgPool, Uuid, team};

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct Folder {
    pub id: Uuid,
    pub parent_id: Option<Uuid>,
    pub name: String,
    pub path: Vec<String>,
    pub has_contents: bool,
}

pub struct Directory {
    pub tables: Vec<Table>,
    pub folders: Vec<Folder>,
}

async fn folders<'a>(
    executor: impl PgExecutor<'a>,
    tenant: Uuid,
    id: Option<Uuid>,
    offset: i64,
    limit: Option<i64>,
) -> Result<Vec<Folder>> {
    Ok(sqlx::query_as(
        "WITH RECURSIVE tree AS (
             SELECT id, parent_id, name, ARRAY[name] AS path
             FROM internal_table_folders WHERE tenant_id = $1 AND parent_id IS NULL
             UNION ALL
             SELECT f.id, f.parent_id, f.name, t.path || f.name
             FROM tree t JOIN internal_table_folders f ON f.parent_id = t.id
             WHERE f.tenant_id = $1
         )
         SELECT t.*, (
             EXISTS (SELECT 1 FROM internal_table_folders f WHERE f.tenant_id = $1 AND f.parent_id = t.id)
             OR EXISTS (SELECT 1 FROM internal_tables i WHERE i.tenant_id = $1 AND i.folder_id = t.id)
         ) AS has_contents
         FROM tree t WHERE ($2::uuid IS NULL OR t.id = $2)
         ORDER BY lower(t.name), t.name, t.id LIMIT $4 OFFSET $3",
    )
    .bind(tenant)
    .bind(id)
    .bind(offset)
    .bind(limit)
    .fetch_all(executor)
    .await?)
}

pub async fn directory(pool: &PgPool, tenant: Uuid, search: &str) -> Result<Directory> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    set_timeouts(&mut tx).await?;
    let tables = catalog::tables(&mut *tx, tenant, search).await?;
    let folders = folders(&mut *tx, tenant, None, 0, None).await?;
    tx.commit().await?;
    Ok(Directory { tables, folders })
}

pub async fn folder_page(
    pool: &PgPool,
    tenant: Uuid,
    offset: i64,
    limit: i64,
) -> Result<Vec<Folder>> {
    folders(pool, tenant, None, offset, Some(limit)).await
}

pub(super) async fn require_folder(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    id: Option<Uuid>,
) -> Result<()> {
    if let Some(id) = id {
        sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM internal_table_folders WHERE tenant_id = $1 AND id = $2 FOR KEY SHARE",
        )
        .bind(tenant)
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::Missing("folder"))?;
    }
    Ok(())
}

/// A missing name on an existing folder changes placement only.
pub async fn save_folder(
    pool: &PgPool,
    tenant: Uuid,
    actor: Option<Uuid>,
    id: Option<Uuid>,
    parent_id: Option<Uuid>,
    name: Option<&str>,
) -> Result<Folder> {
    let name = name.map(str::trim);
    if (id.is_none() && name.is_none())
        || name.is_some_and(|name| {
            name.is_empty() || name.chars().count() > 120 || name.contains('\0')
        })
    {
        return Err(Error::Invalid(
            "provide a folder name of 1–120 characters".into(),
        ));
    }
    let mut tx = pool.begin().await?;
    catalog::lock_catalog(&mut tx, tenant).await?;
    require_folder(&mut tx, tenant, parent_id).await?;
    let (id, action): (Uuid, _) = if let Some(id) = id {
        let cycle: bool = sqlx::query_scalar(
            "WITH RECURSIVE parents AS (
                 SELECT id, parent_id FROM internal_table_folders WHERE tenant_id = $1 AND id = $2
                 UNION ALL
                 SELECT f.id, f.parent_id FROM parents p
                 JOIN internal_table_folders f ON f.id = p.parent_id WHERE f.tenant_id = $1
             )
             SELECT EXISTS (SELECT 1 FROM parents WHERE id = $3)",
        )
        .bind(tenant)
        .bind(parent_id)
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
        if cycle {
            return Err(Error::Invalid(
                "a folder cannot be moved into itself or a subfolder".into(),
            ));
        }
        let saved = sqlx::query_scalar(
            "UPDATE internal_table_folders SET parent_id = $3, name = coalesce($4, name)
             WHERE tenant_id = $1 AND id = $2 RETURNING id",
        )
        .bind(tenant)
        .bind(id)
        .bind(parent_id)
        .bind(name)
        .fetch_optional(&mut *tx)
        .await
        .map_err(folder_conflict)?
        .ok_or(Error::Missing("folder"))?;
        (
            saved,
            if name.is_some() {
                "table.folder.update"
            } else {
                "table.folder.move"
            },
        )
    } else {
        let saved = sqlx::query_scalar(
            "INSERT INTO internal_table_folders (tenant_id, parent_id, name) VALUES ($1, $2, $3)
             RETURNING id",
        )
        .bind(tenant)
        .bind(parent_id)
        .bind(name)
        .fetch_one(&mut *tx)
        .await
        .map_err(folder_conflict)?;
        (saved, "table.folder.create")
    };
    let folder = folders(&mut *tx, tenant, Some(id), 0, Some(1))
        .await?
        .pop()
        .ok_or(Error::Missing("folder"))?;
    team::audit(
        &mut *tx,
        tenant,
        actor,
        action,
        Some(id),
        &json!({"parent_id": parent_id}),
    )
    .await?;
    tx.commit().await?;
    Ok(folder)
}

fn folder_conflict(error: sqlx::Error) -> Error {
    match &error {
        sqlx::Error::Database(db) if db.is_unique_violation() => {
            Error::Conflict("that parent already has a folder with this name".into())
        }
        _ => error.into(),
    }
}

pub async fn delete_folder(
    pool: &PgPool,
    tenant: Uuid,
    actor: Option<Uuid>,
    id: Uuid,
) -> Result<()> {
    let mut tx = pool.begin().await?;
    catalog::lock_catalog(&mut tx, tenant).await?;
    let deleted =
        sqlx::query("DELETE FROM internal_table_folders WHERE tenant_id = $1 AND id = $2")
            .bind(tenant)
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(|error| match &error {
                sqlx::Error::Database(db) if db.is_foreign_key_violation() => Error::Conflict(
                    "move the tables and subfolders out before deleting this folder".into(),
                ),
                _ => error.into(),
            })?;
    if deleted.rows_affected() == 0 {
        return Err(Error::Missing("folder"));
    }
    team::audit(
        &mut *tx,
        tenant,
        actor,
        "table.folder.delete",
        Some(id),
        &json!(null),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn move_table(
    pool: &PgPool,
    tenant: Uuid,
    actor: Option<Uuid>,
    id: Uuid,
    folder_id: Option<Uuid>,
) -> Result<Table> {
    let mut tx = pool.begin().await?;
    catalog::lock_catalog(&mut tx, tenant).await?;
    require_folder(&mut tx, tenant, folder_id).await?;
    let mut table: Table = sqlx::query_as(
        "SELECT id, name, revision, icon, folder_id, next_column, row_count
         FROM internal_tables WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(Error::Missing("table"))?;
    if table.folder_id != folder_id {
        sqlx::query("UPDATE internal_tables SET folder_id = $3 WHERE tenant_id = $1 AND id = $2")
            .bind(tenant)
            .bind(id)
            .bind(folder_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| catalog::table_name_error(e, &table.name, folder_id))?;
        team::audit(
            &mut *tx,
            tenant,
            actor,
            "table.move",
            Some(id),
            &json!({"folder_id": folder_id}),
        )
        .await?;
        table.folder_id = folder_id;
    }
    tx.commit().await?;
    Ok(table)
}
