use wormation_db::{DEFAULT_TENANT_ID as TENANT, PgPool, Uuid, recovery};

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
