use std::sync::Arc;

use serde_json::{Value, json};
use sqlx::PgPool;
use wormation_db::{DEFAULT_TENANT_ID, RunStatus, Uuid, queue, retention::FlowSettings};
use wormation_engine::{Edge, FlowDefinition};
use wormation_nodes::{BuiltinOptions, Registry};

use super::{
    LIMITS, MAIN, Outcome, execute_parallel, listen_fixture, node, run_once, start, start_parallel,
    start_with_settings, states,
};

async fn items(pool: &PgPool, run: Uuid, id: &str) -> Vec<Value> {
    queue::port_items(pool, DEFAULT_TENANT_ID, run, id, MAIN)
        .await
        .unwrap()
}

fn rejected_orders() -> FlowDefinition {
    let check = |field: &str| {
        json!({"conditions": {"conditions": [
            {"left": format!("{{{{ $json.{field} }}}}"), "operator": "booleanIsTrue"}
        ]}})
    };
    let origin = json!({"assignments": [
        {"name": "origin", "type": "auto", "value": "{{ $('start').linked().id }}"}
    ]});
    FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", Value::Null),
            node("stock", "core.if", check("inStock")),
            node("address", "core.if", check("addressOk")),
            node("outOfStock", "core.linkOut", Value::Null),
            node("badAddress", "core.linkOut", Value::Null),
            node("rejected", "core.linkIn", Value::Null),
            node("reorder", "core.linkIn", Value::Null),
            node("log", "core.set", origin),
            node("notify", "core.noop", Value::Null),
        ],
        edges: vec![
            Edge::new("start", "stock"),
            Edge::new("start", "address"),
            Edge::new("stock", "outOfStock").ports("false", MAIN),
            Edge::new("address", "badAddress").ports("false", MAIN),
            Edge::new("outOfStock", "rejected"),
            Edge::new("badAddress", "rejected"),
            Edge::new("outOfStock", "reorder"),
            Edge::new("rejected", "log"),
            Edge::new("reorder", "notify"),
        ],
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn links_combine_branches_and_trace_items_in_both_schedulers(pool: PgPool) {
    let order = |id: i32, stock: bool, address: bool| json!({"id": id, "inStock": stock, "addressOk": address});
    // Orders 2 and 4 fail the stock check, 3 and 4 the address check.
    let cases = [
        (
            json!([
                order(1, true, true),
                order(2, false, true),
                order(3, true, false),
                order(4, false, false)
            ]),
            vec![2, 4, 3, 4],
            vec![2, 4],
        ),
        (json!([order(2, false, true)]), vec![2], vec![2]),
        (json!([order(3, true, false)]), vec![3], vec![]),
        (json!([order(1, true, true)]), vec![], vec![]),
    ];
    for parallel_nodes in [false, true] {
        let settings = FlowSettings {
            parallel_nodes,
            ..Default::default()
        };
        for (input, rejected, reorder) in &cases {
            let run =
                start_with_settings(&pool, rejected_orders(), input.clone(), Some(&settings)).await;
            let id = run.id;
            assert_eq!(execute_parallel(&pool, run).await, Outcome::Succeeded);
            let used_parallel: Option<bool> =
                sqlx::query_scalar("SELECT parallel_nodes FROM runs WHERE id = $1")
                    .bind(id)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            assert_eq!(used_parallel.unwrap_or_default(), parallel_nodes);

            let logged = items(&pool, id, "log").await;
            let ids = |field: &str| -> Vec<i64> {
                logged
                    .iter()
                    .map(|item| item[field].as_i64().unwrap())
                    .collect()
            };
            assert_eq!(&ids("id"), rejected);
            // Each item still leads back to the order that started it.
            assert_eq!(&ids("origin"), rejected);
            let notified: Vec<_> = items(&pool, id, "notify").await;
            let notified: Vec<_> = notified.iter().map(|i| i["id"].as_i64().unwrap()).collect();
            assert_eq!(&notified, reorder);

            let state = states(&pool, id).await;
            for (step, count) in [
                ("rejected", rejected.len()),
                ("log", rejected.len()),
                ("outOfStock", reorder.len()),
                ("reorder", reorder.len()),
            ] {
                let expected = if count == 0 {
                    RunStatus::Skipped
                } else {
                    RunStatus::Succeeded
                };
                assert_eq!(state[step].status, expected, "{step}");
            }
        }
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn a_link_in_keeps_the_saved_order_when_a_later_source_finishes_first(pool: PgPool) {
    use axum::{Router, routing::get};
    use tokio::sync::Notify;

    let release = Arc::new(Notify::new());
    let wait = release.clone();
    let fixture = Router::new()
        .route(
            "/slow",
            get(move || async move {
                wait.notified().await;
                "slow"
            }),
        )
        .route("/fast", get(|| async { "fast" }))
        .route(
            "/after-fast",
            get(move || async move {
                release.notify_one();
                "after"
            }),
        );
    let (address, server) = listen_fixture(fixture).await;
    let http = |id| {
        node(
            id,
            "core.http",
            json!({"url": format!("http://{address}/{id}")}),
        )
    };
    let definition = FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", Value::Null),
            http("slow"),
            http("fast"),
            http("after-fast"),
            node("first", "core.linkOut", Value::Null),
            node("second", "core.linkOut", Value::Null),
            node("in", "core.linkIn", Value::Null),
        ],
        edges: vec![
            Edge::new("start", "slow"),
            Edge::new("start", "fast"),
            Edge::new("slow", "first"),
            Edge::new("fast", "second"),
            // The slow request can only answer after the fast branch reached its Link Out.
            Edge::new("second", "in2"),
            Edge::new("in2", "after-fast"),
            Edge::new("first", "in"),
            Edge::new("second", "in"),
        ],
    };
    let mut definition = definition;
    definition
        .nodes
        .push(node("in2", "core.linkIn", Value::Null));
    let run = start_parallel(&pool, definition).await;
    let id = run.id;
    assert_eq!(execute_parallel(&pool, run).await, Outcome::Succeeded);
    server.abort();
    let state = states(&pool, id).await;
    assert!(state["second"].finished_at.unwrap() < state["first"].finished_at.unwrap());
    let bodies: Vec<_> = items(&pool, id, "in")
        .await
        .into_iter()
        .map(|item| item["body"].clone())
        .collect();
    assert_eq!(bodies, ["slow", "fast"]);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn a_pair_runs_inside_a_loop_body(pool: PgPool) {
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let definition = FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", Value::Null),
            node("loop", "core.loop", json!({"batchSize": 2})),
            node("out", "core.linkOut", Value::Null),
            node("in", "core.linkIn", Value::Null),
        ],
        edges: vec![
            Edge::new("start", "loop"),
            Edge::new("loop", "out").ports("body", MAIN),
            Edge::new("out", "in"),
        ],
    };
    definition.validate(&registry).unwrap();
    let input = json!([{"id": 1}, {"id": 2}, {"id": 3}]);
    let mut run = start(&pool, definition, input.clone()).await;
    let id = run.id;
    for _ in 0..2 {
        assert_eq!(
            run_once(&pool, &registry, LIMITS, run).await,
            Outcome::Suspended
        );
        let child = queue::claim_next(&pool, "child").await.unwrap().unwrap();
        let claim = child.claim();
        assert_eq!(
            run_once(&pool, &registry, LIMITS, child).await,
            Outcome::Succeeded
        );
        queue::finish(&pool, claim, RunStatus::Succeeded, None)
            .await
            .unwrap();
        run = queue::claim_next(&pool, "parent").await.unwrap().unwrap();
    }
    assert_eq!(
        run_once(&pool, &registry, LIMITS, run).await,
        Outcome::Succeeded
    );
    assert_eq!(json!(items(&pool, id, "loop").await), input);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn links_wait_for_the_entire_worker_fleet(pool: PgPool) {
    use wormation_app::flows::{Patch, apply_for_workers, gate_catalog, require_capabilities};
    use wormation_db::workers;

    let pool = super::mapping::versioned_pool(pool).await;
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    registry.enable_versioned_writes();
    let (current, old) = (Uuid::new_v4(), Uuid::new_v4());
    for instance in [current, old] {
        workers::heartbeat(&pool, instance, "test", "1", None, "", None)
            .await
            .unwrap();
    }
    let capabilities = registry.capabilities();
    let previous: Vec<_> = capabilities
        .iter()
        .filter(|name| {
            !name.starts_with("core.link")
                && *name != wormation_engine::state::SHARED_KV_CAPABILITY
                && *name != wormation_engine::state::KV_VALUE_ONLY_CAPABILITY
        })
        .cloned()
        .collect();
    workers::report_capabilities(&pool, current, &capabilities)
        .await
        .unwrap();
    workers::report_capabilities(&pool, old, &previous)
        .await
        .unwrap();
    for ready in [false, true] {
        let mut catalog = registry.versioned_descriptors();
        gate_catalog(&pool, &mut catalog).await.unwrap();
        for kind in ["core.linkOut", "core.linkIn", "core.kvStore"] {
            let offered = catalog
                .iter()
                .any(|(d, _, default)| d.kind == kind && *default);
            assert_eq!(offered, ready, "{kind}");
        }
        let mut definition = FlowDefinition {
            nodes: vec![node("start", "trigger.start", Value::Null)],
            edges: vec![],
        };
        let inline = FlowDefinition {
            nodes: vec![
                definition.nodes[0].clone(),
                node(
                    "read",
                    "core.set",
                    json!({
                        "assignments":[{"name":"size","value":"{{ kv('orders.pageSize') }}","type":"number"}]
                    }),
                ),
            ],
            edges: vec![Edge::new("start", "read")],
        };
        assert_eq!(require_capabilities(&pool, &inline).await.is_ok(), ready);
        let pair: Vec<Patch> = serde_json::from_value(json!([
            {"op": "add_node", "type": "core.linkOut", "id": "out", "after": "start"},
            {"op": "add_node", "type": "core.linkIn", "id": "in", "after": "out"},
        ]))
        .unwrap();
        let mut name = "Links".to_owned();
        let added = apply_for_workers(&pool, &registry, &mut name, &mut definition, pair).await;
        assert_eq!(added.is_ok(), ready);
        if ready {
            assert_eq!(definition.nodes[1].behavior_version, Some(1));
            require_capabilities(&pool, &definition).await.unwrap();
        }
        workers::stop(&pool, old).await.unwrap();
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn link_smoke_flow_routes_rejected_orders(pool: PgPool) {
    use wormation_app::bundles;

    let pool = super::mapping::versioned_pool(pool).await;
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    registry.enable_versioned_writes();
    let bundle = bundles::decode(include_str!(
        "../../../../../examples/node-smoke-tests/76-link-in-and-link-out.json"
    ))
    .unwrap();
    bundles::prepare_draft_import(bundle.flows.clone(), None, &[], &registry).unwrap();
    let copy = bundles::decode(&bundles::canonical_json(&bundle).unwrap()).unwrap();
    assert_eq!(copy.flows, bundle.flows);

    let mut broken = bundle.flows.clone();
    broken[0]
        .definition
        .edges
        .retain(|edge| edge.from != "badAddress");
    let error = match bundles::prepare_draft_import(broken, None, &[], &registry) {
        Err(error) => error.to_string(),
        Ok(_) => panic!("imported a Link Out without a destination"),
    };
    assert!(error.contains("Link Out `badAddress` needs"), "{error}");

    let flow = bundle.flows.into_iter().next().unwrap();
    let run = start(&pool, flow.definition, json!({})).await;
    let id = run.id;
    assert_eq!(
        run_once(&pool, &registry, LIMITS, run).await,
        Outcome::Succeeded
    );
    let orders = |items: Vec<Value>| -> Vec<String> {
        items
            .iter()
            .map(|item| item["order"]["id"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(orders(items(&pool, id, "rejected").await), ["A-2", "A-3"]);
    assert_eq!(orders(items(&pool, id, "notify").await), ["A-2"]);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn a_queued_run_keeps_its_links_after_a_new_version(pool: PgPool) {
    use wormation_db::flows;

    let flow = |target: &str| FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", Value::Null),
            node("out", "core.linkOut", Value::Null),
            node(target, "core.linkIn", Value::Null),
        ],
        edges: vec![Edge::new("start", "out"), Edge::new("out", target)],
    };
    let save = async |id, definition: FlowDefinition| {
        flows::save(
            &pool,
            DEFAULT_TENANT_ID,
            flows::Save {
                id,
                name: "links",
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
        .id
    };
    let id = save(None, flow("before")).await;
    let enqueue = async || {
        let start = queue::Start::new("manual", queue::RunMode::Manual);
        queue::enqueue(&pool, DEFAULT_TENANT_ID, id, start, &json!({"id": 1}), None)
            .await
            .unwrap()
            .unwrap()
    };
    let earlier = enqueue().await;
    save(Some(id), flow("after")).await;
    let later = enqueue().await;
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    for _ in 0..2 {
        let run = queue::claim_next(&pool, "test-worker")
            .await
            .unwrap()
            .unwrap();
        let claim = run.claim();
        assert_eq!(
            run_once(&pool, &registry, LIMITS, run).await,
            Outcome::Succeeded
        );
        queue::finish(&pool, claim, RunStatus::Succeeded, None)
            .await
            .unwrap();
    }
    for (run, target) in [(earlier, "before"), (later, "after")] {
        assert_eq!(items(&pool, run, target).await, [json!({"id": 1})]);
    }
}
