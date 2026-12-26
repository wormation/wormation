use sqlx::{Postgres, Transaction};
use wormation_engine::state::DedupPolicy;

use crate::{PgPool, Result, Uuid, queue::Claim};

pub const NODE_KEY_LIMIT: i64 = 10_000;
pub const TENANT_KEY_LIMIT: i64 = 100_000;

pub struct DedupScope<'a> {
    pub tenant: Uuid,
    pub flow: Uuid,
    pub claim: Claim,
    pub node: &'a str,
    pub generation: i32,
}

pub enum DedupClaim {
    Accepted(Vec<i32>),
    NodeQuota,
    TenantQuota,
    LostClaim,
}

/// Claim first occurrences or transitions, returning zero-based positions. The
/// caller commits the node's output in this same transaction.
pub async fn claim_keys(
    tx: &mut Transaction<'_, Postgres>,
    scope: DedupScope<'_>,
    policy: DedupPolicy,
    keys: &[String],
) -> Result<DedupClaim> {
    // The tenant lock serializes quota accounting across its node scopes. Lock
    // the flow before the run, matching the order used by flow deletion.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('rustmation.workflow_dedup:' || $1::uuid::text, 0))")
        .bind(scope.tenant)
        .execute(&mut **tx)
        .await?;
    let flow: Option<Uuid> =
        sqlx::query_scalar("SELECT coalesce(package_state_flow,id) FROM flows WHERE tenant_id = $1 AND id = $2 FOR KEY SHARE")
            .bind(scope.tenant)
            .bind(scope.flow)
            .fetch_optional(&mut **tx)
            .await?;
    let Some(flow) = flow else {
        return Ok(DedupClaim::LostClaim);
    };
    let manual: Option<bool> = sqlx::query_scalar(
        "SELECT mode = 'manual' FROM runs WHERE tenant_id = $1 AND flow_id = $2
            AND id = $3 AND attempts = $4 AND status = 'running' AND NOT cancel_requested
         FOR NO KEY UPDATE",
    )
    .bind(scope.tenant)
    .bind(scope.flow)
    .bind(scope.claim.id)
    .bind(scope.claim.attempt)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(manual) = manual else {
        return Ok(DedupClaim::LostClaim);
    };
    let scope = DedupScope { flow, ..scope };

    sqlx::query("DELETE FROM workflow_dedup_keys WHERE tenant_id = $1 AND expires_at <= statement_timestamp()")
        .bind(scope.tenant)
        .execute(&mut **tx)
        .await?;
    let ttl_seconds = match policy {
        DedupPolicy::AcrossRuns { ttl_seconds } => ttl_seconds,
        DedupPolicy::ValueChanges { forward_first } => {
            return claim_changes(tx, scope, manual, forward_first, keys).await;
        }
    };
    let (positions, node_full, tenant_full): (Vec<i32>, bool, bool) = sqlx::query_as(
        "WITH candidates AS (
             SELECT sha256(convert_to(key, 'UTF8')) AS digest, (min(ordinal) - 1)::int AS position
             FROM unnest($6::text[]) WITH ORDINALITY AS input(key, ordinal)
             GROUP BY digest
         ), fresh AS MATERIALIZED (
             SELECT c.* FROM candidates c WHERE NOT EXISTS (
                 SELECT 1 FROM workflow_dedup_keys k WHERE k.tenant_id = $1
                     AND k.flow_id = $2 AND k.node_id = $3 AND k.manual = $4
                     AND k.generation = $5 AND k.digest = c.digest
             )
         ), budget AS (
             SELECT CASE WHEN count(*) = 0 THEN false ELSE count(*) + (
                 SELECT count(*) FROM workflow_dedup_keys WHERE tenant_id = $1 AND flow_id = $2
                     AND node_id = $3 AND manual = $4 AND generation = $5
             ) + (SELECT count(*) FROM workflow_dedup_baselines WHERE tenant_id = $1 AND flow_id = $2
                     AND node_id = $3 AND manual = $4 AND generation = $5) > $8 END AS node_full,
             CASE WHEN count(*) = 0 THEN false ELSE count(*) + (
                 SELECT count(*) FROM workflow_dedup_keys WHERE tenant_id = $1
             ) + (SELECT count(*) FROM workflow_dedup_baselines WHERE tenant_id = $1) > $9 END AS tenant_full
             FROM fresh
         ), written AS (
             INSERT INTO workflow_dedup_keys (tenant_id, flow_id, node_id, manual, generation, digest, expires_at)
             SELECT $1, $2, $3, $4, $5, f.digest,
                    CASE WHEN $7::float8 = 0 THEN 'infinity'::timestamptz
                         ELSE statement_timestamp() + make_interval(secs => $7) END
             FROM fresh f CROSS JOIN budget b WHERE NOT b.node_full AND NOT b.tenant_full
             RETURNING digest
         )
         SELECT ARRAY(SELECT f.position FROM fresh f JOIN written w USING (digest) ORDER BY f.position),
                node_full, tenant_full FROM budget",
    )
    .bind(scope.tenant)
    .bind(scope.flow)
    .bind(scope.node)
    .bind(manual)
    .bind(scope.generation)
    .bind(keys)
    .bind(f64::from(ttl_seconds))
    .bind(NODE_KEY_LIMIT)
    .bind(TENANT_KEY_LIMIT)
    .fetch_one(&mut **tx)
    .await?;
    if node_full {
        Ok(DedupClaim::NodeQuota)
    } else if tenant_full {
        Ok(DedupClaim::TenantQuota)
    } else {
        Ok(DedupClaim::Accepted(positions))
    }
}

/// The caller holds the same tenant lock as distinct-key claims and Clear data.
/// Only the boundary values need to reach PostgreSQL. Within a batch we can
/// compare the serialized scalar keys directly, including returns to an old key.
async fn claim_changes(
    tx: &mut Transaction<'_, Postgres>,
    scope: DedupScope<'_>,
    manual: bool,
    forward_first: bool,
    keys: &[String],
) -> Result<DedupClaim> {
    let (Some(first), Some(last)) = (keys.first(), keys.last()) else {
        return Ok(DedupClaim::Accepted(Vec::new()));
    };
    let (changed, node_full, tenant_full): (Option<bool>, bool, bool) = sqlx::query_as(
        "WITH previous AS MATERIALIZED (
             SELECT digest FROM workflow_dedup_baselines WHERE tenant_id=$1 AND flow_id=$2
                 AND node_id=$3 AND manual=$4 AND generation=$5
         ), budget AS (
             SELECT CASE WHEN EXISTS (SELECT FROM previous) THEN false ELSE
                 (SELECT count(*) FROM workflow_dedup_keys WHERE tenant_id=$1 AND flow_id=$2
                     AND node_id=$3 AND manual=$4 AND generation=$5) >= $8 END AS node_full,
                 CASE WHEN EXISTS (SELECT FROM previous) THEN false ELSE
                 (SELECT count(*) FROM workflow_dedup_keys WHERE tenant_id=$1) +
                 (SELECT count(*) FROM workflow_dedup_baselines WHERE tenant_id=$1) >= $9 END AS tenant_full
         ), written AS (
             INSERT INTO workflow_dedup_baselines (tenant_id, flow_id, node_id, manual, generation, digest)
             SELECT $1, $2, $3, $4, $5, sha256(convert_to($7, 'UTF8'))
             FROM budget WHERE NOT node_full AND NOT tenant_full
             ON CONFLICT (tenant_id, flow_id, node_id, manual, generation)
             DO UPDATE SET digest = excluded.digest
             WHERE workflow_dedup_baselines.digest <> excluded.digest
         )
         SELECT (SELECT digest <> sha256(convert_to($6, 'UTF8')) FROM previous),
                node_full, tenant_full FROM budget",
    )
    .bind(scope.tenant)
    .bind(scope.flow)
    .bind(scope.node)
    .bind(manual)
    .bind(scope.generation)
    .bind(first)
    .bind(last)
    .bind(NODE_KEY_LIMIT)
    .bind(TENANT_KEY_LIMIT)
    .fetch_one(&mut **tx)
    .await?;
    if node_full {
        return Ok(DedupClaim::NodeQuota);
    }
    if tenant_full {
        return Ok(DedupClaim::TenantQuota);
    }
    let mut positions = Vec::new();
    if changed.unwrap_or(forward_first) {
        positions.push(0);
    }
    for (index, pair) in keys.windows(2).enumerate() {
        if pair[0] != pair[1] {
            positions.push((index + 1) as i32);
        }
    }
    Ok(DedupClaim::Accepted(positions))
}

/// Number of live keys stored for one flow node across every state generation
/// and both execution modes.
pub async fn count_keys(pool: &PgPool, tenant: Uuid, flow: Uuid, node: &str) -> Result<u64> {
    let count: i64 = sqlx::query_scalar(
        "WITH owner AS (SELECT coalesce(package_state_flow,id) AS id FROM flows WHERE tenant_id=$1 AND id=$2)
         SELECT (SELECT count(*) FROM workflow_dedup_keys
                 WHERE tenant_id = $1 AND flow_id = (SELECT id FROM owner) AND node_id = $3
                     AND expires_at > statement_timestamp())
              + (SELECT count(*) FROM workflow_dedup_baselines
                 WHERE tenant_id = $1 AND flow_id = (SELECT id FROM owner) AND node_id = $3)",
    )
    .bind(tenant)
    .bind(flow)
    .bind(node)
    .fetch_one(pool)
    .await?;
    Ok(u64::try_from(count).unwrap_or_default())
}

/// Delete every stored key for one flow node, including expired rows, every
/// state generation and both execution modes. Takes the same tenant advisory
/// lock as `claim_keys` so the clear serializes with in-flight claims.
pub async fn clear_keys(pool: &PgPool, tenant: Uuid, flow: Uuid, node: &str) -> Result<u64> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('rustmation.workflow_dedup:' || $1::uuid::text, 0))")
        .bind(tenant)
        .execute(&mut *tx)
        .await?;
    let flow: Uuid = sqlx::query_scalar("SELECT coalesce(package_state_flow,id) FROM flows WHERE tenant_id=$1 AND id=$2 FOR KEY SHARE")
        .bind(tenant).bind(flow).fetch_optional(&mut *tx).await?.unwrap_or(flow);
    let deleted = sqlx::query(
        "DELETE FROM workflow_dedup_keys
         WHERE tenant_id = $1 AND flow_id = $2 AND node_id = $3",
    )
    .bind(tenant)
    .bind(flow)
    .bind(node)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let baselines = sqlx::query(
        "DELETE FROM workflow_dedup_baselines
         WHERE tenant_id = $1 AND flow_id = $2 AND node_id = $3",
    )
    .bind(tenant)
    .bind(flow)
    .bind(node)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    tx.commit().await?;
    Ok(deleted + baselines)
}

pub async fn prune_expired(pool: &PgPool, limit: i64) -> Result<u64> {
    Ok(sqlx::query(
        "WITH expired AS MATERIALIZED (
             SELECT tenant_id, flow_id, node_id, manual, generation, digest
             FROM workflow_dedup_keys WHERE expires_at <= statement_timestamp()
             ORDER BY expires_at LIMIT $1 FOR UPDATE SKIP LOCKED
         )
         DELETE FROM workflow_dedup_keys k USING expired e
         WHERE (k.tenant_id, k.flow_id, k.node_id, k.manual, k.generation, k.digest)
             = (e.tenant_id, e.flow_id, e.node_id, e.manual, e.generation, e.digest)",
    )
    .bind(limit)
    .execute(pool)
    .await?
    .rows_affected())
}
