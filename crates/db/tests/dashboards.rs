use chrono::{DateTime, Utc};
use serde_json::json;
use wormation_dashboards::{
    BarMode, BucketSize, ChartConfig, DashboardDefinition, Dimension, DimensionKind,
    DisplayOptions, Measure, MeasureOp, Panel, PanelHeight, PanelQuery, PanelSource, TimeRange,
    resolve_range,
};
use wormation_db::{
    DEFAULT_TENANT_ID, PgPool, Uuid,
    dashboard_queries::{self, Enqueue, QueryJobRequest},
    dashboards::{self, SaveError},
    internal_tables::{
        self, CellPatch, ColumnSpec, IndexMode, Kind, RowEdit, SchemaEdit, query_dashboard_panel,
    },
};

fn utc(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn dashboard_crud_concurrency_isolation_and_queue(pool: PgPool) {
    let tenant = DEFAULT_TENANT_ID;
    let cred = Uuid::new_v4();

    let def = DashboardDefinition {
        version: 1,
        default_range: TimeRange::Last7d,
        time_zone: Some("Europe/Berlin".into()),
        panels: vec![Panel {
            id: Uuid::new_v4(),
            title: "DB Orders".into(),
            description: String::new(),
            width: 6,
            height: PanelHeight::Medium,
            height_px: None,
            source: PanelSource::Database {
                credential_id: cred,
                schema: "public".into(),
                table: "orders".into(),
                time_zone: None,
            },
            chart: ChartConfig::Table { page_size: 25 },
            query: PanelQuery {
                columns: vec!["id".into()],
                ..PanelQuery::default()
            },
            display: DisplayOptions::default(),
        }],
    };

    // Create + list + get
    let created = dashboards::create(&pool, tenant, None, "Sales", "Main KPIs", &def)
        .await
        .ok()
        .expect("create dashboard");
    assert_eq!(created.revision, 1);

    let list = dashboards::list(&pool, tenant, Some("sale")).await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].panel_count, 1);

    // Credential reference tracking
    let refs = dashboards::credential_references(&pool, tenant, cred)
        .await
        .unwrap();
    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].id, created.id);
    let counts = dashboards::credential_counts(&pool, tenant, &[cred])
        .await
        .unwrap();
    assert_eq!(counts.get(&cred), Some(&1));

    // Optimistic concurrency: stale revision rejected
    let updated = dashboards::update(
        &pool, tenant, None, created.id, 1, "Sales v2", "Updated", &def,
    )
    .await
    .ok()
    .expect("update dashboard");
    assert_eq!(updated.revision, 2);

    let conflict = dashboards::update(&pool, tenant, None, created.id, 1, "Stale", "", &def).await;
    assert!(matches!(conflict, Err(SaveError::Conflict)));

    let mut v2 = def.clone();
    v2.version = 2;
    v2.panels[0].chart = ChartConfig::Gauge {
        min: 0.0,
        max: 10.0,
    };
    v2.panels[0].query = serde_json::from_value(json!({"measures":[{"op":"count_rows"}]})).unwrap();
    dashboards::update(&pool, tenant, None, created.id, 2, "Sales", "", &v2)
        .await
        .ok()
        .unwrap();
    let downgrade = dashboards::update(&pool, tenant, None, created.id, 3, "Sales", "", &def).await;
    assert!(matches!(downgrade, Err(SaveError::Invalid(_))));

    // Queue coalescing & per-credential concurrency limit of 2
    let req = QueryJobRequest {
        panel: def.panels[0].clone(),
        range: None,
        effective_time_zone: "UTC".into(),
        page: 0,
    };
    let j1 = dashboard_queries::enqueue_or_join(
        &pool,
        Enqueue {
            tenant_id: tenant,
            dashboard_id: Some(created.id),
            panel_id: def.panels[0].id,
            panel_revision: 2,
            credential_id: cred,
            credential_version: utc("2026-12-24T00:00:00Z"),
            cache_key: "same-key",
            request: req.clone(),
            bypass_cache: false,
        },
    )
    .await
    .unwrap();
    let j2 = dashboard_queries::enqueue_or_join(
        &pool,
        Enqueue {
            tenant_id: tenant,
            dashboard_id: Some(created.id),
            panel_id: def.panels[0].id,
            panel_revision: 2,
            credential_id: cred,
            credential_version: utc("2026-12-24T00:00:00Z"),
            cache_key: "same-key",
            request: req.clone(),
            bypass_cache: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(j1.id, j2.id, "matching queued query must coalesce");

    // Enqueue two more distinct keys on the same credential -> claim allows only 2 running
    for k in ["k2", "k3"] {
        dashboard_queries::enqueue_or_join(
            &pool,
            Enqueue {
                tenant_id: tenant,
                dashboard_id: Some(created.id),
                panel_id: def.panels[0].id,
                panel_revision: 2,
                credential_id: cred,
                credential_version: utc("2026-12-24T00:00:00Z"),
                cache_key: k,
                request: req.clone(),
                bypass_cache: false,
            },
        )
        .await
        .unwrap();
    }
    assert!(
        dashboard_queries::claim_next(&pool, "w1")
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        dashboard_queries::claim_next(&pool, "w2")
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        dashboard_queries::claim_next(&pool, "w3")
            .await
            .unwrap()
            .is_none(),
        "third concurrent query for same credential must wait"
    );

    // Duplicate & delete
    let copy = dashboards::duplicate(&pool, tenant, None, created.id, None)
        .await
        .ok()
        .expect("duplicate");
    assert_ne!(copy.id, created.id);
    assert_eq!(copy.definition.0.version, 2);
    assert_eq!(copy.definition.0.panels[0].chart, v2.panels[0].chart);
    assert!(dashboards::delete(&pool, tenant, created.id).await.unwrap());
    assert!(dashboards::delete(&pool, tenant, copy.id).await.unwrap());
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn internal_table_dashboard_aggregation_exact_values_and_buckets(pool: PgPool) {
    let tenant = DEFAULT_TENANT_ID;
    let created = internal_tables::update_schema(
        &pool,
        tenant,
        None,
        None,
        None,
        SchemaEdit::CreateTable {
            name: "Orders".into(),
            folder_id: None,
        },
    )
    .await
    .unwrap()
    .unwrap();
    let table_id = created.table.id;
    let rev = created.table.revision;

    let with_status = internal_tables::update_schema(
        &pool,
        tenant,
        None,
        Some(table_id),
        Some(rev),
        SchemaEdit::AddColumn {
            column: ColumnSpec {
                name: "status".into(),
                kind: Kind::Varchar,
                length: Some(40),
                target_table: None,
                label_column: None,
                settings: None,
            },
            index_mode: Some(IndexMode::None),
        },
    )
    .await
    .unwrap()
    .unwrap();
    let status_col = with_status.columns[0].id;

    let with_amount = internal_tables::update_schema(
        &pool,
        tenant,
        None,
        Some(table_id),
        Some(with_status.table.revision),
        SchemaEdit::AddColumn {
            column: ColumnSpec {
                name: "amount".into(),
                kind: Kind::Bigint,
                length: None,
                target_table: None,
                label_column: None,
                settings: None,
            },
            index_mode: Some(IndexMode::None),
        },
    )
    .await
    .unwrap()
    .unwrap();
    let amount_col = with_amount.columns[1].id;

    let with_ts = internal_tables::update_schema(
        &pool,
        tenant,
        None,
        Some(table_id),
        Some(with_amount.table.revision),
        SchemaEdit::AddColumn {
            column: ColumnSpec {
                name: "created_at".into(),
                kind: Kind::Timestamp,
                length: None,
                target_table: None,
                label_column: None,
                settings: None,
            },
            index_mode: Some(IndexMode::None),
        },
    )
    .await
    .unwrap()
    .unwrap();
    let ts_col = with_ts.columns[2].id;

    let mut tx = pool.begin().await.unwrap();

    let schema = internal_tables::row_schema(&mut tx, tenant, table_id, true)
        .await
        .unwrap();
    // Values beyond JS MAX_SAFE_INTEGER (9007199254740991)
    let edits = vec![
        RowEdit::Create {
            cells: CellPatch {
                values: [
                    (status_col, json!("paid")),
                    (amount_col, json!("9007199254740993")),
                    (ts_col, json!("2026-06-01T10:00:00Z")),
                ]
                .into_iter()
                .collect(),
                clear: Default::default(),
            },
        },
        RowEdit::Create {
            cells: CellPatch {
                values: [
                    (status_col, json!("paid")),
                    (amount_col, json!("9007199254740995")),
                    (ts_col, json!("2026-06-03T10:00:00Z")),
                ]
                .into_iter()
                .collect(),
                clear: Default::default(),
            },
        },
        RowEdit::Create {
            cells: CellPatch {
                values: [
                    (status_col, json!("pending")),
                    (amount_col, json!("-5")),
                    (ts_col, json!("2026-06-03T12:00:00Z")),
                ]
                .into_iter()
                .collect(),
                clear: Default::default(),
            },
        },
    ];
    internal_tables::edit_rows(&mut tx, tenant, None, &schema, &edits)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    // 1. Bar chart: sum exact bigint beyond JS precision
    let bar = Panel {
        id: Uuid::new_v4(),
        title: "Revenue".into(),
        description: String::new(),
        width: 6,
        height: PanelHeight::Medium,
        height_px: None,
        source: PanelSource::InternalTable { table_id },
        chart: ChartConfig::Bar {
            horizontal: false,
            mode: BarMode::Grouped,
        },
        query: PanelQuery {
            dimensions: vec![Dimension {
                column: status_col.to_string(),
                kind: DimensionKind::Category,
                json_path: None,
            }],
            measures: vec![
                Measure {
                    op: MeasureOp::CountRows,
                    column: None,
                    json_path: None,
                    label: None,
                },
                Measure {
                    op: MeasureOp::Sum,
                    column: Some(amount_col.to_string()),
                    json_path: None,
                    label: None,
                },
            ],
            ..PanelQuery::default()
        },
        display: DisplayOptions::default(),
    };
    let bar_res = query_dashboard_panel(&pool, tenant, &bar, None, "UTC", 0)
        .await
        .unwrap();
    assert!(bar_res.not_filtered_by_time);
    assert_eq!(bar_res.rows[0][0], json!("paid"));
    assert_eq!(bar_res.rows[0][1], json!("2"));
    assert_eq!(bar_res.rows[0][2], json!("18014398509481988"));

    // 2. Line chart: empty bucket filled with 0 for count
    let tz: chrono_tz::Tz = "UTC".parse().unwrap();
    let range = resolve_range(
        &TimeRange::Custom {
            start: utc("2026-06-01T00:00:00Z"),
            end: utc("2026-06-04T00:00:00Z"),
        },
        tz,
        utc("2026-06-05T00:00:00Z"),
        false,
    )
    .unwrap();
    let line = Panel {
        id: Uuid::new_v4(),
        title: "Daily orders".into(),
        description: String::new(),
        width: 6,
        height: PanelHeight::Medium,
        height_px: None,
        source: PanelSource::InternalTable { table_id },
        chart: ChartConfig::Line {
            show_points: true,
            connect_gaps: false,
        },
        query: PanelQuery {
            dimensions: vec![Dimension {
                column: ts_col.to_string(),
                kind: DimensionKind::TimeBucket,
                json_path: None,
            }],
            measures: vec![Measure {
                op: MeasureOp::CountRows,
                column: None,
                json_path: None,
                label: None,
            }],
            time_column: Some(ts_col.to_string()),
            bucket: BucketSize::Day,
            ..PanelQuery::default()
        },
        display: DisplayOptions::default(),
    };
    let line_res = query_dashboard_panel(&pool, tenant, &line, Some(&range), "UTC", 0)
        .await
        .unwrap();
    assert_eq!(line_res.rows.len(), 3);
    assert_eq!(line_res.rows[0], vec![json!("2026-06-01"), json!("1")]);
    assert_eq!(line_res.rows[1], vec![json!("2026-06-02"), json!("0")]);
    assert_eq!(line_res.rows[2], vec![json!("2026-06-03"), json!("2")]);

    let mut panel = line.clone();
    panel.chart = ChartConfig::Area {
        show_points: false,
        connect_gaps: false,
    };
    let area = query_dashboard_panel(&pool, tenant, &panel, Some(&range), "UTC", 0)
        .await
        .unwrap();
    assert_eq!(area.rows, line_res.rows);
    assert_eq!(area.bucket_bounds, line_res.bucket_bounds);
    assert_eq!(area.bucket_bounds.len(), 3);
    let mut partial = range.clone();
    partial.start = utc("2026-06-01T04:11:12.123Z");
    partial.end = utc("2026-06-03T23:00:00Z");
    panel.query.split_by = Some(status_col.to_string());
    let split = query_dashboard_panel(&pool, tenant, &panel, Some(&partial), "UTC", 0)
        .await
        .unwrap();
    assert_eq!(split.bucket_bounds.len(), split.rows.len());
    assert_eq!(split.bucket_bounds[0].start, partial.start);
    assert_eq!(split.bucket_bounds[2].end, partial.end);
    panel.chart = ChartConfig::Stat;
    panel.query.split_by = None;
    panel.query.dimensions.clear();
    let stat = query_dashboard_panel(&pool, tenant, &panel, Some(&range), "UTC", 0)
        .await
        .unwrap();
    assert_eq!(stat.rows, vec![vec![json!("3")]]);
    assert!(stat.bucket_bounds.is_empty());
    partial.start = area.bucket_bounds[1].start;
    partial.end = area.bucket_bounds[1].end;
    let zero = query_dashboard_panel(&pool, tenant, &panel, Some(&partial), "UTC", 0)
        .await
        .unwrap();
    assert_eq!(zero.rows, vec![vec![json!("0")]]);
    panel.query.measures = vec![bar.query.measures[1].clone()];
    let empty = query_dashboard_panel(&pool, tenant, &panel, Some(&partial), "UTC", 0)
        .await
        .unwrap();
    assert_eq!(empty.rows, vec![vec![json!(null)]]);
    let total = query_dashboard_panel(&pool, tenant, &panel, Some(&range), "UTC", 0)
        .await
        .unwrap();
    assert_eq!(total.rows, vec![vec![json!("18014398509481983")]]);
    panel.query.measures[0].op = MeasureOp::CountDistinct;
    panel.query.measures[0].column = Some(status_col.to_string());
    let distinct = query_dashboard_panel(&pool, tenant, &panel, Some(&range), "UTC", 0)
        .await
        .unwrap();
    assert_eq!(distinct.rows, vec![vec![json!("2")]]);

    // 3. Pie chart: negative value notice
    let pie = Panel {
        id: Uuid::new_v4(),
        title: "Amount pie".into(),
        description: String::new(),
        width: 6,
        height: PanelHeight::Medium,
        height_px: None,
        source: PanelSource::InternalTable { table_id },
        chart: ChartConfig::Pie { donut: true },
        query: PanelQuery {
            dimensions: vec![Dimension {
                column: status_col.to_string(),
                kind: DimensionKind::Category,
                json_path: None,
            }],
            measures: vec![Measure {
                op: MeasureOp::Sum,
                column: Some(amount_col.to_string()),
                json_path: None,
                label: None,
            }],
            ..PanelQuery::default()
        },
        display: DisplayOptions::default(),
    };
    let pie_res = query_dashboard_panel(&pool, tenant, &pie, None, "UTC", 0)
        .await
        .unwrap();
    assert_eq!(
        pie_res.notice.as_deref(),
        Some("Pie charts cannot display negative values.")
    );

    let mut tx = pool.begin().await.unwrap();
    let extra: Vec<_> = (0..54)
        .map(|i| RowEdit::Create {
            cells: CellPatch {
                values: [(status_col, json!(format!("Stage {i}")))]
                    .into_iter()
                    .collect(),
                clear: Default::default(),
            },
        })
        .collect();
    internal_tables::edit_rows(&mut tx, tenant, None, &schema, &extra)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let mut funnel = bar.clone();
    funnel.chart = ChartConfig::Funnel;
    funnel.query.measures.truncate(1);
    let stages = query_dashboard_panel(&pool, tenant, &funnel, None, "UTC", 0)
        .await
        .unwrap();
    assert_eq!(stages.rows.len(), 50);
    assert_eq!(stages.rows[0], vec![json!("paid"), json!("2")]);
    assert_eq!(stages.total_rows, 56);
    assert!(stages.truncated);
    assert_eq!(stages.notice.as_deref(), Some("Showing 50 of 56 groups."));
    let mut grouped = funnel;
    grouped.chart = ChartConfig::Table { page_size: 2 };
    let second = query_dashboard_panel(&pool, tenant, &grouped, None, "UTC", 1)
        .await
        .unwrap();
    assert_eq!(second.rows, stages.rows[2..4]);
    assert!(second.has_more);
    assert_eq!(second.total_rows, 56);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn internal_table_dashboard_json_path_operators(pool: PgPool) {
    let tenant = DEFAULT_TENANT_ID;
    let created = internal_tables::update_schema(
        &pool,
        tenant,
        None,
        None,
        None,
        SchemaEdit::CreateTable {
            name: "Events".into(),
            folder_id: None,
        },
    )
    .await
    .unwrap()
    .unwrap();
    let table_id = created.table.id;

    let with_data = internal_tables::update_schema(
        &pool,
        tenant,
        None,
        Some(table_id),
        Some(created.table.revision),
        SchemaEdit::AddColumn {
            column: ColumnSpec {
                name: "data".into(),
                kind: Kind::Json,
                length: None,
                target_table: None,
                label_column: None,
                settings: None,
            },
            index_mode: Some(IndexMode::None),
        },
    )
    .await
    .unwrap()
    .unwrap();
    let data_col = with_data.columns[0].id;

    let mut tx = pool.begin().await.unwrap();
    let schema = internal_tables::row_schema(&mut tx, tenant, table_id, true)
        .await
        .unwrap();
    let edits = vec![
        RowEdit::Create {
            cells: CellPatch {
                values: [(
                    data_col,
                    json!({
                        "customer": { "name": "Alice", "tier": "pro" },
                        "items": [{ "price": 12.5 }]
                    }),
                )]
                .into_iter()
                .collect(),
                clear: Default::default(),
            },
        },
        RowEdit::Create {
            cells: CellPatch {
                values: [(
                    data_col,
                    json!({
                        "customer": { "name": "Bob", "tier": "pro" },
                        "items": [{ "price": "7.25" }]
                    }),
                )]
                .into_iter()
                .collect(),
                clear: Default::default(),
            },
        },
        RowEdit::Create {
            cells: CellPatch {
                values: [(
                    data_col,
                    json!({
                        "customer": { "name": "Carol", "tier": "free" },
                        "items": [{ "price": "n/a" }]
                    }),
                )]
                .into_iter()
                .collect(),
                clear: Default::default(),
            },
        },
    ];
    internal_tables::edit_rows(&mut tx, tenant, None, &schema, &edits)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    // 1. Table row mode with extracted JSON columns (dot/bracket, PG arrow, brace syntax).
    let table_panel = Panel {
        id: Uuid::new_v4(),
        title: "Event details".into(),
        description: String::new(),
        width: 12,
        height: PanelHeight::Medium,
        height_px: None,
        source: PanelSource::InternalTable { table_id },
        chart: ChartConfig::Table { page_size: 25 },
        query: PanelQuery {
            json_columns: vec![
                wormation_dashboards::JsonColumnSpec {
                    column: data_col.to_string(),
                    path: "{customer,name}".into(),
                    label: Some("Customer".into()),
                    position: Some(2),
                },
                wormation_dashboards::JsonColumnSpec {
                    column: data_col.to_string(),
                    path: "->'customer'->>'tier'".into(),
                    label: None,
                    position: Some(0),
                },
                wormation_dashboards::JsonColumnSpec {
                    column: data_col.to_string(),
                    path: "items[0].price".into(),
                    label: Some("First price".into()),
                    position: Some(1),
                },
            ],
            ..PanelQuery::default()
        },
        display: DisplayOptions::default(),
    };
    let tbl_res = query_dashboard_panel(&pool, tenant, &table_panel, None, "UTC", 0)
        .await
        .unwrap();
    assert_eq!(tbl_res.columns.len(), 3);
    assert_eq!(tbl_res.columns[0].label, "data ->> 'customer.tier'");
    assert_eq!(tbl_res.columns[1].label, "First price");
    assert_eq!(tbl_res.columns[2].label, "Customer");
    assert_eq!(
        tbl_res.rows[0],
        vec![json!("pro"), json!("12.5"), json!("Alice")]
    );
    assert_eq!(
        tbl_res.rows[1],
        vec![json!("pro"), json!("7.25"), json!("Bob")]
    );
    assert_eq!(
        tbl_res.rows[2],
        vec![json!("free"), json!("n/a"), json!("Carol")]
    );

    // 2. Grouped bar chart by JSON tier, summing numeric JSON prices safely ("n/a" skipped as NULL).
    let bar_panel = Panel {
        id: Uuid::new_v4(),
        title: "Revenue by tier".into(),
        description: String::new(),
        width: 6,
        height: PanelHeight::Medium,
        height_px: None,
        source: PanelSource::InternalTable { table_id },
        chart: ChartConfig::Bar {
            horizontal: false,
            mode: BarMode::Grouped,
        },
        query: PanelQuery {
            dimensions: vec![Dimension {
                column: data_col.to_string(),
                kind: DimensionKind::Category,
                json_path: Some("customer.tier".into()),
            }],
            measures: vec![
                Measure {
                    op: MeasureOp::CountRows,
                    column: None,
                    json_path: None,
                    label: None,
                },
                Measure {
                    op: MeasureOp::Sum,
                    column: Some(data_col.to_string()),
                    json_path: Some("->'items'->0->>'price'".into()),
                    label: None,
                },
            ],
            ..PanelQuery::default()
        },
        display: DisplayOptions::default(),
    };
    let bar_res = query_dashboard_panel(&pool, tenant, &bar_panel, None, "UTC", 0)
        .await
        .unwrap();
    let pro = bar_res.rows.iter().find(|r| r[0] == json!("pro")).unwrap();
    assert_eq!(pro[1], json!("2"));
    assert_eq!(pro[2], json!("19.75"));
    let free = bar_res.rows.iter().find(|r| r[0] == json!("free")).unwrap();
    assert_eq!(free[1], json!("1"));
    assert_eq!(free[2], json!(null));
    let mut stat = bar_panel;
    stat.chart = ChartConfig::Stat;
    stat.query.dimensions.clear();
    stat.query.measures.remove(0);
    let total = query_dashboard_panel(&pool, tenant, &stat, None, "UTC", 0)
        .await
        .unwrap();
    assert_eq!(total.rows, vec![vec![json!("19.75")]]);
}
