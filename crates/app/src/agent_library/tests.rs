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
        description: "Handle tickets".into(),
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
    assert!(
        publish(&pool, TENANT, actor, "support", &id, Some(1))
            .await
            .is_err()
    );
    let (rows, _) = directory(&pool, TENANT, "TICK", false, 0).await.unwrap();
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
        directory(&pool, TENANT, "", false, 0)
            .await
            .unwrap()
            .0
            .is_empty()
    );
    let (rows, _) = directory(&pool, TENANT, "", true, 0).await.unwrap();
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
    assert!(directory(&pool, TENANT, "", false, 0).await.unwrap().0[0].changed);
}
