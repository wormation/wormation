use axum::{Json, Router, extract::OriginalUri, routing::post};
use wormation_credentials::{ResolveError, Resolved, SecretFields};
use wormation_db::{approvals, runs, team, users};

use super::*;

struct NotificationCredential(String);

#[async_trait::async_trait]
impl CredentialResolver for NotificationCredential {
    async fn resolve(&self, _: Uuid) -> Result<Resolved, ResolveError> {
        Ok(Resolved {
            kind: "httpBearer".into(),
            public: [("origin".into(), self.0.clone())].into(),
            secrets: SecretFields::from_strings(
                [("token".into(), "fixture-notification-token".into())].into(),
            ),
        })
    }
}

fn publishing_flow(origin: &str, channel: &str) -> FlowDefinition {
    FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", Value::Null),
            node(
                "notice",
                "integration.graphql",
                json!({
                    "baseUrl": format!("{origin}{channel}"), "credential": Uuid::nil(),
                    "body": r#"{"content":"Review http://localhost:5173/approvals?run={{ $run.id }}"}"#,
                }),
            ),
            node(
                "approval",
                wormation_engine::APPROVAL_KIND,
                json!({
                    "approverEmail": "REVIEWER@example.test",
                    "prompt": "Publish {{ $run.input.title }}?",
                    "timeoutSeconds": 60,
                }),
            ),
            node(
                "publish",
                "core.http",
                json!({
                    "method": "POST", "url": format!("{origin}/publish"), "bodyType": "json",
                    "body": r#"{"title":"{{ $run.input.title }}"}"#,
                }),
            ),
            node("rejected", "core.noop", Value::Null),
            node("timeout", "core.noop", Value::Null),
        ],
        edges: vec![
            Edge::new("start", "notice"),
            Edge::new("notice", "approval"),
            Edge::new("approval", "publish").ports("approved", MAIN),
            Edge::new("approval", "rejected").ports("rejected", MAIN),
            Edge::new("approval", "timeout").ports("timeout", MAIN),
        ],
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn publishing_waits_for_the_named_human_and_reuses_the_gate_across_channels(pool: PgPool) {
    use approvals::{Decision, DecisionResult, Status};

    let (sent, mut messages) = tokio::sync::mpsc::unbounded_channel();
    let record = post(
        move |OriginalUri(uri): OriginalUri, Json(body): Json<Value>| {
            let sent = sent.clone();
            async move {
                sent.send((uri.path().to_owned(), body)).unwrap();
                Json(json!({"ok":true}))
            }
        },
    );
    let (address, fixture) = listen_fixture(
        Router::new()
            .route("/notice", record.clone())
            .route("/review", record.clone())
            .route("/publish", record),
    )
    .await;
    let origin = format!("http://{address}");
    let tenant = DEFAULT_TENANT_ID;
    let reviewer = users::create(
        &pool,
        tenant,
        "reviewer@example.test",
        "Reviewer",
        "fixture",
    )
    .await
    .unwrap()
    .id;
    let other = users::create(&pool, tenant, "other@example.test", "Other", "fixture")
        .await
        .unwrap()
        .id;
    let other_tenant =
        team::create_tenant(&pool, reviewer, "other-approval-tenant", "Other tenant")
            .await
            .unwrap()
            .unwrap();
    let credential = NotificationCredential(origin.clone());
    let definition = |channel| publishing_flow(&origin, channel);
    for (expected, path) in [
        (Status::Approved, "/notice"),
        (Status::Rejected, "/review"),
        (Status::Timeout, "/notice"),
        (Status::Closed, "/review"),
    ] {
        let mut registry = Registry::with_builtins(&BuiltinOptions::default());
        wormation_integrations::register(
            &mut registry,
            pool.clone(),
            Default::default(),
            &Default::default(),
        );
        let start = start(&pool, definition(path), json!({"title":"Reviewed article"})).await;
        let id = start.id;
        assert_eq!(
            super::super::run(&pool, &registry, LIMITS, start, &credential)
                .await
                .unwrap(),
            Outcome::Suspended
        );
        drop(registry);
        let (actual_path, payload) = messages.try_recv().unwrap();
        assert_eq!(actual_path, path);
        assert!(
            payload["content"]
                .as_str()
                .unwrap()
                .ends_with(&format!("/approvals?run={id}"))
        );
        assert!(messages.try_recv().is_err(), "publish ran before decision");
        assert!(
            queue::claim_next(&pool, "idle-worker")
                .await
                .unwrap()
                .is_none()
        );
        let mut rows = approvals::list(&pool, tenant, reviewer, Some(id), 0)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        let approval = rows.remove(0);
        assert_eq!(approval.status, Status::Pending);
        assert_eq!(approval.prompt, "Publish Reviewed article?");
        assert!(
            approvals::list(&pool, tenant, other, Some(id), 0)
                .await
                .unwrap()
                .is_empty()
        );
        for (tenant, user) in [(tenant, other), (other_tenant, reviewer)] {
            assert_eq!(
                approvals::decide(&pool, tenant, user, approval.id, Decision::Approve)
                    .await
                    .unwrap(),
                DecisionResult::Unavailable
            );
        }
        let decide = |decision| approvals::decide(&pool, tenant, reviewer, approval.id, decision);
        match expected {
            Status::Approved | Status::Rejected => {
                let decision = if expected == Status::Approved {
                    Decision::Approve
                } else {
                    Decision::Reject
                };
                let (left, right) = tokio::join!(decide(decision), decide(decision));
                let results = [left.unwrap(), right.unwrap()];
                assert!(
                    results.contains(&DecisionResult::Recorded)
                        && results.contains(&DecisionResult::Closed)
                );
            }
            Status::Timeout => {
                sqlx::query(
                    "UPDATE run_approvals SET expires_at = now() WHERE tenant_id = $1 AND id = $2",
                )
                .bind(tenant)
                .bind(approval.id)
                .execute(&pool)
                .await
                .unwrap();
                sqlx::query("UPDATE runs SET run_after = now() WHERE tenant_id = $1 AND id = $2")
                    .bind(tenant)
                    .bind(id)
                    .execute(&pool)
                    .await
                    .unwrap();
            }
            Status::Closed => {
                assert_eq!(
                    runs::request_cancel(&pool, tenant, id).await.unwrap(),
                    Some(RunStatus::Cancelled)
                );
            }
            Status::Pending => unreachable!(),
        }
        assert_eq!(
            decide(Decision::Approve).await.unwrap(),
            DecisionResult::Closed
        );
        let mut rows = approvals::list(&pool, tenant, reviewer, Some(id), 0)
            .await
            .unwrap();
        let audit = rows.remove(0);
        assert_eq!(audit.status, expected);
        assert!(audit.decided_at.is_some());
        if matches!(expected, Status::Approved | Status::Rejected) {
            assert_eq!(audit.decided_by, Some(reviewer));
        }

        if expected != Status::Closed {
            let resumed = queue::claim_next(&pool, "replacement-worker")
                .await
                .unwrap()
                .unwrap();
            let claim = resumed.claim();
            assert_eq!(resumed.id, id);
            let mut registry = Registry::with_builtins(&BuiltinOptions::default());
            wormation_integrations::register(
                &mut registry,
                pool.clone(),
                Default::default(),
                &Default::default(),
            );
            assert_eq!(
                run_once(&pool, &registry, LIMITS, resumed).await,
                Outcome::Succeeded
            );
            queue::finish(&pool, claim, RunStatus::Succeeded, None)
                .await
                .unwrap();
            let state = states(&pool, id).await;
            let side_effect = if expected == Status::Approved {
                RunStatus::Succeeded
            } else {
                RunStatus::Skipped
            };
            assert_eq!(state["publish"].status, side_effect);
            assert_eq!(
                state["approval"].count("approved"),
                i64::from(expected == Status::Approved)
            );
            assert_eq!(
                state["approval"].count("rejected"),
                i64::from(expected == Status::Rejected)
            );
            assert_eq!(
                state["approval"].count("timeout"),
                i64::from(expected == Status::Timeout)
            );
        }
        if expected == Status::Approved {
            assert_eq!(
                messages.try_recv().unwrap(),
                ("/publish".into(), json!({"title":"Reviewed article"}))
            );
        }
        assert!(
            messages.try_recv().is_err(),
            "an unexpected notification or publish was sent"
        );
        assert!(
            queue::claim_next(&pool, "idle-worker")
                .await
                .unwrap()
                .is_none()
        );
    }
    fixture.abort();
}
