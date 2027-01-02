use chrono::{DateTime, Utc};
use serde_json::json;
use wormation_dashboards::{
    BarMode, BucketSize, ChartConfig, DashboardDefinition, DashboardPanel, Dimension,
    DimensionKind, DisplayOptions, Measure, MeasureOp, Panel, PanelHeight, PanelLayout, PanelQuery,
    PanelSource, TimeRange, parse_timezone, resolve_range,
};
use wormation_db::{
    DEFAULT_TENANT_ID, PgPool, Uuid,
    dashboard_queries::{self, Enqueue, QueryJobRequest},
    dashboards::{self, SaveError},
    internal_tables::{
        self, CellPatch, ColumnSpec, IndexMode, Kind, RowEdit, SchemaEdit, query_dashboard_panel,
    },
};

#[path = "../../dashboards/tests/support/group_parity.rs"]
mod group_parity;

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
        panels: vec![
            Panel {
                layout: PanelLayout {
                    id: Uuid::new_v4(),
                    title: "DB Orders".into(),
                    description: String::new(),
                    width: 6,
                    height: PanelHeight::Medium,
                    height_px: None,
                    hide_header: false,
                    row_id: None,
                },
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
            }
            .into(),
        ],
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
    let DashboardPanel::Data(panel) = &mut v2.panels[0] else {
        panic!()
    };
    panel.chart = ChartConfig::Gauge {
        min: 0.0,
        max: 10.0,
    };
    panel.query = serde_json::from_value(json!({"measures":[{"op":"count_rows"}]})).unwrap();
    dashboards::update(&pool, tenant, None, created.id, 2, "Sales", "", &v2)
        .await
        .ok()
        .unwrap();
    let downgrade = dashboards::update(&pool, tenant, None, created.id, 3, "Sales", "", &def).await;
    assert!(matches!(downgrade, Err(SaveError::Invalid(_))));

    let mut v3 = v2.clone();
    v3.version = 3;
    let DashboardPanel::Data(panel) = &mut v3.panels[0] else {
        panic!()
    };
    panel.chart = ChartConfig::Pie { donut: false };
    panel.query = serde_json::from_value(json!({
        "dimensions":[{"kind":"expression","expression":"{{ $json.placed.formatDate(\"%H\") }}"}],
        "measures":[{"op":"count_rows"}]
    }))
    .unwrap();
    dashboards::update(&pool, tenant, None, created.id, 3, "Sales", "", &v3)
        .await
        .ok()
        .unwrap();
    let copy = dashboards::duplicate(&pool, tenant, None, created.id, Some("Copy"))
        .await
        .ok()
        .unwrap();
    assert_eq!(copy.definition.0.version, 3);
    assert_eq!(
        copy.definition.0.panels[0].data().unwrap().query,
        v3.panels[0].data().unwrap().query
    );
    let downgrade = dashboards::update(&pool, tenant, None, created.id, 4, "Sales", "", &v2).await;
    assert!(matches!(downgrade, Err(SaveError::Invalid(_))));

    // Queue coalescing & per-credential concurrency limit of 2
    let req = QueryJobRequest {
        panel: def.panels[0].data().unwrap().clone(),
        range: None,
        effective_time_zone: "UTC".into(),
        page: 0,
    };
    let j1 = dashboard_queries::enqueue_or_join(
        &pool,
        Enqueue {
            tenant_id: tenant,
            dashboard_id: Some(created.id),
            panel_id: def.panels[0].layout().id,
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
            panel_id: def.panels[0].layout().id,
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
                panel_id: def.panels[0].layout().id,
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
    let mut v4 = v3.clone();
    v4.version = 4;
    v4.panels.push(
        serde_json::from_value(json!({
            "id": Uuid::new_v4(), "kind":"rich_text", "title":"Instructions",
            "text":"Only **paid** orders.", "width":12, "height":"small"
        }))
        .unwrap(),
    );
    dashboards::update(&pool, tenant, None, created.id, 4, "Sales", "", &v4)
        .await
        .ok()
        .unwrap();
    let downgrade = dashboards::update(&pool, tenant, None, created.id, 5, "Sales", "", &v3).await;
    assert!(matches!(downgrade, Err(SaveError::Invalid(_))));
    assert_eq!(
        dashboards::list(&pool, tenant, Some("Sales"))
            .await
            .unwrap()[0]
            .panel_count,
        2
    );
    assert!(
        dashboards::get(&pool, Uuid::new_v4(), created.id)
            .await
            .unwrap()
            .is_none()
    );
    let copy = dashboards::duplicate(&pool, tenant, None, created.id, None)
        .await
        .ok()
        .expect("duplicate");
    assert_ne!(copy.id, created.id);
    let mut copied = copy.definition.0;
    for (panel, original) in copied.panels.iter_mut().zip(&v4.panels) {
        assert_ne!(panel.layout().id, original.layout().id);
        match panel {
            DashboardPanel::Data(data) => data.layout.id = original.layout().id,
            DashboardPanel::RichText { layout, .. } => layout.id = original.layout().id,
        }
    }
    assert_eq!(copied, v4);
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
        layout: PanelLayout {
            id: Uuid::new_v4(),
            title: "Revenue".into(),
            description: String::new(),
            width: 6,
            height: PanelHeight::Medium,
            height_px: None,
            hide_header: false,
            row_id: None,
        },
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
                ..Default::default()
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
        layout: PanelLayout {
            id: Uuid::new_v4(),
            title: "Daily orders".into(),
            description: String::new(),
            width: 6,
            height: PanelHeight::Medium,
            height_px: None,
            hide_header: false,
            row_id: None,
        },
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
                ..Default::default()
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
        layout: PanelLayout {
            id: Uuid::new_v4(),
            title: "Amount pie".into(),
            description: String::new(),
            width: 6,
            height: PanelHeight::Medium,
            height_px: None,
            hide_header: false,
            row_id: None,
        },
        source: PanelSource::InternalTable { table_id },
        chart: ChartConfig::Pie { donut: true },
        query: PanelQuery {
            dimensions: vec![Dimension {
                column: status_col.to_string(),
                kind: DimensionKind::Category,
                json_path: None,
                ..Default::default()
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
        layout: PanelLayout {
            id: Uuid::new_v4(),
            title: "Event details".into(),
            description: String::new(),
            width: 12,
            height: PanelHeight::Medium,
            height_px: None,
            hide_header: false,
            row_id: None,
        },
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
        layout: PanelLayout {
            id: Uuid::new_v4(),
            title: "Revenue by tier".into(),
            description: String::new(),
            width: 6,
            height: PanelHeight::Medium,
            height_px: None,
            hide_header: false,
            row_id: None,
        },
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
                ..Default::default()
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

async fn add_column(
    pool: &PgPool,
    table: Uuid,
    revision: i32,
    name: &str,
    kind: Kind,
) -> internal_tables::Schema {
    internal_tables::update_schema(
        pool,
        DEFAULT_TENANT_ID,
        None,
        Some(table),
        Some(revision),
        SchemaEdit::AddColumn {
            column: ColumnSpec {
                name: name.into(),
                kind,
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
    .unwrap()
}

/// A table with one column per name, filled from JSON rows with the same names.
async fn filled_table(
    pool: &PgPool,
    columns: &[(&str, Kind)],
    rows: &[serde_json::Value],
) -> (internal_tables::Schema, serde_json::Value) {
    let mut schema = internal_tables::update_schema(
        pool,
        DEFAULT_TENANT_ID,
        None,
        None,
        None,
        SchemaEdit::CreateTable {
            name: format!("Groups {}", Uuid::new_v4().simple()),
            folder_id: None,
        },
    )
    .await
    .unwrap()
    .unwrap();
    for (name, kind) in columns {
        schema = add_column(pool, schema.table.id, schema.table.revision, name, *kind).await;
    }
    let mut tx = pool.begin().await.unwrap();
    let row_schema = internal_tables::row_schema(&mut tx, DEFAULT_TENANT_ID, schema.table.id, true)
        .await
        .unwrap();
    let edits: Vec<_> = rows
        .iter()
        .map(|row| RowEdit::Create {
            cells: CellPatch {
                values: schema
                    .columns
                    .iter()
                    .filter(|c| !row[&c.name].is_null())
                    .map(|c| (c.id, row[&c.name].clone()))
                    .collect(),
                clear: Default::default(),
            },
        })
        .collect();
    internal_tables::edit_rows(&mut tx, DEFAULT_TENANT_ID, None, &row_schema, &edits)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let map = schema
        .columns
        .iter()
        .map(|c| (c.name.clone(), json!(c.id)))
        .collect();
    (schema, serde_json::Value::Object(map))
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn last_value_orders_filtered_rows_before_reading_the_cell(pool: PgPool) {
    let (schema, c) = filled_table(
        &pool,
        &[
            ("at", Kind::Timestamp),
            ("seq", Kind::Int),
            ("reading", Kind::Bigint),
            ("ok", Kind::Boolean),
        ],
        &[
            json!({"at":"2026-06-02T00:00:00Z","seq":5,"reading":"13"}),
            json!({"at":"2026-06-01T11:00:00Z","seq":3,"reading":"9007199254740993","ok":false}),
            json!({"at":"2026-06-01T11:00:00Z","seq":2}),
            json!({"at":"2026-06-01T10:00:00Z","seq":1,"reading":"23"}),
            json!({"seq":4,"reading":"17"}),
        ],
    )
    .await;
    let range = resolve_range(
        &TimeRange::Custom {
            start: utc("2026-06-01T00:00:00Z"),
            end: utc("2026-06-02T00:00:00Z"),
        },
        chrono_tz::UTC,
        Utc::now(),
        false,
    )
    .unwrap();
    let mut panel: Panel = serde_json::from_value(json!({
        "id":Uuid::new_v4(), "title":"Latest",
        "source":{"kind":"internal_table","table_id":schema.table.id},
        "chart":{"kind":"stat"},
        "query":{"measures":[{"op":"last","column":c["reading"]}]}
    }))
    .unwrap();
    let run = async |panel: &Panel| {
        wormation_dashboards::validate_panel(panel).unwrap();
        query_dashboard_panel(&pool, DEFAULT_TENANT_ID, panel, Some(&range), "UTC", 0)
            .await
            .unwrap()
    };
    assert_eq!(run(&panel).await.rows, [[json!("17")]]);
    panel.query.sort = serde_json::from_value(json!([{"field":c["at"]}])).unwrap();
    assert_eq!(run(&panel).await.rows, [[json!("13")]]);
    panel.query.sort.clear();
    panel.query.time_column = Some(schema.columns[0].id.to_string());
    // A null reading in the last tied row must not fall through to an older value.
    assert_eq!(run(&panel).await.rows, [[json!(null)]]);
    panel.query.sort =
        serde_json::from_value(json!([{"field":c["at"]},{"field":c["seq"]}])).unwrap();
    assert_eq!(run(&panel).await.rows, [[json!("9007199254740993")]]);
    panel.query.measures[0].column = Some(schema.columns[3].id.to_string());
    assert_eq!(run(&panel).await.rows, [[json!(false)]]);
    panel.query.measures[0].column = Some(schema.columns[2].id.to_string());
    for (seq, expected) in [(1, json!("23")), (6, json!(null))] {
        panel.query.filters = serde_json::from_value(json!({
            "combinator":"and",
            "children":[{"column":c["seq"],"operator":"equal","value":seq}]
        }))
        .unwrap();
        assert_eq!(run(&panel).await.rows, [[expected]]);
    }
}

fn group_panel(
    table: Uuid,
    columns: &serde_json::Value,
    chart: serde_json::Value,
    expression: &str,
) -> Panel {
    let panel = serde_json::from_value(json!({
        "id": Uuid::new_v4(), "title": "Groups",
        "source": {"kind":"internal_table", "table_id":table},
        "chart": chart,
        "query": {
            "dimensions": [{"kind":"expression", "expression":expression, "columns":columns}],
            "measures": [{"op":"count_rows"}]
        }
    }))
    .unwrap();
    wormation_dashboards::validate_panel(&panel).unwrap_or_else(|e| panic!("{expression}: {e}"));
    panel
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn internal_table_expression_groups_match_the_evaluator(pool: PgPool) {
    use group_parity::{GROUP_EXPRESSIONS, actual_groups, expected_groups, group_rows};
    let (schema, columns) = filled_table(
        &pool,
        &[
            ("name", Kind::Text),
            ("total", Kind::Float),
            ("qty", Kind::Int),
            ("paid", Kind::Boolean),
            ("created", Kind::Timestamp),
            ("placed", Kind::Datetime),
            ("day", Kind::Date),
            ("payload", Kind::Json),
        ],
        &group_rows(),
    )
    .await;
    let mut failures = Vec::new();
    for zone in ["Europe/Berlin", "America/New_York"] {
        let tz = parse_timezone(Some(zone)).unwrap();
        for expression in GROUP_EXPRESSIONS {
            let chart = json!({"kind":"table","page_size":100});
            let panel = group_panel(schema.table.id, &columns, chart, expression);
            let expected = expected_groups(expression, tz);
            match query_dashboard_panel(&pool, DEFAULT_TENANT_ID, &panel, None, zone, 0).await {
                Ok(result) if actual_groups(&result) == expected => {}
                Ok(result) => failures.push(format!(
                    "{expression} in {zone}\n  expected {expected:?}\n  actual   {:?}",
                    actual_groups(&result)
                )),
                Err(e) => failures.push(format!("{expression} in {zone}: {e}")),
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn internal_table_hour_of_day_survives_renames(pool: PgPool) {
    const HOUR: &str = "{{ $json.created_at.formatDate(\"%H\") }}";
    let tenant = DEFAULT_TENANT_ID;
    let (mut schema, columns) = filled_table(
        &pool,
        &[("created_at", Kind::Timestamp), ("channel", Kind::Varchar)],
        &[
            json!({"created_at":"2026-06-01T07:15:00Z", "channel":"web"}),
            json!({"created_at":"2026-06-01T12:30:00Z", "channel":"web"}),
            json!({"created_at":"2026-06-02T12:45:00Z", "channel":"store"}),
            json!({"channel":"web"}),
        ],
    )
    .await;
    let table = schema.table.id;
    let columns = json!({"created_at": columns["created_at"]});
    let zone = "Europe/Berlin";
    let run = async |panel: &Panel| {
        query_dashboard_panel(&pool, tenant, panel, None, zone, 0)
            .await
            .unwrap()
    };
    let bar = group_panel(table, &columns, json!({"kind":"bar"}), HOUR);
    let result = run(&bar).await;
    assert_eq!(result.rows.len(), 25);
    assert_eq!(result.rows[9], [json!("09"), json!("1")]);
    assert_eq!(result.rows[14], [json!("14"), json!("2")]);
    assert_eq!(result.rows[0], [json!("00"), json!("0")]);
    assert_eq!(result.rows[24], [json!(null), json!("1")]);
    assert_eq!(result.columns[0].label, "Hour of day");
    assert_eq!(result.columns[0].source_column, None);

    // An explicit order wins over the calendar.
    let mut sorted = bar.clone();
    sorted.query.sort = serde_json::from_value(json!([{"field":"m0","direction":"desc"}])).unwrap();
    assert_eq!(run(&sorted).await.rows[0], [json!("14"), json!("2")]);

    // Negated filters include the row without a channel, but not the positive match.
    let mut filtered = bar.clone();
    filtered.chart = ChartConfig::Stat;
    filtered.query.dimensions.clear();
    for (operator, value, count) in [
        ("equal", "web", "3"),
        ("not_equal", "web", "1"),
        ("not_contains", "TOR", "3"),
        ("not_starts_with", "we", "1"),
        ("not_ends_with", "ore", "3"),
    ] {
        filtered.query.filters = serde_json::from_value(json!({
            "combinator":"and",
            "children":[{"column":schema.columns[1].id,"operator":operator,"value":value}]
        }))
        .unwrap();
        assert_eq!(run(&filtered).await.rows, [[json!(count)]], "{operator}");
    }

    let mut split = bar.clone();
    split.query.split_by = Some(schema.columns[1].id.to_string());
    let result = run(&split).await;
    assert_eq!(result.rows.len(), 25);
    let web = result
        .columns
        .iter()
        .position(|c| c.label == "web")
        .unwrap();
    assert_eq!(result.rows[14][web], "1");
    assert_eq!(result.rows[24][0], json!(null));

    // Ranked charts and Pie show only the groups that exist, largest first.
    for kind in ["pie", "funnel", "treemap"] {
        let result = run(&group_panel(table, &columns, json!({"kind":kind}), HOUR)).await;
        assert_eq!(result.rows.len(), 3, "{kind}");
        assert_eq!(result.rows[0], [json!("14"), json!("2")], "{kind}");
    }

    // The time bucket keeps the two 14:00 hours apart.
    let mut timeline = bar.clone();
    timeline.query.dimensions =
        serde_json::from_value(json!([{"kind":"time_bucket","column":columns["created_at"]}]))
            .unwrap();
    timeline.query.time_column = columns["created_at"].as_str().map(str::to_owned);
    timeline.query.bucket = BucketSize::Hour;
    let range = resolve_range(
        &TimeRange::Custom {
            start: utc("2026-06-01T00:00:00Z"),
            end: utc("2026-06-03T00:00:00Z"),
        },
        parse_timezone(Some(zone)).unwrap(),
        Utc::now(),
        false,
    )
    .unwrap();
    let result = query_dashboard_panel(&pool, tenant, &timeline, Some(&range), zone, 0)
        .await
        .unwrap();
    assert_eq!(result.rows.iter().filter(|r| r[1] == "1").count(), 3);

    let created = schema.columns[0].id;
    schema = internal_tables::update_schema(
        &pool,
        tenant,
        None,
        Some(table),
        Some(schema.table.revision),
        SchemaEdit::RenameColumn {
            column_id: created,
            name: "ordered_at".into(),
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(run(&bar).await.rows[14], [json!("14"), json!("2")]);

    internal_tables::update_schema(
        &pool,
        tenant,
        None,
        Some(table),
        Some(schema.table.revision),
        SchemaEdit::DeleteColumn { column_id: created },
    )
    .await
    .unwrap();
    let error = query_dashboard_panel(&pool, tenant, &bar, None, zone, 0)
        .await
        .unwrap_err();
    assert_eq!(
        error.kind,
        wormation_dashboards::PanelErrorKind::MissingColumn
    );
}
