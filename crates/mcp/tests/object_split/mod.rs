use super::*;
use sqlx::ConnectOptions;
use tokio_util::sync::CancellationToken;

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn agents_can_discover_build_and_run_an_object_split(pool: PgPool) {
    sqlx::query("SELECT activate_node_behavior_versions()")
        .execute(&pool)
        .await
        .unwrap();
    let pool = wormation_db::pool_options(5)
        .connect_with(pool.connect_options().as_ref().clone())
        .await
        .unwrap();
    let owner = user(&pool, "default").await;
    let (token, _) = api_tokens::issue(
        &pool,
        &owner,
        "agent",
        false,
        [
            Scope::FlowsRead,
            Scope::FlowsWrite,
            Scope::RunsRead,
            Scope::RunsExecute,
        ]
        .into(),
        None,
    )
    .await
    .unwrap();
    let shutdown = CancellationToken::new();
    let worker = tokio::spawn(wormation_worker::embedded(
        pool.connect_options().to_url_lossy().to_string(),
        None,
        false,
        false,
        None,
        shutdown.clone(),
    ));
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
    while !wormation_db::workers::supports(&pool, "core.splitOut@2")
        .await
        .unwrap()
    {
        assert!(tokio::time::Instant::now() < deadline, "worker not ready");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }

    let registry = Registry::with_builtins(&BuiltinOptions::default());
    registry.enable_versioned_writes();
    let events = RunEvents::start(pool.clone());
    let router = wormation_mcp::router(pool.clone(), registry, events.clone(), vec![]);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let client = ()
        .serve(StreamableHttpClientTransport::with_client(
            reqwest::Client::new(),
            StreamableHttpClientTransportConfig::with_uri(url).auth_header(token),
        ))
        .await
        .unwrap();
    let call = async |name, args| {
        client
            .call_tool(tool(name, args))
            .await
            .unwrap()
            .structured_content
            .unwrap()
    };

    let found = call("list_node_types", json!({"query": "core.splitOut"})).await;
    let entry = found["node_types"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["insertion_default"] == true)
        .unwrap();
    assert_eq!(entry["behavior_version"], 2);
    let details = call(
        "describe_node_type",
        json!({"type": "core.splitOut", "behavior_version": 2}),
    )
    .await;
    let fields = details["configSchema"]["fields"].as_array().unwrap();
    let names: Vec<_> = fields.iter().map(|field| &field["name"]).collect();
    assert_eq!(
        names,
        [
            "mode",
            "field",
            "keyField",
            "outputField",
            "keepOtherFields"
        ]
    );
    assert_eq!(fields[0]["options"][1]["value"], "object");

    let flow = call(
        "create_flow",
        json!({"name": "Models", "operations": [
            {"op": "add_node", "type": "core.splitOut", "behavior_version": 2, "id": "split",
             "after": "start", "config": {"mode": "object", "field": "data.models"}}
        ]}),
    )
    .await;
    let run = call(
        "run_flow",
        json!({"flow_id": flow["id"], "input": {
            "data": {"models": {"liquid/d1": {"name": "Liquid"}, "sage-v1.4": {"name": "Sage"}}}
        }}),
    )
    .await;
    let run: Uuid = run["run_id"]
        .as_str()
        .or(run["id"].as_str())
        .unwrap_or_else(|| panic!("{run}"))
        .parse()
        .unwrap();
    let done = wormation_app::runs::wait(&pool, &events, owner.tenant_id, run, 15)
        .await
        .unwrap();
    assert_eq!(done.status, wormation_db::RunStatus::Succeeded);
    assert_eq!(
        queue::port_items(&pool, owner.tenant_id, run, "split", "main")
            .await
            .unwrap(),
        [
            json!({"key": "liquid/d1", "name": "Liquid"}),
            json!({"key": "sage-v1.4", "name": "Sage"}),
        ]
    );
    shutdown.cancel();
    worker.await.unwrap().unwrap();
    server.abort();
}
