use rmcp::{
    ServiceExt,
    model::{CallToolRequestParams, CallToolResult, ReadResourceRequestParams, ResourceContents},
    transport::{
        StreamableHttpClientTransport, streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
use serde_json::{Value, json};
use wormation_app::events::RunEvents;
use wormation_auth::{Principal, Scope, api_tokens};
use wormation_db::{PgPool, RunStatus, Uuid, queue};
use wormation_nodes::{BuiltinOptions, Registry};

mod approvals;
mod budget;
mod cache;
mod cleanup;
mod internal_tables;
mod links;
mod node_updates;
mod oauth_admin;
mod object_split;
mod published_fleet;
mod row_exists_filter;
mod run_logs;
mod tenant_search;
mod trigger_samples;
mod webhook_endpoints;
mod workflow_endpoints;

// Use raw JSON-RPC here so the fixture and server cannot silently agree on
// the same SDK default revision.
async fn wire_matrix(url: &str, replica: &str, token: &str, expected: &str) {
    // Optional real SDK probes are built outside the product workspace by sdk-matrix.sh.
    if let Some(directory) = std::env::var_os("WORMATION_TEST_MCP_CLIENTS") {
        for version in ["1.0.0", "1.8.0", "2.0.0"] {
            let mut probe =
                std::process::Command::new(std::path::Path::new(&directory).join(version));
            probe.args([url, expected]).env("FIXTURE_TOKEN", token);
            let status = tokio::task::spawn_blocking(move || probe.status())
                .await
                .unwrap()
                .unwrap();
            assert!(status.success(), "rmcp {version} failed");
        }
    }
    let http = reqwest::Client::new();
    let post = |target: &str| {
        http.post(target)
            .bearer_auth(token)
            .header("Accept", "application/json, text/event-stream")
    };
    for version in ["2025-03-26", "2025-06-18", "2025-11-25", "2026-07-28"] {
        let modern = version == "2026-07-28";
        let meta = json!({"io.modelcontextprotocol/protocolVersion":version,"io.modelcontextprotocol/clientCapabilities":{},
            "io.modelcontextprotocol/clientInfo":{"name":"fixture","version":"1"}});
        let request = |method: &str, mut params: Value| {
            let mut r = post(if method == "tools/list" { replica } else { url });
            if modern {
                params["_meta"] = meta.clone();
                r = r.header("Mcp-Method", method);
                if let Some(name) = params["name"].as_str() {
                    r = r.header("Mcp-Name", name)
                }
            }
            if version != "2025-03-26" && method != "initialize" {
                r = r.header("MCP-Protocol-Version", version)
            }
            r.json(&json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}))
        };
        if modern {
            let discovery: Value = request("server/discover", json!({}))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert!(discovery["result"].is_object(), "{discovery}");
            let mismatch = post(url)
                .header("Mcp-Method", "tools/call")
                .header("MCP-Protocol-Version", version)
                .json(
                    &json!({"jsonrpc":"2.0","id":9,"method":"tools/list","params":{"_meta":meta}}),
                )
                .send()
                .await
                .unwrap();
            assert!(!mismatch.status().is_success());
            let mut unknown = meta.clone();
            unknown["io.modelcontextprotocol/protocolVersion"] = json!("2099-01-01");
            let unsupported=post(url).header("Mcp-Method","tools/list")
                .header("MCP-Protocol-Version","2099-01-01")
                .json(&json!({"jsonrpc":"2.0","id":10,"method":"tools/list","params":{"_meta":unknown}}))
                .send().await.unwrap();
            assert_eq!(unsupported.status(), 400);
            let error: Value = unsupported.json().await.unwrap();
            assert_eq!(error["error"]["code"], -32022, "{error}");
        } else {
            let init:Value=request("initialize",json!({"protocolVersion":version,"capabilities":{},"clientInfo":{"name":"fixture","version":"1"}}))
                .send().await.unwrap().json().await.unwrap();
            assert_eq!(init["result"]["protocolVersion"], version, "{init}");
            let initialized = post(replica)
                .header("MCP-Protocol-Version", version)
                .json(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
                .send()
                .await
                .unwrap();
            assert!(initialized.status().is_success());
        }
        let listed: Value = request("tools/list", json!({}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(
            listed["result"]["tools"]
                .as_array()
                .is_some_and(|tools| tools.iter().any(|t| t["name"] == expected)),
            "{version}: {}",
            listed["error"]
        );
        let call: Value = request("tools/call", json!({"name":expected,"arguments":{}}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(call["result"].is_object(), "{version}: {call}");
    }
}

/// Tool failures must reach the model as a result, not as a protocol error.
trait ToolError {
    fn tool_error(self) -> String;
    fn failed(self) -> bool;
}

impl<E: std::fmt::Debug> ToolError for Result<CallToolResult, E> {
    #[track_caller]
    fn tool_error(self) -> String {
        let result = self.expect("a tool failure is not a protocol error");
        assert_eq!(result.is_error, Some(true), "{result:?}");
        result.content[0].as_text().unwrap().text.clone()
    }

    #[track_caller]
    fn failed(self) -> bool {
        !self.tool_error().is_empty()
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn credential_inventory_tools_keep_usage_scoped(pool: PgPool) {
    let owner = user(&pool, "default").await;
    let credential: Uuid = sqlx::query_scalar(
        "INSERT INTO credentials (id, tenant_id, name, type, sealed_fields, key_id, public_meta, external_fields)
         VALUES (gen_random_uuid(), $1, 'Orders', 'httpBearer', '{}', 'fixture',
                 '{\"origin\":\"https://example.invalid\"}', '{\"token\":\"orders-alias\"}')
         RETURNING id",
    )
    .bind(owner.tenant_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let router = wormation_mcp::router(
        pool.clone(),
        Registry::with_builtins(&BuiltinOptions::default()),
        RunEvents::start(pool.clone()),
        vec![],
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    for (name, scopes, include_usage) in [
        (
            "metadata",
            vec![Scope::CredentialsRead, Scope::FlowsRead],
            false,
        ),
        (
            "inventory",
            vec![Scope::CredentialsRead, Scope::FlowsRead, Scope::FlowsWrite],
            true,
        ),
    ] {
        let (token, _) = api_tokens::issue(
            &pool,
            &owner,
            name,
            false,
            scopes.into_iter().collect(),
            None,
        )
        .await
        .unwrap();
        let client = ()
            .serve(StreamableHttpClientTransport::with_client(
                reqwest::Client::new(),
                StreamableHttpClientTransportConfig::with_uri(url.clone()).auth_header(token),
            ))
            .await
            .unwrap();
        let request = tool("list_credentials", json!({"include_usage":include_usage}));
        let denied = client
            .call_tool(tool("discover_mcp_tools", json!({"id":credential})))
            .await
            .tool_error();
        assert!(
            denied.to_string().contains(if include_usage {
                "MCP credential"
            } else {
                "flows:write"
            }),
            "{denied}"
        );
        let listed = client
            .call_tool(request)
            .await
            .unwrap()
            .structured_content
            .unwrap();
        let mut item = json!({
            "id": credential, "name": "Orders", "type": "httpBearer", "secret_storage": "external"
        });
        if include_usage {
            item["flow_count"] = json!(0);
        }
        assert_eq!(listed["credentials"], json!([item]));
        let metadata = client
            .read_resource(ReadResourceRequestParams::new(
                "wormation://context/credentials",
            ))
            .await
            .unwrap();
        let ResourceContents::TextResourceContents { text, .. } = &metadata.contents[0] else {
            panic!()
        };
        assert_eq!(
            serde_json::from_str::<Value>(text).unwrap()["credentials"],
            json!([{"id":credential,"name":"Orders","type":"httpBearer"}])
        );

        for (name, args) in [
            ("get_ai_overview", json!({})),
            ("list_used_models", json!({})),
            (
                "list_ai_model_references",
                json!({"model":"fixture","provider":"OpenAI"}),
            ),
            ("get_ai_usage_details", json!({"group_by":"day"})),
        ] {
            let report = client.call_tool(tool(name, args)).await;
            if include_usage {
                let data = report.unwrap().structured_content.unwrap();
                assert_eq!(
                    if name == "get_ai_overview" {
                        &data["models"]
                    } else {
                        &data["count"]
                    },
                    0
                );
            } else {
                assert!(report.tool_error().contains("flows:write"));
            }
        }
        let flows = client
            .call_tool(tool(
                "list_credential_flows",
                json!({"credential_id":credential}),
            ))
            .await;
        if include_usage {
            assert_eq!(flows.unwrap().structured_content.unwrap()["flow_count"], 0);
            let missing = client
                .call_tool(tool(
                    "list_credential_flows",
                    json!({"credential_id":Uuid::new_v4()}),
                ))
                .await
                .tool_error();
            assert!(missing.to_string().contains("credential not found"));
        } else {
            assert!(flows.tool_error().to_string().contains("flows:write"));
            let denied = client
                .call_tool(tool("list_credentials", json!({"include_usage":true})))
                .await
                .tool_error();
            assert!(denied.to_string().contains("flows:write"));
        }
        client.cancel().await.unwrap();
    }
    server.abort();
}

async fn user(pool: &PgPool, tenant: &str) -> Principal {
    let email = format!("{tenant}@example.invalid");
    let password = "test password for Wormation";
    wormation_auth::create_user(pool, tenant, &email, tenant, password)
        .await
        .unwrap();
    wormation_auth::login(pool, &email, password)
        .await
        .unwrap()
        .unwrap()
        .1
}

fn tool(name: &'static str, args: Value) -> CallToolRequestParams {
    CallToolRequestParams::new(name).with_arguments(args.as_object().unwrap().clone())
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn oauth_refresh_lifecycle(pool: PgPool) {
    use wormation_auth::token_hash;
    use wormation_db::mcp_oauth::{self, Grant, Refresh, TokenHashes};

    let owner = user(&pool, "default").await;
    let tenant = owner.tenant_id;
    let user = owner.user_id.unwrap();
    let resource = "https://management.example/mcp";
    let redirect = "http://127.0.0.1:8009/callback";
    let client = mcp_oauth::register(&pool, "agent", &[redirect.into()])
        .await
        .unwrap()
        .id;
    // An older registration must remain valid for the new grant's full life.
    sqlx::query("UPDATE mcp_oauth_clients SET expires_at=now()+interval '1 day' WHERE id=$1")
        .bind(client)
        .execute(&pool)
        .await
        .unwrap();
    let grant = || Grant {
        client,
        redirect_uri: redirect,
        resource,
        challenge: "challenge",
    };
    let scopes = ["flows:read".into()];
    let tools = ["get_flow".into(), "list_flows".into()];
    let issue = async |code: &[u8], refresh: &[u8]| {
        mcp_oauth::authorize(&pool, grant(), code, tenant, user, &scopes, &tools)
            .await
            .unwrap();
        let tokens = TokenHashes {
            access: &token_hash(&api_tokens::generate()),
            refresh,
        };
        let issued = mcp_oauth::exchange(&pool, grant(), code, tokens)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(issued.expires_in, 3600);
    };
    let first = token_hash("first");
    issue(b"code", &first).await;
    let connection = mcp_oauth::connections(&pool, tenant, user)
        .await
        .unwrap()
        .remove(0);
    let deadline = connection.expires_at;
    assert!((719..=720).contains(&(deadline - chrono::Utc::now()).num_hours()));
    assert!(mcp_oauth::client(&pool, client).await.unwrap().is_some());
    sqlx::query("UPDATE api_tokens SET expires_at=now() WHERE tenant_id=$1 AND id=$2")
        .bind(tenant)
        .bind(connection.id)
        .execute(&pool)
        .await
        .unwrap();
    mcp_oauth::prune(&pool).await.unwrap();
    assert!(
        mcp_oauth::restrict(&pool, tenant, user, connection.id, &tools[..1])
            .await
            .unwrap()
    );
    let access = api_tokens::generate();
    let second = token_hash("second");
    let pair = TokenHashes {
        access: &token_hash(&access),
        refresh: &second,
    };
    for (id, url) in [
        (Uuid::nil(), resource),
        (client, "https://other.example/mcp"),
    ] {
        assert!(matches!(
            mcp_oauth::refresh(&pool, id, url, &first, None, pair)
                .await
                .unwrap(),
            Refresh::InvalidGrant
        ));
    }
    let rotate = |old, new| mcp_oauth::refresh(&pool, client, resource, old, None, new);
    assert!(matches!(
        rotate(&first, pair).await.unwrap(),
        Refresh::Issued(_)
    ));
    let renewed = api_tokens::authenticate_for(&pool, &access, Some(resource))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(renewed.tools.as_deref(), Some(&tools[..1]));
    let same = mcp_oauth::connections(&pool, tenant, user)
        .await
        .unwrap()
        .remove(0);
    assert_eq!((same.id, same.expires_at), (connection.id, deadline));

    // Racing replicas can issue only once. Reuse invalidates the winner too.
    let third = TokenHashes {
        access: b"access3",
        refresh: b"refresh3",
    };
    let fourth = TokenHashes {
        access: b"access4",
        refresh: b"refresh4",
    };
    let (a, b) = tokio::join!(rotate(&second, third), rotate(&second, fourth));
    assert!(matches!(
        (a.unwrap(), b.unwrap()),
        (Refresh::Issued(_), Refresh::InvalidGrant) | (Refresh::InvalidGrant, Refresh::Issued(_))
    ));
    assert!(
        mcp_oauth::connections(&pool, tenant, user)
            .await
            .unwrap()
            .is_empty()
    );
    for consumed in [third.refresh, fourth.refresh] {
        assert!(matches!(
            rotate(consumed, pair).await.unwrap(),
            Refresh::InvalidGrant
        ));
    }

    issue(b"short", &first).await;
    sqlx::query(
        "UPDATE api_tokens SET expires_at=now(), mcp_refresh_until=now()+interval '5 minutes'
                 WHERE tenant_id=$1 AND user_id=$2",
    )
    .bind(tenant)
    .bind(user)
    .execute(&pool)
    .await
    .unwrap();
    let Refresh::Issued(last) = rotate(&first, pair).await.unwrap() else {
        panic!("refresh before deadline")
    };
    assert!((1..=300).contains(&last.expires_in));
    sqlx::query("UPDATE api_tokens SET expires_at=now(), mcp_refresh_until=now() WHERE tenant_id=$1 AND user_id=$2")
        .bind(tenant).bind(user).execute(&pool).await.unwrap();
    assert!(matches!(
        rotate(&second, third).await.unwrap(),
        Refresh::InvalidGrant
    ));
    mcp_oauth::prune(&pool).await.unwrap();
    let retained: i64 =
        sqlx::query_scalar("SELECT count(*) FROM mcp_consumed_refresh_tokens WHERE tenant_id=$1")
            .bind(tenant)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(retained, 0);

    issue(b"removed", &first).await;
    sqlx::query("DELETE FROM memberships WHERE tenant_id=$1 AND user_id=$2")
        .bind(tenant)
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        rotate(&first, pair).await.unwrap(),
        Refresh::InvalidGrant
    ));
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn oauth_management(pool: PgPool) {
    use wormation_auth::token_hash;
    use wormation_db::mcp_oauth::{self, Grant};
    let owner = user(&pool, "default").await;
    let tenant = owner.tenant_id;
    let user = owner.user_id.unwrap();
    let resource = "https://management.example/mcp";
    let redirect = "http://127.0.0.1:8009/callback";
    let mut servers = vec![];
    let mut urls = vec![];
    for _ in 0..2 {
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
        urls.push(format!("http://{}/mcp", listener.local_addr().unwrap()));
        servers.push(tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap()
        }));
    }
    let connect = |url: String, token: String| {
        ().serve(StreamableHttpClientTransport::with_client(
            reqwest::Client::new(),
            StreamableHttpClientTransportConfig::with_uri(url).auth_header(token),
        ))
    };
    let mut clients = vec![];
    let tools: Vec<String> = [
        "get_management_context",
        "get_ai_usage_details",
        "manage_package_draft",
        "create_flow",
        "patch_flow",
        "get_flow",
        "activate_flow",
    ]
    .map(String::from)
    .into();
    let scopes = [
        "flows:read".into(),
        "flows:write".into(),
        "runs:read".into(),
        "credentials:read".into(),
    ];
    for name in ["first", "second"] {
        let client = mcp_oauth::register(&pool, name, &[redirect.into()])
            .await
            .unwrap();
        let grant = || Grant {
            client: client.id,
            redirect_uri: redirect,
            resource,
            challenge: "challenge",
        };
        let code = token_hash(name);
        let secret = api_tokens::generate();
        let hashes = mcp_oauth::TokenHashes {
            access: &token_hash(&secret),
            refresh: &token_hash(&wormation_auth::new_token()),
        };
        mcp_oauth::authorize(&pool, grant(), &code, tenant, user, &scopes, &tools)
            .await
            .unwrap();
        assert!(
            mcp_oauth::exchange(
                &pool,
                Grant {
                    challenge: "wrong",
                    ..grant()
                },
                &code,
                hashes
            )
            .await
            .unwrap()
            .is_none()
        );
        assert!(
            mcp_oauth::exchange(&pool, grant(), &code, hashes)
                .await
                .unwrap()
                .is_some()
        );
        assert!(
            mcp_oauth::exchange(&pool, grant(), &code, hashes)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            api_tokens::authenticate(&pool, &secret)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            api_tokens::authenticate_for(&pool, &secret, Some("https://other/mcp"))
                .await
                .unwrap()
                .is_none()
        );
        clients.push((
            client.id,
            secret.clone(),
            connect(urls[0].clone(), secret).await.unwrap(),
        ));
    }
    let (client, secret, first) = &clients[0];
    assert!(
        wormation_db::api_tokens::list(&pool, tenant, user, true)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        mcp_oauth::connections(&pool, tenant, user)
            .await
            .unwrap()
            .len(),
        2
    );
    let replica = connect(urls[1].clone(), secret.clone()).await.unwrap();
    let second = &clients[1].2;
    let advertised = first.list_tools(None).await.unwrap();
    sqlx::query(
        "SELECT record_ai_totals($1,NULL,'assistant',$2,'Opper',model,1,1,10,2,100,1,100)
        FROM (VALUES ('a'),('b')) AS models(model)",
    )
    .bind(tenant)
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await
    .unwrap();
    let usage = |offset: u32| tool("get_ai_usage_details", json!({"limit":1,"offset":offset}));
    for (offset, model) in [(0, "a"), (1, "b")] {
        let report = first
            .call_tool(usage(offset))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        assert_eq!(report["totals"]["requests"], 2);
        assert_eq!(report["totals"]["reported_micros"], "200");
        assert_eq!(report["rows"][0]["totals"]["reported_micros"], "100");
        assert_eq!(report["totals"]["estimated"], 0);
        assert_eq!(report["rows"][0]["model"], model);
        assert_eq!(report["next_offset"].as_u64(), (offset == 0).then_some(1));
    }
    assert!(
        advertised
            .tools
            .iter()
            .any(|tool| tool.name == "manage_package_draft")
    );
    for name in [
        "discard_package_draft",
        "agent_library",
        "get_ai_overview",
        "list_used_models",
        "list_ai_model_references",
        "list_executions",
        "get_execution_statistics",
        "preview_internal_table_import",
        "import_internal_table_rows",
        "list_plugin_upgrade_flows",
        "list_node_updates",
        "get_data_flow_map",
        "list_schedules",
        "inspect_plugin_removal",
        "remove_unused_plugin",
        "browse_github_plugins",
        "browse_instance_plugins",
        "browse_public_github_plugins",
        "get_marketplace_plugin_listing",
        "open_github_plugin",
        "get_github_plugin_listing",
    ] {
        assert!(!advertised.tools.iter().any(|tool| tool.name == name));
        let denied = first.call_tool(tool(name, json!({
            "table_id":Uuid::nil(), "revision":1, "csv":"Code\n0012", "mapping":[Uuid::nil()]
        }))).await.tool_error();
        assert!(denied.to_string().contains("Tool unavailable"));
    }
    let info = first
        .call_tool(tool("get_management_context", json!({})))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(info["user_id"], json!(user));
    assert_eq!(info["tenant_id"], json!(tenant));
    for uri in [
        "wormation://examples",
        "wormation://examples/merge",
        "wormation://docs/connections",
        "wormation://nodes",
        "wormation://nodes/integration.postgres/starter",
        "wormation://context/credentials",
        "wormation://context/subflows",
    ] {
        assert!(
            first
                .read_resource(ReadResourceRequestParams::new(uri))
                .await
                .unwrap_err()
                .to_string()
                .contains("Tool unavailable"),
            "{uri}"
        );
    }
    assert!(
        first
            .call_tool(tool("get_flow_authoring_guide", json!({})))
            .await
            .tool_error()
            .to_string()
            .contains("Tool unavailable")
    );
    let created = first
        .call_tool(tool("create_flow", json!({"name":"Original"})))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let id = &created["id"];
    assert!(
        first
            .call_tool(tool("preview_revision_cleanup", json!({"flow_id":id})))
            .await
            .failed()
    );
    let patch = || {
        tool(
            "patch_flow",
            json!({"id":id,"operations":[{"op":"rename","name":"Edited"}]}),
        )
    };
    assert!(
        first
            .call_tool(tool("activate_flow", json!({"id":id})))
            .await
            .failed()
    );
    assert!(
        first
            .call_tool(tool(
                "publish_flow",
                json!({"id":id,"draft_version":created["draft_version"]})
            ))
            .await
            .failed()
    );
    first.call_tool(patch()).await.unwrap();
    let guarded = |version: &Value, name: &str| {
        tool(
            "patch_flow",
            json!({
                "id":id,"expected_draft_version":version,"operations":[{"op":"rename","name":name}]
            }),
        )
    };
    assert!(
        first
            .call_tool(guarded(&created["draft_version"], "Stale"))
            .await
            .failed()
    );
    let read = first
        .call_tool(tool("get_flow", json!({"id":id})))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(read["flow"]["name"], "Edited");
    assert!(read["flow"]["published_version"].is_null());
    let version = &read["flow"]["draft_version"];
    let (a, b) = tokio::join!(
        first.call_tool(guarded(version, "First edit")),
        replica.call_tool(guarded(version, "Second edit"))
    );
    let rejected = [a, b]
        .into_iter()
        .filter(|reply| reply.as_ref().unwrap().is_error == Some(true))
        .count();
    assert_eq!(rejected, 1, "only one edit can advance the draft");
    let history = wormation_db::versions::history(
        &pool,
        tenant,
        id.as_str().unwrap().parse().unwrap(),
        None,
        10,
    )
    .await
    .unwrap();
    assert_eq!(history.len(), 3);
    assert!(
        history
            .iter()
            .all(|version| version.author_id == Some(user))
    );
    let grant = mcp_oauth::connections(&pool, tenant, user)
        .await
        .unwrap()
        .into_iter()
        .find(|c| c.name.ends_with("first"))
        .unwrap();
    let limited = vec!["get_flow".to_string()];
    assert!(
        !mcp_oauth::restrict(&pool, Uuid::nil(), user, grant.id, &limited)
            .await
            .unwrap()
    );
    assert!(
        !mcp_oauth::restrict(&pool, tenant, Uuid::nil(), grant.id, &limited)
            .await
            .unwrap()
    );
    assert!(
        mcp_oauth::restrict(&pool, tenant, user, grant.id, &limited)
            .await
            .unwrap()
    );
    assert!(
        !mcp_oauth::restrict(&pool, tenant, user, grant.id, &tools)
            .await
            .unwrap()
    );
    assert_eq!(
        mcp_oauth::preferences(&pool, tenant, user, *client)
            .await
            .unwrap(),
        Some(limited)
    );
    let listed = replica.list_all_tools().await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].name, "get_flow");
    assert!(replica.call_tool(usage(0)).await.failed());
    assert_eq!(
        second
            .call_tool(usage(0))
            .await
            .unwrap()
            .structured_content
            .unwrap()["count"],
        2
    );
    assert!(replica.call_tool(patch()).await.failed());
    second.call_tool(patch()).await.unwrap();
    sqlx::query("UPDATE memberships SET role='viewer' WHERE tenant_id=$1 AND user_id=$2")
        .bind(tenant)
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();
    assert!(second.call_tool(patch()).await.failed());
    assert!(
        !second
            .list_all_tools()
            .await
            .unwrap()
            .iter()
            .any(|t| t.name == "patch_flow")
    );
    assert!(
        wormation_db::api_tokens::revoke(&pool, tenant, user, false, grant.id)
            .await
            .unwrap()
    );
    assert!(
        replica
            .call_tool(tool("get_flow", json!({"id":id})))
            .await
            .is_err()
    );
    sqlx::query("UPDATE api_tokens SET expires_at=now() WHERE tenant_id=$1 AND user_id=$2")
        .bind(tenant)
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        second
            .call_tool(tool("get_flow", json!({"id":id})))
            .await
            .is_err()
    );
    for server in servers {
        server.abort()
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn scoped_mcp_roundtrip(pool: PgPool) {
    // Keep the large roundtrip future off the SQLx test runner's stack.
    Box::pin(check_scoped_mcp_roundtrip(pool)).await;
}

async fn check_scoped_mcp_roundtrip(pool: PgPool) {
    sqlx::query("INSERT INTO tenants (slug, name) VALUES ('other', 'Other')")
        .execute(&pool)
        .await
        .unwrap();
    let owner = user(&pool, "default").await;
    let other = user(&pool, "other").await;
    let (writer, issued) = api_tokens::issue(
        &pool,
        &owner,
        "writer",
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
    assert!(writer.starts_with("wmt_"));
    let (reader, reader_record) = api_tokens::issue(
        &pool,
        &other,
        "service reader",
        true,
        [Scope::FlowsRead].into(),
        None,
    )
    .await
    .unwrap();
    assert!(reader.starts_with("wmt_"));
    // Simulate a service token stored before the prefix change. Exercise it
    // through both bearer authentication and the MCP reader below.
    let legacy = reader.replacen("wmt_", "rmt_", 1);
    sqlx::query("UPDATE api_tokens SET token_hash=$1 WHERE tenant_id=$2 AND id=$3")
        .bind(wormation_auth::token_hash(&legacy))
        .bind(other.tenant_id)
        .bind(reader_record.id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        wormation_auth::authenticate(&pool, &reader)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        wormation_auth::authenticate(&pool, &legacy)
            .await
            .unwrap()
            .is_some()
    );
    let (admin, _) = api_tokens::issue(
        &pool,
        &owner,
        "environment admin",
        false,
        [Scope::Admin, Scope::FlowsWrite, Scope::FlowsRead].into(),
        None,
    )
    .await
    .unwrap();
    wormation_app::environments::create(&pool, other.tenant_id, other.user_id, "other_only", false)
        .await
        .unwrap();
    let mut registry = Registry::with_builtins(&BuiltinOptions::default());
    wormation_integrations::register(
        &mut registry,
        pool.clone(),
        Default::default(),
        &Default::default(),
    );
    let commerce = std::env::var_os("WORMATION_TEST_COMMERCE_WASM");
    if let Some(path) = &commerce {
        let runtime =
            wormation_plugin_host::Runtime::new(Default::default(), Default::default(), None)
                .unwrap();
        runtime
            .register_component(
                &mut registry,
                &std::fs::read(path).unwrap(),
                &Default::default(),
            )
            .unwrap();
    }
    let router = wormation_mcp::router(
        pool.clone(),
        registry,
        RunEvents::start(pool.clone()),
        vec![],
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let transport = |token: String| {
        StreamableHttpClientTransport::with_client(
            reqwest::Client::new(),
            StreamableHttpClientTransportConfig::with_uri(url.clone()).auth_header(token),
        )
    };
    let writer_client = ().serve(transport(writer.clone())).await.unwrap();
    let reader_client = ().serve(transport(legacy)).await.unwrap();
    let range = json!({"from":"2024-02-29T23:50:00Z","to":"2024-03-01T00:10:00Z"});
    let stats = || tool("get_execution_statistics", range.clone());
    assert!(reader_client.call_tool(stats()).await.failed());
    assert!(
        reader_client
            .call_tool(tool("list_executions", range.clone()))
            .await
            .failed()
    );
    let detail = writer_client
        .call_tool(stats())
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let list = writer_client
        .call_tool(tool("list_executions", range))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(list["summary"], detail["summary"]);
    assert_eq!(detail["days"].as_array().unwrap().len(), 2);
    assert!(detail.get("executions").is_none());
    let example: Value = serde_json::from_str(include_str!(
        "../../../examples/node-smoke-tests/fixtures/49-map-fields-v2.json"
    ))
    .unwrap();
    let config = &example["flows"][0]["definition"]["nodes"][2]["config"];
    let preview=reader_client.call_tool(tool("preview_mapping",json!({"config":config,"rows":[{"email":"  Ada@EXAMPLE.org ","tags":" Red, Blue ","id":"007"}]}))).await.unwrap().structured_content.unwrap();
    assert_eq!(
        preview["rows"],
        json!([{"value":{"contact":{"email":"ada@example.org"},"tags":["red","blue"],"customerId":"007"}}])
    );
    let admin_client = ().serve(transport(admin)).await.unwrap();
    sqlx::query("UPDATE github_topic_cache SET pages=jsonb_build_array(jsonb_build_object('repos', '[[123,\"org/example\",\"demo\"]]'::jsonb,
        'validated',floor(extract(epoch FROM now()))::bigint,'more',false,'partial',false))").execute(&pool).await.unwrap();
    sqlx::query("UPDATE curated_plugin_cache SET generation=1,validated_at=now(),catalog=$1")
        .bind(json!({"schema":1,
            "rules":[{"id":"tested-release","level":"bronze","title":"Passed the release test"}],
            "plugins":[{"package":"demo","name":"Demo","summary":"Create records","category":"other",
                "kind":"plugin","repository":"org/example","repositoryId":123,"level":"gold",
                "tested":{"tag":"v1.2.0","bundleSha256":"a".repeat(64),"wormation":"0.65.0","date":"2026-12-25"},
                "checks":[{"rule":"tested-release","status":"done"}]}]}))
        .execute(&pool)
        .await
        .unwrap();
    let curated = |args| tool("list_curated_plugins", args);
    assert!(
        writer_client
            .call_tool(curated(json!({})))
            .await
            .tool_error()
            .to_string()
            .contains("admin")
    );
    let list = admin_client
        .call_tool(curated(json!({"query":"demo RECORDS"})))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(list["plugins"][0]["quality"], "gold");
    assert_eq!(list["plugins"][0]["tag"], "v1.2.0");
    let entry = admin_client
        .call_tool(curated(json!({"package":"demo"})))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(entry["checks"][0]["title"], "Passed the release test");
    let browse = || tool("browse_github_plugins", json!({"query":"demo"}));
    assert!(
        writer_client
            .call_tool(browse())
            .await
            .tool_error()
            .to_string()
            .contains("admin")
    );
    let page = admin_client
        .call_tool(browse())
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(page["results"]["repos"][0][1], "org/example");
    let instance = wormation_db::Uuid::new_v4();
    sqlx::query(
        "INSERT INTO plugin_marketplace_instances(tenant_id,id,name,provider,base_url,enabled) \
         VALUES($1,$2,'Forge','forgejo','https://forge.example',true)",
    )
    .bind(owner.tenant_id)
    .bind(instance)
    .execute(&pool)
    .await
    .unwrap();
    let request_instance = || {
        tool(
            "browse_instance_plugins",
            json!({"instance_id":instance.to_string()}),
        )
    };
    assert!(writer_client.call_tool(request_instance()).await.failed());
    let instance_listing = admin_client
        .call_tool(request_instance())
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let instance_read = || {
        tool(
            "get_marketplace_plugin_listing",
            json!({"listing_id":instance_listing["listing_id"]}),
        )
    };
    let claim = wormation_db::marketplace::claim(&pool)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claim.request["Browse"]["page"], 0);
    let result = json!({
        "search":{"repos":[[42,"org/plugin","desc"]],"partial":false,"more":true,"truncated":false},
        "browse":true
    });
    assert!(
        wormation_db::marketplace::finish(&pool, &claim, Some(result), None, None)
            .await
            .unwrap()
    );
    let listed = admin_client
        .call_tool(instance_read())
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(listed["repositories"][0]["name"], "org/plugin");
    assert_eq!(listed["repositories"][0]["installed"], false);
    assert_eq!(listed["more"], true);
    assert_eq!(listed["source"]["name"], "Forge");
    assert_eq!(listed["source"]["provider"], "forgejo");
    let credential = wormation_db::Uuid::new_v4();
    sqlx::query(
        "INSERT INTO credentials(id,tenant_id,name,type,sealed_fields,key_id,public_meta) \
         VALUES($1,$2,'GitHub public','githubApi','{}','test','{\"baseUrl\":\"https://api.github.com\"}')",
    )
    .bind(credential)
    .bind(owner.tenant_id)
    .execute(&pool)
    .await
    .unwrap();
    let search_revision = wormation_db::marketplace::github::bind(
        &pool,
        owner.tenant_id,
        owner.user_id.unwrap(),
        Some(credential),
        0,
    )
    .await
    .unwrap()
    .unwrap();
    let public_request = || {
        tool(
            "browse_public_github_plugins",
            json!({"expected_revision":search_revision}),
        )
    };
    assert!(writer_client.call_tool(public_request()).await.failed());
    let public_listing = admin_client
        .call_tool(public_request())
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let public_claim = wormation_db::marketplace::claim(&pool)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(public_claim.request["PublicGithub"]["browse"], true);
    assert_eq!(
        public_claim.request["PublicGithub"]["revision"],
        search_revision
    );
    let public_result = json!({
        "search":{"repos":[[7,"org/public","desc"]],"partial":false,"more":false,"truncated":false},
        "browse":true
    });
    assert!(
        wormation_db::marketplace::finish(&pool, &public_claim, Some(public_result), None, None)
            .await
            .unwrap()
    );
    let public_read = admin_client
        .call_tool(tool(
            "get_marketplace_plugin_listing",
            json!({"listing_id":public_listing["listing_id"]}),
        ))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(public_read["repositories"][0]["name"], "org/public");
    assert_eq!(public_read["source"]["kind"], "github");
    assert_eq!(public_read["source"]["public"], true);
    let lookup = || tool("open_github_plugin", json!({"repository":"org/example"}));
    assert!(writer_client.call_tool(lookup()).await.failed());
    let listing = admin_client
        .call_tool(lookup())
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let read = || tool("get_github_plugin_listing", listing.clone());
    assert!(reader_client.call_tool(read()).await.failed());
    let pending = admin_client
        .call_tool(read())
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(pending["ready"], false);
    let claim = wormation_db::marketplace::claim(&pool)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claim.request["Github"]["repository"], "org/example");
    assert_eq!(claim.request["Github"]["allow_cached"], false);
    let result = json!({"github_update":{"stable":"2.0.0"},"releases":[]});
    assert!(
        wormation_db::marketplace::finish(&pool, &claim, Some(result), None, None)
            .await
            .unwrap()
    );
    let ready = admin_client
        .call_tool(read())
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(ready["listing"]["github_update"]["stable"], "2.0.0");
    let policy = admin_client
        .call_tool(tool("get_retention", json!({})))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(policy["legacy"], true);
    let adopt = json!({"revision":policy["revision"],"adopt":true,"changes":{"successDays":"30"}});
    assert!(
        reader_client
            .call_tool(tool("update_retention", adopt.clone()))
            .await
            .failed()
    );
    let changed = admin_client
        .call_tool(tool("update_retention", adopt.clone()))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(changed["effective"]["successDays"], "30");
    assert_eq!(changed["effective"]["failureCount"], "100");
    assert!(
        admin_client
            .call_tool(tool("update_retention", adopt))
            .await
            .failed()
    );
    {
        use base64::{Engine, engine::general_purpose::STANDARD};
        let sample = include_bytes!("../../../examples/agent-skills/SKILL.md");
        let preview = reader_client
            .call_tool(tool(
                "agent_library",
                json!({"operation":"preview_upload","filename":"SKILL.md","content_base64":STANDARD.encode(sample)}),
            ))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        assert_eq!(preview["name"], "triage-ticket");
        assert_eq!(preview["omitted"], json!([]));
        assert_eq!(preview["ignored"], json!([]));
        let body = format!(
            "---\nname: preview\ndescription: Support\n---\n{}end",
            "x".repeat(14000)
        );
        let mut input = json!({"operation":"preview_upload","filename":"SKILL.md","content_base64":STANDARD.encode(body)});
        let mut instructions = String::new();
        for _ in 0..10 {
            let part = reader_client
                .call_tool(tool("agent_library", input.clone()))
                .await
                .unwrap()
                .structured_content
                .unwrap();
            assert!(part.to_string().len() <= 8192);
            instructions.push_str(part["instructions"].as_str().unwrap_or_default());
            if part["next_cursor"].is_null() {
                break;
            }
            input["cursor"] = part["next_cursor"].clone();
        }
        assert_eq!(instructions, format!("{}end", "x".repeat(14000)));
    }
    let draft = json!({"operation":"save","name":"support","description":"Handle support tickets",
        "instructions":"Look up the order.","aliases":["lookup"]});
    assert!(
        reader_client
            .call_tool(tool("agent_library", draft.clone()))
            .await
            .failed()
    );
    let saved = writer_client
        .call_tool(tool("agent_library", draft))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let published = writer_client
        .call_tool(tool(
            "agent_library",
            json!({
                "operation":"publish","name":"support","id":saved["id"]
            }),
        ))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(published["revision"], 1);
    let history = writer_client
        .call_tool(tool(
            "agent_library",
            json!({
                "operation":"history","id":published["id"]
            }),
        ))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(history["skills"][0]["id"], saved["id"]);
    assert_eq!(history["skills"][1]["id"], published["id"]);
    assert!(writer_client.call_tool(tool("agent_library",json!({
        "operation":"publish","name":"support","id":saved["id"],"version":saved["version"]
    }))).await.failed());
    let get = json!({"operation":"get","id":published["id"]});
    assert!(
        reader_client
            .call_tool(tool("agent_library", get.clone()))
            .await
            .failed()
    );
    writer_client
        .call_tool(tool(
            "agent_library",
            json!({"operation":"archive","name":"support"}),
        ))
        .await
        .unwrap();
    let listed = writer_client
        .call_tool(tool("agent_library", json!({"operation":"list"})))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(listed["skills"], json!([]));
    let pinned = writer_client
        .call_tool(tool("agent_library", get))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(pinned["instructions"], "Look up the order.");
    assert!(
        reader_client
            .call_tool(tool(
                "agent_library",
                json!({
                    "operation":"restore","name":"support"
                })
            ))
            .await
            .failed()
    );
    writer_client
        .call_tool(tool(
            "agent_library",
            json!({
                "operation":"restore","name":"support"
            }),
        ))
        .await
        .unwrap();
    let directory = writer_client
        .call_tool(tool(
            "agent_library",
            json!({
                "operation":"directory","search":"tickets"
            }),
        ))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(directory["skills"][0]["latest"], 1);
    assert_eq!(directory["skills"][0]["changed"], false);
    let folder = json!({"operation":"save_folder","name":"Tickets"});
    assert!(
        reader_client
            .call_tool(tool("agent_library", folder.clone()))
            .await
            .failed()
    );
    let folder = writer_client
        .call_tool(tool("agent_library", folder))
        .await
        .unwrap()
        .structured_content
        .unwrap()["folder"]["id"]
        .clone();
    writer_client
        .call_tool(tool(
            "agent_library",
            json!({"operation":"move","name":"support","folder_id":folder}),
        ))
        .await
        .unwrap();
    let filed = writer_client
        .call_tool(tool(
            "agent_library",
            json!({"operation":"directory","folder_id":folder}),
        ))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(filed["skills"][0]["folder_path"], json!(["Tickets"]));
    let folders = writer_client
        .call_tool(tool("agent_library", json!({"operation":"folders"})))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(folders["folders"][0]["has_contents"], true);
    let delete = json!({"operation":"delete_folder","folder_id":folder});
    assert!(
        writer_client
            .call_tool(tool("agent_library", delete.clone()))
            .await
            .failed()
    );
    writer_client
        .call_tool(tool(
            "agent_library",
            json!({"operation":"move","name":"support"}),
        ))
        .await
        .unwrap();
    writer_client
        .call_tool(tool("agent_library", delete))
        .await
        .unwrap();
    let denied = writer_client
        .call_tool(tool("create_environment", json!({"name":"qa"})))
        .await
        .tool_error();
    assert!(denied.to_string().contains("admin"), "{denied}");
    admin_client
        .call_tool(tool("create_environment", json!({"name":"qa"})))
        .await
        .unwrap();
    let names = writer_client
        .call_tool(tool("list_environments", json!({})))
        .await
        .unwrap();
    assert_eq!(
        names.structured_content.unwrap()["names"],
        json!(["default", "qa"])
    );
    admin_client
        .call_tool(tool(
            "set_environment_variable",
            json!({"environment":"qa", "name":"region", "value_json":"null", "create_only":true}),
        ))
        .await
        .unwrap();
    let variables = writer_client
        .call_tool(tool(
            "list_environment_variables",
            json!({"environment":"qa"}),
        ))
        .await
        .unwrap();
    assert_eq!(
        variables.structured_content.unwrap()["variables"],
        json!([{"environment":"qa","name":"region","value":null}])
    );
    let key = json!({"scope":{"live":false},"name":"flag"});
    let denied = writer_client
        .call_tool(tool(
            "set_workflow_variable",
            json!({"scope":{"live":false},"name":"flag","value_json":"true"}),
        ))
        .await
        .tool_error();
    assert!(denied.to_string().contains("admin"));
    let created = admin_client
        .call_tool(tool(
            "set_workflow_variable",
            json!({"scope":{"live":false},"name":"flag","value_json":"false"}),
        ))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let page = admin_client
        .call_tool(tool(
            "list_workflow_variables",
            json!({"scope":{"live":false}}),
        ))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(page["entries"][0]["kind"], "boolean");
    assert!(page["entries"][0].get("value").is_none());
    let flag = admin_client
        .call_tool(tool("get_workflow_variable", key))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(flag["value"], false);
    admin_client
        .call_tool(tool(
            "delete_workflow_variable",
            json!({"scope":{"live":false},"name":"flag","revision":created["revision"]}),
        ))
        .await
        .unwrap();
    {
        use wormation_app::packages;
        let nodes = Registry::with_builtins(&BuiltinOptions::default());
        let release = packages::install(
            &pool,
            &nodes,
            owner.tenant_id,
            include_str!(
                "../../../examples/node-smoke-tests/fixtures/48-echo.wormation-package.json"
            ),
            packages::Bindings {
                environment: "default".into(),
                credentials: vec![],
                skill_choices: Default::default(),
            },
            owner.user_id,
        )
        .await
        .unwrap()
        .release;
        let mut draft = packages::seed(
            &pool,
            &nodes,
            owner.tenant_id,
            &release.package,
            &release.version,
            owner.user_id,
        )
        .await
        .unwrap();
        draft.draft.entries.get_mut("echo").unwrap().title = "Renamed".into();
        packages::save_draft(
            &pool,
            owner.tenant_id,
            &release.package,
            draft.revision,
            draft.draft,
        )
        .await
        .unwrap();
        let mut target = json!(release);
        assert!(
            reader_client
                .call_tool(tool("review_package_update", target.clone()))
                .await
                .failed()
        );
        let checked = admin_client
            .call_tool(tool("review_package_update", target.clone()))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        assert_eq!(checked["entry_changes"], json!(["echo: changed title"]));
        target["bindings"] = checked["suggested"].clone();
        let denied = admin_client
            .call_tool(tool(
                "update_package",
                json!({"target":target,"revision":checked["revision"]}),
            ))
            .await
            .tool_error();
        assert!(denied.contains("entry points changed"), "{denied}");
        let mut restricted = target.clone();
        restricted["bindings"]["credentials"] = json!([{
            "alias":"Orders","kind":"httpBearer","credential":Uuid::new_v4()
        }]);
        let denied = writer_client
            .call_tool(tool(
                "update_package",
                json!({"target":restricted, "revision":checked["revision"]}),
            ))
            .await
            .tool_error();
        assert!(denied.contains("credentials:read"), "{denied}");
        let history = admin_client
            .call_tool(tool("list_package_deployments", json!(release)))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        assert_eq!(history["deployments"].as_array().unwrap().len(), 1);
        let dependencies = writer_client
            .call_tool(tool("review_package_dependencies", json!(release)))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        assert_eq!(dependencies["counts"], json!({}));
        // The environment admin token lacks run read scope.
        assert!(
            admin_client
                .call_tool(tool("review_package_dependencies", json!(release)))
                .await
                .failed()
        );
        let mut cleanup = json!(release);
        cleanup["run_ids"] = json!([Uuid::new_v4()]);
        cleanup["confirm"] = json!(true);
        cleanup["ignore_retention"] = json!(true);
        assert!(
            writer_client
                .call_tool(tool("clean_up_package_executions", cleanup))
                .await
                .failed()
        );
        for filter in [json!({}), json!({"hide_unused":true})] {
            let page = admin_client
                .call_tool(tool("list_package_releases", filter))
                .await
                .unwrap()
                .structured_content
                .unwrap();
            assert_eq!(page["releases"][0]["release"], json!(release));
            assert_eq!(page["hidden_count"], 0);
        }
        let receiver: Uuid = sqlx::query_scalar(
            "INSERT INTO tenants (slug, name) VALUES ('receiver', 'Receiver') RETURNING id",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        let artifact = packages::export(&pool, owner.tenant_id, &release.package, &release.version)
            .await
            .unwrap();
        packages::install(
            &pool,
            &nodes,
            receiver,
            &artifact,
            packages::Bindings {
                environment: "default".into(),
                credentials: vec![],
                skill_choices: Default::default(),
            },
            None,
        )
        .await
        .unwrap();
        let copy = packages::seed(
            &pool,
            &nodes,
            receiver,
            &release.package,
            &release.version,
            None,
        )
        .await
        .unwrap();
        let read = writer_client
            .call_tool(tool(
                "manage_package_draft",
                json!({
                    "operation":{"action":"read","package":release.package}
                }),
            ))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        let discard = |token: &Value| {
            tool(
                "discard_package_draft",
                json!({
                    "package":release.package,"discard_token":token,"confirm":true
                }),
            )
        };
        assert!(
            writer_client
                .call_tool(discard(&json!(copy.discard_token)))
                .await
                .failed()
        );
        let result = writer_client
            .call_tool(discard(&read["discard_token"]))
            .await
            .unwrap();
        assert_eq!(
            result.structured_content.unwrap()["has_installed_release"],
            true
        );
        assert_eq!(
            packages::get_draft(&pool, receiver, &release.package)
                .await
                .unwrap()
                .discard_token,
            copy.discard_token
        );
        assert_eq!(
            packages::export(&pool, receiver, &release.package, &release.version)
                .await
                .unwrap(),
            artifact
        );
    }
    admin_client.cancel().await.unwrap();
    let empty = reader_client
        .call_tool(tool("list_package_releases", json!({})))
        .await
        .unwrap();
    assert_eq!(empty.structured_content.unwrap()["releases"], json!([]));
    let denied = reader_client
        .call_tool(tool(
            "manage_package_draft",
            json!({"operation":{"action":"list"}}),
        ))
        .await
        .tool_error();
    assert!(denied.to_string().contains("flows:write"), "{denied}");
    let draft = writer_client.call_tool(tool("manage_package_draft", json!({
        "operation":{"action":"save", "package":"smoke/orders", "expected_revision":0, "manifest":{"title":"Orders"}}
    }))).await.unwrap();
    let draft = draft.structured_content.unwrap();
    assert_eq!(draft["package"], "smoke/orders");
    let drafts = writer_client
        .call_tool(tool("list_library_drafts", json!({"search":"ORDERS"})))
        .await
        .unwrap();
    let row = &drafts.structured_content.unwrap()["drafts"][0];
    assert_eq!(row["package_name"], "smoke/orders");
    assert_eq!(row["has_installed_release"], false);
    let read = writer_client
        .call_tool(tool(
            "manage_package_draft",
            json!({
                "operation":{"action":"read", "package":"smoke/orders"}
            }),
        ))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(read["discard_token"], draft["discard_token"]);
    let discard = |token: &Value, confirm: bool| {
        tool(
            "discard_package_draft",
            json!({
                "package":"smoke/orders", "discard_token":token, "confirm":confirm
            }),
        )
    };
    let token = &read["discard_token"];
    assert!(reader_client.call_tool(discard(token, true)).await.failed());
    assert!(
        writer_client
            .call_tool(discard(token, false))
            .await
            .failed()
    );
    assert!(
        writer_client
            .call_tool(discard(&json!("invalid"), true))
            .await
            .failed()
    );
    let discarded = writer_client.call_tool(discard(token, true)).await.unwrap();
    assert_eq!(
        discarded.structured_content.unwrap()["has_installed_release"],
        false
    );
    assert!(writer_client.call_tool(discard(token, true)).await.failed());
    let denied = reader_client
        .call_tool(tool("list_library_drafts", json!({})))
        .await
        .tool_error();
    assert!(denied.to_string().contains("flows:write"), "{denied}");
    let catalog = reader_client
        .call_tool(tool("list_library_packages", json!({})))
        .await
        .unwrap();
    assert_eq!(catalog.structured_content.unwrap()["packages"], json!([]));
    let resources = writer_client.list_all_resources().await.unwrap();
    assert_eq!(resources[0].uri, "wormation://docs/expressions");
    assert!(resources.iter().any(|r| r.uri == "wormation://examples"));
    assert!(
        !resources
            .iter()
            .any(|r| r.uri == "wormation://context/credentials")
    );
    let read = async |uri: String| {
        let result = writer_client
            .read_resource(ReadResourceRequestParams::new(uri))
            .await
            .unwrap();
        let ResourceContents::TextResourceContents { text, .. } = &result.contents[0] else {
            panic!()
        };
        serde_json::from_str::<Value>(text).unwrap()
    };
    let nodes = read("wormation://nodes".into()).await;
    let more = read(nodes["next_uri"].as_str().unwrap().into()).await;
    assert_ne!(more["node_types"], nodes["node_types"]);
    assert_eq!(
        read("wormation://nodes/core.set/versions".into()).await["node_types"][0]["type"],
        "core.set"
    );
    assert_eq!(
        read("wormation://context/subflows".into()).await["subflows"],
        json!([])
    );
    assert!(
        writer_client
            .read_resource(ReadResourceRequestParams::new(
                "wormation://context/credentials"
            ))
            .await
            .is_err()
    );
    let starter = read("wormation://nodes/integration.postgres/starter".into()).await;
    assert_eq!(starter["operation"]["type"], "integration.postgres");
    assert_eq!(
        starter["operation"]["config"]["credential"],
        json!(Uuid::nil())
    );
    if commerce.is_some() {
        let commerce = read("wormation://nodes/adobecommerce.api/starter".into()).await;
        assert_eq!(commerce["operation"]["config"]["operation"], "product.list");
        let details = writer_client
            .call_tool(tool(
                "describe_node_type",
                json!({"type":"adobecommerce.api","config":{"operation":"order.get"}}),
            ))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        assert_eq!(
            details["starter"]["operation"]["config"]["operation"],
            "order.get"
        );
        assert!(
            details["starter"]["operation"]["config"]
                .get("returnAll")
                .is_none()
        );
    }
    let docs = writer_client
        .call_tool(tool("search_documentation", json!({"query":"retries"})))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert!(
        docs["articles"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["topic"] == "error-handling")
    );
    let matches = writer_client
        .call_tool(tool(
            "find_flow_examples",
            json!({"node_type":"core.switch"}),
        ))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(
        matches,
        read("wormation://nodes/core.switch/examples".into()).await
    );
    let example = writer_client
        .call_tool(tool("get_flow_example", json!({"id":"conditional"})))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(
        example,
        read("wormation://examples/conditional".into()).await
    );
    writer_client
        .call_tool(tool(
            "validate_flow",
            json!({"definition":example["definition"]}),
        ))
        .await
        .unwrap();
    for uri in [resources[0].uri.as_str(), "rustmation://docs/expressions"] {
        let result = writer_client
            .read_resource(ReadResourceRequestParams::new(uri))
            .await
            .unwrap();
        let [
            ResourceContents::TextResourceContents {
                uri: returned_uri,
                text,
                ..
            },
        ] = result.contents.as_slice()
        else {
            panic!("expected the expression guide");
        };
        assert_eq!(returned_uri, uri);
        assert!(text.contains("Functions:"));
    }
    let nonexistent = wormation_db::Uuid::new_v4();
    for (name, args) in [
        (
            "begin_database_catalog",
            json!({"credential_id": nonexistent}),
        ),
        ("get_database_catalog", json!({"id": nonexistent})),
    ] {
        // The flow writer deliberately has no credential access.
        let error = writer_client.call_tool(tool(name, args)).await.tool_error();
        assert!(error.to_string().contains("credentials:read"), "{error}");
    }
    let discover = async |name, args| {
        writer_client
            .call_tool(tool(name, args))
            .await
            .unwrap()
            .structured_content
            .unwrap()
    };
    let page = discover("list_node_types", json!({"query":"CORE.","limit":1})).await;
    assert_eq!(page["next_offset"], 1);
    let next = discover(
        "list_node_types",
        json!({"query":"core.","limit":1,"offset":page["next_offset"]}),
    )
    .await;
    assert_ne!(page["node_types"], next["node_types"]);
    let empty = discover("list_node_types", json!({"query":"no-such-kind-test"})).await;
    assert_eq!(empty["node_types"], json!([]));
    assert!(empty["next_offset"].is_null());
    assert!(
        writer_client
            .call_tool(tool("describe_node_type", json!({"type":"core.missing"})))
            .await
            .failed()
    );
    let switch = discover(
        "describe_node_type",
        json!({"type":"core.switch","config":{"rules":[{},{}],"fallback":true}}),
    )
    .await;
    assert_eq!(switch["outputs"], json!(["0", "1", "fallback"]));
    let check = discover(
        "describe_node_type",
        json!({
            "type":"core.internal_table","behavior_version":3,"config":{"operation":"exists"}
        }),
    )
    .await;
    assert_eq!(check["outputs"], json!(["true", "false"]));
    assert!(writer_client.call_tool(tool("describe_node_type",json!({
        "type":"core.internal_table","behavior_version":2,"config":{"operation":"exists"}
    }))).await.failed());
    let filter = json!({"operation":"exists","existsOutput":"filter","passWhen":"notExists"});
    let check = discover(
        "describe_node_type",
        json!({"type":"core.internal_table","behavior_version":4,"config":filter}),
    )
    .await;
    assert_eq!(check["outputs"], json!(["main"]));
    assert!(
        writer_client
            .call_tool(tool(
                "describe_node_type",
                json!({"type":"core.internal_table","behavior_version":3,"config":filter}),
            ))
            .await
            .failed()
    );
    let descriptor = discover(
        "describe_node_type",
        json!({"type":"core.loop","behavior_version":2}),
    )
    .await;
    for config in descriptor["configExamples"].as_array().unwrap() {
        let resolved = discover(
            "describe_node_type",
            json!({"type":"core.loop","behavior_version":2,"config":config}),
        )
        .await;
        assert_eq!(resolved["behaviorVersion"], 2);
        assert_eq!(resolved["outputs"], json!(["main", "body"]));
    }
    let merge = discover(
        "describe_node_type",
        json!({"type":"core.merge","config":{"mode":"append","inputCount":3}}),
    )
    .await;
    assert_eq!(merge["inputs"], json!(["input1", "input2", "input3"]));
    let child=discover("create_flow",json!({"name":"Callable child","operations":[
        {"op":"remove_node","node":"start"},
        {"op":"add_node","type":"trigger.subflow","id":"child","config":{"description":"Echo input","inputSchema":{"type":"object","properties":{"sku":{"type":"string"}},"required":["sku"]}}}
    ]})).await;
    discover(
        "publish_flow",
        json!({"id":child["id"],"draft_version":child["draft_version"]}),
    )
    .await;
    sqlx::query("UPDATE tenants SET timezone='Europe/Berlin' WHERE id=$1")
        .bind(owner.tenant_id)
        .execute(&pool)
        .await
        .unwrap();
    let review = discover("get_flow", json!({"id":child["id"]})).await;
    assert_eq!(review["settings"]["timezone"], "tenant");
    assert_eq!(review["published_timezone"], "UTC");
    assert_eq!(review["effective_timezone"], "Europe/Berlin");
    let preview = discover("preview_mapping", json!({
        "timezone": "tenant",
        "config": {"version":2, "rules":[{"expr":"{{ $json.date.toDateString() }}","to":["day"]}]},
        "rows":[{"date":"2026-07-01T22:30:45Z"}]
    })).await;
    assert_eq!(preview["rows"][0]["value"]["day"], "2026-07-02");
    let published = discover("publish_flow", json!({
        "id": child["id"], "draft_version": child["draft_version"],
        "published_version": child["draft_version"], "expected_timezone": review["effective_timezone"]
    })).await;
    assert_eq!(published["published_version"], 2);
    sqlx::query("UPDATE tenants SET timezone='UTC' WHERE id=$1")
        .bind(owner.tenant_id)
        .execute(&pool)
        .await
        .unwrap();
    let contracts = read("wormation://context/subflows".into()).await;
    assert_eq!(contracts["subflows"][0]["id"], child["id"]);
    assert_eq!(
        contracts["subflows"][0]["inputSchema"]["required"],
        json!(["sku"])
    );
    let guide = discover("get_flow_authoring_guide", json!({})).await;
    let examples = &guide["examples"];
    let found = discover("list_node_types", examples["list_node_types"].clone()).await;
    assert!(
        found["node_types"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["type"] == "core.set")
    );
    let schema = discover("describe_node_type", examples["describe_node_type"].clone()).await;
    assert_eq!(schema["configSchema"]["fields"][0]["name"], "assignments");
    discover("validate_flow", examples["validate_flow"].clone()).await;
    let draft = discover("create_flow", examples["create_flow"].clone()).await;
    let mut edit = examples["patch_flow"].clone();
    edit["id"] = draft["id"].clone();
    edit["expected_draft_version"] = draft["draft_version"].clone();
    discover("patch_flow", edit).await;
    let edited = discover("get_flow", json!({"id":draft["id"]})).await;
    assert_eq!(
        edited["nodes"][1]["config"]["assignments"][0]["value"],
        "Welcome"
    );
    assert_eq!(edited["edges"][0]["to"], "greet");
    let screen = discover("describe_node_type", json!({"type":"core.screenText"})).await;
    let field = &screen["configSchema"]["fields"][0];
    assert_eq!(field["widget"], "screenTextRules");
    assert_eq!(field["runtimeExpression"], false);
    let mut rules = field["examples"].clone();
    rules[0]["pattern"] = json!(r"case-\d+");
    for value in [rules.clone(), json!(rules.to_string())] {
        let created = discover("create_flow", json!({
            "name":"Screen tickets",
            "operations":[
                {"op":"add_node","type":"core.screenText","id":"screen","config":{"rules":value}},
                {"op":"connect","from":"start","to":"screen","from_port":"main","to_port":"main"}
            ]
        })).await;
        let saved = discover("get_flow", json!({"id":created["id"]})).await;
        assert_eq!(saved["nodes"][1]["config"]["rules"], value);
        assert_eq!(saved["edges"][0]["to"], "screen");
    }
    let mut node_types = Vec::new();
    let mut offset = json!(0);
    while !offset.is_null() {
        let page = budget::parts(
            &writer_client,
            "list_node_types",
            json!({ "offset": offset }),
        )
        .await;
        node_types.extend(budget::joined(&page, "/node_types"));
        offset = page.last().unwrap()["next_offset"].clone();
    }
    assert!(node_types.iter().any(|entry| entry["type"] == "core.faker"));
    for kind in ["core.parseDocument", "core.writeDocument"] {
        assert!(node_types.iter().any(|entry| entry["type"] == kind));
        let details = writer_client
            .call_tool(tool("describe_node_type", json!({"type": kind})))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        let format = &details["configSchema"]["fields"][0];
        assert_eq!(format["name"], "format");
        assert_eq!(format["options"].as_array().unwrap().len(), 5);
    }
    let faker = writer_client
        .call_tool(tool("describe_node_type", json!({"type": "core.faker"})))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let fields = faker["configSchema"]["fields"].as_array().unwrap();
    let generators = fields
        .iter()
        .find(|field| field["name"] == "fields")
        .unwrap()["generators"]
        .as_array()
        .unwrap();
    assert_eq!(generators.len(), 34);
    for kind in [
        "core.parseJson",
        "core.parseYaml",
        "core.parseXml",
        "core.parseHtml",
        "core.parseCss",
    ] {
        let entry = node_types
            .iter()
            .find(|entry| entry["type"] == kind)
            .unwrap();
        assert_eq!(entry["category"], "Data");
        let details = writer_client
            .call_tool(tool("describe_node_type", json!({"type": kind})))
            .await
            .unwrap();
        let details = serde_json::to_value(details).unwrap();
        let text = &details["structuredContent"]["configSchema"]["fields"][0];
        assert_eq!(text["name"], "text");
        assert_eq!(text["expression"], true);
    }
    for kind in [
        "ai.chat",
        "ai.extract",
        "ai.classify",
        "ai.yesNo",
        "ai.decide",
        "ai.agent",
        "ai.embed",
    ] {
        let reply = writer_client
            .call_tool(tool("describe_node_type", json!({"type":kind})))
            .await
            .unwrap();
        let reply = serde_json::to_value(reply).unwrap();
        let field = &reply["structuredContent"]["credentials"][0];
        assert_eq!(field["field"], "credential");
        let types = field["types"].as_array().unwrap();
        assert!(types.contains(&json!("opperApi")) && types.contains(&json!("openRouterApi")));
    }
    let reply = writer_client.call_tool(tool("create_flow", json!({
        "name":"Test","operations":[{"op":"add_node","type":"core.set","id":"set","after":"start"}],
    }))).await.unwrap();
    let reply = serde_json::to_value(reply).unwrap();
    let flow = reply["structuredContent"]["id"].as_str().expect("flow ID");
    let catalog = reader_client
        .call_tool(tool("list_flow_icon_choices", json!({"search":"👩‍💻"})))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert!(
        catalog["icon_choices"]
            .as_array()
            .unwrap()
            .contains(&json!("emoji:👩‍💻"))
    );
    let icon = json!({"id":flow,"change":{"action":"set","id":"emoji:👩‍💻"}});
    assert!(
        reader_client
            .call_tool(tool("update_flow_icon", icon.clone()))
            .await
            .tool_error()
            .to_string()
            .contains("flows:write")
    );
    writer_client
        .call_tool(tool("update_flow_icon", icon))
        .await
        .unwrap();
    let detail = writer_client
        .call_tool(tool("get_flow", json!({"id":flow})))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(detail["flow"]["icon"], "emoji:👩‍💻");
    assert_eq!(detail["flow"]["draft_version"], 1);
    let folder = writer_client
        .call_tool(tool("save_flow_folder", json!({"name": "Orders"})))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    writer_client
        .call_tool(tool(
            "move_flow",
            json!({"id":flow,"folder_id":folder["id"]}),
        ))
        .await
        .unwrap();
    writer_client
        .call_tool(tool(
            "update_flow_tags",
            json!({"id":flow,"expected_draft_version":1,"tags":["order"]}),
        ))
        .await
        .unwrap();
    let result = writer_client
        .call_tool(tool(
            "list_flows",
            json!({"filters":{"tags":["order"],"activity":"never"}}),
        ))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(result["flows"][0]["id"], flow);
    assert_eq!(result["flows"][0]["icon"], "emoji:👩‍💻");
    assert_eq!(result["flows"][0]["folder_id"], folder["id"]);
    assert!(
        reader_client
            .call_tool(tool("move_flows", json!({"ids":[flow]})))
            .await
            .tool_error()
            .to_string()
            .contains("flows:write")
    );
    let result = writer_client
        .call_tool(tool("move_flows", json!({"ids":[flow]})))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(result["ids"], json!([flow]));
    assert!(
        reader_client
            .call_tool(tool("list_flows", json!({"filters":{"activity":"never"}})))
            .await
            .tool_error()
            .to_string()
            .contains("runs:read")
    );
    assert!(
        reader_client
            .call_tool(tool("list_flow_subflows", json!({"id":flow})))
            .await
            .failed()
    );
    let result = reader_client
        .call_tool(tool("list_flow_folders", json!({})))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(result["folders"], json!([]));
    assert!(
        reader_client
            .call_tool(tool("get_flow", json!({"id":flow})))
            .await
            .failed()
    );
    let health = writer_client
        .call_tool(tool("get_event_trigger_health", json!({"id":flow})))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(health["active"], false);
    assert_eq!(health["triggers"], json!([]));
    let stream = serde_json::from_value(json!({"nodes":[
        {"id":"stream","type":"trigger.sse","config":{"url":"https://example.org/events"}}
    ]}))
    .unwrap();
    let stream = wormation_triggers::registrations(&stream).unwrap();
    for (registrations, expected) in [
        (
            &stream[..],
            json!([{"node_id":"stream","kind":"sse","health":{
                "status":"waiting","connected_at":null,"last_event_at":null,"reconnects":0,
                "possible_gaps":0,"skipped_events":0,"resumable":false
            }}]),
        ),
        (&[], json!([])),
    ] {
        let mut tx = pool.begin().await.unwrap();
        let flow: Uuid = flow.to_string().parse().unwrap();
        let tenant: Uuid = sqlx::query_scalar("SELECT tenant_id FROM flows WHERE id = $1")
            .bind(flow)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        wormation_db::triggers::replace(&mut tx, tenant, flow, registrations)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let health = writer_client
            .call_tool(tool("get_event_trigger_health", json!({"id":flow})))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        assert_eq!(health["triggers"], expected);
    }
    assert!(
        reader_client
            .call_tool(tool("get_event_trigger_health", json!({"id":flow})))
            .await
            .failed()
    );
    assert!(
        reader_client
            .call_tool(tool("create_flow", json!({"name":"Denied"})))
            .await
            .failed()
    );

    let changes = wormation_db::flow_watch::listen(pool.clone());
    let mut subscribed = changes.subscribe();
    assert_eq!(subscribed.recv().await.unwrap(), None);
    assert!(writer_client.call_tool(tool("patch_flow", json!({"id":flow,"operations":[
        {"op":"rename","name":"Must roll back"}, {"op":"connect","from":"set","to":"start"}
    ]}))).await.failed());
    let reply = writer_client
        .call_tool(tool("get_flow", json!({"id": flow})))
        .await
        .unwrap();
    let reply = serde_json::to_value(reply).unwrap();
    assert_eq!(reply["structuredContent"]["flow"]["name"], "Test");
    assert_eq!(reply["structuredContent"]["edges"][0]["to"], "set");

    assert!(subscribed.try_recv().is_err());
    for (text, display) in [("bad".to_string(), "unknown"), ("é".repeat(16_385), "icon")] {
        assert!(
            writer_client
                .call_tool(tool(
                    "patch_flow",
                    json!({"id":flow,"operations":[
                        {"op":"rename","name":"Must roll back"},
                        {"op":"set_node_description","node":"set","text":text,"display":display}
                    ]})
                ))
                .await
                .failed()
        );
    }
    let rename = |from: &str, to: &str| {
        tool(
            "patch_flow",
            json!({"id":flow,"operations":[
                {"op":"set_node_id","node":from,"id":to},
                {"op":"set_node_name","node":to,"name":"Prepare"},
                {"op":"set_node_description","node":to,"text":"  {{ $('prepare') }}  ","display":"sticky"}
            ]}),
        )
    };
    assert!(
        reader_client
            .call_tool(rename("set", "prepare"))
            .await
            .failed()
    );
    let renamed = writer_client
        .call_tool(rename("set", "prepare"))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(renamed["renamed_nodes"][0]["to"], "prepare");
    assert_eq!(renamed["renamed_nodes"][0]["connections"], 1);
    writer_client
        .call_tool(rename("prepare", "set"))
        .await
        .unwrap();
    for _ in 0..2 {
        tokio::time::timeout(std::time::Duration::from_secs(3), subscribed.recv())
            .await
            .unwrap()
            .unwrap();
    }
    writer_client
        .call_tool(tool(
            "patch_flow",
            json!({"id":flow,"parallel_nodes":true,"operations":[
                {"op":"set_node_disabled","node":"set","disabled":true}
            ]}),
        ))
        .await
        .unwrap();
    assert_eq!(
        tokio::time::timeout(std::time::Duration::from_secs(3), subscribed.recv())
            .await
            .unwrap()
            .unwrap(),
        Some((owner.tenant_id, flow.parse().unwrap()))
    );
    assert!(
        writer_client
            .call_tool(tool(
                "patch_flow",
                json!({"id":flow,"parallel_nodes":false,"operations":[
                    {"op":"set_node_disabled","node":"set","disabled":false},
                    {"op":"set_node_disabled","node":"start","disabled":true}
                ]})
            ))
            .await
            .failed()
    );
    let reply = writer_client
        .call_tool(tool("get_flow", json!({"id":flow})))
        .await
        .unwrap();
    let reply = serde_json::to_value(reply).unwrap();
    assert_eq!(reply["structuredContent"]["nodes"][1]["disabled"], true);
    assert_eq!(reply["structuredContent"]["flow"]["name"], "Test");
    assert_eq!(
        reply["structuredContent"]["nodes"][1]["description"],
        json!({"text":"  {{ $('prepare') }}  ","display":"sticky"})
    );
    assert_eq!(reply["structuredContent"]["edges"][0]["to"], "set");
    assert_eq!(
        reply["structuredContent"]["settings"]["parallel_nodes"],
        true
    );

    let reply = writer_client
        .call_tool(tool("run_flow", json!({"flow_id": flow})))
        .await
        .unwrap();
    let reply = serde_json::to_value(reply).unwrap();
    let run = reply["structuredContent"]["run_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!(
        wormation_db::runs::get(&pool, owner.tenant_id, run)
            .await
            .unwrap()
            .is_some()
    );
    let active = queue::claim_next(&pool, "mcp-fixture")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(active.id, run);
    let resume_at = sqlx::query_scalar("SELECT now() + interval '1 minute'")
        .fetch_one(&pool)
        .await
        .unwrap();
    queue::node_delayed(&pool, active.claim(), "set", resume_at, None, true)
        .await
        .unwrap();
    let error = reader_client
        .call_tool(tool("cancel_run", json!({"id":run})))
        .await
        .tool_error();
    assert!(error.to_string().contains("runs:execute"));
    let (other_runner, _) = api_tokens::issue(
        &pool,
        &other,
        "other runner",
        true,
        [Scope::RunsExecute, Scope::RunsRead].into(),
        None,
    )
    .await
    .unwrap();
    let other_client = ().serve(transport(other_runner)).await.unwrap();
    let trace = writer_client
        .call_tool(tool("list_run_trace", json!({"id":run, "limit":1})))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(trace["detailed"], false);
    assert_eq!(trace["nodes"][0]["node_id"], "start");
    assert!(trace["next_cursor"].is_string());
    assert!(
        other_client
            .call_tool(tool("list_run_logs", json!({"run_id":run})))
            .await
            .failed()
    );
    assert!(
        reader_client
            .call_tool(tool("list_run_trace", json!({"id":run})))
            .await
            .failed()
    );
    assert!(
        other_client
            .call_tool(tool("list_run_trace", json!({"id":run})))
            .await
            .failed()
    );
    assert!(
        other_client
            .call_tool(tool("cancel_run", json!({"id":run})))
            .await
            .failed()
    );
    let status = writer_client
        .call_tool(tool("cancel_run", json!({"id":run})))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(status["status"], "cancelled");
    let state = writer_client
        .call_tool(tool("get_run", json!({"id":run})))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(state["run"]["status"], "cancelled");
    assert!(
        writer_client
            .call_tool(tool("retry_run", json!({"id":run, "from":"start"})))
            .await
            .failed()
    );

    writer_client
        .call_tool(tool("run_flow", json!({"flow_id": flow})))
        .await
        .unwrap();
    let failed = queue::claim_next(&pool, "mcp-fixture")
        .await
        .unwrap()
        .unwrap();
    queue::node_succeeded(
        &pool,
        failed.claim(),
        "start",
        queue::NodeCompletion {
            outputs: &[queue::PortOutput {
                port: "main",
                items_json: r#"[{"checkpoint":42}]"#,
                item_count: 1,
                lineage_json: None,
            }],
            ..Default::default()
        },
    )
    .await
    .unwrap();
    queue::node_failed(&pool, failed.claim(), "set", "fixture failure")
        .await
        .unwrap();
    queue::finish(
        &pool,
        failed.claim(),
        RunStatus::Failed,
        Some("fixture failure"),
    )
    .await
    .unwrap();
    let mut pinned = serde_json::to_value(&failed.definition.0).unwrap();
    let start = pinned["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .position(|node| node["id"] == "start")
        .unwrap();
    pinned["nodes"][start]["pinData"] = json!({"main": [{"checkpoint": 43}]});
    let edited = writer_client
        .call_tool(tool(
            "run_flow",
            json!({
                "flow_id": flow,
                "draft": pinned,
                "historical_source": {"run_id": failed.id, "node_id": "start", "mode": "reuse_output"},
            }),
        ))
        .await
        .tool_error();
    assert!(edited.to_string().contains("pinned output differs"));
    // A pin equal to the recorded output does not stand in the way of reusing it.
    pinned["nodes"][start]["pinData"] = json!({"main": [{"checkpoint": 42}]});
    let historical = json!({
        "flow_id": flow,
        "draft": pinned,
        "historical_source": {"run_id": failed.id, "node_id": "start", "mode": "reuse_output"},
        "breakpoint_node_ids": ["set"],
    });
    let (execute_without_history, _) = api_tokens::issue(
        &pool,
        &owner,
        "execute without history",
        true,
        [Scope::RunsExecute, Scope::FlowsWrite].into(),
        None,
    )
    .await
    .unwrap();
    let executor_client = ().serve(transport(execute_without_history)).await.unwrap();
    let denied = executor_client
        .call_tool(tool("run_flow", historical.clone()))
        .await
        .tool_error();
    assert!(denied.to_string().contains("runs:read"));
    let result = writer_client
        .call_tool(tool("run_flow", historical))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let debug = queue::claim_next(&pool, "mcp-debug")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(json!(debug.id), result["run_id"]);
    assert_eq!(debug.breakpoint_nodes.as_deref().unwrap(), ["set"]);
    assert!(
        queue::park_breakpoint(&pool, owner.tenant_id, debug.claim(), "set", None)
            .await
            .unwrap()
    );
    let state = writer_client
        .call_tool(tool("get_run", json!({"id":debug.id})))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(state["run"]["breakpoint"]["node_id"], "set");
    let resume = json!({"run_id": debug.id, "pause_id": state["run"]["breakpoint"]["id"]});
    assert!(
        other_client
            .call_tool(tool("continue_run", resume.clone()))
            .await
            .failed()
    );
    assert_eq!(
        writer_client
            .call_tool(tool("continue_run", resume))
            .await
            .unwrap()
            .structured_content
            .unwrap()["status"],
        "queued",
    );
    wormation_db::runs::request_cancel(&pool, owner.tenant_id, debug.id)
        .await
        .unwrap();
    executor_client.cancel().await.unwrap();

    assert!(
        other_client
            .call_tool(tool("retry_run", json!({"id":failed.id, "from":"start"})))
            .await
            .failed()
    );
    for (from, expected) in [
        ("start", vec![]),
        ("failed_node", vec![json!({"checkpoint":42})]),
    ] {
        let response = writer_client
            .call_tool(tool("retry_run", json!({"id":failed.id, "from":from})))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        let retry = response["run_id"]
            .as_str()
            .unwrap()
            .parse::<Uuid>()
            .unwrap();
        assert_ne!(retry, failed.id);
        assert_eq!(
            queue::port_items(&pool, owner.tenant_id, retry, "start", "main")
                .await
                .unwrap(),
            expected,
        );
        let state = writer_client
            .call_tool(tool("get_run", json!({"id":retry})))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        assert_eq!(state["run"]["status"], "queued");
    }

    let config = json!({
        "seed": "mcp-fixture",
        "fields": [{"name": "status", "generator": "choice", "options": ["paid", null]}]
    });
    let draft = writer_client
        .call_tool(tool("create_flow", json!({
            "name": "Faker fixture",
            "operations": [{"op":"add_node", "type":"core.faker", "id":"faker", "after":"start", "config": config}]
        })))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let draft = writer_client
        .call_tool(tool("get_flow", json!({"id": draft["id"]})))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(draft["nodes"][1]["config"], config);

    let mixed = json!({"conditions":{"convertTypes":true,"conditions":[
        {"left":"{{ $json.line_count }}","operator":"numberGt","right":"4"},
        {"left":"{{ $json.status }}","operator":"equals","right":"open"}
    ]}});
    let created = writer_client.call_tool(tool("create_flow", json!({
        "name":"Typed and automatic",
        "operations":[{"op":"add_node","type":"core.filter","id":"filter","after":"start","config":mixed}]
    }))).await.unwrap().structured_content.unwrap();
    let fetched = writer_client
        .call_tool(tool("get_flow", json!({"id":created["id"]})))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(fetched["nodes"][1]["config"], mixed);

    let dedup = writer_client
        .call_tool(tool(
            "create_flow",
            json!({
                "name": "Dedup fixture",
                "operations": [{"op":"add_node","type":"core.deduplicate","id":"suppress","after":"start",
                    "config":{"scope":"acrossRuns","key":"{{ $json.alert }}","ttlSeconds":3600,"stateGeneration":1}}]
            }),
        ))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let dedup_id: Uuid = dedup["id"].as_str().unwrap().parse().unwrap();
    let mut clear = json!({"flow_id":dedup["id"], "node_id":"suppress",
        "expected_published_version":1,"confirm":true});
    assert!(
        reader_client
            .call_tool(tool("clear_node_cache", clear.clone()))
            .await
            .tool_error()
            .contains("flows:write")
    );
    clear["confirm"] = json!(false);
    assert!(
        writer_client
            .call_tool(tool("clear_node_cache", clear.clone()))
            .await
            .tool_error()
            .contains("Confirm")
    );
    clear["confirm"] = json!(true);
    assert!(
        writer_client
            .call_tool(tool("clear_node_cache", clear))
            .await
            .tool_error()
            .contains("Published Cache changed")
    );
    sqlx::query(
        "INSERT INTO workflow_dedup_keys (tenant_id, flow_id, node_id, manual, generation, digest, expires_at)
         VALUES ($1, $2, 'suppress', false, 1, sha256(convert_to('mcp', 'UTF8')), now() + interval '1 hour')",
    )
    .bind(owner.tenant_id)
    .bind(dedup_id)
    .execute(&pool)
    .await
    .unwrap();
    assert!(
        reader_client
            .call_tool(tool(
                "clear_node_dedup_data",
                json!({"flow_id": dedup["id"], "node_id": "suppress"}),
            ))
            .await
            .tool_error()
            .to_string()
            .contains("flows:write")
    );
    assert!(
        writer_client
            .call_tool(tool(
                "clear_node_dedup_data",
                json!({"flow_id": dedup["id"], "node_id": "start"}),
            ))
            .await
            .tool_error()
            .to_string()
            .contains("Remove Duplicates")
    );
    let cleared = writer_client
        .call_tool(tool(
            "clear_node_dedup_data",
            json!({"flow_id": dedup["id"], "node_id": "suppress"}),
        ))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(cleared["deleted_keys"], 1);
    let remaining: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM workflow_dedup_keys WHERE tenant_id = $1 AND flow_id = $2",
    )
    .bind(owner.tenant_id)
    .bind(dedup_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(remaining, 0);

    // A personal token loses run access immediately after its owner's role changes.
    let set_role = |role: &str| {
        sqlx::query("UPDATE memberships SET role = $3 WHERE tenant_id = $1 AND user_id = $2")
            .bind(owner.tenant_id)
            .bind(owner.user_id.unwrap())
            .bind(role.to_owned())
    };
    set_role("viewer").execute(&pool).await.unwrap();
    let denied = writer_client
        .call_tool(tool("retry_run", json!({"id":failed.id, "from":"start"})))
        .await
        .tool_error();
    assert!(denied.to_string().contains("runs:execute"));
    let denied = writer_client
        .call_tool(tool(
            "clear_node_dedup_data",
            json!({"flow_id": dedup["id"], "node_id": "suppress"}),
        ))
        .await
        .tool_error();
    assert!(denied.to_string().contains("flows:write"));
    set_role("owner").execute(&pool).await.unwrap();
    assert!(
        wormation_db::api_tokens::list(&pool, owner.tenant_id, owner.user_id.unwrap(), false)
            .await
            .unwrap()[0]
            .last_used_at
            .is_some()
    );
    assert!(
        wormation_db::api_tokens::revoke(
            &pool,
            owner.tenant_id,
            owner.user_id.unwrap(),
            false,
            issued.id
        )
        .await
        .unwrap()
    );
    let status = reqwest::Client::new()
        .post(&url)
        .bearer_auth(writer)
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(status, reqwest::StatusCode::UNAUTHORIZED);
    server.abort();
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn delegated_environment_changes_require_live_access(pool: PgPool) {
    let owner = user(&pool, "default").await;
    let other: wormation_db::Uuid =
        sqlx::query_scalar("INSERT INTO tenants (slug,name) VALUES ('other','Other') RETURNING id")
            .fetch_one(&pool)
            .await
            .unwrap();
    wormation_app::environments::create(&pool, other, None, "other_only", false)
        .await
        .unwrap();
    wormation_app::environments::create(&pool, owner.tenant_id, None, "qa", false)
        .await
        .unwrap();
    let router = wormation_mcp::router(
        pool.clone(),
        Registry::with_builtins(&BuiltinOptions::default()),
        RunEvents::start(pool.clone()),
        vec![],
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let connect = async |scope: Scope| {
        let (token, _) =
            api_tokens::issue(&pool, &owner, scope.as_str(), false, [scope].into(), None)
                .await
                .unwrap();
        ().serve(StreamableHttpClientTransport::with_client(
            reqwest::Client::new(),
            StreamableHttpClientTransportConfig::with_uri(url.clone()).auth_header(token),
        ))
        .await
        .unwrap()
    };
    let limited = connect(Scope::EnvironmentVariablesWrite).await;
    let writer = connect(Scope::FlowsWrite).await;
    let admin = connect(Scope::Admin).await;
    let tools = limited.list_all_tools().await.unwrap();
    assert!(tools.iter().any(|t| t.name == "set_environment_variable"));
    assert!(!tools.iter().any(|t| matches!(
        t.name.as_ref(),
        "create_environment" | "set_environment_protection"
    )));
    let set = |env: &str, remove: bool, create: bool| {
        tool(
            "set_environment_variable",
            json!({"environment":env, "name":"flag", "value_json":"42", "remove":remove, "create_only":create}),
        )
    };
    assert!(writer.call_tool(set("qa", false, false)).await.failed());
    for env in ["other_only", "unknown", "default"] {
        assert!(limited.call_tool(set(env, false, false)).await.failed());
    }
    limited.call_tool(set("qa", false, true)).await.unwrap();
    limited.call_tool(set("qa", false, false)).await.unwrap();
    let protect = |protected: bool| {
        tool(
            "set_environment_protection",
            json!({"name":"qa", "protected":protected}),
        )
    };
    assert!(limited.call_tool(protect(true)).await.failed());
    admin.call_tool(protect(true)).await.unwrap();
    for (remove, create) in [(true, false), (false, true), (false, false)] {
        assert!(limited.call_tool(set("qa", remove, create)).await.failed());
    }
    admin.call_tool(set("qa", false, false)).await.unwrap();
    admin.call_tool(protect(false)).await.unwrap();
    limited.call_tool(set("qa", true, false)).await.unwrap();
    limited.cancel().await.unwrap();
    writer.cancel().await.unwrap();
    admin.cancel().await.unwrap();
    server.abort();
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn integration_nodes_can_be_added(pool: PgPool) {
    let owner = user(&pool, "default").await;
    let (token, _) = api_tokens::issue(
        &pool,
        &owner,
        "writer",
        false,
        [Scope::FlowsRead, Scope::FlowsWrite].into(),
        None,
    )
    .await
    .unwrap();
    let mut registry = Registry::with_builtins(&BuiltinOptions::default());
    wormation_integrations::register(
        &mut registry,
        pool.clone(),
        Default::default(),
        &Default::default(),
    );
    let router = wormation_mcp::router(
        pool.clone(),
        registry,
        RunEvents::start(pool.clone()),
        vec![],
    );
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
    for (kind, credential_type, mut config) in [
        (
            "integration.ftp",
            "ftp",
            json!({"operation": "rename", "path": "/in/{{ $json.name }}", "newPath": "/done/{{ $json.name }}"}),
        ),
        (
            "integration.soap",
            "httpBasic",
            json!({"endpoint": "https://example.test/orders", "body": "<a>{{ escapeHtml($json.id) }}</a>"}),
        ),
        (
            "integration.ldap",
            "ldap",
            json!({"filter": "(mail=:mail)", "filterValues": [{"name": "mail", "value": "{{ $json.mail }}"}], "attributes": "cn"}),
        ),
    ] {
        let credential = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO credentials (id, tenant_id, name, type, sealed_fields, key_id, public_meta)
             VALUES ($1, $2, $3, $3, '{}', 'fixture', '{}')",
        )
        .bind(credential)
        .bind(owner.tenant_id)
        .bind(credential_type)
        .execute(&pool)
        .await
        .unwrap();
        config["credential"] = json!(credential);
        let created = client
            .call_tool(tool("create_flow", json!({"name": kind, "operations": [
                {"op": "add_node", "type": kind, "id": "node", "after": "start", "config": config}
            ]})))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        let flow = client
            .call_tool(tool("get_flow", json!({"id": created["id"]})))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        assert_eq!(flow["nodes"][1]["type"], kind);
        assert_eq!(flow["nodes"][1]["config"], config);
    }
    server.abort();
}
