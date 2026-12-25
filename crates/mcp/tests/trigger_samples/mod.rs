use super::*;

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn sample_tools_share_catalog_and_authorize_the_selection_by_token(pool: PgPool) {
    let owner = user(&pool, "default").await;
    let draft = json!({
        "nodes":[{"id":"start","type":"trigger.start"},{"id":"target","type":"core.set"}],
        "edges":[{"from":"start","to":"target"}]
    });
    let definition = serde_json::from_value(draft.clone()).unwrap();
    let flow = wormation_db::flows::save(
        &pool,
        owner.tenant_id,
        wormation_db::flows::Save {
            id: None,
            name: "Trigger sample MCP fixture",
            definition: &definition,
            enabled: false,
            settings: None,
            credentials: &[],
            registrations: &[],
        },
    )
    .await
    .unwrap()
    .unwrap()
    .id;
    let router = wormation_mcp::router(
        pool.clone(),
        Registry::with_builtins(&BuiltinOptions::default()),
        RunEvents::start(pool.clone()),
        vec![],
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let connect = |name, scopes: Vec<Scope>| {
        let pool = &pool;
        let owner = &owner;
        let url = &url;
        async move {
            let (token, _) =
                api_tokens::issue(pool, owner, name, false, scopes.into_iter().collect(), None)
                    .await
                    .unwrap();
            ().serve(StreamableHttpClientTransport::with_client(
                reqwest::Client::new(),
                StreamableHttpClientTransportConfig::with_uri(url.clone()).auth_header(token),
            ))
            .await
            .unwrap()
        }
    };
    let scopes = vec![Scope::FlowsRead, Scope::FlowsWrite, Scope::RunsExecute];
    let client = connect("sample writer", scopes.clone()).await;
    let contract = client
        .call_tool(tool(
            "describe_node_type",
            json!({
                "type":"trigger.subflow","config":{"inputSchema":{"type":"object","properties":{
                    "order.id":{"type":"integer"}
                },"required":["order.id"]}}
            }),
        ))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(contract["triggerInput"]["itemInput"], true);
    assert_eq!(
        contract["triggerInput"]["fields"][0]["path"],
        json!(["order.id"])
    );
    let args = json!({"flow_id":flow,"draft":draft,"trigger_node":"start","action":{"type":"example","input":[{"a":1},{"b":2}]}});
    let sample = client
        .call_tool(tool("prepare_trigger_sample", args.clone()))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(sample["sample"]["status"], "ready");
    let sample_id = &sample["sample"]["id"];
    let other = connect("other sample writer", scopes).await;
    let denied = other
        .call_tool(tool("get_trigger_sample", json!({"sample_id":sample_id})))
        .await
        .tool_error();
    assert!(denied.to_string().contains("trigger sample not found"));
    let read_only = connect("sample reader", vec![Scope::FlowsRead]).await;
    assert!(
        read_only
            .call_tool(tool("prepare_trigger_sample", args))
            .await
            .tool_error()
            .to_string()
            .contains("flows:write")
    );
    assert_eq!(
        wormation_db::runs::list(&pool, owner.tenant_id, flow, 10, 0)
            .await
            .unwrap()
            .1,
        0
    );

    let run = client
        .call_tool(tool(
            "run_flow",
            json!({
                "flow_id":flow,"draft":draft,"trigger_node":"start","target_node":"target",
                "stop_before_target":true,"trigger_sample_id":sample_id
            }),
        ))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let input = wormation_db::runs::preview_run_input(
        &pool,
        owner.tenant_id,
        run["run_id"].as_str().unwrap().parse().unwrap(),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(input.0, json!([{"a":1},{"b":2}]));
    client
        .call_tool(tool(
            "cancel_trigger_sample",
            json!({"sample_id":sample_id}),
        ))
        .await
        .unwrap();
    assert!(
        client
            .call_tool(tool("get_trigger_sample", json!({"sample_id":sample_id})))
            .await
            .failed()
    );
    let large_input = json!({"message":"é".repeat(36_000)});
    let mut page = client.call_tool(tool("prepare_trigger_sample", json!({
        "flow_id":flow,"draft":draft,"trigger_node":"start","action":{"type":"example","input":large_input}
    }))).await.unwrap().structured_content.unwrap();
    let large_id = page["sample"]["id"].clone();
    let mut input = String::new();
    loop {
        input.push_str(page["input_chunk"].as_str().unwrap());
        let Some(offset) = page["next_input_offset"].as_u64() else {
            break;
        };
        page = client
            .call_tool(tool(
                "get_trigger_sample",
                json!({
                    "sample_id":large_id,"input_offset":offset
                }),
            ))
            .await
            .unwrap()
            .structured_content
            .unwrap();
    }
    assert_eq!(serde_json::from_str::<Value>(&input).unwrap(), large_input);
    client.cancel().await.unwrap();
    other.cancel().await.unwrap();
    read_only.cancel().await.unwrap();
    server.abort();
}
