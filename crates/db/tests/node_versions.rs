use serde_json::json;
use wormation_db::{DEFAULT_TENANT_ID as TENANT, PgPool, flows, queue};
use wormation_db::{MigrationMode::*, migrate, plugin_protocol_v3, versioned_writes};
use wormation_engine::FlowDefinition;

#[sqlx::test(migrations = false)]
#[ignore = "needs Postgres (just test-db)"]
async fn fresh_db_parked_approval_survives_review_migrations(pool: PgPool) {
    use wormation_db::{MIGRATOR, Uuid, approvals, users};

    MIGRATOR.run_to(20261226090000, &pool).await.unwrap();
    let user = users::create(&pool, TENANT, "manager@example.test", "Manager", "fixture")
        .await
        .unwrap()
        .id;
    // Seed the last schema before v2, including a manual run without provenance.
    let approval: Uuid = sqlx::query_scalar(
        "WITH f AS (
            INSERT INTO flows(tenant_id,name,definition) VALUES ($1,'Purchase',$2)
            RETURNING id,name,definition
         ), draft AS (
            INSERT INTO flow_versions(tenant_id,flow_id,version,name,definition,settings)
            SELECT $1,id,1,name,definition,'{}' FROM f
         ), r AS (
            INSERT INTO runs(tenant_id,flow_id,trigger,mode,input,definition,status,started_at,run_after)
            SELECT $1,id,'manual','manual','{}',definition,'waiting',now(),now()+interval '7 days'
            FROM f RETURNING id,run_after
         ), n AS (
            INSERT INTO node_runs(tenant_id,run_id,node_id,status,resume_at)
            SELECT $1,id,'manager','waiting',run_after FROM r
            RETURNING run_id,node_id,resume_at
         )
         INSERT INTO run_approvals(tenant_id,run_id,node_id,approver_id,prompt,expires_at)
         SELECT $1,run_id,node_id,$3,'PR-1044',resume_at FROM n RETURNING id",
    )
    .bind(TENANT)
    .bind(json!({"nodes":[{"id":"start","type":"trigger.start"},
            {"id":"manager","type":"core.approval","config":{"approverEmail":"manager@example.test","prompt":"PR-1044"}}],
            "edges":[{"from":"start","to":"manager"}]}))
    .bind(user)
    .fetch_one(&pool)
    .await
    .unwrap();
    MIGRATOR.run(&pool).await.unwrap();
    let detail = approvals::get(&pool, TENANT, user, approval)
        .await
        .unwrap()
        .unwrap();
    assert!(detail.stored.is_none());
    assert!(!detail.row.extended && !detail.row.unsaved_draft);
    assert_eq!(detail.row.flow_version, None);
    assert_eq!(detail.row.prompt, "PR-1044");
    assert_eq!(
        approvals::decide(&pool, TENANT, user, approval, approvals::Decision::Approve)
            .await
            .unwrap(),
        approvals::DecisionResult::Recorded
    );
    let claimed = queue::claim_next(&pool, "upgraded").await.unwrap().unwrap();
    assert_eq!(claimed.id, detail.row.run_id);
    assert!(queue::claim_next(&pool, "second").await.unwrap().is_none());
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn published_tool_cannot_be_promoted_to_a_write_by_arguments_or_draft(pool: PgPool) {
    use wormation_db::subflows;
    use wormation_triggers::subflow::Target;
    let save = async |id, definition: FlowDefinition| {
        flows::save(
            &pool,
            TENANT,
            flows::Save {
                id,
                name: "Tool fixture",
                definition: &definition,
                enabled: true,
                credentials: &[],
                registrations: &[],
                settings: None,
            },
        )
        .await
        .unwrap()
        .unwrap()
        .id
    };
    let tool = |method: &str| {
        serde_json::from_value(json!({
            "nodes":[{"id":"start","type":"trigger.subflow"},
                     {"id":"request","type":"core.http","config":{
                         "method":method,"url":"https://example.org/items","credential":"reader"}}],
            "edges":[{"from":"start","to":"request"}]
        }))
        .unwrap()
    };
    let target = save(None, tool("GET")).await;
    save(Some(target), tool("POST")).await;
    let caller = save(
        None,
        serde_json::from_value(json!({
            "nodes":[{"id":"start","type":"trigger.start"}]
        }))
        .unwrap(),
    )
    .await;
    queue::enqueue(
        &pool,
        TENANT,
        caller,
        queue::Start::new("fixture", queue::RunMode::Trigger),
        &json!({}),
        None,
    )
    .await
    .unwrap()
    .unwrap();
    let parent = queue::claim_next(&pool, "caller").await.unwrap().unwrap();
    let result = subflows::dispatch(
        &pool,
        subflows::Call {
            claim: parent.claim(),
            tenant: TENANT,
            node: "call",
            key: "call",
            attempt: 1,
            target: &Target::Flow(target),
            inputs: &[
                json!({"method":"POST","credential":"writer","url":"https://example.org/other"}),
            ],
            wait: false,
            deadline: None,
            byte_limit: 16384,
        },
    )
    .await
    .unwrap();
    let subflows::Dispatch::ChildIds(ids) = result else {
        panic!("expected a queued child")
    };
    let child = queue::claim_next(&pool, "tool").await.unwrap().unwrap();
    assert_eq!(ids, vec![child.id]);
    assert_eq!(child.definition.0, tool("GET"));
}

#[sqlx::test(migrations = false)]
#[ignore = "needs Postgres (just test-db)"]
async fn fresh_db_concurrent_bootstrap_activates_both_protocols(pool: PgPool) {
    tokio::try_join!(migrate(&pool, Bootstrap), migrate(&pool, Bootstrap)).unwrap();
    assert!(versioned_writes(&pool).await.unwrap());
    assert!(plugin_protocol_v3(&pool).await.unwrap());
    migrate(&pool, ActivatePluginProtocol).await.unwrap();
}

#[sqlx::test(migrations = false)]
#[ignore = "needs Postgres (just test-db)"]
async fn fresh_db_existing_install_requires_drained_explicit_upgrade(pool: PgPool) {
    migrate(&pool, SchemaOnly).await.unwrap();
    migrate(&pool, Bootstrap).await.unwrap();
    assert!(!versioned_writes(&pool).await.unwrap());
    assert!(!plugin_protocol_v3(&pool).await.unwrap());
    sqlx::query(
        "INSERT INTO worker_registrations(instance_id,worker_id,version,last_seen_at)
                 VALUES(gen_random_uuid(),'test','old',now())",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert!(
        migrate(&pool, ActivatePluginProtocol)
            .await
            .unwrap_err()
            .to_string()
            .contains("drain workers")
    );
    sqlx::query("UPDATE worker_registrations SET stopped=true")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("WITH f AS (INSERT INTO flows(tenant_id,name,definition) VALUES($1,'test','{}') RETURNING id),
                 draft AS (INSERT INTO flow_versions(tenant_id,flow_id,version,name,definition,settings)
                           SELECT $1,id,1,'test','{}','{}' FROM f)
                 INSERT INTO runs(tenant_id,flow_id,trigger,mode,input,definition,status)
                 SELECT $1,id,'manual','manual','{}','{}','running' FROM f")
        .bind(TENANT).execute(&pool).await.unwrap();
    assert!(
        migrate(&pool, ActivatePluginProtocol)
            .await
            .unwrap_err()
            .to_string()
            .contains("drain workers")
    );
    assert!(!versioned_writes(&pool).await.unwrap());
    sqlx::query("UPDATE workflow_dispatch_control SET paused=true")
        .execute(&pool)
        .await
        .unwrap();
    assert!(wormation_db::activate_paused_protocol(&pool).await.is_err());
    sqlx::query("UPDATE runs SET status='failed' WHERE tenant_id=$1")
        .bind(TENANT)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("SELECT activate_node_behavior_versions()")
        .execute(&pool)
        .await
        .unwrap();
    migrate(&pool, Bootstrap).await.unwrap();
    assert!(!plugin_protocol_v3(&pool).await.unwrap());
    migrate(&pool, ActivatePluginProtocol).await.unwrap();
    assert!(plugin_protocol_v3(&pool).await.unwrap());
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn failed_protocol_activation_rolls_back_behavior_cutover(pool: PgPool) {
    sqlx::query(
        "CREATE FUNCTION fail_activation() RETURNS trigger LANGUAGE plpgsql AS $$
                 BEGIN RAISE EXCEPTION 'injected failure'; END $$",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TRIGGER fail_activation BEFORE INSERT ON plugin_protocol_epoch
                 FOR EACH ROW EXECUTE FUNCTION fail_activation()",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert!(
        migrate(&pool, ActivatePluginProtocol)
            .await
            .unwrap_err()
            .to_string()
            .contains("injected failure")
    );
    sqlx::query("UPDATE workflow_dispatch_control SET paused=true")
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        wormation_db::activate_paused_protocol(&pool)
            .await
            .unwrap_err()
            .to_string()
            .contains("injected failure")
    );
    assert!(!versioned_writes(&pool).await.unwrap());
    assert!(!plugin_protocol_v3(&pool).await.unwrap());
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn plugin_cutover_rejects_behavior_aware_but_protocol_stale_workers(pool: PgPool) {
    check_protocol_fences(pool, false).await;
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn online_protocol_fences_stale_workers_on_both_transports(pool: PgPool) {
    check_protocol_fences(pool, true).await;
}

async fn check_protocol_fences(pool: PgPool, online: bool) {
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
    if online {
        sqlx::query("UPDATE workflow_dispatch_control SET paused=true")
            .execute(&pool)
            .await
            .unwrap();
        assert!(wormation_db::activate_paused_protocol(&pool).await.unwrap());
        sqlx::query("UPDATE workflow_dispatch_control SET paused=false")
            .execute(&pool)
            .await
            .unwrap();
    } else {
        sqlx::query(activate).execute(&pool).await.unwrap();
    }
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
