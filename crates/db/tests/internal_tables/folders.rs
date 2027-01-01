use super::*;

async fn folder(pool: &PgPool, name: &str, parent: Option<Uuid>) -> Folder {
    save_folder(pool, TENANT, None, None, parent, Some(name))
        .await
        .unwrap()
}

async fn create_in(pool: &PgPool, name: &str, parent: Uuid) -> Result<Option<Schema>> {
    update_schema(
        pool,
        TENANT,
        None,
        None,
        None,
        SchemaEdit::CreateTable {
            name: name.into(),
            folder_id: Some(parent),
        },
    )
    .await
}

#[sqlx::test(migrations = false)]
#[ignore = "needs Postgres (just test-db)"]
async fn fresh_db_table_folders_migrate_existing_catalogs_and_provision_new_tenants(pool: PgPool) {
    wormation_db::MIGRATOR
        .run_to(20261213004000, &pool)
        .await
        .unwrap();
    let existing: Uuid = sqlx::query_scalar(
        "INSERT INTO internal_tables (tenant_id, name) VALUES ($1, 'Existing') RETURNING id",
    )
    .bind(TENANT)
    .fetch_one(&pool)
    .await
    .unwrap();
    wormation_db::MIGRATOR.run(&pool).await.unwrap();
    let initial = directory(&pool, TENANT, "").await.unwrap();
    assert!(initial.folders.is_empty());
    assert_eq!(initial.tables[0].id, existing);
    assert_eq!(initial.tables[0].folder_id, None);
    let parent = folder(&pool, " Existing tenant ", None).await;
    assert_eq!(parent.path, ["Existing tenant"]);
    assert_eq!(
        move_table(&pool, TENANT, None, existing, Some(parent.id))
            .await
            .unwrap()
            .revision,
        1
    );
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO tenants (slug, name) VALUES ('table-folder-other', 'Other') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let foreign = save_folder(&pool, other, None, None, None, Some("Foreign"))
        .await
        .unwrap();
    assert!(matches!(
        move_table(&pool, TENANT, None, existing, Some(foreign.id)).await,
        Err(Error::Missing("folder"))
    ));
    assert!(matches!(
        move_table(&pool, other, None, existing, Some(foreign.id)).await,
        Err(Error::Missing("table"))
    ));
    assert!(matches!(
        delete_folder(&pool, TENANT, None, foreign.id).await,
        Err(Error::Missing("folder"))
    ));
    assert_eq!(
        directory(&pool, other, "").await.unwrap().folders[0].id,
        foreign.id
    );
    for tenant in [TENANT, other] {
        let mut destinations = vec![None];
        for region in ["Europe", "Americas"] {
            let parent = save_folder(&pool, tenant, None, None, None, Some(region))
                .await
                .unwrap();
            let sales = save_folder(&pool, tenant, None, None, Some(parent.id), Some("Sales"))
                .await
                .unwrap();
            destinations.push(Some(sales.id));
        }
        for folder_id in destinations {
            let insert = |name: &str| {
                update_schema(
                    &pool,
                    tenant,
                    None,
                    None,
                    None,
                    SchemaEdit::CreateTable {
                        name: name.into(),
                        folder_id,
                    },
                )
            };
            let (a, b) = tokio::join!(insert("Orders"), insert(" Orders "));
            assert_ne!(a.is_ok(), b.is_ok());
            assert!(matches!(a.and(b), Err(Error::TableNameConflict(_))));
            let location = if folder_id.is_some() {
                "this folder"
            } else {
                "Unfiled"
            };
            assert!(
                matches!(insert(" orders ").await, Err(Error::TableNameConflict(text)) if text.contains(location))
            );
        }
        assert_eq!(tables(&pool, tenant, "orders").await.unwrap().len(), 3);
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn colliding_edits_and_moves_keep_the_original_revision_and_data(pool: PgPool) {
    let sales = folder(&pool, "Sales", None).await.id;
    let free = folder(&pool, "Free", None).await.id;
    let filed = create_in(&pool, "Orders", sales).await.unwrap().unwrap();
    let other = create_in(&pool, "Other", sales).await.unwrap().unwrap();
    let root = create(&pool, "Orders").await;
    let id = root.table.id;
    let root = add(&pool, &root, "Note", Kind::Text, None, None).await;
    let key = root.columns[0].id;
    write(&pool, id, &[create_row([(key, json!("kept"))])])
        .await
        .unwrap();
    for edit in [
        SchemaEdit::RenameTable {
            name: " orders ".into(),
        },
        SchemaEdit::UpdateTable {
            name: "Orders".into(),
            icon: Some(IconEdit::Clear),
        },
    ] {
        assert!(matches!(
            alter(&pool, &other, edit).await,
            Err(Error::TableNameConflict(_))
        ));
    }
    assert!(matches!(
        move_table(&pool, TENANT, None, id, Some(sales)).await,
        Err(Error::TableNameConflict(_))
    ));
    assert!(
        matches!(move_table(&pool, TENANT, None, filed.table.id, None).await, Err(Error::TableNameConflict(message)) if message.contains("Unfiled"))
    );
    let unchanged = schema(&pool, TENANT, id).await.unwrap().table;
    assert_eq!(
        (unchanged.revision, unchanged.folder_id),
        (root.table.revision, None)
    );
    assert_eq!(
        page(&pool, id, &RowQuery::default(), PAGE_BYTES)
            .await
            .unwrap()
            .rows[0]
            .values[&key],
        "kept"
    );
    move_table(&pool, TENANT, None, id, Some(free))
        .await
        .unwrap();
    create(&pool, "Orders").await;
    alter(
        &pool,
        &other,
        SchemaEdit::RenameTable {
            name: "Other".into(),
        },
    )
    .await
    .unwrap();
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn table_folder_moves_preserve_schema_and_reject_duplicate_siblings(pool: PgPool) {
    let root = folder(&pool, "Sales", None).await;
    let other = folder(&pool, "sales", None).await;
    let child = folder(&pool, "Customers", Some(root.id)).await;
    assert_eq!(child.path, ["Sales", "Customers"]);
    for (name, parent) in [(" Sales ", None), ("Customers", Some(root.id))] {
        assert!(matches!(
            save_folder(&pool, TENANT, None, None, parent, Some(name)).await,
            Err(Error::Conflict(_))
        ));
    }
    assert!(matches!(
        delete_folder(&pool, TENANT, None, root.id).await,
        Err(Error::Conflict(_))
    ));
    let table = create_in(&pool, "Accounts", child.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(table.table.folder_id, Some(child.id));
    assert!(matches!(
        delete_folder(&pool, TENANT, None, child.id).await,
        Err(Error::Conflict(_))
    ));
    let column = add(&pool, &table, "Name", Kind::Varchar, None, None).await;
    let id = table.table.id;
    let key = column.columns[0].id;
    write(&pool, id, &[create_row([(key, json!("Example"))])])
        .await
        .unwrap();
    save_folder(
        &pool,
        TENANT,
        None,
        Some(child.id),
        Some(root.id),
        Some("Renamed"),
    )
    .await
    .unwrap();
    let reparented = save_folder(&pool, TENANT, None, Some(child.id), Some(other.id), None)
        .await
        .unwrap();
    assert_eq!(reparented.path, ["sales", "Renamed"]);
    assert!(reparented.has_contents);
    let moved = move_table(&pool, TENANT, None, id, None).await.unwrap();
    assert_eq!(
        (moved.id, moved.folder_id, moved.revision),
        (id, None, column.table.revision)
    );
    assert_eq!(
        page(&pool, id, &RowQuery::default(), PAGE_BYTES)
            .await
            .unwrap()
            .rows[0]
            .values
            .0
            .get(&key),
        Some(&json!("Example"))
    );
    move_table(&pool, TENANT, None, id, None).await.unwrap();
    let move_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_events WHERE tenant_id = $1 AND target_id = $2 AND action = 'table.move'",
    ).bind(TENANT).bind(id).fetch_one(&pool).await.unwrap();
    assert_eq!(move_count, 1);
    delete_folder(&pool, TENANT, None, child.id).await.unwrap();
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn table_folder_catalog_lock_serializes_cycles_and_parent_deletion(pool: PgPool) {
    let a = folder(&pool, "A", None).await.id;
    let b = folder(&pool, "B", None).await.id;
    let (a_move, b_move) = tokio::join!(
        save_folder(&pool, TENANT, None, Some(a), Some(b), None),
        save_folder(&pool, TENANT, None, Some(b), Some(a), None),
    );
    assert_ne!(a_move.is_ok(), b_move.is_ok());
    assert!(matches!(a_move.and(b_move), Err(Error::Invalid(_))));
    assert_eq!(directory(&pool, TENANT, "").await.unwrap().folders.len(), 2);

    fn check_race(deleted: Result<()>, assigned: Result<impl Sized>) {
        match deleted {
            Ok(()) => assert!(matches!(assigned, Err(Error::Missing("folder")))),
            Err(Error::Conflict(_)) => assert!(assigned.is_ok()),
            other => panic!("unexpected deletion result: {other:?}"),
        }
    }
    let parent = folder(&pool, "Creation destination", None).await.id;
    let (deleted, assigned) = tokio::join!(
        delete_folder(&pool, TENANT, None, parent),
        create_in(&pool, "New", parent)
    );
    check_race(deleted, assigned);

    let parent = folder(&pool, "Table destination", None).await.id;
    let table = create(&pool, "Existing").await.table.id;
    let (deleted, assigned) = tokio::join!(
        delete_folder(&pool, TENANT, None, parent),
        move_table(&pool, TENANT, None, table, Some(parent))
    );
    check_race(deleted, assigned);

    let parent = folder(&pool, "Folder destination", None).await.id;
    let child = folder(&pool, "Child", None).await.id;
    let (deleted, assigned) = tokio::join!(
        delete_folder(&pool, TENANT, None, parent),
        save_folder(&pool, TENANT, None, Some(child), Some(parent), None)
    );
    check_race(deleted, assigned);
}
