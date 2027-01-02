use serde_json::json;
use std::future::ready;
use wormation_app::internal_tables::{edit, export, import, list};
use wormation_db::{DEFAULT_TENANT_ID as TENANT, PgPool, Uuid, internal_tables::*};

async fn table(pool: &PgPool, name: &str, columns: &[Kind], target: Option<Uuid>) -> Schema {
    let mut schema = update_schema(
        pool,
        TENANT,
        None,
        None,
        None,
        SchemaEdit::CreateTable {
            name: name.into(),
            folder_id: None,
        },
    )
    .await
    .unwrap()
    .unwrap();
    for &kind in columns {
        schema = update_schema(
            pool,
            TENANT,
            None,
            Some(schema.table.id),
            Some(schema.table.revision),
            SchemaEdit::AddColumn {
                column: ColumnSpec {
                    name: format!("{kind:?}"),
                    kind,
                    length: None,
                    target_table: if kind == Kind::Link { target } else { None },
                    label_column: None,
                    settings: None,
                },
                index_mode: None,
            },
        )
        .await
        .unwrap()
        .unwrap();
    }
    schema
}

fn request(schema: &Schema) -> export::Request {
    export::Request {
        table_id: schema.table.id,
        revision: schema.table.revision,
        scope: export::Scope::CurrentView,
        filters: Filters::default(),
        sort: vec![],
        delimiter: ",".into(),
        raw_text: false,
        cursor: None,
    }
}

async fn download(pool: &PgPool, req: &export::Request) -> Result<String> {
    let mut bytes = Vec::new();
    let mut rows = 0;
    let totals = export::stream(pool, TENANT, req, |data, count| {
        bytes.extend(data);
        rows += count;
        ready(Ok(()))
    })
    .await?;
    assert_eq!(totals.rows, rows);
    assert_eq!(totals.bytes, bytes.len() as u64);
    Ok(String::from_utf8(bytes).unwrap())
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn typed_csv_round_trip_and_cursor_binding(pool: PgPool) {
    let target = table(&pool, "Target", &[], None).await;
    assert!(download(&pool, &request(&target)).await.is_err());
    let link = edit(
        &pool,
        TENANT,
        None,
        target.table.id,
        RowEdit::Create {
            cells: CellPatch::default(),
        },
    )
    .await
    .unwrap()
    .data
    .id;
    let kinds = [
        Kind::Text,
        Kind::ExternalId,
        Kind::Bigint,
        Kind::Money,
        Kind::Json,
        Kind::Tags,
        Kind::Link,
        Kind::Boolean,
        Kind::Int,
        Kind::Timestamp,
    ];
    let source = table(&pool, "Source", &kinds, Some(target.table.id)).await;
    let values = [
        json!(" +ü,\";\t\r\nline 2 "),
        json!("0012"),
        json!("9223372036854775807"),
        json!("-12.5000"),
        json!(null),
        json!(["blue", "red, green"]),
        json!(link),
        json!(false),
        json!(0),
        json!("2026-01-02T03:04:05.123456Z"),
    ];
    let cells = CellPatch {
        values: source
            .columns
            .iter()
            .map(|c| c.id)
            .zip(values.clone())
            .collect(),
        ..Default::default()
    };
    for _ in 0..2 {
        edit(
            &pool,
            TENANT,
            None,
            source.table.id,
            RowEdit::Create {
                cells: cells.clone(),
            },
        )
        .await
        .unwrap();
    }
    for (i, delimiter) in [",", ";", "\t"].into_iter().enumerate() {
        let mut req = request(&source);
        req.delimiter = delimiter.into();
        req.raw_text = true;
        let csv = download(&pool, &req).await.unwrap();
        let first = export::page(&pool, TENANT, req.clone(), 256).await.unwrap();
        assert_eq!(first.count, 1);
        req.cursor = Some(first.next_cursor.unwrap());
        assert!(download(&pool, &req).await.is_err());
        for changed in [
            export::Request {
                raw_text: false,
                ..req.clone()
            },
            export::Request {
                scope: export::Scope::EntireTable,
                ..req.clone()
            },
            export::Request {
                delimiter: if delimiter == "," { ";" } else { "," }.into(),
                ..req.clone()
            },
            export::Request {
                sort: vec![Sort {
                    column: source.columns[0].id,
                    direction: SortDirection::Ascending,
                }],
                ..req.clone()
            },
        ] {
            assert!(matches!(
                export::page(&pool, TENANT, changed, 256).await,
                Err(Error::Conflict(_))
            ));
        }
        let second = export::page(&pool, TENANT, req, 256).await.unwrap();
        assert_eq!(second.count, 1);
        assert!(second.next_cursor.is_none());
        assert_eq!(csv, first.csv + &second.csv);
        let dest = table(&pool, &format!("Copy {i}"), &kinds, Some(target.table.id)).await;
        let file = import::Source {
            table: dest.table.id,
            revision: dest.table.revision,
            csv,
            delimiter: delimiter.into(),
            mapping: dest.columns.iter().map(|col| col.id.to_string()).collect(),
        };
        assert!(
            import::preview(&pool, TENANT, &file)
                .await
                .unwrap()
                .errors
                .is_empty()
        );
        assert_eq!(import::commit(&pool, TENANT, None, &file).await.unwrap(), 2);
        let page = list(
            &pool,
            TENANT,
            dest.table.id,
            &RowQuery::default(),
            PAGE_BYTES,
            false,
        )
        .await
        .unwrap();
        for row in page.rows {
            for (column, expected) in dest.columns.iter().zip(&values) {
                assert_eq!(&row.data.values[&column.id], expected);
            }
        }
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn empty_cells_and_invalid_requests(pool: PgPool) {
    let schema = table(&pool, "Empty", &[Kind::Text], None).await;
    let header = format!("{}\r\n", schema.columns[0].key);
    assert_eq!(download(&pool, &request(&schema)).await.unwrap(), header);
    for cells in [
        CellPatch::default(),
        CellPatch {
            values: [(schema.columns[0].id, json!(""))].into(),
            ..Default::default()
        },
    ] {
        edit(
            &pool,
            TENANT,
            None,
            schema.table.id,
            RowEdit::Create { cells },
        )
        .await
        .unwrap();
    }
    let csv = download(&pool, &request(&schema)).await.unwrap();
    assert_eq!(csv, format!("{header}\"\"\r\n\"\"\r\n"));
    let file = import::Source {
        table: schema.table.id,
        revision: schema.table.revision,
        csv,
        delimiter: String::new(),
        mapping: vec![schema.columns[0].id.to_string()],
    };
    assert_eq!(
        import::preview(&pool, TENANT, &file).await.unwrap().count,
        2
    );
    let mut req = request(&schema);
    req.delimiter = "|".into();
    assert!(download(&pool, &req).await.is_err());
    req.delimiter.clear();
    req.revision -= 1;
    assert!(matches!(
        download(&pool, &req).await,
        Err(Error::Conflict(_))
    ));
    req.revision += 1;
    req.sort.push(Sort {
        column: Uuid::new_v4(),
        direction: SortDirection::Ascending,
    });
    assert!(download(&pool, &req).await.is_err());
    req.scope = export::Scope::EntireTable;
    req.sort[0].column = schema.columns[0].id;
    assert!(download(&pool, &req).await.is_err());
    let before: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_events WHERE tenant_id=$1")
        .bind(TENANT)
        .fetch_one(&pool)
        .await
        .unwrap();
    let mut locked = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM internal_tables WHERE tenant_id=$1 AND id=$2 FOR UPDATE")
        .bind(TENANT)
        .bind(schema.table.id)
        .execute(&mut *locked)
        .await
        .unwrap();
    let blocked = export::stream(&pool, TENANT, &request(&schema), |_, _| async {
        panic!("no records should be sent while the schema is locked");
    })
    .await;
    assert!(matches!(blocked, Err(Error::Conflict(_))));
    locked.rollback().await.unwrap();
    assert_eq!(download(&pool, &request(&schema)).await.unwrap(), file.csv);
    let after: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_events WHERE tenant_id=$1")
        .bind(TENANT)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(before, after);

    let mut filtered = request(&schema);
    filtered.filters = Filters::Flat(vec![Filter {
        column: schema.columns[0].id,
        operator: FilterOperator::Equal,
        value: json!("absent"),
        upper: json!(null),
    }]);
    assert_eq!(download(&pool, &filtered).await.unwrap(), header);
    filtered.scope = export::Scope::EntireTable;
    assert!(matches!(
        download(&pool, &filtered).await,
        Err(Error::Invalid(_))
    ));

    // Both empty text and an unset field import as unset, without losing a record.
    let copy = table(&pool, "Empty copy", &[Kind::Text], None).await;
    let source = import::Source {
        table: copy.table.id,
        revision: copy.table.revision,
        mapping: vec![copy.columns[0].id.to_string()],
        ..file
    };
    assert_eq!(
        import::commit(&pool, TENANT, None, &source).await.unwrap(),
        2
    );
    let page = list(
        &pool,
        TENANT,
        copy.table.id,
        &RowQuery::default(),
        PAGE_BYTES,
        false,
    )
    .await
    .unwrap();
    assert_eq!(page.rows.len(), 2);
    assert!(page.rows.iter().all(|row| row.data.values.is_empty()));
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn csv_continuations_leave_room_for_large_sorted_values(pool: PgPool) {
    let schema = table(&pool, "Wide", &[Kind::Text, Kind::ExternalId], None).await;
    let mut req = request(&schema);
    let prefix = "🌱".repeat(256);
    for column in &schema.columns {
        req.sort.push(Sort {
            column: column.id,
            direction: SortDirection::Ascending,
        });
    }
    for suffix in ["first", "second"] {
        let cells = CellPatch {
            values: schema
                .columns
                .iter()
                .map(|c| (c.id, json!(format!("{prefix}{suffix}"))))
                .collect(),
            ..Default::default()
        };
        edit(&pool, TENANT, None, req.table_id, RowEdit::Create { cells })
            .await
            .unwrap();
    }
    let expected = download(&pool, &req).await.unwrap();
    let sort = req.sort.clone();
    let first = export::page(&pool, TENANT, req, 3000).await.unwrap();
    let cursor = first.next_cursor.unwrap();
    assert!(cursor.len() <= 2048);
    let second = export::page(
        &pool,
        TENANT,
        export::Request {
            sort,
            cursor: Some(cursor),
            ..request(&schema)
        },
        3000,
    )
    .await
    .unwrap();
    assert!(second.next_cursor.is_none());
    assert_eq!(first.csv + &second.csv, expected);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn export_snapshot_at_capacity_and_cancel(pool: PgPool) {
    let schema = table(&pool, "Large", &[Kind::Text], None).await;
    let mut req = request(&schema);
    let col = &schema.columns[0];
    req.sort.push(Sort {
        column: col.id,
        direction: SortDirection::Ascending,
    });
    let relation = format!("tenant_default.it_{}", schema.table.id.simple());
    let field = format!("c_{}", col.id.simple());
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO {relation}(tenant_id,{field}) SELECT $1, lpad(i::text,6,'0') || repeat('x',110)
         FROM generate_series(100000,1,-1) i"
    )))
    .bind(TENANT)
    .execute(&pool)
    .await
    .unwrap();
    let mut seen = 0;
    let mut bytes = 0;
    let pool_ref = &pool;
    let mut changes = Some(sqlx::AssertSqlSafe(format!(
        "UPDATE {relation} SET {field}='moved' WHERE row_position=1;
         DELETE FROM {relation} WHERE row_position=2;
         INSERT INTO {relation}(tenant_id,{field}) VALUES ('{TENANT}','new')"
    )));
    let totals = export::stream(&pool, TENANT, &req, |data, count| {
        assert!(data.len() <= 1024 * 1024);
        bytes += data.len() as u64;
        let mut lines = std::str::from_utf8(&data).unwrap().lines();
        if seen == 0 {
            assert_eq!(lines.next(), Some(col.key.as_str()));
        }
        for _ in 0..count {
            seen += 1;
            assert_eq!(
                lines.next().unwrap(),
                format!("{seen:06}{}", "x".repeat(110))
            );
        }
        assert_eq!(lines.next(), None);
        let change = changes.take();
        async move {
            if let Some(sql) = change {
                sqlx::raw_sql(sql).execute(pool_ref).await.unwrap();
            }
            Ok(())
        }
    })
    .await
    .unwrap();
    assert_eq!((seen, totals.rows, totals.bytes), (100_000, 100_000, bytes));
    assert!(bytes > 10 * 1024 * 1024);

    // Drop a stalled consumer mid-query. A schema write needs an exclusive
    // lock on the catalog row held by the export.
    let started = tokio::sync::Notify::new();
    {
        let stalled = export::stream(&pool, TENANT, &req, |_, _| {
            started.notify_one();
            std::future::pending()
        });
        tokio::select! {
            _ = started.notified() => {},
            res = stalled => panic!("expected backpressure, got {res:?}"),
        }
    }
    update_schema(
        &pool,
        TENANT,
        None,
        Some(req.table_id),
        Some(req.revision),
        SchemaEdit::RenameTable {
            name: "After cancellation".into(),
        },
    )
    .await
    .unwrap();
}
