use super::*;

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn link_pairs_are_created_and_rewired_in_one_patch(pool: PgPool) {
    let owner = user(&pool, "default").await;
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
        let (token, _) = api_tokens::issue(&pool, &owner, "links", false, scopes, None)
            .await
            .unwrap();
        ().serve(StreamableHttpClientTransport::with_client(
            reqwest::Client::new(),
            StreamableHttpClientTransportConfig::with_uri(url.clone()).auth_header(token),
        ))
        .await
        .unwrap()
    };
    let writer = connect([Scope::FlowsRead, Scope::FlowsWrite].into()).await;
    let reader = connect([Scope::FlowsRead].into()).await;
    let call = async |name, args| {
        writer
            .call_tool(tool(name, args))
            .await
            .map_err(|error| error.to_string())
            .and_then(|reply| {
                reply
                    .structured_content
                    .clone()
                    .ok_or_else(|| Ok::<_, ()>(reply).tool_error())
            })
    };

    let guide = call("get_flow_authoring_guide", json!({})).await.unwrap();
    let draft = call("create_flow", guide["examples"]["create_flow"].clone())
        .await
        .unwrap();
    let id = draft["id"].clone();
    let patch = |version: &Value, operations: Value| json!({"id": id, "expected_draft_version": version, "operations": operations});
    let created = call(
        "patch_flow",
        patch(
            &draft["draft_version"],
            json!([
                {"op":"add_node","type":"core.noop","id":"log","after":"greet"},
            ]),
        ),
    )
    .await
    .unwrap();
    let mut pair = guide["examples"]["link_pair"].clone();
    pair["id"] = id.clone();
    pair["expected_draft_version"] = created["draft_version"].clone();
    let paired = call("patch_flow", pair).await.unwrap();
    let edges = async || {
        let flow = call("get_flow", json!({"id": id})).await.unwrap();
        let wires: Vec<_> = flow["edges"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| {
                format!(
                    "{}>{}",
                    e["from"].as_str().unwrap(),
                    e["to"].as_str().unwrap()
                )
            })
            .collect();
        (wires, flow["flow"]["draft_version"].clone())
    };
    let (wires, _) = edges().await;
    assert!(wires.contains(&"toLog>fromGreet".into()), "{wires:?}");
    assert!(!wires.contains(&"greet>log".into()), "{wires:?}");

    let rewire = json!([
        {"op":"add_node","type":"core.linkIn","id":"other"},
        {"op":"disconnect","from":"toLog","to":"fromGreet"},
        {"op":"disconnect","from":"fromGreet","to":"log"},
        {"op":"remove_node","node":"fromGreet"},
        {"op":"connect","from":"toLog","to":"other"},
        {"op":"connect","from":"other","to":"log"}
    ]);
    // Read-only access and an old revision change nothing.
    let current = paired["draft_version"].clone();
    let refused = reader
        .call_tool(tool("patch_flow", patch(&current, rewire.clone())))
        .await;
    assert!(refused.failed());
    let stale = call("patch_flow", patch(&draft["draft_version"], rewire.clone())).await;
    assert!(stale.is_err());
    for (operations, expected) in [
        (
            json!([{"op":"disconnect","from":"toLog","to":"fromGreet"}]),
            "Link Out `toLog` needs at least one Link In destination.",
        ),
        (
            json!([{"op":"connect","from":"greet","to":"fromGreet"}]),
            "Link In `fromGreet` only accepts a Link Out.",
        ),
        (
            json!([{"op":"connect","from":"toLog","to":"log"}]),
            "Link Out `toLog` can only connect to a Link In.",
        ),
    ] {
        let error = writer
            .call_tool(tool("patch_flow", patch(&current, operations)))
            .await
            .tool_error();
        assert!(error.contains(expected), "{error}");
    }
    let (unchanged, version) = edges().await;
    assert_eq!((unchanged, version), (wires, current.clone()));

    call("patch_flow", patch(&current, rewire)).await.unwrap();
    let (wires, _) = edges().await;
    assert!(wires.contains(&"toLog>other".into()) && wires.contains(&"other>log".into()));
    server.abort();
}
