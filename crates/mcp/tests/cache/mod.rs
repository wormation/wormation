use super::*;
use wormation_db::workers;

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn cache_authoring_and_clear_follow_live_capabilities(pool: PgPool) {
    sqlx::query("SELECT activate_node_behavior_versions()")
        .execute(&pool)
        .await
        .unwrap();
    let pool = wormation_db::pool_options(6)
        .connect_with(pool.connect_options().as_ref().clone())
        .await
        .unwrap();
    let owner = user(&pool, "default").await;
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    registry.enable_versioned_writes();
    let worker = Uuid::new_v4();
    workers::heartbeat(&pool, worker, "new", "test", None, "", None)
        .await
        .unwrap();
    workers::report_capabilities(&pool, worker, &registry.capabilities())
        .await
        .unwrap();
    let legacy = Uuid::new_v4();
    workers::heartbeat(&pool, legacy, "old", "test", None, "", None)
        .await
        .unwrap();
    workers::report_capabilities(&pool, legacy, &["core.http@2".into()])
        .await
        .unwrap();
    let router = wormation_mcp::router(
        pool.clone(),
        registry.clone(),
        RunEvents::start(pool.clone()),
        vec![],
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let (token, _) = api_tokens::issue(
        &pool,
        &owner,
        "writer",
        false,
        [Scope::FlowsRead, Scope::FlowsWrite].into(),
        None,
    )
    .await
    .unwrap();
    let client = ()
        .serve(StreamableHttpClientTransport::with_client(
            reqwest::Client::new(),
            StreamableHttpClientTransportConfig::with_uri(url).auth_header(token),
        ))
        .await
        .unwrap();
    let create = || {
        tool(
            "create_flow",
            json!({"name":"Public lookup","operations":[
                {"op":"add_node","type":"core.cache","id":"catalog","after":"start",
                 "config":{"inputs":["sku"],"ttlSeconds":3600,"resultField":"product"}},
                {"op":"add_node","type":"core.http","id":"lookup","config":{
                    "url":"https://catalog.example.org/product","responseFormat":"json",
                    "query":[{"name":"sku","value":"{{ $json.sku }}"}]}},
                {"op":"connect","from":"catalog","from_port":"body","to":"lookup"}
            ]}),
        )
    };
    assert!(
        client
            .call_tool(create())
            .await
            .tool_error()
            .contains("Upgrade")
    );
    workers::stop(&pool, legacy).await.unwrap();
    let description = client
        .call_tool(tool(
            "describe_node_type",
            json!({"type":"core.cache","behavior_version":1}),
        ))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(description["outputs"], json!(["main", "body"]));
    assert_eq!(description["configExample"]["mode"], "preserve");
    assert!(description["configExample"].get("confirmSkip").is_none());
    assert_eq!(description["bodyExample"]["edges"][0]["from_port"], "body");
    assert_eq!(description["lookupExample"]["behavior_version"], 2);
    assert!(
        client
            .call_tool(tool(
                "describe_node_type",
                json!({"type":"core.cache","behavior_version":1,
                    "config":{"inputs":[],"ttlSeconds":0}}),
            ))
            .await
            .failed()
    );
    let created = client.call_tool(create()).await.unwrap();
    let data = created
        .structured_content
        .as_ref()
        .expect("expected the new draft");
    let id: Uuid = data["id"].as_str().unwrap().parse().unwrap();
    let read = client
        .call_tool(tool("get_flow", json!({"id":id})))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(read["nodes"][1]["config"]["inputs"], json!(["sku"]));
    assert_eq!(read["edges"][1]["from_port"], "body");
    let draft = wormation_app::flows::get(&pool, owner.tenant_id, id)
        .await
        .unwrap();
    let published = wormation_app::flows::publish(&pool, &registry, &draft, Default::default())
        .await
        .unwrap();
    let clear = client
        .call_tool(tool(
            "clear_node_cache",
            json!({
                "flow_id":id,"node_id":"catalog","confirm":true,
                "expected_published_version":published.published_version
            }),
        ))
        .await
        .unwrap();
    assert_eq!(clear.structured_content, Some(json!({"deleted_entries":0})));
    let chain = client
        .call_tool(tool(
            "create_flow",
            json!({
                "name":"Cache a calculation",
                "operations":[
                    {"op":"add_node","type":"core.cache","id":"batch","after":"start",
                     "config":{"mode":"preserve","ttlSeconds":60}},
                    {"op":"add_node","type":"core.noop","id":"prepare"},
                    {"op":"add_node","type":"core.noop","id":"finish","after":"prepare"},
                    {"op":"connect","from":"batch","from_port":"body","to":"prepare"}
                ]
            }),
        ))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let chain = wormation_app::flows::get(
        &pool,
        owner.tenant_id,
        chain["id"].as_str().unwrap().parse().unwrap(),
    )
    .await
    .unwrap();
    let steps = chain.definition.cache_steps("batch").unwrap();
    assert_eq!(
        steps.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(),
        ["prepare", "finish"]
    );
    wormation_app::flows::publish(&pool, &registry, &chain, Default::default())
        .await
        .unwrap();
    for disabled in [true, false] {
        let operations = [json!({
            "op":"set_node_disabled","node":"finish","disabled":disabled
        })];
        let edit = client
            .call_tool(tool(
                "patch_flow",
                json!({"id":chain.id,"operations":operations}),
            ))
            .await
            .unwrap();
        assert!(edit.structured_content.is_some(), "{edit:?}");
        let draft = wormation_app::flows::get(&pool, owner.tenant_id, chain.id)
            .await
            .unwrap();
        assert_eq!(draft.definition.node("finish").unwrap().disabled, disabled);
        wormation_app::flows::publish(&pool, &registry, &draft, Default::default())
            .await
            .unwrap();
    }
    // Upgrading an enclosed step also leaves the frame ready to publish.
    use wormation_app::{builtin_upgrade, flows};
    let mut definition = chain.definition.0;
    let finish = definition
        .nodes
        .iter_mut()
        .find(|n| n.id == "finish")
        .unwrap();
    finish.kind = "core.set".into();
    finish.behavior_version = Some(1);
    finish.config = json!({"assignments":[{"name":"amount","value":"{{ $json.qty * 3 }}"}]});
    let legacy = flows::save_version(
        &pool,
        &registry,
        owner.tenant_id,
        flows::Save {
            id: None,
            name: "Upgrade Cache step",
            enabled: false,
            definition: &definition,
            settings: None,
            expected_updated_at: None,
        },
        Default::default(),
    )
    .await
    .unwrap();
    let request = || builtin_upgrade::Request {
        flow_id: legacy.id.to_string(),
        draft_version: legacy.draft_version,
        selection: vec![builtin_upgrade::Selection {
            node_id: "finish".into(),
            source: 1,
            target: 2,
        }],
    };
    let preview = builtin_upgrade::review(&pool, &registry, owner.tenant_id, request())
        .await
        .unwrap();
    builtin_upgrade::apply(
        &pool,
        &registry,
        owner.tenant_id,
        builtin_upgrade::Apply {
            request: request(),
            review: preview.review,
        },
        Default::default(),
    )
    .await
    .unwrap();
    let upgraded = flows::get(&pool, owner.tenant_id, legacy.id).await.unwrap();
    assert_eq!(
        upgraded.definition.node("finish").unwrap().behavior_version,
        Some(2)
    );
    flows::publish(&pool, &registry, &upgraded, Default::default())
        .await
        .unwrap();
    client.cancel().await.unwrap();
    server.abort();
}
