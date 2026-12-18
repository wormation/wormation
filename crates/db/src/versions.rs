use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{Postgres, Transaction, types::Json};
use wormation_engine::FlowDefinition;
use wormation_triggers::Registration;

use crate::{PgPool, Result, Uuid, flows::FlowRow, retention::FlowSettings};

#[derive(Default)]
pub struct Edit<'a> {
    pub actor: Option<Uuid>,
    pub message: &'a str,
    pub expected_version: Option<i64>,
    pub expected_updated_at: Option<DateTime<Utc>>,
    /// Explicit destination on creation, including an explicit Unfiled choice.
    pub folder: Option<Option<Uuid>>,
    pub table_authority: crate::internal_tables::Authority,
}

#[derive(sqlx::FromRow)]
pub struct Entry {
    pub version: i64,
    pub name: String,
    pub author_id: Option<Uuid>,
    pub message: String,
    pub created_at: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
pub struct Version {
    pub published_timezone: Option<String>,
    #[sqlx(flatten)]
    pub entry: Entry,
    pub definition: Json<FlowDefinition>,
    pub settings: Json<FlowSettings>,
}

pub async fn history(
    pool: &PgPool,
    tenant: Uuid,
    flow: Uuid,
    before: Option<i64>,
    limit: i64,
) -> Result<Vec<Entry>> {
    Ok(sqlx::query_as(
        "SELECT version, name, author_id, message, created_at FROM flow_versions
         WHERE tenant_id = $1 AND flow_id = $2 AND ($3::bigint IS NULL OR version < $3)
         ORDER BY version DESC LIMIT $4",
    )
    .bind(tenant)
    .bind(flow)
    .bind(before)
    .bind(limit)
    .fetch_all(pool)
    .await?)
}

pub async fn get(pool: &PgPool, tenant: Uuid, flow: Uuid, version: i64) -> Result<Option<Version>> {
    Ok(sqlx::query_as(
        "SELECT version, name, author_id, message, created_at, definition, settings, published_timezone FROM flow_versions
         WHERE tenant_id = $1 AND flow_id = $2 AND version = $3",
    ).bind(tenant).bind(flow).bind(version).fetch_optional(pool).await?)
}

/// Read the published zone for the revision being reviewed without loading
/// another graph. Older publications had no snapshot and always used UTC.
pub async fn published_timezone(pool: &PgPool, flow: &FlowRow) -> Result<Option<String>> {
    let Some(version) = flow.published_version else {
        return Ok(None);
    };
    Ok(sqlx::query_scalar(
        "SELECT coalesce(published_timezone, 'UTC') FROM flow_versions
         WHERE tenant_id=$1 AND flow_id=$2 AND version=$3",
    )
    .bind(flow.tenant_id)
    .bind(flow.id)
    .bind(version)
    .fetch_optional(pool)
    .await?)
}

#[derive(sqlx::FromRow)]
pub struct Portable {
    pub id: Uuid,
    pub portable_id: Uuid,
    pub name: String,
    pub definition: Json<FlowDefinition>,
    pub settings: Json<FlowSettings>,
    pub version: i64,
}

pub async fn portable(
    pool: &PgPool,
    tenant: Uuid,
    ids: Option<&[Uuid]>,
    published: bool,
    limit: i64,
) -> Result<Vec<Portable>> {
    Ok(sqlx::query_as(
        "SELECT f.id, f.portable_id, v.name, v.definition, v.settings, v.version
         FROM flows f JOIN flow_versions v ON v.tenant_id = f.tenant_id AND v.flow_id = f.id
              AND v.version = CASE WHEN $3 THEN f.published_version ELSE f.draft_version END
         WHERE f.tenant_id = $1 AND f.package_name IS NULL AND ($2::uuid[] IS NULL OR f.id = ANY($2))
         ORDER BY f.portable_id LIMIT $4",
    )
    .bind(tenant)
    .bind(ids)
    .bind(published)
    .bind(limit)
    .fetch_all(pool)
    .await?)
}

pub async fn portable_ids(
    pool: &PgPool,
    tenant: Uuid,
    keys: &[Uuid],
) -> Result<Vec<(Uuid, Uuid, i64)>> {
    Ok(sqlx::query_as("SELECT portable_id, id, draft_version FROM flows WHERE tenant_id = $1 AND portable_id = ANY($2) AND package_name IS NULL")
        .bind(tenant).bind(keys).fetch_all(pool).await?)
}
pub(crate) async fn record(
    tx: &mut Transaction<'_, Postgres>,
    flow: &FlowRow,
    edit: &Edit<'_>,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO flow_versions (tenant_id, flow_id, version, name, definition, settings, author_id, message, created_at,
                                    internal_table_access, internal_table_actor, published_timezone)
         SELECT tenant_id, id, draft_version, name, definition, settings, $3, $4, updated_at, $5, $6,
                CASE WHEN published_version=draft_version THEN wormation_flow_timezone(tenant_id,settings) END
         FROM flows WHERE tenant_id = $1 AND id = $2",
    ).bind(flow.tenant_id).bind(flow.id).bind(edit.actor).bind(edit.message)
        .bind(edit.table_authority.access.code()).bind(edit.table_authority.actor)
        .execute(&mut **tx).await?;
    Ok(())
}

pub(crate) async fn copy_published_credentials(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    flow: Uuid,
) -> Result<()> {
    sqlx::query("DELETE FROM flow_credentials WHERE tenant_id = $1 AND flow_id = $2 AND NOT draft")
        .bind(tenant)
        .bind(flow)
        .execute(&mut **tx)
        .await?;
    sqlx::query("UPDATE flow_credentials SET published = true WHERE tenant_id = $1 AND flow_id = $2 AND NOT published")
        .bind(tenant).bind(flow).execute(&mut **tx).await?;
    Ok(())
}

pub struct Publish<'a> {
    pub flow: Uuid,
    pub draft_version: i64,
    pub published_version: Option<i64>,
    pub actor: Option<Uuid>,
    pub registrations: &'a [Registration],
    pub credentials: &'a [wormation_credentials::Reference],
    pub table_authority: crate::internal_tables::Authority,
}

pub async fn publish(pool: &PgPool, tenant: Uuid, publish: Publish<'_>) -> Result<Option<FlowRow>> {
    publish_reviewed(pool, tenant, publish, None).await
}

pub async fn publish_reviewed(
    pool: &PgPool,
    tenant: Uuid,
    publish: Publish<'_>,
    expected_timezone: Option<&str>,
) -> Result<Option<FlowRow>> {
    let mut tx = pool.begin().await?;
    crate::workflow_archive::lock_published_dependencies(&mut tx, tenant).await?;
    crate::flows::lock_credentials(&mut tx, tenant, publish.credentials).await?;
    // A tenant-only change needs a fresh immutable revision. A repeated publish
    // without an explicit review must never update a live schedule in place.
    let republish = if publish.published_version == Some(publish.draft_version)
        && let Some(expected) = expected_timezone
    {
        sqlx::query_scalar::<_, bool>(
            "SELECT coalesce(published_timezone, 'UTC') <> $4 FROM flow_versions
             WHERE tenant_id=$1 AND flow_id=$2 AND version=$3",
        )
        .bind(tenant)
        .bind(publish.flow)
        .bind(publish.draft_version)
        .bind(expected)
        .fetch_optional(&mut *tx)
        .await?
        .unwrap_or(false)
    } else {
        false
    };
    let saved: Option<FlowRow> = sqlx::query_as(
         "UPDATE flows SET published_version = draft_version + $5, draft_version = draft_version + $5,
             updated_at = CASE WHEN $5 > 0 THEN greatest(clock_timestamp(), updated_at + interval '1 microsecond')
                               ELSE updated_at END
          WHERE tenant_id = $1 AND id = $2 AND package_name IS NULL
         AND archive_id IS NULL
         AND draft_version = $3 AND published_version IS NOT DISTINCT FROM $4
         AND ($6::text IS NULL OR $6=wormation_flow_timezone(tenant_id,settings))
          RETURNING id, tenant_id, name, definition, enabled, settings, updated_at, draft_version, published_version, archived_at, icon",
    ).bind(tenant).bind(publish.flow).bind(publish.draft_version).bind(publish.published_version)
        .bind(i64::from(republish)).bind(expected_timezone)
        .fetch_optional(&mut *tx).await?;
    let Some(saved) = saved else {
        return Ok(None);
    };
    crate::agent_skills::validate(&mut tx, tenant, &saved.definition).await?;
    if republish {
        record(
            &mut tx,
            &saved,
            &Edit {
                actor: publish.actor,
                message: "Apply tenant time zone",
                table_authority: publish.table_authority,
                ..Default::default()
            },
        )
        .await?;
    }
    if publish.published_version != Some(saved.draft_version) {
        let updated = sqlx::query(
            "UPDATE flow_versions SET internal_table_access = $4, internal_table_actor = $5,
                    published_timezone = wormation_flow_timezone(tenant_id,settings)
             WHERE tenant_id = $1 AND flow_id = $2 AND version = $3
               AND ($6::text IS NULL OR $6=wormation_flow_timezone(tenant_id,settings))",
        )
        .bind(tenant)
        .bind(saved.id)
        .bind(saved.draft_version)
        .bind(publish.table_authority.access.code())
        .bind(publish.table_authority.actor)
        .bind(expected_timezone)
        .execute(&mut *tx)
        .await?;
        if updated.rows_affected() != 1 {
            tx.rollback().await?;
            return Ok(None);
        }
        copy_published_credentials(&mut tx, tenant, saved.id).await?;
        if saved.enabled {
            crate::triggers::replace(&mut tx, tenant, saved.id, publish.registrations).await?;
        }
        crate::team::audit(
            &mut *tx,
            tenant,
            publish.actor,
            "flow.publish",
            Some(saved.id),
            &serde_json::json!({"version":saved.draft_version}),
        )
        .await?;
        crate::git_sync::enqueue(&mut *tx, tenant, publish.actor, "push", true).await?;
    }
    tx.commit().await?;
    Ok(Some(saved))
}

pub async fn set_active(
    pool: &PgPool,
    source: &FlowRow,
    actor: Option<Uuid>,
    enabled: bool,
    registrations: &[Registration],
) -> Result<Option<FlowRow>> {
    let mut tx = pool.begin().await?;
    let saved: Option<FlowRow> = sqlx::query_as(
        "UPDATE flows SET enabled = $3 WHERE tenant_id = $1 AND id = $2 AND package_name IS NULL
         AND archive_id IS NULL
         AND published_version IS NOT DISTINCT FROM $4
         AND enabled = $5
          RETURNING id, tenant_id, name, definition, enabled, settings, updated_at, draft_version, published_version, archived_at, icon",
    ).bind(source.tenant_id).bind(source.id).bind(enabled).bind(source.published_version)
        .bind(source.enabled)
        .fetch_optional(&mut *tx).await?;
    let Some(saved) = saved else {
        return Ok(None);
    };
    crate::triggers::replace(
        &mut tx,
        saved.tenant_id,
        saved.id,
        if enabled { registrations } else { &[] },
    )
    .await?;
    if enabled != source.enabled {
        let action = if enabled {
            "flow.activate"
        } else {
            "flow.deactivate"
        };
        crate::team::audit(
            &mut *tx,
            saved.tenant_id,
            actor,
            action,
            Some(saved.id),
            &Value::Null,
        )
        .await?;
    }
    tx.commit().await?;
    Ok(Some(saved))
}
