use wormation_db::{DEFAULT_TENANT_ID as HOME, PgPool, appearance::Logo, team, users};

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn password_failure_does_not_disclose_other_tenants_or_former_members(pool: PgPool) {
    let user = users::create(&pool, HOME, "member@example.test", "", "unused")
        .await
        .unwrap();
    let other = team::create_tenant(&pool, user.id, "other", "Other")
        .await
        .unwrap()
        .unwrap();
    let fail = || team::audit_password_failure(&pool, Some(&user), "invalid_credentials");
    assert!(fail().await.unwrap());
    assert!(
        !team::audit_password_failure(&pool, None, "invalid_credentials")
            .await
            .unwrap()
    );
    let events = team::audit_page(&pool, HOME, 0, 10).await.unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].target_id, Some(user.id));
    let other_events = team::audit_page(&pool, other, 0, 10).await.unwrap();
    assert_eq!(other_events.len(), 1);
    assert_eq!(other_events[0].action, "tenant.create");

    sqlx::query("DELETE FROM memberships WHERE tenant_id=$1 AND user_id=$2")
        .bind(HOME)
        .bind(user.id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(fail().await.unwrap());
    assert_eq!(team::audit_page(&pool, HOME, 0, 10).await.unwrap().len(), 1);
    let events = team::audit_page(&pool, other, 0, 1).await.unwrap();
    assert_eq!(events[0].action, "auth.password_login_failed");
    assert_eq!(events[0].target_id, Some(user.id));
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn scoped_profiles_versions_and_change_audits(pool: PgPool) {
    let owner = users::create(&pool, HOME, "owner@example.test", "", "unused")
        .await
        .unwrap()
        .id;
    let other = team::create_tenant(&pool, owner, "branch", "Branch")
        .await
        .unwrap()
        .unwrap();
    let actor = users::create(&pool, other, "admin@example.test", "", "unused")
        .await
        .unwrap()
        .id;
    assert!(
        team::update_member(&pool, other, owner, actor, Some("admin"))
            .await
            .unwrap()
    );
    let profile = || {
        let mut profile = team::Profile::validate(
            " Branch ",
            "sales",
            &["US".into()],
            Some(Some("building-2".into())),
        )
        .unwrap();
        profile.timezone = Some("Europe/Berlin".parse().unwrap());
        profile
    };
    assert!(
        !team::update_profile(&pool, HOME, actor, profile())
            .await
            .unwrap()
    );
    let image = Logo {
        mime_type: "image/png".into(),
        data: vec![1, 2, 3],
    };
    for _ in 0..2 {
        assert!(
            team::update_profile(&pool, other, actor, profile())
                .await
                .unwrap()
        );
        assert!(
            team::set_tenant_logo(&pool, other, actor, Some(&image))
                .await
                .unwrap()
        );
    }
    let membership = team::memberships(&pool, actor).await.unwrap().remove(0);
    assert_eq!(membership.timezone, "Europe/Berlin");
    let metadata = membership.metadata;
    assert_eq!(metadata.tags, ["us"]);
    assert_eq!(metadata.icon.as_deref(), Some("building-2"));
    let logo = team::tenant_logo(&pool, other, actor)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(metadata.logo_version, logo.version);
    assert_eq!(logo.data, image.data);
    let stranger = users::create(&pool, HOME, "stranger@example.test", "", "unused")
        .await
        .unwrap()
        .id;
    assert!(
        team::tenant_logo(&pool, other, stranger)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        !team::set_tenant_logo(&pool, other, stranger, None)
            .await
            .unwrap()
    );
    assert!(
        team::set_tenant_logo(&pool, other, owner, None)
            .await
            .unwrap()
    );
    assert!(
        team::tenant_logo(&pool, other, actor)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        team::update_member(&pool, other, owner, actor, Some("editor"))
            .await
            .unwrap()
    );
    let mut denied = profile();
    denied.timezone = Some("UTC".parse().unwrap());
    assert!(
        !team::update_profile(&pool, other, actor, denied)
            .await
            .unwrap()
    );
    assert_eq!(
        team::memberships(&pool, actor).await.unwrap()[0].timezone,
        "Europe/Berlin"
    );
    let events: Vec<String> = sqlx::query_scalar("SELECT action FROM audit_events WHERE tenant_id=$1 AND action IN ('tenant.profile_update','tenant.logo_update') ORDER BY action")
        .bind(other).fetch_all(&pool).await.unwrap();
    assert_eq!(
        events,
        [
            "tenant.logo_update",
            "tenant.logo_update",
            "tenant.profile_update"
        ]
    );
}
