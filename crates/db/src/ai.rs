use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{PgExecutor, types::Json};
use wormation_ai::{DocumentVectors, Message, Step, Usage, VectorInput, VectorMatch};

use crate::{PgPool, Result, Uuid, queue::Claim};

pub async fn budget_error(pool: &PgPool, tenant: Uuid) -> Result<Option<&'static str>> {
    let limits: Option<(bool,bool)> = sqlx::query_as(
        "SELECT coalesce(s.ai_token_budget <= coalesce(u.input_tokens + u.output_tokens, 0), false),
                coalesce(s.ai_usd_limit_micros <= coalesce(u.cost_micros, 0), false)
               FROM tenant_settings s LEFT JOIN ai_usage_monthly u
                 ON u.tenant_id = s.tenant_id AND u.month = date_trunc('month', now() AT TIME ZONE 'UTC')::date
              WHERE s.tenant_id = $1",
    ).bind(tenant).fetch_optional(pool).await?;
    Ok(match limits {
        Some((true, _)) => Some("tenant reached its monthly AI token budget"),
        Some((_, true)) => Some("tenant reached its monthly AI spending limit (USD)"),
        _ => None,
    })
}

pub async fn record_usage<'e>(
    pool: impl PgExecutor<'e>,
    tenant: Uuid,
    claim: Claim,
    node: &str,
    usage: &Usage,
) -> Result<bool> {
    if usage.model.is_empty() {
        return Ok(false);
    }
    let detail = usage.detail.as_ref();
    let updated = sqlx::query_scalar::<_, bool>(
        "WITH recorded AS (
             UPDATE node_runs n SET usage = jsonb_build_object(
                 'model', $5::text,
                 'input_tokens', coalesce((n.usage->>'input_tokens')::numeric, 0) + $6::bigint,
                 'output_tokens', coalesce((n.usage->>'output_tokens')::numeric, 0) + $7::bigint,
                 'cost_micros', CASE WHEN $8::bigint IS NULL AND n.usage->>'cost_micros' IS NULL THEN NULL
                                    ELSE coalesce((n.usage->>'cost_micros')::numeric, 0) + coalesce($8, 0) END
             )
             FROM runs r
             WHERE r.tenant_id = $1 AND r.id = $2 AND r.status = 'running' AND r.attempts = $3
                AND n.tenant_id = $1 AND n.run_id = r.id AND n.node_id = $4
              RETURNING r.tenant_id, CASE WHEN r.agent_preview IS NULL THEN r.flow_id END AS flow,
                CASE WHEN r.agent_preview IS NOT NULL THEN 'preview'
                     WHEN r.mode='trigger' AND r.package_test_entry IS NULL THEN 'published'
                     ELSE 'draft' END AS source
         )
          SELECT record_ai_totals(tenant_id,flow,source,$9,$10,$11,$12,$13,$6,$7,$8,$14,$15) FROM recorded",
    )
    .bind(tenant).bind(claim.id).bind(claim.attempt).bind(node).bind(&usage.model)
    .bind(as_db_int(usage.input_tokens)).bind(as_db_int(usage.output_tokens))
    .bind(usage.cost_micros.map(as_db_int))
    .bind(detail.map(|d| d.credential))
    .bind(detail.map(|d| d.provider))
    .bind(requested(usage))
    .bind(detail.map_or(0, |d| d.requests))
    .bind(detail.map_or(0, |d| d.priced))
    .bind(detail.map(|d| d.reported))
    .bind(detail.map(|d| as_db_int(d.reported_micros)))
    .fetch_optional(pool).await?;
    Ok(updated.is_some())
}

pub(crate) fn requested(usage: &Usage) -> &str {
    usage
        .detail
        .as_ref()
        .map(|d| d.requested.as_str())
        .filter(|m| wormation_ai::inventory::safe_model(m))
        .unwrap_or("")
}

pub async fn start_reporting(pool: &PgPool) -> Result<()> {
    sqlx::query("INSERT INTO ai_reporting_cutover DEFAULT VALUES ON CONFLICT DO NOTHING")
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn prune_daily(pool: &PgPool) -> Result<u64> {
    Ok(sqlx::query(
        "WITH expired AS (
        SELECT a.tenant_id,a.tableoid AS part,a.ctid AS tid FROM ai_usage_daily a
        JOIN recovery_gates g ON g.subject=a.tenant_id
        WHERE a.day < (date_trunc('month',now() AT TIME ZONE 'UTC')-interval '12 months')::date
          AND (g.deadline IS NULL OR g.deadline<=now())
        ORDER BY a.day LIMIT 1000 FOR UPDATE OF a SKIP LOCKED)
        DELETE FROM ai_usage_daily a USING expired e
        WHERE a.tenant_id=e.tenant_id AND a.tableoid=e.part AND a.ctid=e.tid",
    )
    .execute(pool)
    .await?
    .rows_affected())
}

pub(crate) fn as_db_int(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

#[derive(Clone, Copy)]
pub struct Agent<'a> {
    pub tenant: Uuid,
    pub flow: Uuid,
    pub claim: Claim,
    pub node: &'a str,
    pub attempt: i32,
}

impl Agent<'_> {
    /// Only the worker creates a question. Resume authorizes the exact checkpoint,
    /// including when a sub-flow suspends the same call a second time.
    pub async fn review(
        &self,
        pool: &PgPool,
        ordinal: i32,
        mut request: Value,
        deadline: Option<DateTime<Utc>>,
    ) -> Result<wormation_ai::ToolDecision> {
        use wormation_ai::ToolDecision;
        let mut tx = pool.begin().await?;
        let decision:Option<Value>=sqlx::query_scalar("SELECT preview_decision FROM runs WHERE tenant_id=$1 AND id=$2
            AND attempts=$3 AND status='running' AND NOT cancel_requested AND agent_preview IS NOT NULL AND stop_node=$4 FOR UPDATE")
            .bind(self.tenant).bind(self.claim.id).bind(self.claim.attempt).bind(self.node).fetch_one(&mut *tx).await?;
        if let Some(answer) = decision
            && answer["step"] == ordinal
            && answer["call_id"] == request["call_id"]
        {
            return Ok(if answer["action"] == "sample" {
                ToolDecision::Sample(answer["sample"].clone())
            } else {
                ToolDecision::Run
            });
        }
        let automatic = if request["kind"] == "mcp" {
            let credential = request["credential"]
                .as_str()
                .and_then(|v| v.parse::<Uuid>().ok());
            let reviewed:Option<(String,bool)>=sqlx::query_as("SELECT name,coalesce(mcp_automatic->>($3->>'remoteTool')=mcp_contract($3),false)
                FROM credentials WHERE tenant_id=$1 AND id=$2 AND type='mcpServer' AND NOT protected_only")
                .bind(self.tenant).bind(credential).bind(&request).fetch_optional(&mut *tx).await?;
            if let Some((server, allow)) = reviewed {
                request["server"] = Value::String(server);
                allow && request["pinned"] == true
            } else {
                false
            }
        } else {
            request["automatic"] == true
        };
        if automatic {
            return Ok(ToolDecision::Run);
        }
        request["step"] = ordinal.into();
        if let Some(object) = request.as_object_mut() {
            object.remove("description");
            object.remove("schema");
        }
        sqlx::query("UPDATE runs SET status='waiting',run_after='infinity',worker_id=NULL,
            breakpoint_pause_id=gen_random_uuid(),breakpoint_node=stop_node,
            breakpoint_expires_at=least(clock_timestamp()+interval '30 minutes',$4),
            preview_pending=$3::jsonb || jsonb_build_object('since',clock_timestamp()),preview_decision=NULL
            WHERE tenant_id=$1 AND id=$2")
            .bind(self.tenant).bind(self.claim.id).bind(request).bind(deadline).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(ToolDecision::Waiting)
    }

    // Fence dispatch on the preceding durable step. Only committing the result
    // releases the fence; a lost response must never be treated as a fresh call.
    pub async fn reserve_remote(&self, pool: &PgPool, item: i32, ordinal: i32) -> Result<()> {
        let result = sqlx::query(
            "UPDATE agent_steps s SET pending_remote=true FROM runs r
            WHERE s.tenant_id=$1 AND s.run_id=$2 AND s.node_id=$3 AND s.attempt=$4
            AND s.item_index=$5 AND s.ordinal=$6 AND NOT s.pending_remote
            AND r.tenant_id=s.tenant_id AND r.id=s.run_id AND r.status='running' AND r.attempts=$7
            AND NOT EXISTS (SELECT 1 FROM agent_steps n WHERE n.tenant_id=$1 AND n.run_id=$2
                AND n.node_id=$3 AND n.attempt=$4 AND n.item_index=$5 AND n.ordinal>$6)",
        )
        .bind(self.tenant)
        .bind(self.claim.id)
        .bind(self.node)
        .bind(self.attempt)
        .bind(item)
        .bind(ordinal - 1)
        .bind(self.claim.attempt)
        .execute(pool)
        .await?;
        if result.rows_affected() != 1 {
            return Err(crate::DbError::UncertainTool);
        }
        Ok(())
    }

    pub async fn steps(&self, pool: &PgPool, item: i32) -> Result<Vec<Step>> {
        if self.attempt > 1
            && sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM agent_steps WHERE tenant_id=$1 AND run_id=$2
             AND node_id=$3 AND attempt<$4 AND item_index=$5 AND pending_remote)",
            )
            .bind(self.tenant)
            .bind(self.claim.id)
            .bind(self.node)
            .bind(self.attempt)
            .bind(item)
            .fetch_one(pool)
            .await?
        {
            return Err(crate::DbError::UncertainTool);
        }
        let rows: Vec<(Json<Step>,bool)> = sqlx::query_as(
            "SELECT step,pending_remote FROM agent_steps WHERE tenant_id = $1 AND run_id = $2 AND node_id = $3
               AND attempt = $4 AND item_index = $5 ORDER BY ordinal LIMIT 200",
        )
        .bind(self.tenant)
        .bind(self.claim.id)
        .bind(self.node)
        .bind(self.attempt)
        .bind(item)
        .fetch_all(pool)
        .await?;
        if rows.iter().any(|(_, pending)| *pending) {
            return Err(crate::DbError::UncertainTool);
        }
        Ok(rows.into_iter().map(|(Json(step), _)| step).collect())
    }

    pub async fn append(
        &self,
        pool: &PgPool,
        item: i32,
        ordinal: i32,
        step: &Step,
    ) -> Result<bool> {
        let mut tx = pool.begin().await?;
        sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM runs WHERE tenant_id = $1 AND id = $2
               AND status = 'running' AND attempts = $3 FOR UPDATE",
        )
        .bind(self.tenant)
        .bind(self.claim.id)
        .bind(self.claim.attempt)
        .fetch_one(&mut *tx)
        .await?;
        let result = sqlx::query(
            "INSERT INTO agent_steps (tenant_id, run_id, node_id, attempt, item_index, ordinal, step)
             VALUES ($1, $2, $3, $4, $5, $6, $7) ON CONFLICT DO NOTHING",
        ).bind(self.tenant).bind(self.claim.id).bind(self.node).bind(self.attempt)
        .bind(item).bind(ordinal).bind(Json(step)).execute(&mut *tx).await?;
        if matches!(step.message, Message::Tool { .. }) && result.rows_affected() == 1 {
            sqlx::query(
                "UPDATE agent_steps SET pending_remote=false WHERE tenant_id=$1 AND run_id=$2
                AND node_id=$3 AND attempt=$4 AND item_index=$5 AND ordinal=$6 AND pending_remote",
            )
            .bind(self.tenant)
            .bind(self.claim.id)
            .bind(self.node)
            .bind(self.attempt)
            .bind(item)
            .bind(ordinal - 1)
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query("UPDATE runs SET has_agent_steps = true WHERE tenant_id = $1 AND id = $2 AND NOT has_agent_steps")
            .bind(self.tenant).bind(self.claim.id).execute(&mut *tx).await?;
        let recorded =
            if let Some(usage) = step.usage.as_ref().filter(|_| result.rows_affected() != 0) {
                record_usage(&mut *tx, self.tenant, self.claim, self.node, usage).await?
            } else {
                false
            };
        tx.commit().await?;
        Ok(recorded)
    }

    pub async fn memory(&self, pool: &PgPool, session: &str) -> Result<Vec<Message>> {
        let mut rows: Vec<Json<Vec<Message>>> = sqlx::query_scalar(
            "SELECT m.messages FROM ai_memory m JOIN runs r ON r.tenant_id=m.tenant_id AND r.id=$5
              WHERE m.tenant_id = $1 AND m.flow_id = $2 AND m.node_id = $3 AND m.session_key = $4
              AND m.preview_id IS NOT DISTINCT FROM (r.agent_preview->>'id')::uuid
              AND m.preview_actor IS NOT DISTINCT FROM (r.agent_preview->>'actor')::uuid
              AND (m.preview_id IS NULL OR m.preview_expires_at>now())
              ORDER BY m.id DESC LIMIT 10",
        )
        .bind(self.tenant)
        .bind(self.flow)
        .bind(self.node)
        .bind(session)
        .bind(self.claim.id)
        .fetch_all(pool)
        .await?;
        rows.reverse();
        Ok(rows
            .into_iter()
            .flat_map(|Json(messages)| messages)
            .collect())
    }

    pub async fn remember(
        &self,
        pool: &PgPool,
        session: &str,
        item: i32,
        messages: &[Message],
    ) -> Result<()> {
        let mut tx = pool.begin().await?;
        sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM runs WHERE tenant_id = $1 AND id = $2
               AND status = 'running' AND attempts = $3 FOR SHARE",
        )
        .bind(self.tenant)
        .bind(self.claim.id)
        .bind(self.claim.attempt)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO ai_memory (tenant_id, flow_id, node_id, session_key, run_id, item_index, messages,preview_id,preview_actor,preview_expires_at)
             SELECT $1,$2,$3,$4,$5,$6,$7,(agent_preview->>'id')::uuid,(agent_preview->>'actor')::uuid,
                CASE WHEN agent_preview IS NOT NULL THEN now()+interval '24 hours' END
             FROM runs WHERE tenant_id=$1 AND id=$5 ON CONFLICT DO NOTHING",
        )
        .bind(self.tenant).bind(self.flow).bind(self.node).bind(session).bind(self.claim.id)
        .bind(item).bind(Json(messages)).execute(&mut *tx).await?;
        sqlx::query(
            "DELETE FROM ai_memory WHERE tenant_id=$1 AND id IN (
              SELECT m.id FROM ai_memory m JOIN runs r ON r.tenant_id=m.tenant_id AND r.id=$5
              WHERE m.tenant_id=$1 AND m.flow_id=$2 AND m.node_id=$3 AND m.session_key=$4
              AND m.preview_id IS NOT DISTINCT FROM (r.agent_preview->>'id')::uuid
              AND m.preview_actor IS NOT DISTINCT FROM (r.agent_preview->>'actor')::uuid
              ORDER BY m.id DESC OFFSET 10)",
        )
        .bind(self.tenant)
        .bind(self.flow)
        .bind(self.node)
        .bind(session)
        .bind(self.claim.id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

#[derive(sqlx::FromRow)]
pub struct TraceStep {
    pub attempt: i32,
    pub item_index: i32,
    pub ordinal: i32,
    pub step: Json<Step>,
    pub recorded_at: DateTime<Utc>,
}

pub async fn trace(
    pool: &PgPool,
    tenant: Uuid,
    run: Uuid,
    node: &str,
    limit: i64,
    offset: i64,
) -> Result<(Vec<TraceStep>, i64)> {
    let rows = sqlx::query_as(
        "SELECT attempt, item_index, ordinal, step, recorded_at FROM agent_steps
           WHERE tenant_id = $1 AND run_id = $2 AND node_id = $3
           ORDER BY attempt, item_index, ordinal LIMIT $4 OFFSET $5",
    )
    .bind(tenant)
    .bind(run)
    .bind(node)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;
    let total = sqlx::query_scalar(
        "SELECT count(*) FROM agent_steps WHERE tenant_id = $1 AND run_id = $2 AND node_id = $3",
    )
    .bind(tenant)
    .bind(run)
    .bind(node)
    .fetch_one(pool)
    .await?;
    Ok((rows, total))
}

pub async fn upsert_vectors(
    pool: &PgPool,
    scope: Agent<'_>,
    collection: &str,
    inputs: &[VectorInput],
) -> Result<()> {
    let mut tx = pool.begin().await?;
    lock_vector_writer(&mut tx, scope).await?;
    store_vectors(&mut tx, scope.tenant, collection, None, inputs).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn replace_documents(
    pool: &PgPool,
    scope: Agent<'_>,
    collection: &str,
    documents: &[DocumentVectors],
) -> Result<()> {
    let mut tx = pool.begin().await?;
    lock_vector_writer(&mut tx, scope).await?;
    // Serialize the short replacement transactions within a collection.
    // Searches see either the previous or the committed set of chunks.
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended(
             jsonb_build_array('vector-documents'::text, $1::uuid, $2::text)::text, 0))",
    )
    .bind(scope.tenant)
    .bind(collection)
    .execute(&mut *tx)
    .await?;
    for document in documents {
        let ids: Vec<_> = document
            .chunks
            .iter()
            .map(|chunk| chunk.id.as_str())
            .collect();
        sqlx::query(
            "DELETE FROM ai_vectors WHERE tenant_id = $1 AND collection = $2 AND source_id = $3
               AND NOT (id = ANY($4))",
        )
        .bind(scope.tenant)
        .bind(collection)
        .bind(&document.source_id)
        .bind(&ids)
        .execute(&mut *tx)
        .await?;
        store_vectors(
            &mut tx,
            scope.tenant,
            collection,
            Some(&document.source_id),
            &document.chunks,
        )
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

async fn lock_vector_writer(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: Agent<'_>,
) -> Result<()> {
    sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM runs WHERE tenant_id = $1 AND id = $2
           AND status = 'running' AND attempts = $3 AND NOT cancel_requested FOR SHARE",
    )
    .bind(scope.tenant)
    .bind(scope.claim.id)
    .bind(scope.claim.attempt)
    .fetch_one(&mut **tx)
    .await?;
    Ok(())
}

async fn store_vectors(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    tenant: Uuid,
    collection: &str,
    document: Option<&str>,
    inputs: &[VectorInput],
) -> Result<()> {
    for vector in inputs {
        let updated = sqlx::query(
            "INSERT INTO ai_vectors (tenant_id, collection, id, embedding, metadata, source_id)
             VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT (tenant_id, collection, id)
             DO UPDATE SET embedding = excluded.embedding, metadata = excluded.metadata
                 WHERE ai_vectors.source_id IS NOT DISTINCT FROM excluded.source_id",
        )
        .bind(tenant)
        .bind(collection)
        .bind(&vector.id)
        .bind(&vector.embedding)
        .bind(Json(&vector.metadata))
        .bind(document)
        .execute(&mut **tx)
        .await?;
        if updated.rows_affected() != 1 {
            return Err(crate::DbError::VectorIdConflict);
        }
    }
    Ok(())
}

pub async fn find_vectors(
    pool: &PgPool,
    tenant: Uuid,
    collection: &str,
    embedding: &[f32],
    filter: &Value,
    limit: u32,
) -> Result<Vec<VectorMatch>> {
    let rows: Vec<(String, Json<Value>, f64)> = sqlx::query_as(
        "SELECT id, metadata, embedding::vector <=> $3::real[]::vector AS distance
           FROM ai_vectors WHERE tenant_id = $1 AND collection = $2
             AND cardinality(embedding) = cardinality($3) AND metadata @> $4
           ORDER BY distance, id LIMIT $5",
    )
    .bind(tenant)
    .bind(collection)
    .bind(embedding)
    .bind(Json(filter))
    .bind(i64::from(limit))
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .enumerate()
        .map(|(index, (id, Json(metadata), distance))| VectorMatch {
            id,
            metadata,
            distance,
            rank: index + 1,
        })
        .collect())
}
