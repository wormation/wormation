use serde_json::json;
use wormation_credentials::{Address, descriptor::MQTT_PROTOCOL_VERSION};
use wormation_db::event_triggers::{self, Event, Outcome, PollResult};
use wormation_db::{
    DEFAULT_TENANT_ID, DbError, PgPool, Uuid, credentials, flows, runs, triggers, users, versions,
};
use wormation_engine::FlowDefinition;
use wormation_triggers::registrations;

const TENANT: Uuid = DEFAULT_TENANT_ID;

fn definition(path: &str) -> FlowDefinition {
    serde_json::from_value(json!({
        "nodes": [
            {"id": "web", "type": "trigger.webhook", "config": {"path": path}},
            {"id": "cron", "type": "trigger.cron", "config": {"expression": "*/15 * * * *"}}
        ],
        "edges": []
    }))
    .unwrap()
}

async fn save(
    pool: &PgPool,
    tenant: Uuid,
    id: Option<Uuid>,
    enabled: bool,
    definition: &FlowDefinition,
) -> wormation_db::Result<flows::FlowRow> {
    let registrations = registrations(definition).unwrap();
    flows::save(
        pool,
        tenant,
        flows::Save {
            id,
            name: "Trigger fixture",
            definition,
            enabled,
            settings: None,
            credentials: &[],
            registrations: &registrations,
        },
    )
    .await
    .map(Option::unwrap)
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn event_polls_fence_reclaims_and_commit_receipts_with_runs(pool: PgPool) {
    let graph: FlowDefinition = serde_json::from_value(json!({
        "nodes": [{"id":"rss","type":"trigger.rss","config":{"url":"https://example.org/feed"}}]
    }))
    .unwrap();
    let flow = save(&pool, TENANT, None, true, &graph).await.unwrap();
    let health = || async {
        triggers::list(&pool, TENANT, flow.id)
            .await
            .unwrap()
            .pop()
            .unwrap()
            .poll
    };
    let initial = health().await;
    assert!(initial.last_attempt_at.is_none());
    assert!(initial.next_poll_at.is_some());
    let (a, b) = tokio::join!(event_triggers::claim(&pool), event_triggers::claim(&pool));
    let first = a
        .unwrap()
        .xor(b.unwrap())
        .expect("one replica claims the poll");
    let polling = health().await;
    assert!(polling.in_progress && !polling.overdue && polling.last_attempt_at.is_some());
    assert!(polling.next_poll_at.is_none());
    let due_now = || {
        sqlx::query("UPDATE trigger_registrations SET next_fire_at = now() WHERE tenant_id = $1 AND flow_id = $2")
        .bind(TENANT).bind(flow.id)
    };
    sqlx::query(
        "UPDATE trigger_registrations
         SET next_fire_at = now() - interval '1 second', poll_lease_until = now() - interval '1 second'
         WHERE tenant_id = $1 AND flow_id = $2",
    )
    .bind(TENANT)
    .bind(flow.id)
    .execute(&pool)
    .await
    .unwrap();
    let overdue = health().await;
    assert!(overdue.overdue && !overdue.in_progress);
    due_now().execute(&pool).await.unwrap();
    let second = event_triggers::claim(&pool).await.unwrap().unwrap();
    let event = |cursor| PollResult::Success {
        events: vec![Event {
            key: [42; 32],
            input: json!({"title":"An entry"}),
        }],
        cursor,
    };
    assert_eq!(
        event_triggers::finish(&pool, &first, PollResult::SourceError)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        event_triggers::finish(&pool, &second, event(Some(json!({"offset":4}))))
            .await
            .unwrap(),
        Some(1)
    );
    let succeeded = health().await;
    assert_eq!(succeeded.outcome, Some(Outcome::RunsEnqueued));
    assert!(succeeded.last_success_at.is_some() && succeeded.next_poll_at.is_some());
    due_now().execute(&pool).await.unwrap();
    let failing = event_triggers::claim(&pool).await.unwrap().unwrap();
    assert_eq!(
        event_triggers::finish(&pool, &failing, PollResult::TimedOut)
            .await
            .unwrap(),
        Some(0)
    );
    let timed_out = health().await;
    assert_eq!(timed_out.outcome, Some(Outcome::TimedOut));
    assert_eq!(timed_out.last_success_at, succeeded.last_success_at);
    save(&pool, TENANT, Some(flow.id), true, &graph)
        .await
        .unwrap();
    due_now().execute(&pool).await.unwrap();
    let next = event_triggers::claim(&pool).await.unwrap().unwrap();
    assert_eq!(next.state.0["offset"], 4);
    assert_eq!(
        event_triggers::finish(&pool, &next, event(None))
            .await
            .unwrap(),
        Some(0)
    );
    assert_eq!(health().await.outcome, Some(Outcome::NoRuns));
    let runs: i64 =
        sqlx::query_scalar("SELECT count(*) FROM runs WHERE tenant_id = $1 AND flow_id = $2")
            .bind(TENANT)
            .bind(flow.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(runs, 1);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn editing_an_mqtt_protocol_restarts_the_session_and_preserves_receipts(pool: PgPool) {
    let owner = users::create(&pool, TENANT, "mqtt@example.invalid", "Test", "unused")
        .await
        .unwrap();
    let address = Address {
        tenant: TENANT,
        credential: Uuid::new_v4(),
    };
    credentials::create(
        &pool,
        credentials::Create {
            address,
            owner: owner.id,
            name: "MQTT",
            kind: "mqtt",
            key_id: "fixture",
            sealed_fields: &Default::default(),
            public_meta: &[("host".into(), "mqtt.example.invalid".into())].into(),
            inbound_verifier: None,
        },
    )
    .await
    .unwrap();
    let graph: FlowDefinition = serde_json::from_value(json!({
        "nodes": [{"id":"mqtt","type":"trigger.mqtt","config":{"topic":"events","credential":address.credential}}]
    }))
    .unwrap();
    let flow = save(&pool, TENANT, None, true, &graph).await.unwrap();
    let update_version = |version: &'static str| {
        let pool = &pool;
        async move {
            credentials::update(
                pool,
                address,
                "",
                "fixture",
                &Default::default(),
                &[(MQTT_PROTOCOL_VERSION.into(), version.into())].into(),
                None,
            )
            .await
            .unwrap()
            .unwrap()
        }
    };
    let event = || PollResult::Success {
        events: vec![Event {
            key: [42; 32],
            input: json!({"topic":"events","payload":{"id":"retained"}}),
        }],
        cursor: None,
    };
    let original = event_triggers::claim(&pool).await.unwrap().unwrap();
    assert_eq!(original.mqtt_session_id(), original.generation);
    update_version("3.1.1").await;
    assert!(event_triggers::claim(&pool).await.unwrap().is_none());
    assert_eq!(
        event_triggers::finish(&pool, &original, event())
            .await
            .unwrap(),
        Some(1)
    );

    sqlx::query("UPDATE trigger_registrations SET next_fire_at = now() WHERE tenant_id = $1 AND flow_id = $2")
        .bind(TENANT)
        .bind(flow.id)
        .execute(&pool)
        .await
        .unwrap();
    let stale = event_triggers::claim(&pool).await.unwrap().unwrap();
    let updated = update_version("3.1").await;
    assert_eq!(updated.id, address.credential);
    assert_eq!(updated.public_meta.0[MQTT_PROTOCOL_VERSION], "3.1");
    let changed = event_triggers::claim(&pool).await.unwrap().unwrap();
    assert_eq!(changed.generation, original.generation);
    assert_ne!(changed.mqtt_session_id(), original.mqtt_session_id());
    assert_eq!(
        event_triggers::finish(&pool, &stale, event())
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        event_triggers::finish(&pool, &changed, event())
            .await
            .unwrap(),
        Some(0)
    );

    update_version("3.1.1").await;
    let switched_back = event_triggers::claim(&pool).await.unwrap().unwrap();
    assert_ne!(switched_back.mqtt_session_id(), original.mqtt_session_id());
    assert_ne!(switched_back.mqtt_session_id(), changed.mqtt_session_id());
    assert_eq!(
        event_triggers::finish(&pool, &switched_back, event())
            .await
            .unwrap(),
        Some(0)
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn event_poll_health_follows_the_published_registration(pool: PgPool) {
    let graph = |url: &str| {
        serde_json::from_value(json!({
            "nodes": [{"id":"rss","type":"trigger.rss","config":{"url":url}}]
        }))
        .unwrap()
    };
    let original = graph("https://example.org/first");
    let flow = save(&pool, TENANT, None, true, &original).await.unwrap();
    let claim = event_triggers::claim(&pool).await.unwrap().unwrap();
    assert_eq!(
        event_triggers::finish(&pool, &claim, PollResult::SourceError)
            .await
            .unwrap(),
        Some(0)
    );
    let health = triggers::list(&pool, TENANT, flow.id).await.unwrap();
    assert_eq!(health[0].poll.outcome, Some(Outcome::SourceError));
    assert!(
        triggers::list(&pool, Uuid::new_v4(), flow.id)
            .await
            .unwrap()
            .is_empty()
    );

    let replacement = graph("https://example.org/second");
    let draft = save(&pool, TENANT, Some(flow.id), true, &replacement)
        .await
        .unwrap();
    let replacements = registrations(&replacement).unwrap();
    let published = versions::publish(
        &pool,
        TENANT,
        versions::Publish {
            table_authority: Default::default(),
            flow: flow.id,
            draft_version: draft.draft_version,
            published_version: draft.published_version,
            actor: None,
            registrations: &replacements,
            credentials: &[],
        },
    )
    .await
    .unwrap()
    .unwrap();
    let health = triggers::list(&pool, TENANT, flow.id).await.unwrap();
    assert_eq!(health[0].poll.outcome, None);
    assert!(health[0].poll.last_attempt_at.is_none());
    let active_claim = event_triggers::claim(&pool).await.unwrap().unwrap();
    versions::set_active(&pool, &published, None, false, &replacements)
        .await
        .unwrap();
    assert_eq!(
        event_triggers::finish(&pool, &active_claim, PollResult::TimedOut)
            .await
            .unwrap(),
        None
    );
    assert!(
        triggers::list(&pool, TENANT, flow.id)
            .await
            .unwrap()
            .is_empty()
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn registrations_follow_activation_and_are_unique_within_a_tenant(pool: PgPool) {
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO tenants (slug, name) VALUES ('other', 'Other') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let graph = definition("orders/new");
    let first = save(&pool, TENANT, None, true, &graph).await.unwrap();
    let inactive = save(&pool, TENANT, None, false, &graph).await.unwrap();
    let other_flow = save(&pool, other, None, true, &graph).await.unwrap();
    let registrations = registrations(&graph).unwrap();
    let inactive = versions::publish(
        &pool,
        TENANT,
        versions::Publish {
            table_authority: Default::default(),
            flow: inactive.id,
            draft_version: 1,
            published_version: None,
            actor: None,
            registrations: &registrations,
            credentials: &[],
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert!(matches!(
        versions::set_active(&pool, &inactive, None, true, &registrations).await,
        Err(DbError::WebhookPathTaken)
    ));
    assert!(
        !flows::get(&pool, TENANT, inactive.id)
            .await
            .unwrap()
            .unwrap()
            .enabled
    );
    let route = triggers::lookup_webhook(&pool, "default", "orders/new")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(route.flow_id, first.id);
    assert_eq!(
        triggers::lookup_webhook(&pool, "other", "orders/new")
            .await
            .unwrap()
            .unwrap()
            .flow_id,
        other_flow.id
    );
    let changed = definition("orders/changed");
    let draft = save(&pool, TENANT, Some(first.id), true, &changed)
        .await
        .unwrap();
    let previous_run = triggers::enqueue_webhook(&pool, &route, &json!({}))
        .await
        .unwrap()
        .unwrap();
    let previous = runs::get(&pool, TENANT, previous_run)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(previous.summary.flow_version, Some(1));
    assert_eq!(previous.definition.0, graph);
    assert!(
        triggers::lookup_webhook(&pool, "default", "orders/changed")
            .await
            .unwrap()
            .is_none()
    );
    let changed_registrations = wormation_triggers::registrations(&changed).unwrap();
    let published = versions::publish(
        &pool,
        TENANT,
        versions::Publish {
            table_authority: Default::default(),
            flow: draft.id,
            draft_version: draft.draft_version,
            published_version: Some(1),
            actor: None,
            registrations: &changed_registrations,
            credentials: &[],
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert!(
        triggers::enqueue_webhook(&pool, &route, &json!({}))
            .await
            .unwrap()
            .is_none()
    );
    let new_route = triggers::lookup_webhook(&pool, "default", "orders/changed")
        .await
        .unwrap()
        .unwrap();
    let run = triggers::enqueue_webhook(&pool, &new_route, &json!({}))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        runs::status(&pool, TENANT, run)
            .await
            .unwrap()
            .unwrap()
            .flow_version,
        Some(2)
    );
    let old = versions::get(&pool, TENANT, first.id, 1)
        .await
        .unwrap()
        .unwrap();
    let restored = save(&pool, TENANT, Some(first.id), true, &old.definition.0)
        .await
        .unwrap();
    assert_eq!(
        (restored.draft_version, restored.published_version),
        (3, Some(2))
    );
    assert_eq!(
        versions::history(&pool, TENANT, first.id, None, 10)
            .await
            .unwrap()
            .len(),
        3
    );
    versions::set_active(&pool, &published, None, false, &[])
        .await
        .unwrap()
        .unwrap();
    assert!(
        triggers::list(&pool, TENANT, first.id)
            .await
            .unwrap()
            .is_empty()
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn webhook_quota_is_shared_across_request_handlers(pool: PgPool) {
    let mut graph = definition("limited");
    graph.nodes[0].config["requestsPerMinute"] = json!(1);
    let flow = save(&pool, TENANT, None, true, &graph).await.unwrap();
    let route = triggers::lookup_webhook(&pool, "default", "limited")
        .await
        .unwrap()
        .unwrap();
    let input = json!({});
    // Seed the current window to avoid a wall-clock dependency on the minute boundary.
    sqlx::query(
        "INSERT INTO webhook_request_windows (tenant_id, flow_id, node_id, started_at, accepted)
         VALUES ($1, $2, 'web', statement_timestamp() + interval '1 minute', 0)",
    )
    .bind(TENANT)
    .bind(flow.id)
    .execute(&pool)
    .await
    .unwrap();
    let (a, b) = tokio::join!(
        triggers::enqueue_webhook(&pool, &route, &input),
        triggers::enqueue_webhook(&pool, &route, &input),
    );
    assert!(matches!(
        (a, b),
        (Ok(Some(_)), Err(DbError::WebhookRateLimited))
            | (Err(DbError::WebhookRateLimited), Ok(Some(_)))
    ));
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn concurrent_schedulers_enqueue_a_missed_cron_once(pool: PgPool) {
    let graph = definition("orders");
    let flow = save(&pool, TENANT, None, true, &graph).await.unwrap();
    sqlx::query(
        "UPDATE trigger_registrations SET next_fire_at = now() - interval '1 hour' WHERE kind = 'cron'",
    ).execute(&pool).await.unwrap();
    let before = triggers::list(&pool, TENANT, flow.id).await.unwrap()[0].next_fire_at;
    save(&pool, TENANT, Some(flow.id), true, &graph)
        .await
        .unwrap();
    assert_eq!(
        triggers::list(&pool, TENANT, flow.id).await.unwrap()[0].next_fire_at,
        before
    );
    let (a, b) = tokio::join!(triggers::fire_due(&pool), triggers::fire_due(&pool));
    assert_eq!(a.unwrap() + b.unwrap(), 1);
    let (trigger, node): (String, String) =
        sqlx::query_as("SELECT trigger, trigger_node FROM runs WHERE flow_id = $1")
            .bind(flow.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!((trigger.as_str(), node.as_str()), ("cron", "cron"));
    assert_eq!(triggers::fire_due(&pool).await.unwrap(), 0);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn only_one_request_consumes_an_editor_listener(pool: PgPool) {
    let owner = users::create(&pool, TENANT, "editor@example.invalid", "Editor", "unused")
        .await
        .unwrap();
    let graph = definition("orders");
    let flow = save(&pool, TENANT, None, false, &graph).await.unwrap();
    let config = wormation_triggers::Webhook::parse(&graph.node("web").unwrap().config).unwrap();
    let id = triggers::listen(
        &pool,
        triggers::Listen {
            table_authority: Default::default(),
            tenant: TENANT,
            user: owner.id,
            flow: flow.id,
            node: "web",
            config: &config,
            token_hash: b"fixture",
            definition: &graph,
            settings: None,
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        triggers::listener_status(&pool, TENANT, owner.id, id)
            .await
            .unwrap(),
        Some(None)
    );
    let input = json!({"body": {"order": 7}});
    let (one, two) = tokio::join!(
        triggers::enqueue_listener(&pool, TENANT, id, &input, true),
        triggers::enqueue_listener(&pool, TENANT, id, &input, true)
    );
    let (one, two) = (one.unwrap(), two.unwrap());
    assert_ne!(one.is_some(), two.is_some());
    let run = one.or(two).unwrap();
    assert!(
        wormation_db::runs::get(&pool, TENANT, run)
            .await
            .unwrap()
            .unwrap()
            .trace_detail
    );
    assert_eq!(
        triggers::listener_status(&pool, TENANT, owner.id, id)
            .await
            .unwrap(),
        Some(Some(run))
    );
    assert_eq!(
        triggers::listener_status(&pool, TENANT, Uuid::new_v4(), id)
            .await
            .unwrap(),
        None
    );
    assert!(
        triggers::lookup_listener(&pool, "default", "orders", b"fixture")
            .await
            .unwrap()
            .is_none()
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn a_source_from_a_newer_release_does_not_block_other_triggers(pool: PgPool) {
    let graph: FlowDefinition = serde_json::from_value(json!({"nodes": [
        {"id":"newer","type":"trigger.rss","config":{"url":"https://example.org/newer"}},
        {"id":"known","type":"trigger.rss","config":{"url":"https://example.org/known"}},
    ]}))
    .unwrap();
    save(&pool, TENANT, None, true, &graph).await.unwrap();
    sqlx::query(
        "UPDATE trigger_registrations SET config = jsonb_set(config, '{source}', '\"future\"'),
             next_fire_at = now() - interval '1 minute' WHERE node_id = 'newer'",
    )
    .execute(&pool)
    .await
    .unwrap();
    // The lease of the unreadable trigger still advances, so the next claim moves on.
    assert!(event_triggers::claim(&pool).await.is_err());
    let known = event_triggers::claim(&pool).await.unwrap().unwrap();
    assert_eq!(known.node_id, "known");
    assert!(event_triggers::claim(&pool).await.unwrap().is_none());
}

#[sqlx::test(migrations = false)]
#[ignore = "needs Postgres (just test-db)"]
async fn fresh_db_strava_links_move_to_callback_accounts_with_their_age(pool: PgPool) {
    use wormation_db::{DEFAULT_TENANT_ID as TENANT, MIGRATOR, triggers::callback_ingress};
    MIGRATOR.run_to(20261223190000, &pool).await.unwrap();
    sqlx::query(
        "INSERT INTO strava_athletes (tenant_id, application_id, athlete_id, linked_at)
         VALUES ($1, 111, 222, to_timestamp(1000)), ($1, 111, 333, to_timestamp(5000))",
    )
    .bind(TENANT)
    .execute(&pool)
    .await
    .unwrap();
    MIGRATOR.run(&pool).await.unwrap();
    let app = callback_ingress::App {
        tenant: TENANT,
        package: "strava",
        kind: "strava.activity",
        app: "111",
    };
    // A deauthorization from second 2000 is newer than the first link only.
    for (account, removed) in [("222", true), ("333", false)] {
        assert_eq!(
            callback_ingress::unlink(&pool, app, account, Some(2000))
                .await
                .unwrap(),
            removed
        );
    }
    let left: Vec<(String, String, String, String)> =
        sqlx::query_as("SELECT package, kind, app, account FROM callback_accounts")
            .fetch_all(&pool)
            .await
            .unwrap();
    let expected = ("strava", "strava.activity", "111", "333");
    assert_eq!(left.len(), 1);
    let (package, kind, app, account) = &left[0];
    assert_eq!((&**package, &**kind, &**app, &**account), expected);
}
