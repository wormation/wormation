use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use sqlx::{Postgres, Transaction, types::Json};
use uuid::Uuid;
use wormation_credentials::Reference;
use wormation_engine::FlowDefinition;

use crate::retention::FlowSettings;
use crate::{PgPool, Result, versions};

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct FlowRow {
    pub id: Uuid,
    pub tenant_id: Uuid,
    pub name: String,
    pub definition: Json<FlowDefinition>,
    pub enabled: bool,
    pub settings: Json<FlowSettings>,
    pub updated_at: DateTime<Utc>,
    pub draft_version: i64,
    pub published_version: Option<i64>,
    pub archived_at: Option<DateTime<Utc>>,
    pub icon: Option<String>,
}

#[derive(sqlx::FromRow, serde::Serialize)]
pub struct Brief {
    pub id: Uuid,
    pub name: String,
    pub enabled: bool,
    pub updated_at: DateTime<Utc>,
    pub draft_version: i64,
    pub published_version: Option<i64>,
    pub folder_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

pub async fn list_page(pool: &PgPool, tenant: Uuid, offset: i64, limit: i64) -> Result<Vec<Brief>> {
    Ok(sqlx::query_as(
        "SELECT id, name, enabled, updated_at, draft_version, published_version, folder_id, icon FROM flows WHERE tenant_id = $1 AND package_name IS NULL AND archive_id IS NULL
         ORDER BY lower(name), id LIMIT $3 OFFSET $2",
    )
    .bind(tenant)
    .bind(offset)
    .bind(limit)
    .fetch_all(pool)
    .await?)
}

/// Only public contract fields from published, non-package child flows.
#[derive(sqlx::FromRow)]
pub struct ChildContract {
    pub id: Uuid,
    pub name: String,
    pub version: i64,
    pub config: Json<serde_json::Value>,
}

pub async fn child_contracts(
    pool: &PgPool,
    tenant: Uuid,
    offset: i64,
    limit: i64,
) -> Result<Vec<ChildContract>> {
    Ok(sqlx::query_as(
        "SELECT f.id, v.name, v.version, coalesce(n->'config','null'::jsonb) AS config
         FROM flows f JOIN flow_versions v ON v.tenant_id=f.tenant_id AND v.flow_id=f.id
              AND v.version=f.published_version
         CROSS JOIN LATERAL jsonb_array_elements(v.definition->'nodes') n
         WHERE f.tenant_id=$1 AND f.package_name IS NULL AND f.archive_id IS NULL
           AND n->>'type'='trigger.subflow' AND (n->>'disabled') IS DISTINCT FROM 'true'
         ORDER BY lower(v.name),f.id,n->>'id' LIMIT $3 OFFSET $2",
    )
    .bind(tenant)
    .bind(offset)
    .bind(limit)
    .fetch_all(pool)
    .await?)
}

pub async fn get(pool: &PgPool, tenant_id: Uuid, id: Uuid) -> Result<Option<FlowRow>> {
    Ok(sqlx::query_as(
        "SELECT id, tenant_id, name, definition, enabled, settings, updated_at, draft_version, published_version, archived_at, icon
         FROM flows WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(id)
    .fetch_optional(pool)
    .await?)
}

pub async fn exists(pool: &PgPool, tenant: Uuid, id: Uuid) -> Result<bool> {
    Ok(
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM flows WHERE tenant_id = $1 AND id = $2)")
            .bind(tenant)
            .bind(id)
            .fetch_one(pool)
            .await?,
    )
}

/// Inserts (`id = None`) or updates a flow. Returns `None` if the id does not
/// exist for this tenant. On update, omitted settings preserve the existing
/// settings for callers that only edit the graph. Callers validate the definition first.
pub struct Save<'a> {
    pub id: Option<Uuid>,
    pub name: &'a str,
    pub definition: &'a FlowDefinition,
    pub enabled: bool,
    pub settings: Option<&'a FlowSettings>,
    pub credentials: &'a [Reference],
    pub registrations: &'a [wormation_triggers::Registration],
}

pub async fn save(pool: &PgPool, tenant_id: Uuid, flow: Save<'_>) -> Result<Option<FlowRow>> {
    save_version(pool, tenant_id, flow, versions::Edit::default()).await
}

pub async fn save_version(
    pool: &PgPool,
    tenant_id: Uuid,
    flow: Save<'_>,
    edit: versions::Edit<'_>,
) -> Result<Option<FlowRow>> {
    let mut tx = pool.begin().await?;
    validate_error_flow(&mut *tx, tenant_id, flow.id, flow.settings).await?;
    let saved = save_in(&mut tx, tenant_id, flow, &edit, None).await?;
    tx.commit().await?;
    Ok(saved)
}

/// Bundle imports validate cross-flow settings after creating all referenced rows.
pub async fn save_in(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: Uuid,
    flow: Save<'_>,
    edit: &versions::Edit<'_>,
    new_flow: Option<(Uuid, Uuid)>,
) -> Result<Option<FlowRow>> {
    let folder = if flow.id.is_none() {
        match edit.folder {
            Some(folder) => {
                crate::flow_directory::require_folder(tx, tenant_id, folder).await?;
                folder
            }
            None => match flow.settings.map(|settings| settings.folder.trim()) {
                Some(name) if !name.is_empty() => {
                    Some(crate::flow_directory::legacy_folder(tx, tenant_id, name).await?)
                }
                _ => None,
            },
        }
    } else {
        None
    };
    if flow.id.is_none() && flow.enabled {
        crate::workflow_archive::lock_published_dependencies(tx, tenant_id).await?;
    }
    let query = match flow.id {
        None => sqlx::query_as(
            "INSERT INTO flows (tenant_id, id, name, definition, enabled, settings, published_version, portable_id, folder_id)
             VALUES ($1, coalesce($2, gen_random_uuid()), $3, $4, $5, coalesce($6::jsonb - 'folder', '{}'::jsonb),
                      CASE WHEN $5 THEN 1 END, coalesce($7, gen_random_uuid()), $8)
             ON CONFLICT (tenant_id, portable_id) DO NOTHING
              RETURNING id, tenant_id, name, definition, enabled, settings, updated_at, draft_version, published_version, archived_at, icon",
        ),
        Some(_) => sqlx::query_as(
            "UPDATE flows SET name = $3, definition = $4,
                     settings = coalesce($5::jsonb - 'folder', settings),
                     draft_version = draft_version + 1,
                     updated_at = greatest(clock_timestamp(), updated_at + interval '1 microsecond')
               WHERE tenant_id = $1 AND id = $2 AND package_release_id IS NULL
                 AND archive_id IS NULL
                 AND ($6::timestamptz IS NULL OR updated_at = $6)
                 AND ($7::bigint IS NULL OR draft_version = $7)
                 RETURNING id, tenant_id, name, definition, enabled, settings, updated_at, draft_version, published_version, archived_at, icon",
        ),
    };
    crate::agent_skills::validate(tx, tenant_id, flow.definition).await?;
    let credential_ids = lock_credentials(tx, tenant_id, flow.credentials).await?;
    let query = query
        .bind(tenant_id)
        .bind(flow.id.or(new_flow.map(|pair| pair.0)))
        .bind(flow.name)
        .bind(Json(flow.definition));
    let query = if flow.id.is_some() {
        query
            .bind(flow.settings.map(Json))
            .bind(edit.expected_updated_at)
            .bind(edit.expected_version)
    } else {
        query
            .bind(flow.enabled)
            .bind(flow.settings.map(Json))
            .bind(new_flow.map(|pair| pair.1))
            .bind(folder)
    };
    let saved: Option<FlowRow> = query.fetch_optional(&mut **tx).await?;
    let Some(saved) = saved else { return Ok(None) };
    versions::record(tx, &saved, edit).await?;
    if flow.id.is_some() {
        sqlx::query(
            "DELETE FROM flow_credentials WHERE tenant_id = $1 AND flow_id = $2 AND NOT published",
        )
        .bind(tenant_id)
        .bind(saved.id)
        .execute(&mut **tx)
        .await?;
        sqlx::query("UPDATE flow_credentials SET draft = false WHERE tenant_id = $1 AND flow_id = $2 AND draft")
            .bind(tenant_id)
            .bind(saved.id)
            .execute(&mut **tx)
            .await?;
    }
    for id in credential_ids {
        sqlx::query(
            "INSERT INTO flow_credentials (tenant_id, flow_id, credential_id) VALUES ($1, $2, $3)
             ON CONFLICT (tenant_id, flow_id, credential_id) DO UPDATE SET draft = true",
        )
        .bind(tenant_id)
        .bind(saved.id)
        .bind(id)
        .execute(&mut **tx)
        .await?;
    }
    if flow.id.is_none() && saved.enabled {
        versions::copy_published_credentials(tx, tenant_id, saved.id).await?;
        crate::triggers::replace(tx, tenant_id, saved.id, flow.registrations).await?;
        crate::team::audit(
            &mut **tx,
            tenant_id,
            edit.actor,
            "flow.activate",
            Some(saved.id),
            &serde_json::Value::Null,
        )
        .await?;
        crate::git_sync::enqueue(&mut **tx, tenant_id, edit.actor, "push", true).await?;
    }
    Ok(Some(saved))
}

pub async fn lock_credentials(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    references: &[Reference],
) -> Result<BTreeSet<Uuid>> {
    // Take credential locks before touching flow references, in the same
    // order as rotation/deletion.
    let mut references: Vec<_> = references.iter().collect();
    references.sort_by_key(|reference| reference.id);
    let mut credential_ids = BTreeSet::new();
    for credential in references {
        let allowed: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM credentials WHERE tenant_id = $1 AND id = $2 AND
             CASE WHEN type LIKE 'plugin:%' THEN EXISTS(SELECT FROM active_plugin_credentials
               WHERE tenant_id=$1 AND id=$2 AND recipe=ANY($3))
             ELSE type = ANY($3) END FOR KEY SHARE",
        )
        .bind(tenant)
        .bind(credential.id)
        .bind(&credential.allowed_types)
        .fetch_optional(&mut **tx)
        .await?;
        if allowed.is_none() {
            return Err(crate::DbError::InvalidCredentialReference);
        }
        credential_ids.insert(credential.id);
    }
    Ok(credential_ids)
}

pub async fn validate_error_flow<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    tenant: Uuid,
    source: Option<Uuid>,
    settings: Option<&FlowSettings>,
) -> Result<()> {
    let Some(target) = settings.and_then(|settings| settings.error_flow_id) else {
        return Ok(());
    };
    if source == Some(target) {
        return Err(crate::DbError::InvalidErrorFlow);
    }
    let usable: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM flows WHERE tenant_id = $1 AND id = $2 AND package_name IS NULL
         AND definition->'nodes' @> '[{\"type\":\"trigger.error\"}]'::jsonb)",
    )
    .bind(tenant)
    .bind(target)
    .fetch_one(executor)
    .await?;
    if !usable {
        return Err(crate::DbError::InvalidErrorFlow);
    }
    Ok(())
}

/// Deletes a flow and (by cascade) its runs. Returns whether it existed.
pub async fn delete(pool: &PgPool, tenant_id: Uuid, id: Uuid) -> Result<bool> {
    let done =
        sqlx::query("DELETE FROM flows WHERE tenant_id = $1 AND id = $2 AND package_name IS NULL AND archive_id IS NULL")
            .bind(tenant_id)
            .bind(id)
            .execute(pool)
            .await?;
    Ok(done.rows_affected() > 0)
}
