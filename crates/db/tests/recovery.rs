use wormation_db::{DEFAULT_TENANT_ID as TENANT, PgPool, Uuid, recovery};

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn deleting_table_only_tenant_preserves_identities_and_fails_closed(pool: PgPool) {
    use wormation_db::internal_tables::{SchemaEdit, update_schema};
    let target: Uuid =
        sqlx::query_scalar("INSERT INTO tenants(slug,name) VALUES ('trial','Trial') RETURNING id")
            .fetch_one(&pool)
            .await
            .unwrap();
    let user:Uuid=sqlx::query_scalar("INSERT INTO users(tenant_id,email,password_hash) VALUES($1,'shared@example.test','unused') RETURNING id")
        .bind(target).fetch_one(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO memberships(tenant_id,user_id,role) VALUES($1,$2,'owner'),($3,$2,'owner')",
    )
    .bind(target)
    .bind(user)
    .bind(TENANT)
    .execute(&pool)
    .await
    .unwrap();
    update_schema(
        &pool,
        target,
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
    sqlx::query("SELECT record_ai_totals($1,NULL,'assistant',$2,'OpenAI','historical',1,0,10,2,0)")
        .bind(target)
        .bind(Uuid::new_v4())
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("CREATE VIEW tenant_trial.unexpected AS SELECT 1")
        .execute(&pool)
        .await
        .unwrap();
    let id = recovery::freeze(&pool, target, user, &[1; 32], true)
        .await
        .unwrap();
    sqlx::query("UPDATE recovery_operations SET phase='ready',preview='{\"skip\":\"no_credentials_or_flows\"}' WHERE id=$1")
        .bind(id).execute(&pool).await.unwrap();
    let remove = "SELECT remove_recovery_tenant($1,$2)";
    assert!(
        sqlx::query(remove)
            .bind(target)
            .bind(id)
            .execute(&pool)
            .await
            .is_err()
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM internal_tables WHERE tenant_id=$1")
            .bind(target)
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
    sqlx::query("DROP VIEW tenant_trial.unexpected")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(remove)
        .bind(target)
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM ai_usage_daily WHERE tenant_id=$1)"
        )
        .bind(target)
        .fetch_one(&pool)
        .await
        .unwrap()
    );
    assert_eq!(
        sqlx::query_scalar::<_, Uuid>("SELECT tenant_id FROM memberships WHERE user_id=$1")
            .bind(user)
            .fetch_one(&pool)
            .await
            .unwrap(),
        TENANT
    );
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT to_regnamespace('tenant_trial') IS NULL")
            .fetch_one(&pool)
            .await
            .unwrap()
    );
    assert!(
        sqlx::query(remove)
            .bind(target)
            .bind(id)
            .execute(&pool)
            .await
            .is_err()
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn freeze_drains_writers_isolates_tenants_and_fences_old_tasks(pool: PgPool) {
    let actor = Uuid::new_v4();
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO tenants(slug,name) VALUES ('another','Another') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let update = "UPDATE tenants SET name='Updated' WHERE id=$1";
    let mut writer = pool.begin().await.unwrap();
    sqlx::query(update)
        .bind(TENANT)
        .execute(&mut *writer)
        .await
        .unwrap();
    let acquire = recovery::freeze(&pool, TENANT, actor, &[1; 32], false);
    tokio::pin!(acquire);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), &mut acquire)
            .await
            .is_err()
    );
    writer.commit().await.unwrap();
    let first = acquire.await.unwrap();
    sqlx::query(update)
        .bind(other)
        .execute(&pool)
        .await
        .unwrap();
    let err = sqlx::query(update)
        .bind(TENANT)
        .execute(&pool)
        .await
        .unwrap_err();
    assert_eq!(
        err.as_database_error().unwrap().code().as_deref(),
        Some("55P03")
    );
    assert!(matches!(
        recovery::freeze(&pool, TENANT, actor, &[1; 32], true).await,
        Err(recovery::GateError::Busy)
    ));
    sqlx::query("UPDATE recovery_gates SET deadline=now() WHERE subject=$1")
        .bind(TENANT)
        .execute(&pool)
        .await
        .unwrap();
    let second = recovery::freeze(&pool, TENANT, actor, &[1; 32], true)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    recovery::release(&mut tx, TENANT, first).await.unwrap();
    assert!(recovery::lock_gate(&mut tx, TENANT, first).await.is_err());
    recovery::lock_gate(&mut tx, TENANT, second).await.unwrap();
    recovery::release(&mut tx, TENANT, second).await.unwrap();
    tx.commit().await.unwrap();
    sqlx::query(update)
        .bind(TENANT)
        .execute(&pool)
        .await
        .unwrap();
}
