//! Disposable lookup results. Only the checkpoint can publish fills.
use crate::{PgPool, Result, Uuid, queue::Claim};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Acquire, Postgres, Transaction, types::Json};
use std::collections::{BTreeSet, HashMap};

#[derive(Default, Debug, Clone, Serialize, Deserialize)]
pub struct Summary {
    pub hits: u32,
    pub misses: u32,
    pub reused: u32,
    pub bypasses: u32,
    pub skipped_writes: u32,
    pub reasons: BTreeSet<String>,
}

pub struct Fill {
    pub digest: Vec<u8>,
    pub result: String,
    pub deadline: DateTime<Utc>,
}

#[derive(Default)]
pub struct Pending {
    pub generation: Option<Uuid>,
    pub fills: Vec<Fill>,
    pub summary: Summary,
}

#[derive(Clone, Copy)]
pub struct Scope<'a> {
    pub tenant: Uuid,
    pub flow: Uuid,
    pub node: &'a str,
    pub claim: Claim,
}

type Tx<'a> = Transaction<'a, Postgres>;

async fn tenant_gate(tx: &mut Tx<'_>, tenant: Uuid) -> Result<()> {
    sqlx::query(
        "SELECT subject FROM recovery_gates WHERE subject=$1
        AND (deadline IS NULL OR deadline<=clock_timestamp()) FOR SHARE",
    )
    .bind(tenant)
    .fetch_one(&mut **tx)
    .await?;
    Ok(())
}

async fn lock_scope(
    tx: &mut Tx<'_>,
    tenant: Uuid,
    flow: Uuid,
    node: &str,
    version: i64,
    audience: &str,
) -> Result<Uuid> {
    let lookup = || {
        sqlx::query_scalar(
            "SELECT generation FROM node_cache_scopes
             WHERE tenant_id=$1 AND flow_id=$2 AND node_id=$3 AND version=$4 AND audience=$5 FOR SHARE",
        )
        .bind(tenant)
        .bind(flow)
        .bind(node)
        .bind(version)
        .bind(audience)
    };
    if let Some(generation) = lookup().fetch_optional(&mut **tx).await? {
        return Ok(generation);
    }
    // Restored flows can have newer drafts than the live snapshot. Only the
    // first pair of readers needs to race to provision their missing scope.
    sqlx::query(
        "INSERT INTO node_cache_scopes(tenant_id,flow_id,node_id,version,audience)
         VALUES ($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING",
    )
    .bind(tenant)
    .bind(flow)
    .bind(node)
    .bind(version)
    .bind(audience)
    .execute(&mut **tx)
    .await?;
    Ok(lookup().fetch_one(&mut **tx).await?)
}

impl Scope<'_> {
    pub async fn read(
        self,
        pool: &PgPool,
        keys: &[Vec<u8>],
        pending: &mut Pending,
    ) -> Result<HashMap<Vec<u8>, Value>> {
        let mut tx = pool.begin().await?;
        // Check the trusted run, never an editor-provided mode or revision.
        tenant_gate(&mut tx, self.tenant).await?;
        let (version, audience, manual): (Option<i64>, Option<String>, bool) = sqlx::query_as(
            "SELECT r.flow_version, CASE WHEN f.archive_id IS NULL AND f.package_name IS NULL
            AND r.parent_run_id IS NULL AND r.agent_preview IS NULL AND r.stop_node IS NULL
            AND r.history_run_id IS NULL AND NOT r.history_test AND NOT r.pinned_input AND NOT r.unsaved_draft
            AND r.breakpoint_nodes IS NULL AND NOT r.stop_before_target THEN
                CASE WHEN r.mode='trigger' AND r.flow_version=f.published_version AND EXISTS (
                    SELECT FROM flow_versions v WHERE v.tenant_id=f.tenant_id AND v.flow_id=f.id
                    AND v.version=f.published_version AND v.definition=r.definition
                ) THEN 'live'
                WHEN r.mode='manual' AND r.trigger='manual' AND r.retry_of IS NULL
                    AND r.flow_version=f.draft_version AND r.definition=f.definition
                    AND NOT EXISTS (SELECT FROM jsonb_array_elements(r.definition->'nodes') n
                                    WHERE n ? 'pinData' AND n->'pinData' <> '{}'::jsonb)
                    THEN r.internal_table_actor::text
                END
            END, r.mode='manual' FROM flows f
            JOIN runs r ON r.tenant_id=f.tenant_id AND r.flow_id=f.id
            WHERE f.tenant_id=$1 AND f.id=$2 AND r.id=$3 AND r.attempts=$4
            AND r.status='running' AND NOT r.cancel_requested FOR SHARE OF f")
            .bind(self.tenant).bind(self.flow).bind(self.claim.id).bind(self.claim.attempt)
            .fetch_one(&mut *tx).await?;
        let (Some(version), Some(audience)) = (version, audience) else {
            pending.summary.reasons.insert(
                if manual {
                    "outside_saved_draft"
                } else {
                    "outside_live_publication"
                }
                .into(),
            );
            return Ok(HashMap::new());
        };
        // Only a failure of the optional data read can fall back to HTTP.
        // A missing run, cancelled claim or frozen tenant above fails closed.
        let generation = lock_scope(
            &mut tx,
            self.tenant,
            self.flow,
            self.node,
            version,
            &audience,
        )
        .await?;
        let rows: Vec<(Vec<u8>, Json<Value>)> = match sqlx::query_as(
            "SELECT digest,result FROM node_cache_entries
            WHERE tenant_id=$1 AND flow_id=$2 AND node_id=$3 AND generation=$4
            AND digest=ANY($5) AND expires_at>statement_timestamp()",
        )
        .bind(self.tenant)
        .bind(self.flow)
        .bind(self.node)
        .bind(generation)
        .bind(keys)
        .fetch_all(&mut *tx)
        .await
        {
            Ok(rows) => rows,
            Err(sqlx::Error::Database(e))
                if matches!(e.code().as_deref(), Some("55P03" | "40001" | "40P01")) =>
            {
                tx.rollback().await?;
                pending.summary.reasons.insert("storage_busy".into());
                return Ok(HashMap::new());
            }
            Err(error) => return Err(error.into()),
        };
        tx.commit().await?;
        pending.generation = Some(generation);
        Ok(rows
            .into_iter()
            .map(|(key, value)| (key, value.0))
            .collect())
    }

    async fn publish(
        self,
        tx: &mut Tx<'_>,
        generation: Uuid,
        fills: &[Fill],
        ttl: u32,
    ) -> Result<u32> {
        // Make room for expired keys in this batch even at the row/byte cap.
        // The tenant lock serializes fills, and the flow lock excludes clear.
        let keys: Vec<_> = fills.iter().map(|fill| fill.digest.as_slice()).collect();
        sqlx::query(
            "DELETE FROM node_cache_entries WHERE tenant_id=$1 AND flow_id=$2
             AND node_id=$3 AND generation=$4 AND digest=ANY($5)
             AND expires_at<=statement_timestamp()",
        )
        .bind(self.tenant)
        .bind(self.flow)
        .bind(self.node)
        .bind(generation)
        .bind(keys)
        .execute(&mut **tx)
        .await?;
        let (mut count, mut total, mut bytes): (i64, i64, i64) = sqlx::query_as(
            "SELECT count(*) FILTER(WHERE flow_id=$2 AND node_id=$3),count(*),coalesce(sum(bytes),0)
             FROM node_cache_entries WHERE tenant_id=$1",
        )
        .bind(self.tenant)
        .bind(self.flow)
        .bind(self.node)
        .fetch_one(&mut **tx)
        .await?;
        let mut written = 0;
        for item in fills {
            let size = item.result.len() as i64;
            if count >= 1000 || total >= 10000 || bytes + size > 64 * 1024 * 1024 {
                continue;
            }
            let saved = sqlx::query(
                "INSERT INTO node_cache_entries
                (tenant_id,flow_id,node_id,generation,digest,result,bytes,expires_at)
                SELECT $1,$2,$3,$4,$5,$6::text::json,$7,least($8,statement_timestamp()+make_interval(secs=>$9))
                WHERE $8>statement_timestamp()
                ON CONFLICT DO NOTHING",
            )
            .bind(self.tenant)
            .bind(self.flow)
            .bind(self.node)
            .bind(generation)
            .bind(&item.digest)
            .bind(&item.result)
            .bind(size as i32)
            .bind(item.deadline)
            .bind(f64::from(ttl))
            .execute(&mut **tx)
            .await?
            .rows_affected();
            if saved > 0 {
                written += 1;
                count += 1;
                total += 1;
                bytes += size;
            }
        }
        Ok(written)
    }

    pub async fn checkpoint(self, tx: &mut Tx<'_>, mut pending: Pending, ttl: u32) -> Result<()> {
        tenant_gate(tx, self.tenant).await?;
        let mut active = None;
        if let Some(generation) = pending.generation.filter(|_| !pending.fills.is_empty()) {
            sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('wormation.cache:'||$1::uuid::text,0))")
                .bind(self.tenant).execute(&mut **tx).await?;
            sqlx::query("SELECT id FROM flows WHERE tenant_id=$1 AND id=$2 FOR SHARE")
                .bind(self.tenant)
                .bind(self.flow)
                .fetch_one(&mut **tx)
                .await?;
            active = sqlx::query_scalar(
                "SELECT s.generation FROM node_cache_scopes s JOIN flows f
                ON f.tenant_id=s.tenant_id AND f.id=s.flow_id
                AND s.version=CASE WHEN s.audience='live' THEN f.published_version ELSE f.draft_version END
                WHERE s.tenant_id=$1 AND s.flow_id=$2 AND s.node_id=$3 AND s.generation=$4
                AND f.archive_id IS NULL FOR SHARE OF s",
            )
            .bind(self.tenant)
            .bind(self.flow)
            .bind(self.node)
            .bind(generation)
            .fetch_optional(&mut **tx)
            .await?;
        }
        sqlx::query(
            "SELECT id FROM runs WHERE tenant_id=$1 AND id=$2 AND attempts=$3
            AND status='running' AND NOT cancel_requested FOR NO KEY UPDATE",
        )
        .bind(self.tenant)
        .bind(self.claim.id)
        .bind(self.claim.attempt)
        .fetch_one(&mut **tx)
        .await?;
        let mut written = 0;
        if let Some(generation) = active {
            let mut savepoint = tx.begin().await?;
            match self
                .publish(&mut savepoint, generation, &pending.fills, ttl)
                .await
            {
                Ok(n) => {
                    savepoint.commit().await?;
                    written = n;
                }
                Err(crate::DbError::Sqlx(sqlx::Error::Database(_))) => {
                    savepoint.rollback().await?;
                    pending.summary.reasons.insert("storage".into());
                }
                Err(e) => return Err(e),
            }
        }
        pending.summary.skipped_writes = pending.fills.len() as u32 - written;
        if pending.summary.skipped_writes > 0 {
            pending.summary.reasons.insert(
                if active.is_none() {
                    "generation_changed"
                } else {
                    "write_skipped"
                }
                .into(),
            );
        }
        sqlx::query(
            "UPDATE node_runs SET cache_summary=$4 WHERE tenant_id=$1 AND run_id=$2 AND node_id=$3",
        )
        .bind(self.tenant)
        .bind(self.claim.id)
        .bind(self.node)
        .bind(Json(pending.summary))
        .execute(&mut **tx)
        .await?;
        Ok(())
    }
}

pub async fn published_nodes(
    pool: &PgPool,
    tenant: Uuid,
    flow: Uuid,
    version: i64,
) -> Result<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT n->>'id' FROM flow_versions v, jsonb_array_elements(v.definition->'nodes') n
         WHERE v.tenant_id=$1 AND v.flow_id=$2 AND v.version=$3 AND n->>'type'='core.cache'
         AND n->>'behaviorVersion'='1'",
    )
    .bind(tenant)
    .bind(flow)
    .bind(version)
    .fetch_all(pool)
    .await?)
}

pub async fn clear(
    pool: &PgPool,
    tenant: Uuid,
    flow: Uuid,
    node: &str,
    version: i64,
    actor: Option<Uuid>,
) -> Result<Option<u64>> {
    clear_revision(pool, tenant, flow, node, version, actor, false).await
}

pub async fn clear_manual(
    pool: &PgPool,
    tenant: Uuid,
    flow: Uuid,
    node: &str,
    version: i64,
    actor: Uuid,
) -> Result<Option<u64>> {
    clear_revision(pool, tenant, flow, node, version, Some(actor), true).await
}

async fn clear_revision(
    pool: &PgPool,
    tenant: Uuid,
    flow: Uuid,
    node: &str,
    version: i64,
    actor: Option<Uuid>,
    manual: bool,
) -> Result<Option<u64>> {
    let mut tx = pool.begin().await?;
    tenant_gate(&mut tx, tenant).await?;
    let valid=sqlx::query("SELECT f.id FROM flows f JOIN flow_versions v
        ON v.tenant_id=f.tenant_id AND v.flow_id=f.id AND v.version=$3
        WHERE f.tenant_id=$1 AND f.id=$2 AND f.archive_id IS NULL
        AND (CASE WHEN $5 THEN f.draft_version ELSE f.published_version END)=$3
        AND f.package_name IS NULL AND v.definition @> jsonb_build_object('nodes',jsonb_build_array(
            jsonb_build_object('id',$4::text,'type','core.cache','behaviorVersion',1))) FOR UPDATE OF f")
        .bind(tenant).bind(flow).bind(version).bind(node).bind(manual).fetch_optional(&mut *tx).await?;
    if valid.is_none() {
        return Ok(None);
    }
    // Lock the scopes before counting, then cascade the deletion. A concurrent
    // fill cannot repopulate these generations after the clear commits.
    let generations: Vec<Uuid> = sqlx::query_scalar(
        "SELECT generation FROM node_cache_scopes WHERE tenant_id=$1 AND flow_id=$2
         AND node_id=$3 AND version=$4 AND (NOT $5 OR audience=$6::uuid::text) FOR UPDATE",
    )
    .bind(tenant)
    .bind(flow)
    .bind(node)
    .bind(version)
    .bind(manual)
    .bind(actor)
    .fetch_all(&mut *tx)
    .await?;
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM node_cache_entries
        WHERE tenant_id=$1 AND flow_id=$2 AND node_id=$3 AND generation=ANY($4)",
    )
    .bind(tenant)
    .bind(flow)
    .bind(node)
    .bind(&generations)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        "DELETE FROM node_cache_scopes WHERE tenant_id=$1 AND flow_id=$2
        AND node_id=$3 AND generation=ANY($4)",
    )
    .bind(tenant)
    .bind(flow)
    .bind(node)
    .bind(generations)
    .execute(&mut *tx)
    .await?;
    crate::team::audit(
        &mut *tx,
        tenant,
        actor,
        "flow.cache.clear",
        Some(flow),
        &serde_json::json!({"node":node,"deleted":count,"version":version,"manual_only":manual}),
    )
    .await?;
    tx.commit().await?;
    Ok(Some(count as u64))
}

pub async fn prune(pool: &PgPool) -> Result<()> {
    sqlx::query(
        "WITH expired AS (SELECT tenant_id,flow_id,node_id,generation,digest
        FROM node_cache_entries e JOIN recovery_gates g ON g.subject=e.tenant_id
        WHERE e.expires_at<=statement_timestamp()
          AND (g.deadline IS NULL OR g.deadline<=statement_timestamp())
        ORDER BY expires_at LIMIT 500 FOR SHARE OF g SKIP LOCKED FOR UPDATE OF e SKIP LOCKED)
        DELETE FROM node_cache_entries e USING expired x WHERE
        (e.tenant_id,e.flow_id,e.node_id,e.generation,e.digest)=
        (x.tenant_id,x.flow_id,x.node_id,x.generation,x.digest)",
    )
    .execute(pool)
    .await?;
    Ok(())
}
