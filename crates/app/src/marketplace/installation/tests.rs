use super::*;
use wormation_db::DEFAULT_TENANT_ID as TENANT;

#[test]
fn signing_evidence_must_match_both_installation_and_policy() {
    let key = "12".repeat(32);
    let other = "ab".repeat(32);
    let signed = json!({"signed":true,"signer":key});
    let unsigned = json!({"signed":false});
    assert_eq!(signing_check(&signed, Some(&key), Some(&key)), None);
    assert_eq!(signing_check(&unsigned, None, None), None);
    assert!(signing_check(&signed, Some(&other), Some(&key)).is_some());
    assert!(signing_check(&signed, Some(&key), Some(&other)).is_some());
    assert!(signing_check(&unsigned, None, Some(&key)).is_some());
    assert!(signing_check(&json!({"signed":true}), None, None).is_some());
}

async fn fixture(pool: &PgPool) -> (Uuid, Value, Vec<u8>) {
    let bytes = json!({"component":"","manifest":{
        "id":"demo","version":"3.0.0","kinds":[],"credential_provider":true,
        "hosts_from_credentials":true,"credential_types":[{
            "id":"account","label":"Demo","fields":[{"name":"token","label":"Token","secret":true}],
            "auth":{"kind":"bearer","token":"token"}
        }]
    }})
    .to_string()
    .into_bytes();
    let p = Package::from_bundle(&Catalog::default(), &bytes, "demo", "v3.0.0")
        .await
        .unwrap();
    let result = plugins::install(
        &mut pool.acquire().await.unwrap(),
        TENANT,
        p.upload(),
        &p.manifest_hash,
        None,
        None,
        p.provider(),
    )
    .await
    .unwrap();
    let plugins::UploadResult::Installed(row) = result else {
        panic!("expected provider")
    };
    let data = json!({"transport":"github","source":null,"package":p.summary(),
        "release":{"repository":"org/demo","repository_id":12,"asset_id":3,"release_id":4,
            "tag":"v3.0.0","package":"demo","commit":"a".repeat(40),"size":bytes.len(),"prerelease":false},
        "bundle":hex::encode(Sha256::digest(&bytes)), "quota":{"remaining":7}});
    (row.installation, data, bytes)
}

async fn stage(pool: &PgPool, data: &Value, bytes: &[u8]) -> Selection {
    let actor: Uuid = sqlx::query_scalar(
        "INSERT INTO users(tenant_id,email,password_hash)
        VALUES($1,gen_random_uuid()::text || '@test.invalid','unused') RETURNING id",
    )
    .bind(TENANT)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO memberships(tenant_id,user_id,role) VALUES($1,$2,'admin')
        ON CONFLICT(tenant_id,user_id) DO UPDATE SET role='admin'",
    )
    .bind(TENANT)
    .bind(actor)
    .execute(pool)
    .await
    .unwrap();
    let preview = jobs::enqueue(
        pool,
        TENANT,
        actor,
        None,
        None,
        Some(0),
        json!({"Preview":data["release"]}),
    )
    .await
    .unwrap()
    .unwrap();
    let job = jobs::claim(pool).await.unwrap().unwrap();
    assert_eq!(job.id, preview);
    assert!(
        jobs::finish(pool, &job, Some(data.clone()), Some(bytes), None)
            .await
            .unwrap()
    );
    Selection {
        tenant: TENANT,
        actor,
        preview,
        accept_source_change: false,
    }
}

async fn snapshot(pool: &PgPool) -> Value {
    sqlx::query_scalar(
        "SELECT to_jsonb(p)-'provenance' FROM plugin_versions p
        WHERE tenant_id=$1 AND package='demo' AND version='3.0.0'",
    )
    .bind(TENANT)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn link_is_atomic_at_capacity_and_single_use(pool: PgPool) {
    let (id, mut data, bytes) = fixture(&pool).await;
    let catalog = Catalog::default();
    sqlx::query("INSERT INTO plugin_versions(tenant_id,package,version,digest,kinds,requested_hosts,component)
        SELECT $1,'extra'||n,'1.0.0',sha256('fixture'),'{example.hello}','{}','fixture'
        FROM generate_series(1,15) n").bind(TENANT).execute(&pool).await.unwrap();
    let before = snapshot(&pool).await;
    let first = stage(&pool, &data, &bytes).await;
    let second = stage(&pool, &data, &bytes).await;
    let disposition = async |data: &Value| {
        compare(&mut pool.acquire().await.unwrap(), TENANT, data, false)
            .await
            .unwrap()
            .disposition
    };
    assert_eq!(disposition(&data).await, Disposition::Linkable);
    for bad in [
        Selection {
            actor: second.actor,
            ..first
        },
        Selection {
            tenant: Uuid::new_v4(),
            ..first
        },
    ] {
        assert!(bad.link(&pool, &catalog, id).await.is_err());
    }
    assert!(first.link(&pool, &catalog, Uuid::new_v4()).await.is_err());
    sqlx::query(
        "ALTER TABLE audit_events ADD CONSTRAINT reject_link CHECK(action <> 'plugin.source.link')",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert!(matches!(
        first.link(&pool, &catalog, id).await,
        Err(Error::Database(_))
    ));
    assert_eq!(disposition(&data).await, Disposition::Linkable);
    assert!(
        jobs::staged(&pool, TENANT, first.actor, first.preview)
            .await
            .unwrap()
            .is_some()
    );
    sqlx::query("ALTER TABLE audit_events DROP CONSTRAINT reject_link")
        .execute(&pool)
        .await
        .unwrap();
    let (a, b) = tokio::join!(
        first.link(&pool, &catalog, id),
        second.link(&pool, &catalog, id)
    );
    assert_ne!(a.is_ok(), b.is_ok(), "{a:?} {b:?}");
    let winner = if a.is_ok() { first } else { second };
    let row = a.or(b).unwrap();
    assert!(!row.enabled);
    assert!(row.provenance.unwrap().get("quota").is_none());
    assert!(winner.link(&pool, &catalog, id).await.is_err());
    assert_eq!(snapshot(&pool).await, before);
    assert_eq!(disposition(&data).await, Disposition::AlreadyLinked);
    data["release"]["asset_id"] = json!(7);
    assert_eq!(disposition(&data).await, Disposition::Drift);
    let audit: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT actor_id,target_id FROM audit_events
        WHERE tenant_id=$1 AND action='plugin.source.link'",
    )
    .bind(TENANT)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(audit, vec![(winner.actor, id)]);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn mismatches_rotation_and_reinstall_fail_closed(pool: PgPool) {
    let (id, data, bytes) = fixture(&pool).await;
    let catalog = Catalog::default();
    let staged = stage(&pool, &data, &bytes).await;
    let before = snapshot(&pool).await;
    let expired = stage(&pool, &data, &bytes).await;
    sqlx::query("UPDATE plugin_fetches SET expires_at=now() WHERE tenant_id=$1 AND id=$2")
        .bind(TENANT)
        .bind(expired.preview)
        .execute(&pool)
        .await
        .unwrap();
    assert!(expired.link(&pool, &catalog, id).await.is_err());
    for key in [
        "manifest",
        "component",
        "signed",
        "recipes",
        "provider_pin",
        "operations",
        "hosts",
        "kinds",
        "callbacks",
        "lookups",
    ] {
        let mut bad = data.clone();
        bad["package"][key] = json!("changed");
        let result = compare(&mut pool.acquire().await.unwrap(), TENANT, &bad, false)
            .await
            .unwrap();
        assert_eq!(result.disposition, Disposition::Blocked, "{key}");
    }
    let mut invalid = data.clone();
    invalid["package"]["signed"] = json!(true);
    let tampered = stage(&pool, &invalid, &bytes).await;
    assert!(tampered.link(&pool, &catalog, id).await.is_err());
    assert_eq!(before, snapshot(&pool).await);
    sqlx::query(
        "UPDATE plugin_versions SET manifest_hash=NULL WHERE tenant_id=$1 AND installation=$2",
    )
    .bind(TENANT)
    .bind(id)
    .execute(&pool)
    .await
    .unwrap();
    assert!(staged.link(&pool, &catalog, id).await.is_err());
    assert!(
        plugins::delete(&pool, TENANT, "demo", "3.0.0")
            .await
            .unwrap()
    );
    let (new_id, _, _) = fixture(&pool).await;
    assert_ne!(new_id, id);
    assert!(staged.link(&pool, &catalog, id).await.is_err());
    sqlx::query(
        "INSERT INTO github_search_settings(tenant_id,revision,release_revision) VALUES($1,0,1)
        ON CONFLICT(tenant_id) DO UPDATE SET release_revision=1",
    )
    .bind(TENANT)
    .execute(&pool)
    .await
    .unwrap();
    assert!(staged.link(&pool, &catalog, new_id).await.is_err());
    assert!(
        jobs::staged(&pool, TENANT, staged.actor, staged.preview)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        plugins::list(&pool, TENANT).await.unwrap()[0]
            .provenance
            .is_none()
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn curated_confirmation_rechecks_the_selected_digest(pool: PgPool) {
    let (id, data, bytes) = fixture(&pool).await;
    let owner = stage(&pool, &data, &bytes).await;
    let catalog = Catalog::default();
    for correct in [false, true] {
        let request = super::super::Task::Curated {
            repository: "org/demo".into(),
            id: 12,
            package: "demo".into(),
            tag: "v3.0.0".into(),
            sha256: if correct {
                hex::encode(Sha256::digest(&bytes))
            } else {
                "0".repeat(64)
            },
        };
        let preview = jobs::enqueue(
            &pool,
            TENANT,
            owner.actor,
            None,
            None,
            Some(0),
            json!(request),
        )
        .await
        .unwrap()
        .unwrap();
        let claim = jobs::claim(&pool).await.unwrap().unwrap();
        assert!(
            jobs::finish(&pool, &claim, Some(data.clone()), Some(&bytes), None)
                .await
                .unwrap()
        );
        let result = Selection { preview, ..owner }
            .link(&pool, &catalog, id)
            .await;
        assert_eq!(result.is_ok(), correct, "{result:?}");
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn private_git_rejects_an_in_place_credential_rotation(pool: PgPool) {
    let (id, mut data, bytes) = fixture(&pool).await;
    let owner = stage(&pool, &data, &bytes).await;
    let catalog = Catalog::default();
    let credential: Uuid = sqlx::query_scalar(
        "INSERT INTO credentials (id,tenant_id,name,type,sealed_fields,key_id,public_meta)
        VALUES(gen_random_uuid(),$1,'Private','httpBasic','{}','test','{}') RETURNING id",
    )
    .bind(TENANT)
    .fetch_one(&pool)
    .await
    .unwrap();
    let source = jobs::Source {
        id: Uuid::nil(),
        name: "Team".into(),
        package: "demo".into(),
        repository: "https://git.example.org/private/demo.git".into(),
        credential_id: Some(credential),
        revision: 0,
    };
    let registered = jobs::save(&pool, TENANT, owner.actor, &source)
        .await
        .unwrap()
        .unwrap();
    data["transport"] = json!("git");
    data["source"] = json!(registered);
    data["release"]["repository"] = json!(source.repository);
    for key in ["repository_id", "release_id", "asset_id", "size"] {
        data["release"][key] = json!(0);
    }
    for rotate in [true, false] {
        let preview = jobs::enqueue(
            &pool,
            TENANT,
            owner.actor,
            Some((registered, 1)),
            None,
            None,
            json!({"Preview":data["release"]}),
        )
        .await
        .unwrap()
        .unwrap();
        let claim = jobs::claim(&pool).await.unwrap().unwrap();
        assert!(
            jobs::finish(&pool, &claim, Some(data.clone()), Some(&bytes), None)
                .await
                .unwrap()
        );
        if rotate {
            sqlx::query(
                "UPDATE credentials SET updated_at=clock_timestamp() WHERE tenant_id=$1 AND id=$2",
            )
            .bind(TENANT)
            .bind(credential)
            .execute(&pool)
            .await
            .unwrap();
        }
        let result = Selection { preview, ..owner }
            .link(&pool, &catalog, id)
            .await;
        assert_eq!(result.is_ok(), !rotate, "{result:?}");
    }
    let details: Value = sqlx::query_scalar(
        "SELECT details FROM audit_events WHERE tenant_id=$1 AND action='plugin.source.link'",
    )
    .bind(TENANT)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(details["source"], json!(registered));
    assert!(!details.to_string().contains("git.example.org"));
    assert!(!details.to_string().contains(&credential.to_string()));
}

#[test]
fn source_identity_includes_registration_and_forge() {
    let old = json!({"source":"a","transport":"git","release":{"repository":"private"}});
    let mut next = old.clone();
    next["release"]["tag"] = json!("v2.0.0");
    assert!(!changed(&old, &next));
    next["source"] = json!("b");
    assert!(changed(&old, &next));
    next = old.clone();
    next["instance"] = json!({"id":"forge"});
    assert!(changed(&old, &next));
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn named_forge_needs_acknowledgement_and_current_admin(pool: PgPool) {
    let (id, mut data, bytes) = fixture(&pool).await;
    let catalog = Catalog::default();
    let original = stage(&pool, &data, &bytes).await;
    let actor = original.actor;
    sqlx::query("INSERT INTO plugin_versions(tenant_id,package,version,digest,kinds,requested_hosts,component,provider_pin,provenance)
        SELECT tenant_id,package,'1.0.0',digest,kinds,requested_hosts,component,replace(provider_pin,'@3.0.0','@1.0.0'),
               jsonb_set($3,'{release,tag}','\"v1.0.0\"') FROM plugin_versions
        WHERE tenant_id=$1 AND installation=$2")
        .bind(TENANT).bind(id).bind(&data).execute(&pool).await.unwrap();
    let instance = jobs::Instance {
        id: Uuid::nil(),
        name: "Team".into(),
        provider: "forgejo".into(),
        base_url: "https://forge.example.org".into(),
        enabled: true,
        credential_id: None,
        revision: 0,
    };
    let forge = jobs::save_instance(&pool, TENANT, actor, &instance)
        .await
        .unwrap()
        .unwrap();
    data["instance"] = json!({"id":forge,"name":instance.name,"base_url":instance.base_url});
    data["transport"] = json!("forgejo");
    let preview = jobs::enqueue(
        &pool,
        TENANT,
        actor,
        None,
        Some((forge, 1)),
        None,
        json!({"Preview":data["release"]}),
    )
    .await
    .unwrap()
    .unwrap();
    let claim = jobs::claim(&pool).await.unwrap().unwrap();
    assert!(
        jobs::finish(&pool, &claim, Some(data.clone()), Some(&bytes), None)
            .await
            .unwrap()
    );
    let mut choice = Selection {
        preview,
        ..original
    };
    assert!(choice.link(&pool, &catalog, id).await.is_err());
    choice.accept_source_change = true;
    sqlx::query("UPDATE memberships SET role='viewer' WHERE tenant_id=$1 AND user_id=$2")
        .bind(TENANT)
        .bind(actor)
        .execute(&pool)
        .await
        .unwrap();
    assert!(choice.link(&pool, &catalog, id).await.is_err());
    sqlx::query("UPDATE memberships SET role='admin' WHERE tenant_id=$1 AND user_id=$2")
        .bind(TENANT)
        .bind(actor)
        .execute(&pool)
        .await
        .unwrap();
    let linked = choice.link(&pool, &catalog, id).await.unwrap();
    assert_eq!(linked.provenance.unwrap()["instance"]["id"], json!(forge));
    assert!(original.link(&pool, &catalog, id).await.is_err());
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn remove_racing_confirmation_never_links_the_replacement(pool: PgPool) {
    let (id, data, bytes) = fixture(&pool).await;
    let catalog = Catalog::default();
    let choice = stage(&pool, &data, &bytes).await;
    let replace = async {
        assert!(
            plugins::remove(&pool, TENANT, "demo", "3.0.0", Some(id), false, 0)
                .await
                .unwrap()
        );
        fixture(&pool).await.0
    };
    let (link, replacement) = tokio::join!(choice.link(&pool, &catalog, id), replace);
    assert_ne!(replacement, id);
    let rows = plugins::list(&pool, TENANT).await.unwrap();
    assert_eq!(rows[0].installation, replacement);
    assert!(rows[0].provenance.is_none());
    let targets: Vec<Uuid> = sqlx::query_scalar(
        "SELECT target_id FROM audit_events WHERE tenant_id=$1 AND action='plugin.source.link'",
    )
    .bind(TENANT)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        targets,
        link.ok()
            .map(|row| row.installation)
            .into_iter()
            .collect::<Vec<_>>()
    );
}
