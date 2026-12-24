use sqlx::{PgExecutor, types::Json};
use wormation_engine::FlowDefinition;

use crate::{Result, Uuid};

#[derive(sqlx::FromRow)]
pub struct Saved {
    pub id: Uuid,
    pub name: String,
    pub active: bool,
    pub draft_version: i64,
    pub published_version: Option<i64>,
    pub draft: Json<FlowDefinition>,
    /// Only set if it is not the draft version.
    pub published: Option<Json<FlowDefinition>>,
}

/// Editable flows with their current draft and published version.
pub async fn page(
    executor: impl PgExecutor<'_>,
    tenant: Uuid,
    after: Option<Uuid>,
    limit: i64,
) -> Result<Vec<Saved>> {
    Ok(sqlx::query_as(
        "SELECT f.id, f.name, f.enabled AS active, f.draft_version, f.published_version,
                f.definition AS draft, v.definition AS published
           FROM flows f LEFT JOIN flow_versions v
             ON v.tenant_id = $1 AND v.flow_id = f.id AND v.version = f.published_version
                AND f.published_version <> f.draft_version
          WHERE f.tenant_id = $1 AND f.package_name IS NULL AND f.archive_id IS NULL
            AND ($2::uuid IS NULL OR f.id > $2)
          ORDER BY f.id LIMIT $3",
    )
    .bind(tenant)
    .bind(after)
    .bind(limit)
    .fetch_all(executor)
    .await?)
}
