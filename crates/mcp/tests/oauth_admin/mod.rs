use super::*;
use wormation_auth::token_hash;
use wormation_db::mcp_oauth::{self, Grant, TokenHashes};

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn admin_grant_obeys_live_policy(pool: PgPool) {
    let owner = user(&pool, "default").await;
    let tenant = owner.tenant_id;
    let user = owner.user_id.unwrap();
    let resource = "https://management.example/mcp";
    let redirect = "http://127.0.0.1:8009/callback";
    let registration = mcp_oauth::register(&pool, "admin test", &[redirect.into()])
        .await
        .unwrap();
    let grant = || Grant {
        client: registration.id,
        redirect_uri: redirect,
        resource,
        challenge: "challenge",
    };
    let tools: Vec<_> = wormation_mcp::management_tools()
        .into_iter()
        .map(|t| t.name)
        .collect();
    let scopes = Scope::ALL.map(|s| s.as_str().to_string());
    let code = token_hash("admin test");
    let token = api_tokens::generate();
    mcp_oauth::authorize(&pool, grant(), &code, tenant, user, &scopes, &tools)
        .await
        .unwrap();
    mcp_oauth::exchange(
        &pool,
        grant(),
        &code,
        TokenHashes {
            access: &token_hash(&token),
            refresh: &token_hash(&wormation_auth::new_token()),
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert!(
        api_tokens::authenticate(&pool, &token)
            .await
            .unwrap()
            .is_none()
    );
    let router = wormation_mcp::router_with_resource(
        pool.clone(),
        Registry::with_builtins(&BuiltinOptions::default()),
        RunEvents::start(pool.clone()),
        vec![],
        Some(resource.parse().unwrap()),
        false,
        Default::default(),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let response = reqwest::Client::new()
        .post(format!("{url}/workflows/{tenant}/{}", Uuid::new_v4()))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::UNAUTHORIZED);
    let client = ()
        .serve(StreamableHttpClientTransport::with_client(
            reqwest::Client::new(),
            StreamableHttpClientTransportConfig::with_uri(url).auth_header(token),
        ))
        .await
        .unwrap();
    let listed = client.list_all_tools().await.unwrap();
    assert_eq!(listed.len(), tools.len());
    assert!(
        listed
            .iter()
            .all(|t| tools.iter().any(|id| id.as_str() == t.name.as_ref()))
    );
    let call = async |name, args| {
        client
            .call_tool(tool(name, args))
            .await
            .unwrap()
            .structured_content
            .unwrap()
    };
    assert_eq!(
        call("get_management_context", json!({})).await["tools"],
        json!(tools)
    );
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO tenants (slug, name) VALUES ('other', 'Other') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    wormation_app::environments::create(&pool, other, None, "foreign", false)
        .await
        .unwrap();
    assert_eq!(
        call("create_environment", json!({"name":"qa"})).await["name"],
        "qa"
    );
    assert_eq!(
        call("list_environments", json!({})).await["names"],
        json!(["default", "qa"])
    );
    assert_eq!(
        call("list_workflow_endpoints", json!({})).await["endpoints"],
        json!([])
    );

    wormation_db::plugins_dev::configure(&pool, false)
        .await
        .unwrap();
    assert!(
        client
            .call_tool(tool("list_dev_plugins", json!({})))
            .await
            .tool_error()
            .to_string()
            .contains("development plugin links disabled")
    );
    wormation_db::plugins_dev::configure(&pool, true)
        .await
        .unwrap();
    assert_eq!(
        call("list_dev_plugins", json!({})).await["links"],
        json!([])
    );
    sqlx::query("UPDATE github_topic_cache SET pages=jsonb_build_array(jsonb_build_object('repos', '[[123,\"org/example\",\"demo\"]]'::jsonb,
        'validated',floor(extract(epoch FROM now()))::bigint,'more',false,'partial',false))").execute(&pool).await.unwrap();
    assert_eq!(
        call("browse_github_plugins", json!({"query":"demo"})).await["results"]["repos"][0][1],
        "org/example"
    );

    let digest: String = sqlx::query_scalar("INSERT INTO plugin_versions(tenant_id,package,version,digest,kinds,requested_hosts,component)
        VALUES($1,'example','1.0.0',sha256('fixture'::bytea),'{example.test}','{}','fixture') RETURNING encode(digest,'hex')")
        .bind(tenant).fetch_one(&pool).await.unwrap();
    let pin = json!({"package":"example","version":"1.0.0","digest":digest});
    let installation = call("inspect_plugin_removal", pin.clone()).await["installation"].clone();
    let metadata = call(
        "list_plugin_credentials",
        json!({"package":"example","version":"1.0.0"}),
    )
    .await;
    assert_eq!(metadata["installation"], installation);
    let remove = |confirm: bool| {
        tool(
            "remove_unused_plugin",
            json!({"pin":pin,"installation":installation,"confirm":confirm}),
        )
    };
    assert!(client.call_tool(remove(false)).await.failed());
    client.call_tool(remove(true)).await.unwrap();

    let flow = call("create_flow", json!({"name":"Disposable"})).await;
    let id = &flow["id"];
    call(
        "publish_flow",
        json!({"id":id,"draft_version":flow["draft_version"]}),
    )
    .await;
    call("archive_flow", json!({"id":id})).await;
    let preview = call("preview_flow_purge", json!({})).await;
    let archive = &preview["flows"][0]["archive_id"];
    let purge = json!({"selections":[{"id":id,"archive_id":archive}]});
    assert_eq!(
        call("purge_archived_flows", purge.clone()).await["results"][0]["outcome"],
        "purged"
    );
    let connection = mcp_oauth::connections(&pool, tenant, user)
        .await
        .unwrap()
        .remove(0);
    let event: Value = sqlx::query_scalar(
        "SELECT details FROM audit_events WHERE tenant_id=$1 AND actor_id=$2 AND target_id=$3
         AND action='mcp.tool_request' AND access_channel='mcp' AND details->>'tool'='purge_archived_flows'",
    )
    .bind(tenant)
    .bind(user)
    .bind(connection.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(event, json!({"tool":"purge_archived_flows"}));
    // Narrow the grant while the caller still has the full tenant role.
    call(
        "set_environment_protection",
        json!({"name":"qa", "protected":true}),
    )
    .await;
    let variable = json!({"environment":"qa","name":"flag","value_json":"true"});
    call("set_environment_variable", variable.clone()).await;
    let limited = [
        "get_management_context",
        "list_workflow_endpoints",
        "create_environment",
        "purge_archived_flows",
        "list_environments",
        "set_environment_variable",
    ]
    .map(String::from);
    assert!(
        mcp_oauth::restrict(&pool, tenant, user, connection.id, &limited)
            .await
            .unwrap()
    );
    assert!(client.list_prompts(None).await.unwrap().prompts.is_empty());
    assert!(
        client
            .call_tool(tool(
                "set_environment_protection",
                json!({"name":"qa", "protected":false})
            ))
            .await
            .failed()
    );
    assert!(
        client
            .read_resource(ReadResourceRequestParams::new(
                "wormation://context/credentials"
            ))
            .await
            .is_err()
    );
    assert!(
        client
            .call_tool(tool("list_dev_plugins", json!({})))
            .await
            .failed()
    );

    sqlx::query("UPDATE memberships SET role='editor' WHERE tenant_id=$1 AND user_id=$2")
        .bind(tenant)
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();
    for (name, args) in [
        ("list_workflow_endpoints", json!({})),
        ("create_environment", json!({"name":"blocked"})),
        ("purge_archived_flows", purge),
    ] {
        assert!(
            client
                .call_tool(tool(name, args))
                .await
                .tool_error()
                .to_string()
                .contains("Tool unavailable")
        );
    }
    assert!(
        client
            .call_tool(tool("set_environment_variable", variable.clone()))
            .await
            .failed()
    );
    wormation_app::environments::set_protection(&pool, tenant, None, "qa", false)
        .await
        .unwrap();
    call("set_environment_variable", variable.clone()).await;
    let info = call("get_management_context", json!({})).await;
    assert!(
        !info["tools"]
            .as_array()
            .unwrap()
            .contains(&json!("list_workflow_endpoints"))
    );
    assert_eq!(
        call("list_environments", json!({})).await["names"],
        json!(["default", "qa"])
    );
    assert!(
        wormation_db::api_tokens::revoke(&pool, tenant, user, false, connection.id)
            .await
            .unwrap()
    );
    assert!(
        client
            .call_tool(tool("get_management_context", json!({})))
            .await
            .is_err()
    );
    assert!(
        client
            .call_tool(tool("set_environment_variable", variable))
            .await
            .is_err()
    );
    server.abort();
}
