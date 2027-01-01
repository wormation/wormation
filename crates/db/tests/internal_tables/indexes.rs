use super::*;

async fn all_pages(pool: &PgPool, table: Uuid, filters: Filters) -> Vec<Uuid> {
    let mut query = RowQuery {
        filters,
        limit: Some(2),
        ..Default::default()
    };
    let mut ids = Vec::new();
    loop {
        let result = page(pool, table, &query, PAGE_BYTES).await.unwrap();
        ids.extend(result.rows.into_iter().map(|row| row.id));
        query.cursor = result.next_cursor;
        if query.cursor.is_none() {
            return ids;
        }
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn indexes_keep_saved_group_pages_and_allow_key_reuse(pool: PgPool) {
    let mut s = create(&pool, "Pages").await;
    for (name, kind) in [
        ("Address", Kind::Url),
        ("Name", Kind::Text),
        ("Quantity", Kind::Int),
    ] {
        s = add(&pool, &s, name, kind, None, None).await;
    }
    let table = s.table.id;
    let url = s.columns[0].id;
    let text = s.columns[1].id;
    let num = s.columns[2].id;
    let changes = (0..11)
        .map(|i| {
            create_row([
                (url, json!(format!("https://example.org/{}", i % 2))),
                (
                    text,
                    json!(if i % 3 == 0 {
                        "Key".repeat(1500)
                    } else {
                        "Other".into()
                    }),
                ),
                (num, json!(i)),
            ])
        })
        .collect::<Vec<_>>();
    let rows = write(&pool, table, &changes).await.unwrap();
    let filters=serde_json::from_value(json!({"combinator":"and","children":[
        {"column":num,"operator":"range","value":2,"upper":9},
        {"combinator":"or","children":[{"column":url,"operator":"equal","value":"https://example.org/0"},{"column":text,"operator":"equal","value":"KEY".repeat(1500)}]}
    ]})).unwrap();
    edit_view(
        &pool,
        TENANT,
        None,
        table,
        ViewEdit::Create {
            name: "Nested".into(),
            filters,
            sort: Vec::new(),
        },
    )
    .await
    .unwrap();
    for index in [IndexMode::None, Standard, IndexMode::None] {
        for id in [url, text, num] {
            s = set(&pool, &s, id, index).await;
        }
        let view = list_views(&pool, TENANT, table).await.unwrap().remove(0);
        assert_eq!(
            all_pages(&pool, table, view.filters.0).await,
            [2, 3, 4, 6, 8, 9].map(|i: usize| rows[i].id)
        );
    }
    set(&pool, &s, num, Unique).await;
    let update = RowEdit::Update {
        id: rows[1].id,
        revision: Some(1),
        cells: CellPatch {
            values: [(num, json!(0))].into(),
            ..Default::default()
        },
    };
    assert!(matches!(
        write(&pool, table, std::slice::from_ref(&update)).await,
        Err(Error::Duplicate(_))
    ));
    write(
        &pool,
        table,
        &[
            RowEdit::Delete {
                id: rows[0].id,
                revision: Some(1),
            },
            update,
        ],
    )
    .await
    .unwrap();
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn collections_keep_legacy_selections_and_paged_membership(pool: PgPool) {
    let mut s = create(&pool, "Collections").await;
    let table = s.table.id;
    s = add(&pool, &s, "Labels", Kind::Tags, None, None).await;
    let settings = |archived| FieldSettings::MultiSelect {
        options: vec![
            SelectOption {
                key: "red".into(),
                label: if archived { "Crimson" } else { "Red" }.into(),
                color: Some("#ff0000".into()),
                archived,
            },
            SelectOption {
                key: "blue".into(),
                label: "Blue".into(),
                color: None,
                archived: false,
            },
        ],
    };
    s = alter(
        &pool,
        &s,
        SchemaEdit::AddColumn {
            column: ColumnSpec {
                name: "Colors".into(),
                kind: Kind::MultiSelect,
                length: None,
                target_table: None,
                label_column: None,
                settings: Some(settings(false)),
            },
            index_mode: None,
        },
    )
    .await
    .unwrap()
    .unwrap();
    let tags = s.columns[0].id;
    let colors = s.columns[1].id;
    let mut adds = vec![
        create_row([]),
        create_row([(tags, json!([])), (colors, json!([]))]),
    ];
    adds.extend((0..7).map(|i| {
        create_row([
            (
                tags,
                if i % 2 == 0 {
                    json!([" A ", "a", "x,y", "{}", "\"\\"])
                } else {
                    json!(["a"])
                },
            ),
            (colors, json!(["red"])),
        ])
    }));
    let rows = write(&pool, table, &adds).await.unwrap();
    assert!(!rows[0].values.contains_key(&tags));
    assert_eq!(rows[1].values[&tags], json!([]));
    assert_eq!(
        rows[2].values[&tags],
        json!(["A", "a", "x,y", "{}", "\"\\"])
    );
    for bad in [
        json!("x"),
        json!([" "]),
        json!(["x", " x "]),
        json!(["a\nb"]),
        json!([null]),
        json!([1]),
        json!([["x"]]),
        json!(["x".repeat(101)]),
        json!((0..101).map(|i| i.to_string()).collect::<Vec<_>>()),
    ] {
        assert!(validate_cell(&s.columns[0], &bad).is_err());
    }
    s = alter(
        &pool,
        &s,
        SchemaEdit::UpdateColumn {
            column_id: colors,
            name: "Colors".into(),
            settings: Some(settings(true)),
            index_mode: None,
        },
    )
    .await
    .unwrap()
    .unwrap();
    let update = |v: Value| RowEdit::Update {
        id: rows[2].id,
        revision: None,
        cells: CellPatch {
            values: [(colors, v)].into(),
            ..Default::default()
        },
    };
    write(&pool, table, &[update(json!(["blue", "red"]))])
        .await
        .unwrap();
    for v in [json!(["red"]), json!(["bad"]), json!(["blue", "blue"])] {
        assert!(
            write(&pool, table, &[create_row([(colors, v)])])
                .await
                .is_err()
        );
    }
    for (col, value) in [(tags, json!(["a"])), (colors, json!(["blue"]))] {
        assert!(alter(&pool, &s, mode(col, Unique)).await.is_err());
        let change = RowEdit::Upsert {
            keys: vec![col],
            cells: CellPatch {
                values: [(col, value)].into(),
                ..Default::default()
            },
        };
        assert!(write(&pool, table, &[change]).await.is_err());
        for (op, val) in [
            ("equal", json!([])),
            ("contains_all", json!([])),
            ("contains_none", json!([null])),
            ("contains_any", json!("red")),
        ] {
            let query = serde_json::from_value(
                json!({"filters":[{"column":col,"operator":op,"value":val}]}),
            )
            .unwrap();
            assert!(page(&pool, table, &query, PAGE_BYTES).await.is_err());
            if op == "equal" {
                assert!(validate_filter_fields(&query.filters, &s).is_err());
            }
        }
    }
    let filters = serde_json::from_value(json!({"combinator":"and","children":[
        {"column":colors,"operator":"contains_any","value":["red"]},
        {"combinator":"or","children":[
            {"column":tags,"operator":"contains_all","value":["x,y"," A "]},
            {"column":tags,"operator":"contains_none","value":["a"]}
        ]}
    ]}))
    .unwrap();
    edit_view(
        &pool,
        TENANT,
        None,
        table,
        ViewEdit::Create {
            name: "Red".into(),
            filters,
            sort: Vec::new(),
        },
    )
    .await
    .unwrap();
    for index in [IndexMode::None, Standard, IndexMode::None] {
        for col in [tags, colors] {
            s = set(&pool, &s, col, index).await;
        }
        let view = list_views(&pool, TENANT, table).await.unwrap().remove(0);
        assert_eq!(
            all_pages(&pool, table, view.filters.0).await,
            [2, 4, 6, 8].map(|i: usize| rows[i].id)
        );
        for (op, expected) in [
            ("empty", vec![0usize]),
            ("not_empty", (1..9).collect()),
            ("contains_none", vec![1, 3, 5, 7]),
            ("contains_any", vec![2, 4, 6, 8]),
        ] {
            let f = serde_json::from_value(json!([{"column":tags,"operator":op,"value":["A"]}]))
                .unwrap();
            assert_eq!(
                all_pages(&pool, table, f).await,
                expected.iter().map(|&i| rows[i].id).collect::<Vec<_>>()
            );
        }
    }
    write(&pool, table, &[update(json!([]))]).await.unwrap();
    assert!(
        write(&pool, table, &[update(json!(["red"]))])
            .await
            .is_err()
    );

    s = add(&pool, &s, "Product", Kind::Int, None, None).await;
    let product = s.columns[2].id;
    let invalid = serde_json::from_value(json!([{
        "column":product,"operator":"contains_any","value":["1"]
    }]))
    .unwrap();
    assert!(validate_filter_fields(&invalid, &s).is_err());
    let upsert = |labels: Value| RowEdit::Upsert {
        keys: vec![product],
        cells: CellPatch {
            values: [
                (product, json!(1)),
                (tags, labels),
                (colors, json!(["blue"])),
            ]
            .into(),
            ..Default::default()
        },
    };
    let full = json!((0..100).map(|i| format!("{i:0100}")).collect::<Vec<_>>());
    let results = write(&pool, table, &[upsert(full.clone()), upsert(json!([]))])
        .await
        .unwrap();
    assert_eq!(results[0].id, results[1].id);
    assert_eq!(results[0].values[&tags], full);
    assert_eq!(results[1].values[&tags], json!([]));
    assert_eq!(results[1].values[&colors], json!(["blue"]));
}

#[sqlx::test(migrations = false)]
#[ignore = "needs Postgres (just test-db)"]
async fn fresh_db_upgrade_and_schema_locks_preserve_existing_columns(pool: PgPool) {
    wormation_db::MIGRATOR
        .run_to(20261221190000, &pool)
        .await
        .unwrap();
    let table = Uuid::new_v4();
    let col = Uuid::new_v4();
    sqlx::query("INSERT INTO internal_tables (tenant_id,id,name) VALUES ($1,$2,'Existing')")
        .bind(TENANT)
        .bind(table)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO internal_table_columns (tenant_id,table_id,id,name,key,kind,position) VALUES ($1,$2,$3,'Old','old_1','text',1)")
        .bind(TENANT).bind(table).bind(col).execute(&pool).await.unwrap();
    wormation_db::MIGRATOR.run(&pool).await.unwrap();
    assert_eq!(
        schema(&pool, TENANT, table)
            .await
            .unwrap()
            .column(col)
            .unwrap()
            .index_mode,
        IndexMode::None
    );
    let foreign: Uuid = sqlx::query_scalar(
        "INSERT INTO tenants(slug,name) VALUES('index-tenant','Other') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let s = add(
        &pool,
        &create(&pool, "Items").await,
        "SKU",
        Kind::ExternalId,
        None,
        None,
    )
    .await;
    let id = s.columns[0].id;
    let other = update_schema(
        &pool,
        foreign,
        None,
        None,
        None,
        SchemaEdit::CreateTable {
            name: "Items".into(),
            folder_id: None,
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert!(
        update_schema(
            &pool,
            foreign,
            None,
            Some(other.table.id),
            Some(other.table.revision),
            mode(id, Unique)
        )
        .await
        .is_err()
    );
    assert!(
        update_schema(
            &pool,
            foreign,
            None,
            Some(s.table.id),
            Some(s.table.revision),
            mode(id, Unique)
        )
        .await
        .is_err()
    );
    let mut tx = pool.begin().await.unwrap();
    row_schema(&mut tx, TENANT, s.table.id, true).await.unwrap();
    assert!(matches!(
        alter(&pool, &s, mode(id, Unique)).await,
        Err(Error::Conflict(_))
    ));
    tx.rollback().await.unwrap();
    let updated = set(&pool, &s, id, Unique).await;
    assert_eq!(updated.table.revision, s.table.revision + 1);
    assert!(matches!(
        alter(&pool, &s, mode(id, Standard)).await,
        Err(Error::Conflict(_))
    ));
    let events: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_events WHERE tenant_id=$1 AND action='table.column.index'",
    )
    .bind(TENANT)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(events, 1);
}

// Opt in to timing assertions only on an otherwise idle database.
#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres and WORMATION_INDEX_BENCH=1"]
async fn selective_lookup_benchmark(pool: PgPool) {
    if std::env::var("WORMATION_INDEX_BENCH").as_deref() != Ok("1") {
        return;
    }
    use sqlx::AssertSqlSafe;
    use std::time::Instant;
    let mut s = create(&pool, "Benchmark").await;
    for (name, kind) in [
        ("Address", Kind::Url),
        ("Code", Kind::Text),
        ("Due", Kind::Date),
        ("Labels", Kind::Tags),
    ] {
        s = add(&pool, &s, name, kind, None, None).await;
    }
    let table = s.table.id;
    let relation = format!("tenant_default.it_{}", table.simple());
    let ids = s.columns.iter().map(|c| c.id).collect::<Vec<_>>();
    let names = ids
        .iter()
        .map(|id| format!("c_{}", id.simple()))
        .collect::<Vec<_>>();
    let insert = format!(
        "INSERT INTO {relation} (tenant_id,{}) SELECT $1,'https://example.org/'||i,'CoDe-'||i,date '2000-01-01'+i,ARRAY['group-'||(i%1000),'item-'||i] FROM generate_series(1,$2) i",
        names.join(",")
    );
    sqlx::query(AssertSqlSafe(insert.clone()))
        .bind(TENANT)
        .bind(100000i32)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE internal_tables SET row_count=100000 WHERE tenant_id=$1 AND id=$2")
        .bind(TENANT)
        .bind(table)
        .execute(&pool)
        .await
        .unwrap();
    let mut baseline = Vec::new();
    for indexed in [false, true] {
        if indexed {
            let start = Instant::now();
            for id in &ids {
                s = set(&pool, &s, *id, Standard).await;
            }
            let build = start.elapsed();
            let bytes:i64=sqlx::query_scalar("SELECT sum(pg_relation_size(indexrelid))::bigint FROM pg_index JOIN pg_class ON oid=indexrelid WHERE indrelid=$1::regclass AND relname LIKE 'it_idx_%'").bind(&relation).fetch_one(&pool).await.unwrap();
            println!("build={build:?}, bytes={bytes}");
        }
        sqlx::query(AssertSqlSafe(format!("ANALYZE {relation}")))
            .execute(&pool)
            .await
            .unwrap();
        let mut tx = pool.begin().await.unwrap();
        let s = row_schema(&mut tx, TENANT, table, false).await.unwrap();
        let queries=[
            (equal(ids[0],"https://example.org/90000"),format!("{} COLLATE \"C\"='https://example.org/90000'",names[0])),
            (equal(ids[1],"CODE-90000"),format!("lower({})=lower('CODE-90000')",names[1])),
            (serde_json::from_value(json!({"filters":[{"column":ids[2],"operator":"range","value":"2026-01-01","upper":"2026-01-03"}]})).unwrap(),format!("{} BETWEEN '2026-01-01' AND '2026-01-03'",names[2])),
            (serde_json::from_value(json!({"filters":[{"column":ids[3],"operator":"contains_any","value":["item-90000","item-90001"]}]})).unwrap(),format!("{} && ARRAY['item-90000','item-90001']",names[3])),
            (serde_json::from_value(json!({"filters":[{"column":ids[3],"operator":"contains_all","value":["group-0","item-90000"]}]})).unwrap(),format!("{} @> ARRAY['group-0','item-90000']",names[3])),
        ];
        let mut n = 0;
        for (mut query, predicate) in queries {
            for limit in [50, 100] {
                query.limit = Some(limit);
                let mut times = vec![];
                for iteration in 0..35 {
                    let start = Instant::now();
                    let result = list_rows(&mut tx, TENANT, &s, &query, PAGE_BYTES)
                        .await
                        .unwrap();
                    assert!(!result.rows.is_empty());
                    if iteration >= 5 {
                        times.push(start.elapsed().as_micros());
                    }
                }
                times.sort_unstable();
                let p95 = times[28];
                let explain = format!(
                    "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) SELECT * FROM {relation} WHERE tenant_id=$1 AND {predicate} ORDER BY row_position,id LIMIT {}",
                    limit + 1
                );
                let plan: Value = sqlx::query_scalar(AssertSqlSafe(explain))
                    .bind(TENANT)
                    .fetch_one(&mut *tx)
                    .await
                    .unwrap();
                let root = &plan[0]["Plan"];
                let buffers = root["Shared Hit Blocks"].as_u64().unwrap()
                    + root["Shared Read Blocks"].as_u64().unwrap();
                println!(
                    "indexed={indexed} {predicate} limit={limit} p95_us={p95} buffers={buffers}\n{plan}"
                );
                if indexed {
                    let (old_time, old_buffers) = baseline[n];
                    assert!(
                        plan.to_string().contains("it_idx_")
                            && buffers < old_buffers
                            && p95 < old_time
                    );
                } else {
                    baseline.push((p95, buffers));
                }
                n += 1;
            }
        }
        tx.rollback().await.unwrap();
        let mut tx = pool.begin().await.unwrap();
        let start = Instant::now();
        sqlx::query(AssertSqlSafe(insert.clone()))
            .bind(TENANT)
            .bind(5000i32)
            .execute(&mut *tx)
            .await
            .unwrap();
        println!(
            "indexed={indexed} insert rows/s={:.0}",
            5000.0 / start.elapsed().as_secs_f64()
        );
        tx.rollback().await.unwrap();
    }
}
use IndexMode::{Standard, Unique};

fn mode(column_id: Uuid, mode: IndexMode) -> SchemaEdit {
    SchemaEdit::SetColumnIndex { column_id, mode }
}

async fn set(pool: &PgPool, schema: &Schema, id: Uuid, index: IndexMode) -> Schema {
    alter(pool, schema, mode(id, index)).await.unwrap().unwrap()
}

fn equal(id: Uuid, raw: &str) -> RowQuery {
    serde_json::from_value(json!({"filters":[{"column":id,"operator":"equal","value":raw}]}))
        .unwrap()
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn scalar_index_transitions_and_comparison_rules(pool: PgPool) {
    let mut s = create(&pool, "Contacts").await;
    let table = s.table.id;
    let cases = [
        (
            Kind::Url,
            "https://Example.org/A%20x?q=1#id",
            "https://Example.org/A%20x?q=1#id",
            "https://Example.org/a%20x?q=1#id",
            "https://user:pass@example.org/",
        ),
        (
            Kind::Email,
            "X.Y+tag@Example.org",
            "x.y+TAG@example.org",
            "x.y@example.org",
            "x..y@test.org",
        ),
        (
            Kind::Phone,
            "+49 (030) 1-2",
            "+4903012",
            "4903012",
            "00 (13",
        ),
        (
            Kind::Uuid,
            "04AC80CE-1812-4118-A91B-AECFCC83A603",
            "04ac80ce-1812-4118-a91b-aecfcc83a603",
            "04ac80ce-1812-4118-a91b-aecfcc83a604",
            "04ac80ce18124118a91baecfcc83a603",
        ),
        (
            Kind::IpAddress,
            "2001:0DB8:0::1",
            "2001:db8::1",
            "2001:db8::2",
            "192.0.2.3/32",
        ),
        (Kind::ExternalId, " 0001 ", " 0001 ", "0001", "  "),
    ];
    for (kind, raw, same, different, bad) in cases {
        s = add(&pool, &s, &format!("{kind:?}"), kind, None, None).await;
        let col = s.columns.last().unwrap();
        let id = col.id;
        for invalid in [json!(bad), json!(12), json!("")] {
            let error = validate_cell(col, &invalid).unwrap_err().to_string();
            assert!(error.starts_with(&col.name) && !error.contains("pass@"));
        }
        let row = write(
            &pool,
            table,
            &[
                create_row([(id, json!(raw))]),
                create_row([]),
                create_row([]),
            ],
        )
        .await
        .unwrap();
        let expected = if matches!(kind, Kind::Uuid | Kind::IpAddress) {
            same
        } else {
            raw
        };
        assert_eq!(row[0].values[&id], expected);
        assert!(!row[1].values.contains_key(&id));
        let query = equal(id, same);
        edit_view(
            &pool,
            TENANT,
            None,
            table,
            ViewEdit::Create {
                name: format!("{kind:?}"),
                filters: query.filters.clone(),
                sort: Vec::new(),
            },
        )
        .await
        .unwrap();
        for index in [Standard, Unique, Unique, Standard, IndexMode::None, Unique] {
            let rev = s.table.revision;
            let before = s.column(id).unwrap().index_mode;
            let prior = page(
                &pool,
                table,
                &RowQuery {
                    limit: Some(1),
                    ..Default::default()
                },
                PAGE_BYTES,
            )
            .await
            .unwrap();
            s = set(&pool, &s, id, index).await;
            assert_eq!(s.table.revision, rev + i32::from(before != index));
            assert_eq!(s.column(id).unwrap().index_mode, index);
            let stale = RowQuery {
                limit: Some(1),
                cursor: prior.next_cursor,
                ..Default::default()
            };
            assert_eq!(
                page(&pool, table, &stale, PAGE_BYTES).await.is_err(),
                before != index
            );
            let rows = page(&pool, table, &query, PAGE_BYTES).await.unwrap().rows;
            assert_eq!(rows.len(), 1);
            assert_eq!((rows[0].id, rows[0].revision), (row[0].id, 1));
            assert!(
                page(&pool, table, &equal(id, different), PAGE_BYTES)
                    .await
                    .unwrap()
                    .rows
                    .is_empty()
            );
        }
        assert!(matches!(
            write(
                &pool,
                table,
                &[
                    create_row([(id, json!(different))]),
                    create_row([(id, json!(same))])
                ]
            )
            .await,
            Err(Error::Duplicate(_))
        ));
        assert!(
            page(&pool, table, &equal(id, different), PAGE_BYTES)
                .await
                .unwrap()
                .rows
                .is_empty()
        );
        let updated = write(
            &pool,
            table,
            &[RowEdit::Upsert {
                keys: vec![id],
                cells: CellPatch {
                    values: [(id, json!(same))].into(),
                    ..Default::default()
                },
            }],
        )
        .await
        .unwrap();
        assert_eq!(updated[0].id, row[0].id);
        write(
            &pool,
            table,
            &[
                RowEdit::Update {
                    id: row[0].id,
                    revision: Some(2),
                    cells: CellPatch {
                        clear: [id].into(),
                        ..Default::default()
                    },
                },
                create_row([(id, json!(same))]),
            ],
        )
        .await
        .unwrap();
    }
    assert_eq!(list_views(&pool, TENANT, table).await.unwrap().len(), 6);
    let email = s.columns[1].id;
    let phone = s.columns[2].id;
    let conflict = RowEdit::Upsert {
        keys: vec![email],
        cells: CellPatch {
            values: [(email, json!(cases[1].1)), (phone, json!(cases[2].1))].into(),
            ..Default::default()
        },
    };
    assert!(matches!(
        write(&pool, table, &[conflict]).await,
        Err(Error::Duplicate(_))
    ));
    let race = [create_row([(email, json!("race@example.org"))])];
    let (a, b) = tokio::join!(write(&pool, table, &race), write(&pool, table, &race));
    assert_ne!(a.is_ok(), b.is_ok());
    assert_eq!(
        page(&pool, table, &equal(email, "RACE@example.org"), PAGE_BYTES)
            .await
            .unwrap()
            .rows
            .len(),
        1
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn hash_rechecks_long_keys_quota_and_atomic_ddl(pool: PgPool) {
    let mut s = create(&pool, "Keys").await;
    let table = s.table.id;
    for (i, kind) in [
        Kind::Url,
        Kind::Text,
        Kind::Int,
        Kind::Boolean,
        Kind::Date,
        Kind::Money,
        Kind::Bigint,
        Kind::Timestamp,
        Kind::Varchar,
    ]
    .into_iter()
    .enumerate()
    {
        s = add(&pool, &s, &format!("Key {i}"), kind, None, None).await;
    }
    let url = s.columns[0].id;
    let text = s.columns[1].id;
    let long = |seed| {
        let mut raw = String::from("https://example.org/");
        for i in 0..200 {
            raw.push_str(&URL_SAFE_NO_PAD.encode(Sha256::digest(format!("{seed}-{i}"))));
        }
        raw.truncate(8192);
        raw
    };
    let a = long(0);
    let b = long(1);
    assert!(validate_cell(&s.columns[0], &json!(format!("{a}x"))).is_err());
    for bad in [
        "https:///missing",
        "http://host:xx",
        "javascript:alert(1)",
        "https://host/ a",
        "https://@host",
        "https://host\\path",
        "/relative",
    ] {
        assert!(validate_cell(&s.columns[0], &json!(bad)).is_err());
    }
    write(
        &pool,
        table,
        &[
            create_row([(url, json!(a)), (text, json!("Case"))]),
            create_row([(url, json!(b)), (text, json!("case"))]),
        ],
    )
    .await
    .unwrap();
    for i in 0..7 {
        s = set(&pool, &s, s.columns[i].id, Standard).await;
    }
    let (left, right) = tokio::join!(
        alter(&pool, &s, mode(s.columns[7].id, Standard)),
        alter(&pool, &s, mode(s.columns[8].id, Standard))
    );
    assert_ne!(left.is_ok(), right.is_ok());
    s = schema(&pool, TENANT, table).await.unwrap();
    let spare = s
        .columns
        .iter()
        .find(|c| c.index_mode == IndexMode::None)
        .unwrap()
        .id;
    assert!(matches!(
        alter(&pool, &s, mode(spare, Standard)).await,
        Err(Error::Limit(_))
    ));
    assert!(matches!(
        alter(&pool, &s, mode(text, Unique)).await,
        Err(Error::Duplicate(_))
    ));
    assert_eq!(
        schema(&pool, TENANT, table).await.unwrap().table.revision,
        s.table.revision
    );
    assert_eq!(
        page(&pool, table, &equal(text, "CASE"), PAGE_BYTES)
            .await
            .unwrap()
            .rows
            .len(),
        2
    );
    s = set(&pool, &s, url, Unique).await;
    let name = format!("it_idx_{}", url.simple());
    let physical:(bool,bool)=sqlx::query_as("SELECT i.indisexclusion, c.contype='x' FROM pg_index i JOIN pg_constraint c ON c.conindid=i.indexrelid JOIN pg_class r ON r.oid=i.indexrelid WHERE r.relname=$1").bind(&name).fetch_one(&pool).await.unwrap();
    assert_eq!(physical, (true, true));
    assert!(matches!(
        write(&pool, table, &[create_row([(url, json!(a))])]).await,
        Err(Error::Duplicate(_))
    ));
    let pair:(String,String)=sqlx::query_as("SELECT min(s),max(s) FROM (SELECT 'https://example.org/'||i AS s FROM generate_series(1,500000) i) x GROUP BY hashtext(s) HAVING count(*)>1 LIMIT 1").fetch_one(&pool).await.unwrap();
    assert_ne!(pair.0, pair.1);
    write(
        &pool,
        table,
        &[
            create_row([(url, json!(pair.0))]),
            create_row([(url, json!(pair.1))]),
        ],
    )
    .await
    .unwrap();
    s = alter(
        &pool,
        &s,
        SchemaEdit::RenameColumn {
            column_id: url,
            name: "Address".into(),
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(s.column(url).unwrap().index_mode, Unique);
    alter(&pool, &s, SchemaEdit::DeleteColumn { column_id: url })
        .await
        .unwrap();
    assert!(
        !sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT FROM pg_class WHERE relname=$1)")
            .bind(name)
            .fetch_one(&pool)
            .await
            .unwrap()
    );
}

fn add_indexed(name: &str, kind: Kind, target: Option<Uuid>, index: IndexMode) -> SchemaEdit {
    SchemaEdit::AddColumn {
        column: ColumnSpec {
            name: name.into(),
            kind,
            length: None,
            target_table: target,
            label_column: None,
            settings: None,
        },
        index_mode: Some(index),
    }
}

async fn physical_indexes(pool: &PgPool, table: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM pg_index JOIN pg_class ON oid=indexrelid
         WHERE indrelid=$1::regclass AND relname LIKE 'it_idx_%'",
    )
    .bind(format!("tenant_default.it_{}", table.simple()))
    .fetch_one(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn column_edits_save_the_index_in_the_same_revision(pool: PgPool) {
    let other = create(&pool, "Other").await;
    let mut s = create(&pool, "Combined").await;
    let table = s.table.id;
    for (name, kind, index, count) in [
        ("Plain", Kind::Int, IndexMode::None, 0),
        ("Labels", Kind::Tags, Standard, 1),
        ("SKU", Kind::ExternalId, Unique, 2),
    ] {
        let revision = s.table.revision;
        s = alter(&pool, &s, add_indexed(name, kind, None, index))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(s.table.revision, revision + 1);
        assert_eq!(s.columns.last().unwrap().index_mode, index);
        assert_eq!(physical_indexes(&pool, table).await, count);
    }
    for (kind, target, index) in [
        (Kind::Tags, None, Unique),
        (Kind::Json, None, Standard),
        (Kind::Link, Some(other.table.id), Standard),
    ] {
        assert!(
            alter(&pool, &s, add_indexed("Rejected", kind, target, index))
                .await
                .is_err()
        );
    }

    s = add(&pool, &s, "Score", Kind::Rating, None, None).await;
    let score = s.columns.last().unwrap().id;
    let rows = write(
        &pool,
        table,
        &[
            create_row([(score, json!(3))]),
            create_row([(score, json!(3))]),
        ],
    )
    .await
    .unwrap();
    let update = |index_mode| SchemaEdit::UpdateColumn {
        column_id: score,
        name: "Rank".into(),
        settings: Some(serde_json::from_value(json!({"type":"rating","max":8})).unwrap()),
        index_mode,
    };
    // Duplicates keep the old name, settings, index and revision.
    let error = alter(&pool, &s, update(Some(Unique))).await.unwrap_err();
    assert!(matches!(&error, Error::Duplicate(name) if name == "Rank"));
    let unchanged = schema(&pool, TENANT, table).await.unwrap();
    assert_eq!(unchanged.table.revision, s.table.revision);
    assert_eq!(unchanged.columns.len(), 4);
    let column = unchanged.column(score).unwrap();
    assert_eq!(
        (column.name.as_str(), column.index_mode),
        ("Score", IndexMode::None)
    );
    assert_eq!(
        json!(column.settings),
        json!(s.column(score).unwrap().settings)
    );
    assert_eq!(physical_indexes(&pool, table).await, 2);

    let delete = RowEdit::Delete {
        id: rows[1].id,
        revision: None,
    };
    write(&pool, table, &[delete]).await.unwrap();
    let revision = s.table.revision;
    s = alter(&pool, &s, update(Some(Unique)))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(s.table.revision, revision + 1);
    assert_eq!(s.column(score).unwrap().name, "Rank");
    assert_eq!(s.column(score).unwrap().index_mode, Unique);
    let details: Value = sqlx::query_scalar(
        "SELECT details FROM audit_events WHERE tenant_id=$1 AND action='table.column.update'",
    )
    .bind(TENANT)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        details,
        json!({"column_id":score,"old_mode":"none","new_mode":"unique"})
    );
    // Omitting the mode or repeating it keeps the physical index.
    let oid = || async {
        sqlx::query_scalar::<_, i64>("SELECT oid::bigint FROM pg_class WHERE relname=$1")
            .bind(format!("it_idx_{}", score.simple()))
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    let before = oid().await;
    for index in [None, Some(Unique)] {
        s = alter(&pool, &s, update(index)).await.unwrap().unwrap();
        assert_eq!(s.column(score).unwrap().index_mode, Unique);
        assert_eq!(oid().await, before);
    }

    for i in 0..5 {
        s = alter(
            &pool,
            &s,
            add_indexed(&format!("N{i}"), Kind::Int, None, Standard),
        )
        .await
        .unwrap()
        .unwrap();
    }
    assert!(matches!(
        alter(&pool, &s, add_indexed("Ninth", Kind::Int, None, Standard)).await,
        Err(Error::Limit(_))
    ));
    // An indexed column can still switch modes at the limit.
    s = alter(&pool, &s, update(Some(Standard)))
        .await
        .unwrap()
        .unwrap();
    s = alter(&pool, &s, update(Some(IndexMode::None)))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(s.columns.len(), 9);
    assert_eq!(physical_indexes(&pool, table).await, 7);
}
