use std::time::Duration;
use wormation_db::{
    PgPool,
    update_check::{claim_due, get},
};

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn exclusive_update_lease_and_snapshot(pool: PgPool) {
    let age = Duration::from_secs(30);
    let claim = || claim_due(&pool, "a", age, age);
    let (a, b) = tokio::join!(claim(), claim());
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_ne!(a.is_some(), b.is_some());
    a.or(b)
        .unwrap()
        .record_success(&pool, "hash", "snapshot")
        .await
        .unwrap();
    assert!(claim().await.unwrap().is_none());
    let retry = claim_due(&pool, "a", Duration::ZERO, age)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(retry.snapshot.as_deref(), Some("snapshot"));
    retry
        .record_failure(&pool, "offline", Some(chrono::Utc::now() + age))
        .await
        .unwrap();
    assert!(
        claim_due(&pool, "a", Duration::ZERO, age)
            .await
            .unwrap()
            .is_none()
    );
    let state = get(&pool, "a").await.unwrap().unwrap();
    assert_eq!(state.last_error.as_deref(), Some("offline"));
    assert_eq!(state.snapshot.as_deref(), Some("snapshot"));
    assert!(state.succeeded_at.is_some());
    let mirror = claim_due(&pool, "b", age, age).await.unwrap().unwrap();
    assert!(mirror.snapshot.is_none());
    assert!(get(&pool, "a").await.unwrap().is_none());
    let state = get(&pool, "b").await.unwrap().unwrap();
    assert!(state.succeeded_at.is_none() && state.last_error.is_none());
}
