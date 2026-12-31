use super::*;
use wormation_db::{DEFAULT_TENANT_ID as TENANT, flows};

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn agent_library_conflicts_history_usage_and_isolation(pool: PgPool) {
    let actor = Uuid::new_v4();
    let other = Uuid::new_v4();
    let edit = |id: String, version, instructions: &str| Request {
        id,
        version,
        name: "support".into(),
        description: format!("Handle tickets: {}", "ü".repeat(600)),
        instructions: instructions.into(),
        aliases: vec!["lookup".into()],
        purposes: HashMap::from([("lookup".into(), "Private editor hint".into())]),
        ..Default::default()
    };
    let draft = save(&pool, TENANT, actor, edit(String::new(), Some(0), "First"))
        .await
        .unwrap();
    let id = draft.id.to_string();
    assert!(matches!(
        save(
            &pool,
            TENANT,
            other,
            edit(String::new(), Some(0), "Overwrite")
        )
        .await,
        Err(Error::Conflict(_))
    ));
    let first = publish(&pool, TENANT, actor, "support", &id, Some(1))
        .await
        .unwrap();
    assert_eq!(first.purposes["lookup"], "Private editor hint");
    assert_eq!(first.description, draft.description);
    assert!(
        publish(&pool, TENANT, actor, "support", &id, Some(1))
            .await
            .is_err()
    );
    let (rows, _) = directory(&pool, TENANT, "TICK", false, 0, Location::default())
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert!(!rows[0].changed);
    let mut rename = edit(id.clone(), Some(2), "Rename");
    rename.name = "renamed".into();
    assert!(save(&pool, TENANT, actor, rename).await.is_err());
    let (a, b) = tokio::join!(
        save(&pool, TENANT, actor, edit(id.clone(), Some(2), "Second")),
        save(&pool, TENANT, other, edit(id.clone(), Some(2), "Third"))
    );
    assert!(matches!(
        (&a, &b),
        (Ok(_), Err(Error::Conflict(_))) | (Err(Error::Conflict(_)), Ok(_))
    ));
    let winner = a.or(b).unwrap();
    assert_eq!(draft.id, winner.id);
    let (rows, _) = history(&pool, TENANT, "", &first.id.to_string(), 0)
        .await
        .unwrap();
    assert_eq!(rows[0].instructions, winner.instructions);
    assert_eq!(rows[1].instructions, "First");
    assert!(
        history(&pool, other, "", &id, 0)
            .await
            .unwrap()
            .0
            .is_empty()
    );
    assert!(
        save(&pool, other, actor, edit(id.clone(), Some(3), "Other"))
            .await
            .is_err()
    );
    assert!(
        publish(&pool, TENANT, actor, "support", &id, Some(2))
            .await
            .is_err()
    );
    let second = publish(&pool, TENANT, actor, "support", &id, Some(3))
        .await
        .unwrap();
    let mut flow_id = None;
    for (revision, text) in [(first.id, true), (second.id, false)] {
        let pins = json!([{"id":revision,"bindings":{"lookup":"order"}}]);
        let definition = serde_json::from_value(json!({"nodes":[{"id":"agent","type":"ai.agent",
            "config":{"skills":if text {Value::String(pins.to_string())} else {pins}}}]}))
        .unwrap();
        let saved = flows::save(
            &pool,
            TENANT,
            flows::Save {
                id: flow_id,
                name: "Tickets",
                definition: &definition,
                enabled: true,
                settings: None,
                credentials: &[],
                registrations: &[],
            },
        )
        .await
        .unwrap()
        .unwrap();
        flow_id = Some(saved.id);
    }
    let (uses, _) = usage(&pool, TENANT, "support", 0).await.unwrap();
    assert_eq!(uses.len(), 2);
    assert!(uses[0].published && !uses[0].draft && uses[0].revision == 1);
    assert!(uses[1].draft && !uses[1].published && uses[1].revision == 2);
    assert!(
        usage(&pool, other, "support", 0)
            .await
            .unwrap()
            .0
            .is_empty()
    );
    assert_eq!(
        set_archived(&pool, TENANT, "support", true).await.unwrap(),
        3
    );
    assert!(
        directory(&pool, TENANT, "", false, 0, Location::default())
            .await
            .unwrap()
            .0
            .is_empty()
    );
    let (rows, _) = directory(&pool, TENANT, "", true, 0, Location::default())
        .await
        .unwrap();
    assert_eq!((rows[0].latest, rows[0].flows), (2, 1));
    assert_eq!(
        set_archived(&pool, TENANT, "support", false).await.unwrap(),
        3
    );
    let legacy = save(
        &pool,
        TENANT,
        actor,
        edit(String::new(), None, "Old client"),
    )
    .await
    .unwrap();
    assert_eq!(legacy.id, draft.id);
    assert!(
        directory(&pool, TENANT, "", false, 0, Location::default())
            .await
            .unwrap()
            .0[0]
            .changed
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn skill_folders_keep_revisions_scope_searches_and_reject_races(pool: PgPool) {
    let actor = Uuid::new_v4();
    let other: Uuid =
        sqlx::query_scalar("INSERT INTO tenants(slug,name) VALUES ('other','Other') RETURNING id")
            .fetch_one(&pool)
            .await
            .unwrap();
    let folder = async |parent: Option<Uuid>, name: &str| {
        folders::save(&pool, TENANT, None, parent, Some(name)).await
    };
    let create = async |name: &str, folder_id: Option<Uuid>| {
        save(
            &pool,
            TENANT,
            actor,
            Request {
                name: name.into(),
                description: "Handle requests".into(),
                instructions: "First".into(),
                version: Some(0),
                folder_id,
                ..Default::default()
            },
        )
        .await
    };
    let names = async |search: &str, archived, location| {
        directory(&pool, TENANT, search, archived, 0, location)
            .await
            .unwrap()
            .0
            .into_iter()
            .map(|s| s.name)
            .collect::<Vec<_>>()
    };
    let within = |folder, subfolders| Location {
        folder: Some(folder),
        subfolders,
        unfiled: false,
    };
    let unfiled = Location {
        unfiled: true,
        ..Default::default()
    };

    let support = folder(None, "  Support ").await.unwrap();
    assert_eq!(
        (support.name.as_str(), support.has_contents),
        ("Support", false)
    );
    let returns = folder(Some(support.id), "Returns").await.unwrap();
    assert_eq!(returns.path, ["Support", "Returns"]);
    let sales = folder(None, "Sales").await.unwrap();
    folder(Some(sales.id), "Returns").await.unwrap();
    for (parent, name) in [(None, "Support"), (Some(support.id), "Returns")] {
        assert!(matches!(
            folder(parent, name).await,
            Err(Error::AlreadyExists(_))
        ));
    }
    for name in [" ", "a\0b", &"x".repeat(121)] {
        assert!(matches!(folder(None, name).await, Err(Error::Invalid(_))));
    }

    let draft = create("refund", Some(returns.id)).await.unwrap();
    create("greeting", None).await.unwrap();
    assert!(create("lost", Some(Uuid::new_v4())).await.is_err());
    assert!(create("refund", Some(sales.id)).await.is_err());
    assert_eq!(
        names("", false, Location::default()).await,
        ["greeting", "refund"]
    );
    assert_eq!(names("", false, unfiled).await, ["greeting"]);
    assert!(names("", false, within(support.id, false)).await.is_empty());
    assert_eq!(names("", false, within(support.id, true)).await, ["refund"]);
    assert_eq!(
        names("support › ret", false, Location::default()).await,
        ["refund"]
    );
    assert!(
        names("support", false, within(sales.id, true))
            .await
            .is_empty()
    );
    assert!(
        directory(
            &pool,
            TENANT,
            "",
            false,
            0,
            Location {
                unfiled: true,
                ..within(sales.id, true)
            }
        )
        .await
        .is_err()
    );

    // A move leaves revisions alone and does not conflict with an open editor.
    let id = draft.id.to_string();
    let first = publish(&pool, TENANT, actor, "refund", &id, Some(1))
        .await
        .unwrap();
    assert_eq!(first.folder_id, None);
    let state = async || {
        sqlx::query_as::<_, (Uuid, i32, String, chrono::DateTime<chrono::Utc>)>(
            "SELECT id,version,actor,updated_at FROM agent_skills WHERE tenant_id=$1 AND name='refund' ORDER BY revision",
        )
        .bind(TENANT)
        .fetch_all(&pool)
        .await
        .unwrap()
    };
    let before = state().await;
    folders::move_skill(&pool, TENANT, "", &first.id.to_string(), Some(sales.id))
        .await
        .unwrap();
    assert_eq!(state().await, before);
    let edit = |version, folder_id| Request {
        id: id.clone(),
        name: "refund".into(),
        description: "Handle requests".into(),
        instructions: "Second".into(),
        version: Some(version),
        folder_id,
        ..Default::default()
    };
    assert!(
        save(&pool, TENANT, actor, edit(2, Some(returns.id)))
            .await
            .is_err()
    );
    let saved = save(&pool, TENANT, actor, edit(2, None)).await.unwrap();
    assert_eq!(saved.folder_id, Some(sales.id));
    let (rows, _) = history(&pool, TENANT, "refund", "", 0).await.unwrap();
    assert_eq!(rows[0].folder_path, ["Sales"]);
    assert!(rows[1].folder_id.is_none() && rows[1].folder_path.is_empty());

    // Archived skills keep their folder and block its deletion.
    folders::move_skill(&pool, TENANT, "refund", "", Some(returns.id))
        .await
        .unwrap();
    set_archived(&pool, TENANT, "refund", true).await.unwrap();
    assert_eq!(
        names("returns", true, Location::default()).await,
        ["refund"]
    );
    assert!(matches!(
        folders::delete(&pool, TENANT, returns.id).await,
        Err(Error::Conflict(_))
    ));
    set_archived(&pool, TENANT, "refund", false).await.unwrap();
    assert_eq!(
        names("", false, within(returns.id, false)).await,
        ["refund"]
    );

    // Reparenting without a name keeps it. Cycles fail, also when moves race.
    assert!(matches!(
        folders::save(&pool, TENANT, Some(support.id), Some(returns.id), None).await,
        Err(Error::Invalid(_))
    ));
    let (a, b) = tokio::join!(
        folders::save(&pool, TENANT, Some(support.id), Some(sales.id), None),
        folders::save(&pool, TENANT, Some(sales.id), Some(support.id), None)
    );
    assert!(a.is_ok() != b.is_ok());
    assert_eq!(folders::list(&pool, TENANT).await.unwrap().len(), 4);

    // Deletion races with a move and with creation: never a dangling skill.
    for round in 0..8 {
        let target = folder(None, &format!("Race {round}")).await.unwrap().id;
        let name = format!("race-{round}");
        let (deleted, placed) = if round % 2 == 0 {
            let (d, p) = tokio::join!(
                folders::delete(&pool, TENANT, target),
                folders::move_skill(&pool, TENANT, "greeting", "", Some(target))
            );
            (d.is_ok(), p.is_ok())
        } else {
            let (d, p) = tokio::join!(
                folders::delete(&pool, TENANT, target),
                create(&name, Some(target))
            );
            (d.is_ok(), p.is_ok())
        };
        assert!(deleted != placed);
    }

    // Foreign and missing IDs are indistinguishable.
    for id in [returns.id, Uuid::new_v4()] {
        for error in [
            folders::delete(&pool, other, id).await.unwrap_err(),
            folders::save(&pool, other, None, Some(id), Some("Mine"))
                .await
                .unwrap_err(),
            folders::save(&pool, other, Some(id), None, None)
                .await
                .unwrap_err(),
            folders::move_skill(&pool, other, "refund", "", Some(id))
                .await
                .unwrap_err(),
        ] {
            assert!(matches!(error, Error::NotFound("skill folder")));
        }
    }
    assert!(folders::list(&pool, other).await.unwrap().is_empty());
    folders::save(&pool, other, None, None, Some("Support"))
        .await
        .unwrap();
}
