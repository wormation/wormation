use clap::Parser;
use serde_json::json;
use std::time::Duration;
use wormation_db::{
    DEFAULT_TENANT_ID as TENANT, PgPool, RunStatus, Uuid, approvals, flows,
    queue::{self, RunMode, Start},
    retention::FlowSettings,
    subflows, users, workers,
};
use wormation_engine::FlowDefinition;
use wormation_queue::{Config, Kind, Runtime};

const WORKER: Uuid = Uuid::from_u128(262);
const PEER: Uuid = Uuid::from_u128(263);

#[derive(Parser)]
struct Options {
    #[command(flatten)]
    config: Config,
}

async fn flow(pool: &PgPool, settings: FlowSettings) -> Uuid {
    save(pool, TENANT, settings, "trigger.manual").await
}
async fn save(pool: &PgPool, tenant: Uuid, settings: FlowSettings, trigger: &str) -> Uuid {
    let definition: FlowDefinition =
        serde_json::from_value(json!({"nodes":[{"id":"start","type":trigger,"config":{}}]}))
            .unwrap();
    flows::save(
        pool,
        tenant,
        flows::Save {
            id: None,
            name: &Uuid::new_v4().to_string(),
            definition: &definition,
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
async fn enqueue(pool: &PgPool, flow: Uuid, mode: RunMode) -> Uuid {
    queue::enqueue(
        pool,
        TENANT,
        flow,
        Start::new("start", mode),
        &json!({"key":"order"}),
        None,
    )
    .await
    .unwrap()
    .unwrap()
}
async fn next(runtime: &Runtime) -> queue::ClaimedRun {
    tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            if let Some(run) = runtime.queue.claim_next(WORKER).await.unwrap() {
                return run;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("run was not dispatched")
}
async fn finish(pool: &PgPool, runtime: &Runtime, run: queue::ClaimedRun) {
    queue::finish(pool, run.claim(), RunStatus::Succeeded, None)
        .await
        .unwrap();
    runtime.queue.ack(run.claim()).await.unwrap();
}

async fn matrix(pool: PgPool, kind: &str) {
    for instance_id in [WORKER, PEER] {
        workers::report(
            &pool,
            workers::Report {
                instance_id,
                worker_id: "same",
                version: "test",
                build_commit: None,
                credential_key_id: "",
                backends: None,
                claims: Some(0),
            },
        )
        .await
        .unwrap();
    }
    let prefix = Uuid::new_v4().simple().to_string();
    let config = Options::parse_from([
        "test",
        "--queue-backend",
        kind,
        "--redis-prefix",
        &prefix,
        "--kafka-topic-prefix",
        &prefix,
        "--kafka-partitions",
        "2",
        "--queue-outbox-poll-ms",
        "20",
        "--redis-lease-secs",
        "10",
    ])
    .config;
    let id = flow(
        &pool,
        FlowSettings {
            max_concurrent_runs: Some(1),
            admission_key_path: Some("key".to_owned().try_into().unwrap()),
            ..Default::default()
        },
    )
    .await;
    let pg = Options::parse_from([
        "test",
        "--queue-backend",
        "postgres",
        "--event-bus",
        "postgres",
    ])
    .config;
    let original = Runtime::start(pool.clone(), pg.clone(), false)
        .await
        .unwrap();
    let parked = park_approval(&pool, &original, id).await;
    let first = enqueue(&pool, id, RunMode::Trigger).await;
    let second = enqueue(&pool, id, RunMode::Trigger).await;
    let manual = enqueue(&pool, id, RunMode::Manual).await;
    let server = Runtime::start(pool.clone(), config.clone(), true)
        .await
        .unwrap();
    let runtime = Runtime::start(pool.clone(), config, false).await.unwrap();
    server.health(&pool).await.unwrap();
    let mut events = server.events.subscribe();
    if runtime.queue.kind() == Kind::Postgres {
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM run_dispatch_outbox")
                .fetch_one(&pool)
                .await
                .unwrap(),
            0
        );
    }
    // Simulate a pause between the preflight and broker delivery. The peer
    // must receive the original manual run even if a reservation was taken.
    tokio::time::timeout(Duration::from_secs(8), async {
        while sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM run_dispatch_outbox WHERE run_id=$1)",
        )
        .bind(manual)
        .fetch_one(&pool)
        .await
        .unwrap()
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    // Hold the writer across reservation/fetch. Observe the actual lock wait
    // before allowing the setter to commit, even on a slow broker.
    let mut writer = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE workflow_dispatch_control IN EXCLUSIVE MODE")
        .execute(&mut *writer)
        .await
        .unwrap();
    sqlx::query("UPDATE worker_registrations SET individually_paused=true WHERE instance_id=$1")
        .bind(PEER)
        .execute(&mut *writer)
        .await
        .unwrap();
    let queue = runtime.queue.clone();
    let pool_for_probe = pool.clone();
    let contender = tokio::spawn(async move {
        loop {
            assert!(queue.claim_next(PEER).await.unwrap().is_none());
            // Only the first blocked delivery matters. Empty broker probes
            // can precede it when another partition is selected.
            if !workers::eligible(&pool_for_probe, PEER).await.unwrap() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
    tokio::time::timeout(Duration::from_secs(8), async {
        while !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM pg_locks
            WHERE relation='workflow_dispatch_control'::regclass AND NOT granted
              AND pg_backend_pid()=ANY(pg_blocking_pids(pid)))",
        )
        .fetch_one(&mut *writer)
        .await
        .unwrap()
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    writer.commit().await.unwrap();
    contender.await.unwrap();
    let run = next(&runtime).await;
    assert_eq!(run.attempts, 1);
    assert_eq!(
        workers::set_pause(&pool, Some(PEER), false, false)
            .await
            .unwrap(),
        workers::ControlResult::Applied
    );
    assert_eq!(run.id, manual);
    let mut contenders = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let queue = runtime.queue.clone();
        contenders.spawn(async move { queue.claim_next(PEER).await.unwrap() });
    }
    while let Some(r) = contenders.join_next().await {
        assert!(r.unwrap().is_none());
    }
    finish(&pool, &runtime, run).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while events.recv().await.unwrap() != manual {}
    })
    .await
    .unwrap();
    for expected in [first, second] {
        let run = next(&runtime).await;
        assert_eq!(run.id, expected);
        let mut tx = pool.begin().await.unwrap();
        assert!(
            queue::claim_by_id(&mut tx, PEER, TENANT, expected)
                .await
                .unwrap()
                .is_none()
        );
        tx.rollback().await.unwrap();
        finish(&pool, &runtime, run).await;
    }
    assert_eq!(runtime.queue.depth().await.unwrap(), 0);

    // Delays survive release. A second delivery of an old envelope must not
    // bypass the due time, even with no other runnable work.
    let delayed = enqueue(&pool, id, RunMode::Manual).await;
    let claimed = next(&runtime).await;
    assert_eq!(claimed.id, delayed);
    queue::node_started(&pool, claimed.claim(), "wait")
        .await
        .unwrap();
    let due = chrono::Utc::now() + chrono::Duration::milliseconds(400);
    queue::node_delayed(&pool, claimed.claim(), "wait", due, None, true)
        .await
        .unwrap();
    runtime.queue.ack(claimed.claim()).await.unwrap();
    assert_eq!(
        workers::set_pause(&pool, None, true, false).await.unwrap(),
        workers::ControlResult::Applied
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(runtime.queue.claim_next(WORKER).await.unwrap().is_none());
    assert_eq!(
        workers::set_pause(&pool, None, false, false).await.unwrap(),
        workers::ControlResult::Applied
    );
    let resumed = next(&runtime).await;
    assert_eq!(resumed.id, delayed);
    assert_eq!(resumed.attempts, claimed.attempts + 1);
    assert!(chrono::Utc::now() >= due);
    queue::node_started(&pool, resumed.claim(), "retry")
        .await
        .unwrap();
    queue::node_delayed(
        &pool,
        resumed.claim(),
        "retry",
        chrono::Utc::now(),
        Some("retry"),
        true,
    )
    .await
    .unwrap();
    runtime.queue.ack(resumed.claim()).await.unwrap();
    assert_eq!(
        workers::set_pause(&pool, None, true, false).await.unwrap(),
        workers::ControlResult::Applied
    );
    assert!(runtime.queue.claim_next(WORKER).await.unwrap().is_none());
    assert_eq!(
        workers::set_pause(&pool, None, false, false).await.unwrap(),
        workers::ControlResult::Applied
    );
    let retry = next(&runtime).await;
    assert_eq!((retry.id, retry.attempts), (delayed, resumed.attempts + 1));
    finish(&pool, &runtime, retry).await;

    // Lose the worker without calling ack. PostgreSQL must refuse late writes
    // from the orphan after the next worker obtains a new attempt.
    let lost = enqueue(&pool, id, RunMode::Manual).await;
    let orphan = next(&runtime).await;
    assert_eq!(orphan.id, lost);
    queue::node_started(&pool, orphan.claim(), "interrupted")
        .await
        .unwrap();
    runtime.queue.heartbeat(orphan.claim()).await.unwrap();
    sqlx::query(
        "UPDATE runs SET heartbeat_at=now()-interval '2 minutes' WHERE tenant_id=$1 AND id=$2",
    )
    .bind(TENANT)
    .bind(lost)
    .execute(&pool)
    .await
    .unwrap();
    if runtime.queue.kind() == Kind::Redis {
        assert_eq!(runtime.queue.recover_stale(60, 3).await.unwrap(), 0);
        tokio::time::sleep(Duration::from_secs(11)).await;
    }
    assert_eq!(
        workers::set_pause(&pool, None, true, false).await.unwrap(),
        workers::ControlResult::Applied
    );
    assert_eq!(runtime.queue.recover_stale(60, 3).await.unwrap(), 1);
    assert!(runtime.queue.claim_next(WORKER).await.unwrap().is_none());
    assert_eq!(
        workers::set_pause(&pool, None, false, true).await.unwrap(),
        workers::ControlResult::Applied
    );
    let winner = next(&runtime).await;
    assert_eq!(winner.id, lost);
    assert_eq!(winner.attempts, orphan.attempts + 1);
    let stale_output = queue::PortOutput {
        port: "main",
        items_json: r#"[{"late":true}]"#,
        item_count: 1,
        lineage_json: None,
    };
    // Whether the repository reports a lost claim or ignores the write, it
    // must not persist a stale checkpoint or return data from that attempt.
    let _ = queue::node_succeeded(
        &pool,
        orphan.claim(),
        "interrupted",
        queue::NodeCompletion {
            outputs: &[stale_output],
            ..Default::default()
        },
    )
    .await;
    assert!(
        queue::port_items(&pool, TENANT, lost, "interrupted", "main")
            .await
            .unwrap()
            .is_empty()
    );
    queue::finish(&pool, orphan.claim(), RunStatus::Failed, Some("late"))
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT status::text FROM runs WHERE tenant_id=$1 AND id=$2"
        )
        .bind(TENANT)
        .bind(lost)
        .fetch_one(&pool)
        .await
        .unwrap(),
        "running"
    );
    finish(&pool, &runtime, winner).await;

    suspended(&pool, &runtime, id, parked).await;
    if kind != "postgres"
        && let Ok(project) = std::env::var("TEST_QUEUE_PROJECT")
    {
        broker_outage(&pool, &server, &runtime, id, &project).await;
    }
    let handler = save(&pool, TENANT, FlowSettings::default(), "trigger.error").await;
    let source = flow(
        &pool,
        FlowSettings {
            error_flow_id: Some(handler),
            ..Default::default()
        },
    )
    .await;
    enqueue(&pool, source, RunMode::Trigger).await;
    let exhausted = next(&runtime).await;
    runtime.queue.ack(exhausted.claim()).await.unwrap();
    sqlx::query(
        "UPDATE runs SET heartbeat_at=now()-interval '2 minutes' WHERE tenant_id=$1 AND id=$2",
    )
    .bind(TENANT)
    .bind(exhausted.id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(runtime.queue.recover_stale(60, 1).await.unwrap(), 1);
    let error = next(&runtime).await;
    assert_eq!(error.flow_id, handler);
    finish(&pool, &runtime, error).await;

    keyed_failure(&pool, &runtime).await;
    concurrent_caps(&pool, &runtime).await;
    fairness(&pool, &runtime).await;
    let waiting = enqueue(&pool, id, RunMode::Manual).await;
    let rollback = Runtime::start(pool.clone(), pg, true).await.unwrap();
    assert_eq!(runtime.matches(&pool).await.unwrap(), kind == "postgres");
    let run = next(&rollback).await;
    assert_eq!(run.id, waiting);
    finish(&pool, &rollback, run).await;
    let wait = enqueue(&pool, id, RunMode::Manual).await;
    let run = next(&rollback).await;
    queue::node_started(&pool, run.claim(), "wait")
        .await
        .unwrap();
    let due = chrono::Utc::now() + chrono::Duration::milliseconds(500);
    queue::node_delayed(&pool, run.claim(), "wait", due, None, true)
        .await
        .unwrap();
    rollback.queue.ack(run.claim()).await.unwrap();
    let restored = Runtime::start(pool.clone(), runtime.config.clone(), true)
        .await
        .unwrap();
    let resumed = next(&restored).await;
    assert_eq!(resumed.id, wait);
    assert!(chrono::Utc::now() >= due);
    finish(&pool, &restored, resumed).await;
}

async fn keyed_failure(pool: &PgPool, runtime: &Runtime) {
    let id = flow(
        pool,
        FlowSettings {
            admission_key_path: Some("key".to_owned().try_into().unwrap()),
            ..Default::default()
        },
    )
    .await;
    let first = enqueue(pool, id, RunMode::Trigger).await;
    let second = enqueue(pool, id, RunMode::Trigger).await;
    let other = queue::enqueue(
        pool,
        TENANT,
        id,
        Start::new("start", RunMode::Trigger),
        &json!({"key":"other"}),
        None,
    )
    .await
    .unwrap()
    .unwrap();
    let a = next(runtime).await;
    let b = next(runtime).await;
    let (owner, sibling) = if a.id == first { (a, b) } else { (b, a) };
    assert_eq!((owner.id, sibling.id), (first, other));
    queue::finish(
        pool,
        owner.claim(),
        RunStatus::Failed,
        Some("key owner failed"),
    )
    .await
    .unwrap();
    runtime.queue.ack(owner.claim()).await.unwrap();
    let successor = next(runtime).await;
    assert_eq!(successor.id, second);
    finish(pool, runtime, successor).await;
    finish(pool, runtime, sibling).await;
}

async fn concurrent_caps(pool: &PgPool, runtime: &Runtime) {
    queue::set_tenant_concurrency(pool, TENANT, Some(2))
        .await
        .unwrap();
    let restricted = flow(
        pool,
        FlowSettings {
            max_concurrent_runs: Some(1),
            ..Default::default()
        },
    )
    .await;
    let sibling = flow(pool, FlowSettings::default()).await;
    let mut ids = std::collections::HashSet::new();
    for flow in [
        restricted, sibling, restricted, sibling, restricted, sibling, restricted, sibling,
    ] {
        ids.insert(enqueue(pool, flow, RunMode::Manual).await);
    }
    let mut running = vec![next(runtime).await];
    let mut slots = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let queue = runtime.queue.clone();
        slots.spawn(async move { queue.claim_next(PEER).await.unwrap() });
    }
    while let Some(result) = slots.join_next().await {
        if let Some(run) = result.unwrap() {
            running.push(run);
        }
    }
    assert!(running.len() <= 2);
    if running.len() == 1 {
        running.push(next(runtime).await);
    }
    assert!(running.iter().filter(|r| r.flow_id == restricted).count() <= 1);
    assert!(runtime.queue.claim_next(PEER).await.unwrap().is_none());
    for run in running {
        assert!(ids.remove(&run.id));
        finish(pool, runtime, run).await;
    }
    while !ids.is_empty() {
        let run = next(runtime).await;
        assert!(ids.remove(&run.id));
        finish(pool, runtime, run).await;
    }
    queue::set_tenant_concurrency(pool, TENANT, None)
        .await
        .unwrap();
}

async fn fairness(pool: &PgPool, runtime: &Runtime) {
    let quiet = Uuid::new_v4();
    sqlx::query("INSERT INTO tenants(id,slug,name) VALUES($1,'quiet','Quiet')")
        .bind(quiet)
        .execute(pool)
        .await
        .unwrap();
    let busy = flow(pool, FlowSettings::default()).await;
    let other = save(pool, quiet, FlowSettings::default(), "trigger.manual").await;
    let mut tx = pool.begin().await.unwrap();
    for _ in 0..500 {
        queue::enqueue(
            &mut *tx,
            TENANT,
            busy,
            Start::new("manual", RunMode::Manual),
            &json!({}),
            None,
        )
        .await
        .unwrap()
        .unwrap();
    }
    let target = queue::enqueue(
        &mut *tx,
        quiet,
        other,
        Start::new("manual", RunMode::Manual),
        &json!({}),
        None,
    )
    .await
    .unwrap()
    .unwrap();
    tx.commit().await.unwrap();
    let mut found = false;
    for _ in 0..4 {
        let run = next(runtime).await;
        found = run.id == target;
        finish(pool, runtime, run).await;
        if found {
            break;
        }
    }
    assert!(found, "quiet tenant starved behind noisy tenant");
    sqlx::query("UPDATE runs SET status='cancelled',finished_at=now() WHERE tenant_id=$1 AND flow_id=$2 AND status='queued'")
        .bind(TENANT).bind(busy).execute(pool).await.unwrap();
}

async fn broker_outage(
    pool: &PgPool,
    server: &Runtime,
    runtime: &Runtime,
    id: Uuid,
    project: &str,
) {
    // Only the isolated Compose project created by bench/test-brokers.sh.
    assert!(
        project
            .strip_prefix("wormation-brokers-")
            .is_some_and(|s| s.parse::<u32>().is_ok())
    );
    let service = if runtime.queue.kind() == Kind::Redis {
        "valkey"
    } else {
        "kafka"
    };
    let container = format!("{project}-{service}-1");
    let docker = |action: &str| {
        assert!(
            std::process::Command::new("docker")
                .args([action, &container])
                .status()
                .unwrap()
                .success()
        )
    };
    docker("pause");
    let mut ids = std::collections::HashSet::new();
    for _ in 0..10 {
        ids.insert(enqueue(pool, id, RunMode::Manual).await);
    }
    let probe = tokio::time::timeout(Duration::from_secs(1), server.health(pool)).await;
    let pending = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM run_dispatch_outbox WHERE tenant_id=$1 AND run_id=ANY($2)",
    )
    .bind(TENANT)
    .bind(ids.iter().copied().collect::<Vec<_>>())
    .fetch_one(pool)
    .await
    .unwrap();
    docker("unpause");
    assert!(!matches!(probe, Ok(Ok(()))));
    assert_eq!(pending, 10);
    for _ in 0..10 {
        let run = next(runtime).await;
        assert!(ids.remove(&run.id));
        finish(pool, runtime, run).await;
    }
    assert!(ids.is_empty());
    if runtime.queue.kind() == Kind::Redis {
        // Simulate replacement with an empty primary after the relay has
        // deleted the acknowledged dispatch. Only touch this test's container.
        runtime.queue.recover_stale(60, 3).await.unwrap();
        let pending = enqueue(pool, id, RunMode::Manual).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            while sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM run_dispatch_outbox WHERE tenant_id=$1 AND run_id=$2)",
            )
            .bind(TENANT)
            .bind(pending)
            .fetch_one(pool)
            .await
            .unwrap()
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert!(
            std::process::Command::new("docker")
                .args(["exec", &container, "valkey-cli", "FLUSHDB"])
                .status()
                .unwrap()
                .success()
        );
        runtime.queue.recover_stale(60, 3).await.unwrap();
        let replayed = next(runtime).await;
        assert_eq!(replayed.id, pending);
        finish(pool, runtime, replayed).await;
    }
}

async fn park_approval(pool: &PgPool, runtime: &Runtime, id: Uuid) -> (Uuid, Uuid) {
    let user = users::create(pool, TENANT, "review@example.invalid", "Reviewer", "unused")
        .await
        .unwrap();
    let approval = enqueue(pool, id, RunMode::Manual).await;
    let run = next(runtime).await;
    queue::node_started(pool, run.claim(), "review")
        .await
        .unwrap();
    assert_eq!(
        approvals::advance(
            pool,
            TENANT,
            run.claim(),
            "review",
            approvals::Request {
                approver_email: &user.email,
                prompt: "Proceed?",
                timeout_seconds: 300,
            },
            None
        )
        .await
        .unwrap(),
        approvals::Advance::Parked
    );
    runtime.queue.ack(run.claim()).await.unwrap();
    (approval, user.id)
}

async fn suspended(pool: &PgPool, runtime: &Runtime, id: Uuid, (approval, user_id): (Uuid, Uuid)) {
    let decision =
        sqlx::query_scalar("SELECT id FROM run_approvals WHERE tenant_id=$1 AND run_id=$2")
            .bind(TENANT)
            .bind(approval)
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(
        approvals::decide(
            pool,
            TENANT,
            user_id,
            decision,
            approvals::Decision::Approve
        )
        .await
        .unwrap(),
        approvals::DecisionResult::Recorded
    );
    let run = next(runtime).await;
    assert_eq!(run.id, approval);
    finish(pool, runtime, run).await;

    let breakpoint = queue::enqueue(
        pool,
        TENANT,
        id,
        Start {
            breakpoint_nodes: &["stop".into()],
            ..Start::new("manual", RunMode::Manual)
        },
        &json!({}),
        None,
    )
    .await
    .unwrap()
    .unwrap();
    let run = next(runtime).await;
    assert!(
        queue::park_breakpoint(pool, TENANT, run.claim(), "stop", None)
            .await
            .unwrap()
    );
    runtime.queue.ack(run.claim()).await.unwrap();
    let pause =
        sqlx::query_scalar("SELECT breakpoint_pause_id FROM runs WHERE tenant_id=$1 AND id=$2")
            .bind(TENANT)
            .bind(breakpoint)
            .fetch_one(pool)
            .await
            .unwrap();
    assert!(
        queue::continue_breakpoint(pool, TENANT, breakpoint, pause)
            .await
            .unwrap()
    );
    let run = next(runtime).await;
    assert_eq!(run.id, breakpoint);
    finish(pool, runtime, run).await;

    let child = save(pool, TENANT, FlowSettings::default(), "trigger.subflow").await;
    let parent = enqueue(pool, id, RunMode::Manual).await;
    let run = next(runtime).await;
    let attempt = queue::node_started(pool, run.claim(), "child")
        .await
        .unwrap();
    let result = subflows::dispatch(
        pool,
        subflows::Call {
            claim: run.claim(),
            tenant: TENANT,
            node: "child",
            key: "child",
            attempt,
            target: &wormation_triggers::subflow::Target::Flow(child),
            inputs: &[json!({})],
            wait: true,
            deadline: None,
            byte_limit: 65536,
        },
    )
    .await
    .unwrap();
    assert!(matches!(result, subflows::Dispatch::Waiting));
    runtime.queue.ack(run.claim()).await.unwrap();
    let run = next(runtime).await;
    assert_eq!(run.flow_id, child);
    finish(pool, runtime, run).await;
    let run = next(runtime).await;
    assert_eq!(run.id, parent);
    finish(pool, runtime, run).await;
}

#[test]
fn secrets_do_not_enter_diagnostics() {
    let mut config = Options::parse_from([
        "test",
        "--queue-backend",
        "redis",
        "--redis-url",
        "rediss://user:test-password@localhost:6379",
        "--kafka-sasl-password",
        "test-password",
    ])
    .config;
    config.validate().unwrap();
    assert!(!format!("{config:?}").contains("test-password"));
    assert_eq!(config.identity(config.queue_backend), "redis:wormation");
    assert!(Options::try_parse_from(["test", "--execution-store", "kafka"]).is_err());
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn postgres(pool: PgPool) {
    matrix(pool, "postgres").await
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres and Valkey"]
async fn valkey(pool: PgPool) {
    if std::env::var_os("TEST_QUEUE_VALKEY").is_some() {
        matrix(pool, "redis").await
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres and Kafka"]
async fn kafka(pool: PgPool) {
    if std::env::var_os("TEST_QUEUE_KAFKA").is_some() {
        matrix(pool, "kafka").await
    }
}
