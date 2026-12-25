use super::*;
use wormation_db::flows;

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn log_v3_preview_and_retained_messages_have_separate_permissions(pool: PgPool) {
    sqlx::query("SELECT activate_node_behavior_versions()")
        .execute(&pool)
        .await
        .unwrap();
    let pool = wormation_db::pool_options(5)
        .connect_with(pool.connect_options().as_ref().clone())
        .await
        .unwrap();
    let owner = user(&pool, "default").await;
    let config = json!({"level":"warning","message":"Order {{ $json.id }}: {{ $json.reason }}",
        "conditions":{"conditions":[{"left":"{{ $json.reason }}","operator":"stringExists"}]}});
    let definition = serde_json::from_value(json!({"nodes":[
        {"id":"start","type":"trigger.start"},
        {"id":"review","name":"Needs review","type":"core.log","behaviorVersion":3,"config":config}
    ], "edges":[{"from":"start","to":"review"}]}))
    .unwrap();
    let flow = flows::save(
        &pool,
        owner.tenant_id,
        flows::Save {
            id: None,
            name: "Orders",
            definition: &definition,
            enabled: false,
            settings: None,
            credentials: &[],
            registrations: &[],
        },
    )
    .await
    .unwrap()
    .unwrap();
    let mut items = vec![json!({"private":"sentinel"}); 500];
    items[480] = json!({"id":"B-208","reason":"Unrecognized tax region"});
    let run = queue::enqueue(
        &pool,
        owner.tenant_id,
        flow.id,
        queue::Start::new("test", queue::RunMode::Manual),
        &json!(items),
        Some(&definition),
    )
    .await
    .unwrap()
    .unwrap();
    let claimed = queue::claim_next(&pool, "log-fixture")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claimed.id, run);
    let summary = wormation_app::run_logs::preview(&config, &items[480], 480, "UTC").unwrap();
    queue::node_succeeded(
        &pool,
        claimed.claim(),
        "review",
        queue::NodeCompletion {
            log_summary: Some(&summary),
            outputs: &[queue::PortOutput {
                port: "main",
                items_json: &serde_json::to_string(&items).unwrap(),
                item_count: 500,
                lineage_json: None,
            }],
            ..Default::default()
        },
    )
    .await
    .unwrap();
    queue::finish(&pool, claimed.claim(), RunStatus::Succeeded, None)
        .await
        .unwrap();

    let registry = Registry::with_builtins(&BuiltinOptions::default());
    registry.enable_versioned_writes();
    let router = wormation_mcp::router(
        pool.clone(),
        registry,
        RunEvents::start(pool.clone()),
        vec![],
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    for (name, scope) in [("preview", Scope::FlowsRead), ("logs", Scope::RunsRead)] {
        let (token, _) = api_tokens::issue(&pool, &owner, name, false, [scope].into(), None)
            .await
            .unwrap();
        let client = ()
            .serve(StreamableHttpClientTransport::with_client(
                reqwest::Client::new(),
                StreamableHttpClientTransportConfig::with_uri(url.clone()).auth_header(token),
            ))
            .await
            .unwrap();
        let preview = client
            .call_tool(tool(
                "preview_log",
                json!({"config":config,"item":items[480],"item_index":480}),
            ))
            .await;
        let logs = client
            .call_tool(tool(
                "list_run_logs",
                json!({"run_id":run,"level":"warning"}),
            ))
            .await;
        if scope == Scope::FlowsRead {
            assert!(logs.failed());
            assert_eq!(preview.unwrap().structured_content.unwrap(), json!(summary));
        } else {
            assert!(preview.failed());
            let retained = logs.unwrap().structured_content.unwrap();
            let entry = &retained["entries"][0];
            assert_eq!(entry["name"], "Needs review");
            assert_eq!(entry["total"], 500);
            assert_eq!(entry["summary"]["examples"][0]["item_index"], 480);
            assert_eq!(
                entry["summary"]["examples"][0]["message"],
                "Order B-208: Unrecognized tax region"
            );
            assert!(!retained.to_string().contains("sentinel"));
        }
        client.cancel().await.unwrap();
    }
    server.abort();
}
