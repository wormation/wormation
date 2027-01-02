use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{Postgres, Transaction, types::Json};
use wormation_dashboards::{
    DashboardDefinition, MAX_DASHBOARDS_PER_TENANT, referenced_credentials, validate_dashboard,
};

use crate::{PgPool, Result, Uuid};

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct Summary {
    pub id: Uuid,
    pub name: String,
    pub description: String,
    pub revision: i32,
    pub panel_count: i32,
    pub updated_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct Record {
    pub id: Uuid,
    pub name: String,
    pub description: String,
    pub revision: i32,
    pub definition: Json<DashboardDefinition>,
    pub created_by: Option<Uuid>,
    pub updated_by: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

pub enum SaveError {
    Invalid(String),
    Limit(String),
    Conflict,
    NotFound,
    Database(crate::DbError),
}

impl From<sqlx::Error> for SaveError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error.into())
    }
}

pub async fn list(pool: &PgPool, tenant: Uuid, search: Option<&str>) -> Result<Vec<Summary>> {
    let term = search.map(str::trim).filter(|s| !s.is_empty());
    Ok(sqlx::query_as(
        "SELECT id, name, description, revision,
                COALESCE(jsonb_array_length(definition->'panels'), 0) AS panel_count,
                updated_at, created_at
         FROM dashboards
         WHERE tenant_id = $1
           AND ($2::text IS NULL
                OR strpos(lower(name), lower($2)) > 0
                OR strpos(lower(description), lower($2)) > 0)
         ORDER BY updated_at DESC, lower(name), id
         LIMIT 200",
    )
    .bind(tenant)
    .bind(term)
    .fetch_all(pool)
    .await?)
}

pub async fn get(pool: &PgPool, tenant: Uuid, id: Uuid) -> Result<Option<Record>> {
    Ok(sqlx::query_as(
        "SELECT id, name, description, revision, definition,
                created_by, updated_by, created_at, updated_at
         FROM dashboards
         WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant)
    .bind(id)
    .fetch_optional(pool)
    .await?)
}

pub async fn sync_credentials(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    dashboard_id: Uuid,
    def: &DashboardDefinition,
) -> std::result::Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM dashboard_credentials WHERE tenant_id = $1 AND dashboard_id = $2")
        .bind(tenant)
        .bind(dashboard_id)
        .execute(&mut **tx)
        .await?;
    let creds: Vec<Uuid> = referenced_credentials(def).into_iter().collect();
    if !creds.is_empty() {
        sqlx::query(
            "INSERT INTO dashboard_credentials (tenant_id, dashboard_id, credential_id)
             SELECT $1, $2, unnest($3::uuid[])
             ON CONFLICT DO NOTHING",
        )
        .bind(tenant)
        .bind(dashboard_id)
        .bind(&creds)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

pub async fn create(
    pool: &PgPool,
    tenant: Uuid,
    actor: Option<Uuid>,
    name: &str,
    description: &str,
    definition: &DashboardDefinition,
) -> std::result::Result<Record, SaveError> {
    let name = name.trim();
    let description = description.trim();
    if name.is_empty() || name.chars().count() > 120 {
        return Err(SaveError::Invalid(
            "dashboard name must be 1 to 120 characters".into(),
        ));
    }
    if description.chars().count() > 500 {
        return Err(SaveError::Invalid(
            "dashboard description allows at most 500 characters".into(),
        ));
    }
    validate_dashboard(definition).map_err(|e| match e {
        wormation_dashboards::Error::Invalid(m) => SaveError::Invalid(m),
        wormation_dashboards::Error::Limit(m) => SaveError::Limit(m),
    })?;

    let mut tx = pool.begin().await?;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM dashboards WHERE tenant_id = $1")
        .bind(tenant)
        .fetch_one(&mut *tx)
        .await?;
    if count >= MAX_DASHBOARDS_PER_TENANT {
        return Err(SaveError::Limit(format!(
            "a tenant allows at most {MAX_DASHBOARDS_PER_TENANT} dashboards"
        )));
    }
    let id = Uuid::new_v4();
    let record: Record = sqlx::query_as(
        "INSERT INTO dashboards (tenant_id, id, name, description, revision, definition, created_by, updated_by)
         VALUES ($1, $2, $3, $4, 1, $5, $6, $6)
         RETURNING id, name, description, revision, definition,
                   created_by, updated_by, created_at, updated_at",
    )
    .bind(tenant)
    .bind(id)
    .bind(name)
    .bind(description)
    .bind(Json(definition))
    .bind(actor)
    .fetch_one(&mut *tx)
    .await?;
    sync_credentials(&mut tx, tenant, id, definition).await?;
    tx.commit().await?;
    Ok(record)
}

#[allow(clippy::too_many_arguments)]
pub async fn update(
    pool: &PgPool,
    tenant: Uuid,
    actor: Option<Uuid>,
    id: Uuid,
    expected_revision: i32,
    name: &str,
    description: &str,
    definition: &DashboardDefinition,
) -> std::result::Result<Record, SaveError> {
    let name = name.trim();
    let description = description.trim();
    if name.is_empty() || name.chars().count() > 120 {
        return Err(SaveError::Invalid(
            "dashboard name must be 1 to 120 characters".into(),
        ));
    }
    if description.chars().count() > 500 {
        return Err(SaveError::Invalid(
            "dashboard description allows at most 500 characters".into(),
        ));
    }
    validate_dashboard(definition).map_err(|e| match e {
        wormation_dashboards::Error::Invalid(m) => SaveError::Invalid(m),
        wormation_dashboards::Error::Limit(m) => SaveError::Limit(m),
    })?;

    let mut tx = pool.begin().await?;
    let existing: Option<(i32, i64)> = sqlx::query_as(
        "SELECT revision, (definition->>'version')::bigint FROM dashboards WHERE tenant_id = $1 AND id = $2 FOR UPDATE",
    )
    .bind(tenant)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((current, version)) = existing else {
        return Err(SaveError::NotFound);
    };
    if current != expected_revision {
        return Err(SaveError::Conflict);
    }
    if version > i64::from(definition.version) {
        return Err(SaveError::Invalid(
            "cannot downgrade dashboard version".into(),
        ));
    }
    let record: Record = sqlx::query_as(
        "UPDATE dashboards
         SET name = $3, description = $4, revision = revision + 1,
             definition = $5, updated_by = $6, updated_at = now()
         WHERE tenant_id = $1 AND id = $2
         RETURNING id, name, description, revision, definition,
                   created_by, updated_by, created_at, updated_at",
    )
    .bind(tenant)
    .bind(id)
    .bind(name)
    .bind(description)
    .bind(Json(definition))
    .bind(actor)
    .fetch_one(&mut *tx)
    .await?;
    sync_credentials(&mut tx, tenant, id, definition).await?;
    tx.commit().await?;
    Ok(record)
}

pub async fn duplicate(
    pool: &PgPool,
    tenant: Uuid,
    actor: Option<Uuid>,
    source_id: Uuid,
    new_name: Option<&str>,
) -> std::result::Result<Record, SaveError> {
    let source = get(pool, tenant, source_id)
        .await
        .map_err(SaveError::Database)?
        .ok_or(SaveError::NotFound)?;
    duplicate_record(pool, tenant, actor, source, new_name).await
}

/// Copy the exact revision that the caller authorized, without a second read.
pub async fn duplicate_record(
    pool: &PgPool,
    tenant: Uuid,
    actor: Option<Uuid>,
    source: Record,
    new_name: Option<&str>,
) -> std::result::Result<Record, SaveError> {
    let fallback = format!("{} (copy)", source.name);
    let name = new_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&fallback);
    let name: String = name.chars().take(120).collect();
    let mut def = source.definition.0;
    for panel in &mut def.panels {
        panel.renew_id();
    }
    create(pool, tenant, actor, &name, &source.description, &def).await
}

pub async fn delete(pool: &PgPool, tenant: Uuid, id: Uuid) -> Result<bool> {
    let done = sqlx::query("DELETE FROM dashboards WHERE tenant_id = $1 AND id = $2")
        .bind(tenant)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(done.rows_affected() == 1)
}

pub async fn credential_counts(
    pool: &PgPool,
    tenant: Uuid,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, i64>> {
    let rows = sqlx::query_as(
        "SELECT credential_id, count(*) FROM dashboard_credentials
         WHERE tenant_id = $1 AND credential_id = ANY($2) GROUP BY credential_id",
    )
    .bind(tenant)
    .bind(ids)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().collect())
}

#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct CredentialReference {
    pub id: Uuid,
    pub name: String,
}

pub async fn credential_references(
    pool: &PgPool,
    tenant: Uuid,
    credential_id: Uuid,
) -> Result<Vec<CredentialReference>> {
    Ok(sqlx::query_as(
        "SELECT d.id, d.name
         FROM dashboard_credentials r
         JOIN dashboards d ON d.tenant_id = r.tenant_id AND d.id = r.dashboard_id
         WHERE r.tenant_id = $1 AND r.credential_id = $2
         ORDER BY lower(d.name), d.id",
    )
    .bind(tenant)
    .bind(credential_id)
    .fetch_all(pool)
    .await?)
}
