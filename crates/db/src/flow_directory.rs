use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{Postgres, Transaction, types::Json};

use crate::{DbError, PgPool, Result, RunStatus, Uuid, retention::FlowSettings, versions};

#[derive(Debug, sqlx::FromRow, Serialize)]
pub struct Folder {
    pub id: Uuid,
    pub parent_id: Option<Uuid>,
    pub name: String,
    pub path: Vec<String>,
    pub has_contents: bool,
}

#[derive(Debug, sqlx::FromRow, Serialize)]
pub struct Entry {
    pub id: Uuid,
    pub name: String,
    pub enabled: bool,
    pub updated_at: DateTime<Utc>,
    pub draft_version: i64,
    pub published_version: Option<i64>,
    #[serde(skip)]
    pub settings: Json<FlowSettings>,
    pub folder_id: Option<Uuid>,
    pub folder_path: Vec<String>,
    #[serde(skip)]
    pub folder_ancestors: Vec<Uuid>,
    pub subflow_count: i64,
    pub has_subflow_trigger: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(skip)]
    pub has_error_trigger: bool,
    #[serde(skip)]
    pub last_run_id: Option<Uuid>,
    #[serde(skip)]
    pub last_run_status: Option<RunStatus>,
    #[serde(skip)]
    pub last_run_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed_since: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_started_at: Option<DateTime<Utc>>,
    pub history_complete: bool,
    pub in_flight: bool,
}

pub async fn list(
    pool: &PgPool,
    tenant: Uuid,
    published: bool,
    include_calls: bool,
    include_activity: bool,
    production_only: bool,
) -> Result<Vec<Entry>> {
    Ok(sqlx::query_as(
        "WITH folders AS MATERIALIZED (SELECT * FROM rustmation_folder_tree($1))
         SELECT f.id, f.name, f.enabled, f.updated_at, f.draft_version, f.published_version, f.settings, f.icon,
                f.folder_id, coalesce(d.path, '{}') AS folder_path,
                coalesce(d.ancestors, '{}') AS folder_ancestors,
                CASE WHEN $3 THEN (SELECT count(*) FROM rustmation_flow_call_targets(g.definition))
                     ELSE 0 END AS subflow_count,
                coalesce(g.definition @? '$.nodes[*] ? (@.type == \"trigger.subflow\")', false) AS has_subflow_trigger,
                coalesce(g.definition @? '$.nodes[*] ? (@.type == \"trigger.error\")', false) AS has_error_trigger,
                r.id AS last_run_id, r.status AS last_run_status,
                coalesce(r.finished_at, r.started_at, r.created_at) AS last_run_at,
                CASE WHEN $4 THEN greatest(f.created_at, f.activity_since) END AS observed_since,
                latest.started_at AS last_started_at,
                ($4 AND f.activity_since <= f.created_at) AS history_complete,
                ($4 AND EXISTS (
                    SELECT 1 FROM runs WHERE tenant_id = $1 AND flow_id = f.id AND agent_preview IS NULL
                      AND status IN ('queued', 'running', 'waiting') AND (NOT $5 OR mode = 'trigger')
                )) AS in_flight
         FROM flows f
         LEFT JOIN folders d ON d.id = f.folder_id
         LEFT JOIN flow_versions v ON $2 AND v.tenant_id = $1 AND v.flow_id = f.id
              AND v.version = f.published_version
         CROSS JOIN LATERAL (SELECT CASE WHEN $2 THEN v.definition ELSE f.definition END AS definition) g
         LEFT JOIN LATERAL (
             SELECT id, status, created_at, started_at, finished_at FROM runs
             WHERE tenant_id = $1 AND flow_id = f.id AND agent_preview IS NULL ORDER BY created_at DESC LIMIT 1
         ) r ON true
         LEFT JOIN flow_activity a ON $4 AND a.tenant_id = $1 AND a.flow_id = f.id
         LEFT JOIN LATERAL (
             SELECT greatest(
                CASE WHEN $5 THEN a.last_production_start ELSE a.last_start END,
                CASE WHEN $5 THEN (
                    SELECT started_at FROM runs WHERE tenant_id = $1 AND flow_id = f.id
                      AND started_at IS NOT NULL AND mode = 'trigger' ORDER BY started_at DESC LIMIT 1
                ) ELSE (
                    SELECT started_at FROM runs WHERE tenant_id = $1 AND flow_id = f.id
                      AND agent_preview IS NULL AND started_at IS NOT NULL ORDER BY started_at DESC LIMIT 1
                ) END
             ) AS started_at WHERE $4
         ) latest ON true
         WHERE f.tenant_id = $1 AND f.package_name IS NULL AND f.archive_id IS NULL ORDER BY lower(f.name), f.id",
    )
    .bind(tenant)
    .bind(published)
    .bind(include_calls)
    .bind(include_activity)
    .bind(production_only)
    .fetch_all(pool)
    .await?)
}

#[derive(Debug, Clone, Copy, Serialize, sqlx::Type, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum TargetStatus {
    Available,
    Unavailable,
    Unpublished,
    MissingTrigger,
}

#[derive(Debug, sqlx::FromRow, Serialize)]
pub struct Subflow {
    pub id: Option<Uuid>,
    pub name: Option<String>,
    pub folder_path: Vec<String>,
    pub status: TargetStatus,
    pub call_sites: i64,
    pub subflow_count: i64,
}

pub async fn subflows(
    pool: &PgPool,
    tenant: Uuid,
    id: Uuid,
    published: bool,
    offset: i64,
    limit: i64,
) -> Result<Vec<Subflow>> {
    Ok(sqlx::query_as(
        "WITH page AS MATERIALIZED (
             SELECT target.id, target.name, target.folder_id, calls.call_sites,
                    target.published_version, calls.target,
                    CASE WHEN $3 THEN target_version.definition ELSE target.definition END AS definition
             FROM flows source
             LEFT JOIN flow_versions source_version ON $3 AND source_version.tenant_id = $1
                  AND source_version.flow_id = source.id AND source_version.version = source.published_version
             CROSS JOIN LATERAL rustmation_flow_call_targets(
                 CASE WHEN $3 THEN source_version.definition ELSE source.definition END
             ) calls
              LEFT JOIN flows target ON target.tenant_id = $1
                 AND target.id = CASE WHEN pg_input_is_valid(calls.target, 'uuid') THEN calls.target::uuid END
                 AND target.package_name IS NULL AND target.archive_id IS NULL
             LEFT JOIN flow_versions target_version ON $3 AND target_version.tenant_id = $1
                  AND target_version.flow_id = target.id AND target_version.version = target.published_version
              WHERE source.tenant_id = $1 AND source.id = $2 AND source.package_name IS NULL
             ORDER BY lower(target.name) NULLS LAST, calls.target LIMIT $5 OFFSET $4
         )
         SELECT p.id, p.name, coalesce(d.path, '{}') AS folder_path, p.call_sites,
                CASE WHEN p.id IS NULL THEN 'unavailable'
                     WHEN $3 AND p.published_version IS NULL THEN 'unpublished'
                     WHEN trigger.present THEN 'available'
                     ELSE 'missing_trigger' END AS status,
                CASE WHEN trigger.present THEN (SELECT count(*) FROM rustmation_flow_call_targets(p.definition))
                     ELSE 0 END AS subflow_count
         FROM page p LEFT JOIN rustmation_folder_tree($1) d ON d.id = p.folder_id
         CROSS JOIN LATERAL (
             SELECT p.definition @? '$.nodes[*] ? (@.type == \"trigger.subflow\")' AS present
         ) trigger
         ORDER BY lower(p.name) NULLS LAST, p.target",
    )
    .bind(tenant)
    .bind(id)
    .bind(published)
    .bind(offset)
    .bind(limit)
    .fetch_all(pool)
    .await?)
}

pub async fn folders(pool: &PgPool, tenant: Uuid) -> Result<Vec<Folder>> {
    Ok(sqlx::query_as(
        "SELECT d.id, d.parent_id, d.name, d.path,
                (EXISTS (SELECT 1 FROM flows f WHERE f.tenant_id = $1 AND f.folder_id = d.id)
                 OR EXISTS (SELECT 1 FROM flow_folders f WHERE f.tenant_id = $1 AND f.parent_id = d.id))
                    AS has_contents
         FROM rustmation_folder_tree($1) d ORDER BY lower(d.name), d.name, d.id",
    )
    .bind(tenant)
    .fetch_all(pool)
    .await?)
}

pub async fn folder_for_flow(pool: &PgPool, tenant: Uuid, flow: Uuid) -> Result<Option<Folder>> {
    Ok(sqlx::query_as(
        "SELECT d.id, d.parent_id, d.name, d.path, true AS has_contents FROM flows f
         JOIN rustmation_folder_tree($1) d ON d.id = f.folder_id
         WHERE f.tenant_id = $1 AND f.id = $2",
    )
    .bind(tenant)
    .bind(flow)
    .fetch_optional(pool)
    .await?)
}

pub async fn tags(pool: &PgPool, tenant: Uuid) -> Result<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT tag FROM (
             SELECT DISTINCT jsonb_array_elements_text(settings->'tags') AS tag
             FROM flows WHERE tenant_id = $1
         ) tags ORDER BY lower(tag), tag",
    )
    .bind(tenant)
    .fetch_all(pool)
    .await?)
}

pub(crate) async fn lock_folders(tx: &mut Transaction<'_, Postgres>, tenant: Uuid) -> Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('rustmation.flow_folders:' || $1::uuid::text, 0))")
        .bind(tenant)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

pub(crate) async fn legacy_folder(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    name: &str,
) -> Result<Uuid> {
    lock_folders(tx, tenant).await?;
    Ok(sqlx::query_scalar(
        "INSERT INTO flow_folders (tenant_id, name) VALUES ($1, $2)
         ON CONFLICT (tenant_id, parent_id, name) DO UPDATE SET name = excluded.name RETURNING id",
    )
    .bind(tenant)
    .bind(name)
    .fetch_one(&mut **tx)
    .await?)
}

pub(crate) async fn require_folder(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    folder: Option<Uuid>,
) -> Result<()> {
    if let Some(id) = folder {
        let exists = sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM flow_folders WHERE tenant_id = $1 AND id = $2 FOR KEY SHARE",
        )
        .bind(tenant)
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?
        .is_some();
        if !exists {
            return Err(DbError::FolderNotFound);
        }
    }
    Ok(())
}

pub async fn save_folder(
    pool: &PgPool,
    tenant: Uuid,
    id: Option<Uuid>,
    parent: Option<Uuid>,
    name: Option<&str>,
) -> Result<Folder> {
    let mut tx = pool.begin().await?;
    lock_folders(&mut tx, tenant).await?;
    require_folder(&mut tx, tenant, parent).await?;
    let id: Uuid = match id {
        None => sqlx::query_scalar(
            "INSERT INTO flow_folders (tenant_id, parent_id, name) VALUES ($1, $2, $3) RETURNING id",
        )
        .bind(tenant)
        .bind(parent)
        .bind(name)
        .fetch_one(&mut *tx)
        .await?,
        Some(id) => {
            let cycle = sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT 1 FROM rustmation_folder_tree($1) WHERE id = $2 AND $3 = ANY(ancestors))",
            )
            .bind(tenant)
            .bind(parent)
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
            if cycle {
                return Err(DbError::FolderCycle);
            }
            sqlx::query_scalar(
                "UPDATE flow_folders SET name = coalesce($4, name), parent_id = $3
                 WHERE tenant_id = $1 AND id = $2 RETURNING id",
            )
            .bind(tenant)
            .bind(id)
            .bind(parent)
            .bind(name)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(DbError::FolderNotFound)?
        }
    };
    let folder = sqlx::query_as(
        "SELECT d.id, d.parent_id, d.name, d.path,
                (EXISTS (SELECT 1 FROM flows f WHERE f.tenant_id = $1 AND f.folder_id = d.id)
                 OR EXISTS (SELECT 1 FROM flow_folders f WHERE f.tenant_id = $1 AND f.parent_id = d.id))
                    AS has_contents
         FROM rustmation_folder_tree($1) d WHERE d.id = $2",
    )
    .bind(tenant)
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(folder)
}

pub async fn delete_folder(pool: &PgPool, tenant: Uuid, id: Uuid) -> Result<()> {
    let mut tx = pool.begin().await?;
    lock_folders(&mut tx, tenant).await?;
    let deleted = sqlx::query("DELETE FROM flow_folders WHERE tenant_id = $1 AND id = $2")
        .bind(tenant)
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(|error| match &error {
            sqlx::Error::Database(db) if db.is_foreign_key_violation() => DbError::FolderNotEmpty,
            _ => error.into(),
        })?;
    if deleted.rows_affected() == 0 {
        return Err(DbError::FolderNotFound);
    }
    tx.commit().await?;
    Ok(())
}

pub async fn move_flows(
    pool: &PgPool,
    tenant: Uuid,
    ids: &[Uuid],
    folder: Option<Uuid>,
) -> Result<bool> {
    let mut tx = pool.begin().await?;
    lock_folders(&mut tx, tenant).await?;
    require_folder(&mut tx, tenant, folder).await?;
    let updated = sqlx::query(
        "UPDATE flows SET folder_id = $3
          WHERE tenant_id = $1 AND id = ANY($2) AND package_name IS NULL AND archive_id IS NULL",
    )
    .bind(tenant)
    .bind(ids)
    .bind(folder)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() != ids.len() as u64 {
        return Ok(false);
    }
    tx.commit().await?;
    Ok(true)
}

#[derive(PartialEq, Eq)]
pub enum TagUpdate {
    Saved,
    Missing,
    Conflict,
}

pub async fn update_icon(
    pool: &PgPool,
    tenant: Uuid,
    id: Uuid,
    icon: Option<&str>,
    actor: Option<Uuid>,
) -> Result<bool> {
    let mut tx = pool.begin().await?;
    let current = sqlx::query_scalar::<_, Option<String>>(
        "SELECT icon FROM flows WHERE tenant_id = $1 AND id = $2
          AND package_name IS NULL AND archive_id IS NULL FOR UPDATE",
    )
    .bind(tenant)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(current) = current else {
        return Ok(false);
    };
    if current.as_deref() != icon {
        sqlx::query("UPDATE flows SET icon = $3 WHERE tenant_id = $1 AND id = $2")
            .bind(tenant)
            .bind(id)
            .bind(icon)
            .execute(&mut *tx)
            .await?;
        crate::team::audit(
            &mut *tx,
            tenant,
            actor,
            "flow.icon.update",
            Some(id),
            &serde_json::json!({ "icon": icon }),
        )
        .await?;
    }
    tx.commit().await?;
    Ok(true)
}

pub async fn update_tags(
    pool: &PgPool,
    tenant: Uuid,
    id: Uuid,
    expected: i64,
    tags: &[String],
    actor: Option<Uuid>,
) -> Result<TagUpdate> {
    let mut tx = pool.begin().await?;
    let Some((version, current)) = sqlx::query_as::<_, (i64, Option<Json<Vec<String>>>)>(
        "SELECT draft_version, settings->'tags' FROM flows WHERE tenant_id = $1 AND id = $2 AND package_release_id IS NULL AND archive_id IS NULL FOR UPDATE",
    )
    .bind(tenant)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await? else {
        return Ok(TagUpdate::Missing);
    };
    if version != expected {
        return Ok(TagUpdate::Conflict);
    }
    if current.as_ref().map_or(&[][..], |tags| tags.0.as_slice()) != tags {
        let flow = sqlx::query_as(
            "UPDATE flows SET settings = CASE WHEN $3::jsonb = '[]' THEN settings - 'tags'
                                              ELSE jsonb_set(settings, '{tags}', $3) END,
                 draft_version = draft_version + 1,
                 updated_at = greatest(clock_timestamp(), updated_at + interval '1 microsecond')
             WHERE tenant_id = $1 AND id = $2
              RETURNING id, tenant_id, name, definition, enabled, settings, updated_at, draft_version, published_version, archived_at, icon",
        )
        .bind(tenant)
        .bind(id)
        .bind(Json(tags))
        .fetch_one(&mut *tx)
        .await?;
        versions::record(
            &mut tx,
            &flow,
            &versions::Edit {
                actor,
                message: "Update flow tags",
                ..Default::default()
            },
        )
        .await?;
    }
    tx.commit().await?;
    Ok(TagUpdate::Saved)
}
