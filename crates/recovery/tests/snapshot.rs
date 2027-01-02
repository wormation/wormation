use sqlx::PgPool;
use uuid::Uuid;
use wormation_db::{
    DEFAULT_TENANT_ID as TENANT,
    internal_tables::{SchemaEdit, update_schema},
    recovery,
};
use wormation_recovery::{snapshot, verify};
use zeroize::Zeroizing;

#[sqlx::test(migrations = false)]
#[ignore = "needs Postgres (just test-db)"]
async fn fresh_db_restores_implicit_default_and_legacy_environments_as_protected(pool: PgPool) {
    wormation_db::MIGRATOR
        .run_to(20270101090000, &pool)
        .await
        .unwrap();
    let owner: Uuid = sqlx::query_scalar(
        "INSERT INTO users(tenant_id,email,password_hash,super_admin)
         VALUES($1,'owner@example.test','unused',true) RETURNING id",
    )
    .bind(TENANT)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO environments(tenant_id,name) VALUES ($1,'qa')")
        .bind(TENANT)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO kv_entries(tenant_id,manual,key,value,bytes,writer,expires_at) VALUES
        ($1,true,'both','1',1,'user',NULL), ($1,false,'both','2',1,'user',NULL),
        ($1,true,'only','3',1,'user',NULL), ($1,false,'only','4',1,'user',now())",
    )
    .bind(TENANT)
    .execute(&pool)
    .await
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    // This fixture captures an old schema using today's archive writer. The
    // new category must emit no rows, as it did not exist in v0.85.0.
    sqlx::query("CREATE VIEW kv_upgrade_conflicts AS SELECT tenant_id FROM kv_entries WHERE false")
        .execute(&pool)
        .await
        .unwrap();
    let op = recovery::freeze(&pool, TENANT, owner, &[2; 32], false)
        .await
        .unwrap();
    snapshot::backup(
        pool.clone(),
        TENANT,
        op,
        dir.path().to_owned(),
        Zeroizing::new([3; 32]),
    )
    .await
    .unwrap();
    let path = dir.path().join(format!("{op}.wormation-backup"));
    sqlx::query("DROP VIEW kv_upgrade_conflicts")
        .execute(&pool)
        .await
        .unwrap();
    wormation_db::migrate(&pool, wormation_db::MigrationMode::Bootstrap)
        .await
        .unwrap();
    let mut review = wormation_recovery::restore::KvReview::new(chrono::Utc::now());
    let (_, digest, _) = wormation_recovery::restore::inspect_with_review(
        &path,
        &[3; 32],
        path.metadata().unwrap().len(),
        &mut review,
    )
    .unwrap();
    assert_eq!(
        review.decisions(),
        ["both: keep Live, discard Test", "only: promote Test"]
    );
    let mut tx = pool.begin().await.unwrap();
    let destination = || wormation_recovery::restore::Destination {
        owner,
        slug: "legacy",
        name: "Legacy",
        expected: &digest,
    };
    assert!(
        wormation_recovery::restore::apply(&mut tx, &path, &[3; 32], destination())
            .await
            .is_err()
    );
    let restored = wormation_recovery::restore::apply_reviewed(
        &mut tx,
        &path,
        &[3; 32],
        destination(),
        &review.decisions(),
    )
    .await
    .unwrap();
    let values: Vec<String> =
        sqlx::query_scalar("SELECT value::text FROM kv_entries WHERE tenant_id=$1 ORDER BY key")
            .bind(restored)
            .fetch_all(&mut *tx)
            .await
            .unwrap();
    assert_eq!(values, ["2", "3"]);
    let policies: Vec<(String, bool)> =
        sqlx::query_as("SELECT name,protected FROM environments WHERE tenant_id=$1 ORDER BY name")
            .bind(restored)
            .fetch_all(&mut *tx)
            .await
            .unwrap();
    assert_eq!(policies, [("default".into(), true), ("qa".into(), true)]);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn indexed_tables_restore_across_majors(pool: PgPool) {
    use serde_json::json;
    use wormation_db::internal_tables::*;
    let dir = tempfile::tempdir().unwrap();
    let owner:Uuid=sqlx::query_scalar("INSERT INTO users(tenant_id,email,password_hash,super_admin) VALUES($1,'owner@example.test','unused',true) RETURNING id")
        .bind(TENANT).fetch_one(&pool).await.unwrap();
    let (table, text, _) = linked_table(&pool, "Indexed", None).await;
    let mut s = schema(&pool, TENANT, table).await.unwrap();
    let mut cells = CellPatch::default();
    for (kind, value) in [
        (Kind::Url, "https://Example.org/A%20x?q=1#here"),
        (Kind::Email, "User+test@Example.org"),
        (Kind::Phone, "+49 (12) 03"),
        (Kind::Uuid, "01603e0b-9b6a-4b6a-a3ad-e01b551cecd8"),
        (Kind::ExternalId, "0001"),
        (Kind::IpAddress, "2001:db8::1"),
        (Kind::Decimal, "123456789012345678901234567890123456.78"),
        (Kind::Percentage, "-12.500000"),
        (Kind::Duration, "9223372036854775807"),
    ] {
        s = update_schema(
            &pool,
            TENANT,
            None,
            Some(table),
            Some(s.table.revision),
            SchemaEdit::AddColumn {
                column: ColumnSpec {
                    name: format!("{kind:?}"),
                    kind,
                    length: None,
                    target_table: None,
                    label_column: None,
                    settings: (kind == Kind::Decimal).then_some(FieldSettings::Decimal {
                        precision: 38,
                        scale: 2,
                    }),
                },
                index_mode: None,
            },
        )
        .await
        .unwrap()
        .unwrap();
        let column_id = s.columns.last().unwrap().id;
        cells.values.insert(column_id, json!(value));
        if kind == Kind::Phone {
            continue;
        }
        s = update_schema(
            &pool,
            TENANT,
            None,
            Some(table),
            Some(s.table.revision),
            SchemaEdit::SetColumnIndex {
                column_id,
                mode: IndexMode::Unique,
            },
        )
        .await
        .unwrap()
        .unwrap();
    }
    let mut tx = pool.begin().await.unwrap();
    let edits = [RowEdit::Create {
        cells: cells.clone(),
    }];
    let row = edit_rows(&mut tx, TENANT, None, &s, &edits).await.unwrap()[0].id;
    tx.commit().await.unwrap();
    let (catalog, _, _) = linked_table(&pool, "Collections", None).await;
    let mut collections = schema(&pool, TENANT, catalog).await.unwrap();
    let options = |archived| {
        serde_json::from_value(json!({"type":"multi_select","options":[
            {"key":"old","label":"Original","archived":archived},{"key":"active","label":"Active"}
        ]}))
        .unwrap()
    };
    for kind in [Kind::MultiSelect, Kind::Tags] {
        collections = update_schema(
            &pool,
            TENANT,
            None,
            Some(catalog),
            Some(collections.table.revision),
            SchemaEdit::AddColumn {
                column: ColumnSpec {
                    name: format!("{kind:?}"),
                    kind,
                    length: None,
                    target_table: None,
                    label_column: None,
                    settings: (kind == Kind::MultiSelect).then(|| options(false)),
                },
                index_mode: None,
            },
        )
        .await
        .unwrap()
        .unwrap();
        let column_id = collections.columns.last().unwrap().id;
        collections = update_schema(
            &pool,
            TENANT,
            None,
            Some(catalog),
            Some(collections.table.revision),
            SchemaEdit::SetColumnIndex {
                column_id,
                mode: IndexMode::Standard,
            },
        )
        .await
        .unwrap()
        .unwrap();
    }
    let multi = collections.columns[1].id;
    let tags = collections.columns[2].id;
    let changes = (0..5)
        .map(|i| RowEdit::Create {
            cells: CellPatch {
                values: [
                    (multi, json!(["old"])),
                    (
                        tags,
                        if i == 0 {
                            json!([])
                        } else {
                            json!(["a,b", "{x}", "\"q\""])
                        },
                    ),
                ]
                .into(),
                ..Default::default()
            },
        })
        .collect::<Vec<_>>();
    let mut tx = pool.begin().await.unwrap();
    let originals = edit_rows(&mut tx, TENANT, None, &collections, &changes)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    update_schema(
        &pool,
        TENANT,
        None,
        Some(catalog),
        Some(collections.table.revision),
        SchemaEdit::UpdateColumn {
            column_id: multi,
            name: "Categories".into(),
            settings: Some(options(true)),
            index_mode: None,
        },
    )
    .await
    .unwrap();
    let sort: Vec<Sort> =
        serde_json::from_value(json!([{"column": s.columns[1].id, "direction": "descending"}]))
            .unwrap();
    edit_view(
        &pool,
        TENANT,
        None,
        table,
        ViewEdit::Create {
            name: "Sorted".into(),
            filters: Filters::default(),
            sort: sort.clone(),
        },
    )
    .await
    .unwrap();
    let op = recovery::freeze(&pool, TENANT, owner, &[2; 32], false)
        .await
        .unwrap();
    snapshot::backup(
        pool.clone(),
        TENANT,
        op,
        dir.path().to_owned(),
        Zeroizing::new([3; 32]),
    )
    .await
    .unwrap();
    let path = dir.path().join(format!("{op}.wormation-backup"));
    // Optionally target a second isolated PostgreSQL installation.
    let mut cleanup = None;
    let (dest, owner) = if let Ok(url) = std::env::var("WORMATION_TEST_RESTORE_URL") {
        let base = PgPool::connect(&url).await.unwrap();
        let db = format!("restore_{}", Uuid::new_v4().simple());
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {db}")))
            .execute(&base)
            .await
            .unwrap();
        let dest = PgPool::connect_with(base.connect_options().as_ref().clone().database(&db))
            .await
            .unwrap();
        wormation_db::MIGRATOR.run(&dest).await.unwrap();
        let owner=sqlx::query_scalar("INSERT INTO users(tenant_id,email,password_hash,super_admin) VALUES($1,'owner@example.test','unused',true) RETURNING id")
            .bind(TENANT).fetch_one(&dest).await.unwrap();
        cleanup = Some((base, db));
        (dest, owner)
    } else {
        (pool.clone(), owner)
    };
    for variant in [
        "indexed",
        "legacy",
        "duplicates",
        "rounding",
        "invalid-tags",
    ] {
        let copy = dir.path().join(variant);
        let mut archive =
            wormation_recovery::Archive::create(std::fs::File::create(&copy).unwrap(), &[3; 32])
                .unwrap();
        let (manifest, _) = verify(
            std::io::BufReader::new(std::fs::File::open(&path).unwrap()),
            &[3; 32],
            |name, body| {
                let mut item: serde_json::Value = serde_json::from_slice(body).unwrap();
                if name == "internal_table_columns" && variant == "legacy" {
                    item.as_object_mut().unwrap().remove("index_mode");
                }
                if name == "internal_table_views" && variant == "legacy" {
                    item.as_object_mut().unwrap().remove("sort").unwrap();
                }
                if name == format!("it_{}", catalog.simple()) && variant == "invalid-tags" {
                    item[format!("c_{}", tags.simple())] = json!(["x", " x"]);
                }
                if name == format!("it_{}", table.simple()) && variant == "duplicates" {
                    item[format!("c_{}", s.columns[1].id.simple())] =
                        json!("https://example.org/duplicate");
                }
                if name == format!("it_{}", table.simple()) && variant == "rounding" {
                    let decimal = s.columns.iter().find(|c| c.kind == Kind::Decimal).unwrap();
                    item[format!("c_{}", decimal.id.simple())] = json!("1.001");
                }
                archive.row(name, &serde_json::to_vec(&item).unwrap())
            },
        )
        .unwrap();
        let (_, digest) = archive.finish(manifest).unwrap();
        let mut tx = dest.begin().await.unwrap();
        let result = wormation_recovery::restore::apply(
            &mut tx,
            &copy,
            &[3; 32],
            wormation_recovery::restore::Destination {
                owner,
                slug: variant,
                name: variant,
                expected: &digest,
            },
        )
        .await;
        if matches!(variant, "duplicates" | "rounding" | "invalid-tags") {
            assert!(result.is_err());
            tx.rollback().await.unwrap();
            continue;
        }
        let target = result.unwrap();
        let restored_collections = row_schema(&mut tx, target, catalog, false).await.unwrap();
        for id in [multi, tags] {
            assert_eq!(
                restored_collections.column(id).unwrap().index_mode,
                if variant == "indexed" {
                    IndexMode::Standard
                } else {
                    IndexMode::None
                }
            );
        }
        let mut query: RowQuery = serde_json::from_value(json!({"limit":2,"filters":[
            {"column":multi,"operator":"contains_all","value":["old"]},
            {"column":tags,"operator":"contains_none","value":["missing"]}
        ]}))
        .unwrap();
        let mut found = Vec::new();
        loop {
            let page = list_rows(&mut tx, target, &restored_collections, &query, PAGE_BYTES)
                .await
                .unwrap();
            found.extend(page.rows);
            query.cursor = page.next_cursor;
            if query.cursor.is_none() {
                break;
            }
        }
        assert_eq!(found.len(), originals.len());
        for (r, original) in found.iter().zip(&originals) {
            assert_eq!(r.id, original.id);
            assert_eq!(r.values.0, original.values.0);
        }
        let restored_sort: sqlx::types::Json<Vec<Sort>> = sqlx::query_scalar(
            "SELECT sort FROM internal_table_views WHERE tenant_id = $1 AND name = 'Sorted'",
        )
        .bind(target)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(
            restored_sort.0,
            if variant == "legacy" {
                Vec::new()
            } else {
                sort.clone()
            }
        );
        let restored = row_schema(&mut tx, target, table, true).await.unwrap();
        for col in &s.columns {
            let mode = if variant == "legacy" {
                IndexMode::None
            } else {
                col.index_mode
            };
            assert_eq!(restored.column(col.id).unwrap().index_mode, mode);
        }
        assert_eq!(restored.column(text).unwrap().index_mode, IndexMode::None);
        assert_eq!(
            get_row(&mut tx, target, &restored, row)
                .await
                .unwrap()
                .values
                .0,
            cells.values
        );
        let retry = edit_rows(&mut tx, target, None, &restored, &edits).await;
        if variant == "indexed" {
            assert!(matches!(retry, Err(Error::Duplicate(_))));
        } else {
            retry.unwrap();
        }
        tx.rollback().await.unwrap();
    }
    if let Some((base, db)) = cleanup {
        dest.close().await;
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP DATABASE {db}")))
            .execute(&base)
            .await
            .unwrap();
    }
}

async fn linked_table(
    pool: &PgPool,
    name: &str,
    link: Option<(Uuid, Uuid, Uuid)>,
) -> (Uuid, Uuid, Uuid) {
    use wormation_db::internal_tables::{
        CellPatch, ColumnSpec, Kind, RowEdit, edit_rows, row_schema,
    };
    let table = update_schema(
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
    .table;
    let schema = update_schema(
        pool,
        TENANT,
        None,
        Some(table.id),
        Some(table.revision),
        SchemaEdit::AddColumn {
            column: ColumnSpec {
                name: "Value".into(),
                kind: if link.is_some() {
                    Kind::Link
                } else {
                    Kind::Text
                },
                length: None,
                target_table: link.map(|t| t.0),
                label_column: link.map(|t| t.1),
                settings: None,
            },
            index_mode: None,
        },
    )
    .await
    .unwrap()
    .unwrap();
    let col = schema.columns[0].id;
    let mut tx = pool.begin().await.unwrap();
    let schema = row_schema(&mut tx, TENANT, table.id, true).await.unwrap();
    let value = link.map_or_else(|| serde_json::json!(name), |t| serde_json::json!(t.2));
    let edits = [RowEdit::Create {
        cells: CellPatch {
            values: [(col, value)].into(),
            ..Default::default()
        },
    }];
    let row = edit_rows(&mut tx, TENANT, None, &schema, &edits)
        .await
        .unwrap()[0]
        .id;
    tx.commit().await.unwrap();
    (table.id, col, row)
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn restore_alongside_source_keeps_revision_and_disables_execution(pool: PgPool) {
    sqlx::query(
        "INSERT INTO kv_upgrade_conflicts(tenant_id,key,value,bytes,revision,updated_at,writer)
                 VALUES ($1,'orders.pageSize','10',2,gen_random_uuid(),now(),'user')",
    )
    .bind(TENANT)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE environments SET protected=false WHERE tenant_id=$1 AND name='default'")
        .bind(TENANT)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO environments(tenant_id,name,protected) VALUES ($1,'qa',false),($1,'prod',true)")
        .bind(TENANT).execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO kv_entries(tenant_id,temporal_kind,key,value,bytes,writer,expires_at)
        VALUES ($1,'date','orders.day','\"2028-02-29\"',12,'user',now()+interval '1 day'),
        ($1,'datetime','orders.time','\"2028-02-29T23:59:59.123456\"',28,'user',NULL),
        ($1,NULL,'orders.pageSize','50',2,'user',now()+interval '1 day')",
    )
    .bind(TENANT)
    .execute(&pool)
    .await
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let owner:Uuid=sqlx::query_scalar("INSERT INTO users(tenant_id,email,password_hash,super_admin) VALUES($1,'owner@example.test','unused',true) RETURNING id")
        .bind(TENANT).fetch_one(&pool).await.unwrap();
    sqlx::query("INSERT INTO memberships(tenant_id,user_id,role) VALUES($1,$2,'owner')")
        .bind(TENANT)
        .bind(owner)
        .execute(&pool)
        .await
        .unwrap();
    let customer = linked_table(&pool, "Customer", None).await;
    let order = linked_table(&pool, "Order", Some(customer)).await;
    let hour_of_day = serde_json::json!([{
        "column": "",
        "kind": "expression",
        "expression": "{{ $json.created_at.formatDate(\"%H\") }}",
        "columns": {"created_at": order.1},
        "label": "Hour"
    }]);
    let instructions = serde_json::json!({
        "kind": "rich_text", "id": Uuid::new_v4(), "title": "Notes", "description": "",
        "width": 12, "height": "small", "height_px": 230, "text": "Only **paid** orders.\n"
    });
    for (version, chart, dimensions) in [
        (1, "table", serde_json::json!([])),
        (2, "stat", serde_json::json!([])),
        (3, "pie", hour_of_day.clone()),
        (4, "gauge", serde_json::json!([])),
        (
            5,
            "bar",
            serde_json::json!([{"kind":"category","column":order.1}]),
        ),
    ] {
        let mut definition = serde_json::json!({
            "version": version,
            "panels": [{
                "id": Uuid::new_v4(), "title": "Orders",
                "source": {"kind":"internal_table", "table_id":order.0},
                "chart": {"kind":chart}, "query":{"dimensions":dimensions, "measures":[{"op":"count_rows"}]}
            }]
        });
        if version == 5 {
            definition["panels"]
                .as_array_mut()
                .unwrap()
                .push(serde_json::json!({
                    "id":Uuid::new_v4(),"title":"Heartbeat","chart":{"kind":"stat"},"query":{},
                    "source":{"kind":"kv_store","selections":[{"key":"absent.heartbeat"}]},
                    "display":{"stat":{"missing":{"label":"No heartbeat","color":"orange"}}}
                }));
        }
        if version == 4 {
            definition["panels"]
                .as_array_mut()
                .unwrap()
                .push(instructions.clone());
        }
        sqlx::query("INSERT INTO dashboards(tenant_id,name,definition) VALUES ($1,$2,$3)")
            .bind(TENANT)
            .bind(chart)
            .bind(definition)
            .execute(&pool)
            .await
            .unwrap();
    }
    let mut orders = Vec::new();
    for region in ["Europe", "Americas", "Unfiled"] {
        use wormation_db::internal_tables::{move_table, save_folder};
        let (id, column, row) = linked_table(&pool, region, None).await;
        let folder = if region == "Unfiled" {
            None
        } else {
            let parent = save_folder(&pool, TENANT, None, None, None, Some(region))
                .await
                .unwrap();
            let sales = save_folder(&pool, TENANT, None, None, Some(parent.id), Some("Sales"))
                .await
                .unwrap();
            move_table(&pool, TENANT, None, id, Some(sales.id))
                .await
                .unwrap();
            Some(sales.id)
        };
        update_schema(
            &pool,
            TENANT,
            None,
            Some(id),
            Some(2),
            SchemaEdit::RenameTable {
                name: "Orders".into(),
            },
        )
        .await
        .unwrap();
        orders.push((id, folder, column, row, region));
    }
    // The child sorts before its parent, so restoring must not depend on row order.
    sqlx::query(
        "WITH child AS (INSERT INTO agent_skill_folders(tenant_id,id,parent_id,name)
             VALUES($1,'00000000-0000-0000-0000-000000000001','00000000-0000-0000-0000-000000000002','Returns')),
         parent AS (INSERT INTO agent_skill_folders(tenant_id,id,name)
             VALUES($1,'00000000-0000-0000-0000-000000000002','Support'))
         INSERT INTO agent_skills(tenant_id,name,revision,description,instructions,aliases,actor,folder_id)
         VALUES($1,'refund',0,'Refund','Check','{}','fixture','00000000-0000-0000-0000-000000000001')",
    )
    .bind(TENANT)
    .execute(&pool)
    .await
    .unwrap();
    let mut seed = pool.begin().await.unwrap();
    sqlx::query("UPDATE tenants SET timezone='Europe/Berlin' WHERE id=$1")
        .bind(TENANT)
        .execute(&mut *seed)
        .await
        .unwrap();
    let flow: Uuid = sqlx::query_scalar(
        "INSERT INTO flows(tenant_id,name,definition,enabled,published_version,settings)
        VALUES($1,'Fixture','{\"nodes\":[{\"id\":\"start\",\"type\":\"trigger.start\"},
             {\"id\":\"legacy\",\"type\":\"integration.googleCalendar\"}],
             \"edges\":[{\"from\":\"start\",\"to\":\"legacy\"}]}',true,1,'{\"timezone\":\"tenant\"}') RETURNING id",
    )
    .bind(TENANT)
    .fetch_one(&mut *seed)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO flow_versions(tenant_id,flow_id,version,name,definition,settings,published_timezone)
        SELECT tenant_id,id,1,name,definition,settings,'America/New_York' FROM flows WHERE tenant_id=$1 AND id=$2",
    )
    .bind(TENANT)
    .bind(flow)
    .execute(&mut *seed)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO workflow_dedup_keys
             (tenant_id, flow_id, node_id, manual, generation, digest, expires_at)
         VALUES ($1, $2, 'suppress', false, 2,
             sha256(convert_to('suppress-alert', 'UTF8')), 'infinity')",
    )
    .bind(TENANT)
    .bind(flow)
    .execute(&mut *seed)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO workflow_dedup_baselines (tenant_id, flow_id, node_id, manual, generation, digest)
         VALUES ($1, $2, 'suppress', false, 2, sha256(convert_to('last', 'UTF8')))",
    )
    .bind(TENANT)
    .bind(flow)
    .execute(&mut *seed)
    .await
    .unwrap();
    // Disposable results must stay behind even when other workflow state is restored.
    sqlx::query("WITH scope AS (
        INSERT INTO node_cache_scopes(tenant_id,flow_id,node_id,version)
        VALUES ($1,$2,'catalog',1) RETURNING generation)
        INSERT INTO node_cache_entries(tenant_id,flow_id,node_id,generation,digest,result,bytes,expires_at)
        SELECT $1,$2,'catalog',generation,sha256('product'::bytea),'{}',2,'infinity' FROM scope")
        .bind(TENANT).bind(flow).execute(&mut *seed).await.unwrap();
    seed.commit().await.unwrap();
    sqlx::query("INSERT INTO plugin_versions(tenant_id,package,version,digest,kinds,requested_hosts,approved_hosts,enabled,component)
        VALUES($1,'example','1.0.0',sha256('fixture'::bytea),'{example.test}','{example.test}','{example.test}',true,'fixture')")
        .bind(TENANT).execute(&pool).await.unwrap();
    // A reviewed OAuth route change stays evidence and is never granted again (plan 507).
    let route_review = serde_json::json!({"id":"review","access":"edit",
        "added":[{"method":"DELETE","path":"/calendar/v3/calendars"}]});
    let linked = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO credentials (id,tenant_id,name,type,sealed_fields,key_id,public_meta)
        VALUES ($2,$1,'Linked account','plugin:fixture','{}','','{}')",
    )
    .bind(TENANT)
    .bind(linked)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO plugin_credential_links (tenant_id,credential_id,installation,recipe,route_review)
        SELECT $1,$2,installation,'plugin:target',$3 FROM plugin_versions WHERE tenant_id=$1 AND package='example'")
        .bind(TENANT).bind(linked).bind(&route_review).execute(&pool).await.unwrap();
    sqlx::query("WITH release AS (INSERT INTO flow_package_releases
        (tenant_id,name,version,digest,major,minor,patch,summary,artifact,environment,variables)
        VALUES($1,'fixture','1.0.0','fixture',1,0,0,'{}','{}','dev','{}') RETURNING id)
        INSERT INTO flow_package_entries SELECT $1,id,'main',$2,'start','end','out','{}' FROM release")
        .bind(TENANT).bind(flow).execute(&pool).await.unwrap();
    let historical_key = Uuid::new_v4();
    sqlx::query("SELECT record_ai_totals($1,$2,'published',$3,'OpenAI','fixture',2,1,16,8,7,1,7)")
        .bind(TENANT)
        .bind(flow)
        .bind(historical_key)
        .execute(&pool)
        .await
        .unwrap();
    let deployment = Uuid::new_v4();
    sqlx::query("INSERT INTO flow_package_releases
        (tenant_id,id,name,version,digest,major,minor,patch,summary,artifact,environment,variables,deployment_of,deployment_number)
        SELECT tenant_id,$2,name,'deployment/' || $2::uuid::text,'updated',major,minor,patch,summary,artifact,environment,variables,id,2
        FROM flow_package_releases WHERE tenant_id=$1 AND name='fixture' AND version='1.0.0'")
        .bind(TENANT).bind(deployment).execute(&pool).await.unwrap();
    sqlx::query("UPDATE flow_package_releases SET active_deployment=$2 WHERE tenant_id=$1 AND name='fixture' AND version='1.0.0'")
        .bind(TENANT).bind(deployment).execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO package_draft_revisions (tenant_id,name,last_discarded) VALUES ($1,'demo/abandoned',17)",
    )
    .bind(TENANT)
    .execute(&pool)
    .await
    .unwrap();
    let run:Uuid=sqlx::query_scalar("INSERT INTO runs(tenant_id,flow_id,trigger,definition,status,started_at,finished_at)
        SELECT tenant_id,id,'manual',definition,'succeeded',now(),now() FROM flows WHERE tenant_id=$1 AND id=$2 RETURNING id")
        .bind(TENANT).bind(flow).fetch_one(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO run_approvals(tenant_id,run_id,node_id,approver_id,prompt,expires_at,
        status,decided_by,decided_at,review,outcome_key,answers)
        VALUES ($1,$2,'review',$3,'PR-1044',now(),'custom',$3,now(),$4,'request_changes',$5)",
    )
    .bind(TENANT)
    .bind(run)
    .bind(owner)
    .bind(
        serde_json::json!({"item_count":1,"review":{"description":"000742","includeAnswers":true,
            "outcomes":[{"key":"approved","label":"Approve"},{"key":"rejected","label":"Reject"},
            {"key":"timeout","label":"Timeout"},{"key":"request_changes","label":"Request changes",
            "fields":[{"key":"reason","label":"Reason","kind":"text"}]}]}}),
    )
    .bind(serde_json::json!({"reason":"Sign the quote"}))
    .execute(&pool)
    .await
    .unwrap();
    // Neither account keys nor tenant-bound enrollment attempts travel with backups.
    sqlx::query(
        "WITH p AS (
           INSERT INTO passkeys(user_id,rp_id,credential_id,verifier,name)
           VALUES ($1,'example.test','fixture','{}','backup check') RETURNING user_id)
         INSERT INTO passkey_attempts(origin,binding,user_id,tenant_id,name,state)
         SELECT 'https://example.test','fixture',user_id,$2,'test','{}' FROM p",
    )
    .bind(owner)
    .bind(TENANT)
    .execute(&pool)
    .await
    .unwrap();
    // Notification consent and delivery leases are local to the installation.
    sqlx::query(
        "WITH d AS (
        INSERT INTO notification_destinations(tenant_id,user_id,device_id,subscription)
        VALUES ($1,$2,gen_random_uuid(),'sealed') RETURNING id)
        INSERT INTO notification_deliveries(tenant_id,approval_id,destination_id,reminder,due_at)
        SELECT $1,a.id,d.id,false,now() FROM run_approvals a CROSS JOIN d
        WHERE a.tenant_id=$1 AND a.run_id=$3",
    )
    .bind(TENANT)
    .bind(owner)
    .bind(run)
    .execute(&pool)
    .await
    .unwrap();
    update_schema(
        &pool,
        TENANT,
        None,
        None,
        None,
        SchemaEdit::CreateTable {
            name: "Data".into(),
            folder_id: None,
        },
    )
    .await
    .unwrap();
    let op = recovery::freeze(&pool, TENANT, owner, &[2; 32], false)
        .await
        .unwrap();
    let manifest = snapshot::backup(
        pool.clone(),
        TENANT,
        op,
        dir.path().to_owned(),
        Zeroizing::new([3; 32]),
    )
    .await
    .unwrap();
    assert!(!manifest.entries.contains_key("passkeys"));
    assert!(!manifest.entries.contains_key("passkey_attempts"));
    let path = dir.path().join(format!("{op}.wormation-backup"));
    let (_, digest, _) =
        wormation_recovery::restore::inspect(&path, &[3; 32], path.metadata().unwrap().len())
            .unwrap();
    sqlx::query("DELETE FROM recovery_receipts WHERE archive_id=$1")
        .bind(op)
        .execute(&pool)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    let dest = wormation_recovery::restore::Destination {
        owner,
        slug: "restored",
        name: "Restored",
        expected: &digest,
    };
    let restored = wormation_recovery::restore::apply(&mut tx, &path, &[3; 32], dest)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_ne!(TENANT, restored);
    let counts: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM passkeys WHERE user_id=$1),
                (SELECT count(*) FROM passkey_attempts WHERE user_id=$1)",
    )
    .bind(owner)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(counts, (1, 1));
    let (kept, live): (serde_json::Value, i64) = sqlx::query_as(
        "SELECT (SELECT body->'route_review' FROM recovery_dependencies
            WHERE subject=$1 AND category='plugin_credential_links'),
            (SELECT count(*) FROM plugin_credential_links WHERE tenant_id=$1)",
    )
    .bind(restored)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((kept, live), (route_review, 0));
    let policies: Vec<(String, bool)> =
        sqlx::query_as("SELECT name,protected FROM environments WHERE tenant_id=$1 ORDER BY name")
            .bind(restored)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        policies,
        [
            ("default".into(), false),
            ("prod".into(), true),
            ("qa".into(), false)
        ]
    );
    let restored_keys: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM kv_entries a JOIN kv_entries b
        ON a.temporal_kind IS NOT DISTINCT FROM b.temporal_kind AND a.revision=b.revision
        AND a.key=b.key AND a.value=b.value AND a.expires_at IS NOT DISTINCT FROM b.expires_at
        WHERE a.tenant_id=$1 AND b.tenant_id=$2",
    )
    .bind(TENANT)
    .bind(restored)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(restored_keys, 3);
    let conflicts: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM kv_upgrade_conflicts a JOIN kv_upgrade_conflicts b
         ON to_jsonb(a)-'tenant_id'=to_jsonb(b)-'tenant_id'
         WHERE a.tenant_id=$1 AND b.tenant_id=$2",
    )
    .bind(TENANT)
    .bind(restored)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(conflicts, 1);
    for (tenant, expected) in [(restored, (0, 0)), (TENANT, (1, 1))] {
        let counts: (i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM notification_destinations WHERE tenant_id=$1),
                    (SELECT count(*) FROM notification_deliveries WHERE tenant_id=$1)",
        )
        .bind(tenant)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(counts, expected);
    }
    let dashboards = wormation_db::dashboards::list(&pool, restored, None)
        .await
        .unwrap();
    assert_eq!(dashboards.len(), 5);
    for summary in dashboards {
        let dashboard = wormation_db::dashboards::get(&pool, restored, summary.id)
            .await
            .unwrap()
            .unwrap();
        let definition = serde_json::to_value(&dashboard.definition.0).unwrap();
        assert_eq!(
            definition["version"],
            match summary.name.as_str() {
                "bar" => 5,
                "gauge" => 4,
                "pie" => 3,
                "stat" => 2,
                _ => 1,
            }
        );
        if summary.name == "bar" {
            assert_eq!(
                definition["panels"][1]["source"]["selections"][0]["key"],
                "absent.heartbeat"
            );
            assert_eq!(
                definition["panels"][1]["display"]["stat"]["missing"]["label"],
                "No heartbeat"
            );
        }
        if summary.name == "gauge" {
            assert_eq!(definition["panels"][1], instructions);
        }
        if summary.name == "pie" {
            assert_eq!(definition["panels"][0]["query"]["dimensions"], hour_of_day);
        }
        assert_eq!(definition["panels"][0]["chart"]["kind"], summary.name);
        assert_eq!(
            definition["panels"][0]["source"]["table_id"],
            order.0.to_string()
        );
    }
    let mut read = pool.begin().await.unwrap();
    let schema = wormation_db::internal_tables::row_schema(&mut read, restored, order.0, false)
        .await
        .unwrap();
    let row = wormation_db::internal_tables::get_row(&mut read, restored, &schema, order.2)
        .await
        .unwrap();
    assert_eq!(row.values[&order.1], customer.2.to_string());
    for (id, folder, column, row, region) in orders {
        use wormation_db::internal_tables::{get_row, row_schema};
        let table = row_schema(&mut read, restored, id, false).await.unwrap();
        assert_eq!(table.table.name, "Orders");
        assert_eq!(table.table.folder_id, folder);
        assert_eq!(
            get_row(&mut read, restored, &table, row)
                .await
                .unwrap()
                .values[&column],
            region
        );
    }
    read.commit().await.unwrap();
    let (id,enabled):(Uuid,bool)=sqlx::query_as("SELECT f.id,f.enabled FROM flows f JOIN flow_versions v
        ON v.tenant_id=f.tenant_id AND v.flow_id=f.id AND v.version=f.published_version WHERE f.tenant_id=$1")
        .bind(restored).fetch_one(&pool).await.unwrap();
    assert_ne!(id, flow);
    assert!(!enabled);
    let path: Vec<String> = sqlx::query_scalar(
        "SELECT f.path FROM agent_skills s JOIN agent_skill_folder_tree($1) f ON f.id=s.folder_id
         WHERE s.tenant_id=$1 AND s.name='refund'",
    )
    .bind(restored)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(path, ["Support", "Returns"]);
    let dedup_restored: bool = sqlx::query_scalar(
        "SELECT EXISTS(
             SELECT 1 FROM workflow_dedup_keys
             WHERE tenant_id = $1 AND flow_id = $2 AND node_id = 'suppress'
                 AND NOT manual AND generation = 2
                 AND digest = sha256(convert_to('suppress-alert', 'UTF8'))
                 AND expires_at = 'infinity'
         ) AND EXISTS (
             SELECT 1 FROM workflow_dedup_baselines
             WHERE tenant_id = $1 AND flow_id = $2 AND node_id = 'suppress'
                 AND NOT manual AND generation = 2 AND digest = sha256(convert_to('last', 'UTF8'))
         )",
    )
    .bind(restored)
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(dedup_restored);
    let disposable: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM node_cache_entries WHERE tenant_id=$1),
                (SELECT count(*) FROM node_cache_entries WHERE tenant_id=$2),
                (SELECT count(*) FROM node_cache_scopes WHERE tenant_id=$2)",
    )
    .bind(TENANT)
    .bind(restored)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(disposable, (1, 0, 0));
    let zones: (String, String, String) = sqlx::query_as(
        "SELECT t.timezone, v.settings->>'timezone', v.published_timezone
         FROM flow_versions v JOIN tenants t ON t.id=v.tenant_id
         WHERE v.tenant_id=$1 AND v.flow_id=$2 AND v.version=1",
    )
    .bind(restored)
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        zones,
        (
            "Europe/Berlin".into(),
            "tenant".into(),
            "America/New_York".into()
        )
    );
    let copy:Uuid=sqlx::query_scalar("SELECT r.id FROM runs r JOIN flow_package_entries e
        ON e.tenant_id=r.tenant_id AND e.member=r.flow_id WHERE r.tenant_id=$1 AND r.flow_id=$2 AND r.status='succeeded'")
        .bind(restored).bind(id).fetch_one(&pool).await.unwrap();
    assert_ne!(copy, run);
    let restored_review: (String, String, String, Uuid) = sqlx::query_as(
        "SELECT review #>> '{review,description}',outcome_key,answers->>'reason',decided_by
         FROM run_approvals WHERE tenant_id=$1 AND run_id=$2 AND status='custom'",
    )
    .bind(restored)
    .bind(copy)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        restored_review,
        (
            "000742".into(),
            "request_changes".into(),
            "Sign the quote".into(),
            owner
        )
    );
    let active:String=sqlx::query_scalar("SELECT d.digest FROM flow_package_releases r
        JOIN flow_package_releases d ON d.tenant_id=r.tenant_id AND d.id=r.active_deployment AND d.deployment_of=r.id
        WHERE r.tenant_id=$1 AND r.name='fixture' AND r.version='1.0.0'")
        .bind(restored).fetch_one(&pool).await.unwrap();
    assert_eq!(active, "updated");
    let discarded: i64 = sqlx::query_scalar(
        "SELECT last_discarded FROM package_draft_revisions WHERE tenant_id=$1 AND name='demo/abandoned'",
    )
    .bind(restored)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(discarded, 17);
    let usage: (Uuid, Uuid, i64, i64) = sqlx::query_as(
        "SELECT a.flow_id,a.credential_id,a.requests,m.input_tokens::bigint
         FROM ai_usage_daily a JOIN flows f ON f.tenant_id=$1 AND f.id=a.flow_id
         JOIN ai_usage_monthly m ON m.tenant_id=$1 AND m.month=date_trunc('month',a.day)::date
         WHERE a.tenant_id=$1 AND a.reported_micros=7 AND m.reported_micros=7 AND m.tracked_requests=2",
    )
    .bind(restored)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_ne!(usage.0, flow);
    assert_eq!((usage.1, usage.2, usage.3), (historical_key, 2, 16));
    // An offline restore can reintroduce a native dependency even when
    // execution is disabled. Preserve the implicit behavior on all copies.
    let sources: Vec<String> = sqlx::query_scalar(
        "SELECT source FROM node_behavior_references($1)
         WHERE kind='integration.googleCalendar' AND behavior IS NULL AND uses=1 ORDER BY source",
    )
    .bind(restored)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(sources, ["draft", "published", "run:succeeded"]);
    let disabled:bool=sqlx::query_scalar("SELECT NOT enabled AND cardinality(approved_hosts)=0
        AND component='fixture'::bytea FROM plugin_versions WHERE tenant_id=$1 AND package='example'")
        .bind(restored).fetch_one(&pool).await.unwrap();
    assert!(disabled);
    let err = sqlx::query(
        "INSERT INTO trigger_registrations(tenant_id,flow_id,node_id,kind,key,config)
        VALUES($1,$2,'start','webhook','new-key','{}')",
    )
    .bind(restored)
    .bind(id)
    .execute(&pool)
    .await
    .unwrap_err();
    assert_eq!(
        err.as_database_error().unwrap().code().as_deref(),
        Some("55P03")
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn table_only_snapshot_is_verified_isolated_and_fenced(pool: PgPool) {
    let dir = tempfile::tempdir().unwrap();
    let actor = Uuid::new_v4();
    let key = Zeroizing::new([42; 32]);
    sqlx::query("INSERT INTO tenants(slug,name) VALUES ('another','foreign-sentinel')")
        .execute(&pool)
        .await
        .unwrap();
    let table = update_schema(
        &pool,
        TENANT,
        None,
        None,
        None,
        SchemaEdit::CreateTable {
            name: "Table".into(),
            folder_id: None,
        },
    )
    .await
    .unwrap()
    .unwrap()
    .table
    .id;
    let op = recovery::freeze(&pool, TENANT, actor, &[1; 32], false)
        .await
        .unwrap();
    let insert = format!(
        "INSERT INTO tenant_default.it_{}(tenant_id) VALUES($1)",
        table.simple()
    );
    let err = sqlx::query(sqlx::AssertSqlSafe(insert))
        .bind(TENANT)
        .execute(&pool)
        .await
        .unwrap_err();
    assert_eq!(
        err.as_database_error().unwrap().code().as_deref(),
        Some("55P03")
    );
    let manifest = snapshot::backup(pool.clone(), TENANT, op, dir.path().to_owned(), key.clone())
        .await
        .unwrap();
    assert_eq!(manifest.entries["internal_tables"].count, 1);
    assert!(!manifest.entries.contains_key("flows"));
    let path = dir.path().join(format!("{op}.wormation-backup"));
    let (observed, digest) = verify(std::fs::File::open(path).unwrap(), &key, |name, data| {
        assert!(!String::from_utf8_lossy(data).contains("foreign-sentinel"));
        let row: serde_json::Value = serde_json::from_slice(data).unwrap();
        assert_eq!(
            row[if name == "tenants" { "id" } else { "tenant_id" }],
            TENANT.to_string()
        );
        Ok(())
    })
    .unwrap();
    assert_eq!(observed, manifest);
    let receipt: Vec<u8> =
        sqlx::query_scalar("SELECT digest FROM recovery_receipts WHERE archive_id=$1")
            .bind(op)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(receipt, digest);
    let failed = recovery::freeze(&pool, TENANT, actor, &[1; 32], false)
        .await
        .unwrap();
    assert!(
        snapshot::backup(
            pool.clone(),
            TENANT,
            failed,
            dir.path().join("missing"),
            key.clone()
        )
        .await
        .is_err()
    );
    let deletion = recovery::freeze(&pool, TENANT, actor, &[1; 32], true)
        .await
        .unwrap();
    snapshot::backup(pool.clone(), TENANT, deletion, dir.path().to_owned(), key)
        .await
        .unwrap();
    assert!(matches!(
        recovery::freeze(&pool, TENANT, actor, &[1; 32], false).await,
        Err(recovery::GateError::Busy)
    ));
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn older_archive_restores_unfiled_skills_and_unattributed_spend(pool: PgPool) {
    let dir = tempfile::tempdir().unwrap();
    let owner: Uuid = sqlx::query_scalar(
        "INSERT INTO users(tenant_id,email,password_hash,super_admin)
         VALUES($1,'owner@example.test','unused',true) RETURNING id",
    )
    .bind(TENANT)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "WITH folder AS (INSERT INTO agent_skill_folders(tenant_id,name) VALUES($1,'Support') RETURNING id)
         INSERT INTO agent_skills(tenant_id,name,revision,description,instructions,aliases,actor,folder_id)
         SELECT $1,'refund',0,'Refund','Check','{}','fixture',id FROM folder",
    )
    .bind(TENANT)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("SELECT record_ai_totals($1,NULL,'assistant',gen_random_uuid(),'Opper','example',1,1,7,2,41)")
        .bind(TENANT).execute(&pool).await.unwrap();
    let op = recovery::freeze(&pool, TENANT, owner, &[2; 32], false)
        .await
        .unwrap();
    snapshot::backup(
        pool.clone(),
        TENANT,
        op,
        dir.path().to_owned(),
        Zeroizing::new([3; 32]),
    )
    .await
    .unwrap();

    // Simulate records that predate skill folders and cost-source tracking.
    let current = std::fs::read(dir.path().join(format!("{op}.wormation-backup"))).unwrap();
    let mut rows = Vec::new();
    let (manifest, _) = verify(&current[..], &[3; 32], |name, data| {
        rows.push((name.to_owned(), data.to_vec()));
        Ok(())
    })
    .unwrap();
    let path = dir.path().join("older.wormation-backup");
    let mut older =
        wormation_recovery::Archive::create(std::fs::File::create(&path).unwrap(), &[3; 32])
            .unwrap();
    for (name, data) in rows {
        match name.as_str() {
            "agent_skill_folders" => {}
            "ai_usage_daily" | "ai_usage_monthly" => {
                let mut row: serde_json::Value = serde_json::from_slice(&data).unwrap();
                for field in [
                    "tracked_requests",
                    "reported",
                    "estimated",
                    "reported_micros",
                    "estimated_micros",
                ] {
                    row.as_object_mut().unwrap().remove(field);
                }
                older.row(&name, row.to_string().as_bytes()).unwrap();
            }
            "agent_skills" => {
                let mut row: serde_json::Value = serde_json::from_slice(&data).unwrap();
                assert!(row.as_object_mut().unwrap().remove("folder_id").is_some());
                older.row(&name, row.to_string().as_bytes()).unwrap();
            }
            _ => older.row(&name, &data).unwrap(),
        }
    }
    let (manifest, digest) = older.finish(manifest).unwrap();
    assert!(!manifest.entries.contains_key("agent_skill_folders"));

    let mut tx = pool.begin().await.unwrap();
    let dest = wormation_recovery::restore::Destination {
        owner,
        slug: "restored",
        name: "Restored",
        expected: &digest,
    };
    let restored = wormation_recovery::restore::apply(&mut tx, &path, &[3; 32], dest)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let skills: Vec<(String, Option<Uuid>)> =
        sqlx::query_as("SELECT name,folder_id FROM agent_skills WHERE tenant_id=$1")
            .bind(restored)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(skills, [("refund".into(), None)]);
    let legacy: (i64,i64,i64,i64) = sqlx::query_as(
        "SELECT a.cost_micros::bigint,m.cost_micros::bigint,a.reported+m.estimated,m.tracked_requests
         FROM ai_usage_daily a JOIN ai_usage_monthly m ON m.tenant_id=$1 AND m.month=date_trunc('month',a.day)::date
         WHERE a.tenant_id=$1")
        .bind(restored).fetch_one(&pool).await.unwrap();
    assert_eq!(legacy, (41, 41, 0, 0));
}
