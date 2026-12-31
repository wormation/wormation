use wormation_db::{flows, workers};

use super::*;

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn node_updates_need_flow_read_scope_and_omit_configuration(pool: PgPool) {
    let operator = user(&pool, "default").await;
    let definition = serde_json::from_value(json!({"nodes":[
        {"id":"start","type":"trigger.start"},
        {"id":"http","type":"core.http","config":{"url":"https://shop.example/private?token=private"}},
    ], "edges":[{"from":"start","to":"http"}]}))
    .unwrap();
    flows::save(
        &pool,
        operator.tenant_id,
        flows::Save {
            id: None,
            name: "Import orders",
            definition: &definition,
            enabled: true,
            settings: None,
            credentials: &[],
            registrations: &[],
        },
    )
    .await
    .unwrap()
    .unwrap();
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    registry.enable_versioned_writes();
    let worker = Uuid::new_v4();
    workers::heartbeat(&pool, worker, "worker", "test", None, "", None)
        .await
        .unwrap();
    workers::report_capabilities(&pool, worker, &registry.capabilities())
        .await
        .unwrap();
    let router = wormation_mcp::router(
        pool.clone(),
        registry,
        RunEvents::start(pool.clone()),
        vec![],
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let connect = async |scopes| {
        let (token, _) = api_tokens::issue(&pool, &operator, "updates", false, scopes, None)
            .await
            .unwrap();
        ().serve(StreamableHttpClientTransport::with_client(
            reqwest::Client::new(),
            StreamableHttpClientTransportConfig::with_uri(url.clone()).auth_header(token),
        ))
        .await
        .unwrap()
    };
    let page = connect([Scope::FlowsRead].into())
        .await
        .call_tool(tool(
            "list_node_updates",
            json!({"state":"update_available","source":"built_in"}),
        ))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(page["counts"]["update_available"], 1);
    let node = &page["flows"][0]["nodes"][0];
    assert_eq!(node["id"], "http");
    assert_eq!(node["current_version"], "1");
    assert_eq!(node["available_version"], "2");
    assert_eq!(node["published"], true);
    assert!(!page.to_string().contains("private"));
    let reader = connect([Scope::FlowsRead].into()).await;
    let map = reader
        .call_tool(tool("get_data_flow_map", json!({})))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(map["flows"][0]["name"], "Import orders");
    assert_eq!(
        map["flows"][0]["contacts"][0]["system_name"],
        "https://shop.example"
    );
    assert!(!map.to_string().contains("private"));
    let detail = reader
        .call_tool(tool(
            "get_data_flow_map",
            json!({
                "flow_id":map["flows"][0]["id"]
            }),
        ))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(
        detail["flows"][0]["wires"][0],
        json!({
            "from":"start", "from_port":"main", "to":"http", "to_port":"main"
        })
    );
    assert!(!detail.to_string().contains("private"));
    let denied = reader
        .call_tool(tool(
            "get_data_flow_map",
            json!({"include_connections":true}),
        ))
        .await
        .tool_error();
    assert!(denied.to_string().contains("credentials:read"), "{denied}");
    let denied = connect([Scope::RunsRead].into())
        .await
        .call_tool(tool("get_data_flow_map", json!({})))
        .await
        .tool_error();
    assert!(denied.to_string().contains("flows:read"), "{denied}");
    let denied = connect([Scope::RunsRead].into())
        .await
        .call_tool(tool("list_node_updates", json!({})))
        .await
        .tool_error();
    assert!(denied.to_string().contains("flows:read"), "{denied}");
    server.abort();
}
