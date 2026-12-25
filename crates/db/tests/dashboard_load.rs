//! Set WORMATION_DASHBOARD_LOAD=1 and run with --include-ignored --nocapture.
//! Keep the fixture on the v1 contract so it also runs on the pre-398 checkout.
use std::time::Instant;

use futures_util::{StreamExt, stream};
use serde_json::json;
use wormation_dashboards::{Panel, TimeRange, parse_timezone, resolve_range};
use wormation_db::{
    DEFAULT_TENANT_ID, PgPool, Uuid,
    internal_tables::{ColumnSpec, Kind, SchemaEdit, query_dashboard_panel, update_schema},
};

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres and WORMATION_DASHBOARD_LOAD=1"]
async fn dashboard_load(pool: PgPool) {
    if std::env::var("WORMATION_DASHBOARD_LOAD").as_deref() != Ok("1") {
        return;
    }
    let tenant = DEFAULT_TENANT_ID;
    let table = update_schema(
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
    .unwrap()
    .table;
    let schema = update_schema(
        &pool,
        tenant,
        None,
        Some(table.id),
        Some(table.revision),
        SchemaEdit::AddColumn {
            column: ColumnSpec {
                name: "placed".into(),
                kind: Kind::Timestamp,
                length: None,
                target_table: None,
                label_column: None,
                settings: None,
            },
            index_mode: None,
        },
    )
    .await
    .unwrap()
    .unwrap();
    let column = schema.columns[0].id;
    let seed = format!(
        "INSERT INTO tenant_default.it_{}(tenant_id,c_{})
         SELECT $1,'2026-06-01T00:00:00Z'::timestamptz + n * interval '1 second'
         FROM generate_series(0,99999) n",
        table.id.simple(),
        column.simple()
    );
    sqlx::query(sqlx::AssertSqlSafe(seed))
        .bind(tenant)
        .execute(&pool)
        .await
        .unwrap();
    let panels: Vec<Panel> = (0..24)
        .map(|_| {
            serde_json::from_value(json!({
                "id":Uuid::new_v4(), "title":"Orders",
                "source":{"kind":"internal_table","table_id":table.id},
                "chart":{"kind":"line"},
                "query":{"dimensions":[{"kind":"time_bucket","column":column}],
                         "time_column":column,"bucket":"hour","measures":[{"op":"count_rows"}]}
            }))
            .unwrap()
        })
        .collect();
    let range = resolve_range(
        &TimeRange::Custom {
            start: "2026-06-01T00:00:00Z".parse().unwrap(),
            end: "2026-06-02T00:00:00Z".parse().unwrap(),
        },
        parse_timezone(Some("UTC")).unwrap(),
        chrono::Utc::now(),
        false,
    )
    .unwrap();
    // Grouping by a column and by an expression over the same rows.
    let grouped: Vec<(&str, Vec<Panel>)> = [
        ("column", json!({"kind":"time_bucket","column":column})),
        (
            "expression",
            json!({"kind":"expression","expression":"{{ $json.placed.formatDate(\"%H\") }}",
                   "columns":{"placed":column}}),
        ),
    ]
    .into_iter()
    .map(|(name, dimension)| {
        let panels = (0..24)
            .map(|_| {
                serde_json::from_value(json!({
                    "id":Uuid::new_v4(), "title":"Orders",
                    "source":{"kind":"internal_table","table_id":table.id},
                    "chart":{"kind":"bar"},
                    "query":{"dimensions":[dimension],"time_column":column,"bucket":"hour",
                             "measures":[{"op":"count_rows"}]}
                }))
                .unwrap()
            })
            .collect();
        (name, panels)
    })
    .collect();
    for pass in 0..4 {
        for (name, panels) in &grouped {
            let start = Instant::now();
            let results = stream::iter(panels)
                .map(|p| query_dashboard_panel(&pool, tenant, p, Some(&range), "UTC", 0))
                .buffer_unordered(4)
                .collect::<Vec<_>>()
                .await;
            for result in results {
                let result = result.unwrap();
                assert_eq!(result.rows.len(), 24);
                assert!(result.rows.iter().all(|r| r[1] == "3600"));
            }
            eprintln!("bar by {name}, pass {pass}: {:?}", start.elapsed());
        }
    }
    for pass in 0..4 {
        let start = Instant::now();
        let results = stream::iter(&panels)
            .map(|p| query_dashboard_panel(&pool, tenant, p, Some(&range), "UTC", 0))
            .buffer_unordered(4)
            .collect::<Vec<_>>()
            .await;
        let mut bytes = 0;
        for result in results {
            let result = result.unwrap();
            assert_eq!(result.rows.len(), 24);
            assert!(result.rows.iter().all(|r| r[1] == "3600"));
            bytes += serde_json::to_vec(&result).unwrap().len();
        }
        eprintln!(
            "pass {pass}: 24 panels, {bytes} bytes, {:?}",
            start.elapsed()
        );
    }
}
