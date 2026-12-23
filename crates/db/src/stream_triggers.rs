//! Leases and commits for triggers that keep a connection open.
use std::collections::HashSet;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::types::Json;
use wormation_triggers::Kind;

use crate::{PgPool, Result, Uuid, queue, triggers};

pub const LEASE_SECONDS: i32 = 30;
/// How long an event ID is remembered. The resume position covers everything older.
const DEDUPLICATION_SECONDS: i32 = 7 * 24 * 60 * 60;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// No worker holds the connection yet.
    #[default]
    Waiting,
    Connecting,
    Connected,
    Reconnecting,
    Failed,
    /// The server asked clients not to connect again.
    Stopped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Problem {
    Credential,
    Address,
    Network,
    Response,
    Ended,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Health {
    pub status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<Problem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    pub connected_at: Option<DateTime<Utc>>,
    pub last_event_at: Option<DateTime<Utc>>,
    pub reconnects: u64,
    pub possible_gaps: u64,
    pub skipped_events: u64,
    /// The last event had an ID, so a new connection asks the server to continue after it.
    pub resumable: bool,
}

#[derive(Clone, sqlx::FromRow)]
pub struct Lease {
    pub tenant_id: Uuid,
    pub flow_id: Uuid,
    pub node_id: String,
    pub generation: Uuid,
    pub stream_epoch: i64,
    pub config: Json<Kind>,
    pub state: Json<Value>,
    pub stream_health: Json<Health>,
}

pub type Key = (Uuid, String, i64);

impl Lease {
    pub fn key(&self) -> Key {
        (self.flow_id, self.node_id.clone(), self.stream_epoch)
    }

    pub fn last_event_id(&self) -> Option<&str> {
        self.state.0["lastEventId"].as_str()
    }
}

pub struct Event {
    /// Only events with their own ID can be recognized as duplicates.
    pub key: Option<[u8; 32]>,
    pub input: Value,
}

/// A tenant under recovery must not start runs or keep connections open.
const UNGATED: &str = "NOT EXISTS (SELECT FROM recovery_gates g WHERE g.subject = r.tenant_id
    AND g.deadline > statement_timestamp())";

pub async fn claim(pool: &PgPool, owner: Uuid) -> Result<Option<Lease>> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "WITH ready AS (
            SELECT tenant_id, flow_id, node_id FROM trigger_registrations r
            WHERE kind = 'stream'
              AND (stream_lease_until IS NULL OR stream_lease_until <= statement_timestamp())
              AND stream_health->>'status' IS DISTINCT FROM 'stopped' AND {UNGATED}
            ORDER BY stream_lease_until NULLS FIRST LIMIT 1 FOR UPDATE SKIP LOCKED
         )
         UPDATE trigger_registrations r
            SET stream_owner = $1, stream_epoch = stream_epoch + 1,
                stream_lease_until = statement_timestamp() + $2 * interval '1 second'
         FROM ready WHERE r.tenant_id = ready.tenant_id AND r.flow_id = ready.flow_id
             AND r.node_id = ready.node_id
         RETURNING r.tenant_id, r.flow_id, r.node_id, r.generation, r.stream_epoch, r.config,
                   r.state, r.stream_health"
    )))
    .bind(owner)
    .bind(LEASE_SECONDS)
    .fetch_optional(pool)
    .await?)
}

/// The leases that `owner` still holds. Others were taken over, disabled, republished or gated.
pub async fn held(pool: &PgPool, owner: Uuid) -> Result<HashSet<Key>> {
    let rows: Vec<Key> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT flow_id, node_id, stream_epoch FROM trigger_registrations r
         WHERE kind = 'stream' AND stream_owner = $1
           AND stream_lease_until > statement_timestamp() AND {UNGATED}"
    )))
    .bind(owner)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().collect())
}

/// Renews all leases in one statement. Skips rows that a commit or a publish has locked: a commit
/// renews its own lease, and waiting for a publish could deadlock with it.
pub async fn renew(pool: &PgPool, owner: Uuid) -> Result<()> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "WITH held AS (
            SELECT tenant_id, flow_id, node_id FROM trigger_registrations r
            WHERE kind = 'stream' AND stream_owner = $1
              AND stream_lease_until > statement_timestamp() AND {UNGATED}
            FOR UPDATE SKIP LOCKED
         )
         UPDATE trigger_registrations r
            SET stream_lease_until = statement_timestamp() + $2 * interval '1 second'
         FROM held WHERE r.tenant_id = held.tenant_id AND r.flow_id = held.flow_id
             AND r.node_id = held.node_id"
    )))
    .bind(owner)
    .bind(LEASE_SECONDS)
    .execute(pool)
    .await?;
    Ok(())
}

/// Saves events, resume position and health in one transaction, and renews the lease.
/// Returns the number of new runs, or `None` if the lease was lost.
pub async fn commit(
    pool: &PgPool,
    lease: &Lease,
    events: &[Event],
    last_event_id: Option<&str>,
    health: &Health,
) -> Result<Option<usize>> {
    let Kind::Stream(stream) = &lease.config.0 else {
        return Ok(None);
    };
    let mut tx = pool.begin().await?;
    // Lock in the same order as publishing.
    let active: Option<bool> =
        sqlx::query_scalar("SELECT enabled FROM flows WHERE tenant_id = $1 AND id = $2 FOR SHARE")
            .bind(lease.tenant_id)
            .bind(lease.flow_id)
            .fetch_optional(&mut *tx)
            .await?;
    if active != Some(true) {
        return Ok(None);
    }
    let updated = sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE trigger_registrations r
         SET state = $6, stream_health = $7,
             stream_lease_until = clock_timestamp() + $8 * interval '1 second'
         WHERE tenant_id = $1 AND flow_id = $2 AND node_id = $3 AND generation = $4
           AND stream_epoch = $5 AND stream_lease_until > clock_timestamp() AND {UNGATED}"
    )))
    .bind(lease.tenant_id)
    .bind(lease.flow_id)
    .bind(&lease.node_id)
    .bind(lease.generation)
    .bind(lease.stream_epoch)
    .bind(Json(json!({"lastEventId": last_event_id})))
    .bind(Json(health))
    .bind(LEASE_SECONDS)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 0 {
        return Ok(None);
    }
    let mut runs = 0;
    for event in events {
        if let Some(key) = &event.key
            && !triggers::claim_delivery(
                &mut tx,
                lease.tenant_id,
                lease.flow_id,
                lease.generation,
                key,
                DEDUPLICATION_SECONDS,
            )
            .await?
        {
            continue;
        }
        let start = queue::Start {
            node: Some(&lease.node_id),
            ..queue::Start::new(stream.source.label(), queue::RunMode::Trigger)
        };
        let run = queue::enqueue(
            &mut *tx,
            lease.tenant_id,
            lease.flow_id,
            start,
            &event.input,
            None,
        )
        .await?;
        runs += usize::from(run.is_some());
    }
    tx.commit().await?;
    Ok(Some(runs))
}

/// Lets another worker connect at once.
pub async fn release(pool: &PgPool, lease: &Lease) -> Result<()> {
    sqlx::query(
        "UPDATE trigger_registrations SET stream_lease_until = NULL
         WHERE tenant_id = $1 AND flow_id = $2 AND node_id = $3 AND generation = $4
           AND stream_epoch = $5",
    )
    .bind(lease.tenant_id)
    .bind(lease.flow_id)
    .bind(&lease.node_id)
    .bind(lease.generation)
    .bind(lease.stream_epoch)
    .execute(pool)
    .await?;
    Ok(())
}
