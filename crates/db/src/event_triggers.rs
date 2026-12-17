use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{Postgres, Transaction, types::Json};
use wormation_credentials::Address;
use wormation_triggers::Kind;

use crate::{PgPool, Result, Uuid, queue};

#[derive(sqlx::FromRow)]
pub struct Claim {
    pub tenant_id: Uuid,
    pub flow_id: Uuid,
    pub node_id: String,
    pub generation: Uuid,
    pub config: Json<Kind>,
    pub state: Json<Value>,
    pub next_fire_at: DateTime<Utc>,
}

impl Claim {
    pub fn mqtt_session_id(&self) -> Uuid {
        self.state.0["mqttSessionId"]
            .as_str()
            .and_then(|id| id.parse().ok())
            .unwrap_or(self.generation)
    }
}

/// Rotate broker sessions without changing the generation used for event deduplication.
pub(crate) async fn restart_mqtt_sessions(
    tx: &mut Transaction<'_, Postgres>,
    address: Address,
) -> Result<()> {
    sqlx::query(
        "UPDATE trigger_registrations
         SET state = (state - 'lastPollAt') || jsonb_build_object('mqttSessionId', gen_random_uuid()),
             next_fire_at = clock_timestamp(),
             poll_lease_until = NULL,
             poll_last_attempt_at = NULL,
             poll_last_success_at = NULL,
             poll_outcome = NULL
         WHERE tenant_id = $1 AND kind = 'poll' AND config->>'source' = 'mqtt'
           AND config->>'credential' = $2",
    )
    .bind(address.tenant)
    .bind(address.credential.to_string())
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Claim without holding a transaction while performing network or file I/O.
/// The returned timestamp also fences finish against an expired/reclaimed poll.
pub async fn claim(pool: &PgPool) -> Result<Option<Claim>> {
    Ok(sqlx::query_as(
        "WITH ready AS (
            SELECT tenant_id, flow_id, node_id FROM trigger_registrations
            WHERE kind = 'poll' AND next_fire_at <= now()
              AND NOT EXISTS (SELECT FROM recovery_gates g WHERE g.subject=trigger_registrations.tenant_id
                              AND g.deadline>statement_timestamp())
            ORDER BY next_fire_at LIMIT 1 FOR UPDATE SKIP LOCKED
         )
         UPDATE trigger_registrations r
            SET next_fire_at = statement_timestamp() + interval '45 seconds',
                poll_lease_until = statement_timestamp() + interval '45 seconds',
                poll_last_attempt_at = statement_timestamp()
         FROM ready WHERE r.tenant_id = ready.tenant_id AND r.flow_id = ready.flow_id AND r.node_id = ready.node_id
         RETURNING r.tenant_id, r.flow_id, r.node_id, r.generation, r.config, r.state, r.next_fire_at",
    ).fetch_optional(pool).await?)
}

pub struct Event {
    pub key: [u8; 32],
    pub input: Value,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum Outcome {
    NoRuns,
    RunsEnqueued,
    SourceError,
    TimedOut,
}

pub enum PollResult {
    Success {
        events: Vec<Event>,
        cursor: Option<Value>,
    },
    SourceError,
    TimedOut,
}

pub async fn finish(pool: &PgPool, claim: &Claim, result: PollResult) -> Result<Option<usize>> {
    let Kind::Poll(poll) = &claim.config.0 else {
        return Ok(None);
    };
    let mut tx = pool.begin().await?;
    let active: Option<bool> =
        sqlx::query_scalar("SELECT enabled FROM flows WHERE tenant_id = $1 AND id = $2 FOR SHARE")
            .bind(claim.tenant_id)
            .bind(claim.flow_id)
            .fetch_optional(&mut *tx)
            .await?;
    if active != Some(true) {
        return Ok(None);
    }
    let (events, cursor, error) = match result {
        PollResult::Success { events, cursor } => (events, cursor, None),
        PollResult::SourceError => (Vec::new(), None, Some(Outcome::SourceError)),
        PollResult::TimedOut => (Vec::new(), None, Some(Outcome::TimedOut)),
    };
    let updated = sqlx::query(
        "UPDATE trigger_registrations
         SET next_fire_at = clock_timestamp() + $6 * interval '1 second',
             state = coalesce($7, state) || jsonb_build_object('lastPollAt', now()),
             poll_lease_until = NULL
         WHERE tenant_id = $1 AND flow_id = $2 AND node_id = $3
           AND generation = $4 AND next_fire_at = $5 AND next_fire_at > now()
           AND state->>'mqttSessionId' IS NOT DISTINCT FROM $8",
    )
    .bind(claim.tenant_id)
    .bind(claim.flow_id)
    .bind(&claim.node_id)
    .bind(claim.generation)
    .bind(claim.next_fire_at)
    .bind(i64::from(poll.interval_seconds))
    .bind(cursor.map(Json))
    .bind(claim.state.0["mqttSessionId"].as_str())
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 0 {
        return Ok(None);
    }

    let mut inserted = 0;
    for event in events {
        let recorded = sqlx::query(
            "INSERT INTO trigger_deliveries (tenant_id, flow_id, generation, event_key)
             VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
        )
        .bind(claim.tenant_id)
        .bind(claim.flow_id)
        .bind(claim.generation)
        .bind(event.key.as_slice())
        .execute(&mut *tx)
        .await?;
        if recorded.rows_affected() == 0 {
            continue;
        }
        let start = queue::Start {
            node: Some(&claim.node_id),
            ..queue::Start::new(poll.label(), queue::RunMode::Trigger)
        };
        if queue::enqueue(
            &mut *tx,
            claim.tenant_id,
            claim.flow_id,
            start,
            &event.input,
            None,
        )
        .await?
        .is_some()
        {
            inserted += 1;
        }
    }
    let outcome = error.unwrap_or(if inserted == 0 {
        Outcome::NoRuns
    } else {
        Outcome::RunsEnqueued
    });
    sqlx::query(
        "UPDATE trigger_registrations
         SET poll_outcome = $4,
             poll_last_success_at = CASE WHEN $5 THEN clock_timestamp() ELSE poll_last_success_at END
         WHERE tenant_id = $1 AND flow_id = $2 AND node_id = $3",
    )
    .bind(claim.tenant_id)
    .bind(claim.flow_id)
    .bind(&claim.node_id)
    .bind(outcome)
    .bind(error.is_none())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Some(inserted))
}
