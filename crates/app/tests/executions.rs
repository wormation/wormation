use chrono::{TimeDelta, Timelike, Utc};
use serde_json::json;
use wormation_app::{
    Error,
    runs::{ListExecutions, execution_statistics, list_executions},
};
use wormation_db::{DEFAULT_TENANT_ID as TENANT, PgPool, Uuid, flows, retention, runs};

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn detailed_capture_requires_an_enabled_draft_run(pool: PgPool) {
    use wormation_app::runs::{Start, start};
    use wormation_nodes::{BuiltinOptions, Registry};

    let draft = serde_json::from_value(json!({
        "nodes": [{"id":"start","type":"trigger.start","name":"Start"}]
    }))
    .unwrap();
    let flow = flows::save(
        &pool,
        TENANT,
        flows::Save {
            id: None,
            name: "Capture mode fixture",
            definition: &draft,
            enabled: false,
            settings: None,
            credentials: &[],
            registrations: &[],
        },
    )
    .await
    .unwrap()
    .unwrap()
    .id;
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    for (definition, trace_detail, expected) in [
        (Some(&draft), false, false),
        (Some(&draft), true, true),
        (None, true, false),
    ] {
        let run = start(
            &pool,
            &registry,
            TENANT,
            Start {
                flow,
                draft: definition,
                trace_detail,
                trigger_node: None,
                target_node: None,
                stop_before_target: false,
                pinned_input: false,
                reuse_run: None,
                historical: None,
                breakpoint_nodes: &[],
                settings: None,
                input: &json!({}),
            },
        )
        .await
        .unwrap();
        let recorded = runs::get(&pool, TENANT, run).await.unwrap().unwrap();
        assert_eq!(recorded.trace_detail, expected);
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn starting_a_draft_validates_runtime_bindings(pool: PgPool) {
    use wormation_app::runs::{Start, start};
    use wormation_nodes::{BuiltinOptions, Registry};

    let flow = save_flow(&pool, TENANT, "Parameter expression fixture").await;
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    for (kind, field, expression, accepted) in [
        ("core.limit", "count", "{{ $json.count }}", true),
        ("core.limit", "count", "{{ 1+ }}", false),
        ("core.http", "credential", "{{ $json.credential }}", false),
        ("core.merge", "inputCount", "{{ 2 }}", false),
    ] {
        let draft = serde_json::from_value(json!({
            "nodes": [
                {"id":"start","type":"trigger.start","name":"Start"},
                {"id":"step","type":kind,"name":"Step","config":{"$expressions":{field:expression}}}
            ],
            "edges":[{"from":"start","to":"step","to_port":if kind == "core.merge" {"input1"} else {"main"}}]
        }))
        .unwrap();
        let result = start(
            &pool,
            &registry,
            TENANT,
            Start {
                flow,
                draft: Some(&draft),
                trace_detail: false,
                trigger_node: None,
                target_node: None,
                stop_before_target: false,
                pinned_input: false,
                reuse_run: None,
                historical: None,
                breakpoint_nodes: &[],
                settings: None,
                input: &json!({"count": 2}),
            },
        )
        .await;
        if accepted {
            let snapshot = runs::get(&pool, TENANT, result.unwrap())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(snapshot.definition.0, draft);
        } else {
            assert!(
                matches!(&result, Err(Error::Invalid(message)) if message.contains(field)),
                "{result:?}"
            );
        }
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn run_trace_enforces_ownership_retention_and_budget(pool: PgPool) {
    use wormation_app::run_trace::list;
    use wormation_db::{RunStatus, queue, trace};

    let flow = save_flow(&pool, TENANT, "Trace fixture").await;
    let definition = serde_json::from_value(json!({
        "nodes": [
            {"id":"start","type":"trigger.start","name":"Triggered"},
            {"id":"slow","type":"core.http","name":"Snapshot label"},
        ],
        "edges": [{"from":"start","to":"slow"}]
    }))
    .unwrap();
    let start = queue::Start {
        trace_detail: true,
        ..queue::Start::new("manual", queue::RunMode::Manual)
    };
    let id = queue::enqueue(
        &pool,
        TENANT,
        flow,
        start,
        &json!({"private":"input"}),
        Some(&definition),
    )
    .await
    .unwrap()
    .unwrap();
    let claim = queue::claim_next(&pool, "fixture")
        .await
        .unwrap()
        .unwrap()
        .claim();
    queue::node_started(&pool, claim, "slow").await.unwrap();
    let at = Utc::now();
    sqlx::query(
        "SELECT rustmation_append_trace($1, $2, $3, 'slow', 1,
             jsonb_build_array(jsonb_build_object('phase', 'execute', 'start_at', $4::timestamptz,
                 'end_at', $4::timestamptz)), false)
          FROM generate_series(1, 1999)",
    )
    .bind(TENANT)
    .bind(id)
    .bind(claim.attempt)
    .bind(at)
    .execute(&pool)
    .await
    .unwrap();
    let budget_rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM run_trace_budget WHERE tenant_id = $1 AND run_id = $2",
    )
    .bind(TENANT)
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(budget_rows, 0);
    // A run written before the migration can already have an allocation row.
    sqlx::query(
        "INSERT INTO run_trace_budget (tenant_id, run_id, allocated) VALUES ($1, $2, 1999)",
    )
    .bind(TENANT)
    .bind(id)
    .execute(&pool)
    .await
    .unwrap();
    let phases = [trace::Phase {
        phase: "execute".into(),
        start_at: at,
        end_at: Some(at),
        eligible_at: None,
    }];
    tokio::try_join!(
        trace::append(&pool, TENANT, claim, "slow", 1, &phases),
        trace::append(&pool, TENANT, claim, "slow", 1, &phases),
    )
    .unwrap();
    queue::finish(&pool, claim, RunStatus::Succeeded, None)
        .await
        .unwrap();
    let (records, capped) = trace::read(&pool, TENANT, id).await.unwrap();
    assert_eq!(records.len(), 2000);
    assert_eq!(records.last().unwrap().sequence, 2000);
    assert!(capped);
    let first = list(&pool, TENANT, id, "", 1, None).await.unwrap();
    let cursor = first.next_cursor.unwrap();
    let second = list(&pool, TENANT, id, &cursor, 1, None).await.unwrap();
    assert!(second.detailed && second.truncated);
    let measured = &second.nodes[0];
    assert_eq!(measured.name, "Snapshot label");
    assert_eq!(measured.segments.len(), 16);
    assert!(measured.segments_truncated);
    assert!(second.previous_cursor.is_some());
    assert_eq!(second.slowest[0].node_id, "slow");
    assert!(!serde_json::to_string(&second).unwrap().contains("private"));
    assert!(matches!(
        list(&pool, Uuid::new_v4(), id, "", 1, None).await,
        Err(Error::NotFound(_))
    ));
    assert!(matches!(
        list(&pool, TENANT, id, &cursor, 2, None).await,
        Err(Error::Invalid(_))
    ));
    sqlx::query("DELETE FROM runs WHERE tenant_id = $1 AND id = $2")
        .bind(TENANT)
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    let (records, capped) = trace::read(&pool, TENANT, id).await.unwrap();
    assert!(records.is_empty() && !capped);
}

async fn save_flow(pool: &PgPool, tenant: Uuid, name: &str) -> Uuid {
    let definition = serde_json::from_value(json!({
        "nodes": [{"id": "received", "type": "trigger.webhook", "name": "Renamed in editor"}]
    }))
    .unwrap();
    flows::save(
        pool,
        tenant,
        flows::Save {
            id: None,
            name,
            definition: &definition,
            enabled: false,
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

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn execution_overview_filters_pages_and_summarizes_retained_runs(pool: PgPool) {
    let other_tenant = sqlx::query_scalar(
        "INSERT INTO tenants (slug, name) VALUES ('other', 'Other') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let orders = save_flow(&pool, TENANT, "Order intake").await;
    let stock = save_flow(&pool, TENANT, "Stock sync").await;
    let private = save_flow(&pool, other_tenant, "Private flow").await;
    let to = Utc::now().with_nanosecond(0).unwrap();
    let from = to - TimeDelta::minutes(10);
    sqlx::query(
        "INSERT INTO runs (id, tenant_id, flow_id, trigger, trigger_node, definition, status,
                           created_at, started_at, finished_at, retry_of, data_policy)
         SELECT lpad(n::text, 32, '0')::uuid, CASE WHEN n = 10 THEN $4 ELSE $1 END,
                CASE WHEN n = 7 THEN $3 WHEN n = 10 THEN $5 ELSE $2 END,
                CASE WHEN n = 7 THEN 'cron' ELSE 'webhook' END, trigger_node, $7,
                status::run_status, $6::timestamptz + make_interval(secs => sec),
                CASE WHEN duration IS NOT NULL THEN $6::timestamptz + make_interval(secs => sec) END,
                CASE WHEN status IN ('succeeded','failed','cancelled')
                     THEN $6::timestamptz + make_interval(secs => sec + coalesce(duration, 0)) END,
                CASE WHEN n = 2 THEN lpad('1', 32, '0')::uuid END, 'on_error'
           FROM (VALUES
                (1, 0, 'succeeded', 'received', 2),
                (2, 200, 'failed', 'cancelled', 6),
                (3, 200, 'cancelled', NULL, NULL),
                (4, 100, 'queued', NULL, NULL),
                (5, 100, 'running', NULL, NULL),
                (6, 100, 'waiting', NULL, NULL),
                (7, 120, 'succeeded', 'absent', 4),
                (8, 600, 'succeeded', NULL, 100),
                (9, -1, 'succeeded', NULL, 100),
                (10, 200, 'succeeded', NULL, 100)
           ) AS fixtures(n, sec, status, trigger_node, duration)",
    )
    .bind(TENANT)
    .bind(orders)
    .bind(stock)
    .bind(other_tenant)
    .bind(private)
    .bind(from)
    .bind(json!({
        "nodes": [
            {"id": "received", "name": "Order received", "type": "trigger.webhook"},
            {"id": "cancelled", "name": "Order cancelled", "type": "trigger.webhook"}
        ],
        "edges": []
    }))
    .execute(&pool)
    .await
    .unwrap();

    sqlx::query(
        "WITH triggers AS (
             INSERT INTO node_runs (tenant_id, run_id, node_id, status)
             SELECT tenant_id, id, trigger_node, 'succeeded' FROM runs
              WHERE tenant_id = $1 AND flow_id = $2 AND trigger_node IS NOT NULL
             RETURNING tenant_id, run_id, node_id
         )
         INSERT INTO node_run_outputs (tenant_id, run_id, node_id, port, items, item_count, size_bytes)
         SELECT tenant_id, run_id, node_id, 'main', '[{}]', 1, 4 FROM triggers",
    )
    .bind(TENANT)
    .bind(orders)
    .execute(&pool)
    .await
    .unwrap();

    let from = from.to_rfc3339();
    let to = to.to_rfc3339();
    let request = || ListExecutions {
        from: Some(&from),
        to: Some(&to),
        ..Default::default()
    };
    let page = list_executions(&pool, TENANT, request()).await.unwrap();
    let stats = page.summary.unwrap();
    assert_eq!(stats.total, 7);
    assert_eq!(
        [
            stats.succeeded,
            stats.failed,
            stats.cancelled,
            stats.queued,
            stats.running,
            stats.waiting
        ],
        [2, 1, 1, 1, 1, 1]
    );
    assert_eq!(stats.success_rate, Some(2.0 / 3.0));
    assert_eq!(stats.average_elapsed_seconds, Some(4.0));
    let chart = execution_statistics(&pool, TENANT, request())
        .await
        .unwrap();
    assert_eq!(json!(chart.summary), json!(stats));
    assert_eq!(chart.summary.failure_rate, Some(1.0 / 3.0));
    assert_eq!(chart.summary.elapsed_samples, 3);
    assert_eq!(chart.interval_seconds, 300);
    assert_eq!(
        chart.intervals.iter().map(|i| i.summary.total).sum::<i64>(),
        7
    );
    assert_eq!(chart.days.iter().map(|i| i.summary.total).sum::<i64>(), 7);
    let rows = page.executions;
    assert_eq!(rows.len(), 7);
    assert_eq!(rows[0].trigger_node_id, None);
    assert_eq!(rows[0].elapsed_seconds, None);
    assert!(rows[1].retry);
    // Only the failed run can replay under the on-error policy.
    assert!(rows[1].has_trigger_output);
    assert_eq!(rows.iter().filter(|row| row.has_trigger_output).count(), 1);
    assert_eq!(
        rows[1].trigger_node_name.as_deref(),
        Some("Order cancelled")
    );
    assert_eq!(
        rows[1].trigger_node_type.as_deref(),
        Some("trigger.webhook")
    );
    assert_eq!(rows[2].trigger_node_id.as_deref(), Some("absent"));
    assert_eq!(rows[2].trigger_node_name, None);
    assert_eq!(rows[6].trigger_node_name.as_deref(), Some("Order received"));

    let first = list_executions(
        &pool,
        TENANT,
        ListExecutions {
            limit: 1,
            ..request()
        },
    )
    .await
    .unwrap();
    let cursor = first.next_cursor.as_deref().unwrap();
    let second = list_executions(
        &pool,
        TENANT,
        ListExecutions {
            cursor: Some(cursor),
            ..request()
        },
    )
    .await
    .unwrap();
    assert_eq!(first.executions[0].id, rows[0].id);
    assert_eq!(
        second
            .executions
            .iter()
            .map(|row| row.id)
            .collect::<Vec<_>>(),
        rows[1..].iter().map(|row| row.id).collect::<Vec<_>>()
    );
    assert!(second.summary.is_none());
    assert_eq!(second.from, first.from);
    assert_eq!(second.to, first.to);
    assert!(matches!(
        list_executions(
            &pool,
            other_tenant,
            ListExecutions {
                cursor: Some(cursor),
                ..request()
            }
        )
        .await,
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        list_executions(
            &pool,
            TENANT,
            ListExecutions {
                cursor: Some(cursor),
                status: Some("waiting"),
                ..request()
            }
        )
        .await,
        Err(Error::Invalid(_))
    ));

    let orders = orders.to_string();
    let private = private.to_string();
    let cases = [
        (
            orders.as_str(),
            "webhook",
            "failed",
            1,
            Some(0.0),
            Some(6.0),
        ),
        (orders.as_str(), "webhook", "queued", 1, None, None),
        (orders.as_str(), "cron", "failed", 0, None, None),
        (private.as_str(), "webhook", "succeeded", 0, None, None),
    ];
    for (flow_id, source, status, total, rate, elapsed) in cases {
        let page = list_executions(
            &pool,
            TENANT,
            ListExecutions {
                flow_id: Some(flow_id),
                source: Some(source),
                status: Some(status),
                ..request()
            },
        )
        .await
        .unwrap();
        let stats = page.summary.unwrap();
        assert_eq!(stats.total, total);
        assert_eq!(page.executions.len() as i64, total);
        assert_eq!(stats.success_rate, rate);
        assert_eq!(stats.average_elapsed_seconds, elapsed);
    }

    assert!(runs::delete(&pool, TENANT, rows[1].id).await.unwrap());
    sqlx::query(
        "UPDATE runs SET finished_at = now() - interval '30 days' WHERE tenant_id = $1 AND id = $2",
    )
    .bind(TENANT)
    .bind(rows[2].id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(retention::prune(&pool).await.unwrap(), Some(1));
    let fresh = list_executions(&pool, TENANT, request()).await.unwrap();
    let stats = fresh.summary.unwrap();
    assert_eq!((stats.total, stats.expired), (6, 1));
    assert_eq!(fresh.executions.len(), 5);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn split_limits_and_revision_expiry_do_not_erase_history(pool: PgPool) {
    use wormation_app::history::{Query, Update, read, update};
    let flow = save_flow(&pool, TENANT, "orders").await;
    let get = |flow_id| read(&pool, TENANT, Query { flow_id, offset: 0 });
    let initial = get(None).await.unwrap();
    assert!(initial.legacy);
    let other: Uuid =
        sqlx::query_scalar("INSERT INTO tenants(slug,name) VALUES ('fresh','Fresh') RETURNING id")
            .fetch_one(&pool)
            .await
            .unwrap();
    let fresh = read(
        &pool,
        other,
        Query {
            flow_id: None,
            offset: 0,
        },
    )
    .await
    .unwrap();
    assert!(!fresh.legacy);
    assert_eq!(fresh.effective["successDays"], "7");
    assert!(
        read(
            &pool,
            other,
            Query {
                flow_id: Some(flow),
                offset: 0
            }
        )
        .await
        .is_err()
    );
    let change = |flow_id, revision: String, adopt, key: &str, value: &str| {
        update(
            &pool,
            TENANT,
            None,
            Update {
                flow_id,
                revision,
                adopt,
                changes: [(key.to_owned(), value.to_owned())].into(),
            },
        )
    };
    for bad in ["0", "-1", "3651", "1.5", "2147483648"] {
        assert!(
            change(None, initial.revision.clone(), true, "failureDays", bad)
                .await
                .is_err()
        );
    }
    let adopted = change(None, initial.revision.clone(), true, "revisions", "3")
        .await
        .unwrap();
    assert!(!adopted.legacy);
    assert!(
        change(None, initial.revision, false, "successCount", "2")
            .await
            .is_err()
    );
    let current = get(Some(flow)).await.unwrap();
    let extended = change(Some(flow), current.revision, false, "successDays", "90")
        .await
        .unwrap();
    assert_eq!(extended.overrides.len(), 1);
    assert_eq!(extended.effective["revisions"], "3");
    change(
        Some(flow),
        extended.revision,
        false,
        "successDays",
        "inherit",
    )
    .await
    .unwrap();
    sqlx::query("INSERT INTO flow_versions(tenant_id,flow_id,version,name,definition,settings)
        SELECT tenant_id,id,n,name,definition,settings FROM flows CROSS JOIN generate_series(2,12)n WHERE tenant_id=$1 AND id=$2")
        .bind(TENANT).bind(flow).execute(&pool).await.unwrap();
    sqlx::query(
        "UPDATE flows SET published_version=4,draft_version=12 WHERE tenant_id=$1 AND id=$2",
    )
    .bind(TENANT)
    .bind(flow)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO runs(tenant_id,flow_id,trigger,definition,status,flow_version,finished_at)
        SELECT $1,$2,'test','{}',CASE WHEN n<=101 THEN 'succeeded' WHEN n<=181 THEN 'failed' ELSE 'cancelled' END::run_status,2,now()
        FROM generate_series(1,202)n").bind(TENANT).bind(flow).execute(&pool).await.unwrap();
    assert_eq!(retention::prune_revisions(&pool).await.unwrap(), Some(8));
    let versions: Vec<i64> = sqlx::query_scalar(
        "SELECT version FROM flow_versions WHERE tenant_id=$1 AND flow_id=$2 ORDER BY version",
    )
    .bind(TENANT)
    .bind(flow)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(versions, [4, 10, 11, 12]);
    assert_eq!(retention::prune(&pool).await.unwrap(), Some(2));
    let usage = get(None).await.unwrap();
    assert_eq!(
        (usage.snapshots, usage.measured, usage.usage.len()),
        (200, 200, 1)
    );
    assert!(usage.bytes > 0);
    for (days, count) in [(8, 100), (31, 100)] {
        sqlx::query("UPDATE runs SET finished_at=now()-make_interval(days=>$3) WHERE tenant_id=$1 AND flow_id=$2 AND flow_version=2")
            .bind(TENANT).bind(flow).bind(days).execute(&pool).await.unwrap();
        assert_eq!(retention::prune(&pool).await.unwrap(), Some(count));
    }
    let facts: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM execution_facts WHERE tenant_id=$1 AND flow_id=$2",
    )
    .bind(TENANT)
    .bind(flow)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(facts, 202);
    assert!(flows::delete(&pool, TENANT, flow).await.unwrap());
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM execution_facts WHERE tenant_id=$1")
            .bind(TENANT)
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn late_facts_merge_with_utc_buckets_and_expand_only_matching_bounds(pool: PgPool) {
    let flow = save_flow(&pool, TENANT, "facts").await;
    let add = |us: Option<i64>| {
        sqlx::query("INSERT INTO execution_facts VALUES($1,gen_random_uuid(),$2,'2025-01-01 11:52Z','manual','succeeded',$3)")
        .bind(TENANT).bind(flow).bind(us).execute(&pool)
    };
    let compact = |at: &str| {
        sqlx::query("SELECT compact_execution_history($1::text::timestamptz,1000)")
            .bind(at.to_owned())
            .execute(&pool)
    };
    add(Some(1000000)).await.unwrap();
    add(None).await.unwrap();
    compact("2025-01-31 11:59Z").await.unwrap();
    let mut filter = runs::ExecutionFilter {
        tenant: TENANT,
        flow: Some(flow),
        source: Some("manual"),
        status: None,
        from: "2025-01-01T11:51:00Z".parse().unwrap(),
        to: "2025-01-01T11:55:00Z".parse().unwrap(),
    };
    for (at, resolution, expected) in [
        ("2025-01-31 11:59Z", "exact", 1.),
        ("2025-01-31 12:00Z", "hour", 2.),
        ("2026-01-02 00:00Z", "day", 3.),
    ] {
        if resolution == "hour" {
            add(Some(3000000)).await.unwrap();
        }
        if resolution == "day" {
            add(Some(5000000)).await.unwrap();
        }
        compact(at).await.unwrap();
        let (rows, stats) = runs::execution_page(&pool, &mut filter, None, 5)
            .await
            .unwrap();
        assert!(rows.is_empty());
        let stats = stats.unwrap();
        assert_eq!(stats.resolution, resolution);
        assert_eq!(stats.average_elapsed_seconds, Some(expected));
        assert_eq!(stats.success_rate, Some(1.));
        assert_eq!(stats.total, stats.expired);
        let detail = runs::execution_statistics(&pool, filter).await.unwrap();
        assert_eq!(detail.days[0].summary.expired, stats.total);
        assert_eq!(
            detail.intervals[0].summary.average_elapsed_seconds,
            Some(expected)
        );
        assert_eq!(
            detail.interval_seconds,
            match resolution {
                "day" => 86400,
                "hour" => 3600,
                _ => 300,
            }
        );
    }
    assert_eq!(filter.to - filter.from, chrono::TimeDelta::days(1));
    let bucket:(i64,i64,i64,i64)=sqlx::query_as("SELECT executions,samples,min_us,max_us FROM execution_buckets WHERE tenant_id=$1 AND flow_id=$2 AND resolution='day'")
        .bind(TENANT).bind(flow).fetch_one(&pool).await.unwrap();
    assert_eq!(bucket, (4, 3, 1000000, 5000000));
    filter.from = "2025-01-02T00:00:00Z".parse().unwrap();
    filter.to = filter.from + TimeDelta::hours(1);
    let detail = runs::execution_statistics(&pool, filter).await.unwrap();
    assert!(
        detail
            .summary
            .comparison
            .unwrap()
            .unavailable_reason
            .contains("bucket")
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn statistics_compare_utc_outcomes_across_leap_day_and_dst(pool: PgPool) {
    let flow = save_flow(&pool, TENANT, "Leap").await;
    sqlx::query("INSERT INTO execution_facts
        SELECT $1,gen_random_uuid(),$2,at_time,'manual',
        (CASE WHEN n <= failures THEN 'failed' ELSE 'succeeded' END)::run_status,1000000
        FROM (VALUES (timestamptz '2024-02-29 23:59Z',23),(timestamptz '2024-03-01 00:00Z',32)) AS v(at_time,failures)
        CROSS JOIN generate_series(1,1000) n")
        .bind(TENANT).bind(flow).execute(&pool).await.unwrap();
    let req = |status| ListExecutions {
        from: Some("2024-03-01T00:00:00Z"),
        to: Some("2024-03-02T00:00:00Z"),
        status,
        ..Default::default()
    };
    let stats = execution_statistics(&pool, TENANT, req(None))
        .await
        .unwrap();
    assert_eq!(stats.summary.failure_rate, Some(0.032));
    let prior = stats.summary.comparison.as_ref().unwrap();
    assert_eq!(prior.failed, Some(23));
    assert!((prior.delta_pp.unwrap() - 0.9).abs() < 1e-10);
    assert_eq!(stats.intervals[0].summary.total, 1000);
    assert_eq!(stats.intervals[1].summary.failure_rate, None);
    assert_eq!(stats.days[0].summary.expired, 1000);
    let failed = execution_statistics(&pool, TENANT, req(Some("failed")))
        .await
        .unwrap();
    assert_eq!(failed.summary.failure_rate, Some(1.));
    assert_eq!(failed.summary.comparison.unwrap().delta_pp, Some(0.));
    for (from, to, count, days) in [
        ("2024-02-29T23:58:00Z", "2024-03-01T00:02:00Z", 2, 2),
        (
            "2024-03-10T00:00:00-05:00",
            "2024-03-11T00:00:00-04:00",
            23,
            2,
        ),
        ("2024-03-01T00:01:00Z", "2024-03-03T00:01:00Z", 49, 3),
        ("2024-03-01T00:01:00Z", "2024-04-01T00:01:00Z", 32, 32),
    ] {
        let data = execution_statistics(
            &pool,
            TENANT,
            ListExecutions {
                from: Some(from),
                to: Some(to),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!((data.intervals.len(), data.days.len()), (count, days));
        assert_eq!(data.intervals.first().unwrap().from, data.from);
        assert_eq!(data.intervals.last().unwrap().to, data.to);
        assert!(json!(data).to_string().len() < 65536);
    }
    for end in ["bad", "2024-02-29T00:00:00Z", "2024-04-02T00:00:00Z"] {
        assert!(
            execution_statistics(
                &pool,
                TENANT,
                ListExecutions {
                    to: Some(end),
                    ..req(None)
                }
            )
            .await
            .is_err()
        );
    }
}
