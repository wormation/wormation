use super::{Config, run};
use clap::Parser;
use serde_json::json;
use sqlx::ConnectOptions;
use std::time::Duration;
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;
use wormation_db::{DEFAULT_TENANT_ID as TENANT, PgPool, Uuid, flows, queue, workers};

async fn wait_for(pool: &PgPool, sql: &'static str, id: Uuid) {
    timeout(Duration::from_secs(25), async {
        while !sqlx::query_scalar::<_, bool>(sql)
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap()
        {
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out: {sql}"));
}

async fn submit(pool: &PgPool, flow: Uuid) -> Uuid {
    queue::enqueue(
        pool,
        TENANT,
        flow,
        queue::Start::new("start", queue::RunMode::Manual),
        &json!({}),
        None,
    )
    .await
    .unwrap()
    .unwrap()
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn two_workers_drain_and_resume_with_the_same_label(pool: PgPool) {
    let shutdown = CancellationToken::new();
    let start = || {
        let mut config = Config::parse_from([
            "worker",
            "--worker-id",
            "same",
            "--queue-backend",
            "postgres",
            "--event-bus",
            "postgres",
            "--poll-secs",
            "1",
        ]);
        config.database_url = Some(pool.connect_options().to_url_lossy().to_string());
        // Keep the isolated workers independent of local deployment files.
        config.ssh_commands_file = None;
        config.external_secrets_file = None;
        config.credentials_private_key = None;
        config.credentials_private_key_file = None;
        config.metrics_listen = None;
        tokio::spawn(run(config, shutdown.clone()))
    };
    let definition = serde_json::from_value(
        json!({"nodes":[{"id":"start","type":"trigger.start","config":{}}]}),
    )
    .unwrap();
    let flow = flows::save(
        &pool,
        TENANT,
        flows::Save {
            id: None,
            name: "drain",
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
    .id;
    let mut first = start();
    tokio::select! {
        result = &mut first => panic!("worker exited before registering: {result:?}"),
        _ = wait_for(&pool, "SELECT EXISTS(SELECT FROM worker_registrations WHERE instance_id <> $1)",Uuid::nil()) => {}
    }
    // Hold the first checkpoint until a heartbeat confirms the drain.
    let mut gate = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE node_runs IN SHARE MODE")
        .execute(&mut *gate)
        .await
        .unwrap();
    let initial = submit(&pool, flow).await;
    wait_for(
        &pool,
        "SELECT status='running' FROM runs WHERE id=$1",
        initial,
    )
    .await;
    let id = workers::list(&pool).await.unwrap()[0].instance_id;
    assert_eq!(
        workers::set_pause(&pool, Some(id), true, false)
            .await
            .unwrap(),
        workers::ControlResult::Applied
    );
    wait_for(
        &pool,
        "SELECT outstanding_claims=1 AND last_seen_at>pause_changed_at
         FROM worker_registrations WHERE instance_id=$1",
        id,
    )
    .await;
    gate.commit().await.unwrap();
    let done = "SELECT status='succeeded' AND attempts=1 FROM runs WHERE id=$1";
    wait_for(&pool, done, initial).await;
    let queued = submit(&pool, flow).await;
    sleep(Duration::from_millis(1200)).await;
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT attempts=0 FROM runs WHERE id=$1")
            .bind(queued)
            .fetch_one(&pool)
            .await
            .unwrap()
    );
    let peer = start();
    wait_for(&pool, done, queued).await;
    let rows = workers::list(&pool).await.unwrap();
    assert_eq!(rows.len(), 2);
    let other = rows.iter().find(|r| r.instance_id != id).unwrap();
    assert_eq!(
        workers::set_pause(&pool, Some(other.instance_id), true, false)
            .await
            .unwrap(),
        workers::ControlResult::Applied
    );
    assert_eq!(
        workers::set_pause(&pool, Some(id), false, false)
            .await
            .unwrap(),
        workers::ControlResult::Applied
    );
    wait_for(&pool, done, submit(&pool, flow).await).await;
    // Simulate a database that is reachable but cannot answer control reads.
    // The worker must fail closed, then recover without a restart or wake.
    sqlx::query("ALTER TABLE workflow_dispatch_control RENAME TO inaccessible_control")
        .execute(&pool)
        .await
        .unwrap();
    let pending = submit(&pool, flow).await;
    sleep(Duration::from_millis(1200)).await;
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT attempts=0 FROM runs WHERE id=$1")
            .bind(pending)
            .fetch_one(&pool)
            .await
            .unwrap()
    );
    sqlx::query("ALTER TABLE inaccessible_control RENAME TO workflow_dispatch_control")
        .execute(&pool)
        .await
        .unwrap();
    wait_for(&pool, done, pending).await;
    // Both workers keep their connections and identities through activation.
    let app = wormation_db::pool_options(3)
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    assert_eq!(
        workers::set_pause(&app, None, true, false).await.unwrap(),
        workers::ControlResult::Applied
    );
    let queued = submit(&app, flow).await;
    wait_for(
        &app,
        "SELECT count(*)=2 FROM worker_registrations CROSS JOIN workflow_dispatch_control
         WHERE instance_id <> $1 AND last_seen_at >= changed_at AND outstanding_claims=0",
        Uuid::nil(),
    )
    .await;
    assert!(wormation_db::activate_paused_protocol(&app).await.unwrap());
    let (paused, individual, live) = workers::directory(&app).await.unwrap();
    assert!(paused);
    assert_eq!(individual, 1);
    assert!(live.iter().all(|worker| worker.online));
    assert_eq!(
        workers::set_pause(&app, None, false, false).await.unwrap(),
        workers::ControlResult::Applied
    );
    wait_for(&app, done, queued).await;
    shutdown.cancel();
    for task in [first, peer] {
        task.await.unwrap().unwrap();
    }
}
