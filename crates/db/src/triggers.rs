use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{PgExecutor, Postgres, Transaction, types::Json};
use wormation_engine::FlowDefinition;
use wormation_triggers::{Kind, Missed, Registration, ResponseMode, Webhook, callback, github};

use crate::{
    DbError, PgPool, Result, Uuid, event_triggers::Outcome, maintenance, queue,
    retention::FlowSettings, stream_triggers::Health,
};

pub mod callback_ingress;

pub async fn replace(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    flow: Uuid,
    registrations: &[Registration],
) -> Result<()> {
    // Re-activation must use the published setting even if the tenant or draft
    // changed. Resolve before comparing registrations so unchanged ticks survive.
    let mut resolved;
    let registrations = if registrations
        .iter()
        .any(|r| matches!(&r.kind, Kind::Cron(c) if c.timezone.is_none()))
    {
        let zone: String = sqlx::query_scalar(
            "SELECT coalesce(v.published_timezone, 'UTC') FROM flows f
             JOIN flow_versions v ON v.tenant_id=f.tenant_id AND v.flow_id=f.id AND v.version=f.published_version
             WHERE f.tenant_id=$1 AND f.id=$2"
        ).bind(tenant).bind(flow).fetch_one(&mut **tx).await?;
        resolved = registrations.to_vec();
        for registration in &mut resolved {
            if let Kind::Cron(cron) = &mut registration.kind {
                cron.timezone.get_or_insert_with(|| zone.clone());
            }
        }
        &resolved[..]
    } else {
        registrations
    };
    let rows: Vec<(String, Json<Value>)> = sqlx::query_as(
        "SELECT node_id, config FROM trigger_registrations
         WHERE tenant_id = $1 AND flow_id = $2",
    )
    .bind(tenant)
    .bind(flow)
    .fetch_all(&mut **tx)
    .await?;
    let previous: BTreeMap<_, _> = rows
        .into_iter()
        // A removed trigger kind must not block publishing its replacement.
        .filter_map(|(node_id, Json(config))| {
            Some((node_id, serde_json::from_value::<Kind>(config).ok()?))
        })
        .collect();
    let unchanged: Vec<_> = registrations
        .iter()
        .filter(|registration| previous.get(&registration.node_id) == Some(&registration.kind))
        .map(|registration| registration.node_id.as_str())
        .collect();
    sqlx::query(
        "DELETE FROM trigger_registrations
         WHERE tenant_id = $1 AND flow_id = $2 AND node_id <> ALL($3)",
    )
    .bind(tenant)
    .bind(flow)
    .bind(&unchanged)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "DELETE FROM trigger_deliveries d WHERE tenant_id = $1 AND flow_id = $2
         AND NOT EXISTS (SELECT 1 FROM trigger_registrations r
            WHERE r.tenant_id = d.tenant_id AND r.flow_id = d.flow_id AND r.generation = d.generation)",
    ).bind(tenant).bind(flow).execute(&mut **tx).await?;
    let saved_at: DateTime<Utc> = sqlx::query_scalar("SELECT now()")
        .fetch_one(&mut **tx)
        .await?;
    for registration in registrations {
        if unchanged.contains(&registration.node_id.as_str()) {
            continue;
        }
        let route_key;
        let (kind, key, next) = match &registration.kind {
            Kind::Webhook(webhook) | Kind::RestrictedWebhook(webhook) => {
                ("webhook", webhook.path.as_str(), None)
            }
            Kind::GitHubIssues(issues) => (github::REGISTRATION, issues.path.as_str(), None),
            Kind::Callback(trigger) => {
                let Some((package, kind)) = callback::identity(&trigger.node) else {
                    return Err(DbError::Sqlx(sqlx::Error::Protocol(
                        "callback triggers require an installed plugin".into(),
                    )));
                };
                route_key = callback::route_key(package, kind, &trigger.app, &trigger.account);
                (callback::REGISTRATION, route_key.as_str(), None)
            }
            Kind::Cron(cron) => (
                "cron",
                registration.node_id.as_str(),
                cron.next_after(saved_at)?,
            ),
            Kind::Poll(_) => ("poll", registration.node_id.as_str(), Some(saved_at)),
            Kind::Stream(_) => ("stream", registration.node_id.as_str(), None),
        };
        let result = sqlx::query(
            "INSERT INTO trigger_registrations (tenant_id, flow_id, node_id, kind, key, config, next_fire_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        ).bind(tenant).bind(flow).bind(&registration.node_id).bind(kind).bind(key)
        .bind(Json(&registration.kind)).bind(next).execute(&mut **tx).await;
        if let Err(sqlx::Error::Database(err)) = &result
            && err.constraint() == Some("trigger_webhook_path_idx")
        {
            return Err(DbError::WebhookPathTaken);
        }
        result?;
    }
    Ok(())
}

pub struct WebhookRoute {
    pub tenant_id: Uuid,
    pub flow_id: Uuid,
    pub node_id: String,
    pub config: Webhook,
}

pub struct GitHubIssuesRoute {
    pub tenant_id: Uuid,
    pub flow_id: Uuid,
    pub node_id: String,
    pub generation: Uuid,
    pub config: github::Issues,
}

pub enum Ingress {
    Webhook(WebhookRoute),
    GitHubIssues(GitHubIssuesRoute),
}

#[derive(sqlx::FromRow)]
pub struct SavedTrigger {
    pub flow_id: Uuid,
    pub node_id: String,
    pub kind: String,
    pub key: String,
    pub next_fire_at: Option<DateTime<Utc>>,
    pub is_poll: bool,
    #[sqlx(flatten)]
    pub poll: PollHealth,
    /// Only for triggers that keep a connection open.
    pub stream: Option<Json<Health>>,
    #[sqlx(flatten)]
    pub delivery: DeliveryHealth,
}

#[derive(serde::Serialize, sqlx::FromRow)]
pub struct DeliveryHealth {
    pub delivery_received_at: Option<DateTime<Utc>>,
    pub delivery_outcome: Option<String>,
}

#[derive(serde::Serialize, sqlx::FromRow)]
pub struct PollHealth {
    pub last_attempt_at: Option<DateTime<Utc>>,
    pub last_success_at: Option<DateTime<Utc>>,
    pub next_poll_at: Option<DateTime<Utc>>,
    pub outcome: Option<Outcome>,
    pub in_progress: bool,
    pub overdue: bool,
    pub previously_polled: bool,
}

pub async fn list(pool: &PgPool, tenant: Uuid, flow: Uuid) -> Result<Vec<SavedTrigger>> {
    list_for_flows(pool, tenant, &[flow]).await
}

pub async fn list_for_flows(
    executor: impl PgExecutor<'_>,
    tenant: Uuid,
    flows: &[Uuid],
) -> Result<Vec<SavedTrigger>> {
    Ok(sqlx::query_as(
        "SELECT flow_id, node_id, coalesce(config->>'source', kind) AS kind, key, next_fire_at,
                kind = 'poll' AS is_poll,
                CASE WHEN kind = 'stream' THEN CASE
                    WHEN stream_health->>'status' = 'stopped' OR stream_lease_until > now() THEN stream_health
                    ELSE stream_health || jsonb_build_object('status', 'waiting') END END AS stream,
                poll_last_attempt_at AS last_attempt_at,
                poll_last_success_at AS last_success_at,
                CASE WHEN kind = 'poll' AND poll_lease_until IS DISTINCT FROM next_fire_at
                     THEN next_fire_at END AS next_poll_at,
                poll_outcome AS outcome,
                coalesce(poll_lease_until = next_fire_at AND poll_lease_until > now(), false) AS in_progress,
                kind = 'poll' AND coalesce(next_fire_at <= now() - interval '5 seconds'
                    OR (poll_lease_until = next_fire_at AND next_fire_at <= now()), false) AS overdue,
                 state ? 'lastPollAt' AS previously_polled, delivery_received_at, delivery_outcome
         FROM trigger_registrations
          WHERE tenant_id = $1 AND flow_id = ANY($2) ORDER BY flow_id, node_id",
    )
    .bind(tenant)
    .bind(flows)
    .fetch_all(executor)
    .await?)
}

pub async fn tenant_slug(pool: &PgPool, tenant: Uuid) -> Result<Option<String>> {
    Ok(sqlx::query_scalar("SELECT slug FROM tenants WHERE id = $1")
        .bind(tenant)
        .fetch_optional(pool)
        .await?)
}

pub async fn rotate_legacy_secret(
    pool: &PgPool,
    tenant: Uuid,
    flow: Uuid,
    hash: &[u8],
) -> Result<bool> {
    let updated = sqlx::query(
        "UPDATE flows SET legacy_webhook_secret_hash = $3 WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant)
    .bind(flow)
    .bind(hash)
    .execute(pool)
    .await?;
    Ok(updated.rows_affected() != 0)
}

pub async fn legacy(pool: &PgPool, flow: Uuid) -> Result<Option<(Uuid, Option<Vec<u8>>)>> {
    Ok(sqlx::query_as(
        "SELECT route.tenant_id, f.legacy_webhook_secret_hash
         FROM flow_routes route JOIN flows f ON f.tenant_id = route.tenant_id AND f.id = route.flow_id
         WHERE route.flow_id = $1 AND f.enabled",
    )
    .bind(flow)
    .fetch_optional(pool)
    .await?)
}

pub async fn enqueue_legacy(
    pool: &PgPool,
    tenant: Uuid,
    flow: Uuid,
    hash: Option<&[u8]>,
    input: &serde_json::Value,
) -> Result<Option<Uuid>> {
    let mut tx = pool.begin().await?;
    let still_active: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM flows WHERE tenant_id = $1 AND id = $2 AND enabled
         AND ($3::bytea IS NULL OR legacy_webhook_secret_hash = $3) FOR SHARE",
    )
    .bind(tenant)
    .bind(flow)
    .bind(hash)
    .fetch_optional(&mut *tx)
    .await?;
    if still_active.is_none() {
        return Ok(None);
    }
    let start = queue::Start::new("webhook", queue::RunMode::Trigger);
    let run = queue::enqueue(&mut *tx, tenant, flow, start, input, None).await?;
    tx.commit().await?;
    Ok(run)
}

async fn enforce_webhook_limit(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    route: &WebhookRoute,
) -> Result<()> {
    if let Some(limit) = route.config.requests_per_minute.filter(|limit| *limit != 0) {
        let accepted = sqlx::query(
            "INSERT INTO webhook_request_windows AS w (tenant_id, flow_id, node_id, started_at, accepted)
             VALUES ($1, $2, $3, date_trunc('minute', statement_timestamp()), 1)
             ON CONFLICT (tenant_id, flow_id, node_id) DO UPDATE
                 SET started_at = greatest(w.started_at, EXCLUDED.started_at),
                     accepted = CASE WHEN w.started_at < EXCLUDED.started_at THEN 1 ELSE w.accepted + 1 END
             WHERE w.started_at < EXCLUDED.started_at OR w.accepted < $4",
        )
        .bind(route.tenant_id)
        .bind(route.flow_id)
        .bind(&route.node_id)
        .bind(limit as i32)
        .execute(&mut **tx)
        .await?;
        if accepted.rows_affected() == 0 {
            return Err(crate::DbError::WebhookRateLimited);
        }
    }
    Ok(())
}

pub async fn enqueue_webhook(
    pool: &PgPool,
    route: &WebhookRoute,
    input: &serde_json::Value,
) -> Result<Option<Uuid>> {
    let mut tx = pool.begin().await?;
    // Lock in the same order as SaveFlow. The active registration and saved
    // definition must be from the same revision.
    let active: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM flows WHERE tenant_id = $1 AND id = $2 AND enabled FOR SHARE",
    )
    .bind(route.tenant_id)
    .bind(route.flow_id)
    .fetch_optional(&mut *tx)
    .await?;
    if active.is_none() {
        return Ok(None);
    }
    let still_active: Option<String> = sqlx::query_scalar(
        "SELECT node_id FROM trigger_registrations WHERE tenant_id = $1 AND flow_id = $2
         AND node_id = $3 AND config = $4 FOR SHARE",
    )
    .bind(route.tenant_id)
    .bind(route.flow_id)
    .bind(&route.node_id)
    .bind(Json(Kind::from(route.config.clone())))
    .fetch_optional(&mut *tx)
    .await?;
    if still_active.is_none() {
        return Ok(None);
    }
    enforce_webhook_limit(&mut tx, route).await?;
    let start = webhook_start(&route.node_id, &route.config, queue::RunMode::Trigger);
    let run = queue::enqueue(&mut *tx, route.tenant_id, route.flow_id, start, input, None).await?;
    tx.commit().await?;
    Ok(run)
}

fn webhook_start<'a>(node: &'a str, config: &Webhook, mode: queue::RunMode) -> queue::Start<'a> {
    queue::Start {
        node: Some(node),
        response: (config.response_mode != ResponseMode::Immediately)
            .then_some((config.response_mode, config.timeout_seconds)),
        ..queue::Start::new("webhook", mode)
    }
}

pub struct Listen<'a> {
    pub tenant: Uuid,
    pub user: Uuid,
    pub flow: Uuid,
    pub node: &'a str,
    pub config: &'a Webhook,
    pub token_hash: &'a [u8],
    pub definition: &'a FlowDefinition,
    pub settings: Option<&'a FlowSettings>,
    pub table_authority: crate::internal_tables::Authority,
}

pub async fn listen(pool: &PgPool, listen: Listen<'_>) -> Result<Option<Uuid>> {
    Ok(sqlx::query_scalar(
        "INSERT INTO webhook_listeners (tenant_id, user_id, flow_id, node_id, config, token_hash, definition, settings,
                                        internal_table_access, internal_table_actor)
         SELECT tenant_id, $2, id, $4, $5, $6, $7,
           CASE WHEN $8::jsonb IS NULL THEN settings
                WHEN settings ? 'timezone' AND NOT ($8 ? 'timezone') THEN jsonb_set($8, '{timezone}', settings->'timezone')
                ELSE $8 END, $9, $10 FROM flows
         WHERE tenant_id = $1 AND id = $3 AND archive_id IS NULL FOR SHARE
         RETURNING id",
    ).bind(listen.tenant).bind(listen.user).bind(listen.flow).bind(listen.node).bind(Json(listen.config))
      .bind(listen.token_hash).bind(Json(listen.definition)).bind(listen.settings.map(Json))
      .bind(listen.table_authority.access.code()).bind(listen.table_authority.actor)
     .fetch_optional(pool).await?)
}

pub async fn listener_status(
    pool: &PgPool,
    tenant: Uuid,
    user: Uuid,
    id: Uuid,
) -> Result<Option<Option<Uuid>>> {
    Ok(sqlx::query_scalar(
        "SELECT run_id FROM webhook_listeners WHERE tenant_id = $1 AND user_id = $2
         AND id = $3 AND expires_at > now()",
    )
    .bind(tenant)
    .bind(user)
    .bind(id)
    .fetch_optional(pool)
    .await?)
}

pub async fn cancel_listener(pool: &PgPool, tenant: Uuid, user: Uuid, id: Uuid) -> Result<()> {
    sqlx::query("DELETE FROM webhook_listeners WHERE tenant_id = $1 AND user_id = $2 AND id = $3")
        .bind(tenant)
        .bind(user)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

#[derive(sqlx::FromRow)]
pub struct TestListener {
    pub id: Uuid,
    pub tenant_id: Uuid,
    pub config: Json<Webhook>,
    pub sample_id: Option<Uuid>,
}

pub async fn lookup_listener(
    pool: &PgPool,
    tenant: &str,
    path: &str,
    token_hash: &[u8],
) -> Result<Option<TestListener>> {
    Ok(sqlx::query_as(
        "SELECT l.id, l.tenant_id, l.config, l.sample_id FROM webhook_listeners l
         JOIN tenants t ON t.id = l.tenant_id
         LEFT JOIN trigger_samples s ON s.tenant_id = l.tenant_id AND s.id = l.sample_id
         WHERE t.slug = $1 AND l.token_hash = $2 AND l.config->>'path' = $3
            AND (l.definition IS NOT NULL OR (s.status = 'pending' AND s.wait_until > now()))
            AND l.expires_at > now()",
    )
    .bind(tenant)
    .bind(token_hash)
    .bind(path)
    .fetch_optional(pool)
    .await?)
}

pub async fn enqueue_listener(
    pool: &PgPool,
    tenant: Uuid,
    id: Uuid,
    input: &serde_json::Value,
    trace_detail: bool,
) -> Result<Option<Uuid>> {
    let mut tx = pool.begin().await?;
    let active: Option<Uuid> = sqlx::query_scalar(
        "SELECT f.id FROM webhook_listeners l JOIN flows f
           ON f.tenant_id = l.tenant_id AND f.id = l.flow_id
         WHERE l.tenant_id = $1 AND l.id = $2 AND f.archive_id IS NULL FOR SHARE OF f",
    )
    .bind(tenant)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    if active.is_none() {
        return Ok(None);
    }
    #[derive(sqlx::FromRow)]
    struct Draft {
        flow_id: Uuid,
        node_id: String,
        config: Json<Webhook>,
        definition: Json<FlowDefinition>,
        settings: Option<Json<FlowSettings>>,
        internal_table_access: i16,
        internal_table_actor: Option<Uuid>,
    }
    let row: Option<Draft> = sqlx::query_as(
        "SELECT flow_id, node_id, config, definition, settings, internal_table_access, internal_table_actor FROM webhook_listeners
         WHERE tenant_id = $1 AND id = $2 AND definition IS NOT NULL AND expires_at > now() FOR UPDATE",
    ).bind(tenant).bind(id).fetch_optional(&mut *tx).await?;
    let Some(draft) = row else {
        return Ok(None);
    };
    let start = queue::Start {
        settings: draft.settings.as_ref().map(|settings| &settings.0),
        trace_detail,
        table_authority: crate::internal_tables::Authority {
            access: crate::internal_tables::Access::from_code(draft.internal_table_access),
            actor: draft.internal_table_actor,
        },
        ..webhook_start(&draft.node_id, &draft.config.0, queue::RunMode::Manual)
    };
    let run = queue::enqueue(
        &mut *tx,
        tenant,
        draft.flow_id,
        start,
        input,
        Some(&draft.definition.0),
    )
    .await?;
    sqlx::query("UPDATE webhook_listeners SET definition = NULL, settings = NULL, run_id = $3 WHERE tenant_id = $1 AND id = $2")
        .bind(tenant).bind(id).bind(run).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(run)
}

pub async fn lookup_webhook(
    pool: &PgPool,
    tenant_slug: &str,
    path: &str,
) -> Result<Option<WebhookRoute>> {
    Ok(match lookup_ingress(pool, tenant_slug, path).await? {
        Some(Ingress::Webhook(route)) => Some(route),
        _ => None,
    })
}

pub async fn lookup_ingress(
    pool: &PgPool,
    tenant_slug: &str,
    path: &str,
) -> Result<Option<Ingress>> {
    let found: Option<(Uuid, Uuid, String, Uuid, Json<Kind>)> = sqlx::query_as(
        "SELECT r.tenant_id, r.flow_id, r.node_id, r.generation, r.config FROM tenants t
         JOIN trigger_registrations r ON r.tenant_id = t.id
         WHERE t.slug = $1 AND r.kind IN ('webhook', 'github_issues') AND r.key = $2",
    )
    .bind(tenant_slug)
    .bind(path)
    .fetch_optional(pool)
    .await?;
    Ok(found.and_then(
        |(tenant_id, flow_id, node_id, generation, Json(kind))| match kind {
            Kind::Webhook(config) | Kind::RestrictedWebhook(config) => {
                Some(Ingress::Webhook(WebhookRoute {
                    tenant_id,
                    flow_id,
                    node_id,
                    config,
                }))
            }
            Kind::GitHubIssues(config) => Some(Ingress::GitHubIssues(GitHubIssuesRoute {
                tenant_id,
                flow_id,
                node_id,
                generation,
                config,
            })),
            Kind::Cron(_) | Kind::Poll(_) | Kind::Stream(_) | Kind::Callback(_) => None,
        },
    ))
}

pub enum GitHubDelivery {
    Enqueued(Uuid),
    Duplicate,
    Ignored,
}

pub async fn deliver_github_issues(
    pool: &PgPool,
    route: &GitHubIssuesRoute,
    delivery: Option<(&[u8; 32], &Value)>,
) -> Result<Option<GitHubDelivery>> {
    let mut tx = pool.begin().await?;
    // Take locks in the same order as publish/deactivate; use the generation
    // read before authentication so a stale request cannot reach a new route.
    let active: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM flows WHERE tenant_id = $1 AND id = $2 AND enabled FOR SHARE",
    )
    .bind(route.tenant_id)
    .bind(route.flow_id)
    .fetch_optional(&mut *tx)
    .await?;
    if active.is_none() {
        return Ok(None);
    }
    let current: Option<Uuid> = sqlx::query_scalar(
        "SELECT generation FROM trigger_registrations
         WHERE tenant_id = $1 AND flow_id = $2 AND node_id = $3 AND generation = $4
           AND kind = 'github_issues' FOR UPDATE",
    )
    .bind(route.tenant_id)
    .bind(route.flow_id)
    .bind(&route.node_id)
    .bind(route.generation)
    .fetch_optional(&mut *tx)
    .await?;
    if current.is_none() {
        return Ok(None);
    }
    let (result, outcome) = if let Some((key, input)) = delivery {
        if !claim_delivery(
            &mut tx,
            route.tenant_id,
            route.flow_id,
            route.generation,
            key,
            604_800,
        )
        .await?
        {
            (GitHubDelivery::Duplicate, "duplicate")
        } else {
            let start = queue::Start {
                node: Some(&route.node_id),
                ..queue::Start::new("github_issues", queue::RunMode::Trigger)
            };
            let Some(run) =
                queue::enqueue(&mut *tx, route.tenant_id, route.flow_id, start, input, None)
                    .await?
            else {
                return Ok(None);
            };
            (GitHubDelivery::Enqueued(run), "enqueued")
        }
    } else {
        (GitHubDelivery::Ignored, "ignored")
    };
    sqlx::query(
        "UPDATE trigger_registrations SET delivery_received_at = statement_timestamp(), delivery_outcome = $4
         WHERE tenant_id = $1 AND flow_id = $2 AND node_id = $3",
    )
    .bind(route.tenant_id)
    .bind(route.flow_id)
    .bind(&route.node_id)
    .bind(outcome)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Some(result))
}

pub(crate) async fn claim_delivery(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    flow: Uuid,
    generation: Uuid,
    key: &[u8; 32],
    window_seconds: i32,
) -> Result<bool> {
    let result = sqlx::query(
        "INSERT INTO trigger_deliveries AS d (tenant_id, flow_id, generation, event_key, expires_at)
         VALUES ($1, $2, $3, $4, statement_timestamp() + $5::integer * interval '1 second')
         ON CONFLICT (tenant_id, flow_id, generation, event_key) DO UPDATE
             SET expires_at = EXCLUDED.expires_at
         WHERE d.expires_at <= statement_timestamp()",
    )
    .bind(tenant)
    .bind(flow)
    .bind(generation)
    .bind(key.as_slice())
    .bind(window_seconds)
    .execute(&mut **tx)
    .await?;
    Ok(result.rows_affected() != 0)
}

pub async fn prune_ingress_deliveries(pool: &PgPool) -> Result<()> {
    sqlx::query(
        "WITH expired AS (
             SELECT tenant_id, flow_id, generation, event_key FROM trigger_deliveries
             WHERE expires_at <= statement_timestamp() ORDER BY expires_at
             LIMIT 10000 FOR UPDATE SKIP LOCKED
         )
         DELETE FROM trigger_deliveries d USING expired e
         WHERE d.tenant_id = e.tenant_id AND d.flow_id = e.flow_id
           AND d.generation = e.generation AND d.event_key = e.event_key",
    )
    .execute(pool)
    .await?;
    Ok(())
}

#[derive(sqlx::FromRow)]
struct Due {
    tenant_id: Uuid,
    flow_id: Uuid,
    node_id: String,
    config: Json<Kind>,
    next_fire_at: DateTime<Utc>,
}

/// Claim and advance schedules in the same transaction that enqueues runs.
pub async fn fire_due(pool: &PgPool) -> Result<usize> {
    let mut tx = pool.begin().await?;
    if !maintenance::try_lock(&mut tx, maintenance::Task::CronScheduler).await? {
        return Ok(0);
    }
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT now()")
        .fetch_one(&mut *tx)
        .await?;
    let due: Vec<Due> = sqlx::query_as(
        "SELECT r.tenant_id, r.flow_id, r.node_id, r.config, r.next_fire_at
         FROM flows f JOIN trigger_registrations r ON r.tenant_id = f.tenant_id AND r.flow_id = f.id
         WHERE r.kind = 'cron' AND r.next_fire_at <= $1 AND f.enabled
           AND NOT EXISTS (SELECT FROM recovery_gates g WHERE g.subject=r.tenant_id
                           AND g.deadline>statement_timestamp())
         ORDER BY r.next_fire_at LIMIT 100 FOR SHARE OF f SKIP LOCKED FOR UPDATE OF r SKIP LOCKED",
    )
    .bind(now)
    .fetch_all(&mut *tx)
    .await?;
    let mut enqueued = 0;
    for row in due {
        let Kind::Cron(cron) = row.config.0 else {
            continue;
        };
        // A normally scheduled tick is not a missed occurrence. Skip only
        // if the scheduler lagged by more than one poll interval plus jitter.
        if cron.missed == Missed::CatchUpOnce
            || now - row.next_fire_at < chrono::Duration::seconds(2)
        {
            let input = cron.input(row.next_fire_at, now)?;
            let start = queue::Start {
                node: Some(&row.node_id),
                ..queue::Start::new("cron", queue::RunMode::Trigger)
            };
            if queue::enqueue(&mut *tx, row.tenant_id, row.flow_id, start, &input, None)
                .await?
                .is_some()
            {
                enqueued += 1;
            }
        }
        sqlx::query(
            "UPDATE trigger_registrations SET next_fire_at = $4
             WHERE tenant_id = $1 AND flow_id = $2 AND node_id = $3",
        )
        .bind(row.tenant_id)
        .bind(row.flow_id)
        .bind(&row.node_id)
        .bind(cron.next_after(now)?)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(enqueued)
}
