use wormation_db::flows;

use super::*;

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn webhook_list_reports_open_urls_with_read_scope(pool: PgPool) {
    let operator = user(&pool, "default").await;
    let definition = serde_json::from_value(json!({"nodes":[
        {"id":"web","type":"trigger.webhook","config":{"path":"orders"}},
        {"id":"limited","type":"trigger.webhook","config":{"path":"zone","allowedIps":"203.0.113.0/24"}},
        {"id":"signed","type":"trigger.githubIssues","config":{
            "path":"issues","repositories":["acme/shop"],"actions":["opened"]}},
    ]}))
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
            registrations: &wormation_triggers::registrations(&definition).unwrap(),
        },
    )
    .await
    .unwrap()
    .unwrap();
    let router = wormation_mcp::router_with_resource(
        pool.clone(),
        Registry::with_builtins(&BuiltinOptions::default()),
        RunEvents::start(pool.clone()),
        vec![],
        None,
        false,
        wormation_mcp::WebhookContext {
            public_url: Some("https://hooks.example".parse().unwrap()),
            signed_paths: [(operator.tenant_id, ["issues".to_owned()].into())].into(),
        },
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let connect = async |scopes| {
        let (token, _) = api_tokens::issue(&pool, &operator, "webhooks", false, scopes, None)
            .await
            .unwrap();
        ().serve(StreamableHttpClientTransport::with_client(
            reqwest::Client::new(),
            StreamableHttpClientTransportConfig::with_uri(url.clone()).auth_header(token),
        ))
        .await
        .unwrap()
    };
    let reader = connect([Scope::FlowsRead].into()).await;
    let page = reader
        .call_tool(tool("list_webhook_endpoints", json!({})))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(page["open_count"], 1);
    assert_eq!(page["endpoints"][0]["protection"], "open");
    assert_eq!(
        page["endpoints"][0]["url"],
        "https://hooks.example/webhook/default/orders"
    );
    assert_eq!(page["endpoints"][1]["authentication"], "github_signature");
    assert_eq!(page["endpoints"][1]["protection"], "protected");
    assert_eq!(page["endpoints"][2]["protection"], "protected");
    assert_eq!(
        page["endpoints"][2]["allowed_ips"],
        json!(["203.0.113.0/24"])
    );
    let limited = connect([Scope::RunsRead].into()).await;
    let denied = limited
        .call_tool(tool("list_webhook_endpoints", json!({"protection":"open"})))
        .await
        .unwrap_err();
    assert!(denied.to_string().contains("flows:read"), "{denied}");
    server.abort();
}
