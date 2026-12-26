use super::*;
use wormation_app::runs::{self, Page, Side};
use wormation_triggers::{self as triggers, event, sample};

fn graph(kind: &str, config: Value) -> FlowDefinition {
    FlowDefinition {
        nodes: vec![
            node("event", kind, config),
            node("consumer", "core.noop", json!({})),
        ],
        edges: vec![Edge::new("event", "consumer")],
    }
}

#[test]
fn malformed_output_fails_before_it_can_reach_another_node() {
    let bad = PortItems::from([("orders".into(), vec![json!({"id":1}), json!([2, 3])])]);
    assert_eq!(
        serialize(bad, 1024).unwrap_err(),
        "output port `orders` item 1 must be a JSON object"
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn trigger_and_http_upgrades_wait_for_the_entire_worker_fleet(pool: PgPool) {
    use wormation_app::flows::{gate_catalog, require_capabilities};
    use wormation_db::workers;
    let mut registry = Registry::with_builtins(&BuiltinOptions::default());
    wormation_integrations::register(
        &mut registry,
        pool.clone(),
        Default::default(),
        &Default::default(),
    );
    let current = Uuid::new_v4();
    let old = Uuid::new_v4();
    for instance in [current, old] {
        workers::heartbeat(&pool, instance, "test", "1", None, "", None)
            .await
            .unwrap();
    }
    let mut capabilities = registry.capabilities();
    capabilities.push("core.code@2".into());
    workers::report_capabilities(&pool, current, &capabilities)
        .await
        .unwrap();
    for expected in [1, 2] {
        let mut catalog = registry.versioned_descriptors();
        gate_catalog(&pool, &mut catalog).await.unwrap();
        assert!(catalog.iter().any(
            |(descriptor, version, default)| descriptor.kind == "core.log"
                && *default
                && *version == Some(expected + 1)
        ));
        assert_eq!(
            wormation_app::flows::supports_current(&pool, "core.code")
                .await
                .unwrap(),
            expected == 2
        );
        for kind in triggers::input::VERSIONED.into_iter().chain([
            "core.http",
            "core.set",
            wormation_engine::APPROVAL_KIND,
        ]) {
            let versions: Vec<_> = catalog
                .iter()
                .filter(|(d, _, default)| d.kind == kind && *default)
                .map(|(_, version, _)| *version)
                .collect();
            assert_eq!(versions, [Some(expected)], "{kind}");
            let mut flow = graph(triggers::MANUAL, json!({}));
            if matches!(
                kind,
                "core.http" | "core.set" | wormation_engine::APPROVAL_KIND
            ) {
                flow.nodes[1] = node("consumer", kind, json!({"url":"https://example.test"}));
                flow.nodes[1].behavior_version = Some(2);
            } else {
                flow.nodes[0] = node("event", kind, trigger_config(kind));
                flow.nodes[0].behavior_version = Some(2);
            }
            assert_eq!(
                require_capabilities(&pool, &flow).await.is_ok(),
                expected == 2
            );
        }
        workers::stop(&pool, old).await.unwrap();
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn webhook_bundle_maps_and_collects_orders(pool: PgPool) {
    use wormation_app::bundles;
    let pool = super::mapping::versioned_pool(pool).await;
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    registry.enable_versioned_writes();
    let bundle = bundles::decode(include_str!(
        "../../../../../examples/node-smoke-tests/fixtures/11-webhook-array-v2.json"
    ))
    .unwrap();
    bundles::prepare_draft_import(bundle.flows.clone(), None, &[], &registry).unwrap();
    let flow = bundle.flows.into_iter().next().unwrap();
    let run = start(&pool, flow.definition, json!({"body":[{"id":7},{"id":9}]})).await;
    let id = run.id;
    assert_eq!(execute(&pool, run).await, Outcome::Succeeded);
    assert_eq!(
        queue::port_items(&pool, DEFAULT_TENANT_ID, id, "collect", MAIN)
            .await
            .unwrap(),
        [json!({"items":[{"order":7,"index":0},{"order":9,"index":1}]})]
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn every_trigger_processes_ten_distinct_input_items(pool: PgPool) {
    let pool = super::mapping::versioned_pool(pool).await;
    let mut registry = Registry::with_builtins(&BuiltinOptions::default());
    wormation_integrations::register(
        &mut registry,
        pool.clone(),
        Default::default(),
        &Default::default(),
    );
    for (descriptor, version, _) in registry
        .versioned_descriptors()
        .into_iter()
        .filter(|(d, _, _)| d.trigger)
    {
        let kind = descriptor.kind.as_ref();
        let mut flow = graph(kind, trigger_config(kind));
        flow.nodes[0].behavior_version = version;
        flow.nodes[1] = node(
            "consumer",
            "core.set",
            json!({
                "keepOnlySet":true, "assignments":[
                    {"name":"id","value":"{{ $json.id }}"},
                    {"name":"index","value":"{{ $itemIndex }}"},
                    {"name":"count","value":"{{ $input.length }}"}
                ]
            }),
        );
        let input = Value::Array((0..10).map(|i| json!({"id":i+1})).collect());
        let run = start(&pool, flow, input).await;
        let id = run.id;
        assert_eq!(
            run_once(&pool, &registry, LIMITS, run).await,
            Outcome::Succeeded,
            "{kind}"
        );
        let items = queue::port_items(&pool, DEFAULT_TENANT_ID, id, "consumer", MAIN)
            .await
            .unwrap();
        let expected: Vec<_> = (0..10)
            .map(|i| json!({"id":i+1,"index":i,"count":10}))
            .collect();
        assert_eq!(items, expected, "{kind} {version:?}");
    }
}

fn trigger_config(kind: &str) -> Value {
    match kind {
        triggers::WEBHOOK => json!({"path":"orders"}),
        triggers::CRON => json!({"timezone":"Europe/Berlin"}),
        triggers::github::KIND => {
            json!({"path":"issues","repositories":"example/project","actions":"opened"})
        }
        event::RSS => json!({"url":"https://example.org/news"}),
        event::FILE => json!({"directory":"incoming"}),
        event::IMAP => json!({"credential":Uuid::new_v4(),"mailbox":"INBOX"}),
        event::KAFKA | event::MQTT => json!({"credential":Uuid::new_v4(),"topic":"events"}),
        event::SSE => json!({"url":"https://example.org/events"}),
        event::RABBITMQ => json!({"credential":Uuid::new_v4(),"queue":"events"}),
        triggers::MANUAL | triggers::CONVERSATION | triggers::ERROR | triggers::subflow::KIND => {
            json!({})
        }
        _ => panic!("missing trigger input fixture for {kind}"),
    }
}

// Run these cases separately under /usr/bin/time -l to compare peak RSS.
async fn large_event(pool: PgPool, version: u32, raw: bool, header_bytes: usize) {
    let pool = super::mapping::versioned_pool(pool).await;
    let mut definition = graph(triggers::WEBHOOK, json!({"path":"large","useRawData":raw}));
    definition.nodes[0].behavior_version = Some(version);
    let orders: Vec<_> = (0..10_000).map(|id| json!({"id":id})).collect();
    let run = start(
        &pool,
        definition,
        json!({"body":orders, "headers":{"x":"x".repeat(header_bytes)}}),
    )
    .await;
    let id = run.id;
    let result = execute(&pool, run).await;
    let states = states(&pool, id).await;
    if version == 2 && !raw && header_bytes > 100 {
        assert!(
            matches!(result,Outcome::Failed(ref reason) if reason.contains("WORMATION_MAX_NODE_OUTPUT_BYTES"))
        );
        assert!(!states.contains_key("consumer"));
    } else {
        assert_eq!(result, Outcome::Succeeded);
        assert_eq!(
            states["consumer"].count(MAIN),
            if version == 1 { 1 } else { 10_000 }
        );
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn large_event_v1(pool: PgPool) {
    large_event(pool, 1, false, 8192).await;
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn large_event_raw(pool: PgPool) {
    large_event(pool, 2, true, 8192).await;
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn large_event_wrapped(pool: PgPool) {
    large_event(pool, 2, false, 32).await;
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn large_event_rejected(pool: PgPool) {
    large_event(pool, 2, false, 8192).await;
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn legacy_route_keeps_objects_with_body_fields_and_expansion_is_atomic(pool: PgPool) {
    let pool = super::mapping::versioned_pool(pool).await;
    let mut definition = graph(
        triggers::WEBHOOK,
        json!({"path":"orders","useRawData":true}),
    );
    definition.nodes[0].behavior_version = Some(2);
    let event =
        json!({"method":"POST","path":"orders","headers":{},"query":{},"body":[{"id":7},{"id":9}]});
    let tenant = DEFAULT_TENANT_ID;
    let flow = flows::save(
        &pool,
        tenant,
        flows::Save {
            id: None,
            name: "Legacy",
            definition: &definition,
            enabled: true,
            settings: None,
            credentials: &[],
            registrations: &triggers::registrations(&definition).unwrap(),
        },
    )
    .await
    .unwrap()
    .unwrap();
    let id = wormation_db::triggers::enqueue_legacy(&pool, tenant, flow.id, None, &event)
        .await
        .unwrap()
        .unwrap();
    let run = queue::claim_next(&pool, "test-worker")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(run.id, id);
    assert!(run.legacy_webhook_input);
    assert_eq!(execute(&pool, run).await, Outcome::Succeeded);
    assert_eq!(
        queue::port_items(&pool, tenant, id, "consumer", MAIN)
            .await
            .unwrap(),
        [event]
    );

    definition.nodes[0].config = json!({"path":"expanded"});
    let run = start(
        &pool,
        definition,
        json!({"headers":{"x":"a".repeat(256)},"body":[1,2,3,4]}),
    )
    .await;
    let id = run.id;
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let result = run_once(
        &pool,
        &registry,
        Limits {
            max_node_output_bytes: 512,
            ..LIMITS
        },
        run,
    )
    .await;
    assert!(
        matches!(result,Outcome::Failed(ref e) if e.contains("WORMATION_MAX_NODE_OUTPUT_BYTES")),
        "{result:?}"
    );
    assert!(!states(&pool, id).await.contains_key("consumer"));

    // Inspection also bounds expansion for a rejected event. The original
    // event and smaller pages remain independently accessible.
    let mut definition = graph(triggers::WEBHOOK, json!({"path":"big-page"}));
    definition.nodes[0].behavior_version = Some(2);
    let run = start(
        &pool,
        definition,
        json!({"headers":{"x":"b".repeat(64 * 1024)}, "body":vec![1; 500]}),
    )
    .await;
    let id = run.id;
    assert!(matches!(execute(&pool, run).await, Outcome::Failed(_)));
    let page = Page {
        run: id,
        node: "event",
        side: Side::Input,
        source: "",
        port: "",
        offset: 0,
        limit: 500,
        max_item_bytes: None,
    };
    let data = runs::node_data(&pool, &registry, tenant, Page { ..page })
        .await
        .unwrap();
    assert_eq!(data.total, 500);
    assert_eq!(data.items[499]["truncated"], true);
    drop(data);
    let last = runs::node_data(
        &pool,
        &registry,
        tenant,
        Page {
            offset: 499,
            limit: 1,
            ..page
        },
    )
    .await
    .unwrap();
    assert_eq!(last.items[0]["body"], 1);
    let event = runs::node_data(
        &pool,
        &registry,
        tenant,
        Page {
            port: "event",
            ..page
        },
    )
    .await
    .unwrap();
    assert_eq!(event.items[0]["body"].as_array().unwrap().len(), 500);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn every_trigger_delivers_its_event_to_the_next_node_and_debug_pages(pool: PgPool) {
    let mut registry = Registry::with_builtins(&BuiltinOptions::default());
    wormation_integrations::register(
        &mut registry,
        pool.clone(),
        Default::default(),
        &Default::default(),
    );
    let pool = super::mapping::versioned_pool(pool).await;
    let mut checked = BTreeSet::new();
    for (descriptor, version, _) in registry
        .versioned_descriptors()
        .into_iter()
        .filter(|(d, _, _)| d.trigger)
    {
        let kind = descriptor.kind.as_ref();
        let config = trigger_config(kind);
        let input = match kind {
            triggers::MANUAL | triggers::subflow::KIND => json!([{"id":1},{"id":2}]),
            _ => sample::example(kind, &config, chrono::Utc::now()).unwrap(),
        };
        sample::validate_example(kind, &config, &input).unwrap();
        let expected = if input.is_array() {
            input.clone()
        } else {
            json!([input])
        };
        assert_ne!(expected, json!([{}]), "{kind}");
        let mut flow = graph(kind, config);
        flow.nodes[0].behavior_version = version;
        let run = start(&pool, flow, input).await;
        let claim = run.claim();
        assert_eq!(
            run_once(&pool, &registry, LIMITS, run).await,
            Outcome::Succeeded,
            "{kind}"
        );
        queue::finish(&pool, claim, RunStatus::Succeeded, None)
            .await
            .unwrap();

        let page = |node, side| Page {
            run: claim.id,
            node,
            side,
            source: "",
            port: "",
            offset: 0,
            limit: 20,
            max_item_bytes: None,
        };
        for node in ["event", "consumer"] {
            for side in [Side::Input, Side::Output] {
                let data = runs::node_data(&pool, &registry, DEFAULT_TENANT_ID, page(node, side))
                    .await
                    .unwrap();
                assert_eq!(data.items, expected, "{kind} at {node}");
            }
        }
        if kind == triggers::MANUAL {
            let second = Page {
                offset: 1,
                limit: 1,
                ..page("event", Side::Input)
            };
            let data = runs::node_data(&pool, &registry, DEFAULT_TENANT_ID, second)
                .await
                .unwrap();
            assert_eq!(data.total, 2);
            assert_eq!(data.items, json!([{"id":2}]));
            let limited = Page {
                max_item_bytes: Some(1),
                ..page("event", Side::Input)
            };
            let data = runs::node_data(&pool, &registry, DEFAULT_TENANT_ID, limited)
                .await
                .unwrap();
            assert_eq!(data.items[0]["truncated"], true);
            assert!(
                runs::node_data(&pool, &registry, Uuid::new_v4(), page("event", Side::Input))
                    .await
                    .is_err()
            );
        }
        checked.insert(descriptor.kind);
    }
    assert_eq!(checked.len(), 14);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn http_array_rows_keep_the_request_origin_across_parallel_batches(pool: PgPool) {
    use axum::{Json, Router, extract::Path, routing::get};
    let pool = super::mapping::versioned_pool(pool).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/{{{{ $json.id }}}}",
        listener.local_addr().unwrap()
    );
    let app = Router::new().route(
        "/{id}",
        get(|Path(id): Path<usize>| async move {
            Json(
                (0..10)
                    .map(|row| json!({"value":id*10+row}))
                    .collect::<Vec<_>>(),
            )
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut http = node(
        "request",
        "core.http",
        json!({
            "url":url,"batching":"parallel","batchSize":3,"batchPauseMs":0
        }),
    );
    http.behavior_version = Some(2);
    let flow = FlowDefinition {
        nodes: vec![
            node("event", triggers::MANUAL, json!({})),
            http,
            node(
                "check",
                "core.set",
                json!({"keepOnlySet":true,"assignments":[
                    {"name":"id","value":"{{ $('event').linked().id }}"},
                    {"name":"value","value":"{{ $json.value }}"},
                    {"name":"index","value":"{{ $itemIndex }}"}
                ]}),
            ),
        ],
        edges: vec![Edge::new("event", "request"), Edge::new("request", "check")],
    };
    let input = Value::Array((0..10).map(|id| json!({"id":id})).collect());
    let run = start(&pool, flow, input).await;
    let id = run.id;
    assert_eq!(execute(&pool, run).await, Outcome::Succeeded);
    server.abort();
    let rows = queue::port_items(&pool, DEFAULT_TENANT_ID, id, "check", MAIN)
        .await
        .unwrap();
    let expected: Vec<_> = (0..100)
        .map(|i| json!({"id":i/10,"value":i,"index":i}))
        .collect();
    assert_eq!(rows, expected);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn ten_orders_reach_every_step_and_make_ten_individual_requests(pool: PgPool) {
    use axum::{Json, Router, extract::Path, routing::get};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let pool = super::mapping::versioned_pool(pool).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/{{{{ $json.id }}}}/{{{{ $json.index }}}}",
        listener.local_addr().unwrap()
    );
    let count = Arc::new(AtomicUsize::new(0));
    let calls = count.clone();
    let app = Router::new().route(
        "/{id}/{index}",
        get(move |Path((id, index)): Path<(usize, usize)>| {
            calls.fetch_add(1, Ordering::SeqCst);
            async move { Json(json!({"id":id,"index":index})) }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let orders: Vec<_> = (0..10)
        .map(|i| json!({"id":100+i,"body":[i,i],"headers":"customer"}))
        .collect();
    let expected: Vec<_> = (0..10).map(|i| json!({"id":100+i,"index":i})).collect();
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    for parallel_nodes in [false, true] {
        for raw in [false, true] {
            let mut web = node(
                "event",
                triggers::WEBHOOK,
                json!({"path":"orders","useRawData":raw}),
            );
            web.behavior_version = Some(2);
            let id = if raw {
                "{{ $json.id }}"
            } else {
                "{{ $json.body.id }}"
            };
            let definition = FlowDefinition {
                nodes: vec![
                    web,
                    node(
                        "map",
                        "core.set",
                        json!({"keepOnlySet":true,"assignments":[
                            {"name":"id","value":id},{"name":"index","value":"{{ $itemIndex }}"}
                        ]}),
                    ),
                    node(
                        "filter",
                        "core.filter",
                        json!({"conditions":{"conditions":[
                            {"left":"{{ $json.id }}","operator":"gte","right":"100"}
                        ]}}),
                    ),
                    node(
                        "send",
                        "core.http",
                        json!({"url":url,"responseFormat":"json"}),
                    ),
                    node("all", "core.aggregate", json!({})),
                    node("log", "core.log", json!({})),
                    node(
                        "check",
                        "core.set",
                        json!({"keepOnlySet":true,"assignments":[
                            {"name":"id","value": if raw {"{{ $('event').linked().id }}"} else {"{{ $('event').linked().body.id }}"}},
                            {"name":"index","value":"{{ $itemIndex }}"}
                        ]}),
                    ),
                ],
                edges: vec![
                    Edge::new("event", "map"),
                    Edge::new("map", "filter"),
                    Edge::new("filter", "send"),
                    Edge::new("filter", "all"),
                    Edge::new("send", "log"),
                    Edge::new("log", "check"),
                ],
            };
            let settings = wormation_db::retention::FlowSettings {
                parallel_nodes,
                ..Default::default()
            };
            let input = json!({"method":"POST","path":"orders","query":{"tag":["a","b"]},"headers":{},"body":orders});
            let run = start_with_settings(&pool, definition, input.clone(), Some(&settings)).await;
            let claim = run.claim();
            assert_eq!(execute_parallel(&pool, run).await, Outcome::Succeeded);
            assert_eq!(count.swap(0, Ordering::SeqCst), 10);
            queue::finish(&pool, claim, RunStatus::Succeeded, None)
                .await
                .unwrap();
            for name in ["event", "map", "filter", "send", "all", "check"] {
                let rows = queue::port_items(&pool, DEFAULT_TENANT_ID, claim.id, name, MAIN)
                    .await
                    .unwrap();
                match name {
                    "event" => {
                        assert_eq!(rows.len(), 10);
                        for (row, order) in rows.iter().zip(&orders) {
                            if raw {
                                assert_eq!(row, order);
                            } else {
                                assert_eq!(&row["body"], order);
                                assert_eq!(row["query"], input["query"]);
                            }
                        }
                    }
                    "send" => assert_eq!(
                        rows.into_iter()
                            .map(|mut row| row["body"].take())
                            .collect::<Vec<_>>(),
                        expected
                    ),
                    "all" => assert_eq!(rows, [json!({"items":expected})]),
                    _ => assert_eq!(rows, expected),
                }
            }
            let page = Page {
                run: claim.id,
                node: "event",
                side: Side::Input,
                source: "",
                port: "",
                offset: 8,
                limit: 2,
                max_item_bytes: None,
            };
            let data = runs::node_data(&pool, &registry, DEFAULT_TENANT_ID, Page { ..page })
                .await
                .unwrap();
            assert_eq!(data.total, 10);
            assert_eq!(
                data.items[1],
                if raw {
                    orders[9].clone()
                } else {
                    let mut event = input.clone();
                    event["body"] = orders[9].clone();
                    event
                }
            );
            let original = runs::node_data(
                &pool,
                &registry,
                DEFAULT_TENANT_ID,
                Page {
                    port: "event",
                    offset: 0,
                    ..page
                },
            )
            .await
            .unwrap();
            assert_eq!(original.total, 1);
            assert_eq!(original.items, json!([input]));
        }
    }
    server.abort();
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn middle_order_failure_respects_policy_and_retries_the_snapshot(pool: PgPool) {
    use axum::{Json, Router, extract::Path, http::StatusCode, routing::get};
    use std::sync::Mutex;
    let pool = super::mapping::versioned_pool(pool).await;
    let tenant = DEFAULT_TENANT_ID;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/{{{{ $json.id }}}}",
        listener.local_addr().unwrap()
    );
    let requests = Arc::new(Mutex::new(Vec::new()));
    let calls = requests.clone();
    let app = Router::new().route(
        "/{id}",
        get(move |Path(id): Path<usize>| {
            calls.lock().unwrap().push(id);
            async move {
                if id == 5 {
                    Err(StatusCode::BAD_GATEWAY)
                } else {
                    Ok(Json(json!({"id":id})))
                }
            }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let rows = (0..10).map(|id| json!({"id":id})).collect::<Vec<_>>();
    for policy in [OnError::Stop, OnError::Continue, OnError::ErrorOutput] {
        let mut flow = graph(
            triggers::WEBHOOK,
            json!({"path":"errors","useRawData":true}),
        );
        flow.nodes[0].behavior_version = Some(2);
        flow.nodes[1] = node(
            "consumer",
            "core.http",
            json!({"url":url,"responseFormat":"json"}),
        );
        flow.nodes[1].settings.on_error = policy;
        flow.nodes.push(node(
            "origin",
            "core.set",
            json!({"keepOnlySet":true, "assignments":[{"name":"id","value":"{{ $('event').linked().id }}"}]}),
        ));
        let port = if policy == OnError::ErrorOutput {
            ERROR_PORT
        } else {
            MAIN
        };
        flow.edges
            .push(Edge::new("consumer", "origin").ports(port, MAIN));
        let run = start(&pool, flow.clone(), json!({"body":rows})).await;
        let claim = run.claim();
        let flow_id = run.flow_id;
        let result = execute(&pool, run).await;
        let observed = std::mem::take(&mut *requests.lock().unwrap());
        if policy == OnError::Stop {
            assert!(matches!(result, Outcome::Failed(_)));
            assert_eq!(observed, (0..=5).collect::<Vec<_>>());
            queue::finish(&pool, claim, RunStatus::Failed, Some("middle order"))
                .await
                .unwrap();
            flow.nodes[0].config["useRawData"] = json!(false);
            flows::save(
                &pool,
                tenant,
                flows::Save {
                    id: Some(flow_id),
                    name: "changed",
                    definition: &flow,
                    enabled: true,
                    settings: None,
                    credentials: &[],
                    registrations: &[],
                },
            )
            .await
            .unwrap()
            .unwrap();
            for resume in [false, true] {
                let queue::RetryResult::Queued(id) =
                    queue::retry(&pool, tenant, claim.id, resume, false)
                        .await
                        .unwrap()
                else {
                    panic!("expected a retry")
                };
                let replay = queue::claim_next(&pool, "test-worker")
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(replay.id, id);
                assert_eq!(replay.definition.0.nodes[0].config["useRawData"], true);
                assert!(matches!(execute(&pool, replay).await, Outcome::Failed(_)));
                assert_eq!(
                    queue::port_items(&pool, tenant, id, "event", MAIN)
                        .await
                        .unwrap(),
                    rows
                );
                assert_eq!(std::mem::take(&mut *requests.lock().unwrap()), observed);
            }
        } else {
            assert_eq!(result, Outcome::Succeeded);
            assert_eq!(observed, (0..10).collect::<Vec<_>>());
            let results = queue::port_items(&pool, tenant, claim.id, "consumer", MAIN)
                .await
                .unwrap();
            assert_eq!(
                results[..9].iter().map(|r| &r["body"]).collect::<Vec<_>>(),
                rows.iter().filter(|r| r["id"] != 5).collect::<Vec<_>>()
            );
            let origins = queue::port_items(&pool, tenant, claim.id, "origin", MAIN)
                .await
                .unwrap();
            if policy == OnError::Continue {
                assert_eq!(results[9], rows[5]);
                let mut expected = rows.clone();
                let failed = expected.remove(5);
                expected.push(failed);
                assert_eq!(origins, expected);
            } else {
                assert_eq!(origins, [rows[5].clone()]);
                assert_eq!(results.len(), 9);
                let errors = queue::port_items(&pool, tenant, claim.id, "consumer", ERROR_PORT)
                    .await
                    .unwrap();
                assert_eq!(errors.len(), 1);
                assert_eq!(errors[0]["item"], rows[5]);
            }
        }
    }
    server.abort();
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn input_and_consumer_agree_on_boundary_cases(pool: PgPool) {
    let pool = super::mapping::versioned_pool(pool).await;
    let mut registry = Registry::with_builtins(&BuiltinOptions::default());
    wormation_integrations::register(
        &mut registry,
        pool.clone(),
        Default::default(),
        &Default::default(),
    );
    let web = triggers::WEBHOOK;
    let config = json!({"path":"orders","useRawData":true});
    let kafka = json!({"credential":Uuid::new_v4(),"topic":"events"});
    let event = json!({"body":[1,2],"headers":{}});
    let mixed = json!([{"id":1},null,2,[3]]);
    let wrapped = json!([{"id":1},{"value":null},{"value":2},{"value":[3]}]);
    for (kind, version, config, input, expected) in [
        (web, None, config.clone(), event.clone(), json!([event])),
        (web, Some(1), config.clone(), event.clone(), json!([event])),
        (
            web,
            Some(2),
            config.clone(),
            json!({"body":mixed}),
            wrapped.clone(),
        ),
        (
            web,
            Some(2),
            config.clone(),
            json!({"body":null}),
            json!([{}]),
        ),
        (
            web,
            Some(2),
            config.clone(),
            json!({"body":"text"}),
            json!([{"value":"text"}]),
        ),
        (web, Some(2), config, json!({"body":[]}), json!([])),
        (
            event::KAFKA,
            Some(2),
            kafka,
            json!({"payload":[1,2],"offset":5}),
            json!([{"payload":1,"offset":5},{"payload":2,"offset":5}]),
        ),
        (
            event::FILE,
            Some(2),
            json!({"directory":"incoming"}),
            mixed.clone(),
            wrapped.clone(),
        ),
        (triggers::MANUAL, None, json!({}), mixed, wrapped),
    ] {
        let mut flow = graph(kind, config);
        flow.nodes[0].behavior_version = version;
        let run = start(&pool, flow, input).await;
        let id = run.id;
        assert_eq!(
            run_once(&pool, &registry, LIMITS, run).await,
            Outcome::Succeeded
        );
        for (node, side) in [
            ("event", Side::Input),
            ("event", Side::Output),
            ("consumer", Side::Input),
            ("consumer", Side::Output),
        ] {
            let data = runs::node_data(
                &pool,
                &registry,
                DEFAULT_TENANT_ID,
                Page {
                    run: id,
                    node,
                    side,
                    source: "",
                    port: "",
                    offset: 0,
                    limit: 20,
                    max_item_bytes: None,
                },
            )
            .await
            .unwrap();
            assert_eq!(data.items, expected, "{kind} {version:?} {node}");
        }
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn schedule_snapshots_manual_and_published_ticks_and_respects_retention(pool: PgPool) {
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let tenant = DEFAULT_TENANT_ID;
    let definition = graph(triggers::CRON, json!({}));
    let settings = wormation_db::retention::FlowSettings {
        timezone: Some("Europe/Berlin".parse().unwrap()),
        data_policy: Some(wormation_db::retention::DataPolicy::OnError),
        ..Default::default()
    };
    let flow = flows::save(
        &pool,
        tenant,
        flows::Save {
            id: None,
            name: "Schedule",
            definition: &definition,
            enabled: true,
            settings: Some(&settings),
            credentials: &[],
            registrations: &triggers::registrations(&definition).unwrap(),
        },
    )
    .await
    .unwrap()
    .unwrap();
    for input in [json!({}), Value::Null, json!({"custom":42})] {
        let id = runs::start(
            &pool,
            &registry,
            tenant,
            runs::Start {
                flow: flow.id,
                draft: None,
                trace_detail: false,
                trigger_node: None,
                target_node: None,
                stop_before_target: false,
                pinned_input: false,
                reuse_run: None,
                historical: None,
                breakpoint_nodes: &[],
                settings: None,
                input: &input,
            },
        )
        .await
        .unwrap();
        let run = queue::claim_next(&pool, "worker").await.unwrap().unwrap();
        assert_eq!(run.id, id);
        let event = run.input.0.clone();
        if input == json!({}) || input.is_null() {
            assert_eq!(event["timezone"], "Europe/Berlin");
            assert_eq!(event["scheduledAt"], event["triggeredAt"]);
            let local =
                chrono::DateTime::parse_from_rfc3339(event["scheduledLocal"].as_str().unwrap())
                    .unwrap();
            assert_eq!(json!(local.to_utc()), event["scheduledAt"]);
        } else {
            assert_eq!(event, input);
        }
        let claim = run.claim();
        assert_eq!(
            run_once(&pool, &registry, LIMITS, run).await,
            Outcome::Succeeded
        );
        queue::finish(&pool, claim, RunStatus::Succeeded, None)
            .await
            .unwrap();
        let data = runs::node_data(
            &pool,
            &registry,
            tenant,
            Page {
                run: id,
                node: "consumer",
                side: Side::Output,
                source: "",
                port: "",
                offset: 0,
                limit: 1,
                max_item_bytes: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(data.items, json!([event]));
    }

    // Catch-up must use the offset of the missed occurrence, even if fired in another season.
    sqlx::query("UPDATE trigger_registrations SET next_fire_at = '2020-07-01 09:00:00+00' WHERE tenant_id = $1 AND flow_id = $2")
        .bind(tenant).bind(flow.id).execute(&pool).await.unwrap();
    assert_eq!(wormation_db::triggers::fire_due(&pool).await.unwrap(), 1);
    let run = queue::claim_next(&pool, "worker").await.unwrap().unwrap();
    let event = run.input.0.clone();
    assert_eq!(event["scheduledLocal"], "2020-07-01T11:00:00+02:00");
    assert_ne!(event["triggeredAt"], event["scheduledAt"]);
    let claim = run.claim();
    assert_eq!(
        run_once(&pool, &registry, LIMITS, run).await,
        Outcome::Succeeded
    );
    let page = |node| Page {
        run: claim.id,
        node,
        side: Side::Input,
        source: "",
        port: "",
        offset: 0,
        limit: 1,
        max_item_bytes: None,
    };
    let delivered = runs::node_data(&pool, &registry, tenant, page("consumer"))
        .await
        .unwrap();
    assert_eq!(delivered.items, json!([event]));
    queue::finish(&pool, claim, RunStatus::Succeeded, None)
        .await
        .unwrap();
    let discarded = runs::node_data(&pool, &registry, tenant, page("event"))
        .await
        .unwrap();
    assert!(discarded.data_discarded);
    assert_eq!(discarded.items, json!([]));
}
