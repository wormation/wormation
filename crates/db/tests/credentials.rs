use std::collections::BTreeMap;
use wormation_ai::ModelPurpose;
use wormation_credentials::{Address, OpenKey, Reference, SecretFields};
use wormation_db::{
    DEFAULT_TENANT_ID, PgPool, Uuid, assistant, credential_jobs, credentials, flows, users,
};
use wormation_engine::FlowDefinition;

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn external_alias_replaces_a_sealed_field_and_can_switch_back(pool: PgPool) {
    let tenant = DEFAULT_TENANT_ID;
    let user = users::create(&pool, tenant, "sources@example.invalid", "Test", "unused")
        .await
        .unwrap();
    let address = Address {
        tenant,
        credential: Uuid::new_v4(),
    };
    let key = OpenKey::generate();
    let public = key.public();
    let key_id = public.id();
    let public_meta = BTreeMap::from([("origin".into(), "https://example.invalid".into())]);
    let secrets = SecretFields::from_strings(BTreeMap::from([("token".into(), "fixture".into())]));
    let sealed = public.seal_fields(address, &secrets).unwrap();
    let row = credentials::create(
        &pool,
        credentials::Create {
            address,
            owner: user.id,
            name: "HTTP",
            kind: "httpBearer",
            key_id: &key_id,
            sealed_fields: &sealed,
            public_meta: &public_meta,
            inbound_verifier: None,
        },
    )
    .await
    .unwrap();

    let references = BTreeMap::from([("token".into(), "http-token".into())]);
    let changed = credentials::update_sources(
        &pool,
        address,
        credentials::Changes {
            managed: &Default::default(),
            name: "",
            key_id: &key_id,
            fields: &BTreeMap::new(),
            public: &BTreeMap::new(),
            inbound_verifier: None,
            clear_inbound_verifier: false,
            clear_webhook_verifier: false,
            references: &references,
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(changed.id, row.id);
    assert_eq!(changed.external_fields.0, references);
    let stored = credentials::sealed(&pool, address).await.unwrap().unwrap();
    assert!(stored.sealed_fields.0.is_empty());

    let replacement = OpenKey::generate().public();
    let updated = credentials::update(
        &pool,
        address,
        "",
        &replacement.id(),
        &replacement.seal_fields(address, &secrets).unwrap(),
        &BTreeMap::new(),
        None,
    )
    .await
    .unwrap()
    .unwrap();
    assert!(updated.external_fields.0.is_empty());
    assert!(updated.has_sealed_fields);
    assert_eq!(updated.id, row.id);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn saved_edits_are_versioned_and_never_reclaimed_by_legacy_workers(pool: PgPool) {
    let tenant = DEFAULT_TENANT_ID;
    let user = users::create(&pool, tenant, "edits@example.invalid", "Test", "unused")
        .await
        .unwrap();
    let address = Address {
        tenant,
        credential: Uuid::new_v4(),
    };
    let key = OpenKey::generate().public();
    let key_id = key.id();
    let original = credentials::create(
        &pool,
        credentials::Create {
            address,
            owner: user.id,
            name: "Original",
            kind: "mcpServer",
            key_id: &key_id,
            sealed_fields: &Default::default(),
            public_meta: &[("baseUrl".into(), "https://first.invalid".into())].into(),
            inbound_verifier: None,
        },
    )
    .await
    .unwrap();
    let changed = credentials::update(
        &pool,
        address,
        "Renamed",
        &key_id,
        &Default::default(),
        &Default::default(),
        None,
    )
    .await
    .unwrap()
    .unwrap();
    let draft = credential_jobs::DraftTestMeta {
        kind: original.kind,
        public_meta: [("baseUrl".into(), "https://second.invalid".into())].into(),
        external_fields: Default::default(),
        managed_fields: Default::default(),
        probe: None,
    };
    let id = Uuid::new_v4();
    let payload = key
        .seal_fields(
            Address {
                tenant,
                credential: id,
            },
            &SecretFields::from_strings([("token".into(), "temporary".into())].into()),
        )
        .unwrap();
    let enqueue = |revision| {
        credential_jobs::draft_at(
            &pool,
            tenant,
            Some((address.credential, revision)),
            id,
            &draft,
            &payload,
            true,
        )
    };
    assert!(!enqueue(original.updated_at).await.unwrap());
    assert!(
        credentials::update_at(
            &pool,
            address,
            credentials::Changes {
                name: "Stale",
                key_id: &key_id,
                fields: &Default::default(),
                public: &draft.public_meta,
                inbound_verifier: None,
                clear_inbound_verifier: false,
                clear_webhook_verifier: false,
                references: &Default::default(),
                managed: &Default::default(),
            },
            Some(original.updated_at),
            false,
            None
        )
        .await
        .unwrap()
        .is_none()
    );
    assert!(enqueue(changed.updated_at).await.unwrap());
    assert_eq!(
        credential_jobs::status(&pool, tenant, id)
            .await
            .unwrap()
            .unwrap()
            .status,
        "queued"
    );
    let internal: String =
        sqlx::query_scalar("SELECT status FROM credential_jobs WHERE tenant_id=$1 AND id=$2")
            .bind(tenant)
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(internal, "edit_queued");
    let job = credential_jobs::claim(&pool).await.unwrap().unwrap();
    assert_eq!(job.attempts, 3);
    sqlx::query("UPDATE credential_jobs SET started_at=now()-interval '91 seconds' WHERE tenant_id=$1 AND id=$2")
        .bind(tenant).bind(id).execute(&pool).await.unwrap();
    assert!(credential_jobs::claim(&pool).await.unwrap().is_none());
    let scrubbed:bool=sqlx::query_scalar("SELECT status='failed' AND sealed_payload='{}' AND draft_meta IS NULL FROM credential_jobs WHERE tenant_id=$1 AND id=$2")
        .bind(tenant).bind(id).fetch_one(&pool).await.unwrap();
    assert!(scrubbed);
    assert_eq!(
        credentials::get(&pool, address)
            .await
            .unwrap()
            .unwrap()
            .public_meta
            .0,
        original.public_meta.0
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn database_catalog_results_are_scoped_to_the_current_credential(pool: PgPool) {
    let tenant = DEFAULT_TENANT_ID;
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO tenants (slug, name) VALUES ('other', 'Other') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let user = users::create(&pool, tenant, "catalog@example.invalid", "Test", "unused")
        .await
        .unwrap();
    let address = Address {
        tenant,
        credential: Uuid::new_v4(),
    };
    let fields = Default::default();
    let metadata = BTreeMap::new();
    let credential = credentials::create(
        &pool,
        credentials::Create {
            address,
            owner: user.id,
            name: "Test database",
            kind: "postgres",
            key_id: "fixture",
            sealed_fields: &fields,
            public_meta: &metadata,
            inbound_verifier: None,
        },
    )
    .await
    .unwrap();
    let id = Uuid::new_v4();
    let request = credential_jobs::DatabaseCatalogRequest {
        namespace: None,
        relation: None,
        search: String::new(),
        offset: 0,
        limit: 50,
    };
    assert!(
        !credential_jobs::database_catalog(
            &pool,
            Address {
                tenant: other,
                ..address
            },
            id,
            &request
        )
        .await
        .unwrap()
    );
    assert!(
        credential_jobs::database_catalog(&pool, address, id, &request)
            .await
            .unwrap()
    );
    let job = credential_jobs::claim(&pool).await.unwrap().unwrap();
    assert_eq!(job.credential_version, Some(credential.updated_at));
    assert_eq!(job.database_catalog_request.as_ref().unwrap().limit, 50);
    credential_jobs::finish_database_catalog(
        &pool,
        &job,
        &credential_jobs::DatabaseCatalogPage {
            names: vec!["public".into()],
            columns: vec![],
            next_offset: None,
        },
    )
    .await
    .unwrap();
    assert!(
        credential_jobs::database_catalog_status(&pool, other, id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        credential_jobs::status(&pool, tenant, id)
            .await
            .unwrap()
            .is_none()
    );
    let status = credential_jobs::database_catalog_status(&pool, tenant, id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status.page.unwrap().names, ["public"]);
    credentials::update(
        &pool, address, "Changed", "fixture", &fields, &metadata, None,
    )
    .await
    .unwrap()
    .unwrap();
    assert!(
        credential_jobs::database_catalog_status(&pool, tenant, id)
            .await
            .unwrap()
            .is_none()
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn credential_links_and_mutations_are_tenant_scoped(pool: PgPool) {
    let first = DEFAULT_TENANT_ID;
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO tenants (slug, name) VALUES ('other', 'Other') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let user = users::create(&pool, first, "test@example.invalid", "Test", "unused")
        .await
        .unwrap();
    let address = Address {
        tenant: first,
        credential: Uuid::new_v4(),
    };
    let key = OpenKey::generate();
    let public = key.public();
    let initial =
        SecretFields::from_strings(BTreeMap::from([("token".into(), "fixture-secret".into())]));
    let fields = public.seal_fields(address, &initial).unwrap();
    let metadata = BTreeMap::from([("origin".into(), "https://example.invalid".into())]);
    let credential = credentials::create(
        &pool,
        credentials::Create {
            address,
            owner: user.id,
            name: "Example",
            kind: "httpBearer",
            key_id: &public.id(),
            sealed_fields: &fields,
            public_meta: &metadata,
            inbound_verifier: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(credential.public_meta.0, metadata);
    let wrong = Address {
        tenant: other,
        ..address
    };
    assert!(credentials::get(&pool, wrong).await.unwrap().is_none());
    assert!(credentials::sealed(&pool, wrong).await.unwrap().is_none());
    assert!(credentials::list(&pool, other).await.unwrap().is_empty());
    assert!(
        credentials::update(
            &pool,
            wrong,
            "wrong",
            &public.id(),
            &fields,
            &metadata,
            None
        )
        .await
        .unwrap()
        .is_none()
    );
    assert!(matches!(
        credentials::delete(&pool, wrong, true).await.unwrap(),
        credentials::Delete::NotFound
    ));

    let refs = [Reference {
        id: address.credential,
        allowed_types: vec!["httpBearer".into()],
    }];
    let definition = FlowDefinition::default();
    let save = || flows::Save {
        id: None,
        name: "Credential test",
        definition: &definition,
        enabled: true,
        settings: None,
        credentials: &refs,
        registrations: &[],
    };
    assert!(matches!(
        flows::save(&pool, other, save()).await,
        Err(wormation_db::DbError::InvalidCredentialReference)
    ));
    let _flow = flows::save(&pool, first, save()).await.unwrap().unwrap();
    assert!(matches!(
        credentials::delete(&pool, address, false).await.unwrap(),
        credentials::Delete::Referenced
    ));
    let replacement = OpenKey::generate();
    assert_eq!(
        credentials::rotate(&pool, &key, &replacement)
            .await
            .unwrap(),
        1
    );
    let rekeyed = credentials::sealed(&pool, address).await.unwrap().unwrap();
    assert_eq!(rekeyed.metadata.key_id, replacement.public().id());
    assert!(key.open_fields(address, &rekeyed.sealed_fields.0).is_err());
    assert_eq!(
        replacement
            .open_fields(address, &rekeyed.sealed_fields.0)
            .unwrap()
            .get("token"),
        Some("fixture-secret")
    );
    let recovered = credentials::replace_secrets(
        &pool,
        address,
        rekeyed.metadata.updated_at,
        &public.id(),
        &fields,
        None,
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(recovered.id, address.credential);
    assert!(matches!(
        credentials::delete(&pool, address, false).await.unwrap(),
        credentials::Delete::Referenced
    ));
    assert!(matches!(
        credentials::delete(&pool, address, true).await.unwrap(),
        credentials::Delete::Deleted
    ));
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn ai_model_jobs_preserve_purpose_and_tenant_scope(pool: PgPool) {
    let tenant = DEFAULT_TENANT_ID;
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO tenants (slug, name) VALUES ('other', 'Other') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let user = users::create(&pool, tenant, "models@example.invalid", "Test", "unused")
        .await
        .unwrap();
    let key = OpenKey::generate().public();
    let secrets = SecretFields::from_strings(BTreeMap::from([("apiKey".into(), "fixture".into())]));
    for kind in ["opperApi", "openRouterApi"] {
        let address = Address {
            tenant,
            credential: Uuid::new_v4(),
        };
        credentials::create(
            &pool,
            credentials::Create {
                address,
                owner: user.id,
                name: kind,
                kind,
                key_id: &key.id(),
                sealed_fields: &key.seal_fields(address, &secrets).unwrap(),
                public_meta: &BTreeMap::new(),
                inbound_verifier: None,
            },
        )
        .await
        .unwrap();
        let wrong = Address {
            tenant: other,
            ..address
        };
        assert!(
            credential_jobs::models(&pool, wrong, Uuid::new_v4(), None)
                .await
                .is_err()
        );
        for purpose in [
            None,
            Some(ModelPurpose::Chat),
            Some(ModelPurpose::Embedding),
            Some(ModelPurpose::Decision),
        ] {
            let id = Uuid::new_v4();
            credential_jobs::models(&pool, address, id, purpose)
                .await
                .unwrap();
            let legacy: Option<bool> = sqlx::query_scalar(
                "SELECT model_list_embeddings FROM credential_jobs WHERE tenant_id=$1 AND id=$2",
            )
            .bind(tenant)
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(
                legacy,
                match purpose {
                    Some(ModelPurpose::Chat) => Some(false),
                    Some(ModelPurpose::Embedding) => Some(true),
                    _ => None,
                }
            );
            if legacy.is_some() {
                sqlx::query("UPDATE credential_jobs SET model_list_purpose=NULL WHERE tenant_id=$1 AND id=$2")
                    .bind(tenant).bind(id).execute(&pool).await.unwrap();
            }
            let job = credential_jobs::claim(&pool).await.unwrap().unwrap();
            assert_eq!(job.id, id);
            assert_eq!(job.tenant_id, address.tenant);
            assert_eq!(job.credential_id, Some(address.credential));
            assert_eq!(job.model_purpose(), purpose);
            credential_jobs::finish_models(&pool, &job, &["vendor/model".into()])
                .await
                .unwrap();
            assert!(
                credential_jobs::status(&pool, other, id)
                    .await
                    .unwrap()
                    .is_none()
            );
            let status = credential_jobs::status(&pool, tenant, id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(status.status, "succeeded");
            assert_eq!(status.models, ["vendor/model"]);
        }
        let settings = assistant::Settings {
            credential_id: Some(address.credential),
            model: "vendor/chat".into(),
            include_run_data: false,
            enabled: true,
        };
        assistant::save_settings(&pool, tenant, &settings)
            .await
            .unwrap();
        assert!(
            assistant::save_settings(&pool, other, &settings)
                .await
                .is_err()
        );
        let selected = assistant::settings(&pool, tenant).await.unwrap();
        assert_eq!(selected.enabled_credential(), settings.credential_id);
        assert_eq!(selected.model, settings.model);
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn sftp_approval_requires_a_matching_recent_test_and_pins_only_once(pool: PgPool) {
    for kind in ["sftp", "sshPassword", "sshPrivateKey"] {
        check_host_key_approval(pool.clone(), kind).await;
    }
}

async fn check_host_key_approval(pool: PgPool, kind: &str) {
    let tenant = DEFAULT_TENANT_ID;
    let user = users::create(
        &pool,
        tenant,
        &format!("{kind}@example.invalid"),
        "Test",
        "unused",
    )
    .await
    .unwrap();
    let address = Address {
        tenant,
        credential: Uuid::new_v4(),
    };
    let public_meta = BTreeMap::from([
        ("host".into(), "sftp.example.invalid".into()),
        ("fingerprint".into(), "".into()),
    ]);
    credentials::create(
        &pool,
        credentials::Create {
            address,
            owner: user.id,
            name: kind,
            kind,
            key_id: "fixture",
            sealed_fields: &BTreeMap::new(),
            public_meta: &public_meta,
            inbound_verifier: None,
        },
    )
    .await
    .unwrap();

    let [expired, first, second] = std::array::from_fn(|_| Uuid::new_v4());
    for (id, fingerprint) in [
        (expired, "SHA256:expired"),
        (first, "SHA256:first"),
        (second, "SHA256:second"),
    ] {
        credential_jobs::test(&pool, address, id).await.unwrap();
        let job = credential_jobs::claim(&pool).await.unwrap().unwrap();
        assert_eq!(job.id, id);
        credential_jobs::finish_sftp_host_key_discovery(&pool, &job, fingerprint)
            .await
            .unwrap();
    }
    sqlx::query("UPDATE credential_jobs SET expires_at = now() WHERE tenant_id = $1 AND id = $2")
        .bind(tenant)
        .bind(expired)
        .execute(&pool)
        .await
        .unwrap();
    let observed = credential_jobs::status(&pool, tenant, first)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        observed.sftp_host_key_fingerprint.as_deref(),
        Some("SHA256:first")
    );
    let wrong_tenant = Address {
        tenant: Uuid::new_v4(),
        ..address
    };
    for (address, job, fingerprint) in [
        (wrong_tenant, first, "SHA256:first"),
        (address, first, "SHA256:second"),
        (address, expired, "SHA256:expired"),
    ] {
        assert!(
            !credential_jobs::approve_sftp_host_key(
                &pool,
                address,
                job,
                fingerprint,
                Uuid::new_v4()
            )
            .await
            .unwrap()
        );
    }

    let first_retry = Uuid::new_v4();
    let second_retry = Uuid::new_v4();
    let (first_approval, second_approval) = tokio::join!(
        credential_jobs::approve_sftp_host_key(&pool, address, first, "SHA256:first", first_retry),
        credential_jobs::approve_sftp_host_key(
            &pool,
            address,
            second,
            "SHA256:second",
            second_retry
        ),
    );
    let first_won = first_approval.unwrap();
    assert_ne!(first_won, second_approval.unwrap());
    let (expected_fingerprint, expected_job) = if first_won {
        ("SHA256:first", first_retry)
    } else {
        ("SHA256:second", second_retry)
    };
    let saved = credentials::get(&pool, address).await.unwrap().unwrap();
    assert_eq!(saved.public_meta.0["fingerprint"], expected_fingerprint);
    assert_eq!(saved.public_meta.0["host"], "sftp.example.invalid");
    let retry = credential_jobs::claim(&pool).await.unwrap().unwrap();
    assert_eq!(retry.id, expected_job);
    assert!(credential_jobs::claim(&pool).await.unwrap().is_none());
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn renewed_tokens_keep_running_lookups_valid(pool: PgPool) {
    let tenant = DEFAULT_TENANT_ID;
    let user = users::create(&pool, tenant, "renewal@example.invalid", "Test", "unused")
        .await
        .unwrap();
    let address = Address {
        tenant,
        credential: Uuid::new_v4(),
    };
    let created = credentials::create(
        &pool,
        credentials::Create {
            address,
            owner: user.id,
            name: "Shop",
            kind: "oauth2ClientCredentials",
            key_id: "fixture",
            sealed_fields: &Default::default(),
            public_meta: &BTreeMap::new(),
            inbound_verifier: None,
        },
    )
    .await
    .unwrap();
    let (lookup, test) = (Uuid::new_v4(), Uuid::new_v4());
    for (id, kind) in [(lookup, "plugin_choices"), (test, "test")] {
        sqlx::query(
            "INSERT INTO credential_jobs(id,tenant_id,credential_id,kind,status,credential_version,expires_at)
             VALUES ($1,$2,$3,$4,'running',$5,now()+interval '1 minute')",
        )
        .bind(id)
        .bind(tenant)
        .bind(address.credential)
        .bind(kind)
        .bind(created.updated_at)
        .execute(&pool)
        .await
        .unwrap();
    }
    let store = |version| {
        let pool = pool.clone();
        async move {
            credentials::store_tokens(&pool, address, version, "fixture", &Default::default())
                .await
                .unwrap()
        }
    };
    let version = |id| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, chrono::DateTime<chrono::Utc>>(
                "SELECT credential_version FROM credential_jobs WHERE id=$1",
            )
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    assert!(store(created.updated_at).await);
    let renewed = credentials::get(&pool, address)
        .await
        .unwrap()
        .unwrap()
        .updated_at;
    assert_ne!(renewed, created.updated_at);
    assert_eq!(version(lookup).await, renewed);
    assert_eq!(version(test).await, created.updated_at);
    // A stale worker stores nothing and moves nothing.
    assert!(!store(created.updated_at).await);
    assert_eq!(version(lookup).await, renewed);
}
