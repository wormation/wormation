use super::*;
use wormation_db::flows;

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn cleanup_reviews_require_the_right_scopes_and_fresh_confirmation(pool: PgPool) {
    let owner = user(&pool, "default").await;
    let router = wormation_mcp::router(
        pool.clone(),
        Registry::with_builtins(&Default::default()),
        RunEvents::start(pool.clone()),
        vec![],
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let client = async |name, scopes| {
        let (token, _) = api_tokens::issue(&pool, &owner, name, false, scopes, None)
            .await
            .unwrap();
        ().serve(StreamableHttpClientTransport::with_client(
            reqwest::Client::new(),
            StreamableHttpClientTransportConfig::with_uri(url.clone()).auth_header(token),
        ))
        .await
        .unwrap()
    };
    let reader = client("reader", [Scope::FlowsRead].into()).await;
    let writer = client(
        "writer",
        [Scope::FlowsRead, Scope::FlowsWrite, Scope::RunsRead].into(),
    )
    .await;
    let admin = client("cleanup", [Scope::Admin, Scope::RunsRead].into()).await;
    let definition = wormation_app::flows::default_definition();
    let save = |id| {
        flows::save(
            &pool,
            owner.tenant_id,
            flows::Save {
                id,
                name: "Orders",
                definition: &definition,
                enabled: false,
                settings: None,
                credentials: &[],
                registrations: &[],
            },
        )
    };
    let flow = save(None).await.unwrap().unwrap().id;
    save(Some(flow)).await.unwrap().unwrap();
    sqlx::query("UPDATE tenant_settings SET legacy_history=false WHERE tenant_id=$1")
        .bind(owner.tenant_id)
        .execute(&pool)
        .await
        .unwrap();
    let discover = async |name, args| {
        writer
            .call_tool(tool(name, args))
            .await
            .unwrap()
            .structured_content
            .unwrap()
    };
    let target = json!({"flow_id":flow});
    let policy = discover("get_retention", target.clone()).await;
    discover(
        "update_retention",
        json!({
            "flow_id":flow, "revision":policy["revision"], "changes":{"revisions":"unlimited"}
        }),
    )
    .await;
    let preview = discover("preview_revision_cleanup", target.clone()).await;
    assert_eq!(preview["review"]["versions"], json!([1]));
    let cleanup = |confirm| {
        tool(
            "clean_up_revisions",
            json!({"review":preview["review"],"confirm":confirm,"ignore_retention":true}),
        )
    };
    assert!(reader.call_tool(cleanup(true)).await.failed());
    assert!(
        writer
            .call_tool(tool(
                "clean_up_revisions",
                json!({"review":preview["review"],"confirm":true})
            ))
            .await
            .failed()
    );
    assert!(writer.call_tool(cleanup(false)).await.failed());
    assert_eq!(
        writer
            .call_tool(cleanup(true))
            .await
            .unwrap()
            .structured_content
            .unwrap()["deleted"],
        1
    );
    assert!(writer.call_tool(cleanup(true)).await.failed());
    assert_eq!(
        discover("preview_revision_cleanup", target.clone()).await["review"]["versions"],
        json!([])
    );

    sqlx::query("INSERT INTO runs(tenant_id,flow_id,trigger,definition,status,created_at,finished_at)
        SELECT $1,$2,'manual','{}','failed',now()-interval '1 minute',now() FROM generate_series(1,41)")
        .bind(owner.tenant_id).bind(flow).execute(&pool).await.unwrap();
    assert!(
        reader
            .call_tool(tool("preview_execution_cleanup", target.clone()))
            .await
            .failed()
    );
    let preview = discover("preview_execution_cleanup", target).await;
    assert_eq!(preview["review"]["runs"].as_array().unwrap().len(), 40);
    assert_eq!(preview["more"], true);
    let expire = |confirm| {
        tool(
            "clean_up_executions",
            json!({"review":preview["review"],"confirm":confirm,"ignore_retention":true}),
        )
    };
    assert!(writer.call_tool(expire(true)).await.failed());
    assert!(
        admin
            .call_tool(tool(
                "clean_up_executions",
                json!({"review":preview["review"],"confirm":true})
            ))
            .await
            .failed()
    );
    assert!(admin.call_tool(expire(false)).await.failed());
    assert_eq!(
        admin
            .call_tool(expire(true))
            .await
            .unwrap()
            .structured_content
            .unwrap()["deleted"],
        40
    );
    assert!(admin.call_tool(expire(true)).await.failed());
    admin.cancel().await.unwrap();
    writer.cancel().await.unwrap();
    reader.cancel().await.unwrap();
    server.abort();
}
