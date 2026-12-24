use std::collections::BTreeMap;

use wormation_triggers::callback::{self, Declaration, Trigger};

use super::*;
use crate::plugins::UploadResult;

/// One administrator-configured callback. Only the server creates it.
#[derive(Clone, Copy)]
pub struct App<'a> {
    pub tenant: Uuid,
    pub package: &'a str,
    pub kind: &'a str,
    pub app: &'a str,
}

type Declarations = BTreeMap<String, Declaration>;

/// Called in the installation transaction after checking the component.
pub async fn record(
    db: &mut sqlx::PgConnection,
    tenant: Uuid,
    installed: &UploadResult,
    declarations: &Declarations,
) -> Result<()> {
    if let UploadResult::Installed(row) = installed
        && !declarations.is_empty()
    {
        sqlx::query(
            "UPDATE plugin_versions SET callback_triggers = $3
             WHERE tenant_id = $1 AND installation = $2 AND NOT enabled",
        )
        .bind(tenant)
        .bind(row.installation)
        .bind(Json(declarations))
        .execute(db)
        .await?;
    }
    Ok(())
}

/// The declaration of an enabled, installed or linked node type.
pub async fn declaration(pool: &PgPool, tenant: Uuid, node: &str) -> Result<Option<Declaration>> {
    if callback::identity(node).is_none() {
        return Ok(None);
    }
    let found: Option<Option<Json<Declaration>>> = sqlx::query_scalar(
        "SELECT callback_triggers -> $2::text FROM plugin_versions
         WHERE tenant_id = $1 AND $2 = ANY(kinds) AND enabled
         UNION ALL
         SELECT callback_triggers -> $2::text FROM plugin_dev_links
         WHERE tenant_id = $1 AND $2 = ANY(kinds)
           AND EXISTS (SELECT FROM plugin_dev_settings WHERE enabled)",
    )
    .bind(tenant)
    .bind(node)
    .fetch_optional(pool)
    .await?;
    Ok(found.flatten().map(|Json(declaration)| declaration))
}

/// Plugin node types that are callback triggers, also while disabled.
pub async fn kinds(
    executor: impl PgExecutor<'_>,
    tenant: Uuid,
) -> Result<std::collections::BTreeSet<String>> {
    let kinds: Vec<String> = sqlx::query_scalar(
        "SELECT jsonb_object_keys(callback_triggers) FROM plugin_versions
         WHERE tenant_id = $1 AND callback_triggers IS NOT NULL
         UNION
         SELECT jsonb_object_keys(callback_triggers) FROM plugin_dev_links
         WHERE tenant_id = $1 AND callback_triggers IS NOT NULL",
    )
    .bind(tenant)
    .fetch_all(executor)
    .await?;
    Ok(kinds.into_iter().collect())
}

pub async fn link(pool: &PgPool, app: App<'_>, account: &str) -> Result<()> {
    sqlx::query(
        "INSERT INTO callback_accounts (tenant_id, package, kind, app, account)
         VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (tenant_id, package, kind, app, account) DO UPDATE
         SET linked_at = EXCLUDED.linked_at",
    )
    .bind(app.tenant)
    .bind(app.package)
    .bind(app.kind)
    .bind(app.app)
    .bind(account)
    .execute(pool)
    .await?;
    Ok(())
}

/// With an event time, keep a link that is newer than the event.
pub async fn unlink(
    pool: &PgPool,
    app: App<'_>,
    account: &str,
    event_time: Option<i64>,
) -> Result<bool> {
    let removed = sqlx::query(
        "DELETE FROM callback_accounts
          WHERE tenant_id = $1 AND package = $2 AND kind = $3 AND app = $4 AND account = $5
            AND ($6::bigint IS NULL OR floor(extract(epoch FROM linked_at)) <= $6)",
    )
    .bind(app.tenant)
    .bind(app.package)
    .bind(app.kind)
    .bind(app.app)
    .bind(account)
    .bind(event_time)
    .execute(pool)
    .await?;
    Ok(removed.rows_affected() != 0)
}

/// Locks the link so that a concurrent revocation waits for this delivery.
pub(super) async fn linked(
    tx: &mut Transaction<'_, Postgres>,
    app: App<'_>,
    account: &str,
) -> Result<bool> {
    let found: Option<i32> = sqlx::query_scalar(
        "SELECT 1 FROM callback_accounts WHERE tenant_id = $1 AND package = $2 AND kind = $3
           AND app = $4 AND account = $5 FOR SHARE",
    )
    .bind(app.tenant)
    .bind(app.package)
    .bind(app.kind)
    .bind(app.app)
    .bind(account)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(found.is_some())
}

/// `app_value` is the application ID as configured, passed on to the flow.
pub async fn deliver(
    pool: &PgPool,
    app: App<'_>,
    app_value: &Value,
    subscription: &str,
    event: &Value,
) -> Result<()> {
    // Disabled versions still revoke: removing access must not wait for a flow.
    let declared: Vec<Json<Declarations>> = sqlx::query_scalar(
        "SELECT callback_triggers FROM plugin_versions
         WHERE tenant_id = $1 AND package = $2 AND callback_triggers IS NOT NULL
         UNION ALL
         SELECT callback_triggers FROM plugin_dev_links
         WHERE tenant_id = $1 AND package = $2 AND callback_triggers IS NOT NULL",
    )
    .bind(app.tenant)
    .bind(app.package)
    .fetch_all(pool)
    .await?;
    let declared: Vec<_> = declared
        .into_iter()
        .flat_map(|Json(versions)| versions)
        .filter(|(node, declaration)| {
            callback::identity(node) == Some((app.package, app.kind))
                && event
                    .pointer(&declaration.source)
                    .and_then(callback::id)
                    .as_deref()
                    == Some(subscription)
        })
        .map(|(_, declaration)| declaration)
        .collect();
    let revoked: BTreeMap<_, _> = declared.iter().filter_map(|d| d.revokes(event)).collect();
    if !revoked.is_empty() {
        for (account, time) in revoked {
            unlink(pool, app, &account, Some(time)).await?;
        }
        return Ok(());
    }
    // Versions of a package may read the account from different fields.
    let accounts: std::collections::BTreeSet<_> = declared
        .iter()
        .filter_map(|d| event.pointer(&d.account.event).and_then(callback::id))
        .collect();
    for account in accounts {
        enqueue(pool, app, app_value, subscription, &account, event).await?;
    }
    Ok(())
}

async fn enqueue(
    pool: &PgPool,
    app: App<'_>,
    app_value: &Value,
    subscription: &str,
    account: &str,
    event: &Value,
) -> Result<()> {
    let mut tx = pool.begin().await?;
    if !linked(&mut tx, app, account).await? {
        return Ok(());
    }
    let routes: Vec<(Uuid, String, Uuid)> = sqlx::query_as(
        "SELECT flow_id, node_id, generation FROM trigger_registrations
          WHERE tenant_id = $1 AND kind = 'callback' AND key = $2 ORDER BY flow_id, node_id",
    )
    .bind(app.tenant)
    .bind(callback::route_key(app.package, app.kind, app.app, account))
    .fetch_all(&mut *tx)
    .await?;
    let payload = callback::envelope(app_value, event);
    let key = callback::digest(event);
    for (flow, node, generation) in routes {
        // Publish and deactivate lock the flow before touching registrations.
        let active: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM flows WHERE tenant_id = $1 AND id = $2 AND enabled FOR SHARE",
        )
        .bind(app.tenant)
        .bind(flow)
        .fetch_optional(&mut *tx)
        .await?;
        if active.is_none() {
            continue;
        }
        let config: Option<Json<Kind>> = sqlx::query_scalar(
            "SELECT config FROM trigger_registrations
              WHERE tenant_id = $1 AND flow_id = $2 AND node_id = $3 AND generation = $4
                AND kind = 'callback' FOR UPDATE",
        )
        .bind(app.tenant)
        .bind(flow)
        .bind(&node)
        .bind(generation)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(Json(Kind::Callback(trigger))) = config else {
            continue;
        };
        let Some(trigger) = authorized(&mut tx, app.tenant, trigger).await? else {
            health(&mut tx, app.tenant, flow, &node, "denied").await?;
            continue;
        };
        let source = event.pointer(&trigger.subscription).and_then(callback::id);
        if source.as_deref() != Some(subscription) {
            continue;
        }
        // A rebuilt link may read the IDs from other settings than the route.
        let outcome = if (&*trigger.app, &*trigger.account) != (app.app, account)
            || !trigger.matches(event)
        {
            "ignored"
        } else if claim_delivery(&mut tx, app.tenant, flow, generation, &key, 86_400).await? {
            let start = queue::Start {
                node: Some(&node),
                ..queue::Start::new(callback::REGISTRATION, queue::RunMode::Trigger)
            };
            if queue::enqueue(&mut *tx, app.tenant, flow, start, &payload, None)
                .await?
                .is_none()
            {
                continue;
            }
            "enqueued"
        } else {
            "duplicate"
        };
        health(&mut tx, app.tenant, flow, &node, outcome).await?;
    }
    tx.commit().await?;
    Ok(())
}

async fn health(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    flow: Uuid,
    node: &str,
    outcome: &str,
) -> Result<()> {
    sqlx::query(
        "UPDATE trigger_registrations
          SET delivery_received_at = statement_timestamp(), delivery_outcome = $4
          WHERE tenant_id = $1 AND flow_id = $2 AND node_id = $3",
    )
    .bind(tenant)
    .bind(flow)
    .bind(node)
    .bind(outcome)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// The rules to apply now, if the plugin may still receive callbacks. Holds the
/// row, so a linked build cannot change before the run is bound to it.
async fn authorized(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    trigger: Trigger,
) -> Result<Option<Trigger>> {
    if let Some(settings) = &trigger.settings {
        let kind = callback::identity(&trigger.node).map_or("", |(_, kind)| kind);
        let current: Option<Option<Json<Declaration>>> = sqlx::query_scalar(
            "SELECT callback_triggers -> $2::text FROM plugin_dev_links
             WHERE tenant_id = $1 AND $2 = ANY(kinds)
               AND (approved_policy #> ARRAY['kinds', $3, 'requires']) ? $4
               AND EXISTS (SELECT FROM plugin_dev_settings WHERE enabled) FOR SHARE",
        )
        .bind(tenant)
        .bind(&trigger.node)
        .bind(kind)
        .bind(callback::REQUIREMENT)
        .fetch_optional(&mut **tx)
        .await?;
        return Ok(current
            .flatten()
            .and_then(|Json(declaration)| declaration.resolve(&trigger.node, settings).ok()));
    }
    let found: Option<i32> = sqlx::query_scalar(
        "SELECT 1 FROM plugin_versions WHERE tenant_id = $1 AND $2 = ANY(kinds) AND enabled
           AND (operation_grants -> $2::text) ? $3 FOR SHARE",
    )
    .bind(tenant)
    .bind(&trigger.node)
    .bind(callback::REQUIREMENT)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(found.map(|_| trigger))
}
