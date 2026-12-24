use serde_json::{Value, json};
use wormation_app::{
    flow_health::{self as health, Entry, ProblemKind, Query, State},
    published_fleet::{DependencyStatus, TriggerStatus},
};
use wormation_db::{DEFAULT_TENANT_ID as TENANT, PgPool, Uuid, event_triggers, flows, versions};
use wormation_engine::FlowDefinition;

async fn save(pool: &PgPool, tenant: Uuid, name: &str, nodes: Value, enabled: bool) -> Uuid {
    let definition: FlowDefinition = serde_json::from_value(json!({"nodes": nodes})).unwrap();
    flows::save(
        pool,
        tenant,
        flows::Save {
            id: None,
            name,
            definition: &definition,
            enabled,
            settings: None,
            credentials: &[],
            registrations: &wormation_triggers::registrations(&definition).unwrap(),
        },
    )
    .await
    .unwrap()
    .unwrap()
    .id
}

async fn run(pool: &PgPool, tenant: Uuid, flow: Uuid, minutes: i32, mode: &str, error: &str) {
    sqlx::query(
        "INSERT INTO runs (tenant_id, flow_id, flow_version, definition, status, trigger, mode, error, created_at, started_at, finished_at)
         SELECT $1, $2, 1, '{}', CASE WHEN $5 = '' THEN 'succeeded' ELSE 'failed' END::run_status, 'cron', $4,
                nullif($5, ''), t, t, t FROM (SELECT now() - $3 * interval '1 minute' AS t) at",
    )
    .bind(tenant)
    .bind(flow)
    .bind(minutes)
    .bind(mode)
    .bind(error)
    .execute(pool)
    .await
    .unwrap();
}

async fn switch_off(pool: &PgPool, flow: Uuid) {
    let row = flows::get(pool, TENANT, flow).await.unwrap().unwrap();
    versions::set_active(pool, &row, None, false, &[])
        .await
        .unwrap()
        .unwrap();
}

fn start() -> Value {
    json!([{"id":"start","type":"trigger.start"}, {"id":"api","name":"Load orders","type":"core.set"}])
}

async fn list(pool: &PgPool, query: Query) -> health::Page {
    health::list(pool, TENANT, query).await.unwrap()
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn health_explains_each_state_and_puts_failures_first(pool: PgPool) {
    const FAILED: &str = "node `api` failed: error 401:\n  token expired";
    let failing = save(&pool, TENANT, "Failing", start(), true).await;
    run(&pool, TENANT, failing, 200, "trigger", "").await;
    for minutes in [90, 30, 10] {
        run(&pool, TENANT, failing, minutes, "trigger", FAILED).await;
    }
    // A manual test must not hide that production fails.
    run(&pool, TENANT, failing, 1, "manual", "").await;

    let recovered = save(&pool, TENANT, "Recovered", start(), true).await;
    run(&pool, TENANT, recovered, 30, "trigger", "timed out").await;
    run(&pool, TENANT, recovered, 10, "trigger", "").await;

    let weekly = save(&pool, TENANT, "Weekly", start(), true).await;
    run(&pool, TENANT, weekly, 3 * 24 * 60, "trigger", "timed out").await;

    let healthy = save(&pool, TENANT, "Healthy", start(), true).await;
    run(&pool, TENANT, healthy, 5, "trigger", "").await;
    // An old failure is history once later executions succeed.
    run(&pool, TENANT, healthy, 2 * 24 * 60, "trigger", "old").await;
    run(&pool, TENANT, healthy, 3, "manual", "manual test").await;

    let inactive = save(&pool, TENANT, "Inactive", start(), true).await;
    run(&pool, TENANT, inactive, 5, "trigger", FAILED).await;
    switch_off(&pool, inactive).await;
    let called = json!([{"id":"in","type":"trigger.subflow"}]);
    let subflow = save(&pool, TENANT, "Called while inactive", called, true).await;
    run(&pool, TENANT, subflow, 5, "trigger", "boom").await;
    switch_off(&pool, subflow).await;

    let cron =
        |id: &str| json!([{"id":id,"type":"trigger.cron","config":{"expression":"0 0 * * * *"}}]);
    let late = save(&pool, TENANT, "Late schedule", cron("late"), true).await;
    let lost = save(&pool, TENANT, "Lost schedule", cron("lost"), true).await;
    let feed = json!([{"id":"rss","type":"trigger.rss","config":{"url":"https://news.example.test/private"}}]);
    let feed = save(&pool, TENANT, "Broken feed", feed, true).await;
    let claim = event_triggers::claim(&pool).await.unwrap().unwrap();
    event_triggers::finish(&pool, &claim, event_triggers::PollResult::SourceError)
        .await
        .unwrap();
    sqlx::query("UPDATE trigger_registrations SET next_fire_at = now() - interval '6 minutes' WHERE flow_id = $1")
        .bind(late)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM trigger_registrations WHERE flow_id = $1")
        .bind(lost)
        .execute(&pool)
        .await
        .unwrap();

    let calls = json!([
        {"id":"start","type":"trigger.start"},
        {"id":"gone","name":"Notify","type":"core.executeFlow","config":{"flowId":Uuid::new_v4()}},
        {"id":"dynamic","type":"core.executeFlow","config":{"flowId":"{{ $vars.PRIVATE }}"}},
        {"id":"fine","type":"core.executeFlow","config":{"flowId":subflow}},
    ]);
    let caller = save(&pool, TENANT, "Missing target", calls, true).await;
    let dynamic = json!([
        {"id":"start","type":"trigger.start"},
        {"id":"dynamic","type":"core.executeFlow","config":{"flowId":"{{ $vars.PRIVATE }}"}},
    ]);
    let dynamic = save(&pool, TENANT, "Dynamic target", dynamic, true).await;

    save(&pool, TENANT, "Draft only", start(), false).await;
    let archived = save(&pool, TENANT, "Archived", start(), true).await;
    run(&pool, TENANT, archived, 5, "trigger", FAILED).await;
    wormation_db::workflow_archive::set_archived(&pool, TENANT, archived, None, true)
        .await
        .unwrap();
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO tenants (slug, name) VALUES ('other', 'Other') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let foreign = save(&pool, other, "Foreign", start(), true).await;
    run(&pool, other, foreign, 5, "trigger", FAILED).await;

    let page = list(&pool, Query::default()).await;
    let find = |id: Uuid| -> &Entry { page.flows.iter().find(|flow| flow.id == id).unwrap() };
    let states = |state| -> Vec<&str> {
        page.flows
            .iter()
            .filter(|flow| flow.state == state)
            .map(|flow| flow.name.as_str())
            .collect()
    };
    assert_eq!(
        states(State::Failing),
        [
            "Failing",
            "Called while inactive",
            "Broken feed",
            "Late schedule",
            "Lost schedule",
            "Missing target",
            "Weekly"
        ]
    );
    assert_eq!(states(State::Warning), ["Recovered"]);
    assert_eq!(states(State::Healthy), ["Dynamic target", "Healthy"]);
    assert_eq!(states(State::Inactive), ["Inactive"]);
    assert!(page.flows.is_sorted_by_key(|flow| flow.state));
    let counts = &page.counts;
    assert_eq!(
        [
            counts.failing,
            counts.warning,
            counts.healthy,
            counts.inactive
        ],
        [7, 1, 2, 1]
    );

    let problem = &find(failing).problems[0];
    assert_eq!(problem.kind, ProblemKind::ExecutionsFailing);
    assert_eq!(problem.failures, 3);
    assert_eq!(problem.node_name.as_deref(), Some("Load orders"));
    assert_eq!(problem.message.as_deref(), Some("error 401: token expired"));
    let activity = &find(failing).activity;
    assert_eq!(activity.failed.iter().sum::<u32>(), 3);
    assert_eq!(activity.succeeded.iter().sum::<u32>(), 1);
    assert_eq!(activity.failed[23], 2);
    assert_eq!(activity.failed[22], 1);
    assert_eq!(activity.succeeded[20], 1);
    assert_eq!(
        find(recovered).problems[0].kind,
        ProblemKind::ExecutionsRecovered
    );
    for (flow, status) in [
        (late, TriggerStatus::Overdue),
        (lost, TriggerStatus::Unregistered),
        (feed, TriggerStatus::Failed),
    ] {
        assert!(find(flow).problems[0].trigger_status == Some(status));
    }
    let problems = &find(caller).problems;
    assert_eq!(problems.len(), 1);
    assert!(problems[0].dependency_status == Some(DependencyStatus::Missing));
    assert_eq!(problems[0].node_name.as_deref(), Some("Notify"));
    assert!(find(dynamic).problems.is_empty());
    let wire = serde_json::to_string(&page).unwrap();
    for private in [
        "PRIVATE",
        "news.example.test",
        "Foreign",
        "Draft only",
        "Archived",
    ] {
        assert!(!wire.contains(private), "{private}");
    }

    // Filters narrow the list but not the totals.
    let found = list(
        &pool,
        Query {
            search: "SCHEDULE".into(),
            states: vec![State::Failing, State::Warning],
            ..Default::default()
        },
    )
    .await;
    assert_eq!(found.flows.len(), 2);
    assert_eq!(found.counts.failing, 7);
    let mut paged = Vec::new();
    let mut offset = Some(0);
    while let Some(start) = offset {
        let part = list(
            &pool,
            Query {
                offset: start,
                limit: Some(4),
                ..Default::default()
            },
        )
        .await;
        paged.extend(part.flows.into_iter().map(|flow| flow.id));
        offset = part.next_offset;
    }
    let all: Vec<_> = page.flows.iter().map(|flow| flow.id).collect();
    assert_eq!(paged, all);

    // A new version stays a warning until it has finished an execution.
    sqlx::query(
        "INSERT INTO flow_versions (tenant_id, flow_id, version, name, definition, settings)
         SELECT tenant_id, flow_id, 2, name, definition, settings FROM flow_versions WHERE flow_id = $1",
    )
    .bind(failing)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE flows SET published_version = 2 WHERE id = $1")
        .bind(failing)
        .execute(&pool)
        .await
        .unwrap();
    let search = || Query {
        search: "Failing".into(),
        ..Default::default()
    };
    let fixed = list(&pool, search()).await;
    assert_eq!(fixed.flows[0].state, State::Warning);
    assert_eq!(fixed.flows[0].problems[0].version, Some(1));
}

/// More flows than one batch of definitions.
#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn health_counts_flows_beyond_one_batch(pool: PgPool) {
    for index in 0..51 {
        save(&pool, TENANT, &format!("Flow {index}"), start(), true).await;
    }
    let page = list(&pool, Query::default()).await;
    assert_eq!(page.counts.healthy, 51);
    assert_eq!((page.flows.len(), page.next_offset), (50, Some(50)));
}
