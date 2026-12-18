use serde_json::json;
use wormation_db::{
    DEFAULT_TENANT_ID, PgPool, RunStatus, Uuid, flows, queue, retention::FlowSettings, runs,
};
use wormation_engine::FlowDefinition;
use wormation_triggers::ResponseMode;

async fn flow(pool: &PgPool, tenant: Uuid, name: &str, limit: Option<u32>) -> Uuid {
    save_flow(
        pool,
        tenant,
        name,
        FlowSettings {
            max_concurrent_runs: limit,
            ..Default::default()
        },
    )
    .await
}

async fn save_flow(pool: &PgPool, tenant: Uuid, name: &str, settings: FlowSettings) -> Uuid {
    flows::save(
        pool,
        tenant,
        flows::Save {
            id: None,
            name,
            definition: &FlowDefinition::default(),
            enabled: true,
            settings: Some(&settings),
            credentials: &[],
            registrations: &[],
        },
    )
    .await
    .unwrap()
    .unwrap()
    .id
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn dispatch_serializes_each_key_through_wait_reclaim_and_cancellation(pool: PgPool) {
    let tenant = DEFAULT_TENANT_ID;
    let flow = save_flow(
        &pool,
        tenant,
        "Keyed",
        FlowSettings {
            admission_key_path: Some("body.customer".to_owned().try_into().unwrap()),
            ..Default::default()
        },
    )
    .await;
    let trigger = || queue::Start::new("webhook", queue::RunMode::Trigger);
    let event = |customer: &str| {
        let input = json!({"body":{"customer":customer}});
        let pool = &pool;
        async move {
            queue::enqueue(pool, tenant, flow, trigger(), &input, None)
                .await
                .unwrap()
                .unwrap()
        }
    };
    let first = event("A").await;
    let second = queue::enqueue(
        &pool,
        tenant,
        flow,
        queue::Start {
            response: Some((ResponseMode::WhenFinished, 30)),
            ..trigger()
        },
        &json!({"body":{"customer":"A"}}),
        None,
    )
    .await
    .unwrap()
    .unwrap();
    let cancelled = event("A").await;
    let last = event("A").await;
    let unrelated = event("B").await;
    let invalid = enqueue(&pool, tenant, flow, trigger()).await;
    let invalid = runs::get(&pool, tenant, invalid)
        .await
        .unwrap()
        .unwrap()
        .summary;
    assert_eq!(invalid.status, RunStatus::Failed);
    assert!(
        invalid
            .error
            .unwrap()
            .contains("Run admission key is missing or invalid")
    );

    let (a, b) = tokio::join!(queue::claim_next(&pool, "a"), queue::claim_next(&pool, "b"));
    let mut claims: Vec<_> = [a.unwrap(), b.unwrap()].into_iter().flatten().collect();
    if claims.len() == 1 {
        claims.push(queue::claim_next(&pool, "b").await.unwrap().unwrap());
    }
    let first_claim = claims.iter().find(|run| run.id == first).unwrap().claim();
    let unrelated_claim = claims
        .iter()
        .find(|run| run.id == unrelated)
        .unwrap()
        .claim();
    queue::finish(&pool, unrelated_claim, RunStatus::Succeeded, None)
        .await
        .unwrap();
    assert!(queue::claim_next(&pool, "b").await.unwrap().is_none());

    let manual = enqueue(
        &pool,
        tenant,
        flow,
        queue::Start::new("manual", queue::RunMode::Manual),
    )
    .await;
    let manual_claim = queue::claim_next(&pool, "b").await.unwrap().unwrap();
    assert_eq!(manual_claim.id, manual);
    queue::finish(&pool, manual_claim.claim(), RunStatus::Succeeded, None)
        .await
        .unwrap();

    sqlx::query("UPDATE runs SET heartbeat_at = now() - interval '1 minute' WHERE id = $1 AND tenant_id = $2")
        .bind(first).bind(tenant).execute(&pool).await.unwrap();
    assert_eq!(queue::requeue_stale(&pool, 30, 5).await.unwrap(), 1);
    let reclaimed = queue::claim_next(&pool, "replacement")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reclaimed.id, first);
    assert_eq!(reclaimed.attempts, 2);
    queue::finish(&pool, first_claim, RunStatus::Succeeded, None)
        .await
        .unwrap();
    assert!(queue::claim_next(&pool, "b").await.unwrap().is_none());

    queue::node_started(&pool, reclaimed.claim(), "wait")
        .await
        .unwrap();
    queue::node_delayed(
        &pool,
        reclaimed.claim(),
        "wait",
        chrono::Utc::now() + chrono::Duration::minutes(10),
        None,
        true,
    )
    .await
    .unwrap();
    assert!(queue::claim_next(&pool, "b").await.unwrap().is_none());
    assert_eq!(
        runs::request_cancel(&pool, tenant, first).await.unwrap(),
        Some(RunStatus::Cancelled)
    );
    assert_eq!(
        runs::request_cancel(&pool, tenant, cancelled)
            .await
            .unwrap(),
        Some(RunStatus::Cancelled)
    );

    let next = queue::claim_next(&pool, "b").await.unwrap().unwrap();
    assert_eq!(next.id, second);
    queue::finish(
        &pool,
        next.claim(),
        RunStatus::Failed,
        Some("fixture failure"),
    )
    .await
    .unwrap();
    assert_eq!(
        queue::claim_next(&pool, "a").await.unwrap().unwrap().id,
        last
    );
}

async fn enqueue(pool: &PgPool, tenant: Uuid, flow: Uuid, start: queue::Start<'_>) -> Uuid {
    queue::enqueue(pool, tenant, flow, start, &json!({}), None)
        .await
        .unwrap()
        .unwrap()
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn pause_fences_ownership_and_preserves_earlier_claims(pool: PgPool) {
    use wormation_db::workers::{self, ControlResult::*, set_pause};
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    let report = |instance_id, claims| {
        workers::report(
            &pool,
            workers::Report {
                instance_id,
                worker_id: "runner",
                version: "test",
                build_commit: None,
                credential_key_id: "",
                backends: None,
                claims: Some(claims),
            },
        )
    };
    assert_eq!(set_pause(&pool, None, true, false).await.unwrap(), Applied);
    let other = Uuid::new_v4();
    sqlx::query("INSERT INTO tenants (id, slug, name) VALUES ($1,'other','Other')")
        .bind(other)
        .execute(&pool)
        .await
        .unwrap();
    let mut ids = Vec::new();
    for tenant in [DEFAULT_TENANT_ID, other] {
        let flow = flow(&pool, tenant, "paused", None).await;
        ids.push(
            enqueue(
                &pool,
                tenant,
                flow,
                queue::Start::new("start", queue::RunMode::Manual),
            )
            .await,
        );
    }
    report(first, 0).await.unwrap();
    assert!(queue::claim_next(&pool, first).await.unwrap().is_none());
    for _ in 0..2 {
        assert_eq!(
            set_pause(&pool, Some(first), true, false).await.unwrap(),
            Applied
        );
    }
    report(second, 0).await.unwrap();
    assert_eq!(
        set_pause(&pool, Some(first), false, false).await.unwrap(),
        GlobalPause
    );
    assert_eq!(set_pause(&pool, None, false, false).await.unwrap(), Applied);
    report(first, 0).await.unwrap();
    assert!(queue::claim_next(&pool, first).await.unwrap().is_none());
    // A native claim whose statement snapshot predates the pause must
    // re-read the singleton after waiting for the writer.
    let mut writer = pool.begin().await.unwrap();
    sqlx::query("UPDATE workflow_dispatch_control SET paused=true")
        .execute(&mut *writer)
        .await
        .unwrap();
    let racing = queue::claim_next(&pool, second);
    tokio::pin!(racing);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), &mut racing)
            .await
            .is_err()
    );
    writer.commit().await.unwrap();
    assert!(racing.await.unwrap().is_none());
    assert_eq!(set_pause(&pool, None, false, false).await.unwrap(), Applied);
    assert!(
        queue::claim_next(&pool, Uuid::new_v4())
            .await
            .unwrap()
            .is_none()
    );
    let mut tx = pool.begin().await.unwrap();
    let claimed = queue::claim_by_id(&mut tx, second, DEFAULT_TENANT_ID, ids[0])
        .await
        .unwrap()
        .unwrap();
    let pause = set_pause(&pool, Some(second), true, false);
    tokio::pin!(pause);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), &mut pause)
            .await
            .is_err()
    );
    tx.commit().await.unwrap();
    assert_eq!(pause.await.unwrap(), Applied);
    report(second, 1).await.unwrap();
    let (global, count, rows) = workers::directory(&pool).await.unwrap();
    assert!(!global);
    assert_eq!(count, 2);
    assert!(rows.iter().any(|w| w.instance_id == second
        && w.online
        && w.outstanding_claims == 1
        && !w.report_stale));
    queue::heartbeat(&pool, claimed.claim()).await.unwrap();
    queue::finish(&pool, claimed.claim(), RunStatus::Succeeded, None)
        .await
        .unwrap();
    report(second, 0).await.unwrap();
    assert!(queue::claim_next(&pool, second).await.unwrap().is_none());
    assert_eq!(set_pause(&pool, None, true, false).await.unwrap(), Applied);
    assert_eq!(set_pause(&pool, None, false, true).await.unwrap(), Applied);
    let run = queue::claim_next(&pool, first).await.unwrap().unwrap();
    assert_eq!((run.id, run.attempts), (ids[1], 1));
    assert_eq!(workers::directory(&pool).await.unwrap().1, 0);
    assert_eq!(
        set_pause(&pool, Some(first), true, false).await.unwrap(),
        Applied
    );
    workers::stop(&pool, first).await.unwrap();
    assert_eq!(
        set_pause(&pool, Some(first), true, false).await.unwrap(),
        Offline
    );
    assert_eq!(
        set_pause(&pool, Some(Uuid::new_v4()), true, false)
            .await
            .unwrap(),
        Unknown
    );
    sqlx::query("UPDATE worker_registrations SET last_seen_at=now()-interval '25 hours' WHERE instance_id=$1")
        .bind(first).execute(&pool).await.unwrap();
    workers::prune(&pool).await.unwrap();
    assert_eq!(workers::directory(&pool).await.unwrap().1, 0);
    assert!(!workers::eligible(&pool, first).await.unwrap());
    report(first, 0).await.unwrap();
    assert!(workers::eligible(&pool, first).await.unwrap());
    workers::heartbeat(&pool, Uuid::new_v4(), "legacy", "old", None, "", None)
        .await
        .unwrap();
    assert_eq!(
        set_pause(&pool, None, true, false).await.unwrap(),
        Unsupported
    );
    assert_eq!(
        set_pause(&pool, Some(second), true, false).await.unwrap(),
        Unsupported
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn existing_concurrency_limits_cannot_order_distinct_events_by_customer(pool: PgPool) {
    let tenant = DEFAULT_TENANT_ID;
    for limit in [None, Some(1)] {
        let flow = flow(&pool, tenant, "Customer updates", limit).await;
        let mut ids = Vec::new();
        for (customer, revision) in [("A", 1), ("A", 2), ("B", 1)] {
            ids.push(
                queue::enqueue(
                    &pool,
                    tenant,
                    flow,
                    queue::Start::new("webhook", queue::RunMode::Trigger),
                    &json!({"body":{"customer":customer,"revision":revision}}),
                    None,
                )
                .await
                .unwrap()
                .unwrap(),
            );
        }
        let first = queue::claim_next(&pool, "first-worker")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(first.id, ids[0]);
        let second = queue::claim_next(&pool, "second-worker").await.unwrap();
        if limit.is_none() {
            let second = second.unwrap();
            assert_eq!(
                second.id, ids[1],
                "the second revision overlaps the first for A"
            );
            queue::finish(&pool, second.claim(), RunStatus::Succeeded, None)
                .await
                .unwrap();
        } else {
            assert!(second.is_none(), "serializing the whole flow also blocks B");
        }
        queue::finish(&pool, first.claim(), RunStatus::Succeeded, None)
            .await
            .unwrap();
        while let Some(run) = queue::claim_next(&pool, "fixture-cleanup").await.unwrap() {
            queue::finish(&pool, run.claim(), RunStatus::Succeeded, None)
                .await
                .unwrap();
        }
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn dispatch_rotates_tenants_and_prioritizes_interactive_runs(pool: PgPool) {
    let a = DEFAULT_TENANT_ID;
    let b = Uuid::new_v4();
    sqlx::query("INSERT INTO tenants (id, slug, name) VALUES ($1, 'other', 'Other')")
        .bind(b)
        .execute(&pool)
        .await
        .unwrap();
    let flow_a = flow(&pool, a, "A", None).await;
    let flow_b = flow(&pool, b, "B", None).await;
    let cron = enqueue(
        &pool,
        a,
        flow_a,
        queue::Start::new("cron", queue::RunMode::Trigger),
    )
    .await;
    let webhook = enqueue(
        &pool,
        a,
        flow_a,
        queue::Start {
            response: Some((ResponseMode::WhenFinished, 30)),
            ..queue::Start::new("webhook", queue::RunMode::Trigger)
        },
    )
    .await;
    let manual = enqueue(
        &pool,
        a,
        flow_a,
        queue::Start::new("manual", queue::RunMode::Manual),
    )
    .await;
    let other = enqueue(
        &pool,
        b,
        flow_b,
        queue::Start::new("cron", queue::RunMode::Trigger),
    )
    .await;
    for expected in [manual, other, webhook, cron] {
        let run = queue::claim_next(&pool, "worker").await.unwrap().unwrap();
        assert_eq!(run.id, expected);
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn dispatch_enforces_flow_and_tenant_limits_for_concurrent_workers(pool: PgPool) {
    let tenant = DEFAULT_TENANT_ID;
    queue::set_tenant_concurrency(&pool, tenant, Some(2))
        .await
        .unwrap();
    let limited = flow(&pool, tenant, "Limited", Some(1)).await;
    let sibling = flow(&pool, tenant, "Sibling", None).await;
    let manual = || queue::Start::new("manual", queue::RunMode::Manual);
    let first = enqueue(&pool, tenant, limited, manual()).await;
    let blocked = enqueue(&pool, tenant, limited, manual()).await;
    let second = enqueue(&pool, tenant, sibling, manual()).await;
    let third = enqueue(&pool, tenant, sibling, manual()).await;
    let (a, b) = tokio::join!(queue::claim_next(&pool, "a"), queue::claim_next(&pool, "b"));
    let mut claims: Vec<_> = [a.unwrap(), b.unwrap()].into_iter().flatten().collect();
    while claims.len() < 2 {
        claims.push(
            queue::claim_next(&pool, "replacement")
                .await
                .unwrap()
                .unwrap(),
        );
    }
    let ids: std::collections::HashSet<_> = claims.iter().map(|run| run.id).collect();
    assert_eq!(ids, [first, second].into_iter().collect());
    assert!(queue::claim_next(&pool, "a").await.unwrap().is_none());
    let first_claim = claims.iter().find(|run| run.id == first).unwrap().claim();
    queue::finish(&pool, first_claim, RunStatus::Succeeded, None)
        .await
        .unwrap();
    assert_eq!(
        queue::claim_next(&pool, "a").await.unwrap().unwrap().id,
        blocked
    );
    assert!(
        queue::claim_next(&pool, "a").await.unwrap().is_none(),
        "{third} must remain queued"
    );
}
