use crate::{Error, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{PgConnection, Postgres, Transaction};
use wormation_db::{PgPool, Uuid, maintenance, team};

const STALE: Error = Error::Conflict("Revision history changed. Preview cleanup again.");
const BUSY: Error = Error::Conflict("Retention maintenance is busy. Retry shortly.");
// Keep the full review and one page of pins within the MCP result budget,
// even for 64-bit version numbers. Scheduled maintenance uses larger batches.
const REVIEW_SIZE: usize = 100;
const PIN_PAGE: usize = 100;

#[derive(Deserialize, JsonSchema)]
pub struct PreviewCleanup {
    pub flow_id: Uuid,
    #[serde(default)]
    pub pins_after: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CleanupReview {
    pub flow_id: Uuid,
    pub draft_version: i64,
    pub published_version: i64,
    pub versions: Vec<i64>,
}

#[derive(Serialize)]
pub struct CleanupPreview {
    pub review: CleanupReview,
    pub name: String,
    pub pinned_versions: Vec<i64>,
    pub next_pins_after: i64,
    pub more: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CleanUpRevisions {
    pub review: CleanupReview,
    pub confirm: bool,
    pub ignore_retention: bool,
}

#[derive(sqlx::FromRow)]
struct State {
    name: String,
    draft_version: i64,
    published_version: Option<i64>,
}

async fn review(
    db: &mut PgConnection,
    tenant: Uuid,
    flow: Uuid,
) -> Result<(State, CleanupReview, bool)> {
    let state: State = sqlx::query_as(
        "SELECT name, draft_version, published_version FROM flows
         WHERE tenant_id=$1 AND id=$2 AND package_name IS NULL",
    )
    .bind(tenant)
    .bind(flow)
    .fetch_optional(&mut *db)
    .await?
    .ok_or(Error::NotFound("flow"))?;
    let mut versions: Vec<i64> = sqlx::query_scalar(
        "SELECT v.version FROM flow_versions v
         WHERE v.tenant_id=$1 AND v.flow_id=$2
           AND v.version<>$3 AND v.version IS DISTINCT FROM $4
           AND NOT EXISTS (
               SELECT FROM active_revision_pins pin
               WHERE pin.tenant_id=$1 AND (pin.flow_id=$2 OR pin.flow_id IS NULL)
                 AND pin.version=v.version
           )
         ORDER BY v.version LIMIT $5",
    )
    .bind(tenant)
    .bind(flow)
    .bind(state.draft_version)
    .bind(state.published_version)
    .bind(REVIEW_SIZE as i64 + 1)
    .fetch_all(db)
    .await?;
    let more = versions.len() > REVIEW_SIZE;
    versions.truncate(REVIEW_SIZE);
    let review = CleanupReview {
        flow_id: flow,
        draft_version: state.draft_version,
        published_version: state.published_version.unwrap_or_default(),
        versions,
    };
    Ok((state, review, more))
}

pub(crate) async fn preview_tx(
    pool: &PgPool,
    tenant: Uuid,
) -> Result<Transaction<'static, Postgres>> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    if sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM recovery_gates WHERE subject=$1 AND deadline>statement_timestamp())",
    ).bind(tenant).fetch_one(&mut *tx).await? {
        return Err(Error::Conflict("Tenant recovery is in progress. Try again later."));
    }
    Ok(tx)
}

pub async fn preview_cleanup(
    pool: &PgPool,
    tenant: Uuid,
    input: PreviewCleanup,
) -> Result<CleanupPreview> {
    if input.pins_after < 0 {
        return Err(Error::Invalid("Invalid pin cursor".into()));
    }
    let mut tx = preview_tx(pool, tenant).await?;
    let (state, review, more) = review(&mut tx, tenant, input.flow_id).await?;
    let mut pinned_versions: Vec<i64> = sqlx::query_scalar(
        "SELECT DISTINCT v.version FROM active_revision_pins pin
         JOIN flow_versions v ON v.tenant_id=pin.tenant_id AND v.version=pin.version
             AND (pin.flow_id=v.flow_id OR pin.flow_id IS NULL)
         WHERE v.tenant_id=$1 AND v.flow_id=$2 AND v.version>$3 ORDER BY v.version LIMIT $4",
    )
    .bind(tenant)
    .bind(input.flow_id)
    .bind(input.pins_after)
    .bind(PIN_PAGE as i64 + 1)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let next_pins_after = if pinned_versions.len() > PIN_PAGE {
        pinned_versions.truncate(PIN_PAGE);
        pinned_versions[PIN_PAGE - 1]
    } else {
        0
    };
    Ok(CleanupPreview {
        review,
        name: state.name,
        pinned_versions,
        next_pins_after,
        more,
    })
}

pub(super) async fn cleanup_tx(
    pool: &PgPool,
    tenant: Uuid,
    flow: Uuid,
) -> Result<Transaction<'static, Postgres>> {
    let mut tx = maintenance_tx(pool, tenant).await?;
    sqlx::query("SELECT id FROM flows WHERE tenant_id=$1 AND id=$2 AND package_name IS NULL FOR UPDATE NOWAIT")
        .bind(tenant).bind(flow).fetch_optional(&mut *tx).await.map_err(lock_error)?
        .ok_or(Error::NotFound("flow"))?;
    Ok(tx)
}

pub(crate) async fn maintenance_tx(
    pool: &PgPool,
    tenant: Uuid,
) -> Result<Transaction<'static, Postgres>> {
    let mut tx = pool.begin().await?;
    if !maintenance::try_lock(&mut tx, maintenance::Task::ExecutionRetention).await? {
        return Err(BUSY);
    }
    // Freeze takes the gate exclusively. Subflow dispatch takes FOR SHARE on
    // the owner before recording its pin. Read eligibility in a fresh statement
    // after acquiring both locks, so a just-committed pin is visible.
    if sqlx::query(
        "SELECT subject FROM recovery_gates WHERE subject=$1
        AND (deadline IS NULL OR deadline<=statement_timestamp()) FOR SHARE SKIP LOCKED",
    )
    .bind(tenant)
    .fetch_optional(&mut *tx)
    .await?
    .is_none()
    {
        return Err(Error::Conflict("Tenant recovery is busy. Retry shortly."));
    }
    Ok(tx)
}

pub async fn clean_up_revisions(
    pool: &PgPool,
    tenant: Uuid,
    actor: Option<Uuid>,
    input: CleanUpRevisions,
) -> Result<u32> {
    let expected = input.review;
    let flow = expected.flow_id;
    let count = expected.versions.len();
    if !input.confirm || !input.ignore_retention || !(1..=REVIEW_SIZE).contains(&count) {
        return Err(Error::Invalid(
            "Confirm one batch of revisions and acknowledge the retention override".into(),
        ));
    }
    let mut tx = cleanup_tx(pool, tenant, flow).await?;
    let locked: Vec<i64> = sqlx::query_scalar(
        "SELECT version FROM flow_versions
        WHERE tenant_id=$1 AND flow_id=$2 AND version=ANY($3) ORDER BY version FOR UPDATE NOWAIT",
    )
    .bind(tenant)
    .bind(flow)
    .bind(&expected.versions)
    .fetch_all(&mut *tx)
    .await
    .map_err(lock_error)?;
    if locked != expected.versions || review(&mut tx, tenant, flow).await?.1 != expected {
        tx.rollback().await?;
        return Err(STALE);
    }
    let removed = sqlx::query(
        "DELETE FROM flow_versions WHERE tenant_id=$1 AND flow_id=$2 AND version=ANY($3)",
    )
    .bind(tenant)
    .bind(flow)
    .bind(&expected.versions)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if removed != count as u64 {
        return Err(STALE);
    }
    team::audit(
        &mut *tx,
        tenant,
        actor,
        "revisions.cleanup",
        Some(flow),
        &json!({"deleted":removed,"ignore_retention":true}),
    )
    .await?;
    tx.commit().await?;
    Ok(removed as u32)
}

pub(crate) fn lock_error(error: sqlx::Error) -> Error {
    if error.as_database_error().and_then(|e| e.code()).as_deref() == Some("55P03") {
        BUSY
    } else {
        error.into()
    }
}
