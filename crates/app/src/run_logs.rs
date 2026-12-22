//! Tenant-scoped Log inspection shared by the UI and MCP. Never select item JSON.
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::types::Json;
use wormation_db::{PgPool, RunStatus, Uuid, retention::DataPolicy};
use wormation_engine::log::{LEVELS, LogSummary};

use crate::{Error, Result};

#[derive(Serialize)]
pub struct Page {
    pub entries: Vec<Entry>,
    pub next_cursor: String,
}

#[derive(Serialize)]
pub struct Entry {
    pub node_id: String,
    pub name: String,
    pub finished_at: DateTime<Utc>,
    pub total: u32,
    pub summary: Option<LogSummary>,
    pub availability: &'static str,
}

#[derive(Serialize, Deserialize)]
struct Cursor {
    run: Uuid,
    level: String,
    time: DateTime<Utc>,
    node: String,
}

#[derive(sqlx::FromRow)]
struct Row {
    status: RunStatus,
    data_policy: DataPolicy,
    node_id: String,
    name: String,
    finished_at: DateTime<Utc>,
    total: i32,
    legacy: bool,
    summary: Option<Json<LogSummary>>,
}

pub async fn list(
    pool: &PgPool,
    tenant: Uuid,
    run: Uuid,
    level: &str,
    cursor: &str,
    limit: u32,
) -> Result<Page> {
    if !level.is_empty() && !LEVELS.iter().any(|(key, _)| *key == level) {
        return Err(Error::Invalid("Invalid Log level".into()));
    }
    let after = if cursor.is_empty() {
        None
    } else {
        let invalid = || Error::Invalid("Invalid run logs cursor".into());
        if cursor.len() > 4096 {
            return Err(invalid());
        }
        let bytes = URL_SAFE_NO_PAD.decode(cursor).map_err(|_| invalid())?;
        let key: Cursor = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        if key.run != run || key.level != level {
            return Err(invalid());
        }
        Some(key)
    };
    let limit = if limit == 0 { 10 } else { limit.min(20) };
    // Read names and pins from the immutable snapshot. Pins only substitute
    // for execution in manual runs. Reused checkpoints have no new messages.
    // Read policy and status in the same statement as the retained data.
    let rows = sqlx::query_as::<_, Row>(
        "SELECT r.status, r.data_policy, n.node_id, coalesce(nullif(trim(d->>'name'),''),'Log') AS name,
                n.finished_at, coalesce((n.item_counts->>'main')::int,0) AS total,
                coalesce((d->>'behaviorVersion')::int,1) < 3 AS legacy,
                o.log_summary AS summary
         FROM runs r CROSS JOIN LATERAL jsonb_array_elements(r.definition->'nodes') d
         JOIN node_runs n ON n.tenant_id=r.tenant_id AND n.run_id=r.id AND n.node_id=d->>'id'
         LEFT JOIN node_run_outputs o ON o.tenant_id=n.tenant_id AND o.run_id=n.run_id
              AND o.node_id=n.node_id AND o.port='main'
         WHERE r.tenant_id=$1 AND r.id=$2 AND d->>'type'='core.log'
           AND NOT coalesce((d->>'disabled')::boolean,false)
           AND (r.mode <> 'manual' OR coalesce(d->'pinData','{}')='{}')
           AND n.status='succeeded' AND n.error_count=0 AND n.reused_from IS NULL
           AND n.finished_at IS NOT NULL AND ($3='' OR o.log_summary->>'level'=$3)
           AND ($4::timestamptz IS NULL OR n.finished_at < $4 OR (n.finished_at=$4 AND n.node_id>$5))
         ORDER BY n.finished_at DESC,n.node_id LIMIT $6")
        .bind(tenant).bind(run).bind(level)
        .bind(after.as_ref().map(|c| c.time))
        .bind(after.as_ref().map(|c| &c.node))
        .bind(i64::from(limit)+1)
        .fetch_all(pool).await?;
    if rows.is_empty() {
        sqlx::query("SELECT 1 FROM runs WHERE tenant_id=$1 AND id=$2 AND agent_preview IS NULL")
            .bind(tenant)
            .bind(run)
            .fetch_optional(pool)
            .await?
            .ok_or(Error::NotFound("run"))?;
    }
    // Leave room for the cursor and envelope within MCP's 64 KiB limit.
    // Escaping control characters can expand a 512-byte message sixfold.
    let mut remaining = 59 * 1024;
    let mut entries = Vec::new();
    let count = rows.len();
    for entry in rows.into_iter().take(limit as usize).map(|row| {
        let availability = if row.data_policy.outputs_discarded(row.status) {
            "discarded"
        } else if row.legacy {
            "legacy"
        } else if row.summary.is_some() {
            "retained"
        } else {
            "unavailable"
        };
        Entry {
            node_id: row.node_id,
            name: row.name,
            finished_at: row.finished_at,
            total: row.total as u32,
            availability,
            summary: row
                .summary
                .filter(|_| availability == "retained")
                .map(|v| v.0),
        }
    }) {
        let bytes = serde_json::to_vec(&entry)
            .expect("log entry serializes")
            .len()
            + 1;
        if bytes > remaining && !entries.is_empty() {
            break;
        }
        remaining = remaining.saturating_sub(bytes);
        entries.push(entry);
    }
    let mut next_cursor = String::new();
    if entries.len() < count {
        let last = entries.last().expect("nonempty page");
        next_cursor = URL_SAFE_NO_PAD.encode(
            serde_json::to_vec(&Cursor {
                run,
                level: level.into(),
                time: last.finished_at,
                node: last.node_id.clone(),
            })
            .expect("cursor serializes"),
        );
    }
    Ok(Page {
        entries,
        next_cursor,
    })
}

pub fn preview(config: &Value, item: &Value, index: u32, timezone: &str) -> Result<LogSummary> {
    if !item.is_object()
        || !config.is_object()
        || serde_json::to_vec(&(config, item))
            .expect("JSON serializes")
            .len()
            > 128 * 1024
    {
        return Err(Error::Invalid(
            "Use a configuration and one sample object up to 128 KiB combined".into(),
        ));
    }
    let zone = if timezone.is_empty() { "UTC" } else { timezone };
    wormation_nodes::preview_log(
        config,
        item,
        index,
        zone.parse()
            .map_err(|_| Error::Invalid("Invalid time zone".into()))?,
    )
    .map_err(Error::Invalid)
}
