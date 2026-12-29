use super::*;

/// Shape of https://models.dev/models.json?type=decision on 2026-12-29.
const MODELS: &str = include_str!("fixtures/models-dev.json");

/// Connections opened before the cutover cannot access versioned flows.
async fn versioned(pool: &PgPool) -> PgPool {
    sqlx::query("SELECT activate_node_behavior_versions()")
        .execute(pool)
        .await
        .unwrap();
    wormation_db::pool_options(5)
        .connect_with(pool.connect_options().as_ref().clone())
        .await
        .unwrap()
}

fn inspect(value: &str) -> Value {
    json!({
        "keepOnlySet": true,
        "assignments": [
            {"name": "origin", "type": "auto", "value": "{{ $('start').linked().id }}"},
            {"name": "value", "type": "auto", "value": value},
        ]
    })
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn keyed_http_response_becomes_one_item_per_entry(pool: PgPool) {
    let pool = versioned(&pool).await;
    let router = axum::Router::new().route(
        "/models.json",
        axum::routing::get(|| async { ([("content-type", "application/json")], MODELS) }),
    );
    let (address, server) = listen_fixture(router).await;
    let mut definition = FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", Value::Null),
            node(
                "http",
                "core.http",
                json!({"url": format!("http://{address}/models.json")}),
            ),
            node("split", "core.splitOut", json!({"mode": "object"})),
            node("inspect", "core.set", inspect("{{ $json.key }}")),
        ],
        edges: vec![
            Edge::new("start", "http"),
            Edge::new("http", "split"),
            Edge::new("split", "inspect"),
        ],
    };
    definition.nodes[1].behavior_version = Some(2);
    definition.nodes[2].behavior_version = Some(2);
    definition
        .validate(&Registry::with_builtins(&BuiltinOptions::default()))
        .unwrap();
    let models: serde_json::Map<String, Value> = serde_json::from_str(MODELS).unwrap();
    for parallel_nodes in [false, true] {
        let settings = wormation_db::retention::FlowSettings {
            parallel_nodes,
            ..Default::default()
        };
        let run =
            start_with_settings(&pool, definition.clone(), json!({"id": 7}), Some(&settings)).await;
        let id = run.id;
        assert_eq!(execute_parallel(&pool, run).await, Outcome::Succeeded);
        let items = queue::port_items(&pool, DEFAULT_TENANT_ID, id, "split", MAIN)
            .await
            .unwrap();
        assert_eq!(items.len(), models.len());
        for (item, (key, model)) in items.iter().zip(&models) {
            let mut expected = model.clone();
            expected["key"] = json!(key);
            assert_eq!(item, &expected);
        }
        let origins = queue::port_items(&pool, DEFAULT_TENANT_ID, id, "inspect", MAIN)
            .await
            .unwrap();
        let expected: Vec<_> = models
            .keys()
            .map(|key| json!({"origin": 7, "value": key}))
            .collect();
        assert_eq!(origins, expected);
    }
    server.abort();
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn split_failures_reach_the_error_output_and_keep_later_origins(pool: PgPool) {
    let pool = versioned(&pool).await;
    let mut split = node(
        "split",
        "core.splitOut",
        json!({"mode": "object", "field": "data.models"}),
    );
    split.behavior_version = Some(2);
    split.settings.on_error = OnError::ErrorOutput;
    let definition = FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", Value::Null),
            split,
            node("inspect", "core.set", inspect("{{ $json.key }}")),
        ],
        edges: vec![Edge::new("start", "split"), Edge::new("split", "inspect")],
    };
    let input = json!([
        {"id": 1, "data": {"models": {"a": {"n": 1}, "b": {"key": "taken"}}}},
        {"id": 2, "data": {"models": []}},
        {"id": 3, "data": {"models": {"c.d": {"n": 3}}}},
    ]);
    let run = start_with_settings(&pool, definition, input, None).await;
    let id = run.id;
    assert_eq!(execute_parallel(&pool, run).await, Outcome::Succeeded);
    let failed = queue::port_items(
        &pool,
        DEFAULT_TENANT_ID,
        id,
        "split",
        wormation_engine::ERROR_PORT,
    )
    .await
    .unwrap();
    assert_eq!(failed.len(), 2, "{failed:?}");
    let items = queue::port_items(&pool, DEFAULT_TENANT_ID, id, "inspect", MAIN)
        .await
        .unwrap();
    assert_eq!(items, [json!({"origin": 3, "value": "c.d"})]);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn object_split_smoke_flow_emits_both_models(pool: PgPool) {
    let pool = versioned(&pool).await;
    let bundle = wormation_app::bundles::decode(include_str!(
        "../../../../../examples/node-smoke-tests/77-split-object-entries.json"
    ))
    .unwrap();
    let definition = bundle.flows[0].definition.clone();
    let run = start_with_settings(&pool, definition, json!({}), None).await;
    let id = run.id;
    assert_eq!(execute_parallel(&pool, run).await, Outcome::Succeeded);
    assert_eq!(
        queue::port_items(&pool, DEFAULT_TENANT_ID, id, "split", MAIN)
            .await
            .unwrap(),
        [
            json!({"key": "levanto/sage-v1.4", "name": "Sage 1.4"}),
            json!({"key": "liquid/d1", "name": "Liquid d1"}),
        ]
    );
}
