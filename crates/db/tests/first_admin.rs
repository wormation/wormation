use wormation_db::{DEFAULT_TENANT_ID, MIGRATOR, MigrationMode, PgPool, migrate, users};

#[sqlx::test(migrations = false)]
#[ignore = "needs Postgres (just test-db)"]
async fn fresh_db_first_admin_is_atomic_and_never_reopens(pool: PgPool) {
    migrate(&pool, MigrationMode::Bootstrap).await.unwrap();
    assert!(users::setup_available(&pool).await.unwrap());
    sqlx::query("UPDATE tenants SET local_login=false")
        .execute(&pool)
        .await
        .unwrap();
    assert!(!users::setup_available(&pool).await.unwrap());
    assert!(
        !users::create_first_from_browser(&pool, "a@example.test", "unused")
            .await
            .unwrap()
    );
    sqlx::query("UPDATE tenants SET local_login=true")
        .execute(&pool)
        .await
        .unwrap();
    let (a, b) = tokio::join!(
        users::create_first_from_browser(&pool, "a@example.test", "unused"),
        users::create_first_from_browser(&pool, "b@example.test", "unused"),
    );
    assert_ne!(a.unwrap(), b.unwrap());
    assert_eq!(users::count(&pool).await.unwrap(), 1);
    assert!(sqlx::query_scalar::<_, bool>(
        "SELECT u.super_admin AND m.role='owner' FROM users u JOIN memberships m ON m.user_id=u.id WHERE m.tenant_id=$1"
    ).bind(DEFAULT_TENANT_ID).fetch_one(&pool).await.unwrap());
    sqlx::query("DELETE FROM users")
        .execute(&pool)
        .await
        .unwrap();
    migrate(&pool, MigrationMode::Bootstrap).await.unwrap();
    assert!(!users::setup_available(&pool).await.unwrap());
    assert!(
        !users::create_first_from_browser(&pool, "c@example.test", "unused")
            .await
            .unwrap()
    );
}

#[sqlx::test(migrations = false)]
#[ignore = "needs Postgres (just test-db)"]
async fn fresh_db_first_admin_empty_upgrade_requires_operator(pool: PgPool) {
    MIGRATOR.run_to(20261218110000, &pool).await.unwrap();
    migrate(&pool, MigrationMode::Bootstrap).await.unwrap();
    assert!(!users::setup_available(&pool).await.unwrap());
    assert!(
        users::create_first(&pool, DEFAULT_TENANT_ID, "a@example.test", "unused")
            .await
            .unwrap()
    );
}

#[sqlx::test(migrations = false)]
#[ignore = "needs Postgres (just test-db)"]
async fn fresh_db_first_admin_rollback_and_cli_creation(pool: PgPool) {
    migrate(&pool, MigrationMode::Bootstrap).await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("INSERT INTO users (tenant_id,email,display_name,password_hash) VALUES ($1,'oidc@example.test','Test','')")
        .bind(DEFAULT_TENANT_ID).execute(&mut *tx).await.unwrap();
    tx.rollback().await.unwrap();
    assert!(users::setup_available(&pool).await.unwrap());
    users::create(&pool, DEFAULT_TENANT_ID, "local@example.test", "", "unused")
        .await
        .unwrap();
    sqlx::query("DELETE FROM users")
        .execute(&pool)
        .await
        .unwrap();
    assert!(!users::setup_available(&pool).await.unwrap());
}
