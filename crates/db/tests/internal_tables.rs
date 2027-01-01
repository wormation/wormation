use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use wormation_db::{DEFAULT_TENANT_ID as TENANT, PgPool, Uuid, internal_tables::*};

#[path = "internal_tables/folders.rs"]
mod folders;
#[path = "internal_tables/indexes.rs"]
mod indexes;
#[path = "internal_tables/numeric.rs"]
mod numeric;
#[path = "internal_tables/settings.rs"]
mod settings;
#[path = "internal_tables/sorting.rs"]
mod sorting;

async fn create(pool: &PgPool, name: &str) -> Schema {
    update_schema(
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
    .unwrap()
}

async fn alter(pool: &PgPool, schema: &Schema, change: SchemaEdit) -> Result<Option<Schema>> {
    update_schema(
        pool,
        TENANT,
        None,
        Some(schema.table.id),
        Some(schema.table.revision),
        change,
    )
    .await
}

async fn add(
    pool: &PgPool,
    schema: &Schema,
    name: &str,
    kind: Kind,
    target: Option<Uuid>,
    label: Option<Uuid>,
) -> Schema {
    alter(
        pool,
        schema,
        SchemaEdit::AddColumn {
            column: ColumnSpec {
                name: name.into(),
                kind,
                length: None,
                target_table: target,
                label_column: label,
                settings: None,
            },
            index_mode: None,
        },
    )
    .await
    .unwrap()
    .unwrap()
}

async fn write(pool: &PgPool, table: Uuid, changes: &[RowEdit]) -> Result<Vec<Row>> {
    let mut tx = pool.begin().await?;
    set_timeouts(&mut tx).await?;
    let schema = row_schema(&mut tx, TENANT, table, true).await?;
    let rows = edit_rows(&mut tx, TENANT, None, &schema, changes).await?;
    tx.commit().await?;
    Ok(rows)
}

fn create_row(values: impl IntoIterator<Item = (Uuid, Value)>) -> RowEdit {
    RowEdit::Create {
        cells: CellPatch {
            values: values.into_iter().collect(),
            ..Default::default()
        },
    }
}

async fn page(pool: &PgPool, table: Uuid, query: &RowQuery, bytes: usize) -> Result<RowPage> {
    let mut tx = pool.begin().await?;
    set_timeouts(&mut tx).await?;
    let schema = row_schema(&mut tx, TENANT, table, false).await?;
    list_rows(&mut tx, TENANT, &schema, query, bytes).await
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn typed_rows_links_filters_and_cursors_are_tenant_scoped(pool: PgPool) {
    let mut customers = create(&pool, " Customers ").await;
    assert_eq!(customers.table.name, "Customers");
    assert!(matches!(
        update_schema(
            &pool,
            TENANT,
            None,
            None,
            None,
            SchemaEdit::CreateTable {
                name: "customers".into(),
                folder_id: None,
            }
        )
        .await,
        Err(Error::TableNameConflict(_))
    ));
    customers = add(&pool, &customers, "Name", Kind::Varchar, None, None).await;
    let label = customers.columns[0].id;
    let customer = write(
        &pool,
        customers.table.id,
        &[create_row([(label, json!("Münch_100%"))])],
    )
    .await
    .unwrap()
    .remove(0);
    let mut requests = create(&pool, "Requests").await;
    let cases = [
        (
            "Customer",
            Kind::Link,
            json!(customer.id),
            json!(customer.id),
        ),
        ("Quantity", Kind::Int, json!(i32::MIN), json!(i32::MIN)),
        (
            "Sequence",
            Kind::Bigint,
            json!("9223372036854775807"),
            json!("9223372036854775807"),
        ),
        ("Ratio", Kind::Float, json!(1.25), json!(1.25)),
        ("Paid", Kind::Boolean, json!(false), json!(false)),
        ("Title", Kind::Varchar, json!(""), json!("")),
        ("Detail", Kind::Text, json!("日本語"), json!("日本語")),
        ("Data", Kind::Json, Value::Null, Value::Null),
        ("Day", Kind::Date, json!("2028-02-29"), json!("2028-02-29")),
        (
            "Local",
            Kind::Datetime,
            json!("2028-02-29T12:31:45"),
            json!("2028-02-29T12:31:45"),
        ),
        (
            "Recorded",
            Kind::Timestamp,
            json!("2028-02-29T12:31:45.1234+02:00"),
            json!("2028-02-29T10:31:45.1234Z"),
        ),
        ("Clock", Kind::Time, json!("12:31:45"), json!("12:31:45")),
        (
            "Amount",
            Kind::Money,
            json!("-999999999999999.9999"),
            json!("-999999999999999.9999"),
        ),
    ];
    for (name, kind, _, _) in &cases {
        let link = *kind == Kind::Link;
        requests = add(
            &pool,
            &requests,
            name,
            *kind,
            link.then_some(customers.table.id),
            link.then_some(label),
        )
        .await;
    }
    let link = requests.columns[0].id;
    let json_column = requests.columns[7].id;
    let requests_id = requests.table.id;
    let values = || {
        requests
            .columns
            .iter()
            .zip(&cases)
            .map(|(column, (_, _, input, _))| (column.id, input.clone()))
    };
    let rows = write(&pool, requests_id, &[create_row(values()), create_row([])])
        .await
        .unwrap();
    assert_eq!(rows[0].values.0.len(), cases.len());
    for (column, (_, _, _, expected)) in requests.columns.iter().zip(&cases) {
        assert_eq!(&rows[0].values.0[&column.id], expected, "{}", column.name);
    }
    assert!(!rows[1].values.0.contains_key(&json_column));
    let mut tx = pool.begin().await.unwrap();
    let labels = link_labels(&mut tx, TENANT, &requests, &rows)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(labels[&rows[0].id][&link], "Münch_100%");

    let empty = |operator| Filter {
        column: json_column,
        operator,
        value: Value::Null,
        upper: Value::Null,
    };
    for (operator, expected) in [
        (FilterOperator::Equal, rows[0].id),
        (FilterOperator::Empty, rows[1].id),
    ] {
        let selected = page(
            &pool,
            requests_id,
            &RowQuery {
                filters: Filters::Flat(vec![empty(operator)]),
                ..Default::default()
            },
            PAGE_BYTES,
        )
        .await
        .unwrap();
        assert_eq!(
            selected.rows.iter().map(|row| row.id).collect::<Vec<_>>(),
            [expected]
        );
    }
    let first = page(
        &pool,
        requests_id,
        &RowQuery {
            limit: Some(1),
            ..Default::default()
        },
        PAGE_BYTES,
    )
    .await
    .unwrap();
    let cursor = first.next_cursor.clone();
    let next = page(
        &pool,
        requests_id,
        &RowQuery {
            cursor: cursor.clone(),
            ..Default::default()
        },
        PAGE_BYTES,
    )
    .await
    .unwrap();
    assert_eq!(first.rows[0].id, rows[0].id);
    assert_eq!(next.rows[0].id, rows[1].id);
    assert!(!next.has_more);
    assert!(matches!(
        page(
            &pool,
            requests_id,
            &RowQuery {
                cursor: cursor.clone(),
                filters: Filters::Flat(vec![empty(FilterOperator::Empty)]),
                ..Default::default()
            },
            PAGE_BYTES
        )
        .await,
        Err(Error::Conflict(_))
    ));

    let renamed = alter(
        &pool,
        &requests,
        SchemaEdit::RenameColumn {
            column_id: link,
            name: "Account".into(),
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(renamed.columns[0].id, link);
    assert_eq!(renamed.columns[0].key, requests.columns[0].key);
    assert!(matches!(
        page(
            &pool,
            requests_id,
            &RowQuery {
                cursor,
                ..Default::default()
            },
            PAGE_BYTES
        )
        .await,
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        alter(
            &pool,
            &requests,
            SchemaEdit::DeleteColumn { column_id: link }
        )
        .await,
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        alter(&pool, &customers, SchemaEdit::DeleteTable).await,
        Err(Error::Conflict(_))
    ));
    let blocked = write(
        &pool,
        customers.table.id,
        &[RowEdit::Delete {
            id: customer.id,
            revision: Some(customer.revision),
        }],
    )
    .await
    .unwrap_err();
    assert!(
        blocked.to_string().contains("“Account” in “Requests”"),
        "{blocked:?}"
    );
    let missing = write(
        &pool,
        requests_id,
        &[create_row([(link, json!(Uuid::new_v4()))])],
    )
    .await
    .unwrap_err();
    assert!(
        missing
            .to_string()
            .contains("Account: linked row is unavailable"),
        "{missing}"
    );
    assert!(matches!(
        write(
            &pool,
            requests_id,
            &[
                create_row([]),
                create_row([(requests.columns[12].id, json!("0.12345"))])
            ]
        )
        .await,
        Err(Error::Invalid(_))
    ));
    assert_eq!(
        page(&pool, requests_id, &RowQuery::default(), PAGE_BYTES)
            .await
            .unwrap()
            .rows
            .len(),
        2
    );

    let cleared = write(
        &pool,
        requests_id,
        &[RowEdit::Update {
            id: rows[0].id,
            revision: Some(rows[0].revision),
            cells: CellPatch {
                clear: [link, json_column].into(),
                ..Default::default()
            },
        }],
    )
    .await
    .unwrap()
    .remove(0);
    assert!(!cleared.values.0.contains_key(&json_column));
    assert!(matches!(
        write(
            &pool,
            requests_id,
            &[RowEdit::Delete {
                id: rows[0].id,
                revision: Some(rows[0].revision)
            }]
        )
        .await,
        Err(Error::Conflict(_))
    ));
    write(
        &pool,
        customers.table.id,
        &[RowEdit::Delete {
            id: customer.id,
            revision: Some(customer.revision),
        }],
    )
    .await
    .unwrap();
    let removed = alter(
        &pool,
        &renamed,
        SchemaEdit::DeleteColumn { column_id: link },
    )
    .await
    .unwrap()
    .unwrap();
    let replaced = add(
        &pool,
        &removed,
        "Account",
        Kind::Link,
        Some(customers.table.id),
        None,
    )
    .await;
    let new = replaced.columns.last().unwrap();
    assert_ne!(new.id, link);
    assert_ne!(new.key, renamed.columns[0].key);
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO tenants (slug, name) VALUES ('table-other', 'Other') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(tables(&pool, other, "").await.unwrap().is_empty());
    assert!(matches!(
        schema(&pool, other, requests_id).await,
        Err(Error::Missing("table"))
    ));
    update_schema(
        &pool,
        other,
        None,
        None,
        None,
        SchemaEdit::CreateTable {
            name: "Requests".into(),
            folder_id: None,
        },
    )
    .await
    .unwrap();
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn grouped_filters_keep_typed_matching_search_and_cursor_scopes(pool: PgPool) {
    let table = add(
        &pool,
        &create(&pool, "Grouped requests").await,
        "Status",
        Kind::Text,
        None,
        None,
    )
    .await;
    let table = add(&pool, &table, "Priority", Kind::Int, None, None).await;
    let id = table.table.id;
    let status = table.columns[0].id;
    let priority = table.columns[1].id;
    let cases = [
        (Some(r"OPEN%_\ ticket"), 3),
        (Some(r"Ready for REV%_\"), 4),
        (Some(r"OPEN%_\ low priority"), 1),
        (Some("OPENabcd ticket"), 3),
        (Some(r"Extra open%_\ text"), 4),
        (Some("Ready for revmadeup"), 4),
        (Some(r"rev%_\ followed by text"), 4),
        (None, 4),
    ];
    let edits = cases.map(|(text, number)| {
        create_row(
            [(priority, json!(number))]
                .into_iter()
                .chain(text.map(|text| (status, json!(text)))),
        )
    });
    let rows = write(&pool, id, &edits).await.unwrap();
    // Compare with the pre-group cursor fingerprint, including the original flat JSON encoding.
    for filters in [json!([]), json!([{"column":status,"operator":"not_empty"}])] {
        let expected_filters = if filters.as_array().unwrap().is_empty() {
            "[]".into()
        } else {
            format!(r#"[{{"column":"{status}","operator":"not_empty","value":"","upper":""}}]"#)
        };
        let previous_encoding = format!(
            r#"["{TENANT}","{id}",{revision},{expected_filters},null,null]"#,
            revision = table.table.revision
        );
        let query = serde_json::from_value(json!({"limit":1,"filters":filters})).unwrap();
        let first = page(&pool, id, &query, PAGE_BYTES).await.unwrap();
        let encoded = URL_SAFE_NO_PAD.decode(first.next_cursor.unwrap()).unwrap();
        let cursor: Value = serde_json::from_slice(&encoded).unwrap();
        let expected: [u8; 32] = Sha256::digest(previous_encoding).into();
        assert_eq!(cursor["fingerprint"], json!(expected));
    }
    let grouped = json!({"combinator":"and","children":[
        {"combinator":"or","children":[
            {"column":status,"operator":"starts_with","value":r"open%_\"},
            {"column":status,"operator":"ends_with","value":r"rev%_\"}
        ]},
        {"column":priority,"operator":"range","value":3,"upper":4}
    ]});
    let mut query: RowQuery = serde_json::from_value(json!({"limit":1,"filters":grouped})).unwrap();
    let first = page(&pool, id, &query, PAGE_BYTES).await.unwrap();
    assert_eq!(first.rows[0].id, rows[0].id);
    assert!(first.has_more);
    query.cursor = first.next_cursor;
    let second = page(&pool, id, &query, PAGE_BYTES).await.unwrap();
    assert_eq!(second.rows[0].id, rows[1].id);
    assert!(!second.has_more);
    assert!(second.next_cursor.is_none());

    let mut any = grouped.clone();
    any["combinator"] = json!("or");
    let any: Filters = serde_json::from_value(any).unwrap();
    let mut changed = query.clone();
    changed.filters = any.clone();
    assert!(matches!(
        page(&pool, id, &changed, PAGE_BYTES).await,
        Err(Error::Conflict(_))
    ));
    changed.filters = query.filters.clone();
    changed.cursor = None;
    changed.search = Some("low priority".into());
    changed.label_column = Some(status);
    assert!(
        page(&pool, id, &changed, PAGE_BYTES)
            .await
            .unwrap()
            .rows
            .is_empty()
    );
    changed.search = Some("ready for".into());
    let searched = page(&pool, id, &changed, PAGE_BYTES).await.unwrap();
    assert_eq!(searched.rows[0].id, rows[1].id);
    assert!(!searched.has_more);

    for (column, value) in [
        (status, json!("")),
        (status, json!(5)),
        (priority, json!("open")),
    ] {
        let mut invalid = grouped.clone();
        invalid["children"][0]["children"][0]["column"] = json!(column);
        invalid["children"][0]["children"][0]["value"] = value;
        changed.filters = serde_json::from_value(invalid).unwrap();
        let error = page(&pool, id, &changed, PAGE_BYTES).await.unwrap_err();
        assert!(
            matches!(&error, Error::Invalid(message) if message.contains("filters.1.1")),
            "{error}"
        );
    }

    // The full tree is subordinate to tenant scope, even when its root is OR.
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO tenants (slug, name) VALUES ('filter-other', 'Other') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let mut tx = pool.begin().await.unwrap();
    assert!(matches!(
        row_schema(&mut tx, other, id, false).await,
        Err(Error::Missing("table"))
    ));
    query.cursor = None;
    query.limit = None;
    query.filters = any;
    assert!(
        list_rows(&mut tx, other, &table, &query, PAGE_BYTES)
            .await
            .unwrap()
            .rows
            .is_empty()
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn byte_limited_pages_and_concurrent_link_or_delete_keep_all_rows_consistent(pool: PgPool) {
    let target = create(&pool, "Targets").await;
    let target_row = write(&pool, target.table.id, &[create_row([])])
        .await
        .unwrap()
        .remove(0);
    let source = add(
        &pool,
        &create(&pool, "Sources").await,
        "Reference",
        Kind::Link,
        Some(target.table.id),
        None,
    )
    .await;
    let text = add(&pool, &source, "Text", Kind::Text, None, None).await;
    let create = [create_row([(text.columns[0].id, json!(target_row.id))])];
    let delete = [RowEdit::Delete {
        id: target_row.id,
        revision: Some(target_row.revision),
    }];
    let (created, deleted) = tokio::join!(
        write(&pool, source.table.id, &create),
        write(&pool, target.table.id, &delete),
    );
    assert_ne!(created.is_ok(), deleted.is_ok());
    if let Err(error) = created {
        assert!(matches!(error, Error::Invalid(_)), "{error:?}");
    }
    if let Err(error) = deleted {
        assert!(matches!(error, Error::Conflict(_)), "{error:?}");
    }
    let inserted = write(
        &pool,
        source.table.id,
        &[
            create_row([(text.columns[1].id, json!("a".repeat(9000)))]),
            create_row([(text.columns[1].id, json!("b".repeat(9000)))]),
            create_row([(text.columns[1].id, json!("c".repeat(9000)))]),
        ],
    )
    .await
    .unwrap();
    let mut ids = Vec::new();
    let mut cursor = None;
    let filter = Filter {
        column: text.columns[1].id,
        operator: FilterOperator::NotEmpty,
        value: Value::Null,
        upper: Value::Null,
    };
    loop {
        let part = page(
            &pool,
            source.table.id,
            &RowQuery {
                cursor,
                filters: Filters::Flat(vec![filter.clone()]),
                ..Default::default()
            },
            10_000,
        )
        .await
        .unwrap();
        assert_eq!(part.rows.len(), 1);
        ids.push(part.rows[0].id);
        cursor = part.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    let expected = inserted.into_iter().map(|row| row.id).collect::<Vec<_>>();
    assert_eq!(ids, expected);
}

#[sqlx::test(migrations = false)]
#[ignore = "needs Postgres (just test-db)"]
async fn fresh_db_upgrade_keeps_legacy_row_order_and_appends_new_rows(pool: PgPool) {
    wormation_db::MIGRATOR
        .run_to(20261212033000, &pool)
        .await
        .unwrap();
    let table = Uuid::from_u128(42);
    let boolean = Uuid::from_u128(11);
    let first = Uuid::from_u128(u128::MAX - 1);
    let second = Uuid::from_u128(u128::MAX);
    sqlx::query(
        "INSERT INTO internal_tables (tenant_id, id, name, row_count) VALUES ($1, $2, 'Legacy', 2)",
    )
    .bind(TENANT)
    .bind(table)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TABLE tenant_default.it_0000000000000000000000000000002a (
            tenant_id uuid NOT NULL, id uuid NOT NULL DEFAULT gen_random_uuid(),
            revision integer NOT NULL DEFAULT 1,
            c_0000000000000000000000000000000b boolean,
            PRIMARY KEY (tenant_id, id)
        )",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO tenant_default.it_0000000000000000000000000000002a
             (tenant_id, id, c_0000000000000000000000000000000b)
         VALUES ($1, $2, NULL), ($1, $3, false)",
    )
    .bind(TENANT)
    .bind(second)
    .bind(first)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO internal_table_columns
        (tenant_id,table_id,id,name,key,position,kind)
        VALUES ($1,$2,$3,'Sent','sent_1',1,'boolean')",
    )
    .bind(TENANT)
    .bind(table)
    .bind(boolean)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO internal_table_views (tenant_id,table_id,name,filters) VALUES ($1,$2,'Not sent',$3)")
        .bind(TENANT).bind(table)
        .bind(json!([{"column":boolean,"operator":"is_false"}]))
        .execute(&pool).await.unwrap();
    wormation_db::MIGRATOR.run(&pool).await.unwrap();
    let upgraded = schema(&pool, TENANT, table).await.unwrap();
    assert!(upgraded.table.icon.is_none());
    assert!(upgraded.columns[0].settings.is_none());
    assert_eq!(upgraded.columns[0].key, "sent_1");
    let filters = list_views(&pool, TENANT, table)
        .await
        .unwrap()
        .remove(0)
        .filters
        .0;
    let selected = page(
        &pool,
        table,
        &RowQuery {
            filters,
            ..Default::default()
        },
        PAGE_BYTES,
    )
    .await
    .unwrap();
    assert_eq!(selected.rows.len(), 1);
    assert_eq!(selected.rows[0].id, first);
    assert_eq!(selected.rows[0].values.0[&boolean], false);

    let initial = page(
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
    assert_eq!(initial.rows[0].id, first);
    let new = write(&pool, table, &[create_row([]), create_row([])])
        .await
        .unwrap();
    let next = page(
        &pool,
        table,
        &RowQuery {
            cursor: initial.next_cursor,
            ..Default::default()
        },
        PAGE_BYTES,
    )
    .await
    .unwrap();
    assert_eq!(
        next.rows.iter().map(|row| row.id).collect::<Vec<_>>(),
        [second, new[0].id, new[1].id]
    );
}

#[sqlx::test(migrations = false)]
#[ignore = "needs Postgres (just test-db)"]
async fn fresh_db_upgrade_provisions_the_catalog_for_existing_and_new_tenants(pool: PgPool) {
    wormation_db::MIGRATOR
        .run_to(20261212031000, &pool)
        .await
        .unwrap();
    let existing: Uuid = sqlx::query_scalar(
        "INSERT INTO tenants (slug, name) VALUES ('old-table-tenant', 'Existing') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let flow: Uuid = sqlx::query_scalar(
        "WITH workflow AS (
             INSERT INTO flows (tenant_id, name, definition, enabled, published_version)
             VALUES ($1, 'Existing workflow', '{\"nodes\":[],\"edges\":[]}', true, 1)
             RETURNING id, definition
         ), snapshot AS (
             INSERT INTO flow_versions (tenant_id, flow_id, version, name, definition, settings)
             SELECT $1, id, 1, 'Existing workflow', definition, '{}' FROM workflow
         )
         SELECT id FROM workflow",
    )
    .bind(existing)
    .fetch_one(&pool)
    .await
    .unwrap();
    wormation_db::MIGRATOR.run(&pool).await.unwrap();
    let access: i16 = sqlx::query_scalar("SELECT internal_table_access FROM flow_versions WHERE tenant_id = $1 AND flow_id = $2 AND version = 1")
        .bind(existing).bind(flow).fetch_one(&pool).await.unwrap();
    assert_eq!(access, Access::None.code());
    let new: Uuid = sqlx::query_scalar(
        "INSERT INTO tenants (slug, name) VALUES ('new-table-tenant', 'New') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    for (tenant, namespace) in [
        (existing, "tenant_old_table_tenant"),
        (new, "tenant_new_table_tenant"),
    ] {
        let schema = update_schema(
            &pool,
            tenant,
            None,
            None,
            None,
            SchemaEdit::CreateTable {
                name: "Customers".into(),
                folder_id: None,
            },
        )
        .await
        .unwrap()
        .unwrap();
        let qualified = format!("{namespace}.it_{}", schema.table.id.simple());
        assert!(
            sqlx::query_scalar::<_, bool>("SELECT to_regclass($1) IS NOT NULL")
                .bind(qualified)
                .fetch_one(&pool)
                .await
                .unwrap()
        );
        assert!(
            list_views(&pool, tenant, schema.table.id)
                .await
                .unwrap()
                .is_empty()
        );
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn saved_views_validate_filters_and_belong_to_one_table_and_tenant(pool: PgPool) {
    let table = add(
        &pool,
        &create(&pool, "Contacts").await,
        "Name",
        Kind::Varchar,
        None,
        None,
    )
    .await;
    let table_id = table.table.id;
    let column_id = table.columns[0].id;
    let filter = Filter {
        column: column_id,
        operator: FilterOperator::Contains,
        value: json!("Peter"),
        upper: Value::Null,
    };
    let save = |name: &str, filters: Vec<Filter>| ViewEdit::Create {
        name: name.into(),
        filters: Filters::Flat(filters),
        sort: Vec::new(),
    };
    assert!(matches!(
        edit_view(
            &pool,
            TENANT,
            None,
            table_id,
            save(
                "Invalid",
                vec![Filter {
                    column: Uuid::new_v4(),
                    ..filter.clone()
                }]
            )
        )
        .await,
        Err(Error::Invalid(_)),
    ));
    let view = edit_view(
        &pool,
        TENANT,
        None,
        table_id,
        save(" By name ", vec![filter.clone()]),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(view.name, "By name");
    assert_eq!(view.filters.0, Filters::Flat(vec![filter.clone()]));
    let grouped: Filters = serde_json::from_value(json!({
        "combinator": "or",
        "children": [
            {"column": column_id, "operator": "starts_with", "value": "Pe"},
            {"column": column_id, "operator": "ends_with", "value": "ter"}
        ]
    }))
    .unwrap();
    let grouped_view = edit_view(
        &pool,
        TENANT,
        None,
        table_id,
        ViewEdit::Create {
            name: "Grouped".into(),
            filters: grouped.clone(),
            sort: Vec::new(),
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(grouped_view.filters.0, grouped);
    let flat_group: Filters = serde_json::from_value(json!({
        "combinator": "and",
        "children": [filter.clone()]
    }))
    .unwrap();
    let compatible = edit_view(
        &pool,
        TENANT,
        None,
        table_id,
        ViewEdit::Create {
            name: "Representable group".into(),
            filters: flat_group,
            sort: Vec::new(),
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(compatible.filters.0, Filters::Flat(vec![filter.clone()]));
    assert!(matches!(
        edit_view(&pool, TENANT, None, table_id, save("by NAME", vec![filter])).await,
        Err(Error::Conflict(_)),
    ));
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO tenants (slug, name) VALUES ('view-other', 'Other') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(matches!(
        list_views(&pool, other, table_id).await,
        Err(Error::Missing("table"))
    ));
    let same_tenant_other = create(&pool, "Other contacts").await.table.id;
    assert!(matches!(
        edit_view(
            &pool,
            TENANT,
            None,
            same_tenant_other,
            ViewEdit::Delete { id: view.id }
        )
        .await,
        Err(Error::Missing("saved view")),
    ));
    let updated = alter(&pool, &table, SchemaEdit::DeleteColumn { column_id })
        .await
        .unwrap()
        .unwrap();
    let views = list_views(&pool, TENANT, table_id).await.unwrap();
    assert!(
        matches!(&views[0].filters.0, Filters::Flat(filters) if filters[0].column == column_id)
    );
    assert_eq!(views[1].filters.0, grouped);
    assert!(matches!(
        page(
            &pool,
            table_id,
            &RowQuery {
                filters: views.into_iter().next().unwrap().filters.0,
                ..Default::default()
            },
            PAGE_BYTES
        )
        .await,
        Err(Error::Invalid(_)),
    ));
    alter(&pool, &updated, SchemaEdit::DeleteTable)
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM internal_table_views WHERE tenant_id = $1 AND table_id = $2"
        )
        .bind(TENANT)
        .bind(table_id)
        .fetch_one(&pool)
        .await
        .unwrap(),
        0,
    );
}
