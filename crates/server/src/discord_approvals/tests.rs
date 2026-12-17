use ed25519_dalek::{Signer, SigningKey};
use wormation_db::{DEFAULT_TENANT_ID, RunStatus, Uuid, flows, queue};
use wormation_triggers::discord_approval::button_id;

use super::*;
use approvals::{Decision, DecisionResult};

const TENANT: Uuid = DEFAULT_TENANT_ID;
const APPLICATION: &str = "111";
const REVIEWER: &str = "222";

async fn park(pool: &PgPool, flow: Uuid) -> (Uuid, Uuid, Uuid) {
    let id = queue::enqueue(
        pool,
        TENANT,
        flow,
        queue::Start::new("start", queue::RunMode::Manual),
        &Value::Null,
        None,
    )
    .await
    .unwrap()
    .unwrap();
    let claimed = queue::claim_next(pool, "discord-fixture")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claimed.id, id);
    let button = approvals::discord_button(pool, TENANT, id, "review")
        .await
        .unwrap()
        .unwrap();
    assert!(
        approvals::discord_button(pool, TENANT, id, "start")
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        approvals::advance(
            pool,
            TENANT,
            claimed.claim(),
            "review",
            approvals::Request {
                approver_email: "reviewer@example.test",
                prompt: "Schedule this post?",
                timeout_seconds: 90,
            },
            None,
        )
        .await
        .unwrap(),
        approvals::Advance::Parked
    );
    let row: Uuid =
        sqlx::query_scalar("SELECT id FROM run_approvals WHERE tenant_id = $1 AND run_id = $2")
            .bind(TENANT)
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap();
    (id, row, button)
}

fn payload(application: &str, user: &str, button: Uuid) -> String {
    format!(
        r#" {{ "type":3, "application_id":"{application}", "member":{{"user":{{"id":"{user}"}}}}, "data":{{"component_type":2,"custom_id":"{}"}} }} "#,
        button_id(TENANT, button, true)
    )
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn signed_buttons_share_the_admin_decision_and_wake_up_once(pool: PgPool) {
    let reviewer = users::create(
        &pool,
        TENANT,
        "reviewer@example.test",
        "Reviewer",
        "fixture",
    )
    .await
    .unwrap()
    .id;
    users::create(&pool, TENANT, "other@example.test", "Other", "fixture")
        .await
        .unwrap();
    assert!(
        approvals::discord_link(
            &pool,
            TENANT,
            APPLICATION,
            "reviewer@example.test",
            REVIEWER
        )
        .await
        .unwrap()
    );
    assert!(
        approvals::discord_link(&pool, TENANT, APPLICATION, "other@example.test", "333")
            .await
            .unwrap()
    );
    let definition = serde_json::from_value(json!({
        "nodes":[{"id":"start","type":"trigger.start"},{"id":"review","type":"core.approval"}],
        "edges":[{"from":"start","to":"review"}]
    }))
    .unwrap();
    let flow = flows::save(
        &pool,
        TENANT,
        flows::Save {
            id: None,
            name: "Discord fixture",
            definition: &definition,
            enabled: true,
            settings: None,
            credentials: &[],
            registrations: &[],
        },
    )
    .await
    .unwrap()
    .unwrap()
    .id;
    let signing = SigningKey::from_bytes(&[23; 32]);
    let app = router(
        pool.clone(),
        Some(APPLICATION),
        Some(&hex::encode(signing.verifying_key().as_bytes())),
    )
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}{PATH}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let send = |signed: &str, body: &str, timestamp: i64| {
        let timestamp = timestamp.to_string();
        let signature = signing.sign(format!("{timestamp}{signed}").as_bytes());
        client
            .post(&endpoint)
            .header("X-Signature-Ed25519", hex::encode(signature.to_bytes()))
            .header("X-Signature-Timestamp", timestamp)
            .body(body.to_owned())
            .send()
    };
    let now = Utc::now().timestamp();
    let ping = r#"{"type":1,"application_id":"111"}"#;
    let pong = send(ping, ping, now)
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(pong, json!({"type":1}));

    check_responses(&pool, flow, &signing, &endpoint).await;

    let (run, approval, button) = park(&pool, flow).await;
    let callback = payload(APPLICATION, REVIEWER, button);
    assert_eq!(
        send(&callback, callback.trim(), now)
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(&callback, &callback, now - 301)
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let wrong_app = payload("444", REVIEWER, button);
    assert_eq!(
        send(&wrong_app, &wrong_app, now).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    let other = payload(APPLICATION, "333", button);
    let reply = send(&other, &other, now)
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(
        reply["data"]["content"],
        "This approval request is unavailable to your Discord account."
    );
    assert_eq!(reply["data"]["flags"], 64);
    assert!(
        approvals::discord_unlink(&pool, TENANT, APPLICATION, REVIEWER)
            .await
            .unwrap()
    );
    let reply = send(&callback, &callback, now)
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(
        reply["data"]["content"],
        "This approval request is unavailable to your Discord account."
    );
    assert!(
        queue::claim_next(&pool, "must-stay-parked")
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        approvals::discord_link(
            &pool,
            TENANT,
            APPLICATION,
            "reviewer@example.test",
            REVIEWER
        )
        .await
        .unwrap()
    );

    let (discord, admin) = tokio::join!(
        send(&callback, &callback, now),
        approvals::decide(&pool, TENANT, reviewer, approval, Decision::Reject),
    );
    let response = discord.unwrap().json::<Value>().await.unwrap();
    let recorded = response["data"]["content"] == "Approval recorded.";
    assert_eq!(
        admin.unwrap(),
        if recorded {
            DecisionResult::Closed
        } else {
            DecisionResult::Recorded
        }
    );
    let rows = approvals::list(&pool, TENANT, reviewer, Some(run), 0)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].decided_by, Some(reviewer));
    assert_eq!(
        rows[0].status,
        if recorded {
            approvals::Status::Approved
        } else {
            approvals::Status::Rejected
        }
    );
    let first = queue::claim_next(&pool, "resume").await.unwrap().unwrap();
    assert_eq!(first.id, run);
    assert!(
        queue::claim_next(&pool, "duplicate")
            .await
            .unwrap()
            .is_none()
    );
    let reply = send(&callback, &callback, now)
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(reply["data"]["content"], "This approval request is closed.");
    queue::finish(&pool, first.claim(), RunStatus::Succeeded, None)
        .await
        .unwrap();

    let (_, _, button) = park(&pool, flow).await;
    let callback = payload(APPLICATION, REVIEWER, button);
    let reply = send(&callback, &callback, now)
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(reply["data"]["content"], "Approval recorded.");
    let resumed = queue::claim_next(&pool, "resume-authorized")
        .await
        .unwrap()
        .unwrap();
    queue::finish(&pool, resumed.claim(), RunStatus::Succeeded, None)
        .await
        .unwrap();

    let (cancelled_run, _, button) = park(&pool, flow).await;
    wormation_db::runs::request_cancel(&pool, TENANT, cancelled_run)
        .await
        .unwrap()
        .unwrap();
    let cancelled = payload(APPLICATION, REVIEWER, button);
    let reply = send(&cancelled, &cancelled, now)
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(reply["data"]["content"], "This approval request is closed.");
    assert!(
        queue::claim_next(&pool, "no-cancelled-resume")
            .await
            .unwrap()
            .is_none()
    );

    let (expired_run, _, button) = park(&pool, flow).await;
    sqlx::query("UPDATE run_approvals SET expires_at = now() WHERE tenant_id = $1 AND run_id = $2")
        .bind(TENANT)
        .bind(expired_run)
        .execute(&pool)
        .await
        .unwrap();
    let expired = payload(APPLICATION, REVIEWER, button);
    let reply = send(&expired, &expired, now)
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(reply["data"]["content"], "This approval request is closed.");
    assert!(
        queue::claim_next(&pool, "no-early-resume")
            .await
            .unwrap()
            .is_none()
    );
    task.abort();
}

async fn check_responses(pool: &PgPool, flow: Uuid, key: &SigningKey, endpoint: &str) {
    use wormation_db::{
        discord_waits::{Prompt, reserve, sent},
        runs,
    };
    use wormation_triggers::discord_approval::response_id;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let send = async |body: Value| {
        let timestamp = Utc::now().timestamp().to_string();
        let body = body.to_string();
        let signature = key.sign(format!("{timestamp}{body}").as_bytes());
        client
            .post(endpoint)
            .header("X-Signature-Ed25519", hex::encode(signature.to_bytes()))
            .header("X-Signature-Timestamp", timestamp)
            .body(body)
            .send()
            .await
            .unwrap()
    };
    for mode in ["early", "text", "expire", "cancel"] {
        let run = queue::enqueue(
            pool,
            TENANT,
            flow,
            queue::Start::new("start", queue::RunMode::Manual),
            &Value::Null,
            None,
        )
        .await
        .unwrap()
        .unwrap();
        let claim = queue::claim_next(pool, "response-test")
            .await
            .unwrap()
            .unwrap()
            .claim();
        let request = || Prompt {
            application: APPLICATION,
            channel: "123",
            responder: REVIEWER,
            modal: mode == "text",
            seconds: 60,
        };
        let (w, created) = reserve(pool, TENANT, run, "review", request())
            .await
            .unwrap();
        assert!(created);
        sent(pool, TENANT, w.reference, "456").await.unwrap();
        let park = || queue::node_delayed(pool, claim, "review", w.deadline, None, true);
        if mode != "early" {
            park().await.unwrap();
        }
        let button = |action: &str| json!({"type":3,"application_id":APPLICATION,"channel_id":"123","message":{"id":"456"},"user":{"id":REVIEWER},"data":{"component_type":2,"custom_id":response_id(TENANT,w.reference,action)}});
        let mut bad = button("yes");
        bad["application_id"] = json!("333");
        assert_eq!(send(bad).await.status(), StatusCode::UNAUTHORIZED);
        for path in ["/message/id", "/channel_id", "/user/id", "/data/custom_id"] {
            let mut bad = button("yes");
            *bad.pointer_mut(path).unwrap() = if path == "/data/custom_id" {
                json!(response_id(Uuid::new_v4(), w.reference, "yes"))
            } else {
                json!("999")
            };
            assert!(
                send(bad)
                    .await
                    .text()
                    .await
                    .unwrap()
                    .contains("unavailable")
            );
        }
        match mode {
            "cancel" => {
                runs::request_cancel(pool, TENANT, run).await.unwrap();
                assert!(
                    send(button("yes"))
                        .await
                        .text()
                        .await
                        .unwrap()
                        .contains("unavailable")
                );
                continue;
            }
            "expire" => {
                sqlx::query(
                    "UPDATE discord_waits SET deadline=now() WHERE tenant_id=$1 AND run_id=$2",
                )
                .bind(TENANT)
                .bind(run)
                .execute(pool)
                .await
                .unwrap();
                sqlx::query("UPDATE runs SET run_after=now() WHERE tenant_id=$1 AND id=$2")
                    .bind(TENANT)
                    .bind(run)
                    .execute(pool)
                    .await
                    .unwrap();
                assert!(
                    send(button("yes"))
                        .await
                        .text()
                        .await
                        .unwrap()
                        .contains("unavailable")
                );
            }
            "text" => {
                let modal = send(button("open")).await.json::<Value>().await.unwrap();
                assert_eq!(modal["type"], 9);
                let mut submission = button("open");
                submission["type"] = json!(5);
                submission["data"] = json!({"custom_id":modal["data"]["custom_id"],"components":[{"type":1,"components":[{"type":4,"custom_id":"answer","value":"hello"}]}]});
                let (a, b) = tokio::join!(send(submission.clone()), send(submission));
                assert_ne!(
                    a.text().await.unwrap().contains("recorded"),
                    b.text().await.unwrap().contains("recorded")
                );
            }
            _ => {
                let (a, b) = tokio::join!(send(button("no")), send(button("yes")));
                assert_ne!(
                    a.text().await.unwrap().contains("recorded"),
                    b.text().await.unwrap().contains("recorded")
                );
                park().await.unwrap();
            }
        }
        let second = queue::claim_next(pool, "replacement")
            .await
            .unwrap()
            .unwrap()
            .claim();
        assert_eq!(second.id, run);
        assert!(
            queue::claim_next(pool, "duplicate")
                .await
                .unwrap()
                .is_none()
        );
        let (loaded, created) = reserve(pool, TENANT, run, "review", request())
            .await
            .unwrap();
        assert!(!created);
        assert_eq!(loaded.message.as_deref(), Some("456"));
        match mode {
            "text" => assert_eq!(loaded.response, Some(json!("hello"))),
            "expire" => assert!(loaded.expired && loaded.response.is_none()),
            _ => assert!(loaded.response.unwrap().is_boolean()),
        }
        queue::finish(pool, second, RunStatus::Succeeded, None)
            .await
            .unwrap();
    }
}
