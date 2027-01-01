use super::*;
use crate::history;
use schemars::JsonSchema;

const PAGE: u32 = 20;

#[derive(Serialize, Deserialize)]
pub struct Dependency {
    pub name: String,
    pub flow_id: Option<Uuid>,
    pub revision: Option<i64>,
    pub run_id: Option<Uuid>,
    pub status: Option<String>,
    pub created_at: Option<chrono::DateTime<chrono::Utc>>,
    pub deployment_number: Option<i32>,
    pub entry: Option<String>,
    pub parent_flow_id: Option<Uuid>,
    pub parent_run_id: Option<Uuid>,
    pub parent_name: Option<String>,
}

#[derive(Serialize)]
pub struct DependencyReview {
    pub counts: BTreeMap<String, u64>,
    pub group: String,
    pub items: Vec<Dependency>,
    pub next_offset: Option<u32>,
}

async fn release_id(db: &mut sqlx::PgConnection, tenant: Uuid, key: &Release) -> Result<Uuid> {
    sqlx::query_scalar(
        "SELECT id FROM flow_package_releases WHERE tenant_id=$1 AND name=$2 AND version=$3
         AND digest=$4 AND deployment_of IS NULL AND NOT is_test AND NOT removed",
    )
    .bind(tenant)
    .bind(&key.package)
    .bind(&key.version)
    .bind(&key.digest)
    .fetch_optional(db)
    .await?
    .ok_or(Error::NotFound("package release"))
}

pub async fn review_dependencies(
    pool: &PgPool,
    tenant: Uuid,
    key: &Release,
    group: &str,
    offset: u32,
) -> Result<DependencyReview> {
    if !matches!(
        group,
        "" | "packages" | "drafts" | "revisions" | "callers" | "active" | "completed" | "private"
    ) {
        return Err(Error::Invalid("Unknown dependency group".into()));
    }
    let mut tx = history::preview_tx(pool, tenant).await?;
    let release = release_id(&mut tx, tenant, key).await?;
    let graph = json!({"nodes":[{"type":wormation_triggers::package::CALL_KIND,"config":{"target":{"release":key}}}]});
    let (Json(counts), group, Json(items)): (
        Json<BTreeMap<String, u64>>,
        String,
        Json<Vec<Dependency>>,
    ) = sqlx::query_as(include_str!("dependencies.sql"))
        .bind(tenant)
        .bind(release)
        .bind(Json(json!({"dependencies":[key]})))
        .bind(Json(graph))
        .bind(group)
        .bind(i64::from(PAGE))
        .bind(i64::from(offset))
        .bind(wormation_triggers::package::CALL_KIND)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    let next_offset = offset.checked_add(PAGE).filter(|n| {
        !items.is_empty()
            && counts
                .get(&group)
                .is_some_and(|count| *count > u64::from(*n))
    });
    Ok(DependencyReview {
        counts,
        group,
        items,
        next_offset,
    })
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CleanUpPackageExecutions {
    pub package: String,
    pub version: String,
    pub digest: String,
    #[serde(default)]
    pub offset: u32,
    pub run_ids: Vec<Uuid>,
    pub confirm: bool,
    pub ignore_retention: bool,
}

pub async fn clean_up_package_executions(
    pool: &PgPool,
    tenant: Uuid,
    actor: Option<Uuid>,
    input: CleanUpPackageExecutions,
) -> Result<u32> {
    if !input.confirm
        || !input.ignore_retention
        || !(1..=PAGE as usize).contains(&input.run_ids.len())
    {
        return Err(Error::Invalid(
            "Confirm one page of package executions and the retention override".into(),
        ));
    }
    let mut tx = history::maintenance_tx(pool, tenant).await?;
    let result = clean_up_locked(&mut tx, tenant, actor, input).await;
    // Drop queues a rollback. A corrected request on another connection can
    // otherwise arrive while the rejected request still holds the retention lock.
    if result.is_err() {
        tx.rollback().await?;
    } else {
        tx.commit().await?;
    }
    result
}

async fn clean_up_locked(
    db: &mut sqlx::PgConnection,
    tenant: Uuid,
    actor: Option<Uuid>,
    input: CleanUpPackageExecutions,
) -> Result<u32> {
    let key = Release {
        package: input.package,
        version: input.version,
        digest: input.digest,
    };
    let release = release_id(db, tenant, &key).await?;
    // Fail fast behind a deployment or deletion while holding the maintenance lock.
    sqlx::query("SELECT id FROM flow_package_releases WHERE tenant_id=$1 AND id=$2 AND NOT removed FOR SHARE NOWAIT")
        .bind(tenant).bind(release).fetch_optional(&mut *db).await.map_err(history::lock_error)?
        .ok_or(Error::NotFound("package release"))?;
    let flows: Vec<Uuid> = sqlx::query_scalar(
        "SELECT f.id FROM flows f JOIN flow_package_releases d
           ON d.tenant_id=f.tenant_id AND d.id=f.package_release_id
         WHERE f.tenant_id=$1 AND (d.id=$2 OR d.deployment_of=$2)
         ORDER BY f.id FOR UPDATE OF f NOWAIT",
    )
    .bind(tenant)
    .bind(release)
    .fetch_all(&mut *db)
    .await
    .map_err(history::lock_error)?;
    // Rebuild only the completed page under lock. Never trust a client-supplied
    // flow ID or expire a caller just because its definition pins this version.
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "WITH page AS MATERIALIZED (
           SELECT id FROM runs WHERE tenant_id=$1 AND flow_id=ANY($2) AND agent_preview IS NULL
             AND status IN ('succeeded','failed','cancelled')
           ORDER BY created_at,id LIMIT $3 OFFSET $4
         ) SELECT r.id FROM runs r JOIN page USING(id)
           WHERE r.tenant_id=$1 ORDER BY r.created_at,r.id FOR UPDATE OF r NOWAIT",
    )
    .bind(tenant)
    .bind(&flows)
    .bind(i64::from(PAGE))
    .bind(i64::from(input.offset))
    .fetch_all(&mut *db)
    .await
    .map_err(history::lock_error)?;
    if ids != input.run_ids {
        return Err(Error::Conflict(
            "Package history changed. Review the executions again.",
        ));
    }
    let deleted = history::expire_locked(db, tenant, &flows, &ids).await?;
    wormation_db::team::audit(
        db,
        tenant,
        actor,
        "package.executions.cleanup",
        Some(release),
        &json!({"deleted":deleted,"ignore_retention":true}),
    )
    .await?;
    Ok(deleted)
}
