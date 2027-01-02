use chrono::{Duration, Utc};
use serde_json::{Value, json};
use wormation_db::{
    DEFAULT_TENANT_ID as TENANT, PgPool, Uuid,
    passkeys::{self, Attempt, Browser, Change, Outcome},
    sessions, team, users,
};

async fn browser(pool: &PgPool, email: &str, marker: u8) -> Browser {
    let user = users::create(pool, TENANT, email, "Local", "hash")
        .await
        .unwrap()
        .id;
    let session_hash = vec![marker; 32];
    sessions::create(
        pool,
        &session_hash,
        user,
        TENANT,
        Some(&[1; 32]),
        true,
        Utc::now() + Duration::hours(1),
    )
    .await
    .unwrap();
    Browser {
        user,
        tenant: TENANT,
        session_hash,
    }
}

fn register(credential: &[u8]) -> Change<'_> {
    Change::Register {
        rp: "example.test",
        credential,
        verifier: &Value::Null,
        name: "private device",
    }
}

#[sqlx::test(migrations = false)]
#[ignore = "needs Postgres (just test-db)"]
async fn fresh_db_passkey_upgrade_preserves_existing_sessions(pool: PgPool) {
    wormation_db::MIGRATOR
        .run_to(20270102170000, &pool)
        .await
        .unwrap();
    let actor = browser(&pool, "local@example.test", 1).await;
    wormation_db::MIGRATOR.run(&pool).await.unwrap();
    let session = sessions::touch(&pool, &actor.session_hash, Utc::now() + Duration::hours(1))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(session.user_id, actor.user);
    assert_eq!(session.tenant_id, Some(TENANT));
    assert!(session.password_login);
    assert!(actor.list(&pool).await.unwrap().is_empty());
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn challenges_are_bound_expiring_and_single_use(pool: PgPool) {
    let actor = browser(&pool, "user@example.test", 1).await;
    let attempt = Attempt {
        origin: "https://example.test",
        binding: &actor.session_hash,
        owner: Some((actor.user, TENANT)),
    };
    let issue = || async {
        attempt
            .start(&pool, Some("device"), &json!({"state":true}))
            .await
            .unwrap()
            .unwrap()
    };
    let id = issue().await;
    for wrong in [
        Attempt {
            origin: "https://example.test:444",
            ..attempt
        },
        Attempt {
            binding: &[2; 32],
            ..attempt
        },
        Attempt {
            owner: None,
            ..attempt
        },
        Attempt {
            owner: Some((actor.user, Uuid::new_v4())),
            ..attempt
        },
        Attempt {
            owner: Some((Uuid::new_v4(), TENANT)),
            ..attempt
        },
    ] {
        assert!(wrong.consume(&pool, id).await.unwrap().is_none());
    }
    let (a, b) = tokio::join!(attempt.consume(&pool, id), attempt.consume(&pool, id));
    assert_ne!(a.unwrap().is_some(), b.unwrap().is_some());
    assert!(attempt.consume(&pool, id).await.unwrap().is_none());
    let id = issue().await;
    sqlx::query("UPDATE passkey_attempts SET expires_at=now() WHERE id=$1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(attempt.consume(&pool, id).await.unwrap().is_none());
    passkeys::prune(&pool).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM passkey_attempts")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn account_ownership_and_concurrent_limit(pool: PgPool) {
    let a = browser(&pool, "user@example.test", 1).await;
    let b = browser(&pool, "other@example.test", 2).await;
    for n in 1..=9 {
        assert_eq!(
            a.change(&pool, register(&[n])).await.unwrap(),
            Outcome::Saved
        );
    }
    let (x, y) = tokio::join!(
        a.change(&pool, register(&[10])),
        a.change(&pool, register(&[11]))
    );
    assert_ne!(x.unwrap(), y.unwrap());
    let keys = a.list(&pool).await.unwrap();
    assert_eq!(keys.len(), 10);
    let id = keys[0].id;
    for change in [
        register(&[1]),
        Change::Rename(id, "foreign"),
        Change::Remove(id),
    ] {
        assert_eq!(b.change(&pool, change).await.unwrap(), Outcome::Rejected);
    }
    assert!(b.list(&pool).await.unwrap().is_empty());
    assert!(
        passkeys::lookup(&pool, b.user, "example.test", &[1])
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        passkeys::lookup(&pool, a.user, "other.example.test", &[1])
            .await
            .unwrap()
            .is_none()
    );
    let events = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM audit_events WHERE action='auth.passkey_registered'
         AND tenant_id=$1 AND actor_id=$2 AND details='null'::jsonb",
    )
    .bind(TENANT)
    .bind(a.user)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(events, 10);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn local_policy_and_revocation_win_over_pending_login(pool: PgPool) {
    let actor = browser(&pool, "user@example.test", 1).await;
    actor.change(&pool, register(&[7])).await.unwrap();
    let key = || async {
        passkeys::lookup(&pool, actor.user, "example.test", &[7])
            .await
            .unwrap()
            .unwrap()
    };
    let expires = Utc::now() + Duration::hours(1);
    let login = |hash, verified| {
        sessions::local_browser(&pool, actor.user, hash, &[2; 32], expires, Some(verified))
    };
    let live = |hash| sessions::touch(&pool, hash, expires);
    let issued = login(&[3; 32], key().await).await.unwrap().unwrap();
    assert_eq!(issued.tenant_id, Some(TENANT));
    assert_eq!(issued.role.as_deref(), Some("owner"));
    let session = live(&[3; 32]).await.unwrap().unwrap();
    assert!(session.password_login);
    assert_eq!(session.tenant_id, Some(TENANT));
    let other = team::create_tenant(&pool, actor.user, "another", "Another")
        .await
        .unwrap()
        .unwrap();
    let prompt = Attempt {
        origin: "https://example.test",
        binding: &actor.session_hash,
        owner: Some((actor.user, TENANT)),
    };
    let pending = prompt
        .start(&pool, Some("device"), &json!({}))
        .await
        .unwrap()
        .unwrap();
    for tenant in [other, TENANT] {
        assert!(
            sessions::switch(&pool, &actor.session_hash, actor.user, tenant)
                .await
                .unwrap()
        );
    }
    assert!(prompt.consume(&pool, pending).await.unwrap().is_none());
    assert_eq!(
        login(&[4; 32], key().await)
            .await
            .unwrap()
            .unwrap()
            .tenant_id,
        None
    );
    assert_eq!(live(&[4; 32]).await.unwrap().unwrap().tenant_id, None);
    sqlx::query("UPDATE tenants SET local_login=false WHERE id=$1")
        .bind(TENANT)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(live(&[3; 32]).await.unwrap().unwrap().tenant_id, None);
    assert!(
        !sessions::switch(&pool, &[4; 32], actor.user, TENANT)
            .await
            .unwrap()
    );
    assert_eq!(
        login(&[5; 32], key().await)
            .await
            .unwrap()
            .unwrap()
            .tenant_id,
        Some(other)
    );
    assert_eq!(
        live(&[5; 32]).await.unwrap().unwrap().tenant_id,
        Some(other)
    );
    sqlx::query("DELETE FROM memberships WHERE user_id=$1 AND tenant_id=$2")
        .bind(actor.user)
        .bind(other)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(live(&[5; 32]).await.unwrap().unwrap().tenant_id, None);
    sqlx::query("UPDATE tenants SET local_login=false")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        login(&[6; 32], key().await)
            .await
            .unwrap()
            .unwrap()
            .tenant_id,
        None
    );
    assert_eq!(live(&[6; 32]).await.unwrap().unwrap().tenant_id, None);
    assert_eq!(
        actor.change(&pool, register(&[9])).await.unwrap(),
        Outcome::Rejected
    );
    sqlx::query("UPDATE tenants SET local_login=true WHERE id=$1")
        .bind(TENANT)
        .execute(&pool)
        .await
        .unwrap();
    let pending = key().await;
    let id = pending.id;
    let (attempt, removal) = tokio::join!(
        login(&[7; 32], pending),
        actor.change(&pool, Change::Remove(id))
    );
    attempt.unwrap();
    assert_eq!(removal.unwrap(), Outcome::Saved);
    for n in 3..=7 {
        assert!(
            sessions::touch(&pool, &[n; 32], expires)
                .await
                .unwrap()
                .is_none()
        );
    }
    assert!(live(&actor.session_hash).await.unwrap().is_some());
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn audit_failure_rolls_back_the_key_and_session(pool: PgPool) {
    let actor = browser(&pool, "user@example.test", 1).await;
    actor.change(&pool, register(&[7])).await.unwrap();
    let verified = passkeys::lookup(&pool, actor.user, "example.test", &[7])
        .await
        .unwrap()
        .unwrap();
    // Fail the last write, after the key update and session insert.
    sqlx::query(
        "ALTER TABLE audit_events ADD CONSTRAINT fail_passkey_audit
                 CHECK (action NOT LIKE 'auth.passkey%') NOT VALID",
    )
    .execute(&pool)
    .await
    .unwrap();
    let expires = Utc::now() + Duration::hours(1);
    assert!(
        sessions::local_browser(
            &pool,
            actor.user,
            &[3; 32],
            &[2; 32],
            expires,
            Some(verified)
        )
        .await
        .is_err()
    );
    assert!(
        sessions::touch(&pool, &[3; 32], expires)
            .await
            .unwrap()
            .is_none()
    );
    assert!(actor.change(&pool, register(&[8])).await.is_err());
    let keys = actor.list(&pool).await.unwrap();
    assert_eq!(keys.len(), 1);
    assert!(keys[0].last_used_at.is_none());
    assert!(
        actor
            .change(&pool, Change::Remove(keys[0].id))
            .await
            .is_err()
    );
    assert_eq!(actor.list(&pool).await.unwrap().len(), 1);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn passkey_cannot_redeem_an_sso_only_invitation(pool: PgPool) {
    let owner = browser(&pool, "owner@example.test", 1).await;
    let email = "invitee@example.test";
    let invitee = browser(&pool, email, 2).await;
    let target = team::create_tenant(&pool, owner.user, "restricted", "Restricted")
        .await
        .unwrap()
        .unwrap();
    assert!(
        team::invite(&pool, target, owner.user, email, "viewer", &[4; 32])
            .await
            .unwrap()
    );
    invitee.change(&pool, register(&[5])).await.unwrap();
    let key = passkeys::lookup(&pool, invitee.user, "example.test", &[5])
        .await
        .unwrap()
        .unwrap();
    sessions::local_browser(
        &pool,
        invitee.user,
        &[6; 32],
        &[7; 32],
        Utc::now() + Duration::hours(1),
        Some(key),
    )
    .await
    .unwrap()
    .unwrap();
    for local in [false, true] {
        sqlx::query("UPDATE tenants SET local_login=$1 WHERE id=$2")
            .bind(local)
            .bind(target)
            .execute(&pool)
            .await
            .unwrap();
        let accepted = team::accept(
            &pool,
            &[4; 32],
            team::Invitee::Existing(invitee.user, &[6; 32]),
        )
        .await
        .unwrap();
        assert_eq!(accepted.is_some(), local);
    }
}
