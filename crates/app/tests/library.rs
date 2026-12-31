use wormation_app::packages::{self, Draft};
use wormation_db::{DEFAULT_TENANT_ID as TENANT, PgPool, Uuid};

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn discard_migration_covers_existing_and_future_tenant_schemas(pool: PgPool) {
    let name = "acme/legacy";
    let tenant = |slug| {
        sqlx::query_scalar::<_, Uuid>("INSERT INTO tenants (slug,name) VALUES ($1,$1) RETURNING id")
            .bind(slug)
            .fetch_one(&pool)
    };
    sqlx::query("DROP TABLE package_draft_revisions")
        .execute(&pool)
        .await
        .unwrap();
    let before = tenant("before").await.unwrap();
    sqlx::query("INSERT INTO flow_packages (tenant_id,name,draft,revision) VALUES ($1,$2,'{\"title\":\"Legacy\"}',17)")
        .bind(before).bind(name).execute(&pool).await.unwrap();
    sqlx::raw_sql(include_str!(
        "../../db/migrations/20261226110000_package_draft_revisions.sql"
    ))
    .execute(&pool)
    .await
    .unwrap();
    let after = tenant("after").await.unwrap();
    let legacy = packages::get_draft(&pool, before, name).await.unwrap();
    assert_eq!(legacy.revision, 17);
    packages::discard_draft(&pool, before, name, &legacy.discard_token)
        .await
        .unwrap();
    for (tenant, expected) in [(before, 18), (after, 1)] {
        let draft = packages::save_draft(&pool, tenant, name, 0, legacy.draft.clone())
            .await
            .unwrap();
        assert_eq!(draft.revision, expected);
        packages::discard_draft(&pool, tenant, name, &draft.discard_token)
            .await
            .unwrap();
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn discard_serializes_empty_drafts_and_rejects_stale_operations(pool: PgPool) {
    use wormation_app::Error;
    let name = "acme/empty";
    let save = |expected| {
        packages::save_draft(
            &pool,
            TENANT,
            name,
            expected,
            Draft {
                title: "Empty".into(),
                ..Draft::default()
            },
        )
    };
    let first = save(0).await.unwrap();
    assert!(matches!(
        packages::discard_draft(&pool, TENANT, name, "").await,
        Err(Error::Invalid(_))
    ));
    let discard = || packages::discard_draft(&pool, TENANT, name, &first.discard_token);
    let (a, b) = tokio::join!(discard(), discard());
    assert!(matches!(
        (a, b),
        (Ok(false), Err(Error::NotFound(_))) | (Err(Error::NotFound(_)), Ok(false))
    ));
    let replacement = save(0).await.unwrap();
    assert!(replacement.revision > first.revision);
    assert_ne!(replacement.discard_token, first.discard_token);
    assert!(matches!(
        save(first.revision).await,
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        packages::remove_member(&pool, TENANT, name, first.revision, Uuid::nil()).await,
        Err(Error::Conflict(_))
    ));
    assert!(matches!(discard().await, Err(Error::Conflict(_))));
    let (saved, discarded) = tokio::join!(
        save(replacement.revision),
        packages::discard_draft(&pool, TENANT, name, &replacement.discard_token)
    );
    match (saved, discarded) {
        (Ok(next), Err(Error::Conflict(_))) => {
            assert_eq!(
                packages::get_draft(&pool, TENANT, name)
                    .await
                    .unwrap()
                    .discard_token,
                next.discard_token
            );
        }
        (Err(Error::NotFound(_)), Ok(false)) => {
            assert!(matches!(
                packages::get_draft(&pool, TENANT, name).await,
                Err(Error::NotFound(_))
            ));
        }
        _ => panic!("a save and a discard cannot both win"),
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn library_pages_packages_drafts_and_exact_release_history(pool: PgPool) {
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO tenants (slug, name) VALUES ('other', 'Other') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "WITH samples (name, major, title, deprecated, is_test, removed) AS (
           SELECT 'acme/history', i,
                  CASE i WHEN 2 THEN 'Retired Title' ELSE 'Order History' END,
                  i >= 59, i = 61, i = 62 FROM generate_series(1, 62) i
           UNION ALL
           SELECT 'acme/package-' || lpad(i::text, 3, '0'), 1, 'Package ' || i,
                  false, false, false FROM generate_series(1, 55) i
         ), versions AS (
           SELECT *, major::text || '.0.0' AS version FROM samples
         )
         INSERT INTO flow_package_releases
           (tenant_id, name, version, digest, major, minor, patch, summary,
            artifact, environment, variables, deprecated, is_test, removed)
         SELECT $1, name, version, name || version, major, 0, 0,
                jsonb_build_object(
                  'release', jsonb_build_object('package', name, 'version', version, 'digest', name || version),
                  'title', title, 'description', 'Summary', 'icon', CASE major WHEN 58 THEN 'truck' END, 'entries', '{}'::jsonb,
                  'member_count', 2, 'dependencies', '[]'::jsonb
                ),
                '{}', 'default', '{}', deprecated, is_test, removed FROM versions",
    )
    .bind(TENANT)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO flow_packages (tenant_id, name, draft)
         SELECT $1, 'aaa/draft-' || lpad(i::text, 3, '0'),
                jsonb_build_object('title', 'Extra draft ' || i)
         FROM generate_series(1, 55) i",
    )
    .bind(TENANT)
    .execute(&pool)
    .await
    .unwrap();
    packages::save_draft(
        &pool,
        TENANT,
        "acme/history",
        0,
        Draft {
            title: "Work in progress".into(),
            description: "Draft summary".into(),
            icon: Some("rocket".into()),
            ..Draft::default()
        },
    )
    .await
    .unwrap();

    let first = packages::library_packages(&pool, TENANT, "", "", 0, true)
        .await
        .unwrap();
    assert_eq!(first.len(), 51);
    assert_eq!(first[0].package_name, "acme/history");
    assert_eq!(first[0].version, "58.0.0");
    let latest = first[0].latest_available.as_ref().unwrap();
    assert_eq!(latest.package, "acme/history");
    assert_eq!(latest.version, "58.0.0");
    assert_eq!(latest.digest, "acme/history58.0.0");
    assert_eq!(first[0].icon.as_deref(), Some("rocket"));
    assert_eq!(first[0].member_count, 2);
    assert_eq!(first[0].entry_count, 0);
    assert_eq!(first[0].has_draft, Some(true));
    assert!(!first[0].all_releases_deprecated);
    let second = packages::library_packages(&pool, TENANT, "", "", 50, true)
        .await
        .unwrap();
    assert_eq!(second.len(), 6);
    assert_eq!(first[50].package_name, second[0].package_name);
    assert_eq!(second[0].has_draft, Some(false));
    assert_eq!(second[0].icon, None);
    assert_eq!(second[5].package_name, "acme/package-055");

    let historical_title = packages::library_packages(&pool, TENANT, "RETIRED TITLE", "", 0, false)
        .await
        .unwrap();
    assert_eq!(historical_title.len(), 1);
    assert_eq!(historical_title[0].title, "Order History");
    assert_eq!(historical_title[0].has_draft, None);
    let exact = packages::library_packages(&pool, TENANT, "", "acme/package-055", 0, false)
        .await
        .unwrap();
    assert_eq!(exact.len(), 1);
    assert_eq!(exact[0].package_name, "acme/package-055");
    assert!(
        packages::library_packages(&pool, TENANT, "", "acme/package", 0, false)
            .await
            .unwrap()
            .is_empty()
    );

    let releases = packages::catalog_filtered(&pool, TENANT, "", "acme/history", 0)
        .await
        .unwrap();
    assert_eq!(releases.len(), 51);
    assert_eq!(releases[0].release.version, "60.0.0");
    assert!(releases[0].deprecated);
    let older = packages::catalog_filtered(&pool, TENANT, "", "acme/history", 50)
        .await
        .unwrap();
    assert_eq!(older.len(), 10);
    assert_eq!(older[0].release.version, "10.0.0");
    assert_eq!(older[8].release.version, "2.0.0");
    let (page, hidden) =
        packages::release_page(&pool, TENANT, "", "acme/history", 0, true, "2.0.0")
            .await
            .unwrap();
    assert_eq!(hidden, 57);
    assert_eq!(
        page.iter()
            .map(|s| s.release.version.as_str())
            .collect::<Vec<_>>(),
        ["60.0.0", "58.0.0", "2.0.0"]
    );

    let first_drafts = packages::library_drafts(&pool, TENANT, "", 0)
        .await
        .unwrap();
    assert_eq!(first_drafts.len(), 51);
    assert!(!first_drafts[0].has_installed_release);
    assert!(first_drafts[0].latest_available.is_none());
    assert!(
        first_drafts
            .iter()
            .all(|draft| draft.package_name != "acme/history")
    );
    let found = packages::library_drafts(&pool, TENANT, "IN PROGRESS", 0)
        .await
        .unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].package_name, "acme/history");
    assert_eq!(found[0].description, "Draft summary");
    assert_eq!(found[0].icon.as_deref(), Some("rocket"));
    assert!(found[0].has_installed_release);
    assert_eq!(found[0].latest_available.as_ref(), Some(latest));

    let state = packages::get_draft(&pool, TENANT, "acme/history")
        .await
        .unwrap();
    let without_icon = Draft {
        icon: None,
        ..state.draft
    };
    packages::save_draft(&pool, TENANT, "acme/history", state.revision, without_icon)
        .await
        .unwrap();
    let released = packages::library_packages(&pool, TENANT, "", "acme/history", 0, false)
        .await
        .unwrap();
    assert_eq!(released[0].icon.as_deref(), Some("truck"));

    sqlx::query("UPDATE flow_package_releases SET deprecated = true WHERE tenant_id = $1 AND name = 'acme/history'")
        .bind(TENANT)
        .execute(&pool)
        .await
        .unwrap();
    let deprecated = packages::library_packages(&pool, TENANT, "", "acme/history", 0, false)
        .await
        .unwrap();
    assert_eq!(deprecated[0].version, "60.0.0");
    assert!(deprecated[0].all_releases_deprecated);
    assert!(deprecated[0].latest_available.is_none());
    let drafts = packages::library_drafts(&pool, TENANT, "acme/history", 0)
        .await
        .unwrap();
    assert!(drafts[0].has_installed_release);
    assert!(drafts[0].latest_available.is_none());
    let (page, hidden) = packages::release_page(&pool, TENANT, "", "acme/history", 0, true, "")
        .await
        .unwrap();
    assert_eq!(hidden, 59);
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].release.version, "60.0.0");
    // Each live usage source points to a different version. The other
    // tenant, retained revisions and completed runs cannot keep v1 visible.
    let graph = |n: u32| {
        serde_json::json!({"nodes":[{"id":"call","type":"core.callPackageEntry","config":{"target":{
            "release":{"package":"acme/history","version":format!("{n}.0.0"),"digest":format!("acme/history{n}.0.0")},
            "entry":"test"
        }}}],"edges":[]})
    };
    let flow: Uuid = sqlx::query_scalar(
        "WITH caller AS (
             INSERT INTO flows(tenant_id,name,definition,draft_version,published_version)
             VALUES ($1,'Caller',$2,3,2) RETURNING *
         ), versions AS (
             INSERT INTO flow_versions(tenant_id,flow_id,version,name,definition,settings)
             SELECT tenant_id,id,n,name,CASE n WHEN 1 THEN $3::jsonb WHEN 2 THEN $4::jsonb ELSE definition END,settings
             FROM caller CROSS JOIN generate_series(1,3) n
         ) SELECT id FROM caller",
    )
    .bind(TENANT)
    .bind(graph(2))
    .bind(graph(1))
    .bind(graph(3))
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query("WITH caller AS (
                    INSERT INTO flows(tenant_id,name,definition) VALUES ($1,'Foreign',$2) RETURNING *
                 ) INSERT INTO flow_versions(tenant_id,flow_id,version,name,definition,settings)
                   SELECT tenant_id,id,1,name,definition,settings FROM caller")
        .bind(other)
        .bind(graph(1))
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO runs (tenant_id,flow_id,trigger,definition,status,finished_at) VALUES
                 ($1,$2,'manual',$3,'succeeded',now()),($1,$2,'manual',$4,'waiting',NULL)",
    )
    .bind(TENANT)
    .bind(flow)
    .bind(graph(1))
    .bind(graph(4))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE flow_package_releases SET summary=jsonb_set(summary,'{dependencies}',jsonb_build_array($2::jsonb))
                 WHERE tenant_id=$1 AND name='acme/package-001'")
        .bind(TENANT).bind(&graph(5)["nodes"][0]["config"]["target"]["release"]).execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO subflow_calls(tenant_id,parent_run_id,node_id,attempt,ordinal,child_run_id,wait,package_release_id)
         SELECT x.tenant_id,x.id,'pending',1,1,gen_random_uuid(),true,r.id
         FROM runs x JOIN flow_package_releases r ON r.tenant_id=x.tenant_id
         WHERE x.tenant_id=$1 AND x.flow_id=$2 AND x.status='waiting' AND r.name='acme/history' AND r.version='6.0.0'",
    ).bind(TENANT).bind(flow).execute(&pool).await.unwrap();
    sqlx::query(
        "WITH members AS (
           INSERT INTO flows(tenant_id,name,definition,package_name,package_member_key,package_release_id,enabled)
           SELECT tenant_id,'Private helper','{}',name,gen_random_uuid(),id,false FROM flow_package_releases
           WHERE tenant_id=$1 AND name='acme/history' AND version='7.0.0'
           UNION ALL SELECT $1,'Draft member',$2::jsonb,'aaa/draft-001',gen_random_uuid(),NULL::uuid,false
           RETURNING *
         ), versions AS (
           INSERT INTO flow_versions(tenant_id,flow_id,version,name,definition,settings)
           SELECT tenant_id,id,1,name,definition,settings FROM members
         )
         INSERT INTO runs(tenant_id,flow_id,trigger,definition,status)
         SELECT tenant_id,id,'subflow',definition,'queued' FROM members WHERE package_release_id IS NOT NULL",
    ).bind(TENANT).bind(graph(8)).execute(&pool).await.unwrap();
    let (page, hidden) = packages::release_page(&pool, TENANT, "", "acme/history", 0, true, "")
        .await
        .unwrap();
    assert_eq!(hidden, 52);
    assert_eq!(
        page.iter()
            .map(|r| r.release.version.as_str())
            .collect::<Vec<_>>(),
        [
            "60.0.0", "8.0.0", "7.0.0", "6.0.0", "5.0.0", "4.0.0", "3.0.0", "2.0.0"
        ]
    );
    let (empty, hidden) = packages::release_page(&pool, TENANT, "", "acme/history", 50, true, "")
        .await
        .unwrap();
    assert!(empty.is_empty());
    assert_eq!(hidden, 52);
    // The only live pin to v8 belongs to a draft created before discard
    // tracking. Discard must remove its usage and leave all other pins alone.
    let legacy = packages::get_draft(&pool, TENANT, "aaa/draft-001")
        .await
        .unwrap();
    assert!(
        !packages::discard_draft(&pool, TENANT, &legacy.package, &legacy.discard_token)
            .await
            .unwrap()
    );
    let (page, hidden) = packages::release_page(&pool, TENANT, "", "acme/history", 0, true, "")
        .await
        .unwrap();
    assert_eq!(hidden, 53);
    assert!(!page.iter().any(|r| r.release.version == "8.0.0"));
    // A draft with a partial pin leaves the affected version visible.
    let mut partial = graph(9);
    partial["nodes"][0]["config"]["target"]["release"]["digest"] = serde_json::Value::Null;
    sqlx::query("UPDATE flows SET definition=$3 WHERE tenant_id=$1 AND id=$2")
        .bind(TENANT)
        .bind(flow)
        .bind(partial)
        .execute(&pool)
        .await
        .unwrap();
    let (page, _) = packages::release_page(&pool, TENANT, "", "acme/history", 0, true, "")
        .await
        .unwrap();
    assert_eq!(page[1].release.version, "9.0.0");
    assert!(
        packages::library_packages(&pool, other, "", "", 0, true)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        packages::library_drafts(&pool, other, "", 0)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        packages::catalog_filtered(&pool, other, "", "acme/history", 0)
            .await
            .unwrap()
            .is_empty()
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn package_icons_are_validated_without_blocking_seeded_ones(pool: PgPool) {
    let name = "acme/icons";
    let draft = |icon: Option<&str>| Draft {
        title: "Icons".into(),
        icon: icon.map(Into::into),
        ..Draft::default()
    };
    let save = |revision, icon| packages::save_draft(&pool, TENANT, name, revision, draft(icon));
    for icon in ["<svg>", "no-such-icon"] {
        assert!(matches!(
            save(0, Some(icon)).await,
            Err(wormation_app::Error::Invalid(_))
        ));
    }
    let saved = save(0, Some("emoji:🚀")).await.unwrap();
    assert_eq!(saved.draft.icon.as_deref(), Some("emoji:🚀"));
    let cleared = save(saved.revision, None).await.unwrap();
    assert_eq!(cleared.draft.icon, None);
    // Digests of releases without an icon must not change.
    assert!(
        serde_json::to_value(&cleared.draft)
            .unwrap()
            .get("icon")
            .is_none()
    );

    sqlx::query("UPDATE flow_packages SET draft = draft || '{\"icon\":\"from-newer-server\"}' WHERE tenant_id = $1 AND name = $2")
        .bind(TENANT)
        .bind(name)
        .execute(&pool)
        .await
        .unwrap();
    save(cleared.revision, Some("from-newer-server"))
        .await
        .unwrap();
}
