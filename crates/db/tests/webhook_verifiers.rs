use chrono::Utc;
use wormation_credentials::{Address, OpenKey, SecretFields};
use wormation_db::secret_managers::{Binding, Bindings, Connection, Manager};
use wormation_db::webhook_verifiers;
use wormation_db::{
    DEFAULT_TENANT_ID, PgPool, Uuid, credential_jobs, credentials, secret_managers, users,
};

async fn managed_webhook(pool: &PgPool) -> (Address, Uuid, OpenKey) {
    let tenant = DEFAULT_TENANT_ID;
    let user = users::create(pool, tenant, "webhook@example.invalid", "Webhook", "unused")
        .await
        .unwrap();
    let key = OpenKey::generate();
    let manager_id = Uuid::new_v4();
    secret_managers::save(
        pool,
        tenant,
        &Connection {
            config: Manager {
                id: manager_id,
                name: "Fixture".into(),
                provider: "openbao".into(),
                origin: "https://vault.example.invalid".into(),
                mount: "secret".into(),
                auth_mount: String::new(),
                revision: 0,
                checked_at: None,
                result: None,
            },
            key_id: key.public().id(),
            sealed_fields: sqlx::types::Json(Default::default()),
        },
    )
    .await
    .unwrap()
    .unwrap();
    let address = Address {
        tenant,
        credential: Uuid::new_v4(),
    };
    let managed = Bindings::from([(
        "token".to_string(),
        Binding::Draft {
            manager_id,
            path: "webhooks/orders".into(),
            key: "token".into(),
            label: "Orders webhook".into(),
        },
    )]);
    let metadata = credentials::create_with_sources_and_app(
        pool,
        credentials::Create {
            address,
            owner: user.id,
            name: "Orders webhook",
            kind: "webhookBearer",
            key_id: &key.public().id(),
            sealed_fields: &Default::default(),
            public_meta: &Default::default(),
            inbound_verifier: None,
        },
        &Default::default(),
        &managed,
        None,
    )
    .await
    .unwrap();
    let reference = metadata.managed_fields.0["token"];
    (address, reference, key)
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn verifier_queue_snapshot_retry_and_source_switch_are_guarded(pool: PgPool) {
    let (address, reference, key) = managed_webhook(&pool).await;
    let tenant = address.tenant;
    let credential = address.credential;

    let first = webhook_verifiers::queue(&pool, tenant, credential, "token", reference)
        .await
        .unwrap()
        .unwrap();
    let second = webhook_verifiers::queue(&pool, tenant, credential, "token", reference)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first, second);
    let job = credential_jobs::claim(&pool).await.unwrap().unwrap();
    assert_eq!(job.kind, "webhook_verifier");
    assert_eq!(job.credential_id, Some(credential));
    assert!(
        webhook_verifiers::get(&pool, tenant, credential)
            .await
            .unwrap()
            .is_none()
    );

    assert!(
        webhook_verifiers::record_success(
            &pool,
            tenant,
            credential,
            "webhookBearer",
            "token",
            reference,
            "$argon2id$fixture",
        )
        .await
        .unwrap()
    );
    let snapshot = webhook_verifiers::get(&pool, tenant, credential)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(snapshot.verifier.as_deref(), Some("$argon2id$fixture"));
    assert!(snapshot.fresh_verifier(reference, Utc::now()).is_some());
    assert!(!snapshot.waiting_for_retry(Utc::now()));
    assert!(
        webhook_verifiers::claim_mismatch_refresh(&pool, tenant, credential, reference)
            .await
            .unwrap()
    );
    assert!(
        !webhook_verifiers::claim_mismatch_refresh(&pool, tenant, credential, reference)
            .await
            .unwrap()
    );

    let stale_reference = Uuid::new_v4();
    sqlx::query("INSERT INTO secret_references(tenant_id,id,manager_id,path,field_key,label) SELECT tenant_id,$2,manager_id,'other','token','Other' FROM secret_references WHERE tenant_id=$1 AND id=$3")
        .bind(tenant)
        .bind(stale_reference)
        .bind(reference)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        !webhook_verifiers::record_success(
            &pool,
            tenant,
            credential,
            "webhookBearer",
            "token",
            stale_reference,
            "$argon2id$stale",
        )
        .await
        .unwrap()
    );

    let claimed = credential_jobs::claim(&pool).await.unwrap();
    assert!(claimed.is_none());
    assert!(
        webhook_verifiers::record_failure(
            &pool,
            tenant,
            credential,
            "webhookBearer",
            "token",
            reference,
            "secret manager is unavailable",
        )
        .await
        .unwrap()
    );
    credential_jobs::finish(&pool, &job, Some("secret manager is unavailable"))
        .await
        .unwrap();
    let failed = webhook_verifiers::get(&pool, tenant, credential)
        .await
        .unwrap()
        .unwrap();
    assert!(failed.verifier.is_none());
    assert!(failed.resolved_at.is_none());
    assert_eq!(
        failed.result.as_deref(),
        Some("secret manager is unavailable")
    );
    assert!(failed.waiting_for_retry(Utc::now()));

    // Switching to a local secret clears the bound source and derived verifier
    // while keeping the local webhook verifier.
    let secrets =
        SecretFields::from_strings([("token".into(), "local-webhook-secret".into())].into());
    let changed = credentials::update_sources(
        &pool,
        address,
        credentials::Changes {
            name: "",
            key_id: &key.public().id(),
            fields: &key.public().seal_fields(address, &secrets).unwrap(),
            public: &Default::default(),
            inbound_verifier: Some("$argon2id$local"),
            clear_inbound_verifier: false,
            clear_webhook_verifier: true,
            managed: &Default::default(),
            references: &Default::default(),
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert!(changed.managed_fields.0.is_empty());
    assert!(changed.has_sealed_fields);
    assert!(
        webhook_verifiers::get(&pool, tenant, credential)
            .await
            .unwrap()
            .is_none()
    );
    let inbound = credentials::inbound(&pool, address).await.unwrap().unwrap();
    assert_eq!(inbound.verifier.as_deref(), Some("$argon2id$local"));
    assert!(inbound.managed_fields.0.is_empty());
}
