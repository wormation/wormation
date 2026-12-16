use serde_json::json;
use wormation_db::{DEFAULT_TENANT_ID as TENANT, PgPool, flows, queue};
use wormation_engine::FlowDefinition;

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn plugin_cutover_rejects_behavior_aware_but_protocol_stale_workers(pool: PgPool) {
    let activate = "SELECT activate_plugin_protocol_v3()";
    assert!(!wormation_db::plugin_protocol_v3(&pool).await.unwrap());
    assert!(
        sqlx::query(activate)
            .execute(&pool)
            .await
            .unwrap_err()
            .to_string()
            .contains("node behavior")
    );
    let flow = flows::save(
        &pool,
        TENANT,
        flows::Save {
            id: None,
            name: "protocol",
            definition: &FlowDefinition::default(),
            enabled: true,
            settings: None,
            credentials: &[],
            registrations: &[],
        },
    )
    .await
    .unwrap()
    .unwrap();
    let run = queue::enqueue(
        &pool,
        TENANT,
        flow.id,
        queue::Start::new("test", queue::RunMode::Trigger),
        &json!({}),
        None,
    )
    .await
    .unwrap()
    .unwrap();
    sqlx::query("SELECT activate_node_behavior_versions()")
        .execute(&pool)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    let legacy = "SET LOCAL wormation.behavior_epoch = '1'";
    sqlx::query(legacy).execute(&mut *tx).await.unwrap();
    queue::claim_by_id(&mut tx, "old", TENANT, run)
        .await
        .unwrap()
        .unwrap();
    assert!(
        sqlx::query(activate)
            .execute(&mut *tx)
            .await
            .unwrap_err()
            .to_string()
            .contains("drain workers")
    );
    tx.rollback().await.unwrap();
    sqlx::query(activate).execute(&pool).await.unwrap();
    assert!(wormation_db::plugin_protocol_v3(&pool).await.unwrap());
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(legacy).execute(&mut *tx).await.unwrap();
    let error = queue::claim_by_id(&mut tx, "old", TENANT, run)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("incompatible plugin protocol"));
    tx.rollback().await.unwrap();
    // Pin session settings for claim_next, which takes a pool.
    let stale = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    sqlx::query("SET wormation.behavior_epoch = '1'")
        .execute(&stale)
        .await
        .unwrap();
    let error = queue::claim_next(&stale, "old").await.unwrap_err();
    assert!(error.to_string().contains("incompatible plugin protocol"));
    let error = wormation_db::workers::heartbeat(
        &stale,
        wormation_db::Uuid::new_v4(),
        "stale",
        "0.27.0",
        None,
        "",
        None,
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("incompatible plugin protocol"));
    sqlx::query("SET wormation.plugin_protocol = '0.3.0'")
        .execute(&stale)
        .await
        .unwrap();
    assert_eq!(
        queue::claim_next(&stale, "new").await.unwrap().unwrap().id,
        run
    );
    stale.close().await;
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn cutover_fences_legacy_claims_on_both_transports(pool: PgPool) {
    let flow = flows::save(
        &pool,
        TENANT,
        flows::Save {
            id: None,
            name: "legacy",
            definition: &FlowDefinition::default(),
            enabled: true,
            settings: None,
            credentials: &[],
            registrations: &[],
        },
    )
    .await
    .unwrap()
    .unwrap();
    let run = queue::enqueue(
        &pool,
        TENANT,
        flow.id,
        queue::Start::new("test", queue::RunMode::Trigger),
        &json!({}),
        None,
    )
    .await
    .unwrap()
    .unwrap();
    let write = "UPDATE runs SET definition='{\"nodes\":[{\"id\":\"start\",\"type\":\"trigger.start\",\"behaviorVersion\":1}],\"edges\":[]}' WHERE tenant_id=$1 AND id=$2";
    assert!(
        sqlx::query(write)
            .bind(TENANT)
            .bind(run)
            .execute(&pool)
            .await
            .unwrap_err()
            .to_string()
            .contains("coordinated cutover")
    );
    sqlx::query("SELECT activate_node_behavior_versions()")
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        queue::claim_next(&pool, "old")
            .await
            .unwrap_err()
            .to_string()
            .contains("incompatible Wormation replica")
    );
    let mut tx = pool.begin().await.unwrap();
    assert!(
        queue::claim_by_id(&mut tx, "old", TENANT, run)
            .await
            .unwrap_err()
            .to_string()
            .contains("incompatible Wormation replica")
    );
    tx.rollback().await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SET LOCAL wormation.behavior_epoch = '1'")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(write)
        .bind(TENANT)
        .bind(run)
        .execute(&mut *tx)
        .await
        .unwrap();
    let claimed = queue::claim_by_id(&mut tx, "new", TENANT, run)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claimed.definition.0.nodes[0].behavior_version, Some(1));
    tx.commit().await.unwrap();
}
