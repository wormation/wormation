use wormation_db::flows;

use super::*;

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn published_inventory_uses_both_read_scopes_and_omits_drafts(pool: PgPool) {
    let operator = user(&pool, "default").await;
    let save = async |name, enabled| {
        flows::save(&pool, operator.tenant_id, flows::Save {
            id: None, name,
            definition: &serde_json::from_value(json!({"nodes":[
                {"id":"start","type":"trigger.start"},
                {"id":"model","type":"ai.chat","config":{"model":"inventory-model","prompt":"fixture private prompt"}},
            ],"edges":[{"from":"start","to":"model"}]})).unwrap(),
            enabled, settings: None, credentials: &[], registrations: &[],
        }).await.unwrap().unwrap()
    };
    let first = save("First published workflow", true).await;
    let second = save("Second published workflow", true).await;
    save("Unpublished workflow", false).await;
    let router = wormation_mcp::router(
        pool.clone(),
        Registry::with_builtins(&BuiltinOptions::default()),
        RunEvents::start(pool.clone()),
        vec![],
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let connect = async |scopes| {
        let (token, _) =
            api_tokens::issue(&pool, &operator, "fleet-read-test", false, scopes, None)
                .await
                .unwrap();
        ().serve(StreamableHttpClientTransport::with_client(
            reqwest::Client::new(),
            StreamableHttpClientTransportConfig::with_uri(url.clone()).auth_header(token),
        ))
        .await
        .unwrap()
    };
    let reader = connect([Scope::FlowsRead, Scope::RunsRead].into()).await;
    let limited = connect([Scope::FlowsRead].into()).await;
    let denied = limited
        .call_tool(tool("list_published_fleet", json!({})))
        .await
        .tool_error();
    assert!(denied.to_string().contains("runs:read"), "{denied}");
    let denied = limited
        .call_tool(tool("list_flow_health", json!({})))
        .await
        .tool_error();
    assert!(denied.to_string().contains("runs:read"), "{denied}");
    let health = reader
        .call_tool(tool(
            "list_flow_health",
            json!({"search":"first","states":["healthy"]}),
        ))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(health["counts"]["healthy"], 2);
    assert_eq!(health["flows"][0]["name"], "First published workflow");
    assert!(!health.to_string().contains("private prompt"));
    let reply = reader
        .call_tool(tool("list_published_fleet", json!({"limit":1})))
        .await
        .unwrap();
    let page = reply.structured_content.unwrap();
    let row = &page["flows"][0];
    assert_eq!(row["recent_activity"], false);
    assert!(
        row["facts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|fact| fact["kind"] == "model" && fact["detail"]["model"] == "inventory-model")
    );
    let next = reader
        .call_tool(tool(
            "list_published_fleet",
            json!({"limit":1,"after_flow_id":page["next_after"]}),
        ))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let ids = [
        row["id"].as_str().unwrap(),
        next["flows"][0]["id"].as_str().unwrap(),
    ]
    .map(|id| id.parse::<Uuid>().unwrap());
    assert_eq!(
        ids.into_iter().collect::<std::collections::BTreeSet<_>>(),
        [first.id, second.id].into()
    );
    assert!(next["next_after"].is_null());
    assert!(!page.to_string().contains("private prompt"));
    assert!(!next.to_string().contains("Unpublished workflow"));
    server.abort();
}
