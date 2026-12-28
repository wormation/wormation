use super::{Outcome, execute, node, save_subflow_test, start, states};
use serde_json::{Value, json};
use sqlx::PgPool;
use wormation_db::{DEFAULT_TENANT_ID, RunStatus, Uuid, flows, queue};
use wormation_engine::{Edge, FlowDefinition};

async fn claim(pool: &PgPool, worker: &str) -> queue::ClaimedRun {
    queue::claim_next(pool, worker).await.unwrap().unwrap()
}

fn parent_flow(child: Uuid, failure: &str, collect_results: bool) -> FlowDefinition {
    FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", Value::Null),
            node(
                "batches",
                "core.executeFlow",
                json!({
                    "flowId": child,
                    "mode": "batches",
                    "batchSize": 2,
                    "batchFailure": failure,
                    "collectResults": collect_results,
                }),
            ),
        ],
        edges: vec![Edge::new("start", "batches")],
    }
}

async fn finish_child(pool: &PgPool, run: queue::ClaimedRun) {
    let claim = run.claim();
    let (status, error) = match execute(pool, run).await {
        Outcome::Succeeded => (RunStatus::Succeeded, None),
        Outcome::Failed(error) => (RunStatus::Failed, Some(error)),
        other => panic!("expected terminal child, got {other:?}"),
    };
    queue::finish(pool, claim, status, error.as_deref())
        .await
        .unwrap();
}

fn controlled(config: Value) -> FlowDefinition {
    let mut container = node("batches", "core.loop", config);
    container.behavior_version = Some(2);
    FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", Value::Null),
            container,
            node("step", "core.noop", json!({})),
        ],
        edges: vec![
            Edge::new("start", "batches"),
            Edge::new("batches", "step").ports("body", "main"),
        ],
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn controlled_requests_use_child_only_tokens(pool: PgPool) {
    use axum::{Json, Router, extract::Query, routing::get};
    use wormation_nodes::{BuiltinOptions, Registry};
    let pool = super::mapping::versioned_pool(pool).await;
    let mut registry = Registry::with_builtins(&BuiltinOptions::default());
    wormation_integrations::register(
        &mut registry,
        pool.clone(),
        Default::default(),
        &Default::default(),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let app=Router::new().route("/",get(|Query(params):Query<std::collections::HashMap<String,String>>| async move {
        Json(json!({"more":params["after"]=="A" || params.contains_key("cycle"),"next":if params["after"]=="A" {"B"} else {"A"},"rows":[]}))
    }).post(|Json(body):Json<Value>|async move {
        Json(json!({"more":body["variables"]["page"]["after"]=="A","next":"B","rows":[]}))
    }));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    for mode in ["rest", "graphql", "cycle", "failure"] {
        let gql = mode == "graphql";
        let mut flow = controlled(json!({"mode":"pagination","source":"step","port":"main",
            "target":if gql {"variables.page.after"} else {"query.after"},
            "condition":"{{ $json.body.more }}","nextValue":"{{ $json.body.next }}"}));
        let mut query = vec![json!({"name":"after","value":"A"})];
        if mode == "cycle" {
            query.push(json!({"name":"cycle","value":"yes"}));
        }
        flow.nodes[2] = if gql {
            node(
                "step",
                "integration.graphql",
                json!({"baseUrl":url,"operation":"execute","body":json!({"query":"query Page","variables":{"page":{"after":"A"}}}).to_string()}),
            )
        } else {
            node(
                "step",
                "core.http",
                json!({"url":url,"responseFormat":"json","query":query}),
            )
        };
        flow.nodes.push(node(
            "consume",
            "core.splitOut",
            json!({"field":if mode=="failure" {"body.next"} else {"body.rows"}}),
        ));
        flow.edges.push(Edge::new("step", "consume"));
        flow.validate(&registry).unwrap();
        let mut run = start(&pool, flow, json!({})).await;
        let id = run.id;
        for expected in ["A", "B"] {
            assert_eq!(
                super::run_once(&pool, &registry, super::LIMITS, run).await,
                Outcome::Suspended
            );
            let child = claim(&pool, "child").await;
            let config = &child
                .definition
                .nodes
                .iter()
                .find(|n| n.id == "step")
                .unwrap()
                .config;
            if gql {
                let body: Value = serde_json::from_str(config["body"].as_str().unwrap()).unwrap();
                assert_eq!(body["variables"]["page"]["after"], expected);
            } else {
                assert_eq!(config["query"][0]["value"], expected);
            }
            let fence = child.claim();
            let outcome = super::run_once(&pool, &registry, super::LIMITS, child).await;
            let status = if mode == "failure" {
                assert!(matches!(outcome, Outcome::Failed(_)));
                RunStatus::Failed
            } else {
                assert_eq!(outcome, Outcome::Succeeded);
                RunStatus::Succeeded
            };
            queue::finish(&pool, fence, status, None).await.unwrap();
            run = claim(&pool, "parent").await;
            assert_eq!(run.id, id);
            if mode == "failure" {
                break;
            }
        }
        let fence = run.claim();
        let outcome = super::run_once(&pool, &registry, super::LIMITS, run).await;
        let status = if matches!(mode, "cycle" | "failure") {
            assert!(
                matches!(&outcome,Outcome::Failed(e) if e.contains(if mode=="cycle" {"repeated"} else {"child failed"})),
                "{outcome:?}"
            );
            RunStatus::Failed
        } else {
            assert_eq!(outcome, Outcome::Succeeded);
            RunStatus::Succeeded
        };
        queue::finish(&pool, fence, status, None).await.unwrap();
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn range_offsets_read_every_row_once(pool: PgPool) {
    use axum::{Json, Router, extract::Query, routing::get};
    use std::sync::{Arc, Mutex};
    const ROWS: usize = 250;
    let served = Arc::new(Mutex::new(Vec::<usize>::new()));
    let log = served.clone();
    let app = Router::new().route(
        "/",
        get(
            move |Query(params): Query<std::collections::HashMap<String, usize>>| async move {
                let end = (params["offset"] + params["limit"]).min(ROWS);
                let rows: Vec<_> = (params["offset"]..end).collect();
                log.lock().unwrap().extend(&rows);
                Json(json!({"rows":rows}))
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let definition = FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", Value::Null),
            node(
                "offsets",
                "core.set",
                json!({"assignments":[{"name":"offsets","type":"auto",
                    "value":"{{ range(0, $json.total - 1, 100) }}"}]}),
            ),
            node(
                "pages",
                "core.splitOut",
                json!({"field":"offsets","outputField":"offset"}),
            ),
            node("each", "core.loop", json!({"batchSize":1})),
            node(
                "fetch",
                "core.http",
                json!({"url":format!("{url}/?offset={{{{ $json.offset }}}}&limit=100"),
                    "responseFormat":"json"}),
            ),
        ],
        edges: vec![
            Edge::new("start", "offsets"),
            Edge::new("offsets", "pages"),
            Edge::new("pages", "each"),
            Edge::new("each", "fetch").ports("body", "main"),
        ],
    };
    let mut run = start(&pool, definition, json!({"total":ROWS})).await;
    let root = run.id;
    let mut children = 0;
    while execute(&pool, run).await == Outcome::Suspended {
        run = claim(&pool, "next").await;
        if run.id != root {
            finish_child(&pool, run).await;
            children += 1;
            run = claim(&pool, "parent").await;
        }
        assert_eq!(run.id, root);
    }
    assert_eq!(children, 3);
    assert_eq!(*served.lock().unwrap(), (0..ROWS).collect::<Vec<_>>());
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn controlled_examples_round_trip(pool: PgPool) {
    use wormation_app::bundles;
    use wormation_nodes::{BuiltinOptions, Registry};
    let pool = super::mapping::versioned_pool(pool).await;
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    registry.enable_versioned_writes();
    for file in [
        include_str!("../../../../../examples/node-smoke-tests/51-inline-loops-and-groups.json"),
        include_str!("../../../../../examples/node-smoke-tests/59-loop-pagination.json"),
        include_str!("../../../../../examples/node-smoke-tests/60-loop-polling.json"),
    ] {
        let bundle = bundles::decode(file).unwrap();
        let copy = bundles::decode(&bundles::canonical_json(&bundle).unwrap()).unwrap();
        assert_eq!(bundle.flows, copy.flows);
        bundles::prepare_draft_import(copy.flows, None, &[], &registry).unwrap();
        let definition = bundle.flows.into_iter().next().unwrap().definition;
        if definition.node("outer").is_some() {
            let mut run = start(&pool, definition, json!({})).await;
            let root = run.id;
            for _ in 0..24 {
                let fence = run.claim();
                match execute(&pool, run).await {
                    Outcome::Succeeded => {
                        queue::finish(&pool, fence, RunStatus::Succeeded, None)
                            .await
                            .unwrap();
                        if fence.id == root {
                            break;
                        }
                    }
                    Outcome::Suspended => {}
                    outcome => panic!("{outcome:?}"),
                }
                // Advance delayed waves in the isolated test queue.
                sqlx::query("UPDATE runs SET run_after=now() WHERE parent_run_id=$1 AND status='queued' AND run_after>now()")
                    .bind(root).execute(&pool).await.unwrap();
                run = claim(&pool, "legacy").await;
            }
            let done = queue::port_items(&pool, DEFAULT_TENANT_ID, root, "done", "main")
                .await
                .unwrap();
            let orders: Vec<_> = done[0]["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|item| item["order"].clone())
                .collect();
            assert_eq!(json!(orders), json!([1, 2, 3, 4, 5]));
            continue;
        }
        if !definition.nodes.iter().any(|n| n.id == "polling") {
            continue;
        }
        let mut parent = start(&pool, definition, json!({})).await;
        let id = parent.id;
        for _ in 0..3 {
            assert_eq!(execute(&pool, parent).await, Outcome::Suspended);
            tokio::time::sleep(std::time::Duration::from_millis(120)).await;
            finish_child(&pool, claim(&pool, "poll").await).await;
            parent = claim(&pool, "resume").await;
        }
        assert_eq!(execute(&pool, parent).await, Outcome::Succeeded);
        assert_eq!(
            queue::port_items(&pool, DEFAULT_TENANT_ID, id, "done", "main")
                .await
                .unwrap()[0]["poll"],
            3
        );
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn controlled_cancellation_deadline_and_bad_control(pool: PgPool) {
    let pool = super::mapping::versioned_pool(pool).await;
    for mode in ["cancel", "timeout", "empty", "multiple"] {
        let mut flow =
            controlled(json!({"mode":"condition","condition":"{{ false }}","pauseMs":60000}));
        if mode == "timeout" {
            flow.nodes[1].settings.timeout_ms = Some(30000);
        }
        if matches!(mode, "empty" | "multiple") {
            flow.nodes[2] = node(
                "step",
                "core.splitOut",
                json!({"field":"rows","outputField":"n"}),
            );
        }
        let run = start(
            &pool,
            flow,
            json!({"rows":if mode=="empty" {vec![]} else {vec![1,2]}}),
        )
        .await;
        let id = run.id;
        assert_eq!(execute(&pool, run).await, Outcome::Suspended);
        finish_child(&pool, claim(&pool, "child").await).await;
        let parent = claim(&pool, "parent").await;
        let fence = parent.claim();
        let outcome = execute(&pool, parent).await;
        if mode == "cancel" {
            assert_eq!(outcome, Outcome::Suspended);
            assert_eq!(
                wormation_db::runs::request_cancel(&pool, DEFAULT_TENANT_ID, id)
                    .await
                    .unwrap(),
                Some(RunStatus::Cancelled)
            );
            let cancelled: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM runs WHERE parent_run_id=$1 AND status='cancelled'",
            )
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(cancelled, 1);
        } else {
            assert!(
                matches!(&outcome,Outcome::Failed(e) if e.contains(if mode=="timeout" {"deadline"} else {"control object"})),
                "{mode}: {outcome:?}"
            );
            queue::finish(&pool, fence, RunStatus::Failed, None)
                .await
                .unwrap();
        }
        assert!(queue::claim_next(&pool, "no-next").await.unwrap().is_none());
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn controlled_nested_seed_and_preview(pool: PgPool) {
    let pool = super::mapping::versioned_pool(pool).await;
    let mut graph =
        controlled(json!({"mode":"condition","condition":"{{ true }}","output":"last"}));
    let mut outer = node("each", "core.loop", json!({"mode":"forEach"}));
    outer.behavior_version = Some(2);
    graph.nodes.push(outer);
    graph.edges[0] = Edge::new("start", "each");
    graph
        .edges
        .push(Edge::new("each", "batches").ports("body", "main"));
    let input = json!([{"id":1},{"id":2}]);
    let mut preview = start(&pool, graph.clone(), input.clone()).await;
    preview.stop_node = Some("step".into());
    preview.stop_before_target = true;
    let fence = preview.claim();
    assert_eq!(execute(&pool, preview).await, Outcome::Succeeded);
    assert_eq!(
        queue::port_items(&pool, DEFAULT_TENANT_ID, fence.id, "batches", "body")
            .await
            .unwrap(),
        [json!({"id":1})]
    );
    assert!(
        queue::claim_next(&pool, "no-dispatch")
            .await
            .unwrap()
            .is_none()
    );
    queue::finish(&pool, fence, RunStatus::Succeeded, None)
        .await
        .unwrap();
    let mut parent = start(&pool, graph, input.clone()).await;
    let root = parent.id;
    for _ in 0..2 {
        assert_eq!(execute(&pool, parent).await, Outcome::Suspended);
        assert_eq!(
            execute(&pool, claim(&pool, "each").await).await,
            Outcome::Suspended
        );
        finish_child(&pool, claim(&pool, "condition").await).await;
        finish_child(&pool, claim(&pool, "each").await).await;
        parent = claim(&pool, "root").await;
        assert_eq!(parent.id, root);
    }
    assert_eq!(execute(&pool, parent).await, Outcome::Succeeded);
    assert_eq!(
        json!(
            queue::port_items(&pool, DEFAULT_TENANT_ID, root, "each", "main")
                .await
                .unwrap()
        ),
        input
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn controlled_while_until_and_iteration_limits(pool: PgPool) {
    let pool = super::mapping::versioned_pool(pool).await;
    for (config, passes, expected) in [
        (
            json!({"check":"while","condition":"{{ false }}"}),
            0,
            Some(json!({"iterations":0,"completed":true})),
        ),
        (
            json!({"condition":"{{ true }}","maxIterations":1,"output":"last"}),
            1,
            Some(json!({"n":0})),
        ),
        (
            json!({"condition":"{{ $json.n == 2 }}","nextInput":{"n":"{{ $json.n + 1 }}"},"maxIterations":3}),
            3,
            Some(json!({"iterations":3,"completed":true})),
        ),
        (
            json!({"check":"while","condition":"{{ $json.n < 2 }}","nextInput":{"n":"{{ $json.n + 1 }}"}}),
            2,
            Some(json!({"iterations":2,"completed":true})),
        ),
        (
            json!({"condition":"{{ false }}","maxIterations":2}),
            2,
            None,
        ),
        (json!({"condition":"{{ 42 }}"}), 1, None),
    ] {
        let mut config = config;
        config["mode"] = json!("condition");
        let mut parent = start(&pool, controlled(config.clone()), json!({"n":0})).await;
        let id = parent.id;
        for _ in 0..passes {
            assert_eq!(execute(&pool, parent).await, Outcome::Suspended, "{config}");
            finish_child(&pool, claim(&pool, "child").await).await;
            parent = claim(&pool, "resumed").await;
            assert_eq!(parent.id, id);
        }
        let fence = parent.claim();
        let outcome = execute(&pool, parent).await;
        if let Some(expected) = expected {
            assert_eq!(outcome, Outcome::Succeeded, "{config}");
            assert_eq!(
                queue::port_items(&pool, DEFAULT_TENANT_ID, id, "batches", "main")
                    .await
                    .unwrap(),
                [expected]
            );
        } else {
            assert!(matches!(outcome, Outcome::Failed(_)), "{outcome:?}");
        }
        queue::finish(
            &pool,
            fence,
            if outcome == Outcome::Succeeded {
                RunStatus::Succeeded
            } else {
                RunStatus::Failed
            },
            None,
        )
        .await
        .unwrap();
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn load_input_inside_loop_exposes_first_batch_without_running_target(pool: PgPool) {
    use wormation_app::runs::{self, Side, Start};
    use wormation_nodes::{BuiltinOptions, Registry};

    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let tenant = DEFAULT_TENANT_ID;
    let graph = FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", Value::Null),
            node(
                "outer",
                "core.loop",
                json!({"batchSize":2,"execution":"parallel","concurrency":3}),
            ),
            node("inner", "core.loop", json!({"batchSize":1})),
            node("first", "core.noop", Value::Null),
            node("target", "core.aggregate", Value::Null),
            node("after", "core.noop", Value::Null),
        ],
        edges: vec![
            Edge::new("start", "outer"),
            Edge::new("outer", "inner").ports("body", "main"),
            Edge::new("inner", "first").ports("body", "main"),
            Edge::new("first", "target"),
            Edge::new("target", "after"),
        ],
    };
    let saved = start(&pool, graph.clone(), json!({})).await;
    queue::finish(&pool, saved.claim(), RunStatus::Succeeded, None)
        .await
        .unwrap();
    let input = json!([{"sku":"A"},{"sku":"B"},{"sku":"C"}]);
    for (target, expected) in [("inner", 2), ("first", 1), ("target", 1)] {
        let request = Start {
            flow: saved.flow_id,
            draft: Some(&graph),
            trace_detail: false,
            trigger_node: Some("start"),
            target_node: Some(target),
            stop_before_target: true,
            pinned_input: false,
            reuse_run: None,
            historical: None,
            breakpoint_nodes: &[],
            settings: None,
            input: &input,
        };
        let id = runs::start(&pool, &registry, tenant, Start { ..request })
            .await
            .unwrap();
        let run = claim(&pool, "preview").await;
        assert_eq!(run.id, id);
        let fence = run.claim();
        assert_eq!(execute(&pool, run).await, Outcome::Succeeded);
        queue::finish(&pool, fence, RunStatus::Succeeded, None)
            .await
            .unwrap();
        let page = runs::node_data(
            &pool,
            &registry,
            tenant,
            runs::Page {
                run: id,
                node: target,
                side: Side::Input,
                source: "",
                port: "",
                offset: 0,
                limit: 10,
                max_item_bytes: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(page.items, json!(&input.as_array().unwrap()[..expected]));
        assert!(page.node_state.is_none());
        assert!(!states(&pool, id).await.contains_key("after"));
        let children: i64 =
            sqlx::query_scalar("SELECT count(*) FROM runs WHERE tenant_id=$1 AND parent_run_id=$2")
                .bind(tenant)
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(children, 0);
        if target == "target" {
            let test = runs::start(
                &pool,
                &registry,
                tenant,
                Start {
                    stop_before_target: false,
                    reuse_run: Some(id),
                    ..request
                },
            )
            .await
            .unwrap();
            let run = claim(&pool, "test").await;
            assert_eq!(run.id, test);
            assert_eq!(execute(&pool, run).await, Outcome::Succeeded);
            assert_eq!(
                queue::port_items(&pool, tenant, test, target, "main")
                    .await
                    .unwrap(),
                vec![json!({"items":[{"sku":"A"}]})]
            );
            assert!(!states(&pool, test).await.contains_key("after"));
        }
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn inline_failure_in_first_parallel_child_stops_or_delays_next_wave(pool: PgPool) {
    for policy in ["stop", "continue"] {
        let mut body = Edge::new("loop", "number");
        body.from_port = "body".into();
        let graph = FlowDefinition {
            nodes: vec![
                node("start", "trigger.start", Value::Null),
                node(
                    "loop",
                    "core.loop",
                    json!({"execution":"parallel","concurrency":2,
                    "pauseMs":60000, "batchFailure":policy, "output":"summary"}),
                ),
                node(
                    "number",
                    "core.set",
                    json!({"assignments":[
                        {"name":"id","type":"number","value":"{{ $json.id }}"}
                    ]}),
                ),
            ],
            edges: vec![Edge::new("start", "loop"), body],
        };
        let parent = start(&pool, graph, json!([{"id":"bad"},{"id":2},{"id":3}])).await;
        let id = parent.id;
        assert_eq!(execute(&pool, parent).await, Outcome::Suspended);
        for _ in 0..2 {
            finish_child(&pool, claim(&pool, "wave").await).await;
        }
        let resumed = claim(&pool, "parent").await;
        let fence = resumed.claim();
        let outcome = execute(&pool, resumed).await;
        if policy == "stop" {
            assert!(
                matches!(outcome,Outcome::Failed(ref e) if e.contains("Batch 1 failed: node `number` failed"))
            );
            queue::finish(&pool, fence, RunStatus::Failed, None)
                .await
                .unwrap();
        } else {
            assert_eq!(outcome, Outcome::Suspended);
            assert!(queue::claim_next(&pool, "early").await.unwrap().is_none());
            wormation_db::runs::request_cancel(&pool, DEFAULT_TENANT_ID, id)
                .await
                .unwrap();
            let cancelled: i64 = sqlx::query_scalar("SELECT count(*) FROM runs WHERE tenant_id=$1 AND parent_run_id=$2 AND status='cancelled'")
                .bind(DEFAULT_TENANT_ID).bind(id).fetch_one(&pool).await.unwrap();
            assert_eq!(cancelled, 1);
        }
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn inline_nested_waves_remain_ordered_and_resume_after_barrier(pool: PgPool) {
    let mut outer = Edge::new("outer", "inner");
    outer.from_port = "body".into();
    let mut inner = Edge::new("inner", "pack");
    inner.from_port = "body".into();
    let graph = FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", Value::Null),
            node(
                "outer",
                "core.loop",
                json!({"batchSize":2,"execution":"parallel","concurrency":2}),
            ),
            node("inner", "core.loop", json!({"batchSize":1})),
            node("pack", "core.aggregate", Value::Null),
            node("done", "core.noop", Value::Null),
        ],
        edges: vec![
            Edge::new("start", "outer"),
            outer,
            inner,
            Edge::new("outer", "done"),
        ],
    };
    let parent = start(
        &pool,
        graph,
        json!([{"id":1},{"id":2},{"id":3},{"id":4},{"id":5}]),
    )
    .await;
    let root = parent.id;
    assert_eq!(execute(&pool, parent).await, Outcome::Suspended);
    let first = claim(&pool, "a").await;
    let second = claim(&pool, "b").await;
    assert!(queue::claim_next(&pool, "extra").await.unwrap().is_none());
    for iteration in [second, first] {
        let id = iteration.id;
        assert_eq!(execute(&pool, iteration).await, Outcome::Suspended);
        for i in 0..2 {
            finish_child(&pool, claim(&pool, "inner").await).await;
            let resumed = claim(&pool, "inner").await;
            assert_eq!(resumed.id, id);
            if i == 0 {
                assert_eq!(execute(&pool, resumed).await, Outcome::Suspended);
            } else {
                finish_child(&pool, resumed).await;
            }
        }
    }
    let resumed = claim(&pool, "c").await;
    assert_eq!(resumed.id, root);
    assert_eq!(execute(&pool, resumed).await, Outcome::Suspended);
    assert_eq!(
        execute(&pool, claim(&pool, "c").await).await,
        Outcome::Suspended
    );
    finish_child(&pool, claim(&pool, "c").await).await;
    finish_child(&pool, claim(&pool, "c").await).await;
    assert_eq!(
        execute(&pool, claim(&pool, "c").await).await,
        Outcome::Succeeded
    );
    assert_eq!(
        queue::port_items(&pool, DEFAULT_TENANT_ID, root, "done", "main")
            .await
            .unwrap(),
        (1..=5)
            .map(|id| json!({"items":[{"id":id}]}))
            .collect::<Vec<_>>()
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn stops_dispatch_when_collected_batches_exceed_the_parent_budget(pool: PgPool) {
    use super::{BuiltinOptions, LIMITS, Limits, Registry, run_once};

    let child = save_subflow_test(
        &pool,
        &FlowDefinition {
            nodes: vec![
                node("accept", "trigger.subflow", Value::Null),
                node(
                    "expand",
                    "core.set",
                    json!({"assignments": [
                        {"name":"body", "type":"string", "value":"x".repeat(80)}
                    ]}),
                ),
            ],
            edges: vec![Edge::new("accept", "expand")],
        },
    )
    .await;
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let limits = Limits {
        max_node_output_bytes: 300,
        ..LIMITS
    };
    let mut parent = start(
        &pool,
        parent_flow(child, "stop", true),
        json!([{}, {}, {}, {}, {}]),
    )
    .await;
    for _ in 0..2 {
        assert_eq!(
            run_once(&pool, &registry, limits.clone(), parent).await,
            Outcome::Suspended
        );
        finish_child(&pool, claim(&pool, "worker").await).await;
        parent = claim(&pool, "worker").await;
    }
    let outcome = run_once(&pool, &registry, limits, parent).await;
    let Outcome::Failed(error) = outcome else {
        panic!("expected output budget failure")
    };
    assert!(error.contains("sub-flow outputs exceed the node byte limit"));
    assert!(queue::claim_next(&pool, "worker").await.unwrap().is_none());
}

async fn release_wait(pool: &PgPool, id: Uuid) {
    sqlx::query(
        "UPDATE runs SET run_after = now() WHERE tenant_id = $1 AND id = $2 AND status = 'waiting'",
    )
    .bind(DEFAULT_TENANT_ID)
    .bind(id)
    .execute(pool)
    .await
    .unwrap();
}

pub(super) async fn abandon_parent(pool: &PgPool, claim: queue::Claim, budget: i32) {
    sqlx::query("UPDATE runs SET heartbeat_at = now() - interval '2 minutes' WHERE tenant_id = $1 AND id = $2")
        .bind(DEFAULT_TENANT_ID)
        .bind(claim.id)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(queue::requeue_stale(pool, 60, budget).await.unwrap(), 1);
    assert!(queue::node_started(pool, claim, "batches").await.is_err());
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn reclaimed_batch_run_reuses_committed_children_and_keeps_input_order(pool: PgPool) {
    queue::set_tenant_concurrency(&pool, DEFAULT_TENANT_ID, Some(1))
        .await
        .unwrap();
    let child_definition = FlowDefinition {
        nodes: vec![
            node("accept", "trigger.subflow", Value::Null),
            node("pace", "core.wait", json!({"amount": 60})),
        ],
        edges: vec![Edge::new("accept", "pace")],
    };
    let child_flow = save_subflow_test(&pool, &child_definition).await;
    let mut definition = parent_flow(child_flow, "stop", true);
    definition.edges.clear();
    // The second batch spans two saved predecessor ports.
    for source in ["left", "right"] {
        definition.nodes.push(node(
            source,
            "core.splitOut",
            json!({"field": source, "outputField": "id"}),
        ));
        definition.edges.push(Edge::new("start", source));
        definition.edges.push(Edge::new(source, "batches"));
    }
    let first = start(
        &pool,
        definition,
        json!({"left": [1, 2, 3], "right": [4, 5]}),
    )
    .await;
    let parent = first.id;
    assert_eq!(execute(&pool, first).await, Outcome::Suspended);
    let mut children = Vec::new();

    for ids in [vec![1, 2], vec![3, 4], vec![5]] {
        let child = claim(&pool, "replacement").await;
        assert_eq!(child.flow_id, child_flow);
        assert_eq!(
            child.definition.0, child_definition,
            "child version changed"
        );
        let expected: Vec<_> = ids.iter().map(|id| json!({"id": id})).collect();
        assert_eq!(child.input.0, json!(expected));
        children.push(child.id);
        let id = child.id;
        assert_eq!(execute(&pool, child).await, Outcome::Suspended);
        assert!(
            queue::claim_next(&pool, "replacement")
                .await
                .unwrap()
                .is_none()
        );
        if children.len() == 1 {
            let unrelated = start(
                &pool,
                FlowDefinition {
                    nodes: vec![node("start", "trigger.start", Value::Null)],
                    edges: vec![],
                },
                json!({"unrelated": true}),
            )
            .await;
            assert_ne!(unrelated.id, parent);
            let unrelated_claim = unrelated.claim();
            assert_eq!(execute(&pool, unrelated).await, Outcome::Succeeded);
            queue::finish(&pool, unrelated_claim, RunStatus::Succeeded, None)
                .await
                .unwrap();
            // Change the saved draft while the original batch is waiting.
            flows::save(
                &pool,
                DEFAULT_TENANT_ID,
                flows::Save {
                    id: Some(child_flow),
                    name: "Changed after batch one",
                    definition: &FlowDefinition {
                        nodes: vec![node("accept", "trigger.subflow", Value::Null)],
                        edges: vec![],
                    },
                    enabled: true,
                    settings: None,
                    credentials: &[],
                    registrations: &[],
                },
            )
            .await
            .unwrap()
            .unwrap();
        }
        release_wait(&pool, id).await;
        let resumed = claim(&pool, "replacement").await;
        assert_eq!(resumed.id, id);
        finish_child(&pool, resumed).await;

        if children.len() == 1 {
            assert!(
                wormation_db::runs::delete(&pool, DEFAULT_TENANT_ID, id)
                    .await
                    .unwrap()
            );
            // Even after the first child's snapshot expires and v2 goes live,
            // later batches still need v1.
            let preview = super::publish_second_revision(&pool, child_flow).await;
            assert_eq!(preview.pinned_versions, [1]);
            assert!(preview.review.versions.is_empty());
            assert_eq!(
                wormation_db::retention::prune_revisions(&pool)
                    .await
                    .unwrap(),
                Some(0)
            );
            let abandoned = claim(&pool, "lost-worker").await;
            assert_eq!(abandoned.id, parent);
            let stale = abandoned.claim();
            assert_eq!(
                queue::node_started(&pool, stale, "batches").await.unwrap(),
                1
            );
            // Drop this claim after the first child commits, before batch two
            // is published. Exercise the same stale-heartbeat recovery as a killed worker.
            abandon_parent(&pool, stale, 2).await;
        }
        let caller = claim(&pool, "replacement").await;
        assert_eq!(caller.id, parent);
        let token = caller.claim();
        let result = execute(&pool, caller).await;
        assert_eq!(
            result,
            if children.len() == 3 {
                Outcome::Succeeded
            } else {
                Outcome::Suspended
            },
        );
        if children.len() == 3 {
            // Losing the worker after writing the summary but before settling
            // the run must also leave the completed batch node intact.
            abandon_parent(&pool, token, 3).await;
            let recovered = claim(&pool, "replacement").await;
            assert_eq!(recovered.id, parent);
            assert_eq!(execute(&pool, recovered).await, Outcome::Succeeded);
        }
    }

    let committed: Vec<(i32, Uuid, RunStatus)> = sqlx::query_as(
        "SELECT ordinal, child_run_id, status FROM subflow_calls
         WHERE tenant_id = $1 AND parent_run_id = $2 AND node_id = 'batches' ORDER BY ordinal",
    )
    .bind(DEFAULT_TENANT_ID)
    .bind(parent)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        committed,
        children
            .into_iter()
            .zip(1..)
            .map(|(id, ordinal)| (ordinal, id, RunStatus::Succeeded))
            .collect::<Vec<_>>(),
    );
    assert_eq!(states(&pool, parent).await["batches"].attempts, 1);
    assert_eq!(
        queue::port_items(&pool, DEFAULT_TENANT_ID, parent, "batches", "main")
            .await
            .unwrap(),
        [
            json!({"items": 5, "batches": 3, "succeeded": 3, "failed": 0,
                "results": [{"id": 1}, {"id": 2}, {"id": 3}, {"id": 4}, {"id": 5}]
            })
        ],
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn failed_batches_follow_policy_without_collecting_outputs(pool: PgPool) {
    let child = save_subflow_test(
        &pool,
        &FlowDefinition {
            nodes: vec![
                node("accept", "trigger.subflow", Value::Null),
                node(
                    "write",
                    "core.set",
                    json!({"assignments": [
                        {"name":"id", "type":"number", "value":"{{ $json.id }}"}
                    ]}),
                ),
            ],
            edges: vec![Edge::new("accept", "write")],
        },
    )
    .await;
    for policy in ["stop", "continue"] {
        let caller = start(
            &pool,
            parent_flow(child, policy, false),
            json!([{"id": "bad"}, {"id": 2}, {"id": 3}]),
        )
        .await;
        let id = caller.id;
        assert_eq!(execute(&pool, caller).await, Outcome::Suspended);
        finish_child(&pool, claim(&pool, "worker").await).await;
        let resumed = claim(&pool, "worker").await;
        let parent_claim = resumed.claim();
        let outcome = execute(&pool, resumed).await;
        if policy == "stop" {
            let Outcome::Failed(error) = outcome else {
                panic!("expected stopped batch")
            };
            assert!(
                error.contains("batch 1") && error.contains("failed"),
                "{error}"
            );
            assert!(queue::claim_next(&pool, "worker").await.unwrap().is_none());
            queue::finish(&pool, parent_claim, RunStatus::Failed, Some(&error))
                .await
                .unwrap();
        } else {
            assert_eq!(outcome, Outcome::Suspended);
            finish_child(&pool, claim(&pool, "worker").await).await;
            assert_eq!(
                execute(&pool, claim(&pool, "worker").await).await,
                Outcome::Succeeded
            );
            assert_eq!(states(&pool, id).await["batches"].error_count, 1);
            assert_eq!(
                queue::port_items(&pool, DEFAULT_TENANT_ID, id, "batches", "main")
                    .await
                    .unwrap(),
                [json!({"items": 3, "batches": 2, "succeeded": 1, "failed": 1})],
            );
            let recorded: Vec<(bool, i32)> = sqlx::query_as(
                "SELECT wait, output_bytes FROM subflow_calls WHERE tenant_id = $1 AND parent_run_id = $2 ORDER BY ordinal",
            ).bind(DEFAULT_TENANT_ID).bind(id).fetch_all(&pool).await.unwrap();
            assert_eq!(recorded, [(false, 0), (false, 0)]);
        }
    }
}
