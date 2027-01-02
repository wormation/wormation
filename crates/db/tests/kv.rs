use serde_json::{Value, json};
use wormation_db::{DEFAULT_TENANT_ID as TENANT, PgPool, Uuid, kv, workflow_variables::Error};
use wormation_engine::state::{Condition, KvAction, KvRequest, KvType};

const V085: i64 = 20270101140000;

#[sqlx::test(migrations = false)]
#[ignore = "needs Postgres (just test-db)"]
async fn fresh_db_v085_kv_upgrade_preserves_data_and_unfinished_runs(pool: PgPool) {
    wormation_db::MIGRATOR.run_to(V085, &pool).await.unwrap();
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO tenants(slug,name) VALUES ('another','Another') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO kv_entries(tenant_id,manual,key,value,bytes,writer,expires_at) VALUES
        ($1,true,'both','1',1,'user',now()+interval '2 days'),($1,false,'both','2',1,'workflow',now()+interval '1 day'),
        ($1,true,'only','null',4,'user',NULL),($1,false,'only','3',1,'user',now()),
        ($1,false,'live','4',1,'user',NULL),($1,true,'expired','5',1,'user',now()),
        ($2,true,'both','\"2028-02-29\"',12,'workflow',NULL)")
        .bind(TENANT).bind(other).execute(&pool).await.unwrap();
    let before: Vec<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(k)-'manual' FROM kv_entries k WHERE expires_at IS NULL OR expires_at>now()
         ORDER BY tenant_id,key,manual",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    sqlx::query(
        "WITH f AS (
            INSERT INTO flows(tenant_id,name,definition) VALUES ($1,'Read KV',$2)
            RETURNING id,name,definition
        ), draft AS (
            INSERT INTO flow_versions(tenant_id,flow_id,version,name,definition,settings)
            SELECT $1,id,1,name,definition,'{}' FROM f
        )
        INSERT INTO runs(tenant_id,flow_id,trigger,mode,input,definition,status,run_after,internal_table_access)
        SELECT $1,id,'manual','manual','{}',definition,s::run_status,now()+interval '1 day',access
        FROM f CROSS JOIN (VALUES ('waiting',0),('running',3),('queued',6)) states(s,access)")
        .bind(TENANT)
        .bind(json!({"nodes":[{"type":"core.set","config":{"value":"{{ kv('only') }}"}}]}))
        .execute(&pool).await.unwrap();
    let runs = async || {
        sqlx::query_scalar::<_, Value>(
            "SELECT to_jsonb(r) FROM runs r WHERE tenant_id=$1 ORDER BY id",
        )
        .bind(TENANT)
        .fetch_all(&pool)
        .await
        .unwrap()
    };
    let pending = runs().await;
    assert_eq!(pending.len(), 3);
    for mode in [
        wormation_db::MigrationMode::Bootstrap,
        wormation_db::MigrationMode::SchemaOnly,
    ] {
        wormation_db::migrate(&pool, mode).await.unwrap();
        assert_eq!(runs().await, pending);
    }
    let after: Vec<Value> = sqlx::query_scalar(
        "SELECT body FROM (
            SELECT tenant_id,key,false AS archived,to_jsonb(k)-'temporal_kind' AS body FROM kv_entries k
            UNION ALL SELECT tenant_id,key,true,to_jsonb(c) FROM kv_upgrade_conflicts c
        ) rows ORDER BY tenant_id,key,archived")
        .fetch_all(&pool).await.unwrap();
    assert_eq!(before, after);
    let kept = kv::get(&pool, TENANT, "both").await.unwrap().unwrap();
    assert_eq!(kept.value, 2);
    let promoted = kv::get(&pool, other, "both").await.unwrap().unwrap();
    assert_eq!(promoted.value, "2028-02-29");
    assert_eq!(promoted.metadata.kind, "string");
    assert!(
        kv::get(&pool, TENANT, "only")
            .await
            .unwrap()
            .unwrap()
            .value
            .is_null()
    );
    assert_eq!(kv::list(&pool, TENANT, "", "", 100).await.unwrap().len(), 3);
    sqlx::query("UPDATE kv_entries SET expires_at=now() WHERE tenant_id=$1 AND key='both'")
        .bind(TENANT)
        .execute(&pool)
        .await
        .unwrap();
    assert!(kv::get(&pool, TENANT, "both").await.unwrap().is_none());
}

#[sqlx::test(migrations = false)]
#[ignore = "needs Postgres (just test-db)"]
async fn fresh_db_v085_kv_upgrade_respects_interrupted_backup(pool: PgPool) {
    wormation_db::MIGRATOR.run_to(V085, &pool).await.unwrap();
    sqlx::query(
        "INSERT INTO kv_entries(tenant_id,manual,key,value,bytes,writer)
                 VALUES ($1,true,'pair','1',1,'user'),($1,false,'pair','2',1,'user')",
    )
    .bind(TENANT)
    .execute(&pool)
    .await
    .unwrap();
    let op = wormation_db::recovery::freeze(&pool, TENANT, Uuid::new_v4(), &[2; 32], false)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE recovery_gates SET deadline=clock_timestamp()+interval '500 milliseconds'
                 WHERE operation=$1",
    )
    .bind(op)
    .execute(&pool)
    .await
    .unwrap();
    wormation_db::migrate(&pool, wormation_db::MigrationMode::Bootstrap)
        .await
        .unwrap();
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT deadline<=clock_timestamp() FROM recovery_gates WHERE operation=$1"
        )
        .bind(op)
        .fetch_one(&pool)
        .await
        .unwrap()
    );
    assert_eq!(
        kv::get(&pool, TENANT, "pair").await.unwrap().unwrap().value,
        2
    );
}

#[sqlx::test(migrations = false)]
#[ignore = "needs Postgres (just test-db)"]
async fn fresh_db_v085_kv_upgrade_rolls_back_and_retries(pool: PgPool) {
    wormation_db::MIGRATOR.run_to(V085, &pool).await.unwrap();
    sqlx::query(
        "INSERT INTO kv_entries(tenant_id,manual,key,value,bytes,writer)
                 VALUES ($1,true,'pair','1',1,'user'),($1,false,'pair','2',1,'user')",
    )
    .bind(TENANT)
    .execute(&pool)
    .await
    .unwrap();
    // Force the final DROP COLUMN to fail after moving the Test copy.
    sqlx::query("CREATE VIEW dependent_view AS SELECT manual FROM kv_entries")
        .execute(&pool)
        .await
        .unwrap();
    let upgrade = || wormation_db::migrate(&pool, wormation_db::MigrationMode::Bootstrap);
    assert!(
        upgrade()
            .await
            .unwrap_err()
            .to_string()
            .contains("20270102120200")
    );
    let rolled_back: bool = sqlx::query_scalar(
        "SELECT to_regclass('kv_upgrade_conflicts') IS NULL
            AND (SELECT count(*) FROM kv_entries WHERE tenant_id=$1)=2
            AND NOT EXISTS (SELECT FROM _sqlx_migrations WHERE version=20270102120200)",
    )
    .bind(TENANT)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(rolled_back);
    sqlx::query("DROP VIEW dependent_view")
        .execute(&pool)
        .await
        .unwrap();
    upgrade().await.unwrap();
    assert_eq!(
        kv::get(&pool, TENANT, "pair").await.unwrap().unwrap().value,
        2
    );
    let archived: Value = sqlx::query_scalar(
        "SELECT value FROM kv_upgrade_conflicts WHERE tenant_id=$1 AND key='pair'",
    )
    .bind(TENANT)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(archived, 1);
}

async fn preview(pool: &PgPool, version: i64) {
    let old = sqlx::migrate!("./preview-migrations");
    sqlx::migrate::Migrator::with_migrations(
        wormation_db::MIGRATOR
            .iter()
            .filter(|m| m.version <= V085)
            .chain(old.iter())
            .cloned()
            .collect(),
    )
    .run_to(version, pool)
    .await
    .unwrap();
}

#[sqlx::test(migrations = false)]
#[ignore = "needs Postgres (just test-db)"]
async fn fresh_db_kv_upgrade_from_paused_preview(pool: PgPool) {
    preview(&pool, 20270102120000).await;
    sqlx::query(
        "INSERT INTO kv_entries(tenant_id,manual,key,value,bytes,writer)
                 VALUES ($1,true,'foo','\"bar\"',5,'user')",
    )
    .bind(TENANT)
    .execute(&pool)
    .await
    .unwrap();
    wormation_db::migrate(&pool, wormation_db::MigrationMode::Bootstrap)
        .await
        .unwrap();
    assert_eq!(
        kv::get(&pool, TENANT, "foo").await.unwrap().unwrap().value,
        "bar"
    );
}

#[sqlx::test(migrations = false)]
#[ignore = "needs Postgres (just test-db)"]
async fn fresh_db_kv_upgrade_from_shared_preview_keeps_temporal_tags(pool: PgPool) {
    preview(&pool, 20270102120100).await;
    sqlx::query(
        "INSERT INTO kv_entries(tenant_id,key,value,bytes,writer,temporal_kind)
                 VALUES ($1,'day','\"2028-02-29\"',12,'user','date')",
    )
    .bind(TENANT)
    .execute(&pool)
    .await
    .unwrap();
    for _ in 0..2 {
        wormation_db::migrate(&pool, wormation_db::MigrationMode::Bootstrap)
            .await
            .unwrap();
        assert_eq!(
            kv::get(&pool, TENANT, "day")
                .await
                .unwrap()
                .unwrap()
                .metadata
                .kind,
            "date"
        );
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn temporal_kv_keeps_tags_and_rejects_invalid_values(pool: PgPool) {
    for (key, kind, valid, invalid) in [
        ("date", KvType::Date, "2028-02-29", "2027-02-29"),
        (
            "datetime",
            KvType::Datetime,
            "2028-02-29T12:34:56.123456",
            "2028-02-29T12:34:56Z",
        ),
    ] {
        let set = |value_type, value: &str| KvRequest {
            key: key.into(),
            action: KvAction::Set {
                value_type,
                value: json!(value),
                condition: Condition::Always,
                ttl: None,
                preserve_expiry: false,
            },
        };
        kv::manage(&pool, TENANT, set(kind, valid)).await.unwrap();
        assert!(matches!(
            kv::manage(&pool, TENANT, set(kind, invalid)).await,
            Err(Error::KvValue(1, _))
        ));
        let entry = kv::get(&pool, TENANT, key).await.unwrap().unwrap();
        assert_eq!(entry.metadata.kind, key);
        assert_eq!(entry.value, valid);
        kv::manage(&pool, TENANT, set(KvType::Text, valid))
            .await
            .unwrap();
        assert_eq!(
            kv::get(&pool, TENANT, key)
                .await
                .unwrap()
                .unwrap()
                .metadata
                .kind,
            "string"
        );
    }
}

fn create(key: &str, value: Value) -> KvRequest {
    KvRequest {
        key: key.into(),
        action: KvAction::Set {
            value_type: wormation_engine::state::KvType::Auto,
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
    kv::manage(&pool, tenant, create("key", json!(1)))
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO kv_upgrade_conflicts(tenant_id,key,value,bytes,revision,updated_at,writer)
                 VALUES ($1,'key','2',1,gen_random_uuid(),now(),'user')",
    )
    .bind(tenant)
    .execute(&pool)
    .await
    .unwrap();
    let op = wormation_db::recovery::freeze(&pool, tenant, Uuid::new_v4(), &[2; 32], true)
        .await
        .unwrap();
    assert!(matches!(
        kv::manage(&pool, tenant, create("blocked", json!(2))).await,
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
    assert!(kv::get(&pool, tenant, "key").await.unwrap().is_none());
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM kv_upgrade_conflicts WHERE tenant_id=$1)"
        )
        .bind(tenant)
        .fetch_one(&pool)
        .await
        .unwrap()
    );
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
    let write = || kv::manage(&pool, TENANT, create(key, json!(null)));
    let (a, b) = tokio::join!(write(), write());
    assert!(matches!(
        (&a, &b),
        (Ok(_), Err(Error::KvConflict(1))) | (Err(Error::KvConflict(1)), Ok(_))
    ));
    let revision = a.or(b).unwrap()["revision"].as_str().unwrap().to_string();
    assert!(
        kv::get(&pool, TENANT, key)
            .await
            .unwrap()
            .unwrap()
            .value
            .is_null()
    );

    {
        let (tenant, v) = (other, json!(false));
        kv::manage(&pool, tenant, create(key, v.clone()))
            .await
            .unwrap();
        assert_eq!(kv::get(&pool, tenant, key).await.unwrap().unwrap().value, v);
    }
    kv::manage(&pool, TENANT, create("axb:1", json!("")))
        .await
        .unwrap();
    assert_eq!(
        kv::list(&pool, TENANT, "a_", "", 100).await.unwrap().len(),
        1
    );
    sqlx::query("UPDATE kv_entries SET expires_at=now() WHERE tenant_id=$1 AND key=$2")
        .bind(TENANT)
        .bind(key)
        .execute(&pool)
        .await
        .unwrap();
    assert!(kv::get(&pool, TENANT, key).await.unwrap().is_none());
    assert!(
        kv::list(&pool, TENANT, "a_", "", 100)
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
        kv::manage(&pool, TENANT, stale).await,
        Err(Error::KvConflict(1))
    ));
    assert!(kv::get(&pool, TENANT, key).await.unwrap().is_some());
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn kv_concurrent_creates_compete_for_last_slot(pool: PgPool) {
    sqlx::query(
        "INSERT INTO kv_entries(tenant_id,key,value,bytes,writer)
        SELECT $1,'key'||n,'0',1,'user' FROM generate_series(1,9999) n",
    )
    .bind(TENANT)
    .execute(&pool)
    .await
    .unwrap();
    let write = |name| kv::manage(&pool, TENANT, create(name, json!(1)));
    let (a, b) = tokio::join!(write("last"), write("other"));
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
    kv::manage(&pool, TENANT, create(key, json!(0)))
        .await
        .unwrap();
    sqlx::query("UPDATE kv_entries SET expires_at=now() WHERE tenant_id=$1 AND key=$2")
        .bind(TENANT)
        .bind(key)
        .execute(&pool)
        .await
        .unwrap();
    let keys = [key.to_string()].into();
    assert_eq!(
        kv::snapshot(&pool, TENANT, &keys).await.unwrap()[key],
        Value::Null
    );
    let cleanup = async {
        let mut tx = pool.begin().await.unwrap();
        kv::cleanup(&mut tx, TENANT).await.unwrap();
        tx.commit().await.unwrap();
    };
    let (_, created) = tokio::join!(
        cleanup,
        kv::manage(&pool, TENANT, create(key, json!(false)))
    );
    let revision = created.unwrap()["revision"].as_str().unwrap().to_string();
    let load = async || kv::get(&pool, TENANT, key).await.unwrap().unwrap();
    let before = load().await;
    assert_eq!(before.value, false);
    let update = KvRequest {
        key: key.into(),
        action: KvAction::Set {
            value_type: wormation_engine::state::KvType::Auto,
            value: json!(""),
            ttl: None,
            preserve_expiry: true,
            condition: Condition::Revision(revision),
        },
    };
    kv::manage(&pool, TENANT, update).await.unwrap();
    let after = load().await;
    assert_eq!(after.value, "");
    assert_ne!(before.metadata.revision, after.metadata.revision);
    assert_eq!(before.metadata.expires_at, after.metadata.expires_at);
    assert_eq!(kv::snapshot(&pool, TENANT, &keys).await.unwrap()[key], "");
}
