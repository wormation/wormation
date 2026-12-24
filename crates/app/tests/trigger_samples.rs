use serde_json::json;
use wormation_app::{
    Error,
    trigger_samples::{Action, Caller, Draft, get, load, prepare},
};
use wormation_db::{
    DEFAULT_TENANT_ID as TENANT, PgPool, Uuid, flows, queue, retention::FlowSettings,
};
use wormation_engine::FlowDefinition;

async fn save(pool: &PgPool, definition: &FlowDefinition) -> Uuid {
    flows::save(
        pool,
        TENANT,
        flows::Save {
            id: None,
            name: "Trigger sample fixture",
            definition,
            enabled: false,
            settings: None,
            credentials: &[],
            registrations: &[],
        },
    )
    .await
    .unwrap()
    .unwrap()
    .id
}

fn caller() -> Caller {
    Caller {
        tenant: TENANT,
        actor: Uuid::new_v4(),
        can_test: true,
        can_use_credentials: true,
        can_read_runs: true,
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn ready_samples_are_bound_to_flow_trigger_config_and_environment(pool: PgPool) {
    let graph: FlowDefinition = serde_json::from_value(json!({
        "nodes": [{"id":"start","type":"trigger.start"}, {"id":"target","type":"core.set"},
                  {"id":"elsewhere","type":"trigger.start"}],
        "edges":[{"from":"start","to":"target"}]
    }))
    .unwrap();
    let flow = save(&pool, &graph).await;
    let caller = caller();
    let draft = || Draft {
        flow,
        definition: &graph,
        trigger: "start",
        settings: None,
    };
    let input = json!([{"id":1}, {"second":2}]);
    let sample = prepare(&pool, caller, draft(), Action::Example(input.clone()))
        .await
        .unwrap()
        .sample;
    assert_eq!(
        load(&pool, caller, draft(), "target", sample.id)
            .await
            .unwrap()
            .input,
        input
    );
    assert!(matches!(
        load(&pool, caller, draft(), "elsewhere", sample.id).await,
        Err(Error::Invalid(_))
    ));
    let foreign = Caller {
        tenant: Uuid::new_v4(),
        ..caller
    };
    assert!(matches!(
        prepare(&pool, foreign, draft(), Action::Generate).await,
        Err(Error::NotFound(_))
    ));
    assert!(matches!(
        get(&pool, foreign, sample.id).await,
        Err(Error::NotFound(_))
    ));
    let changed = FlowSettings {
        environment: Some("review".into()),
        ..Default::default()
    };
    let changed_settings = Draft {
        settings: Some(&changed),
        ..draft()
    };
    assert!(matches!(
        load(&pool, caller, changed_settings, "target", sample.id).await,
        Err(Error::Conflict(_))
    ));
    let mut changed_graph = graph.clone();
    changed_graph.nodes[0].config = json!({"changed": true});
    let changed_draft = Draft {
        definition: &changed_graph,
        ..draft()
    };
    assert!(matches!(
        load(&pool, caller, changed_draft, "target", sample.id).await,
        Err(Error::Conflict(_))
    ));
    let oversized = prepare(
        &pool,
        caller,
        draft(),
        Action::Example(json!({"text":"x".repeat(256 * 1024)})),
    )
    .await
    .unwrap()
    .sample;
    assert_eq!(oversized.status, "oversized");
    assert!(oversized.input.is_none());
    assert!(matches!(
        load(&pool, caller, draft(), "target", oversized.id).await,
        Err(Error::Conflict(_))
    ));
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn synthetic_error_and_schedule_samples_do_not_enqueue_or_register_triggers(pool: PgPool) {
    let graph: FlowDefinition = serde_json::from_value(json!({
        "nodes": [
            {"id":"error","type":wormation_triggers::ERROR},
            {"id":"cron","type":wormation_triggers::CRON,"config":{"expression":"*/15 * * * *","timezone":"Europe/Berlin"}},
            {"id":"mail","type":wormation_triggers::event::IMAP,"config":{"mailbox":"INBOX","credential":Uuid::new_v4()}}
        ]
    })).unwrap();
    let flow = save(&pool, &graph).await;
    let caller = caller();
    let draft = |trigger| Draft {
        flow,
        definition: &graph,
        trigger,
        settings: None,
    };
    let synthetic = prepare(&pool, caller, draft("error"), Action::Generate)
        .await
        .unwrap();
    assert_eq!(
        synthetic.sample.input.unwrap().0["error"],
        "Example failure"
    );
    let tick = prepare(&pool, caller, draft("cron"), Action::Generate)
        .await
        .unwrap();
    let tick = tick.sample.input.unwrap().0;
    assert_eq!(tick["timezone"], "Europe/Berlin");
    assert!(matches!(
        prepare(&pool, caller, draft("mail"), Action::Capture).await,
        Err(Error::Invalid(_))
    ));
    let without_credentials = Caller {
        can_use_credentials: false,
        ..caller
    };
    assert!(matches!(
        prepare(&pool, without_credentials, draft("mail"), Action::Capture).await,
        Err(Error::Permission(_))
    ));
    assert_eq!(
        wormation_db::runs::list(&pool, TENANT, flow, 10, 0)
            .await
            .unwrap()
            .1,
        0
    );
    assert!(
        wormation_db::triggers::list(&pool, TENANT, flow)
            .await
            .unwrap()
            .is_empty()
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn only_authorized_retained_github_and_strava_events_can_be_loaded(pool: PgPool) {
    for (kind, trigger) in [
        (wormation_triggers::github::KIND, "github_issues"),
        (wormation_triggers::strava::KIND, "strava_activity"),
    ] {
        let definition: FlowDefinition = serde_json::from_value(json!({
            "nodes":[{"id":"event","type":kind},{"id":"target","type":"core.set"}],
            "edges":[{"from":"event","to":"target"}]
        }))
        .unwrap();
        let flow = save(&pool, &definition).await;
        let caller = caller();
        let draft = || Draft {
            flow,
            definition: &definition,
            trigger: "event",
            settings: None,
        };
        let input =
            wormation_triggers::sample::example(kind, &json!({}), chrono::Utc::now()).unwrap();
        let run = queue::enqueue(
            &pool,
            TENANT,
            flow,
            queue::Start {
                node: Some("event"),
                ..queue::Start::new(trigger, queue::RunMode::Trigger)
            },
            &input,
            Some(&definition),
        )
        .await
        .unwrap()
        .unwrap();
        let finish = |retain| {
            sqlx::query(
            "UPDATE runs SET status = 'succeeded', finished_at = now(),
             data_policy = CASE WHEN $3 THEN 'full'::execution_data_policy ELSE 'none'::execution_data_policy END
             WHERE tenant_id = $1 AND id = $2",
        ).bind(TENANT).bind(run).bind(retain)
        };
        finish(false).execute(&pool).await.unwrap();
        assert!(matches!(
            prepare(&pool, caller, draft(), Action::Retained(run)).await,
            Err(Error::NotFound(_))
        ));
        finish(true).execute(&pool).await.unwrap();
        let unauthorized = Caller {
            can_read_runs: false,
            ..caller
        };
        assert!(matches!(
            prepare(&pool, unauthorized, draft(), Action::Retained(run)).await,
            Err(Error::Permission(_))
        ));
        let other_flow = save(&pool, &definition).await;
        assert!(matches!(
            prepare(
                &pool,
                caller,
                Draft {
                    flow: other_flow,
                    ..draft()
                },
                Action::Retained(run)
            )
            .await,
            Err(Error::NotFound(_))
        ));
        let sample = prepare(&pool, caller, draft(), Action::Retained(run))
            .await
            .unwrap()
            .sample;
        assert!(matches!(
            get(&pool, unauthorized, sample.id).await,
            Err(Error::Permission(_))
        ));
        assert_eq!(
            load(&pool, caller, draft(), "target", sample.id)
                .await
                .unwrap()
                .input,
            input
        );
        assert!(
            wormation_db::runs::delete(&pool, TENANT, run)
                .await
                .unwrap()
        );
        assert!(matches!(
            get(&pool, caller, sample.id).await,
            Err(Error::NotFound(_))
        ));
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn installed_callback_triggers_use_their_declared_samples(pool: PgPool) {
    use wormation_db::{plugins, triggers::callback_ingress};
    let node = "tenantpkg.shop.shop.order@1.0.0:fixture";
    let mut tx = pool.begin().await.unwrap();
    let result = plugins::install(
        &mut tx,
        TENANT,
        plugins::Upload {
            package: "shop",
            version: "1.0.0",
            kinds: &[node.into()],
            digest: &[1; 32],
            component: &[1],
            hosts: &[],
            credential: false,
            tenant_hosts: false,
            hosts_from_credentials: false,
            recipes: Default::default(),
            icon: "",
            icons: json!({}),
        },
        &[2; 32],
        None,
        None,
        plugins::Provider::Standalone,
    )
    .await
    .unwrap();
    let declaration = serde_json::from_value(json!({
        "challenge":"hub-json",
        "app":{"field":"app"},
        "source":"/subscription",
        "account":{"event":"/shop","field":"shop"},
        "example":{"subscription":"s1","shop":"eu","order":7},
    }))
    .unwrap();
    let declared = [(node.to_owned(), declaration)].into();
    callback_ingress::record(&mut tx, TENANT, &result, &declared)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let graph: FlowDefinition = serde_json::from_value(json!({
        "nodes":[{"id":"start","type":node,"config":{"app":"a","shop":"eu"}},
                 {"id":"target","type":"core.set"}],
        "edges":[{"from":"start","to":"target"}]
    }))
    .unwrap();
    let flow = save(&pool, &graph).await;
    let draft = || Draft {
        flow,
        definition: &graph,
        trigger: "start",
        settings: None,
    };
    // A disabled version offers no samples.
    assert!(matches!(
        prepare(&pool, caller(), draft(), Action::Generate).await,
        Err(Error::NotFound(_))
    ));
    sqlx::query("UPDATE plugin_versions SET enabled = true")
        .execute(&pool)
        .await
        .unwrap();
    let caller = caller();
    let sample = prepare(&pool, caller, draft(), Action::Generate)
        .await
        .unwrap()
        .sample;
    let input = load(&pool, caller, draft(), "target", sample.id)
        .await
        .unwrap()
        .input;
    let event = json!({"subscription":"s1","shop":"eu","order":7});
    let expected = json!({"verified":false,"applicationId":"example","event":event});
    assert_eq!(input, expected);
    let mut incomplete = expected.clone();
    incomplete["event"].as_object_mut().unwrap().remove("shop");
    assert!(matches!(
        prepare(&pool, caller, draft(), Action::Example(incomplete)).await,
        Err(Error::Invalid(_))
    ));
}
