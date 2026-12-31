//! Read published cron nodes even when their flow has no live registration.
use crate::{PgPool, Result, Uuid};
use chrono::{DateTime, Utc};
use serde_json::Value;

#[derive(sqlx::FromRow)]
pub struct Row {
    pub flow_id: Uuid,
    pub flow_name: String,
    pub version: i64,
    pub draft_version: i64,
    pub in_draft: bool,
    pub active: bool,
    pub zone: String,
    pub node_id: String,
    pub node_name: String,
    pub supported: bool,
    pub config: Value,
    pub registration: Option<Value>,
    pub next_fire_at: Option<DateTime<Utc>>,
}

pub const BATCH: i64 = 128;

pub struct History<'a> {
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub outcome: &'a str,
    pub executed_only: bool,
}

pub async fn page(
    pool: &PgPool,
    tenant: Uuid,
    flow: Option<Uuid>,
    node: &str,
    search: &str,
    after: Option<&(String, Uuid, String)>,
    history: Option<&History<'_>>,
) -> Result<Vec<Row>> {
    // A missing nodes array produces a warning sentinel (empty node ID).
    // Do the draft lookup only for this batch, without reading draft settings.
    Ok(sqlx::query_as(
        "WITH published AS (
           SELECT f.id AS flow_id, v.name AS flow_name, v.version, f.draft_version,
                  f.enabled AS active, coalesce(v.published_timezone, 'UTC') AS zone,
                  CASE WHEN n->>'type' IS NULL THEN '' ELSE coalesce(n->>'id','') END AS node_id,
                  coalesce(n->>'name','') AS node_name,
                  coalesce(n->'behaviorVersion','1'::jsonb)='1'::jsonb AS supported,
                  coalesce(n->'config','null'::jsonb) AS config,
                  r.config AS registration, r.next_fire_at
             FROM flows f
             JOIN flow_versions v ON v.tenant_id=$1 AND v.flow_id=f.id AND v.version=f.published_version
             CROSS JOIN LATERAL jsonb_array_elements(
               CASE WHEN jsonb_typeof(v.definition->'nodes')='array'
                     THEN v.definition->'nodes' ELSE '[{}]'::jsonb END) n
             LEFT JOIN trigger_registrations r ON r.tenant_id=$1 AND r.flow_id=f.id
                  AND r.node_id=n->>'id' AND r.kind='cron'
            WHERE f.tenant_id=$1 AND f.archive_id IS NULL AND f.package_name IS NULL
              AND ($2::uuid IS NULL OR f.id=$2)
              AND (n->>'type'='trigger.cron' OR n->>'type' IS NULL)
              AND ($3='' OR n->>'id'=$3)
         ), recorded AS (
           SELECT DISTINCT ON (flow_id,coalesce(trigger_node,'')) flow_id,
                  coalesce(trigger_node,'') AS node_id, id
             FROM runs WHERE tenant_id=$1 AND created_at >= $10 AND created_at < $11
               AND trigger='cron' AND retry_of IS NULL AND agent_preview IS NULL
               AND ($2 IS NULL OR flow_id=$2) AND ($3='' OR trigger_node=$3)
               AND ($12='' OR status::text=$12)
             ORDER BY flow_id,coalesce(trigger_node,''),created_at DESC,id DESC
         ), inventory AS (
           SELECT p.* FROM published p
            WHERE NOT $13 OR EXISTS (SELECT FROM recorded h WHERE (h.flow_id,h.node_id)=(p.flow_id,p.node_id))
           UNION ALL
           SELECT h.flow_id,f.name,0,f.draft_version,false,'UTC',h.node_id,
                  coalesce((SELECT n->>'name' FROM jsonb_array_elements(r.definition->'nodes') n
                             WHERE n->>'id'=h.node_id LIMIT 1),''),false,'null'::jsonb,NULL,NULL
             FROM recorded h JOIN flows f ON f.tenant_id=$1 AND f.id=h.flow_id
             JOIN runs r ON r.tenant_id=$1 AND r.id=h.id
            WHERE NOT EXISTS (SELECT FROM published p WHERE (p.flow_id,p.node_id)=(h.flow_id,h.node_id))
         ), candidates AS MATERIALIZED (
           SELECT * FROM inventory
            WHERE ($4::text IS NULL OR (flow_name,flow_id,node_id) > ($4,$5,$6))
              AND ($8='' OR node_id='' OR strpos(lower(flow_name),lower($8))>0
                   OR strpos(flow_id::text,lower($8))>0 OR strpos(lower(node_id),lower($8))>0
                   OR strpos(lower(node_name),lower($8))>0
                   OR strpos(lower(coalesce(registration->>'expression',config->>'expression',$9)),lower($8))>0)
            ORDER BY flow_name,flow_id,node_id LIMIT $7
         )
         SELECT c.*, c.version=c.draft_version OR
                coalesce(f.definition->'nodes' @> jsonb_build_array(jsonb_build_object('id', c.node_id)), false) AS in_draft
           FROM candidates c JOIN flows f ON f.tenant_id=$1 AND f.id=c.flow_id
          ORDER BY c.flow_name,c.flow_id,c.node_id",
    )
    .bind(tenant)
    .bind(flow)
    .bind(node)
    .bind(after.map(|p| &p.0))
    .bind(after.map(|p| p.1))
    .bind(after.map(|p| &p.2))
    .bind(BATCH)
    .bind(search)
    .bind(wormation_triggers::Cron::default().expression)
    .bind(history.map(|h| h.from))
    .bind(history.map(|h| h.to))
    .bind(history.map_or("", |h| h.outcome))
    .bind(history.is_some_and(|h| h.executed_only))
    .fetch_all(pool)
    .await?)
}

#[derive(sqlx::FromRow)]
pub struct RunCount {
    pub slot: i32,
    pub idx: i64,
    pub status: String,
    pub first_at: DateTime<Utc>,
    pub count: i64,
}

pub async fn counts(
    pool: &PgPool,
    tenant: Uuid,
    window: &History<'_>,
    ends: &[DateTime<Utc>],
    flows: &[Uuid],
    nodes: &[&str],
) -> Result<Vec<RunCount>> {
    // The app supplies the same exclusive boundaries as the projection engine,
    // including 23/25-hour dates. Never fetch definitions to count executions.
    Ok(sqlx::query_as(
        "SELECT width_bucket(r.created_at,$4::timestamptz[]) AS slot, t.idx,
                r.status::text AS status,min(r.created_at) AS first_at,count(*) AS count
           FROM runs r JOIN unnest($5::uuid[],$6::text[]) WITH ORDINALITY t(flow,node,idx)
             ON r.flow_id=t.flow AND coalesce(r.trigger_node,'')=t.node
          WHERE r.tenant_id=$1 AND r.created_at >= $2 AND r.created_at < $3
            AND r.trigger='cron' AND r.retry_of IS NULL AND r.agent_preview IS NULL
            AND ($7='' OR r.status::text=$7)
          GROUP BY slot,t.idx,r.status ORDER BY t.idx,slot,first_at",
    )
    .bind(tenant)
    .bind(window.from)
    .bind(window.to)
    .bind(ends)
    .bind(flows)
    .bind(nodes)
    .bind(window.outcome)
    .fetch_all(pool)
    .await?)
}

pub async fn incomplete_intervals(
    pool: &PgPool,
    tenant: Uuid,
    window: &History<'_>,
    flow: Option<Uuid>,
    ends: &[DateTime<Utc>],
) -> Result<Vec<i32>> {
    // Retention loses the node ID. Mark only intersecting intervals; a
    // compacted hour or day can span several display slots. Deduplicate
    // the time ranges before expanding them, even on a busy tenant.
    Ok(sqlx::query_scalar(
        "WITH compacted AS (
           SELECT DISTINCT created_at AS start_at,
                  created_at + CASE resolution WHEN 'day' THEN interval '24 hours' ELSE interval '1 hour' END AS end_at
             FROM execution_buckets WHERE tenant_id=$1 AND trigger='cron'
              AND created_at >= $2::timestamptz-interval '24 hours' AND created_at < $3
              AND ($4::uuid IS NULL OR flow_id=$4) AND ($5='' OR status::text=$5)
         )
         SELECT width_bucket(created_at,$6::timestamptz[]) AS slot FROM execution_facts
           WHERE tenant_id=$1 AND trigger='cron' AND created_at >= $2 AND created_at < $3
             AND ($4::uuid IS NULL OR flow_id=$4) AND ($5='' OR status::text=$5)
         GROUP BY slot
         UNION
         SELECT generate_series(width_bucket(start_at,$6::timestamptz[]),
                  width_bucket(least(end_at,$3) - interval '1 microsecond',$6::timestamptz[]))
           FROM compacted WHERE end_at > $2 ORDER BY 1"
    ).bind(tenant).bind(window.from).bind(window.to).bind(flow).bind(window.outcome).bind(ends).fetch_all(pool).await?)
}

#[derive(sqlx::FromRow)]
pub struct Run {
    pub id: Uuid,
    pub created_at: DateTime<Utc>,
    pub status: String,
    pub elapsed_seconds: Option<f64>,
    pub node_name: String,
}

pub async fn executions(
    pool: &PgPool,
    tenant: Uuid,
    window: &History<'_>,
    flow: Uuid,
    node: &str,
    before: Option<(DateTime<Utc>, Uuid)>,
    limit: i64,
) -> Result<Vec<Run>> {
    Ok(sqlx::query_as(
        "WITH selected AS MATERIALIZED (
           SELECT id,created_at,status,started_at,finished_at FROM runs
            WHERE tenant_id=$1 AND flow_id=$2 AND coalesce(trigger_node,'')=$3
              AND created_at >= $4 AND created_at < $5 AND trigger='cron'
              AND retry_of IS NULL AND agent_preview IS NULL AND ($6='' OR status::text=$6)
              AND ($7::timestamptz IS NULL OR (created_at,id)<($7,$8))
            ORDER BY created_at DESC,id DESC LIMIT $9)
         SELECT s.id,s.created_at,s.status::text AS status,
                extract(epoch FROM s.finished_at-s.started_at)::float8 AS elapsed_seconds,
                coalesce((SELECT n->>'name' FROM jsonb_array_elements(r.definition->'nodes') n
                           WHERE n->>'id'=$3 LIMIT 1),'') AS node_name
           FROM selected s JOIN runs r ON r.tenant_id=$1 AND r.id=s.id
          ORDER BY s.created_at DESC,s.id DESC",
    )
    .bind(tenant)
    .bind(flow)
    .bind(node)
    .bind(window.from)
    .bind(window.to)
    .bind(window.outcome)
    .bind(before.map(|p| p.0))
    .bind(before.map(|p| p.1))
    .bind(limit)
    .fetch_all(pool)
    .await?)
}
