use serde_json::Value;
use sqlx::{Postgres, Transaction, types::Json};
use wormation_engine::FlowDefinition;
use wormation_triggers::{package::Reference, subflow::InputSchema};

use crate::{PgPool, Result, Uuid};

/// Coordinate installation and removal with graph writers, even before a release exists.
pub async fn lock_release_pins(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    package: &str,
    version: &str,
) -> Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(rustmation_package_pin_lock_key($1, $2, $3))")
        .bind(tenant)
        .bind(package)
        .bind(version)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

pub async fn own(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    flow: Uuid,
    package: &str,
    release: Option<Uuid>,
    key: Uuid,
) -> Result<()> {
    sqlx::query(
        "UPDATE flows SET package_name = $3, package_release_id = $4, package_member_key = $5,
                 settings = CASE WHEN $4 IS NULL THEN settings ELSE wormation_run_settings(tenant_id,settings) END
                 WHERE tenant_id = $1 AND id = $2 AND package_name IS NULL",
    )
    .bind(tenant)
    .bind(flow)
    .bind(package)
    .bind(release)
    .bind(key)
    .execute(&mut **tx)
    .await?;
    if release.is_some() {
        // The release row is the immutable execution snapshot. Keep the
        // authored settings in its version so seeding a new draft can inherit.
        sqlx::query(
            "UPDATE flow_versions v SET published_timezone=coalesce(f.settings->>'timezone','UTC')
             FROM flows f WHERE f.tenant_id=$1 AND f.id=$2 AND f.package_release_id=$3
             AND v.tenant_id=f.tenant_id AND v.flow_id=f.id AND v.version=f.draft_version",
        )
        .bind(tenant)
        .bind(flow)
        .bind(release)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

pub async fn membership<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    tenant: Uuid,
    flow: Uuid,
) -> Result<Option<(String, Option<Uuid>)>> {
    Ok(sqlx::query_as(
        "SELECT package_name, package_release_id FROM flows
         WHERE tenant_id = $1 AND id = $2 AND package_name IS NOT NULL",
    )
    .bind(tenant)
    .bind(flow)
    .fetch_optional(executor)
    .await?)
}

/// Titles of the package draft's entries that start or end at this member node.
pub async fn entries_using_node(
    pool: &sqlx::PgPool,
    tenant: Uuid,
    flow: Uuid,
    node: &str,
) -> Result<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT entry.value->>'title' FROM flows f
         JOIN flow_packages p ON p.tenant_id = f.tenant_id AND p.name = f.package_name
         CROSS JOIN LATERAL jsonb_each(p.draft->'entries') AS entry
         WHERE f.tenant_id = $1 AND f.id = $2 AND f.package_release_id IS NULL
           AND entry.value->>'member' = f.package_member_key::text
           AND $3 IN (entry.value->>'trigger_node', entry.value->>'result_node')
         ORDER BY 1",
    )
    .bind(tenant)
    .bind(flow)
    .bind(node)
    .fetch_all(pool)
    .await?)
}

#[derive(sqlx::FromRow)]
pub struct Entry {
    pub member: Uuid,
    pub release_id: Uuid,
    pub trigger_node: String,
    pub result_node: String,
    pub result_port: String,
    pub output_schema: Json<InputSchema>,
}

pub async fn resolve<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    tenant: Uuid,
    reference: &Reference,
) -> Result<Option<Entry>> {
    resolve_call(executor, tenant, reference, None).await
}

pub async fn resolve_call<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    tenant: Uuid,
    reference: &Reference,
    call: Option<(Uuid, &str)>,
) -> Result<Option<Entry>> {
    Ok(sqlx::query_as(
        "SELECT e.member, e.release_id, e.trigger_node, e.result_node, e.result_port, e.output_schema
         FROM flow_package_releases r
         JOIN flow_package_entries e ON e.tenant_id = r.tenant_id AND e.release_id = coalesce(
            (SELECT c.package_release_id FROM subflow_calls c
             WHERE c.tenant_id=$1 AND c.parent_run_id=$6 AND c.node_id=$7
               AND c.package_release_id IS NOT NULL ORDER BY attempt LIMIT 1),
            r.active_deployment,r.id)
         JOIN flow_package_releases d ON d.tenant_id=r.tenant_id AND d.id=e.release_id
            AND coalesce(d.deployment_of,d.id)=r.id
         WHERE r.tenant_id = $1 AND r.name = $2 AND r.version = $3 AND r.digest = $4
            AND r.deployment_of IS NULL AND NOT r.is_test AND NOT r.removed AND e.key = $5",
    )
    .bind(tenant)
    .bind(&reference.release.package)
    .bind(&reference.release.version)
    .bind(&reference.release.digest)
    .bind(&reference.entry)
    .bind(call.map(|c| c.0))
    .bind(call.map(|c| c.1))
    .fetch_optional(executor)
    .await?)
}

pub async fn test_entry(
    pool: &PgPool,
    tenant: Uuid,
    flow: Uuid,
    key: &str,
) -> Result<Option<Entry>> {
    Ok(sqlx::query_as(
        "SELECT e.member, e.release_id, e.trigger_node, e.result_node, e.result_port, e.output_schema
         FROM flows f JOIN flow_package_entries e ON e.tenant_id = f.tenant_id AND e.release_id = f.package_release_id
         WHERE f.tenant_id = $1 AND f.id = $2 AND e.member = f.id AND e.key = $3",
    )
    .bind(tenant).bind(flow).bind(key).fetch_optional(pool).await?)
}

pub struct NodeTestTarget<'a> {
    pub package: &'a str,
    pub member: Uuid,
    pub node: &'a str,
    pub trigger: &'a str,
    pub upstream: &'a str,
}

#[derive(sqlx::FromRow)]
pub struct NodeTestSource {
    pub environment: String,
    pub input: Json<Value>,
    pub variables: Json<Value>,
}

pub async fn node_test_source(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    run: Uuid,
    target: &NodeTestTarget<'_>,
) -> Result<Option<NodeTestSource>> {
    Ok(sqlx::query_as(
        "SELECT p.environment, r.input, r.variables FROM runs r
         JOIN flows f ON f.tenant_id = r.tenant_id AND f.id = r.flow_id
         JOIN flow_package_releases p ON p.tenant_id = f.tenant_id AND p.id = f.package_release_id
         WHERE r.tenant_id = $1 AND r.id = $2 AND p.is_test AND p.name = $3
           AND r.package_node_source = $4 AND r.stop_node = $5 AND r.trigger_node = $6
           AND r.package_node_upstream = $7 AND r.data_policy = 'full'
           AND r.status IN ('succeeded', 'failed', 'cancelled')
         FOR SHARE OF r",
    )
    .bind(tenant)
    .bind(run)
    .bind(target.package)
    .bind(target.member)
    .bind(target.node)
    .bind(target.trigger)
    .bind(target.upstream)
    .fetch_optional(&mut **tx)
    .await?)
}

pub struct NodeTestRun<'a> {
    pub target: NodeTestTarget<'a>,
    pub snapshot_flow: Uuid,
    pub input: &'a Value,
    pub definition: &'a FlowDefinition,
    pub stop_before: bool,
    pub trace_detail: bool,
    pub table_authority: crate::internal_tables::Authority,
}

pub async fn enqueue_node_test(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    run: NodeTestRun<'_>,
) -> Result<(Uuid, Json<Value>)> {
    Ok(sqlx::query_as(
        "INSERT INTO runs (tenant_id, flow_id, trigger, mode, input, definition, trigger_node,
                           settings, data_policy, variables, stop_node, stop_before_target, trace_detail,
                            package_node_source, package_node_upstream, internal_table_access, internal_table_actor)
         SELECT f.tenant_id, f.id, 'subflow', 'manual', $3, $4, $5, wormation_run_settings(f.tenant_id,f.settings), 'full',
                 rustmation_package_variables(f.tenant_id, f.package_release_id, f.settings), $6, $7, $8, $9, $10, $12, $13
         FROM flows f
         WHERE f.tenant_id = $1 AND f.id = $2 AND f.package_name = $11 AND f.package_release_id IS NOT NULL
         RETURNING id, variables",
    )
    .bind(tenant).bind(run.snapshot_flow).bind(Json(run.input)).bind(Json(run.definition)).bind(run.target.trigger)
    .bind(run.target.node).bind(run.stop_before).bind(run.trace_detail).bind(run.target.member).bind(run.target.upstream)
     .bind(run.target.package).bind(run.table_authority.access.code()).bind(run.table_authority.actor)
     .fetch_one(&mut **tx).await?)
}

pub async fn delete_snapshot_members(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    release: Uuid,
) -> Result<()> {
    sqlx::query("DELETE FROM flow_package_entries WHERE tenant_id = $1 AND release_id = $2")
        .bind(tenant)
        .bind(release)
        .execute(&mut **tx)
        .await?;
    sqlx::query("DELETE FROM flows WHERE tenant_id = $1 AND package_release_id = $2")
        .bind(tenant)
        .bind(release)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// Draft tests retain their isolated member identities while any of their runs remain.
pub async fn prune_tests(pool: &PgPool, limit: i64) -> Result<()> {
    let mut tx = pool.begin().await?;
    let snapshots: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT r.tenant_id, r.id FROM flow_package_releases r
         WHERE r.is_test AND r.created_at < now() - interval '1 day'
           AND NOT EXISTS (
               SELECT 1 FROM flows f JOIN runs run ON run.tenant_id = f.tenant_id AND run.flow_id = f.id
                WHERE f.tenant_id = r.tenant_id AND f.package_release_id = r.id
           )
         ORDER BY r.created_at LIMIT $1 FOR UPDATE OF r SKIP LOCKED",
    )
    .bind(limit).fetch_all(&mut *tx).await?;
    for (tenant, release) in snapshots {
        delete_snapshot_members(&mut tx, tenant, release).await?;
        sqlx::query(
            "DELETE FROM flow_package_releases WHERE tenant_id = $1 AND id = $2 AND is_test",
        )
        .bind(tenant)
        .bind(release)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}
