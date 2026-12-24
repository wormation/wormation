use sha2::{Digest, Sha256};

use super::{
    callback_ingress::{App, linked, unlink},
    *,
};
use wormation_triggers::strava::Delivery;

const PACKAGE: &str = "strava";
const KIND: &str = "strava.activity";

/// The native node shares its athlete links with the Strava plugin.
pub fn app(tenant: Uuid, application: &str) -> App<'_> {
    App {
        tenant,
        package: PACKAGE,
        kind: KIND,
        app: application,
    }
}

pub async fn deliver(
    pool: &PgPool,
    tenant: Uuid,
    application: i64,
    event: &Delivery,
) -> Result<()> {
    let app_id = application.to_string();
    if event.is_deauthorization() {
        let account = event.owner_id.to_string();
        unlink(pool, app(tenant, &app_id), &account, Some(event.event_time)).await?;
        return Ok(());
    }
    if !event.is_activity() {
        return Ok(());
    }
    let mut tx = pool.begin().await?;
    if !linked(&mut tx, app(tenant, &app_id), &event.owner_id.to_string()).await? {
        return Ok(());
    }
    let route = strava::route_key(application, event.owner_id);
    let routes: Vec<(Uuid, String, Uuid)> = sqlx::query_as(
        "SELECT flow_id, node_id, generation FROM trigger_registrations
          WHERE tenant_id = $1 AND kind = 'strava_activity' AND key = $2 ORDER BY flow_id, node_id",
    )
    .bind(tenant)
    .bind(route)
    .fetch_all(&mut *tx)
    .await?;
    let payload = json!({"verified":false, "applicationId":application, "event":event});
    let key = Sha256::digest(serde_json::to_vec(event)?).into();
    for (flow, node, generation) in routes {
        // Publish and deactivate lock the flow before touching registrations.
        let active: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM flows WHERE tenant_id = $1 AND id = $2 AND enabled FOR SHARE",
        )
        .bind(tenant)
        .bind(flow)
        .fetch_optional(&mut *tx)
        .await?;
        if active.is_none() {
            continue;
        }
        let config: Option<Json<Kind>> = sqlx::query_scalar(
            "SELECT config FROM trigger_registrations
              WHERE tenant_id = $1 AND flow_id = $2 AND node_id = $3 AND generation = $4
                AND kind = 'strava_activity' FOR UPDATE",
        )
        .bind(tenant)
        .bind(flow)
        .bind(&node)
        .bind(generation)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(Json(Kind::StravaActivity(config))) = config else {
            continue;
        };
        let outcome = if !config.aspects.contains(&event.aspect_type) {
            "ignored"
        } else if claim_delivery(&mut tx, tenant, flow, generation, &key, 86_400).await? {
            let start = queue::Start {
                node: Some(&node),
                ..queue::Start::new(strava::REGISTRATION, queue::RunMode::Trigger)
            };
            let run = queue::enqueue(&mut *tx, tenant, flow, start, &payload, None).await?;
            if run.is_none() {
                continue;
            }
            "enqueued"
        } else {
            "duplicate"
        };
        sqlx::query(
            "UPDATE trigger_registrations
              SET delivery_received_at = statement_timestamp(), delivery_outcome = $4
              WHERE tenant_id = $1 AND flow_id = $2 AND node_id = $3",
        )
        .bind(tenant)
        .bind(flow)
        .bind(node)
        .bind(outcome)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}
