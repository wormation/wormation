use super::*;

/// Reclaims a run whose worker disappeared while the node was calling its tool.
async fn after_worker_loss(pool: &PgPool, retry: Option<Retry>) -> Outcome {
    let mut call = node(
        "call",
        "integration.mcpTool",
        json!({"credential":Uuid::nil(),"tool":{"name":"create","schema":{"type":"object"}}}),
    );
    call.settings.retry = retry;
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    registry.check_config(&call).unwrap();
    let definition = FlowDefinition {
        nodes: vec![node("start", "trigger.start", Value::Null), call],
        edges: vec![Edge::new("start", "call")],
    };
    let run = start(pool, definition, json!({})).await;
    let claim = run.claim();
    queue::node_started(pool, claim, "start").await.unwrap();
    queue::node_succeeded(
        pool,
        claim,
        "start",
        queue::NodeCompletion {
            outputs: &[queue::PortOutput {
                port: MAIN,
                items_json: "[{}]",
                item_count: 1,
                lineage_json: None,
            }],
            ..Default::default()
        },
    )
    .await
    .unwrap();
    queue::node_started(pool, claim, "call").await.unwrap();
    sqlx::query("UPDATE runs SET heartbeat_at = now() - interval '2 minutes' WHERE tenant_id = $1 AND id = $2")
        .bind(DEFAULT_TENANT_ID)
        .bind(run.id)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(queue::requeue_stale(pool, 60, 3).await.unwrap(), 1);
    let reclaimed = queue::claim_next(pool, "replacement-worker")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reclaimed.id, run.id);
    super::super::run(
        pool,
        &registry,
        LIMITS,
        reclaimed,
        &wormation_credentials::NoCredentials,
    )
    .await
    .unwrap()
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn only_the_retry_setting_repeats_a_call_after_worker_loss(pool: PgPool) {
    let Outcome::Failed(error) = after_worker_loss(&pool, None).await else {
        panic!("the lost call must fail");
    };
    assert!(
        error.contains("result is unknown and it was not repeated"),
        "{error}"
    );

    let retry = Retry {
        max_attempts: 2,
        ..Default::default()
    };
    let Outcome::Failed(error) = after_worker_loss(&pool, Some(retry)).await else {
        panic!("the credential is unavailable");
    };
    // The second attempt ran and reached the credential lookup.
    assert!(!error.contains("was not repeated"), "{error}");
}
