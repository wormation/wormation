use serde_json::{Value, json};
use wormation_app::{
    Error, bundles,
    environments::{self, Access, VariableChange},
};
use wormation_db::{
    DEFAULT_TENANT_ID as TENANT, MIGRATOR, PgPool, Uuid,
    environments::Variable,
    flows::{self, Save},
    queue::{self, RunMode, Start},
    retention::FlowSettings,
};
use wormation_engine::FlowDefinition;

async fn save_flow(pool: &PgPool, id: Option<Uuid>, environment: &str) -> Uuid {
    flows::save(
        pool,
        TENANT,
        Save {
            id,
            name: "Environment fixture",
            definition: &FlowDefinition::default(),
            enabled: true,
            settings: Some(&FlowSettings {
                environment: Some(environment.into()),
                ..FlowSettings::default()
            }),
            credentials: &[],
            registrations: &[],
        },
    )
    .await
    .unwrap()
    .unwrap()
    .id
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn protection_is_checked_under_the_write_lock(pool: PgPool) {
    let other: Uuid =
        sqlx::query_scalar("INSERT INTO tenants (slug,name) VALUES ('other','Other') RETURNING id")
            .fetch_one(&pool)
            .await
            .unwrap();
    environments::create(&pool, other, None, "foreign", false)
        .await
        .unwrap();
    save_flow(&pool, None, "draft_only").await;
    environments::create(&pool, TENANT, None, "prod", true)
        .await
        .unwrap();
    environments::create(&pool, TENANT, None, "qa", false)
        .await
        .unwrap();
    let write = |tenant, access, name: &str, mode| {
        environments::change(
            &pool,
            tenant,
            None,
            access,
            Variable::new(name.into(), "region".into(), json!("west")),
            mode,
        )
    };
    for name in ["prod", "missing", "draft_only", "foreign", "default"] {
        for mode in [
            VariableChange::Create,
            VariableChange::Upsert,
            VariableChange::Remove,
        ] {
            assert!(matches!(
                write(TENANT, Access::Editor, name, mode).await,
                Err(Error::Permission(_))
            ));
        }
    }
    let entries = environments::catalog(&pool, TENANT, Access::Editor)
        .await
        .unwrap();
    assert_eq!(
        entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
        ["default", "draft_only", "prod", "qa"]
    );
    assert!(!entries[1].registered && !entries[1].can_write);
    assert!(entries[2].protected && !entries[2].can_write);
    assert!(entries[3].registered && entries[3].can_write);
    write(other, Access::Editor, "default", VariableChange::Create)
        .await
        .unwrap();
    write(TENANT, Access::Admin, "prod", VariableChange::Create)
        .await
        .unwrap();
    assert!(matches!(
        write(TENANT, Access::ReadOnly, "qa", VariableChange::Create).await,
        Err(Error::Permission(_))
    ));
    let mut tx = pool.begin().await.unwrap();
    wormation_db::environments::lock(&mut tx, TENANT)
        .await
        .unwrap();
    wormation_db::environments::set_protection(&mut tx, TENANT, "qa", true)
        .await
        .unwrap();
    let pending = write(TENANT, Access::Editor, "qa", VariableChange::Create);
    tokio::pin!(pending);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), &mut pending)
            .await
            .is_err()
    );
    tx.commit().await.unwrap();
    assert!(matches!(pending.await, Err(Error::Permission(_))));
    assert_eq!(
        environments::values(&pool, TENANT, Some("qa"))
            .await
            .unwrap(),
        json!({})
    );
    environments::set_protection(&pool, TENANT, None, "qa", false)
        .await
        .unwrap();
    write(TENANT, Access::Editor, "qa", VariableChange::Create)
        .await
        .unwrap();
    write(TENANT, Access::Editor, "qa", VariableChange::Remove)
        .await
        .unwrap();
    write(TENANT, Access::Editor, "qa", VariableChange::Create)
        .await
        .unwrap();
    let mut import = pool.begin().await.unwrap();
    bundles::write_variables(
        &mut import,
        TENANT,
        "prod",
        [("region".into(), json!("east"))].into(),
    )
    .await
    .unwrap();
    import.commit().await.unwrap();
    assert!(matches!(
        write(TENANT, Access::Editor, "prod", VariableChange::Remove).await,
        Err(Error::Permission(_))
    ));
    assert_eq!(
        environments::values(&pool, TENANT, Some("prod"))
            .await
            .unwrap(),
        json!({"region":"east"})
    );
}

#[sqlx::test(migrations = false)]
#[ignore = "needs Postgres (just test-db)"]
async fn fresh_db_environment_catalog_backfills_current_references(pool: PgPool) {
    MIGRATOR.run_to(20261212020000, &pool).await.unwrap();
    sqlx::query(
        "INSERT INTO environment_variables (tenant_id, environment, name, value)
         VALUES ($1, 'variables_only', 'region', 'null')",
    )
    .bind(TENANT)
    .execute(&pool)
    .await
    .unwrap();
    // Seed the historical schema without calling current flow repository code.
    let flow: Uuid = sqlx::query_scalar(
        "WITH flow AS (
             INSERT INTO flows (tenant_id, name, definition, enabled, settings, draft_version, published_version)
             VALUES ($1, 'Environment fixture', $2, true, '{\"environment\":\"draft_only\"}', 3, 1)
             RETURNING id, name
         ), versions AS (
             INSERT INTO flow_versions (tenant_id, flow_id, version, name, definition, settings)
             SELECT $1, flow.id, v.version, flow.name, $2, jsonb_build_object('environment', v.environment)
             FROM flow CROSS JOIN (VALUES (1, 'published_only'), (2, 'history_only'), (3, 'draft_only')) v(version, environment)
         )
         SELECT id FROM flow",
    )
    .bind(TENANT)
    .bind(sqlx::types::Json(FlowDefinition::default()))
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO git_sync_config (tenant_id, repository_url, branch, credential_id, environment)
         VALUES ($1, 'https://example.invalid/repo', 'main', gen_random_uuid(), 'git_only')",
    )
    .bind(TENANT)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO flow_package_releases
           (tenant_id, name, version, digest, major, minor, patch, summary, artifact,
            environment, variables, deprecated, is_test, removed)
         VALUES
           ($1, 'acme/package', '1.0.0', 'a', 1, 0, 0, '{}', '{}', 'package_only', '{}', false, false, false),
           ($1, 'acme/package', '2.0.0', 'b', 2, 0, 0, '{}', '{}', 'temporary', '{}', false, true, false),
           ($1, 'acme/package', '3.0.0', 'c', 3, 0, 0, '{}', '{}', 'removed', '{}', true, false, true)",
    )
    .bind(TENANT)
    .execute(&pool)
    .await
    .unwrap();

    MIGRATOR.run(&pool).await.unwrap();
    let registered: Vec<String> =
        sqlx::query_scalar("SELECT name FROM environments WHERE tenant_id = $1 ORDER BY name")
            .bind(TENANT)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        registered,
        [
            "default",
            "draft_only",
            "git_only",
            "package_only",
            "published_only",
            "variables_only"
        ]
    );
    assert!(
        environments::catalog(&pool, TENANT, Access::Editor)
            .await
            .unwrap()
            .iter()
            .all(|e| e.protected && !e.can_write)
    );
    assert_eq!(
        environments::values(&pool, TENANT, Some("variables_only"))
            .await
            .unwrap(),
        json!({"region": null})
    );
    save_flow(&pool, Some(flow), "legacy_client").await;
    let names = environments::list(&pool, TENANT).await.unwrap();
    assert_eq!(names.first().unwrap(), "default");
    assert!(names.iter().any(|name| name == "legacy_client"));
    assert!(names.iter().any(|name| name == "draft_only"));
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn environment_writes_are_tenant_scoped_atomic_and_keep_run_snapshots(pool: PgPool) {
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO tenants (slug, name) VALUES ('other', 'Other') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let (a, b) = tokio::join!(
        environments::create(&pool, TENANT, None, "qa", false),
        environments::create(&pool, TENANT, None, "qa", false)
    );
    assert!(a.is_ok() || b.is_ok());
    assert!(matches!(a.and(b), Err(Error::AlreadyExists(_))));
    assert_eq!(
        environments::list(&pool, TENANT).await.unwrap(),
        ["default", "qa"]
    );
    assert_eq!(environments::list(&pool, other).await.unwrap(), ["default"]);

    let variable =
        |environment: &str, value| Variable::new(environment.into(), "region".into(), value);
    let (a, b) = tokio::join!(
        environments::change(
            &pool,
            TENANT,
            None,
            Access::Editor,
            variable("qa", json!(1)),
            VariableChange::Create
        ),
        environments::change(
            &pool,
            TENANT,
            None,
            Access::Editor,
            variable("qa", json!(1)),
            VariableChange::Create
        )
    );
    assert!(a.is_ok() || b.is_ok());
    assert!(matches!(a.and(b), Err(Error::AlreadyExists(_))));
    assert!(
        environments::list_variables(&pool, other, Some("qa"))
            .await
            .unwrap()
            .is_empty()
    );

    let mut import = pool.begin().await.unwrap();
    assert!(
        bundles::write_variables(
            &mut import,
            TENANT,
            "rollback_only",
            [
                ("a_valid".into(), json!(true)),
                ("z.invalid".into(), json!(1))
            ]
            .into(),
        )
        .await
        .is_err()
    );
    import.rollback().await.unwrap();
    assert_eq!(
        environments::list(&pool, TENANT).await.unwrap(),
        ["default", "qa"]
    );

    let mut import = pool.begin().await.unwrap();
    bundles::write_variables(
        &mut import,
        TENANT,
        "production",
        [("region".into(), json!(10))].into(),
    )
    .await
    .unwrap();
    import.commit().await.unwrap();
    let flow = save_flow(&pool, None, "production").await;
    save_flow(&pool, Some(flow), "qa").await;
    let enqueue = |mode| {
        queue::enqueue(
            &pool,
            TENANT,
            flow,
            Start::new("test", mode),
            &Value::Null,
            None,
        )
    };
    let production = enqueue(RunMode::Trigger).await.unwrap().unwrap();
    let original = enqueue(RunMode::Manual).await.unwrap().unwrap();
    environments::change(
        &pool,
        TENANT,
        None,
        Access::Editor,
        variable("qa", json!(2)),
        VariableChange::Upsert,
    )
    .await
    .unwrap();
    let updated = enqueue(RunMode::Manual).await.unwrap().unwrap();
    for (run, value) in [(production, 10), (original, 1), (updated, 2)] {
        let variables: sqlx::types::Json<Value> =
            sqlx::query_scalar("SELECT variables FROM runs WHERE tenant_id = $1 AND id = $2")
                .bind(TENANT)
                .bind(run)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(variables.0, json!({"region": value}));
    }

    environments::change(
        &pool,
        TENANT,
        None,
        Access::Editor,
        variable("qa", Value::Null),
        VariableChange::Remove,
    )
    .await
    .unwrap();
    assert_eq!(
        environments::list(&pool, TENANT).await.unwrap(),
        ["default", "production", "qa"]
    );
    let all = environments::list_variables(&pool, TENANT, None)
        .await
        .unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].environment, "production");
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn variable_limits_allow_editing_at_capacity(pool: PgPool) {
    let mut import = pool.begin().await.unwrap();
    bundles::write_variables(
        &mut import,
        TENANT,
        "full",
        (0..128).map(|i| (format!("key_{i}"), json!(i))).collect(),
    )
    .await
    .unwrap();
    import.commit().await.unwrap();

    let variable = |name: &str, value| Variable::new("full".into(), name.into(), value);
    assert!(matches!(
        environments::change(
            &pool,
            TENANT,
            None,
            Access::Editor,
            variable("new_key", Value::Null),
            VariableChange::Create
        )
        .await,
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        environments::change(
            &pool,
            TENANT,
            None,
            Access::Editor,
            variable("key_0", json!("x".repeat(4095))),
            VariableChange::Upsert
        )
        .await,
        Err(Error::Invalid(_))
    ));
    assert_eq!(
        environments::values(&pool, TENANT, Some("full"))
            .await
            .unwrap()["key_0"],
        0
    );
    environments::change(
        &pool,
        TENANT,
        None,
        Access::Editor,
        variable("key_0", Value::Null),
        VariableChange::Upsert,
    )
    .await
    .unwrap();
    let values = environments::values(&pool, TENANT, Some("full"))
        .await
        .unwrap();
    assert_eq!(values.as_object().unwrap().len(), 128);
    assert!(values["key_0"].is_null());
}
