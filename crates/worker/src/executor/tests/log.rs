use super::*;
use wormation_app::run_logs::list;

fn orders() -> FlowDefinition {
    let mut review = node(
        "review",
        "core.log",
        json!({
            "message":"Order {{ $json.id }}: {{ $json.reason }}", "level":"warning",
            "conditions":{"conditions":[{"left":"{{ $json.status }}","operator":"equals","right":"review"}]}
        }),
    );
    review.name = "Needs review".into();
    review.behavior_version = Some(3);
    let mut done = node(
        "done",
        "core.log",
        json!({"message":"Saved", "level":"error"}),
    );
    done.behavior_version = Some(3);
    FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", json!({})),
            review,
            done,
            node("legacy", "core.log", json!({})),
            node(
                "check",
                "core.set",
                json!({"keepOnlySet":true,"assignments":[
                    {"name":"id","value":"{{ $('start').linked().id }}"}
                ]}),
            ),
        ],
        edges: vec![
            Edge::new("start", "review"),
            Edge::new("review", "done"),
            Edge::new("done", "legacy"),
            Edge::new("legacy", "check"),
        ],
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn log_v3_inspects_matching_orders_and_preserves_lineage(pool: PgPool) {
    let pool = super::mapping::versioned_pool(pool).await;
    let input: Vec<_> = (1..=500).map(|i| {
        let (id, reason) = match i {
            37 => ("A-104","Missing postcode"),
            481 => ("B-208","Unrecognized tax region"),
            _ => ("other",""),
        };
        json!({"id":id, "reason":reason, "status":if reason.is_empty() {"ok"} else {"review"}, "private":"sentinel"})
    }).collect();
    let run = start(&pool, orders(), json!(input)).await;
    let claim = run.claim();
    assert_eq!(execute(&pool, run).await, Outcome::Succeeded);
    queue::finish(&pool, claim, RunStatus::Succeeded, None)
        .await
        .unwrap();
    let id = claim.id;
    assert_eq!(
        queue::port_items(&pool, DEFAULT_TENANT_ID, id, "done", MAIN)
            .await
            .unwrap(),
        input
    );
    let check = queue::port_items(&pool, DEFAULT_TENANT_ID, id, "check", MAIN)
        .await
        .unwrap();
    assert_eq!(check.len(), 500);
    assert_eq!(check[480]["id"], "B-208");
    let all = list(&pool, DEFAULT_TENANT_ID, id, "", "", 20)
        .await
        .unwrap();
    assert_eq!(all.entries.len(), 3);
    assert!(!serde_json::to_string(&all).unwrap().contains("sentinel"));
    assert_eq!(all.entries[0].availability, "legacy");
    let page = list(&pool, DEFAULT_TENANT_ID, id, "", "", 1).await.unwrap();
    assert_eq!(
        list(&pool, DEFAULT_TENANT_ID, id, "", &page.next_cursor, 1)
            .await
            .unwrap()
            .entries[0]
            .node_id,
        "done"
    );
    assert!(
        list(
            &pool,
            DEFAULT_TENANT_ID,
            id,
            "warning",
            &page.next_cursor,
            1
        )
        .await
        .is_err()
    );
    let warnings = list(&pool, DEFAULT_TENANT_ID, id, "warning", "", 1)
        .await
        .unwrap();
    let entry = &warnings.entries[0];
    assert_eq!(entry.name, "Needs review");
    let summary = entry.summary.as_ref().unwrap();
    assert_eq!((entry.total, summary.matched), (500, 2));
    assert_eq!(summary.examples[0].item_index, 36);
    assert_eq!(summary.examples[0].message, "Order A-104: Missing postcode");
    assert_eq!(summary.examples[1].item_index, 480);
    assert_eq!(
        summary.examples[1].message,
        "Order B-208: Unrecognized tax region"
    );
    let trace = wormation_app::run_trace::list(&pool, DEFAULT_TENANT_ID, id, "", 20, None)
        .await
        .unwrap();
    let trace = serde_json::to_string(&trace).unwrap();
    assert!(!trace.contains("Missing postcode") && !trace.contains("sentinel"));
    assert!(list(&pool, Uuid::new_v4(), id, "", "", 0).await.is_err());
    assert!(
        wormation_db::runs::delete(&pool, DEFAULT_TENANT_ID, id)
            .await
            .unwrap()
    );
    assert!(list(&pool, DEFAULT_TENANT_ID, id, "", "", 0).await.is_err());
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn log_v3_reclaim_retry_and_substituted_nodes(pool: PgPool) {
    let pool = super::mapping::versioned_pool(pool).await;
    let mut definition = orders();
    definition.nodes[2]
        .pin_data
        .insert(MAIN.into(), vec![json!({"id":8})]);
    definition.nodes[3].disabled = true;
    definition.nodes[4] = node("check", "core.noop", json!({}));
    let run = start(
        &pool,
        definition,
        json!({"id":7,"status":"review","reason":"missing"}),
    )
    .await;
    let id = run.id;
    assert_eq!(execute(&pool, run).await, Outcome::Succeeded);
    sqlx::query(
        "UPDATE runs SET heartbeat_at=now()-interval '2 minutes' WHERE tenant_id=$1 AND id=$2",
    )
    .bind(DEFAULT_TENANT_ID)
    .bind(id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(queue::requeue_stale(&pool, 60, 3).await.unwrap(), 1);
    let reclaimed = queue::claim_next(&pool, "replacement")
        .await
        .unwrap()
        .unwrap();
    let claim = reclaimed.claim();
    assert_eq!(execute(&pool, reclaimed).await, Outcome::Succeeded);
    queue::finish(&pool, claim, RunStatus::Failed, Some("downstream failure"))
        .await
        .unwrap();
    let logs = list(&pool, DEFAULT_TENANT_ID, id, "", "", 0).await.unwrap();
    assert_eq!(logs.entries.len(), 1);
    assert_eq!(logs.entries[0].node_id, "review");
    let queue::RetryResult::Queued(retry) = queue::retry(&pool, DEFAULT_TENANT_ID, id, true, false)
        .await
        .unwrap()
    else {
        panic!()
    };
    assert!(
        list(&pool, DEFAULT_TENANT_ID, retry, "", "", 0)
            .await
            .unwrap()
            .entries
            .is_empty()
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(log_summary) FROM node_run_outputs WHERE tenant_id=$1 AND run_id=$2"
        )
        .bind(DEFAULT_TENANT_ID)
        .bind(retry)
        .fetch_one(&pool)
        .await
        .unwrap(),
        0
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn log_v3_smoke_bundle(pool: PgPool) {
    let pool = super::mapping::versioned_pool(pool).await;
    let bundle = wormation_app::bundles::decode(include_str!(
        "../../../../../examples/node-smoke-tests/01-start-edit-fields-no-operation-and-log.json"
    ))
    .unwrap();
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    registry.enable_versioned_writes();
    wormation_app::bundles::prepare_draft_import(bundle.flows.clone(), None, &[], &registry)
        .unwrap();
    let run = start(
        &pool,
        bundle.flows.into_iter().next().unwrap().definition,
        json!({}),
    )
    .await;
    let id = run.id;
    assert_eq!(execute(&pool, run).await, Outcome::Succeeded);
    let logs = list(&pool, DEFAULT_TENANT_ID, id, "info", "", 0)
        .await
        .unwrap();
    assert_eq!(
        logs.entries[0].summary.as_ref().unwrap().examples[0].message,
        "Order DEMO-001 ready for processing"
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn log_v3_follows_output_policy(pool: PgPool) {
    use wormation_db::retention::{self, DataPolicy, FlowSettings};
    let pool = super::mapping::versioned_pool(pool).await;
    let mut definition = orders();
    definition.nodes[4] = node(
        "check",
        "core.parseJson",
        json!({"text":"{{ $json.document }}"}),
    );
    let flow = save_subflow_test(&pool, &definition).await;
    for policy in [DataPolicy::Full, DataPolicy::OnError, DataPolicy::None] {
        for status in [
            RunStatus::Succeeded,
            RunStatus::Failed,
            RunStatus::Cancelled,
        ] {
            let settings = FlowSettings {
                data_policy: Some(policy),
                ..Default::default()
            };
            queue::enqueue(
                &pool,
                DEFAULT_TENANT_ID,
                flow,
                queue::Start {
                    settings: Some(&settings),
                    ..queue::Start::new("test", queue::RunMode::Trigger)
                },
                &json!({"id":7,"status":"ok","document":if status == RunStatus::Failed { "invalid" } else { "{}" }}),
                Some(&definition),
            )
            .await
            .unwrap()
            .unwrap();
            let run = queue::claim_next(&pool, "log-test").await.unwrap().unwrap();
            let claim = run.claim();
            let outcome = execute(&pool, run).await;
            if status == RunStatus::Failed {
                assert!(matches!(outcome, Outcome::Failed(_)));
            } else {
                assert_eq!(outcome, Outcome::Succeeded);
            }
            let active = list(&pool, DEFAULT_TENANT_ID, claim.id, "error", "", 10)
                .await
                .unwrap();
            assert_eq!(active.entries.len(), 1);
            queue::finish(&pool, claim, status, None).await.unwrap();
            let page = list(&pool, DEFAULT_TENANT_ID, claim.id, "", "", 10)
                .await
                .unwrap();
            assert_eq!(page.entries.len(), 3);
            let discarded = policy.outputs_discarded(status);
            assert_eq!(page.entries[1].summary.is_none(), discarded);
            if !discarded {
                assert_eq!(
                    page.entries[2].summary.as_ref().unwrap(),
                    &Default::default()
                );
            }
            let count: i64 = sqlx::query_scalar(
                "SELECT count(log_summary) FROM node_run_outputs WHERE tenant_id=$1 AND run_id=$2",
            )
            .bind(DEFAULT_TENANT_ID)
            .bind(claim.id)
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(count, if discarded { 0 } else { 2 });
        }
    }
    sqlx::query("UPDATE runs SET created_at=now()-interval '100 days', finished_at=now()-interval '100 days' WHERE tenant_id=$1 AND flow_id=$2")
        .bind(DEFAULT_TENANT_ID).bind(flow).execute(&pool).await.unwrap();
    assert_eq!(retention::prune(&pool).await.unwrap(), Some(9));
    let remaining: i64 =
        sqlx::query_scalar("SELECT count(log_summary) FROM node_run_outputs WHERE tenant_id=$1")
            .bind(DEFAULT_TENANT_ID)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(remaining, 0);
}
