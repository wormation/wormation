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
            Status::Pending | Status::Custom => unreachable!(),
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

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn approval_v2_freezes_the_review_and_resumes_once(pool: PgPool) {
    use approvals::{DecisionResult, Submission};
    let pool = wormation_db::pool_options(4)
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    sqlx::query("SELECT activate_node_behavior_versions()")
        .execute(&pool)
        .await
        .unwrap();
    let tenant = DEFAULT_TENANT_ID;
    let user = users::create(&pool, tenant, "manager@example.test", "Manager", "fixture")
        .await
        .unwrap()
        .id;
    let mut gate = node(
        "gate",
        wormation_engine::APPROVAL_KIND,
        json!({
            "approverEmail":"manager@example.test","prompt":"Review {{ $json.requestId }}",
            "timeoutSeconds":604800,"review":{
                "description":"Check SKU {{ $json.sku }} for customer {{ $json.customerNumber }}.",
                "details":[{"label":"Quantity","value":"{{ $json.qty }}"},{"label":"New","value":"{{ $json.new }}"}],
                "includeAnswers":true,"outcomes":[{"key":"request_changes","label":"Request changes",
                "fields":[{"key":"reason","label":"Reason","kind":"text","required":true},
                {"key":"due_date","label":"Due date","kind":"date"}]}]
            }
        }),
    );
    gate.behavior_version = Some(2);
    let definition = FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", Value::Null),
            gate,
            node("buyer", "core.noop", Value::Null),
            node(
                "map_reason",
                "core.set",
                json!({"keepOnlySet":true, "assignments":[
                    {"name":"reason","value":"{{ $json.decision.answers.reason }}"}
                ]}),
            ),
        ],
        edges: vec![
            Edge::new("start", "gate"),
            Edge::new("gate", "buyer").ports("request_changes", MAIN),
            Edge::new("buyer", "map_reason"),
        ],
    };
    let input = json!({"requestId":"PR-1044","sku":"LAP-14-BLK","customerNumber":"000742","qty":0,"new":false});
    let first = start(&pool, definition, input.clone()).await;
    let id = first.id;
    let registry = || Registry::with_builtins(&BuiltinOptions::default());
    assert_eq!(
        run_once(&pool, &registry(), LIMITS, first).await,
        Outcome::Suspended
    );
    let row = approvals::list(&pool, tenant, user, Some(id), 0)
        .await
        .unwrap()
        .remove(0);
    assert_eq!(row.prompt, "Review PR-1044");
    // The pending review must survive deletion of its original restore point.
    let updated = FlowDefinition {
        nodes: vec![node("start", "trigger.start", Value::Null)],
        edges: vec![],
    };
    flows::save(
        &pool,
        tenant,
        flows::Save {
            id: Some(row.flow_id),
            name: "Updated",
            definition: &updated,
            enabled: true,
            settings: None,
            credentials: &[],
            registrations: &[],
        },
    )
    .await
    .unwrap()
    .unwrap();
    let preview = super::publish_second_revision(&pool, row.flow_id).await;
    assert_eq!(preview.review.versions, [1]);
    use wormation_app::history::{CleanUpRevisions, clean_up_revisions};
    assert_eq!(
        clean_up_revisions(
            &pool,
            tenant,
            Some(user),
            CleanUpRevisions {
                review: preview.review,
                confirm: true,
                ignore_retention: true,
            }
        )
        .await
        .unwrap(),
        1
    );
    assert_eq!(
        approvals::pending_count(&pool, tenant, row.flow_id)
            .await
            .unwrap(),
        0
    );
    let detail = approvals::get(&pool, tenant, user, row.id)
        .await
        .unwrap()
        .unwrap();
    let stored = detail.stored.unwrap().0;
    assert_eq!(
        stored.review.description,
        "Check SKU LAP-14-BLK for customer 000742."
    );
    assert_eq!(stored.review.details[0].value, "0");
    assert_eq!(stored.review.details[1].value, "false");
    assert!(
        approvals::get(&pool, tenant, Uuid::new_v4(), row.id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        approvals::get(&pool, Uuid::new_v4(), user, row.id)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        approvals::decide(&pool, tenant, user, row.id, approvals::Decision::Approve)
            .await
            .unwrap(),
        DecisionResult::RequiresInbox
    );
    let submit = |outcome: &str, answers| {
        approvals::submit(
            &pool,
            tenant,
            user,
            row.id,
            Submission {
                outcome: outcome.into(),
                answers,
            },
        )
    };
    for (outcome, answers) in [
        ("timeout", vec![]),
        ("forged", vec![]),
        ("request_changes", vec![]),
        ("approved", vec![("reason".into(), json!("no"))]),
        (
            "request_changes",
            vec![
                ("reason".into(), json!("no")),
                ("due_date".into(), json!("2026-02-29")),
            ],
        ),
    ] {
        assert!(matches!(
            submit(outcome, answers).await.unwrap(),
            DecisionResult::Invalid(_)
        ));
    }
    let decide = || {
        submit(
            "request_changes",
            vec![("reason".into(), json!("{{ $json.sku }}"))],
        )
    };
    let role = |role: &'static str| {
        sqlx::query("UPDATE memberships SET role=$3 WHERE tenant_id=$1 AND user_id=$2")
            .bind(tenant)
            .bind(user)
            .bind(role)
            .execute(&pool)
    };
    role("viewer").await.unwrap();
    assert!(
        approvals::get(&pool, tenant, user, row.id)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(decide().await.unwrap(), DecisionResult::Unavailable);
    role("owner").await.unwrap();
    let (a, b) = tokio::join!(decide(), decide());
    let results = [a.unwrap(), b.unwrap()];
    assert!(
        results.contains(&DecisionResult::Recorded) && results.contains(&DecisionResult::Closed)
    );
    // The first worker to wake crashes after starting the node, before
    // writing its output. The replacement must reuse the committed decision.
    let lost = queue::claim_next(&pool, "lost-worker")
        .await
        .unwrap()
        .unwrap();
    queue::node_started(&pool, lost.claim(), "gate")
        .await
        .unwrap();
    sqlx::query(
        "UPDATE runs SET heartbeat_at=now()-interval '10 minutes' WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant)
    .bind(id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(queue::requeue_stale(&pool, 60, 5).await.unwrap(), 1);
    let resumed = queue::claim_next(&pool, "new-worker")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        run_once(&pool, &registry(), LIMITS, resumed).await,
        Outcome::Succeeded
    );
    assert_eq!(
        queue::port_items(&pool, tenant, id, "buyer", MAIN)
            .await
            .unwrap(),
        [json!({
            "decision":{"outcome":"request_changes","answers":{"reason":"{{ $json.sku }}"}},"items":[input]
        })]
    );
    assert_eq!(
        queue::port_items(&pool, tenant, id, "map_reason", MAIN)
            .await
            .unwrap(),
        [json!({"reason":"{{ $json.sku }}"})]
    );
    let after = approvals::get(&pool, tenant, user, row.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after.stored.unwrap().0, stored);
    assert_eq!(after.row.decided_by, Some(user));
    assert_eq!(after.row.status, approvals::Status::Custom);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn approval_v2_timeout_fences_old_workers_and_retains_only_the_selected_batch(
    legacy: PgPool,
) {
    let pool = wormation_db::pool_options(4)
        .connect_with((*legacy.connect_options()).clone())
        .await
        .unwrap();
    sqlx::query("SELECT activate_node_behavior_versions()")
        .execute(&pool)
        .await
        .unwrap();
    let tenant = DEFAULT_TENANT_ID;
    let actor = users::create(&pool, tenant, "buyer@example.test", "Buyer", "fixture")
        .await
        .unwrap()
        .id;
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let input = json!([{"sku":"A"},{"sku":"B"}]);
    for include_answers in [false, true] {
        let mut gate = node(
            "gate",
            wormation_engine::APPROVAL_KIND,
            json!({
                "approverEmail":"buyer@example.test","prompt":"Buy {{ $json.sku }}?",
                "review":{"includeAnswers":include_answers}
            }),
        );
        gate.behavior_version = Some(2);
        let graph = FlowDefinition {
            nodes: vec![
                node("start", "trigger.start", Value::Null),
                gate,
                node("escalate", "core.noop", Value::Null),
                node("order", "core.noop", Value::Null),
            ],
            edges: vec![
                Edge::new("start", "gate"),
                Edge::new("gate", "escalate").ports("timeout", MAIN),
                Edge::new("gate", "order").ports("approved", MAIN),
            ],
        };
        let settings = wormation_db::retention::FlowSettings {
            timeout_ms: Some(120_000),
            ..Default::default()
        };
        let first = start_with_settings(&pool, graph, input.clone(), Some(&settings)).await;
        let id = first.id;
        assert_eq!(
            run_once(&pool, &registry, LIMITS, first).await,
            Outcome::Suspended
        );
        let row = approvals::list(&pool, tenant, actor, Some(id), 0)
            .await
            .unwrap()
            .remove(0);
        assert!((1..=120).contains(&(row.expires_at - row.created_at).num_seconds()));
        sqlx::query("UPDATE run_approvals SET expires_at=now() WHERE tenant_id=$1 AND id=$2")
            .bind(tenant)
            .bind(row.id)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("UPDATE runs SET run_after=now() WHERE tenant_id=$1 AND id=$2")
            .bind(tenant)
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            approvals::submit(
                &pool,
                tenant,
                actor,
                row.id,
                approvals::Submission {
                    outcome: "approved".into(),
                    answers: vec![]
                }
            )
            .await
            .unwrap(),
            approvals::DecisionResult::Closed
        );
        assert!(
            sqlx::query("UPDATE runs SET status='running' WHERE tenant_id=$1 AND id=$2")
                .bind(tenant)
                .bind(id)
                .execute(&legacy)
                .await
                .unwrap_err()
                .to_string()
                .contains("upgraded replica")
        );
        let resumed = queue::claim_next(&pool, "replacement")
            .await
            .unwrap()
            .unwrap();
        let claim = resumed.claim();
        assert_eq!(
            run_once(&pool, &registry, LIMITS, resumed).await,
            Outcome::Succeeded
        );
        queue::finish(&pool, claim, RunStatus::Succeeded, None)
            .await
            .unwrap();
        let expected = if include_answers {
            json!([{"decision":{"outcome":"timeout","answers":{}},"items":input}])
        } else {
            input.clone()
        };
        assert_eq!(
            json!(
                queue::port_items(&pool, tenant, id, "escalate", MAIN)
                    .await
                    .unwrap()
            ),
            expected
        );
        assert_eq!(states(&pool, id).await["order"].status, RunStatus::Skipped);
        sqlx::query("DELETE FROM runs WHERE tenant_id=$1 AND id=$2")
            .bind(tenant)
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
        assert!(!approvals::stored(&pool, tenant, id, "gate").await.unwrap());
    }
}
