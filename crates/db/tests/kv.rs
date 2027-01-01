use serde_json::{Value, json};
use wormation_db::{DEFAULT_TENANT_ID as TENANT, PgPool, Uuid, kv, workflow_variables::Error};
use wormation_engine::state::{Condition, KvAction, KvRequest};

fn create(key: &str, value: Value) -> KvRequest {
    KvRequest {
        key: key.into(),
        action: KvAction::Set {
            value,
            ttl: Some(3600),
            preserve_expiry: false,
            condition: Condition::Absent,
        },
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn kv_writes_respect_recovery_freeze_and_tenant_deletion(pool: PgPool) {
    let tenant: Uuid = sqlx::query_scalar(
        "INSERT INTO tenants(slug,name) VALUES ('kv-delete','Other') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    for manual in [true, false] {
        kv::manage(&pool, tenant, manual, create("key", json!(1)))
            .await
            .unwrap();
    }
    let op = wormation_db::recovery::freeze(&pool, tenant, Uuid::new_v4(), &[2; 32], true)
        .await
        .unwrap();
    assert!(matches!(
        kv::manage(&pool, tenant, true, create("blocked", json!(2))).await,
        Err(Error::Storage(_))
    ));
    sqlx::query("UPDATE recovery_operations SET phase='ready' WHERE id=$1")
        .bind(op)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("SELECT remove_recovery_tenant($1,$2)")
        .bind(tenant)
        .bind(op)
        .execute(&pool)
        .await
        .unwrap();
    for manual in [true, false] {
        assert!(
            kv::get(&pool, tenant, manual, "key")
                .await
                .unwrap()
                .is_none()
        );
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn kv_isolation_expiry_and_concurrent_creates(pool: PgPool) {
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO tenants(slug,name) VALUES ('kv-other','Other') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let key = "a_b:1";
    let write = || kv::manage(&pool, TENANT, true, create(key, json!(null)));
    let (a, b) = tokio::join!(write(), write());
    assert!(matches!(
        (&a, &b),
        (Ok(_), Err(Error::KvConflict(1))) | (Err(Error::KvConflict(1)), Ok(_))
    ));
    let revision = a.or(b).unwrap()["revision"].as_str().unwrap().to_string();
    assert!(
        kv::get(&pool, TENANT, true, key)
            .await
            .unwrap()
            .unwrap()
            .value
            .is_null()
    );
    assert!(kv::get(&pool, TENANT, false, key).await.unwrap().is_none());
    for (tenant, test, v) in [(other, true, json!(false)), (TENANT, false, json!(0))] {
        kv::manage(&pool, tenant, test, create(key, v.clone()))
            .await
            .unwrap();
        assert_eq!(
            kv::get(&pool, tenant, test, key)
                .await
                .unwrap()
                .unwrap()
                .value,
            v
        );
    }
    kv::manage(&pool, TENANT, true, create("axb:1", json!("")))
        .await
        .unwrap();
    assert_eq!(
        kv::list(&pool, TENANT, true, "a_", "", 100)
            .await
            .unwrap()
            .len(),
        1
    );
    sqlx::query("UPDATE kv_entries SET expires_at=now() WHERE tenant_id=$1 AND manual AND key=$2")
        .bind(TENANT)
        .bind(key)
        .execute(&pool)
        .await
        .unwrap();
    assert!(kv::get(&pool, TENANT, true, key).await.unwrap().is_none());
    assert!(
        kv::list(&pool, TENANT, true, "a_", "", 100)
            .await
            .unwrap()
            .is_empty()
    );
    write().await.unwrap();
    let stale = KvRequest {
        key: key.into(),
        action: KvAction::Delete(Condition::Revision(revision)),
    };
    assert!(matches!(
        kv::manage(&pool, TENANT, true, stale).await,
        Err(Error::KvConflict(1))
    ));
    assert!(kv::get(&pool, TENANT, true, key).await.unwrap().is_some());
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn kv_last_slot_shared_by_both_modes(pool: PgPool) {
    sqlx::query(
        "INSERT INTO kv_entries(tenant_id,manual,key,value,bytes,writer)
        SELECT $1,true,'key'||n,'0',1,'user' FROM generate_series(1,9999) n",
    )
    .bind(TENANT)
    .execute(&pool)
    .await
    .unwrap();
    let write = |manual| kv::manage(&pool, TENANT, manual, create("last", json!(1)));
    let (a, b) = tokio::join!(write(true), write(false));
    assert!(matches!(
        (a, b),
        (Ok(_), Err(Error::Quota)) | (Err(Error::Quota), Ok(_))
    ));
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM kv_entries WHERE tenant_id=$1")
        .bind(TENANT)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 10000);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn kv_cleanup_and_recreation_preserve_replacement(pool: PgPool) {
    let key = "orders.pageSize";
    kv::manage(&pool, TENANT, true, create(key, json!(0)))
        .await
        .unwrap();
    sqlx::query("UPDATE kv_entries SET expires_at=now() WHERE tenant_id=$1 AND manual AND key=$2")
        .bind(TENANT)
        .bind(key)
        .execute(&pool)
        .await
        .unwrap();
    let keys = [key.to_string()].into();
    assert_eq!(
        kv::snapshot(&pool, TENANT, true, &keys).await.unwrap()[key],
        Value::Null
    );
    let cleanup = async {
        let mut tx = pool.begin().await.unwrap();
        kv::cleanup(&mut tx, TENANT).await.unwrap();
        tx.commit().await.unwrap();
    };
    let (_, created) = tokio::join!(
        cleanup,
        kv::manage(&pool, TENANT, true, create(key, json!(false)))
    );
    let revision = created.unwrap()["revision"].as_str().unwrap().to_string();
    let load = async || kv::get(&pool, TENANT, true, key).await.unwrap().unwrap();
    let before = load().await;
    assert_eq!(before.value, false);
    let update = KvRequest {
        key: key.into(),
        action: KvAction::Set {
            value: json!(""),
            ttl: None,
            preserve_expiry: true,
            condition: Condition::Revision(revision),
        },
    };
    kv::manage(&pool, TENANT, true, update).await.unwrap();
    let after = load().await;
    assert_eq!(after.value, "");
    assert_ne!(before.metadata.revision, after.metadata.revision);
    assert_eq!(before.metadata.expires_at, after.metadata.expires_at);
    assert_eq!(
        kv::snapshot(&pool, TENANT, true, &keys).await.unwrap()[key],
        ""
    );
}
