use super::*;

async fn column(pool: &PgPool, schema: &Schema, spec: Value) -> Schema {
    alter(
        pool,
        schema,
        SchemaEdit::AddColumn {
            column: serde_json::from_value(spec).unwrap(),
            index_mode: None,
        },
    )
    .await
    .unwrap()
    .unwrap()
}

fn query(sort: &[(Uuid, &str)]) -> RowQuery {
    let sort: Vec<_> = sort
        .iter()
        .map(|(column, direction)| json!({"column": column, "direction": direction}))
        .collect();
    serde_json::from_value(json!({"limit": 100, "sort": sort})).unwrap()
}

/// Follows cursors to the end and requires the same order as the full page.
async fn paged(pool: &PgPool, table: Uuid, query: &RowQuery, limit: usize, bytes: usize) {
    let full = page(pool, table, query, PAGE_BYTES).await.unwrap();
    assert!(!full.has_more);
    let mut found = Vec::new();
    let mut part = RowQuery {
        limit: Some(limit),
        ..query.clone()
    };
    loop {
        let next = page(pool, table, &part, bytes).await.unwrap();
        found.extend(next.rows.iter().map(|row| row.id));
        assert!(found.len() <= full.rows.len(), "repeated rows");
        part.cursor = next.next_cursor;
        if part.cursor.is_none() {
            break;
        }
    }
    let expected: Vec<_> = full.rows.iter().map(|row| row.id).collect();
    assert_eq!(found, expected, "{:?}", query.sort);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn every_type_sorts_in_both_directions_with_empty_cells_last(pool: PgPool) {
    let long = |end: &str| format!("{}{end}", "x".repeat(300));
    // Values in ascending order. Rows are written in reverse, with empty cells first.
    let cases = [
        ("int", json!([-3, 2, 10])),
        (
            "bigint",
            json!(["-3", "9007199254740992", "9007199254740993"]),
        ),
        ("float", json!([-0.5, 0.1, 1e30])),
        ("money", json!(["-1.0000", "2.0000", "10.0000"])),
        ("percentage", json!(["-1.000000", "2.500000", "10.000000"])),
        ("duration", json!(["2", "10", "9223372036854775807"])),
        ("rating", json!([1, 3, 5])),
        ("boolean", json!([false, true])),
        ("date", json!(["1999-12-31", "2026-01-02", "2026-01-10"])),
        (
            "datetime",
            json!(["2026-01-02T03:04:05", "2026-01-02T03:04:05.123456"]),
        ),
        (
            "timestamp",
            json!(["2026-01-02T03:04:05.1Z", "2026-01-02T03:04:05.123456Z"]),
        ),
        ("time", json!(["03:04:05", "03:04:05.5", "23:00:00"])),
        (
            "varchar",
            json!(["", "apple", "Äquator", "Banana", "zebra"]),
        ),
        ("text", json!(["10", "9", "apple", long(""), "Zebra"])),
        ("email", json!(["A@example.org", "b@example.org"])),
        ("url", json!(["https://a.example/", "https://B.example/"])),
        ("phone", json!(["+49 1", "+49 2"])),
        ("external_id", json!(["a 1", "B 1"])),
        (
            "uuid",
            json!([
                "00000000-0000-4000-8000-000000000001",
                "f0000000-0000-4000-8000-000000000001"
            ]),
        ),
        ("ip_address", json!(["9.0.0.1", "10.0.0.1", "::1"])),
    ];
    let mut schema = create(&pool, "Sorted").await;
    for (kind, _) in &cases {
        schema = column(&pool, &schema, json!({"name": kind, "kind": kind})).await;
    }
    schema = column(
        &pool,
        &schema,
        json!({"name": "decimal", "kind": "decimal",
        "settings": {"type": "decimal", "precision": 38, "scale": 2}}),
    )
    .await;
    schema = column(
        &pool,
        &schema,
        json!({"name": "stage", "kind": "single_select",
        "settings": {"type": "single_select", "options": [
            {"key": "z_first", "label": "New"}, {"key": "a_last", "label": "Done"}
        ]}}),
    )
    .await;
    let mut cases = cases.to_vec();
    cases.push((
        "decimal",
        json!([
            "2.00",
            "99999999999999999999999999.01",
            "99999999999999999999999999.02"
        ]),
    ));
    cases.push(("stage", json!(["z_first", "a_last"])));
    let table = schema.table.id;
    let id = |name: &str| schema.columns.iter().find(|c| c.name == name).unwrap().id;
    let mut changes = vec![create_row([]), create_row([])];
    for index in (0..5).rev() {
        changes.push(create_row(cases.iter().filter_map(|(name, values)| {
            Some((id(name), values.get(index)?.clone()))
        })));
    }
    let appended: Vec<_> = write(&pool, table, &changes)
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.id)
        .collect();
    for (name, values) in &cases {
        let expected = values.as_array().unwrap();
        for direction in ["ascending", "descending"] {
            let query = query(&[(id(name), direction)]);
            let rows = page(&pool, table, &query, PAGE_BYTES).await.unwrap().rows;
            let found: Vec<_> = rows.iter().map(|row| row.values.0.get(&id(name))).collect();
            let (filled, empty) = found.split_at(expected.len());
            assert!(
                empty.iter().all(Option::is_none),
                "{name} {direction}: {found:?}"
            );
            assert_eq!(empty.len(), 7 - expected.len());
            // Equal keys, here empty cells, keep append order in both directions.
            let positions: Vec<_> = rows[expected.len()..]
                .iter()
                .map(|row| appended.iter().position(|id| *id == row.id).unwrap())
                .collect();
            assert!(positions.is_sorted(), "{name} {direction}: {positions:?}");
            let mut filled: Vec<_> = filled
                .iter()
                .map(|value| (*value.unwrap()).clone())
                .collect();
            if direction == "descending" {
                filled.reverse();
            }
            assert_eq!(&filled, expected, "{name} {direction}");
            paged(&pool, table, &query, 1, PAGE_BYTES).await;
            paged(&pool, table, &query, 3, PAGE_BYTES).await;
        }
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn sort_levels_filters_and_cursors_page_without_gaps(pool: PgPool) {
    let target = create(&pool, "Targets").await;
    let mut schema = create(&pool, "Levels").await;
    for (name, kind) in [
        ("Name", Kind::Text),
        ("Priority", Kind::Int),
        ("Due", Kind::Date),
        ("Data", Kind::Json),
        ("Tags", Kind::Tags),
        ("Color", Kind::Color),
    ] {
        schema = add(&pool, &schema, name, kind, None, None).await;
    }
    let linked = add(
        &pool,
        &schema,
        "Link",
        Kind::Link,
        Some(target.table.id),
        None,
    )
    .await;
    let table = linked.table.id;
    let ids: Vec<_> = linked.columns.iter().map(|column| column.id).collect();
    let (name, priority, due) = (ids[0], ids[1], ids[2]);
    // Shared 256-character prefixes with multi-byte and escaped characters.
    let prefix = "\u{1}\u{1F600}\"\\ä".repeat(60);
    let rows: Vec<_> = (0..60)
        .map(|index| {
            let mut cells = Vec::new();
            if index % 5 != 0 {
                cells.push((name, json!(format!("{prefix}{}", index % 3))));
            }
            if index % 4 != 0 {
                cells.push((priority, json!(index % 6)));
            }
            if index % 7 != 0 {
                cells.push((due, json!(format!("2026-01-{:02}", index % 9 + 1))));
            }
            create_row(cells)
        })
        .collect();
    write(&pool, table, &rows).await.unwrap();
    let filters = [
        json!([]),
        json!([{"column": priority, "operator": "greater", "value": 1}]),
        json!({"combinator": "or", "children": [
            {"column": priority, "operator": "empty"},
            {"column": due, "operator": "less", "value": "2026-01-05"}
        ]}),
    ];
    let (up, down) = ("ascending", "descending");
    for sort in [
        vec![(name, up)],
        vec![(name, down), (priority, up)],
        vec![(priority, up), (due, down)],
        vec![(priority, down), (name, up), (due, down)],
        vec![(due, down), (priority, down), (name, down)],
    ] {
        for filter in &filters {
            let mut query = query(&sort);
            query.filters = serde_json::from_value(filter.clone()).unwrap();
            paged(&pool, table, &query, 7, PAGE_BYTES).await;
            paged(&pool, table, &query, 100, 5_000).await;
        }
    }

    let mut first = query(&[(priority, up)]);
    first.limit = Some(2);
    let cursor = page(&pool, table, &first, PAGE_BYTES)
        .await
        .unwrap()
        .next_cursor;
    let mut unsorted = query(&[]);
    unsorted.limit = Some(2);
    let plain = page(&pool, table, &unsorted, PAGE_BYTES)
        .await
        .unwrap()
        .next_cursor;
    for (sort, cursor) in [
        (vec![], &cursor),
        (vec![(priority, down)], &cursor),
        (vec![(priority, up), (due, up)], &cursor),
        (vec![(priority, up)], &plain),
    ] {
        let mut other = query(&sort);
        other.cursor.clone_from(cursor);
        assert!(matches!(
            page(&pool, table, &other, PAGE_BYTES).await,
            Err(Error::Conflict(_))
        ));
    }
    for (sort, message) in [
        (
            vec![(priority, up), (priority, down)],
            "sort.2: Priority: use each column once",
        ),
        (vec![(priority, up), (Uuid::nil(), up)], "sort.2: column"),
        (
            vec![(name, up), (priority, up), (due, up), (ids[3], up)],
            "at most three",
        ),
        (
            vec![(ids[3], up)],
            "sort.1: Data: this type cannot be sorted",
        ),
        (vec![(ids[4], up)], "cannot be sorted"),
        (vec![(ids[5], up)], "cannot be sorted"),
        (vec![(ids[6], up)], "cannot be sorted"),
    ] {
        let error = page(&pool, table, &query(&sort), PAGE_BYTES)
            .await
            .unwrap_err();
        assert!(matches!(error, Error::Invalid(_)));
        assert!(error.to_string().contains(message), "{error}");
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn views_store_a_sort_with_or_without_filters(pool: PgPool) {
    let schema = add(
        &pool,
        &create(&pool, "Views").await,
        "Name",
        Kind::Text,
        None,
        None,
    )
    .await;
    let table = schema.table.id;
    let name = schema.columns[0].id;
    let sort = query(&[(name, "descending")]).sort;
    let filters: Filters =
        serde_json::from_value(json!([{"column": name, "operator": "not_empty"}])).unwrap();
    let save = |label: &str, filters: &Filters, sort: &[Sort]| {
        edit_view(
            &pool,
            TENANT,
            None,
            table,
            ViewEdit::Create {
                name: label.into(),
                filters: filters.clone(),
                sort: sort.to_vec(),
            },
        )
    };
    save("Both", &filters, &sort).await.unwrap();
    save("Sort", &Filters::default(), &sort).await.unwrap();
    assert!(matches!(
        save("Neither", &Filters::default(), &[]).await,
        Err(Error::Invalid(_))
    ));
    let mut unknown = sort.clone();
    unknown[0].column = Uuid::nil();
    assert!(matches!(
        save("Unknown", &filters, &unknown).await,
        Err(Error::Invalid(_))
    ));
    // Binaries from before this column existed do not name it.
    sqlx::query("INSERT INTO internal_table_views (tenant_id, table_id, name, filters) VALUES ($1, $2, 'Old', '[]')")
        .bind(TENANT)
        .bind(table)
        .execute(&pool)
        .await
        .unwrap();
    let renamed = alter(
        &pool,
        &schema,
        SchemaEdit::RenameColumn {
            column_id: name,
            name: "Title".into(),
        },
    )
    .await
    .unwrap()
    .unwrap();
    alter(
        &pool,
        &renamed,
        SchemaEdit::DeleteColumn { column_id: name },
    )
    .await
    .unwrap();
    let views: Vec<_> = list_views(&pool, TENANT, table)
        .await
        .unwrap()
        .into_iter()
        .map(|view| (view.name, view.sort.0))
        .collect();
    assert_eq!(
        views,
        [
            ("Both".into(), sort.clone()),
            ("Old".into(), Vec::new()),
            ("Sort".into(), sort)
        ]
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "set WORMATION_SORT_BENCH=1"]
async fn sort_benchmark(pool: PgPool) {
    if std::env::var("WORMATION_SORT_BENCH").as_deref() != Ok("1") {
        return;
    }
    use sqlx::AssertSqlSafe;
    use std::time::Instant;
    let mut schema = create(&pool, "Benchmark").await;
    for (name, kind) in [("Code", Kind::Text), ("Amount", Kind::Int)] {
        schema = add(&pool, &schema, name, kind, None, None).await;
    }
    let table = schema.table.id;
    let relation = format!("tenant_default.it_{}", table.simple());
    let (code, amount) = (schema.columns[0].id, schema.columns[1].id);
    sqlx::query(AssertSqlSafe(format!(
        "INSERT INTO {relation} (tenant_id, c_{}, c_{})
         SELECT $1, 'CoDe-' || md5(i::text), (i * 7919) % 50000 FROM generate_series(1, 100000) i",
        code.simple(),
        amount.simple()
    )))
    .bind(TENANT)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE internal_tables SET row_count = 100000 WHERE tenant_id = $1 AND id = $2")
        .bind(TENANT)
        .bind(table)
        .execute(&pool)
        .await
        .unwrap();
    for indexed in [false, true] {
        if indexed {
            for column in [code, amount] {
                schema = alter(
                    &pool,
                    &schema,
                    SchemaEdit::SetColumnIndex {
                        column_id: column,
                        mode: IndexMode::Standard,
                    },
                )
                .await
                .unwrap()
                .unwrap();
            }
        }
        sqlx::query(AssertSqlSafe(format!("ANALYZE {relation}")))
            .execute(&pool)
            .await
            .unwrap();
        let mut tx = pool.begin().await.unwrap();
        let schema = row_schema(&mut tx, TENANT, table, false).await.unwrap();
        let text = format!(
            "left(lower(c_{}), 256) COLLATE \"und-x-icu\"",
            code.simple()
        );
        let number = format!("c_{}", amount.simple());
        for (label, sort, order, middle) in [
            ("unsorted", vec![], String::new(), None),
            (
                "number asc",
                vec![(amount, "ascending")],
                format!("{number},"),
                Some("25000"),
            ),
            (
                "number desc",
                vec![(amount, "descending")],
                format!("{number} DESC NULLS LAST,"),
                Some("25000"),
            ),
            (
                "text asc",
                vec![(code, "ascending")],
                format!("{text},"),
                Some("code-8"),
            ),
        ] {
            let plan: Value = sqlx::query_scalar(AssertSqlSafe(format!(
                "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) SELECT * FROM {relation}
                 WHERE tenant_id = $1 ORDER BY {order} row_position, id LIMIT 101"
            )))
            .bind(TENANT)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
            println!("{plan}");
            let mut query = query(&sort);
            for deep in [false, true] {
                if deep {
                    // Move a real cursor to the middle instead of reading 500 pages.
                    let first = list_rows(&mut tx, TENANT, &schema, &query, PAGE_BYTES)
                        .await
                        .unwrap();
                    let raw = URL_SAFE_NO_PAD.decode(first.next_cursor.unwrap()).unwrap();
                    let mut cursor: Value = serde_json::from_slice(&raw).unwrap();
                    cursor["after"] = json!([50_000, Uuid::nil()]);
                    if let Some(middle) = middle {
                        cursor["keys"] = json!([middle]);
                    }
                    query.cursor = Some(URL_SAFE_NO_PAD.encode(cursor.to_string()));
                }
                let mut times = Vec::new();
                for iteration in 0..35 {
                    let start = Instant::now();
                    let rows = list_rows(&mut tx, TENANT, &schema, &query, PAGE_BYTES)
                        .await
                        .unwrap();
                    assert_eq!(rows.rows.len(), 100);
                    if iteration >= 5 {
                        times.push(start.elapsed().as_micros());
                    }
                }
                times.sort_unstable();
                println!("indexed={indexed} {label} deep={deep} p95_us={}", times[28]);
            }
        }
    }
}
