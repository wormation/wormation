use super::*;

fn choice(key: &str, label: &str) -> SelectOption {
    SelectOption {
        key: key.into(),
        label: label.into(),
        color: None,
        archived: false,
    }
}

fn rating(max: i32) -> FieldSettings {
    FieldSettings::Rating {
        max,
        glyph: RatingGlyph::Heart,
        color: Some("6633cc".into()),
    }
}

fn patch(row: &Row, values: impl IntoIterator<Item = (Uuid, Value)>, clear: Vec<Uuid>) -> RowEdit {
    RowEdit::Update {
        id: row.id,
        revision: Some(row.revision),
        cells: CellPatch {
            values: values.into_iter().collect(),
            clear: clear.into_iter().collect(),
        },
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn configured_fields_keep_values_filters_and_concurrent_settings_consistent(pool: PgPool) {
    let create = async |icon: &str| {
        update_schema(
            &pool,
            TENANT,
            None,
            None,
            None,
            SchemaEdit::CreateTableWithIcon {
                name: "Feedback".into(),
                icon: Some(icon.into()),
                folder_id: None,
            },
        )
        .await
    };
    assert!(matches!(
        create("not-a-node-icon").await,
        Err(Error::Invalid(_))
    ));
    let table = create("clipboard-check").await.unwrap().unwrap();
    assert_eq!(
        tables(&pool, TENANT, "").await.unwrap()[0].icon.as_deref(),
        Some("clipboard-check")
    );
    let id = table.table.id;
    let stale_revision = table.table.revision;
    let mut table = alter(
        &pool,
        &table,
        SchemaEdit::UpdateTable {
            name: "Feedback records".into(),
            icon: None,
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(table.table.icon.as_deref(), Some("clipboard-check"));
    assert!(matches!(
        update_schema(
            &pool,
            TENANT,
            None,
            Some(id),
            Some(stale_revision),
            SchemaEdit::UpdateTable {
                name: "Old".into(),
                icon: Some(IconEdit::Clear)
            }
        )
        .await,
        Err(Error::Conflict(_))
    ));
    table = alter(
        &pool,
        &table,
        SchemaEdit::UpdateTable {
            name: "Feedback records".into(),
            icon: Some(IconEdit::Clear),
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert!(table.table.icon.is_none());

    let original_options = vec![
        choice("needs_review", " Needs review "),
        choice("ready", "Ready"),
    ];
    let palette = FieldSettings::Color {
        swatches: vec![ColorSwatch {
            color: "aabbcc".into(),
            name: Some(" Accent ".into()),
        }],
    };
    for (name, kind, settings) in [
        ("Score", Kind::Rating, rating(5)),
        ("Accent", Kind::Color, palette),
        (
            "Reviewed",
            Kind::Boolean,
            FieldSettings::Checkbox {
                glyph: CheckboxGlyph::Dot,
                color: None,
            },
        ),
        (
            "Status",
            Kind::SingleSelect,
            FieldSettings::SingleSelect {
                options: original_options.clone(),
            },
        ),
    ] {
        table = alter(
            &pool,
            &table,
            SchemaEdit::AddColumn {
                column: ColumnSpec {
                    name: name.into(),
                    kind,
                    settings: Some(settings),
                    length: None,
                    target_table: None,
                    label_column: None,
                },
                index_mode: None,
            },
        )
        .await
        .unwrap()
        .unwrap();
    }
    let [score, color, reviewed, status] = <[Uuid; 4]>::try_from(
        table
            .columns
            .iter()
            .map(|column| column.id)
            .collect::<Vec<_>>(),
    )
    .unwrap();
    let initial = write(
        &pool,
        id,
        &[
            create_row([
                (score, json!(5)),
                (color, json!("aabbcc")),
                (reviewed, json!(false)),
                (status, json!("needs_review")),
            ]),
            create_row([]),
        ],
    )
    .await
    .unwrap();
    assert_eq!(initial[0].values.0[&color], "#AABBCC");
    assert_eq!(initial[0].values.0[&reviewed], false);
    assert!(!initial[1].values.0.contains_key(&reviewed));
    for (column, bad) in [
        (score, json!(0)),
        (score, json!(2.5)),
        (score, json!(6)),
        (color, json!("#abc")),
        (color, json!("ABCDEF80")),
        (status, json!("typo")),
    ] {
        let edits = [create_row([(column, bad)])];
        assert!(matches!(
            write(&pool, id, &edits).await,
            Err(Error::Invalid(_))
        ));
    }
    let invalid_batch = [
        create_row([(score, json!(3))]),
        create_row([(status, json!("unknown"))]),
    ];
    assert!(matches!(
        write(&pool, id, &invalid_batch).await,
        Err(Error::Invalid(_))
    ));
    assert_eq!(
        page(&pool, id, &RowQuery::default(), PAGE_BYTES)
            .await
            .unwrap()
            .rows
            .len(),
        2
    );
    let filter: Filters = serde_json::from_value(json!({"combinator":"and","children":[
        {"column":status,"operator":"equal","value":"needs_review"},
        {"column":score,"operator":"range","value":2,"upper":10},
        {"column":color,"operator":"equal","value":"#aabbcc"},
        {"column":reviewed,"operator":"is_false"}
    ]}))
    .unwrap();
    let view = edit_view(
        &pool,
        TENANT,
        None,
        id,
        ViewEdit::Create {
            name: "Needs review".into(),
            filters: filter,
            sort: Vec::new(),
        },
    )
    .await
    .unwrap()
    .unwrap();
    let lower = || SchemaEdit::UpdateColumn {
        column_id: score,
        name: "Score".into(),
        settings: Some(rating(4)),
        index_mode: None,
    };
    assert!(
        matches!(alter(&pool, &table, lower()).await, Err(Error::Conflict(message)) if message.contains("above 4"))
    );
    let first = write(
        &pool,
        id,
        &[patch(&initial[0], [(score, json!(3))], vec![])],
    )
    .await
    .unwrap()
    .remove(0);
    let racing_rating = [patch(&initial[1], [(score, json!(5))], vec![])];
    let (schema_result, write_result) = tokio::join!(
        alter(&pool, &table, lower()),
        write(&pool, id, &racing_rating)
    );
    assert_ne!(schema_result.is_ok(), write_result.is_ok());
    if let Some(schema) = schema_result.ok().flatten() {
        table = schema;
    } else {
        let raced_row = &write_result.unwrap()[0];
        write(&pool, id, &[patch(raced_row, [], vec![score])])
            .await
            .unwrap();
        table = alter(&pool, &table, lower()).await.unwrap().unwrap();
    }
    let mut options = original_options;
    options.reverse();
    options[1].label = "Review requested".into();
    options[1].color = Some("#4455aa".into());
    options[1].archived = true;
    let rename_options = |options| SchemaEdit::UpdateColumn {
        column_id: status,
        name: "Status".into(),
        settings: Some(FieldSettings::SingleSelect { options }),
        index_mode: None,
    };
    let mut moved = options.clone();
    moved[1].key = "different_key".into();
    assert!(matches!(
        alter(&pool, &table, rename_options(moved)).await,
        Err(Error::Conflict(_))
    ));
    let racing_option = [create_row([(status, json!("needs_review"))])];
    let (archived, assigned) = tokio::join!(
        alter(&pool, &table, rename_options(options.clone())),
        write(&pool, id, &racing_option)
    );
    table = archived.unwrap().unwrap();
    if let Err(failure) = assigned {
        assert!(failure.to_string().contains("archived"));
    }
    assert!(
        matches!(write(&pool, id, &[create_row([(status,json!("needs_review"))])]).await,
        Err(Error::Invalid(message)) if message.contains("archived"))
    );
    let same = page(
        &pool,
        id,
        &RowQuery {
            filters: view.filters.0,
            ..Default::default()
        },
        PAGE_BYTES,
    )
    .await
    .unwrap();
    assert_eq!(
        same.rows.iter().map(|row| row.id).collect::<Vec<_>>(),
        [first.id]
    );
    table = alter(
        &pool,
        &table,
        SchemaEdit::UpdateColumn {
            column_id: color,
            name: "Accent".into(),
            settings: None,
            index_mode: None,
        },
    )
    .await
    .unwrap()
    .unwrap();
    let changed = write(&pool, id, &[patch(&first, [], vec![reviewed])])
        .await
        .unwrap()
        .remove(0);
    assert_eq!(changed.values.0[&status], "needs_review");
    assert_eq!(changed.values.0[&color], "#AABBCC");
    assert!(!changed.values.0.contains_key(&reviewed));
    let invalid_filter: RowQuery = serde_json::from_value(json!({"filters":[{
        "column":status,"operator":"equal","value":"invented"
    }]}))
    .unwrap();
    assert!(matches!(
        page(&pool, id, &invalid_filter, PAGE_BYTES).await,
        Err(Error::Invalid(_))
    ));
    options[1].archived = false;
    alter(&pool, &table, rename_options(options)).await.unwrap();
    assert!(
        write(&pool, id, &[create_row([(status, json!("needs_review"))])])
            .await
            .is_ok()
    );
}
