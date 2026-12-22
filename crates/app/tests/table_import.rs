use wormation_app::internal_tables::{
    import::{Source, commit, preview},
    list,
};
use wormation_db::{DEFAULT_TENANT_ID as TENANT, PgPool, Uuid, internal_tables::*};

async fn fixture(pool: &PgPool) -> Source {
    let table = update_schema(
        pool,
        TENANT,
        None,
        None,
        None,
        SchemaEdit::CreateTable {
            name: "Import".into(),
            folder_id: None,
        },
    )
    .await
    .unwrap()
    .unwrap()
    .table;
    let schema = update_schema(
        pool,
        TENANT,
        None,
        Some(table.id),
        Some(table.revision),
        SchemaEdit::AddColumn {
            column: ColumnSpec {
                name: "Code".into(),
                kind: Kind::Text,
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
    Source {
        table: table.id,
        revision: schema.table.revision,
        csv: String::new(),
        delimiter: ",".into(),
        mapping: vec![schema.columns[0].id.to_string()],
    }
}

async fn counts(pool: &PgPool, table: Uuid) -> (i32, i64) {
    sqlx::query_as("SELECT row_count, (SELECT count(*) FROM audit_events WHERE tenant_id=$1 AND action='table.row.create') FROM internal_tables WHERE tenant_id=$1 AND id=$2")
        .bind(TENANT).bind(table).fetch_one(pool).await.unwrap()
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn unique_csv_checks_existing_and_cross_chunk_duplicates(pool: PgPool) {
    let mut source = fixture(&pool).await;
    let id = source.mapping[0].parse().unwrap();
    let schema = update_schema(
        &pool,
        TENANT,
        None,
        Some(source.table),
        Some(source.revision),
        SchemaEdit::SetColumnIndex {
            column_id: id,
            mode: IndexMode::Unique,
        },
    )
    .await
    .unwrap()
    .unwrap();
    source.revision = schema.table.revision;
    source.csv = "Code\nFirst\n".into();
    commit(&pool, TENANT, None, &source).await.unwrap();
    source.csv = format!(
        "Code\n{}KEY1\nfirst\n",
        (1..=100).map(|i| format!("key{i}\n")).collect::<String>()
    );
    let result = preview(&pool, TENANT, &source).await.unwrap();
    assert_eq!(result.errors.len(), 2);
    assert!(result.errors[0].contains("101, Code"));
    assert!(result.errors[1].contains("102, Code"));
    assert!(commit(&pool, TENANT, None, &source).await.is_err());
    assert_eq!(counts(&pool, source.table).await, (1, 1));
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn collection_csv_round_trip_and_atomic_failure(pool: PgPool) {
    use serde_json::json;
    let mut source = fixture(&pool).await;
    source.mapping.clear();
    for kind in [Kind::Tags, Kind::MultiSelect] {
        let schema=update_schema(&pool,TENANT,None,Some(source.table),Some(source.revision),SchemaEdit::AddColumn{column:ColumnSpec{
            name:format!("{kind:?}"),kind,length:None,target_table:None,label_column:None,
            settings:(kind==Kind::MultiSelect).then(||serde_json::from_value(json!({"type":"multi_select","options":[{"key":"a","label":"A"},{"key":"b","label":"B","archived":true}]})).unwrap()),
        },index_mode:None}).await.unwrap().unwrap();
        source
            .mapping
            .push(schema.columns.last().unwrap().id.to_string());
        source.revision = schema.table.revision;
    }
    let field = |v: serde_json::Value| format!("\"{}\"", v.to_string().replace('"', "\"\""));
    let valid = format!(
        "Tags,Colors\n{},{}\n[],\n,[]\n",
        field(json!([" a,b ", "{}", "a\"b"])),
        field(json!(["a"]))
    );
    for (a, b) in [
        (json!(["x", " x"]), json!([])),
        (json!([]), json!(["b"])),
        (json!([1]), json!([])),
    ] {
        source.csv = format!("{valid}{},{}\n", field(a), field(b));
        assert!(
            !preview(&pool, TENANT, &source)
                .await
                .unwrap()
                .errors
                .is_empty()
        );
        assert!(commit(&pool, TENANT, None, &source).await.is_err());
        assert_eq!(counts(&pool, source.table).await, (0, 0));
    }
    source.csv = valid;
    commit(&pool, TENANT, None, &source).await.unwrap();
    let rows = list(
        &pool,
        TENANT,
        source.table,
        &RowQuery::default(),
        PAGE_BYTES,
        false,
    )
    .await
    .unwrap()
    .rows;
    let tags = source.mapping[0].parse::<Uuid>().unwrap();
    let colors = source.mapping[1].parse::<Uuid>().unwrap();
    assert_eq!(rows[0].data.values[&tags], json!(["a,b", "{}", "a\"b"]));
    assert_eq!(rows[0].data.values[&colors], json!(["a"]));
    assert_eq!(rows[1].data.values[&tags], json!([]));
    assert!(!rows[1].data.values.contains_key(&colors));
    assert!(!rows[2].data.values.contains_key(&tags));
    assert_eq!(rows[2].data.values[&colors], json!([]));
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn csv_contacts_preserve_spelling_and_reject_invalid_records(pool: PgPool) {
    let mut source = fixture(&pool).await;
    source.mapping.clear();
    let fields = [
        (Kind::Url, "https://Example.org/A%20B?q=1#fragment"),
        (Kind::Email, "User+tag@Example.org"),
        (Kind::Phone, "+49 (030) 01"),
        (Kind::ExternalId, "00001"),
        (Kind::Uuid, "01603e0b-9b6a-4b6a-a3ad-e01b551cecd8"),
        (Kind::IpAddress, "2001:db8::1"),
        (Kind::Decimal, "123456789012345.6789"),
        (Kind::Percentage, "-12.500000"),
        (Kind::Duration, "90061005"),
    ];
    for (kind, _) in fields {
        let schema = update_schema(
            &pool,
            TENANT,
            None,
            Some(source.table),
            Some(source.revision),
            SchemaEdit::AddColumn {
                column: ColumnSpec {
                    name: format!("{kind:?}"),
                    kind,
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
        source
            .mapping
            .push(schema.columns.last().unwrap().id.to_string());
        source.revision = schema.table.revision;
    }
    source.csv = format!(
        "Address,Email,Phone,Code,Uuid,Ip,Decimal,Rate,Duration\n{}\n",
        fields.map(|(_, v)| v).join(",")
    );
    let valid = source.csv.clone();
    source.csv.push_str("https://secret@host,,,,,,,,\n");
    let error = commit(&pool, TENANT, None, &source)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("Record 2") && !error.contains("secret"));
    assert_eq!(counts(&pool, source.table).await, (0, 0));
    source.csv = format!("{valid},,,,,,,,0.1\n");
    assert!(commit(&pool, TENANT, None, &source).await.is_err());
    assert_eq!(counts(&pool, source.table).await, (0, 0));
    source.csv = valid;
    commit(&pool, TENANT, None, &source).await.unwrap();
    let rows = list(
        &pool,
        TENANT,
        source.table,
        &RowQuery::default(),
        PAGE_BYTES,
        false,
    )
    .await
    .unwrap()
    .rows;
    for (id, (_, expected)) in source.mapping.iter().zip(fields) {
        assert_eq!(rows[0].data.values[&id.parse::<Uuid>().unwrap()], expected);
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn import_rollback_and_boundaries(pool: PgPool) {
    let mut source = fixture(&pool).await;
    source.csv = "Code\n".to_string() + &"x\n".repeat(250);
    // Fail on the last row, after two complete batches and their audits.
    sqlx::raw_sql("CREATE SEQUENCE import_attempt;
        CREATE FUNCTION fail_final() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN IF NEW.action='table.row.create' AND nextval('import_attempt')=250 THEN
        RAISE EXCEPTION 'final row'; END IF; RETURN NEW; END $$;
        CREATE TRIGGER import_failure BEFORE INSERT ON audit_events FOR EACH ROW EXECUTE FUNCTION fail_final();")
        .execute(&pool).await.unwrap();
    assert!(commit(&pool, TENANT, None, &source).await.is_err());
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT last_value FROM import_attempt")
            .fetch_one(&pool)
            .await
            .unwrap(),
        250
    );
    assert_eq!(counts(&pool, source.table).await, (0, 0));
    assert!(
        list(
            &pool,
            TENANT,
            source.table,
            &RowQuery::default(),
            PAGE_BYTES,
            false
        )
        .await
        .unwrap()
        .rows
        .is_empty()
    );
    sqlx::query("DROP TRIGGER import_failure ON audit_events")
        .execute(&pool)
        .await
        .unwrap();
    for size in [101, 250] {
        let before = counts(&pool, source.table).await;
        source.csv =
            "Code\n".to_string() + &(0..size).map(|i| format!("{i:04}\n")).collect::<String>();
        assert_eq!(commit(&pool, TENANT, None, &source).await.unwrap(), size);
        assert_eq!(
            counts(&pool, source.table).await,
            (before.0 + size as i32, before.1 + i64::from(size))
        );
    }
    source.csv = "Code\n".to_string() + &"x\n".repeat(10_001);
    assert!(preview(&pool, TENANT, &source).await.is_err());
    source.csv = "Code\n".to_string() + &"x".repeat(10 * 1024 * 1024 - 5);
    assert!(
        !preview(&pool, TENANT, &source)
            .await
            .unwrap()
            .errors
            .is_empty()
    );
    source.csv.push('x');
    assert!(preview(&pool, TENANT, &source).await.is_err());
}

// Separate tests so `/usr/bin/time -l` can measure each fixture in isolation.
async fn measure_import(pool: PgPool, size: u32) {
    let mut source = fixture(&pool).await;
    let mut csv = String::from("Code\n");
    for index in 0..size {
        csv.push_str(&format!("{index:04}"));
        csv.push_str(&"x".repeat(1043));
        csv.push('\n');
    }
    source.csv = csv;
    let start = std::time::Instant::now();
    assert_eq!(commit(&pool, TENANT, None, &source).await.unwrap(), size);
    eprintln!(
        "{size} records ({} bytes) validated and committed in {:?}",
        source.csv.len(),
        start.elapsed()
    );
    assert_eq!(
        counts(&pool, source.table).await,
        (size as i32, i64::from(size))
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn import_baseline(pool: PgPool) {
    measure_import(pool, 100).await;
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn import_maximum(pool: PgPool) {
    measure_import(pool, 10_000).await;
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn import_validation(pool: PgPool) {
    let mut source = fixture(&pool).await;
    for bad in [
        "",
        "a\n",
        "a,a\n1,2",
        "a\n\"open",
        "a\nbad\"",
        "a\n\"x\"y",
        "a\nx,y",
    ] {
        source.csv = bad.into();
        assert!(preview(&pool, TENANT, &source).await.is_err(), "{bad}");
    }
    source.csv = "\u{feff}Code;extra\r\n\"0012;\"\"a\"\"\nsecond line\";x\r\n\r\n".into();
    source.delimiter = ";".into();
    let id = source.mapping.remove(0);
    let discovered = preview(&pool, TENANT, &source).await.unwrap();
    assert_eq!(discovered.suggestions, [id.clone(), String::new()]);
    assert!(commit(&pool, TENANT, None, &source).await.is_err());
    source.mapping = vec![id.clone(), id.clone()];
    assert!(preview(&pool, TENANT, &source).await.is_err());
    source.mapping[1] = "ignore".into();
    let checked = preview(&pool, TENANT, &source).await.unwrap();
    assert_eq!(checked.count, 1);
    assert_eq!(checked.samples[0][0], r#""0012;\"a\"\nsecond line""#);
    assert_eq!(counts(&pool, source.table).await, (0, 0));
    assert!(commit(&pool, Uuid::new_v4(), None, &source).await.is_err());
    assert_eq!(commit(&pool, TENANT, None, &source).await.unwrap(), 1);
    let page = list(
        &pool,
        TENANT,
        source.table,
        &RowQuery::default(),
        PAGE_BYTES,
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        page.rows[0].data.values.0[&id.parse().unwrap()],
        "0012;\"a\"\nsecond line"
    );
    source.revision -= 1;
    assert!(matches!(
        commit(&pool, TENANT, None, &source).await,
        Err(Error::Conflict(_))
    ));
    source.revision += 1;
    sqlx::query("UPDATE internal_tables SET row_count=100000 WHERE tenant_id=$1 AND id=$2")
        .bind(TENANT)
        .bind(source.table)
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        commit(&pool, TENANT, None, &source).await,
        Err(Error::Limit(_))
    ));
    assert_eq!(counts(&pool, source.table).await, (100_000, 1));
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn import_competing_writer_and_order(pool: PgPool) {
    let mut source = fixture(&pool).await;
    source.csv = "Code\n".to_string() + &(0..250).map(|i| format!("{i}\n")).collect::<String>();
    let mut competing = pool.begin().await.unwrap();
    row_schema(&mut competing, TENANT, source.table, true)
        .await
        .unwrap();
    assert!(commit(&pool, TENANT, None, &source).await.is_err());
    competing.rollback().await.unwrap();
    assert_eq!(counts(&pool, source.table).await, (0, 0));
    // Cancel a request after one batch has been sent to Postgres. Acquiring
    // the same lock again below waits for rollback before checking the count.
    let mut transaction = pool.begin().await.unwrap();
    let mut locked = row_schema(&mut transaction, TENANT, source.table, true)
        .await
        .unwrap();
    append_batch(
        &mut transaction,
        TENANT,
        None,
        &mut locked,
        vec![CellPatch::default(); 100],
    )
    .await
    .unwrap();
    drop(transaction);
    let mut verify = pool.begin().await.unwrap();
    row_schema(&mut verify, TENANT, source.table, true)
        .await
        .unwrap();
    verify.rollback().await.unwrap();
    assert_eq!(counts(&pool, source.table).await, (0, 0));
    commit(&pool, TENANT, None, &source).await.unwrap();
    let mut query = RowQuery {
        limit: Some(100),
        ..Default::default()
    };
    let id: Uuid = source.mapping[0].parse().unwrap();
    let mut expected = 0;
    loop {
        let page = list(&pool, TENANT, source.table, &query, PAGE_BYTES, false)
            .await
            .unwrap();
        for row in page.rows {
            assert_eq!(row.data.values.0[&id], expected.to_string());
            expected += 1;
        }
        if !page.has_more {
            break;
        }
        query.cursor = page.next_cursor;
    }
    assert_eq!(expected, 250);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn import_validates_links_and_limits_diagnostics(pool: PgPool) {
    let mut source = fixture(&pool).await;
    let target = update_schema(
        &pool,
        TENANT,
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
    let schema = update_schema(
        &pool,
        TENANT,
        None,
        Some(source.table),
        Some(source.revision),
        SchemaEdit::AddColumn {
            column: ColumnSpec {
                name: "Customer".into(),
                kind: Kind::Link,
                target_table: Some(target.table.id),
                length: None,
                label_column: None,
                settings: None,
            },
            index_mode: None,
        },
    )
    .await
    .unwrap()
    .unwrap();
    source.revision = schema.table.revision;
    source.mapping = vec![
        schema
            .columns
            .iter()
            .find(|c| c.kind == Kind::Link)
            .unwrap()
            .id
            .to_string(),
    ];
    let row = wormation_app::internal_tables::edit(
        &pool,
        TENANT,
        None,
        target.table.id,
        RowEdit::Create {
            cells: CellPatch::default(),
        },
    )
    .await
    .unwrap();
    source.csv = format!(
        "Customer\n{}{}",
        format!("{}\n", row.data.id).repeat(100),
        format!("{}\n", Uuid::new_v4()).repeat(21)
    );
    let checked = preview(&pool, TENANT, &source).await.unwrap();
    assert_eq!(checked.errors.len(), 20);
    assert!(checked.errors[0].contains("Record 101"));
    assert!(checked.truncated);
    assert!(commit(&pool, TENANT, None, &source).await.is_err());
    assert_eq!(counts(&pool, source.table).await, (0, 1));
    source.csv = format!("Customer\n{}\n", row.data.id);
    assert_eq!(commit(&pool, TENANT, None, &source).await.unwrap(), 1);
}
