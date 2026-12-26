use super::*;
use wormation_db::workers;

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn discover_and_wire_approval_decisions(pool: PgPool) {
    let pool = wormation_db::pool_options(6)
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    sqlx::query("SELECT activate_node_behavior_versions()")
        .execute(&pool)
        .await
        .unwrap();
    let owner = user(&pool, "default").await;
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    registry.enable_versioned_writes();
    let worker = Uuid::new_v4();
    workers::heartbeat(&pool, worker, "test", "1", None, "", None)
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
    let (token, _) = api_tokens::issue(
        &pool,
        &owner,
        "approvals",
        false,
        [
            Scope::FlowsRead,
            Scope::FlowsWrite,
            wormation_auth::publish_scope(),
        ]
        .into(),
        None,
    )
    .await
    .unwrap();
    let writer = ()
        .serve(StreamableHttpClientTransport::with_client(
            reqwest::Client::new(),
            StreamableHttpClientTransportConfig::with_uri(url).auth_header(token),
        ))
        .await
        .unwrap();
    let call = async |name, args| {
        let reply = writer.call_tool(tool(name, args)).await.unwrap();
        reply
            .structured_content
            .clone()
            .unwrap_or_else(|| panic!("{reply:?}"))
    };
    let config = json!({"prompt":"Review","approverEmail":"buyer@example.test","review":{
        "outcomes":[{"key":"return_to_buyer","label":"Return to buyer"}]
    }});
    let gate = call(
        "describe_node_type",
        json!({
            "type":"core.approval","behavior_version":2,"config":config
        }),
    )
    .await;
    assert_eq!(
        gate["outputs"],
        json!(["approved", "rejected", "return_to_buyer", "timeout"])
    );
    assert!(
        writer
            .call_tool(tool(
                "describe_node_type",
                json!({
                    "type":"core.approval","behavior_version":1,"config":config
                })
            ))
            .await
            .failed()
    );
    let draft = call(
        "create_flow",
        json!({"name":"Author approval","operations":[
            {"op":"add_node","type":"core.approval","id":"gate","after":"start","config":config},
            {"op":"add_node","type":"core.noop","id":"buyer"},
            {"op":"connect","from":"gate","from_port":"return_to_buyer","to":"buyer"}
        ]}),
    )
    .await;
    let flow = call("get_flow", json!({"id":draft["id"]})).await;
    assert_eq!(flow["pending_approvals"], 0);
    assert_eq!(flow["edges"][1]["from_port"], "return_to_buyer");
    server.abort();
}
