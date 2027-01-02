use serde_json::json;
use wormation_app::dashboards::{self, DashboardAppError, PanelPermissions, PanelQueryOutcome};
use wormation_dashboards::{DashboardDefinition, kv::State};
use wormation_db::{DEFAULT_TENANT_ID as TENANT, PgPool, Uuid};

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn dashboard_kv_scoped_projection_expiry_and_redacted_edits(pool: PgPool) {
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO tenants(slug,name) VALUES ('kv-dashboard','Other') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO kv_entries(tenant_id,key,value,bytes,writer,expires_at) VALUES
        ($1,'erp.sync','{\"count\":0,\"secret\":\"private\"}',30,'workflow',NULL),
        ($2,'erp.sync','{\"count\":999}',13,'workflow',NULL),
        ($1,'expired','true',4,'user',now()),
        ($1,'null','null',4,'user',NULL)",
    )
    .bind(TENANT)
    .bind(other)
    .execute(&pool)
    .await
    .unwrap();
    let ids = [Uuid::new_v4(), Uuid::new_v4()];
    let def: DashboardDefinition = serde_json::from_value(json!({"version":5,"panels":[
        {"id":ids[0],"title":"Orders","source":{"kind":"kv_store","selections":[{"key":"erp.sync","path":"count"}]},
         "chart":{"kind":"stat"},"query":{},"display":{"stat":{"missing":{"label":"private label"}}}},
        {"id":ids[1],"title":"Readings","source":{"kind":"kv_store","selections":[
            {"key":"expired"},{"key":"null"},{"key":"erp.sync","path":"missing"},{"key":"erp.sync","path":"count"}]},
         "chart":{"kind":"table"},"query":{}}
    ]})).unwrap();
    let mut record = dashboards::save(&pool, TENANT, None, None, 0, "ERP", "", &def, false, true)
        .await
        .unwrap();
    let id = record.id;
    let mut perms = PanelPermissions {
        kv_read: true,
        tables_read: false,
        database_read: false,
        database_preview: false,
    };
    let batch = async |perms: &PanelPermissions| {
        dashboards::query_kv_panels(&pool, TENANT, id, 1, &ids, perms).await
    };
    let results = batch(&perms).await.unwrap();
    let [
        PanelQueryOutcome::Ready(stat),
        PanelQueryOutcome::Ready(table),
    ] = &results[..]
    else {
        panic!("expected ready results")
    };
    assert_eq!(stat.executed_at, table.executed_at);
    assert_eq!(stat.rows[0][0], "0");
    assert!(stat.not_filtered_by_time && stat.resolved_range.is_none());
    assert_eq!(
        table.kv.iter().map(|r| r.state).collect::<Vec<_>>(),
        [
            State::Missing,
            State::Null,
            State::PropertyMissing,
            State::Present
        ]
    );
    assert!(!serde_json::to_string(&table).unwrap().contains("private"));
    assert!(
        dashboards::query_kv_panels(&pool, TENANT, id, 2, &ids, &perms)
            .await
            .is_err()
    );
    assert!(
        dashboards::query_kv_panels(&pool, other, id, 1, &ids, &perms)
            .await
            .is_err()
    );
    assert!(matches!(
        dashboards::query_kv_panels(&pool, TENANT, id, 1, &[Uuid::new_v4()], &perms).await,
        Err(DashboardAppError::NotFound(_))
    ));
    perms.kv_read = false;
    assert!(matches!(
        batch(&perms).await,
        Err(DashboardAppError::Permission(_))
    ));
    dashboards::redact_for_viewer(&mut record, false, false);
    let redacted = serde_json::to_string(&record.definition.0).unwrap();
    assert!(!redacted.contains("erp.sync") && !redacted.contains("private label"));
    let mut removed = def.clone();
    removed.panels.clear();
    assert!(matches!(
        dashboards::save(
            &pool,
            TENANT,
            None,
            Some(id),
            1,
            "ERP",
            "",
            &removed,
            false,
            false
        )
        .await,
        Err(DashboardAppError::Permission(_))
    ));
    assert!(
        dashboards::duplicate(&pool, TENANT, None, id, None, false, false)
            .await
            .is_err()
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn full_dashboard_deduplicates_before_chunking_and_limits_results(pool: PgPool) {
    // Keep the prepared statement counters and all reads on the same connection.
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    let lookups = async || {
        sqlx::query_scalar::<_, i64>(
            "SELECT COALESCE(sum(generic_plans + custom_plans),0)::bigint FROM pg_prepared_statements
             WHERE statement LIKE '%FROM kv_entries WHERE tenant_id=$1 AND key=ANY%' AND statement NOT LIKE '%pg_prepared_statements%'",
        ).fetch_one(&pool).await.unwrap()
    };
    let perms = PanelPermissions {
        kv_read: true,
        tables_read: false,
        database_read: false,
        database_preview: false,
    };
    let ids: Vec<_> = (0..24).map(|_| Uuid::new_v4()).collect();
    let save = async |distinct: bool| {
        let panels = ids
            .iter()
            .enumerate()
            .map(|(i, id)| {
                let selections = (0..50)
                    .map(|j| json!({"key":format!("k{}", if distinct {50*i+j} else {j})}))
                    .collect::<Vec<_>>();
                json!({"id":id,"title":"Readings","chart":{"kind":"table"},"query":{},
                "source":{"kind":"kv_store","selections":selections}})
            })
            .collect::<Vec<_>>();
        let def = serde_json::from_value(json!({"version":5,"panels":panels})).unwrap();
        dashboards::save(&pool, TENANT, None, None, 0, "Batch", "", &def, false, true)
            .await
            .unwrap()
            .id
    };
    let shared = save(false).await;
    let results = dashboards::query_kv_panels(&pool, TENANT, shared, 1, &ids, &perms)
        .await
        .unwrap();
    assert_eq!(results.len(), 24);
    assert_eq!(lookups().await, 1);
    let distinct = save(true).await;
    let results = dashboards::query_kv_panels(&pool, TENANT, distinct, 1, &ids, &perms)
        .await
        .unwrap();
    assert_eq!(lookups().await, 25);
    let mut observation = None;
    for outcome in results {
        let PanelQueryOutcome::Ready(result) = outcome else {
            panic!("expected ready table")
        };
        assert_eq!(result.rows.len(), 50);
        assert_eq!(
            *observation.get_or_insert(result.executed_at),
            result.executed_at
        );
    }
    sqlx::query(
        "INSERT INTO kv_entries(tenant_id,key,value,bytes,writer)
         SELECT $1,'k'||i,to_jsonb(repeat('x',15000)),15002,'workflow' FROM generate_series(0,49) i",
    ).bind(TENANT).execute(&pool).await.unwrap();
    assert!(matches!(
        dashboards::query_kv_panels(&pool, TENANT, shared, 1, &ids[..2], &perms).await,
        Err(DashboardAppError::Limit(_))
    ));
    assert!(matches!(
        dashboards::query_kv_panels(&pool, TENANT, shared, 1, &ids[..1], &perms)
            .await
            .unwrap()
            .as_slice(),
        [PanelQueryOutcome::Ready(_)]
    ));
    let jobs: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM dashboard_queries WHERE tenant_id=$1) + (SELECT count(*) FROM runs WHERE tenant_id=$1)",
    ).bind(TENANT).fetch_one(&pool).await.unwrap();
    assert_eq!(jobs, 0);
    pool.close().await;
}
