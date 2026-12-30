use super::*;
use sqlx::ConnectOptions;
use tokio_util::sync::CancellationToken;

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn agents_can_build_and_run_a_loop_with_a_row_exists_filter(pool: PgPool) {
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
            Scope::TablesRead,
            Scope::TablesWrite,
            Scope::TablesManage,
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
    while !wormation_db::workers::supports(&pool, "core.internal_table@4")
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

    let table = call(
        "edit_internal_table",
        json!({"change": {"operation": "create_table", "name": "Imported orders"}}),
    )
    .await;
    let table = &table["schema"]["id"];
    let schema = call(
        "edit_internal_table",
        json!({"table_id": table, "revision": 1, "change": {"operation": "add_column",
            "column": {"name": "Order", "kind": "text"}}}),
    )
    .await;
    let column = schema["schema"]["columns"][0]["id"].as_str().unwrap();

    let details = call(
        "describe_node_type",
        json!({"type": "core.internal_table", "behavior_version": 4,
            "config": {"operation": "exists", "existsOutput": "filter"}}),
    )
    .await;
    assert_eq!(details["outputs"], json!(["main"]));
    let fields = details["configSchema"]["fields"].as_array().unwrap();
    for (name, options) in [
        ("existsOutput", ["branches", "filter"]),
        ("passWhen", ["exists", "notExists"]),
    ] {
        let field = fields.iter().find(|field| field["name"] == name).unwrap();
        for (index, option) in options.iter().enumerate() {
            assert_eq!(field["options"][index]["value"], *option);
        }
    }

    // The example loop: import the orders that are not in the table yet.
    let flow = |output: &str| {
        json!({"name": "Import new orders", "operations": [
            {"op": "add_node", "type": "core.loop", "id": "each", "after": "start",
             "config": {"mode": "forEach", "batchSize": 1}},
            {"op": "add_node", "type": "core.internal_table", "id": "check",
             "config": {"operation": "exists", "existsOutput": output, "tableId": table,
                "filters": [{"column": column, "operator": "equal", "value": "{{ $json.id }}"}]}},
            {"op": "set_config", "node": "check", "path": ["passWhen"], "value": "notExists"},
            {"op": "add_node", "type": "core.internal_table", "id": "save",
             "config": {"operation": "create", "tableId": table,
                "values": {(column): "{{ $json.id }}"}}},
            {"op": "connect", "from": "each", "from_port": "body", "to": "check"},
            {"op": "connect", "from": "check", "to": "save"}
        ]})
    };
    let refused = client
        .call_tool(tool("create_flow", flow("branches")))
        .await;
    let refused = format!("{refused:?}");
    assert!(refused.contains("Set Output to Filter"), "{refused}");
    let flow = call("create_flow", flow("filter")).await;
    for imported in [2, 0] {
        let run = call(
            "run_flow",
            json!({"flow_id": flow["id"], "input": [{"id": "A"}, {"id": "B"}, {"id": "A"}]}),
        )
        .await;
        let run: Uuid = run["run_id"]
            .as_str()
            .unwrap_or_else(|| panic!("{run}"))
            .parse()
            .unwrap();
        let done = wormation_app::runs::wait(&pool, &events, owner.tenant_id, run, 30)
            .await
            .unwrap();
        assert_eq!(done.status, wormation_db::RunStatus::Succeeded);
        let rows = queue::port_items(&pool, owner.tenant_id, run, "each", "main")
            .await
            .unwrap();
        assert_eq!(rows.len(), imported, "{rows:?}");
    }
    shutdown.cancel();
    worker.await.unwrap().unwrap();
    server.abort();
}
