use super::*;
use wormation_app::runs::{self, HistoricalMode, HistoricalSource, Start};
use wormation_db::runs as run_store;

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn historical_run_reuses_all_ports_and_only_runs_the_requested_scope(pool: PgPool) {
    let tenant = DEFAULT_TENANT_ID;
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let definition = branching_flow();
    let input = json!([{"age": 25}, {"age": 13}, {"age": 45}]);
    let source = start(&pool, definition.clone(), input.clone()).await;
    let flow = source.flow_id;
    let original = source.claim();
    assert_eq!(
        run_once(&pool, &registry, LIMITS, source).await,
        Outcome::Succeeded
    );
    queue::finish(&pool, original, RunStatus::Succeeded, None)
        .await
        .unwrap();

    let mut draft = definition.clone();
    draft
        .nodes
        .iter_mut()
        .find(|node| node.id == "adult")
        .unwrap()
        .config = json!({"assignments": [{"name": "kind", "value": "adult-edited"}]});
    let request = Start {
        flow,
        draft: Some(&draft),
        trace_detail: false,
        trigger_node: None,
        target_node: None,
        stop_before_target: false,
        pinned_input: false,
        reuse_run: None,
        historical: Some(HistoricalSource {
            run: original.id,
            node: "adult",
            mode: HistoricalMode::TestNode,
        }),
        breakpoint_nodes: &[],
        settings: None,
        input: &Value::Null,
    };
    let tested = runs::start(&pool, &registry, tenant, Start { ..request })
        .await
        .unwrap();
    let run = queue::claim_next(&pool, "node-test")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(run.id, tested);
    assert_eq!(run.input.0, input);
    let claim = run.claim();
    assert_eq!(
        run_once(&pool, &registry, LIMITS, run).await,
        Outcome::Succeeded
    );
    queue::finish(&pool, claim, RunStatus::Succeeded, None)
        .await
        .unwrap();
    let tested = states(&pool, tested).await;
    assert_eq!(tested.len(), 3);
    assert_eq!(tested["check"].reused_from, Some(original.id));
    assert_eq!(tested["check"].attempts, 0);
    assert_eq!(tested["adult"].attempts, 1);

    let replay = runs::start(
        &pool,
        &registry,
        tenant,
        Start {
            historical: Some(HistoricalSource {
                run: original.id,
                node: "check",
                mode: HistoricalMode::ReuseOutput,
            }),
            settings: Some(&wormation_db::retention::FlowSettings {
                parallel_nodes: true,
                ..Default::default()
            }),
            ..request
        },
    )
    .await
    .unwrap();
    assert!(run_store::delete(&pool, tenant, original.id).await.unwrap());
    let run = queue::claim_next(&pool, "replay-worker")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(run.id, replay);
    assert_eq!(execute_parallel(&pool, run).await, Outcome::Succeeded);
    let replay_state = states(&pool, replay).await;
    assert_eq!(replay_state["check"].count("true"), 2);
    assert_eq!(replay_state["check"].count("false"), 1);
    assert_eq!(replay_state["minor"].attempts, 1);
    assert_eq!(replay_state["merge"].attempts, 1);
    let adults = queue::port_items(&pool, tenant, replay, "adult", MAIN)
        .await
        .unwrap();
    assert_eq!(
        adults,
        [
            json!({"age": 25, "kind": "adult-edited"}),
            json!({"age": 45, "kind": "adult-edited"})
        ]
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn pins_that_equal_the_recorded_output_keep_a_source_reusable(pool: PgPool) {
    let tenant = DEFAULT_TENANT_ID;
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let definition = branching_flow();
    let input = json!([{"age": 25}, {"age": 13}]);
    let first = start(&pool, definition.clone(), input.clone()).await;
    let flow = first.flow_id;
    let manual = first.claim();
    assert_eq!(
        run_once(&pool, &registry, LIMITS, first).await,
        Outcome::Succeeded
    );
    queue::finish(&pool, manual, RunStatus::Succeeded, None)
        .await
        .unwrap();
    queue::enqueue(
        &pool,
        tenant,
        flow,
        queue::Start::new("webhook", queue::RunMode::Trigger),
        &input,
        Some(&definition),
    )
    .await
    .unwrap()
    .unwrap();
    // The default policy discards a successful webhook run's data when it finishes.
    sqlx::query("UPDATE runs SET data_policy = 'full' WHERE tenant_id = $1")
        .bind(tenant)
        .execute(&pool)
        .await
        .unwrap();
    let second = queue::claim_next(&pool, "webhook").await.unwrap().unwrap();
    let webhook = second.claim();
    assert_eq!(
        run_once(&pool, &registry, LIMITS, second).await,
        Outcome::Succeeded
    );
    queue::finish(&pool, webhook, RunStatus::Succeeded, None)
        .await
        .unwrap();
    let pinned = |id: &str, pins: Value| {
        let mut draft = definition.clone();
        let node = draft.nodes.iter_mut().find(|node| node.id == id).unwrap();
        node.pin_data = serde_json::from_value(pins).unwrap();
        draft
    };
    let request = |draft, run, historical: bool| Start {
        flow,
        draft: Some(draft),
        trace_detail: false,
        trigger_node: None,
        target_node: (!historical).then_some("adult"),
        stop_before_target: false,
        pinned_input: false,
        reuse_run: (!historical).then_some(run),
        historical: historical.then_some(HistoricalSource {
            run,
            node: "adult",
            mode: HistoricalMode::TestNode,
        }),
        breakpoint_nodes: &[],
        settings: None,
        input: &Value::Null,
    };
    let runs = async || -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM runs WHERE tenant_id = $1")
            .bind(tenant)
            .fetch_one(&pool)
            .await
            .unwrap()
    };

    let trigger = pinned("start", json!({"main": input}));
    // A pin replaces its node, so editing the pinned node changes nothing.
    let mut reconfigured = trigger.clone();
    reconfigured.nodes[0].config = json!({"edited": true});
    let both_ports = pinned(
        "check",
        json!({"true": [{"age": 25}], "false": [{"age": 13}]}),
    );
    for (draft, run, historical) in [
        (&trigger, webhook.id, true),
        (&trigger, manual.id, true),
        (&trigger, manual.id, false),
        (&reconfigured, manual.id, true),
        (&both_ports, webhook.id, true),
    ] {
        let id = runs::start(&pool, &registry, tenant, request(draft, run, historical))
            .await
            .unwrap();
        let run = queue::claim_next(&pool, "accepted").await.unwrap().unwrap();
        assert_eq!(run.id, id);
        let claim = run.claim();
        assert_eq!(
            run_once(&pool, &registry, LIMITS, run).await,
            Outcome::Succeeded
        );
        queue::finish(&pool, claim, RunStatus::Succeeded, None)
            .await
            .unwrap();
        let tested = states(&pool, id).await;
        assert_eq!(tested["adult"].attempts, 1);
        assert_eq!(tested["adult"].count(MAIN), 1);
        assert!(tested["start"].reused_from.is_some());
    }

    let before = runs().await;
    let edited = pinned("start", json!({"main": [{"age": 26}, {"age": 13}]}));
    let one_port = pinned("check", json!({"true": [{"age": 25}]}));
    let empty_port = pinned("check", json!({"true": [{"age": 25}], "false": []}));
    let extra_port = pinned("start", json!({"main": input, "other": [{"age": 1}]}));
    let mut disabled = trigger.clone();
    disabled.nodes[0].disabled = true;
    let mut upstream = both_ports.clone();
    upstream.nodes[0].config = json!({"edited": true});
    for draft in [
        &edited,
        &one_port,
        &empty_port,
        &extra_port,
        &disabled,
        &upstream,
    ] {
        for (run, historical) in [(webhook.id, true), (manual.id, false)] {
            assert!(
                runs::start(&pool, &registry, tenant, request(draft, run, historical))
                    .await
                    .is_err()
            );
        }
    }
    sqlx::query(
        "UPDATE node_runs SET status = 'failed' WHERE tenant_id = $1 AND node_id = 'start'",
    )
    .bind(tenant)
    .execute(&pool)
    .await
    .unwrap();
    assert!(matches!(
        runs::start(&pool, &registry, tenant, request(&trigger, webhook.id, true)).await,
        Err(wormation_app::Error::Conflict(message)) if message.contains("pinned output")
    ));
    assert_eq!(runs().await, before);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn historical_run_refuses_missing_and_nonportable_data_without_queuing(pool: PgPool) {
    let tenant = DEFAULT_TENANT_ID;
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let definition = branching_flow();
    let input = json!({"age": 25, "attachment": {"binary": {"id": Uuid::new_v4(), "size": 2}}});
    let source = start(&pool, definition.clone(), input).await;
    let original = source.claim();
    let flow = source.flow_id;
    assert_eq!(
        run_once(&pool, &registry, LIMITS, source).await,
        Outcome::Succeeded
    );
    queue::finish(&pool, original, RunStatus::Succeeded, None)
        .await
        .unwrap();
    let request = Start {
        flow,
        draft: Some(&definition),
        trace_detail: false,
        trigger_node: None,
        target_node: None,
        stop_before_target: false,
        pinned_input: false,
        reuse_run: None,
        historical: Some(HistoricalSource {
            run: original.id,
            node: "check",
            mode: HistoricalMode::ReuseOutput,
        }),
        breakpoint_nodes: &[],
        settings: None,
        input: &Value::Null,
    };
    assert!(matches!(
        runs::start(&pool, &registry, tenant, Start { ..request }).await,
        Err(wormation_app::Error::Conflict(message)) if message.contains("binary")
    ));
    sqlx::query(
        "DELETE FROM node_run_outputs WHERE tenant_id = $1 AND run_id = $2 AND node_id = 'check'",
    )
    .bind(tenant)
    .bind(original.id)
    .execute(&pool)
    .await
    .unwrap();
    assert!(matches!(
        runs::start(&pool, &registry, tenant, request).await,
        Err(wormation_app::Error::Conflict(message)) if message.contains("missing")
    ));
    assert!(
        queue::claim_next(&pool, "no-side-effects")
            .await
            .unwrap()
            .is_none()
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn breakpoints_park_and_resume_only_explicit_interactive_runs(pool: PgPool) {
    let tenant = DEFAULT_TENANT_ID;
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let definition = branching_flow();
    let input = json!({"age": 25});
    let fixture = start(&pool, definition.clone(), input.clone()).await;
    let flow = fixture.flow_id;
    queue::finish(&pool, fixture.claim(), RunStatus::Succeeded, None)
        .await
        .unwrap();
    let marked = ["check".into(), "adult".into(), "minor".into()];
    let interactive = runs::start(
        &pool,
        &registry,
        tenant,
        Start {
            flow,
            draft: Some(&definition),
            trace_detail: false,
            trigger_node: None,
            target_node: None,
            stop_before_target: false,
            pinned_input: false,
            reuse_run: None,
            historical: None,
            breakpoint_nodes: &marked,
            settings: None,
            input: &input,
        },
    )
    .await
    .unwrap();
    let run = queue::claim_next(&pool, "worker-one")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(run.id, interactive);
    assert_eq!(
        run_once(&pool, &registry, LIMITS, run).await,
        Outcome::Suspended
    );
    let paused = run_store::status(&pool, tenant, interactive)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(paused.status, RunStatus::Waiting);
    assert_eq!(paused.breakpoint_node.as_deref(), Some("check"));
    let pause = paused.breakpoint_pause_id.unwrap();
    assert!(!states(&pool, interactive).await.contains_key("check"));
    assert!(
        queue::claim_next(&pool, "worker-two")
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        runs::continue_breakpoint(&pool, Uuid::new_v4(), interactive, pause)
            .await
            .is_err()
    );

    let automatic = queue::enqueue(
        &pool,
        tenant,
        flow,
        queue::Start::new("webhook", queue::RunMode::Trigger),
        &input,
        Some(&definition),
    )
    .await
    .unwrap()
    .unwrap();
    let run = queue::claim_next(&pool, "worker-two")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(run.id, automatic);
    let automatic_claim = run.claim();
    assert_eq!(
        run_once(&pool, &registry, LIMITS, run).await,
        Outcome::Succeeded
    );
    queue::finish(&pool, automatic_claim, RunStatus::Succeeded, None)
        .await
        .unwrap();

    runs::continue_breakpoint(&pool, tenant, interactive, pause)
        .await
        .unwrap();
    assert!(
        runs::continue_breakpoint(&pool, tenant, interactive, pause)
            .await
            .is_err()
    );
    let run = queue::claim_next(&pool, "worker-two")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(run.id, interactive);
    sqlx::query("UPDATE runs SET heartbeat_at = now() - interval '90 seconds' WHERE tenant_id = $1 AND id = $2")
        .bind(tenant).bind(interactive).execute(&pool).await.unwrap();
    assert_eq!(queue::requeue_stale(&pool, 60, 3).await.unwrap(), 1);
    let run = queue::claim_next(&pool, "worker-three")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        run_once(&pool, &registry, LIMITS, run).await,
        Outcome::Suspended
    );
    let paused = run_store::status(&pool, tenant, interactive)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(paused.breakpoint_node.as_deref(), Some("adult"));
    assert!(!states(&pool, interactive).await.contains_key("adult"));
    let (intervals, _) = wormation_db::trace::read(&pool, tenant, interactive)
        .await
        .unwrap();
    assert!(intervals.iter().any(|segment| {
        segment.node_id == "check"
            && segment
                .phases
                .0
                .iter()
                .any(|phase| phase.phase == "breakpoint" && phase.end_at.is_some())
    }));
    assert!(intervals.iter().any(|segment| {
        segment.node_id == "adult"
            && segment
                .phases
                .0
                .iter()
                .any(|phase| phase.phase == "breakpoint" && phase.end_at.is_none())
    }));
    let pause = paused.breakpoint_pause_id.unwrap();
    sqlx::query("UPDATE runs SET breakpoint_expires_at = now() WHERE tenant_id = $1 AND id = $2")
        .bind(tenant)
        .bind(interactive)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        runs::continue_breakpoint(&pool, tenant, interactive, pause)
            .await
            .is_err()
    );
    queue::requeue_stale(&pool, 60, 3).await.unwrap();
    let cancelled = run_store::status(&pool, tenant, interactive)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cancelled.status, RunStatus::Cancelled);
    assert_eq!(cancelled.error.as_deref(), Some("breakpoint pause expired"));
    assert!(!states(&pool, interactive).await.contains_key("adult"));
}
