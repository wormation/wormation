use sqlx::{AssertSqlSafe, PgPool, types::Json};
use uuid::Uuid;
use wormation_credentials::{Address, OpenKey, SealedFields};

/// Rebind ciphertext only on a worker holding the matching private key.
/// A failed open leaves the tenant inactive and the original ciphertext intact.
pub(super) async fn reseal(pool: &PgPool, key: &OpenKey) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let pending: Option<(Uuid, Uuid, String, Uuid, Uuid)> = sqlx::query_as(
        "SELECT r.subject,v.source_id,r.category,r.old_id,r.new_id FROM recovery_reseal r
         JOIN recovery_reviews v ON v.subject=r.subject
         WHERE v.activated_at IS NULL AND NOT r.failed AND r.key_id=$1
         LIMIT 1 FOR UPDATE OF r SKIP LOCKED",
    )
    .bind(key.public().id())
    .fetch_optional(&mut *tx)
    .await?;
    let Some((tenant, source, table, old, new)) = pending else {
        return Ok(false);
    };
    if !matches!(
        table.as_str(),
        "credentials" | "oauth_apps" | "secret_managers"
    ) {
        return Err(sqlx::Error::RowNotFound);
    }
    let fields: Json<SealedFields> = sqlx::query_scalar(AssertSqlSafe(format!(
        "SELECT sealed_fields FROM {table} WHERE tenant_id=$1 AND id=$2 AND key_id=$3 FOR UPDATE"
    )))
    .bind(tenant)
    .bind(new)
    .bind(key.public().id())
    .fetch_one(&mut *tx)
    .await?;
    let rebound = key
        .open_fields(
            Address {
                tenant: source,
                credential: old,
            },
            &fields.0,
        )
        .and_then(|clear| {
            key.public().seal_fields(
                Address {
                    tenant,
                    credential: new,
                },
                &clear,
            )
        });
    if let Ok(sealed) = rebound {
        sqlx::query(AssertSqlSafe(format!(
            "UPDATE {table} SET sealed_fields=$3 WHERE tenant_id=$1 AND id=$2"
        )))
        .bind(tenant)
        .bind(new)
        .bind(Json(sealed))
        .execute(&mut *tx)
        .await?;
        sqlx::query("DELETE FROM recovery_reseal WHERE subject=$1 AND category=$2 AND new_id=$3")
            .bind(tenant)
            .bind(table)
            .bind(new)
            .execute(&mut *tx)
            .await?;
    } else {
        sqlx::query(
            "UPDATE recovery_reseal SET failed=true WHERE subject=$1 AND category=$2 AND new_id=$3",
        )
        .bind(tenant)
        .bind(table)
        .bind(new)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(true)
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn recovery_requires_matching_worker_and_rebinds_sealed_fields(pool: PgPool) {
    use super::{CredentialResolver, Resolver, Services};
    use wormation_credentials::SecretFields;
    use wormation_db::{DEFAULT_TENANT_ID as source, recovery};
    use wormation_recovery::{restore, snapshot};
    let owner: Uuid = sqlx::query_scalar(
        "INSERT INTO users(tenant_id,email,password_hash,super_admin)
        VALUES($1,'admin@example.test','unused',true) RETURNING id",
    )
    .bind(source)
    .fetch_one(&pool)
    .await
    .unwrap();
    let key = OpenKey::generate();
    let id = Uuid::new_v4();
    let fields = SecretFields::from_strings([("token".into(), "recovery-sentinel".into())].into());
    let sealed = key
        .public()
        .seal_fields(
            Address {
                tenant: source,
                credential: id,
            },
            &fields,
        )
        .unwrap();
    sqlx::query(
        "INSERT INTO credentials(tenant_id,id,name,type,key_id,sealed_fields,public_meta)
        VALUES($1,$2,'test','httpBearer',$3,$4,'{\"origin\":\"https://example.test\"}')",
    )
    .bind(source)
    .bind(id)
    .bind(key.public().id())
    .bind(Json(sealed))
    .execute(&pool)
    .await
    .unwrap();
    let root = tempfile::tempdir().unwrap();
    let op = recovery::freeze(&pool, source, owner, &[5; 32], false)
        .await
        .unwrap();
    snapshot::backup(
        pool.clone(),
        source,
        op,
        root.path().to_owned(),
        [4; 32].into(),
    )
    .await
    .unwrap();
    let file = root.path().join(format!("{op}.wormation-backup"));
    let (_, digest, _) = restore::inspect(&file, &[4; 32], file.metadata().unwrap().len()).unwrap();
    let dest = restore::Destination {
        owner,
        name: "Restored",
        slug: "restored",
        expected: &digest,
    };
    let mut tx = pool.begin().await.unwrap();
    let tenant = restore::apply(&mut tx, &file, &[4; 32], dest)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let services = Services::new(Default::default(), Default::default());
    let resolver = Resolver {
        tenant,
        pool: &pool,
        key: Some(&key),
        services: &services,
    };
    assert!(resolver.resolve(id).await.is_err());
    assert!(!reseal(&pool, &OpenKey::generate()).await.unwrap());
    assert!(reseal(&pool, &key).await.unwrap());
    assert!(!reseal(&pool, &key).await.unwrap());
    let restored = resolver.resolve(id).await.unwrap();
    assert_eq!(restored.secrets.get("token"), Some("recovery-sentinel"));
}
