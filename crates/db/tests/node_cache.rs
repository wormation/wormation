use chrono::{Duration, Utc};
use serde_json::{Value, json};
use wormation_db::{
    DEFAULT_TENANT_ID as TENANT, PgPool, Uuid, flows,
    node_cache::{self, Fill, Pending, Scope},
    queue, versions, workflow_archive,
};
use wormation_engine::FlowDefinition;

async fn save(pool: &PgPool, tenant: Uuid, id: Option<Uuid>) -> Uuid {
    let bundle: Value = serde_json::from_str(include_str!(
        "../../../examples/node-smoke-tests/80-cache.json"
    ))
    .unwrap();
    let definition: FlowDefinition =
        serde_json::from_value(bundle["flows"][0]["definition"].clone()).unwrap();
    flows::save(
        pool,
        tenant,
        flows::Save {
            id,
            name: "Lookup",
            definition: &definition,
            enabled: true,
            settings: None,
            credentials: &[],
            registrations: &[],
        },
    )
    .await
    .unwrap()
    .unwrap()
    .id
}

async fn start(pool: &PgPool, tenant: Uuid, flow: Uuid) -> Scope<'static> {
    start_with(
        pool,
        tenant,
        flow,
        queue::Start::new("webhook", queue::RunMode::Trigger),
    )
    .await
}

async fn start_with(
    pool: &PgPool,
    tenant: Uuid,
    flow: Uuid,
    start: queue::Start<'_>,
) -> Scope<'static> {
    let id = queue::enqueue(pool, tenant, flow, start, &json!({}), None)
        .await
        .unwrap()
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    let job = queue::claim_by_id(&mut tx, "fixture", tenant, id)
        .await
        .unwrap()
        .unwrap();
    tx.commit().await.unwrap();
    queue::node_started(pool, job.claim(), "catalog")
        .await
        .unwrap();
    Scope {
        tenant,
        flow,
        node: "catalog",
        claim: job.claim(),
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn cache_saved_manual_scopes_are_private_and_fenced(pool: PgPool) {
    sqlx::query("SELECT activate_node_behavior_versions()")
        .execute(&pool)
        .await
        .unwrap();
    let pool = wormation_db::pool_options(5)
        .connect_with(pool.connect_options().as_ref().clone())
        .await
        .unwrap();
    let flow = save(&pool, TENANT, None).await;
    let actor = sqlx::query_scalar(
        "INSERT INTO users(tenant_id,email,password_hash) VALUES($1,'cache@test.invalid','unused') RETURNING id",
    ).bind(TENANT).fetch_one(&pool).await.unwrap();
    let other = Uuid::new_v4();
    let manual = |user| {
        let mut start = queue::Start::new("manual", queue::RunMode::Manual);
        start.trace_detail = true;
        start.table_authority.actor = Some(user);
        start
    };
    let live = start(&pool, TENANT, flow).await;
    fill(&pool, live, read(&pool, live, 1).await).await;
    for (user, value) in [(actor, 2), (other, 3)] {
        let scope = start_with(&pool, TENANT, flow, manual(user)).await;
        fill(&pool, scope, read(&pool, scope, value).await).await;
    }
    let hit = async |scope: Scope<'_>, value| {
        let hits = scope
            .read(&pool, &[vec![1; 32]], &mut Pending::default())
            .await
            .unwrap();
        assert_eq!(hits[&vec![1; 32]]["value"], value);
    };
    let first = start_with(&pool, TENANT, flow, manual(actor)).await;
    hit(first, 2).await;
    assert_eq!(
        node_cache::clear_manual(&pool, TENANT, flow, "catalog", 1, actor)
            .await
            .unwrap(),
        Some(1)
    );
    let pending = read(&pool, first, 4).await;
    hit(start_with(&pool, TENANT, flow, manual(other)).await, 3).await;
    hit(start(&pool, TENANT, flow).await, 1).await;
    save(&pool, TENANT, Some(flow)).await;
    fill(&pool, first, pending).await;
    assert_eq!(
        queue::node_states(&pool, TENANT, first.claim.id)
            .await
            .unwrap()[0]
            .cache_summary
            .as_ref()
            .unwrap()
            .skipped_writes,
        1
    );
    assert_eq!(
        node_cache::clear_manual(&pool, TENANT, flow, "catalog", 1, actor)
            .await
            .unwrap(),
        None
    );
    let draft = start_with(&pool, TENANT, flow, manual(other)).await;
    fill(&pool, draft, read(&pool, draft, 5).await).await;
    assert_eq!(
        node_cache::clear(&pool, TENANT, flow, "catalog", 1, None)
            .await
            .unwrap(),
        Some(1)
    );
    hit(start_with(&pool, TENANT, flow, manual(other)).await, 5).await;
    let points = ["catalog".to_owned()];
    for mut start in [
        queue::Start {
            breakpoint_nodes: &points,
            ..manual(other)
        },
        queue::Start {
            stop_node: Some("catalog"),
            ..manual(other)
        },
        queue::Start {
            pinned_input: true,
            ..manual(other)
        },
        queue::Start::new("manual", queue::RunMode::Manual),
    ] {
        start.trace_detail = true;
        let scope = start_with(&pool, TENANT, flow, start).await;
        let mut pending = Pending::default();
        assert!(
            scope
                .read(&pool, &[vec![1; 32]], &mut pending)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(pending.generation.is_none());
        assert!(pending.summary.reasons.contains("outside_saved_draft"));
    }
}

async fn read(pool: &PgPool, scope: Scope<'_>, value: i32) -> Pending {
    let mut pending = Pending::default();
    let hits = scope
        .read(pool, &[vec![1; 32]], &mut pending)
        .await
        .unwrap();
    assert!(hits.is_empty());
    assert!(pending.generation.is_some());
    pending.fills.push(Fill {
        digest: vec![1; 32],
        result: json!({"value":value}).to_string(),
        deadline: Utc::now() + Duration::minutes(5),
    });
    pending
}

async fn fill(pool: &PgPool, scope: Scope<'_>, pending: Pending) {
    let mut tx = pool.begin().await.unwrap();
    scope.checkpoint(&mut tx, pending, 60).await.unwrap();
    queue::node_succeeded_in(&mut tx, scope.claim, scope.node, Default::default())
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn cache_generations_isolate_tenants_and_fence_concurrent_misses(pool: PgPool) {
    sqlx::query("SELECT activate_node_behavior_versions()")
        .execute(&pool)
        .await
        .unwrap();
    let pool = wormation_db::pool_options(6)
        .connect_with(pool.connect_options().as_ref().clone())
        .await
        .unwrap();
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO tenants(slug,name) VALUES ('catalog','Catalog') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let flow = save(&pool, TENANT, None).await;
    let foreign = save(&pool, other, None).await;
    let first = start(&pool, TENANT, flow).await;
    let second = start(&pool, TENANT, flow).await;
    let a = read(&pool, first, 1).await;
    let b = read(&pool, second, 2).await;
    let generation = a.generation;
    assert_eq!(generation, b.generation);
    tokio::join!(fill(&pool, first, a), fill(&pool, second, b));
    let stats: i64 = sqlx::query_scalar(
        "SELECT sum((cache_summary->>'skipped_writes')::integer)
        FROM node_runs WHERE tenant_id=$1",
    )
    .bind(TENANT)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stats, 1);
    let isolated = start(&pool, other, foreign).await;
    let c = read(&pool, isolated, 3).await;
    assert_ne!(generation, c.generation);
    fill(&pool, isolated, c).await;
    assert_eq!(
        node_cache::clear(&pool, TENANT, foreign, "catalog", 1, None)
            .await
            .unwrap(),
        None
    );
    let local = start(&pool, TENANT, flow).await;
    save(&pool, TENANT, Some(flow)).await;
    let mut pending = Pending::default();
    assert_eq!(
        local
            .read(&pool, &[vec![1; 32]], &mut pending)
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(pending.generation, generation);
    versions::publish(
        &pool,
        TENANT,
        versions::Publish {
            flow,
            draft_version: 2,
            published_version: Some(1),
            actor: None,
            registrations: &[],
            credentials: &[],
            table_authority: Default::default(),
        },
    )
    .await
    .unwrap()
    .unwrap();
    let mut stale = Pending::default();
    assert!(
        local
            .read(&pool, &[vec![1; 32]], &mut stale)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(stale.generation.is_none());
    let new = start(&pool, TENANT, flow).await;
    let fresh = read(&pool, new, 4).await;
    assert_ne!(fresh.generation, generation);
    fill(&pool, new, fresh).await;
    workflow_archive::set_archived(&pool, TENANT, flow, None, true)
        .await
        .unwrap();
    workflow_archive::set_archived(&pool, TENANT, flow, None, false)
        .await
        .unwrap();
    assert_eq!(
        node_cache::clear(&pool, TENANT, flow, "catalog", 2, None)
            .await
            .unwrap(),
        Some(0)
    );
    assert_eq!(
        node_cache::clear(&pool, other, foreign, "catalog", 1, None)
            .await
            .unwrap(),
        Some(1)
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn cache_optional_writes_and_claim_fences(pool: PgPool) {
    sqlx::query("SELECT activate_node_behavior_versions()")
        .execute(&pool)
        .await
        .unwrap();
    let pool = wormation_db::pool_options(5)
        .connect_with(pool.connect_options().as_ref().clone())
        .await
        .unwrap();
    let flow = save(&pool, TENANT, None).await;
    let first = start(&pool, TENANT, flow).await;
    let mut pending = read(&pool, first, 1).await;
    // Force the optional INSERT to fail after one valid fill.
    pending.fills.push(Fill {
        digest: vec![1; 8],
        result: "{}".into(),
        deadline: Utc::now() + Duration::minutes(1),
    });
    fill(&pool, first, pending).await;
    let states = queue::node_states(&pool, TENANT, first.claim.id)
        .await
        .unwrap();
    let stats = states[0].cache_summary.as_ref().unwrap();
    assert_eq!(stats.skipped_writes, 2);
    assert!(stats.reasons.contains("storage"));
    let lost = start(&pool, TENANT, flow).await;
    let pending = read(&pool, lost, 2).await;
    sqlx::query("UPDATE runs SET attempts=attempts+1 WHERE tenant_id=$1 AND id=$2")
        .bind(TENANT)
        .bind(lost.claim.id)
        .execute(&pool)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    assert!(lost.checkpoint(&mut tx, pending, 60).await.is_err());
    tx.rollback().await.unwrap();
    let cancelled = start(&pool, TENANT, flow).await;
    let pending = read(&pool, cancelled, 3).await;
    sqlx::query("UPDATE runs SET cancel_requested=true WHERE tenant_id=$1 AND id=$2")
        .bind(TENANT)
        .bind(cancelled.claim.id)
        .execute(&pool)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    assert!(cancelled.checkpoint(&mut tx, pending, 60).await.is_err());
    tx.rollback().await.unwrap();
    let full = start(&pool, TENANT, flow).await;
    let pending = read(&pool, full, 4).await;
    sqlx::query("INSERT INTO node_cache_entries(tenant_id,flow_id,node_id,generation,digest,result,bytes,expires_at)
        SELECT $1,$2,'catalog',$3,sha256(int4send(i)),'{}',2,now()+interval '60 seconds'
        FROM generate_series(1,1000) i")
        .bind(TENANT).bind(flow).bind(pending.generation).execute(&pool).await.unwrap();
    fill(&pool, full, pending).await;
    let states = queue::node_states(&pool, TENANT, full.claim.id)
        .await
        .unwrap();
    assert_eq!(states[0].cache_summary.as_ref().unwrap().skipped_writes, 1);
    // At the cap an expired copy of the requested key can still be replaced.
    sqlx::query(
        "UPDATE node_cache_entries SET expires_at=now(),digest=$2
        WHERE tenant_id=$1 AND digest=sha256(int4send(1))",
    )
    .bind(TENANT)
    .bind(vec![1u8; 32])
    .execute(&pool)
    .await
    .unwrap();
    let replace = start(&pool, TENANT, flow).await;
    fill(&pool, replace, read(&pool, replace, 5).await).await;
    let reader = start(&pool, TENANT, flow).await;
    let hits = reader
        .read(&pool, &[vec![1; 32]], &mut Pending::default())
        .await
        .unwrap();
    assert_eq!(hits[&vec![1; 32]], json!({"value":5}));
    sqlx::query("UPDATE node_cache_entries SET expires_at=now() WHERE tenant_id=$1")
        .bind(TENANT)
        .execute(&pool)
        .await
        .unwrap();
    node_cache::prune(&pool).await.unwrap();
    assert_eq!(
        node_cache::clear(&pool, TENANT, flow, "catalog", 1, None)
            .await
            .unwrap(),
        Some(500)
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn cache_freeze_isolates_pruning_and_tenant_deletion(pool: PgPool) {
    sqlx::query("SELECT activate_node_behavior_versions()")
        .execute(&pool)
        .await
        .unwrap();
    let pool = wormation_db::pool_options(5)
        .connect_with(pool.connect_options().as_ref().clone())
        .await
        .unwrap();
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO tenants(slug,name) VALUES ('cache-delete','Other') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    for tenant in [other, TENANT] {
        let flow = save(&pool, tenant, None).await;
        let scope = start(&pool, tenant, flow).await;
        fill(&pool, scope, read(&pool, scope, 1).await).await;
        queue::finish(&pool, scope.claim, wormation_db::RunStatus::Succeeded, None)
            .await
            .unwrap();
        sqlx::query("UPDATE node_cache_entries SET expires_at=now() WHERE tenant_id=$1")
            .bind(tenant)
            .execute(&pool)
            .await
            .unwrap();
    }
    let op = wormation_db::recovery::freeze(&pool, other, Uuid::new_v4(), &[1; 32], true)
        .await
        .unwrap();
    node_cache::prune(&pool).await.unwrap();
    let remaining = || {
        sqlx::query_scalar::<_, Uuid>("SELECT tenant_id FROM node_cache_entries").fetch_all(&pool)
    };
    assert_eq!(remaining().await.unwrap(), vec![other]);
    sqlx::query("UPDATE recovery_operations SET phase='ready' WHERE id=$1")
        .bind(op)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("SELECT remove_recovery_tenant($1,$2)")
        .bind(other)
        .bind(op)
        .execute(&pool)
        .await
        .unwrap();
    assert!(remaining().await.unwrap().is_empty());
    let scopes: Vec<Uuid> = sqlx::query_scalar("SELECT tenant_id FROM node_cache_scopes")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(scopes, vec![TENANT]);
}
