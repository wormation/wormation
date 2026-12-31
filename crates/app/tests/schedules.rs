use serde_json::json;
use wormation_app::schedules::{Query, list};
use wormation_db::{DEFAULT_TENANT_ID as TENANT, PgPool, Uuid, flows, triggers, versions};
use wormation_engine::FlowDefinition;

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn unified_activity_groups_before_paging_and_preserves_run_identity(pool: PgPool) {
    let flow = save(&pool, TENANT, None, 2).await;
    let other: Uuid =
        sqlx::query_scalar("INSERT INTO tenants (slug,name) VALUES ('other','Other') RETURNING id")
            .fetch_one(&pool)
            .await
            .unwrap();
    sqlx::query(
        "INSERT INTO runs (tenant_id,flow_id,trigger,trigger_node,definition,status,created_at)
         SELECT tenant_id,id,'cron',CASE WHEN n=504 THEN 'removed' ELSE 'clock000' END,definition,
                CASE WHEN n=502 THEN 'failed' ELSE 'succeeded' END::run_status,
                '2025-01-01 00:00Z'::timestamptz + CASE WHEN n=503 THEN interval '2 hours'
                    WHEN n=502 THEN interval '1 hour' ELSE interval '0' END
           FROM flows CROSS JOIN generate_series(1,504) n WHERE tenant_id=$1 AND id=$2",
    )
    .bind(TENANT)
    .bind(flow.id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE runs SET retry_of=(SELECT id FROM runs WHERE tenant_id=$1 AND status='failed')
                 WHERE id=(SELECT id FROM runs WHERE tenant_id=$1 AND trigger_node='clock000' AND created_at='2025-01-01 00:00Z' LIMIT 1) AND tenant_id=$1")
        .bind(TENANT).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO execution_facts(tenant_id,run_id,flow_id,created_at,trigger,status) VALUES($1,$2,$3,'2025-01-01 01:00Z','cron','failed')")
        .bind(TENANT).bind(Uuid::new_v4()).bind(flow.id).execute(&pool).await.unwrap();
    let query = || Query {
        from: "2025-01-01T00:00:00Z".into(),
        to: "2025-01-01T02:00:00Z".into(),
        granularity: "week".into(),
        activity: "all".into(),
        ..Query::default()
    };
    let page = list(&pool, TENANT, query()).await.unwrap();
    assert!(page.history_available && page.history_expired);
    assert_eq!(page.incomplete_intervals, ["2025-01-01T01:00:00+00:00"]);
    sqlx::query("INSERT INTO execution_buckets(tenant_id,flow_id,created_at,trigger,status,resolution,executions,samples,total_us)
                 VALUES($1,$2,'2025-01-01 00:00Z','cron','succeeded','hour',1,0,0)")
        .bind(TENANT).bind(flow.id).execute(&pool).await.unwrap();
    let quarter_hours = list(
        &pool,
        TENANT,
        Query {
            granularity: "day".into(),
            ..query()
        },
    )
    .await
    .unwrap();
    assert_eq!(quarter_hours.incomplete_intervals.len(), 5);
    assert_eq!(
        quarter_hours.incomplete_intervals[3],
        "2025-01-01T00:45:00+00:00"
    );
    assert_eq!(page.schedules.len(), 3);
    assert_eq!(page.schedules[2].state, "historical");
    let active = list(
        &pool,
        TENANT,
        Query {
            state: "active".into(),
            ..query()
        },
    )
    .await
    .unwrap();
    assert_eq!(active.schedules.len(), 2);
    assert_eq!(active.schedules[0].runs[0].count, 500);
    let runs = &page.schedules[0].runs;
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[0].outcomes["succeeded"], 500);
    assert_eq!(runs[1].outcomes["failed"], 1);
    assert!(page.schedules.iter().all(|row| row.starts.is_empty()));
    let failed = list(
        &pool,
        TENANT,
        Query {
            activity: "executed".into(),
            outcome: "failed".into(),
            ..query()
        },
    )
    .await
    .unwrap();
    assert_eq!(failed.schedules.len(), 1);
    assert_eq!(failed.schedules[0].runs[0].count, 1);
    let month = list(
        &pool,
        TENANT,
        Query {
            granularity: "month".into(),
            ..query()
        },
    )
    .await
    .unwrap();
    assert_eq!(month.schedules[0].runs[0].count, 501);
    let details = || Query {
        activity: "runs".into(),
        flow_id: flow.id.to_string(),
        node_id: "clock000".into(),
        ..query()
    };
    let mut ids = std::collections::HashSet::new();
    let mut cursor = String::new();
    loop {
        let page = list(
            &pool,
            TENANT,
            Query {
                cursor,
                ..details()
            },
        )
        .await
        .unwrap();
        for r in page.executions {
            assert!(ids.insert(r.id));
        }
        cursor = page.next_cursor;
        if cursor.is_empty() {
            break;
        }
    }
    assert_eq!(ids.len(), 501);
    assert!(
        list(&pool, other, details())
            .await
            .unwrap()
            .executions
            .is_empty()
    );
    let foreign = list(&pool, other, query()).await.unwrap();
    assert!(!foreign.history_expired && foreign.schedules.is_empty());
    let original = list(
        &pool,
        TENANT,
        Query {
            activity: String::new(),
            ..query()
        },
    )
    .await
    .unwrap();
    assert!(!original.history_available && !original.history_expired);
    assert_eq!(original.schedules.len(), 2);
    assert!(original.schedules.iter().all(|r| r.runs.is_empty()));
}

async fn save(pool: &PgPool, tenant: Uuid, id: Option<Uuid>, count: usize) -> flows::FlowRow {
    let mut nodes: Vec<_> = (0..count)
        .map(|i| {
            json!({
                "id":format!("clock{i:03}"), "name":"Import", "type":"trigger.cron",
                "config":{"expression":"*/15 * * * *", "timezone":"Europe/Berlin"}
            })
        })
        .collect();
    nodes.push(
        json!({"id":"poll","type":"trigger.rss","config":{"url":"https://example.test/hidden"}}),
    );
    let definition: FlowDefinition = serde_json::from_value(json!({"nodes":nodes})).unwrap();
    flows::save(
        pool,
        tenant,
        flows::Save {
            id,
            name: "Warehouse",
            definition: &definition,
            enabled: true,
            settings: None,
            credentials: &[],
            registrations: &wormation_triggers::registrations(&definition).unwrap(),
        },
    )
    .await
    .unwrap()
    .unwrap()
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn published_nodes_only_and_scoped_paging(pool: PgPool) {
    let other: Uuid =
        sqlx::query_scalar("INSERT INTO tenants (slug,name) VALUES ('other','Other') RETURNING id")
            .fetch_one(&pool)
            .await
            .unwrap();
    let foreign = save(&pool, other, None, 2).await;
    let flow = save(&pool, TENANT, None, 131).await;
    save(&pool, TENANT, Some(flow.id), 132).await;
    let first = list(
        &pool,
        TENANT,
        Query {
            limit: 99,
            ..Query::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(first.schedules.len(), 50);
    assert!(
        first.schedules.iter().all(|r| r.state == "scheduled"
            && r.version == 1
            && r.draft_version == 2
            && r.in_draft)
    );
    assert!(!serde_json::to_string(&first).unwrap().contains("hidden"));
    assert!(
        list(
            &pool,
            other,
            Query {
                cursor: first.next_cursor.clone(),
                ..Query::default()
            }
        )
        .await
        .is_err()
    );
    assert!(
        list(
            &pool,
            TENANT,
            Query {
                flow_id: foreign.id.to_string(),
                ..Query::default()
            }
        )
        .await
        .unwrap()
        .schedules
        .is_empty()
    );
    let mut cursor = first.next_cursor;
    let mut ids: Vec<_> = first.schedules.into_iter().map(|r| r.node_id).collect();
    while !cursor.is_empty() {
        let page = list(
            &pool,
            TENANT,
            Query {
                cursor,
                ..Query::default()
            },
        )
        .await
        .unwrap();
        ids.extend(page.schedules.into_iter().map(|r| r.node_id));
        cursor = page.next_cursor;
    }
    assert_eq!(
        ids,
        (0..131).map(|i| format!("clock{i:03}")).collect::<Vec<_>>()
    );
    let last = list(
        &pool,
        TENANT,
        Query {
            search: "CLOCK130".into(),
            ..Query::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(last.schedules.len(), 1);
    assert_eq!(last.schedules[0].node_id, "clock130");
    for search in ["*/15", "WAREHOUSE", "import"] {
        let rows = list(
            &pool,
            TENANT,
            Query {
                search: search.into(),
                ..Query::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(rows.schedules.len(), 25);
        assert!(!rows.next_cursor.is_empty());
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn inherited_zone_is_frozen_until_publication_and_archives_are_hidden(pool: PgPool) {
    let graph: FlowDefinition = serde_json::from_value(json!({"nodes":[
        {"id":"local","type":"trigger.cron","config":{"expression":"0 9 * * *"}},
        {"id":"fixed","type":"trigger.cron","config":{"expression":"0 9 * * *","timezone":"UTC"}}
    ]}))
    .unwrap();
    let registrations = wormation_triggers::registrations(&graph).unwrap();
    let settings = wormation_db::retention::FlowSettings {
        timezone: Some("tenant".parse().unwrap()),
        ..Default::default()
    };
    sqlx::query("UPDATE tenants SET timezone='Europe/Berlin' WHERE id=$1")
        .bind(TENANT)
        .execute(&pool)
        .await
        .unwrap();
    let saved = flows::save(
        &pool,
        TENANT,
        flows::Save {
            id: None,
            name: "Local clock",
            definition: &graph,
            enabled: true,
            settings: Some(&settings),
            credentials: &[],
            registrations: &registrations,
        },
    )
    .await
    .unwrap()
    .unwrap();
    sqlx::query("UPDATE tenants SET timezone='Asia/Tokyo' WHERE id=$1")
        .bind(TENANT)
        .execute(&pool)
        .await
        .unwrap();
    let mut flow = saved;
    for active in [false, true] {
        flow = versions::set_active(&pool, &flow, None, active, &registrations)
            .await
            .unwrap()
            .unwrap();
        let rows = list(&pool, TENANT, Query::default())
            .await
            .unwrap()
            .schedules;
        assert_eq!(rows[0].timezone, "UTC");
        assert!(!rows[0].inherited);
        assert_eq!(rows[1].timezone, "Europe/Berlin");
        assert!(rows[1].inherited);
        assert_eq!(rows[1].next_fire_at.is_empty(), !active);
    }
    let updated = versions::publish_reviewed(
        &pool,
        TENANT,
        versions::Publish {
            flow: flow.id,
            draft_version: flow.draft_version,
            published_version: flow.published_version,
            actor: None,
            registrations: &registrations,
            credentials: &[],
            table_authority: Default::default(),
        },
        Some("Asia/Tokyo"),
    )
    .await
    .unwrap()
    .unwrap();
    let rows = list(&pool, TENANT, Query::default())
        .await
        .unwrap()
        .schedules;
    assert_eq!(rows[0].timezone, "UTC");
    assert_eq!(rows[1].timezone, "Asia/Tokyo");
    assert_eq!(rows[1].version, updated.draft_version);
    wormation_db::workflow_archive::set_archived(&pool, TENANT, flow.id, None, true)
        .await
        .unwrap();
    assert!(
        list(&pool, TENANT, Query::default())
            .await
            .unwrap()
            .schedules
            .is_empty()
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn registration_states_and_read_only_projection(pool: PgPool) {
    let flow = save(&pool, TENANT, None, 5).await;
    sqlx::query("UPDATE trigger_registrations SET next_fire_at=now()-interval '6 minutes' WHERE tenant_id=$1 AND flow_id=$2 AND node_id='clock000'")
        .bind(TENANT).bind(flow.id).execute(&pool).await.unwrap();
    sqlx::query("DELETE FROM trigger_registrations WHERE tenant_id=$1 AND flow_id=$2 AND node_id='clock001'")
        .bind(TENANT).bind(flow.id).execute(&pool).await.unwrap();
    sqlx::query("UPDATE trigger_registrations SET config='{\"kind\":\"cron\",\"expression\":\"invalid\"}' WHERE tenant_id=$1 AND flow_id=$2 AND node_id='clock002'")
        .bind(TENANT).bind(flow.id).execute(&pool).await.unwrap();
    sqlx::query("UPDATE trigger_registrations SET next_fire_at=NULL WHERE tenant_id=$1 AND flow_id=$2 AND node_id='clock004'")
        .bind(TENANT).bind(flow.id).execute(&pool).await.unwrap();
    let ticks = || async {
        triggers::list(&pool, TENANT, flow.id)
            .await
            .unwrap()
            .into_iter()
            .map(|r| (r.node_id, r.next_fire_at))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let before = ticks().await;
    let now = chrono::Utc::now();
    let page = list(
        &pool,
        TENANT,
        Query {
            from: now.to_rfc3339(),
            to: (now + chrono::Duration::hours(2)).to_rfc3339(),
            granularity: "timeline".into(),
            ..Query::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        page.schedules.iter().map(|r| r.state).collect::<Vec<_>>(),
        [
            "overdue",
            "unregistered",
            "unavailable",
            "scheduled",
            "exhausted"
        ]
    );
    assert!(!page.schedules[0].starts.is_empty());
    assert_eq!(
        page.schedules[3].starts[0].first_at,
        page.schedules[3].next_fire_at
    );
    // A due time can be outside the displayed window. Filter by the live
    // schedule, keeping overdue registrations and excluding unreadable rules.
    let active = |cursor| Query {
        state: "active".into(),
        limit: 1,
        cursor,
        ..Query::default()
    };
    let first = list(&pool, TENANT, active(String::new())).await.unwrap();
    assert_eq!(first.schedules[0].state, "overdue");
    assert!(!first.next_cursor.is_empty());
    let second = list(&pool, TENANT, active(first.next_cursor))
        .await
        .unwrap();
    assert_eq!(second.schedules[0].state, "scheduled");
    assert!(second.next_cursor.is_empty());
    assert_eq!(before, ticks().await);
    versions::set_active(&pool, &flow, None, false, &[])
        .await
        .unwrap()
        .unwrap();
    assert!(
        list(&pool, TENANT, active(String::new()))
            .await
            .unwrap()
            .schedules
            .is_empty()
    );
    let page = list(
        &pool,
        TENANT,
        Query {
            state: "inactive".into(),
            ..Query::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(page.schedules.len(), 5);
    assert!(
        page.schedules
            .iter()
            .all(|s| s.next_fire_at.is_empty() && s.timezone == "Europe/Berlin")
    );
}
