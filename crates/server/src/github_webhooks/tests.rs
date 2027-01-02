use std::sync::Arc;

use axum::{Router, routing::any};
use tokio::{net::TcpListener, task::JoinHandle};
use wormation_db::{DEFAULT_TENANT_ID, flows};
use wormation_engine::FlowDefinition;

use super::*;
use crate::AppState;

const SECRET: &str = "local-github-signing-fixture";
const PATH: &str = "github/issues";

async fn replica(pool: &PgPool) -> (String, JoinHandle<()>) {
    let keys = SigningKeys::parse(
        &serde_json::to_vec(&json!([{"tenantId":DEFAULT_TENANT_ID, "path":PATH, "secret":SECRET}]))
            .unwrap(),
    )
    .unwrap();
    let app = Router::new()
        .route("/webhook/{tenant}/{*path}", any(crate::webhooks::webhook))
        .route(
            "/webhook-test/{tenant}/{token}/{*path}",
            any(crate::webhooks::test),
        )
        .with_state(AppState {
            pool: pool.clone(),
            registry: Default::default(),
            plugins: Default::default(),
            events: wormation_app::events::RunEvents::start(pool.clone()),
            login_limiter: Arc::new(wormation_auth::RateLimiter::new(1, Duration::from_secs(60))),
            credential_key: None,
            oauth_redirect: None,
            oidc: None,
            passkeys: None,
            public_url: None,
            webhook_max_body_bytes: 4096,
            trusted_proxies: Default::default(),
            github_signing_keys: Arc::new(keys),
            editor_trace_detail: false,
            webhook_auth_slots: Arc::new(tokio::sync::Semaphore::new(1)),
            node_preview_slots: Arc::new(tokio::sync::Semaphore::new(1)),
        });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, task)
}

fn signature(body: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(SECRET.as_bytes()).unwrap();
    mac.update(body);
    format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
}

fn payload(repo: &str, action: &str) -> String {
    format!(
        r#" {{ "action":"{action}", "repository":{{"id":123,"full_name":"{repo}"}}, "issue":{{"number":17}} }} "#
    )
}

async fn save(pool: &PgPool, id: Option<Uuid>, enabled: bool) -> Uuid {
    let definition: FlowDefinition = serde_json::from_value(json!({
        "nodes":[{"id":"issues","type":"trigger.githubIssues","config":{
            "path": PATH, "repositories":"Example/A, Example/B", "actions":"opened, closed"
        }}]
    }))
    .unwrap();
    let registrations = wormation_triggers::registrations(&definition).unwrap();
    flows::save(
        pool,
        DEFAULT_TENANT_ID,
        flows::Save {
            id,
            enabled,
            name: "GitHub fixture",
            definition: &definition,
            settings: None,
            credentials: &[],
            registrations: &registrations,
        },
    )
    .await
    .unwrap()
    .unwrap()
    .id
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn verifies_raw_delivery_and_deduplicates_between_replicas(pool: PgPool) {
    let flow = save(&pool, None, true).await;
    let (a, first) = replica(&pool).await;
    let (b, second) = replica(&pool).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let send = |base: &str, id: Uuid, body: String, sign: String| {
        client
            .post(format!("{base}/webhook/default/{PATH}"))
            .header("X-GitHub-Event", "issues")
            .header("X-GitHub-Delivery", id.to_string())
            .header("X-Hub-Signature-256", sign)
            .body(body)
            .send()
    };
    let body = payload("example/A", "opened");
    let signed = signature(body.as_bytes());
    let delivery = Uuid::new_v4();
    let altered = send(&a, delivery, body.trim().to_owned(), signed.clone())
        .await
        .unwrap();
    assert_eq!(altered.status(), StatusCode::UNAUTHORIZED);
    let initial = triggers::list(&pool, DEFAULT_TENANT_ID, flow)
        .await
        .unwrap();
    assert!(initial[0].delivery.delivery_received_at.is_none());
    let (one, two) = tokio::join!(
        send(&a, delivery, body.clone(), signed.clone()),
        send(&b, delivery, body.clone(), signed),
    );
    let mut statuses = [one.unwrap().status(), two.unwrap().status()];
    statuses.sort_unstable();
    assert_eq!(statuses, [StatusCode::ACCEPTED, StatusCode::NO_CONTENT]);
    let status = triggers::list(&pool, DEFAULT_TENANT_ID, flow)
        .await
        .unwrap();
    assert_eq!(
        status[0].delivery.delivery_outcome.as_deref(),
        Some("duplicate")
    );
    let accepted = payload("example/B", "closed");
    let result = send(
        &b,
        Uuid::new_v4(),
        accepted.clone(),
        signature(accepted.as_bytes()),
    )
    .await
    .unwrap();
    assert_eq!(result.status(), StatusCode::ACCEPTED);
    for (repo, action) in [("example/C", "opened"), ("example/A", "edited")] {
        let body = payload(repo, action);
        let status = send(&a, Uuid::new_v4(), body.clone(), signature(body.as_bytes()))
            .await
            .unwrap();
        assert_eq!(status.status(), StatusCode::NO_CONTENT);
    }
    let queued: Vec<sqlx::types::Json<Value>> = sqlx::query_scalar(
        "SELECT input FROM runs WHERE tenant_id = $1 AND flow_id = $2 AND trigger_node = 'issues'",
    )
    .bind(DEFAULT_TENANT_ID)
    .bind(flow)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(queued.len(), 2);
    for event in &queued {
        wormation_triggers::sample::validate_example(
            wormation_triggers::github::KIND,
            &Value::Null,
            &event.0,
        )
        .unwrap();
    }
    assert!(
        queued
            .iter()
            .any(|entry| entry.0["deliveryId"] == delivery.to_string()
                && entry.0["issue"]["number"] == 17
                && entry.0["repository"]["full_name"] == "example/A")
    );
    assert!(
        queued
            .iter()
            .all(|entry| entry.0.get("signature").is_none())
    );
    assert_eq!(
        triggers::list(&pool, DEFAULT_TENANT_ID, flow)
            .await
            .unwrap()[0]
            .delivery
            .delivery_outcome
            .as_deref(),
        Some("ignored")
    );
    let stale = match triggers::lookup_ingress(&pool, "default", PATH)
        .await
        .unwrap()
        .unwrap()
    {
        triggers::Ingress::GitHubIssues(route) => route,
        _ => panic!("expected GitHub route"),
    };
    sqlx::query("UPDATE trigger_deliveries SET expires_at = now() - interval '1 minute' WHERE tenant_id = $1 AND flow_id = $2 AND event_key = $3")
        .bind(DEFAULT_TENANT_ID).bind(flow).bind(Sha256::digest(delivery.as_bytes()).as_slice())
        .execute(&pool).await.unwrap();
    assert_eq!(
        send(&a, delivery, body.clone(), signature(body.as_bytes()))
            .await
            .unwrap()
            .status(),
        StatusCode::ACCEPTED
    );
    let active = flows::get(&pool, DEFAULT_TENANT_ID, flow)
        .await
        .unwrap()
        .unwrap();
    let inactive = wormation_db::versions::set_active(&pool, &active, None, false, &[])
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        send(&a, Uuid::new_v4(), body.clone(), signature(body.as_bytes()))
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert!(
        triggers::list(&pool, DEFAULT_TENANT_ID, flow)
            .await
            .unwrap()
            .is_empty()
    );
    let registrations = wormation_triggers::registrations(&active.definition.0).unwrap();
    wormation_db::versions::set_active(&pool, &inactive, None, true, &registrations)
        .await
        .unwrap()
        .unwrap();
    assert!(
        triggers::deliver_github_issues(&pool, &stale, Some((&[0; 32], &json!({}))))
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        triggers::list(&pool, DEFAULT_TENANT_ID, flow)
            .await
            .unwrap()[0]
            .delivery
            .delivery_received_at
            .is_none()
    );
    first.abort();
    second.abort();
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn capture_webhook_accepts_only_one_valid_request_across_http_replicas(pool: PgPool) {
    use wormation_db::trigger_samples::{self, Acquisition, Selection};
    use wormation_triggers::Webhook;

    let flow = save(&pool, None, false).await;
    let actor = Uuid::new_v4();
    let config = Webhook::parse(&json!({"path":"capture"})).unwrap();
    let prepare = |token: String| {
        let pool = &pool;
        let config = &config;
        async move {
            let hash = Sha256::digest(token.as_bytes());
            trigger_samples::create(
                pool,
                Selection {
                    tenant: DEFAULT_TENANT_ID,
                    flow,
                    actor,
                    node: "draft-webhook",
                    draft_key: &[1; 32],
                },
                Acquisition::Webhook {
                    config,
                    token_hash: hash.as_slice(),
                },
            )
            .await
            .unwrap()
            .unwrap()
        }
    };
    let token = "1".repeat(64);
    let sample = prepare(token.clone()).await;
    let (a, first) = replica(&pool).await;
    let (b, second) = replica(&pool).await;
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let request =
        |base: &str, token: &str| http.post(format!("{base}/webhook-test/default/{token}/capture"));

    assert_eq!(
        request(&a, &token)
            .header("content-type", "application/json")
            .body("{")
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
    assert_eq!(
        request(&b, &token)
            .body("x".repeat(5000))
            .send()
            .await
            .unwrap()
            .status(),
        413
    );
    let (one, two) = tokio::join!(
        request(&a, &token)
            .header("cookie", "sample=secret")
            .json(&json!({"id":7}))
            .send(),
        request(&b, &token)
            .header("cookie", "sample=secret")
            .json(&json!({"id":7}))
            .send(),
    );
    let mut statuses = [one.unwrap().status(), two.unwrap().status()];
    statuses.sort_unstable();
    assert_eq!(statuses, [StatusCode::NO_CONTENT, StatusCode::NOT_FOUND]);
    let stored = trigger_samples::get(&pool, DEFAULT_TENANT_ID, actor, sample.id)
        .await
        .unwrap()
        .unwrap();
    let input = stored.input.unwrap().0;
    wormation_triggers::sample::validate_example(wormation_triggers::WEBHOOK, &Value::Null, &input)
        .unwrap();
    assert_eq!(input["body"]["id"], 7);
    assert!(input["headers"].get("cookie").is_none());
    let token = "2".repeat(64);
    let expired = prepare(token.clone()).await;
    sqlx::query(
        "UPDATE webhook_listeners SET expires_at = now() WHERE tenant_id = $1 AND sample_id = $2",
    )
    .bind(DEFAULT_TENANT_ID)
    .bind(expired.id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        request(&a, &token)
            .json(&json!({"id":8}))
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    assert_eq!(
        request(&b, &token)
            .json(&json!({"id":8}))
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    assert_eq!(
        wormation_db::runs::list(&pool, DEFAULT_TENANT_ID, flow, 10, 0)
            .await
            .unwrap()
            .1,
        0
    );
    first.abort();
    second.abort();
}
