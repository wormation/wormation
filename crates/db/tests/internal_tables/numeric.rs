use super::*;

fn decimal(precision: i32, scale: i32) -> SchemaEdit {
    SchemaEdit::AddColumn {
        column: ColumnSpec {
            name: format!("Decimal {precision} {scale}"),
            kind: Kind::Decimal,
            length: None,
            target_table: None,
            label_column: None,
            settings: Some(FieldSettings::Decimal { precision, scale }),
        },
        index_mode: None,
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn numeric_settings_roundtrip_and_comparisons(pool: PgPool) {
    let mut s = create(&pool, "Rates").await;
    for (p, scale) in [(0, 0), (39, 0), (1, 2), (4, -1)] {
        assert!(alter(&pool, &s, decimal(p, scale)).await.is_err());
    }
    for (p, scale) in [(38, 2), (3, 3), (1, 0)] {
        s = alter(&pool, &s, decimal(p, scale)).await.unwrap().unwrap();
    }
    for (name, kind) in [
        ("Rate", Kind::Percentage),
        ("Elapsed", Kind::Duration),
        ("Default", Kind::Decimal),
    ] {
        s = add(&pool, &s, name, kind, None, None).await;
    }
    assert!(matches!(
        s.columns[5].settings,
        Some(FieldSettings::Decimal {
            precision: 19,
            scale: 4
        })
    ));
    let id = s.columns[0].id;
    let rename = |settings| SchemaEdit::UpdateColumn {
        column_id: id,
        name: "Quantity".into(),
        settings,
        index_mode: None,
    };
    assert!(
        alter(
            &pool,
            &s,
            rename(Some(FieldSettings::Decimal {
                precision: 38,
                scale: 3
            }))
        )
        .await
        .is_err()
    );
    s = alter(&pool, &s, rename(None)).await.unwrap().unwrap();
    assert!(matches!(
        s.columns[0].settings,
        Some(FieldSettings::Decimal {
            precision: 38,
            scale: 2
        })
    ));
    for (i, bad) in [
        (0, "1.000"),
        (0, "1e2"),
        (0, "+1"),
        (0, "NaN"),
        (1, "1"),
        (2, "10"),
        (3, "12%"),
        (3, "1.0000000"),
        (4, "-1"),
        (4, "1.0"),
        (4, "9223372036854775808"),
    ] {
        assert!(validate_cell(&s.columns[i], &json!(bad)).is_err(), "{bad}");
        assert!(validate_cell(&s.columns[i], &json!(1)).is_err());
    }
    let table = s.table.id;
    let fields = [
        "123456789012345678901234567890123456.78",
        "0.012",
        "9",
        "131.25",
        "9223372036854775807",
        "-0.00",
    ];
    let row = write(
        &pool,
        table,
        &[create_row(
            s.columns
                .iter()
                .zip(fields)
                .map(|(col, v)| (col.id, json!(v))),
        )],
    )
    .await
    .unwrap();
    for (col, value) in
        s.columns
            .iter()
            .zip([fields[0], "0.012", "9", "131.250000", fields[4], "0.0000"])
    {
        assert_eq!(row[0].values[&col.id], value);
    }
    for i in [0, 3, 4] {
        let col = s.columns[i].id;
        let changes = ["0", "2", "10", "11"].map(|v| create_row([(col, json!(v))]));
        let rows = write(&pool, table, &changes).await.unwrap();
        let query: RowQuery = serde_json::from_value(
            json!({"filters":[{"column":col,"operator":"range","value":"2","upper":"10"}]}),
        )
        .unwrap();
        let mode = |mode| SchemaEdit::SetColumnIndex {
            column_id: col,
            mode,
        };
        for index in [IndexMode::Standard, IndexMode::Unique] {
            s = alter(&pool, &s, mode(index)).await.unwrap().unwrap();
            let result = page(&pool, table, &query, PAGE_BYTES).await.unwrap();
            assert_eq!(
                result.rows.iter().map(|r| r.id).collect::<Vec<_>>(),
                [rows[1].id, rows[2].id]
            );
        }
        let same = json!(if i == 4 { "002" } else { "2.00" });
        let upsert = RowEdit::Upsert {
            keys: vec![col],
            cells: CellPatch {
                values: [(col, same.clone())].into(),
                ..Default::default()
            },
        };
        assert_eq!(
            write(&pool, table, &[upsert]).await.unwrap()[0].id,
            rows[1].id
        );
        assert!(matches!(
            write(&pool, table, &[create_row([(col, same.clone())])]).await,
            Err(Error::Duplicate(_))
        ));
        s = alter(&pool, &s, mode(IndexMode::Standard))
            .await
            .unwrap()
            .unwrap();
        write(&pool, table, &[create_row([(col, same)])])
            .await
            .unwrap();
        assert!(matches!(
            alter(&pool, &s, mode(IndexMode::Unique)).await,
            Err(Error::Duplicate(_))
        ));
    }
}
