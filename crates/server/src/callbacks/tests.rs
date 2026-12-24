use serde_json::Value;
use tokio::{net::TcpListener, task::JoinHandle};
use wormation_db::{DEFAULT_TENANT_ID, flows, versions};

use super::*;

const CALLBACK: &str = "local-strava-callback-fixture-32-characters";
const VERIFY: &str = "local-strava-verify-fixture";

async fn replica(pool: &PgPool, subscription_id: Option<i64>) -> (String, JoinHandle<()>) {
    let entries: Vec<StravaEntry> = serde_json::from_value(json!([{
        "applicationId":111, "tenantId":DEFAULT_TENANT_ID, "subscriptionId":subscription_id,
        "callbackToken":CALLBACK, "verifyToken":VERIFY,
    }]))
    .unwrap();
    let mut apps = Apps::default();
    apps.extend(entries.into_iter().map(Into::into)).unwrap();
    let router = router(pool.clone(), apps);
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!(
        "http://{}/strava/push/111/{CALLBACK}",
        socket.local_addr().unwrap()
    );
    let server = tokio::spawn(async move { axum::serve(socket, router).await.unwrap() });
    (base, server)
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn one_strava_callback_routes_only_linked_athletes_and_deduplicates_between_replicas(
    pool: PgPool,
) {
    install(&pool, "strava", NODE).await;
    let config = |athlete: &str, aspects: &str| json!({"applicationId":"111","athleteId":athlete,"aspects":aspects});
    let all = "create,update,delete";
    let first = save_plugin(&pool, "All activities", NODE, config("222", all)).await;
    let second = save_plugin(&pool, "Each new activity", NODE, config("222", "create")).await;
    let unknown = save_plugin(&pool, "Unlinked athlete", NODE, config("333", all)).await;
    callback_ingress::link(&pool, route("111"), "222")
        .await
        .unwrap();

    let (challenge_url, setup) = replica(&pool, None).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let response = client
        .get(&challenge_url)
        .query(&[
            ("hub.mode", "subscribe"),
            ("hub.verify_token", VERIFY),
            ("hub.challenge", "challenge-fixture"),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.json::<Value>().await.unwrap(),
        json!({"hub.challenge":"challenge-fixture"})
    );
    let wrong = client
        .get(&challenge_url)
        .query(&[
            ("hub.mode", "subscribe"),
            ("hub.verify_token", "wrong"),
            ("hub.challenge", "challenge-fixture"),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(wrong.status(), StatusCode::FORBIDDEN);
    setup.abort();

    let (a, replica_a) = replica(&pool, Some(444)).await;
    let (b, replica_b) = replica(&pool, Some(444)).await;
    let now = chrono::Utc::now().timestamp();
    let create = json!({
        "object_type":"activity","aspect_type":"create","object_id":555,
        "owner_id":222,"event_time":now,"subscription_id":444,
    });
    let wrong_path = client
        .post(a.replace(CALLBACK, "wrong-path-token"))
        .json(&create)
        .send()
        .await
        .unwrap();
    assert_eq!(wrong_path.status(), StatusCode::NOT_FOUND);
    let send = |url: &str, body: &Value| client.post(url).json(body).send();
    let mut wrong = create.clone();
    wrong["owner_id"] = json!(333);
    assert_eq!(send(&a, &wrong).await.unwrap().status(), StatusCode::OK);
    wrong["owner_id"] = json!(222);
    wrong["subscription_id"] = json!(999);
    assert_eq!(send(&a, &wrong).await.unwrap().status(), StatusCode::OK);
    let (one, two) = tokio::join!(send(&a, &create), send(&b, &create));
    assert_eq!(one.unwrap().status(), StatusCode::OK);
    assert_eq!(two.unwrap().status(), StatusCode::OK);

    let mut update = create.clone();
    update["aspect_type"] = json!("update");
    update["updates"] = json!({"title":"Coffee ride"});
    assert_eq!(send(&b, &update).await.unwrap().status(), StatusCode::OK);
    let mut deleted = create.clone();
    deleted["aspect_type"] = json!("delete");
    assert_eq!(send(&a, &deleted).await.unwrap().status(), StatusCode::OK);
    versions::set_active(&pool, &first, None, false, &[])
        .await
        .unwrap()
        .unwrap();
    let mut later = create.clone();
    later["object_id"] = json!(556);
    assert_eq!(send(&a, &later).await.unwrap().status(), StatusCode::OK);

    let revoked = json!({
        "object_type":"athlete","aspect_type":"update","object_id":222,
        "owner_id":222,"event_time":now,"subscription_id":444,"updates":{"authorized":"false"},
    });
    assert_eq!(send(&a, &revoked).await.unwrap().status(), StatusCode::OK);
    later["object_id"] = json!(557);
    assert_eq!(send(&b, &later).await.unwrap().status(), StatusCode::OK);

    let rows: Vec<(Uuid, String, sqlx::types::Json<Value>)> = sqlx::query_as(
        "SELECT flow_id, trigger_node, input FROM runs WHERE tenant_id = $1 AND trigger = $2",
    )
    .bind(DEFAULT_TENANT_ID)
    .bind(callback::REGISTRATION)
    .fetch_all(&pool)
    .await
    .unwrap();
    let aspects_for = |flow| {
        let mut aspects: Vec<_> = rows
            .iter()
            .filter(|(id, _, _)| *id == flow)
            .map(|(_, node, input)| {
                assert_eq!(node, "activity");
                assert_eq!(input["verified"], false);
                wormation_triggers::sample::check_fields(&declaration().contract(), input).unwrap();
                assert_eq!(input["event"]["owner_id"], 222);
                (
                    input["event"]["aspect_type"].as_str().unwrap(),
                    input["event"]["object_id"].as_i64().unwrap(),
                )
            })
            .collect();
        aspects.sort_unstable();
        aspects
    };
    assert_eq!(
        aspects_for(first.id),
        [("create", 555), ("delete", 555), ("update", 555)]
    );
    assert_eq!(aspects_for(second.id), [("create", 555), ("create", 556)]);
    assert!(aspects_for(unknown.id).is_empty());
    replica_a.abort();
    replica_b.abort();
}

fn route(app: &str) -> Route<'_> {
    Route {
        tenant: DEFAULT_TENANT_ID,
        package: "strava",
        kind: "strava.activity",
        app,
    }
}

const NODE: &str = "tenantpkg.strava.strava.activity@0.1.0:fixture";

fn declaration() -> callback::Declaration {
    serde_json::from_value(json!({
        "challenge":"hub-json",
        "app":{"field":"applicationId","integer":true},
        "source":"/subscription_id",
        "account":{"event":"/owner_id","field":"athleteId","integer":true},
        "positive":["/object_id","/owner_id","/event_time"],
        "require":[{"event":"/object_type","in":["activity"]}],
        "select":[{"event":"/aspect_type","field":"aspects","in":["create","update","delete"]}],
        "revoke":{"time":"/event_time","when":[
            {"event":"/object_type","in":["athlete"]},
            {"event":"/aspect_type","in":["update"]},
            {"event":"/object_id","same":"/owner_id"},
            {"event":"/updates/authorized","in":[false,"false"]},
        ]},
        "example":{"object_type":"activity","aspect_type":"create","object_id":42,"owner_id":1,
            "subscription_id":1,"event_time":1,"updates":{}},
    }))
    .unwrap()
}

/// Registers a package without compiling a component: callbacks must not need one.
async fn install(pool: &PgPool, package: &str, node: &str) -> Uuid {
    use wormation_db::plugins;
    let mut tx = pool.begin().await.unwrap();
    let mut result = plugins::install(
        &mut tx,
        DEFAULT_TENANT_ID,
        plugins::Upload {
            package,
            version: "0.1.0",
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
    let requests: plugins::Operations =
        [(node.to_owned(), [callback::REQUIREMENT.to_owned()].into())].into();
    plugins::record_operations(&mut tx, DEFAULT_TENANT_ID, &mut result, requests)
        .await
        .unwrap();
    let declared = [(node.to_owned(), declaration())].into();
    callback_ingress::record(&mut tx, DEFAULT_TENANT_ID, &result, &declared)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let plugins::UploadResult::Installed(version) = result else {
        panic!("not installed")
    };
    grant(pool, version.installation, true).await;
    version.installation
}

async fn grant(pool: &PgPool, installation: Uuid, granted: bool) {
    sqlx::query(
        "UPDATE plugin_versions SET enabled = true,
            operation_grants = CASE WHEN $2 THEN operation_requests ELSE '{}' END
         WHERE installation = $1",
    )
    .bind(installation)
    .bind(granted)
    .execute(pool)
    .await
    .unwrap();
}

async fn save_plugin(pool: &PgPool, name: &str, node: &str, config: Value) -> flows::FlowRow {
    let definition =
        serde_json::from_value(json!({"nodes":[{"id":"activity","type":node,"config":config}]}))
            .unwrap();
    let registrations = [wormation_triggers::Registration {
        node_id: "activity".into(),
        kind: wormation_triggers::Kind::Callback(declaration().resolve(node, &config).unwrap()),
    }];
    flows::save(
        pool,
        DEFAULT_TENANT_ID,
        flows::Save {
            id: None,
            name,
            definition: &definition,
            enabled: true,
            settings: None,
            credentials: &[],
            registrations: &registrations,
        },
    )
    .await
    .unwrap()
    .unwrap()
}

async fn inputs(pool: &PgPool, flow: Uuid) -> Vec<Value> {
    sqlx::query_scalar(
        "SELECT input FROM runs WHERE tenant_id = $1 AND flow_id = $2 ORDER BY created_at",
    )
    .bind(DEFAULT_TENANT_ID)
    .bind(flow)
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn outcome(pool: &PgPool, flow: Uuid) -> Option<String> {
    sqlx::query_scalar("SELECT delivery_outcome FROM trigger_registrations WHERE flow_id = $1")
        .bind(flow)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn plugin_flows_share_the_existing_strava_callback(pool: PgPool) {
    let installation = install(&pool, "strava", NODE).await;
    let other_node = "tenantpkg.other.strava.activity@0.1.0:fixture";
    install(&pool, "other", other_node).await;
    let config = json!({"applicationId":"111","athleteId":"222"});
    // Left by a flow that still uses the removed built-in trigger.
    let legacy = save_plugin(&pool, "Legacy", NODE, config.clone()).await;
    sqlx::query(
        "UPDATE trigger_registrations SET kind = 'strava_activity', key = '111:222',
            config = '{\"kind\":\"strava_activity\",\"application_id\":111,\"athlete_id\":222,\"aspects\":[\"create\"]}'
         WHERE flow_id = $1",
    )
    .bind(legacy.id)
    .execute(&pool)
    .await
    .unwrap();
    let plugin = save_plugin(&pool, "Plugin", NODE, config.clone()).await;
    let creates = save_plugin(
        &pool,
        "Creates",
        NODE,
        json!({"applicationId":"111","athleteId":"222","aspects":"create"}),
    )
    .await;
    let other = save_plugin(&pool, "Other package", other_node, config).await;
    callback_ingress::link(&pool, route("111"), "222")
        .await
        .unwrap();
    let (a, replica_a) = replica(&pool, Some(444)).await;
    let (b, replica_b) = replica(&pool, Some(444)).await;
    let generic = b.replace("/strava/push/", "/callbacks/strava/");
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let send = |url: &str, body: &Value| {
        let request = client.post(url).json(body);
        async move { request.send().await.unwrap().status() }
    };
    let now = chrono::Utc::now().timestamp();
    let event = |aspect: &str, id: i64| {
        json!({"object_type":"activity","aspect_type":aspect,"object_id":id,"owner_id":222,
            "event_time":now,"subscription_id":444,"updates":{"title":"Ride"}})
    };
    assert_eq!(
        client
            .get(&generic)
            .query(&[
                ("hub.mode", "subscribe"),
                ("hub.verify_token", VERIFY),
                ("hub.challenge", "x")
            ])
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap(),
        json!({"hub.challenge":"x"})
    );
    for (url, body, expected) in [
        (
            generic.replace(CALLBACK, "wrong"),
            event("create", 1),
            StatusCode::NOT_FOUND,
        ),
        (
            generic.replace("strava", "other"),
            event("create", 1),
            StatusCode::NOT_FOUND,
        ),
        (
            generic.clone(),
            json!([1]),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            generic.clone(),
            json!({"pad":"x".repeat(17 * 1024)}),
            StatusCode::PAYLOAD_TOO_LARGE,
        ),
    ] {
        assert_eq!(send(&url, &body).await, expected);
    }
    let mut foreign = event("create", 1);
    foreign["subscription_id"] = json!(999);
    assert_eq!(send(&generic, &foreign).await, StatusCode::OK);
    let mut unlinked = event("create", 1);
    unlinked["owner_id"] = json!(333);
    assert_eq!(send(&generic, &unlinked).await, StatusCode::OK);
    assert!(inputs(&pool, plugin.id).await.is_empty());

    // Concurrent retries over both addresses start one run per flow.
    let create = event("create", 555);
    let (one, two) = tokio::join!(send(&a, &create), send(&generic, &create));
    assert_eq!((one, two), (StatusCode::OK, StatusCode::OK));
    assert_eq!(send(&a, &event("update", 555)).await, StatusCode::OK);
    let expected = |event: Value| json!({"verified":false,"applicationId":111,"event":event});
    assert_eq!(
        inputs(&pool, plugin.id).await,
        [expected(create.clone()), expected(event("update", 555))]
    );
    assert_eq!(inputs(&pool, creates.id).await, [expected(create)]);
    assert_eq!(outcome(&pool, creates.id).await.as_deref(), Some("ignored"));
    let saved = wormation_db::triggers::list(&pool, DEFAULT_TENANT_ID, plugin.id)
        .await
        .unwrap();
    assert_eq!(saved[0].kind, callback::REGISTRATION);
    assert!(inputs(&pool, other.id).await.is_empty());

    // Without the grant or with a disabled version, nothing runs.
    grant(&pool, installation, false).await;
    assert_eq!(send(&a, &event("create", 556)).await, StatusCode::OK);
    assert_eq!(outcome(&pool, plugin.id).await.as_deref(), Some("denied"));
    sqlx::query("UPDATE plugin_versions SET enabled = false WHERE installation = $1")
        .bind(installation)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(send(&a, &event("create", 557)).await, StatusCode::OK);
    assert_eq!(inputs(&pool, plugin.id).await.len(), 2);
    grant(&pool, installation, true).await;

    // The old registration starts nothing, stays listed and can be replaced.
    assert!(inputs(&pool, legacy.id).await.is_empty());
    let kind = async || {
        let saved = wormation_db::triggers::list(&pool, DEFAULT_TENANT_ID, legacy.id).await;
        saved.unwrap().remove(0).kind
    };
    assert_eq!(kind().await, "strava_activity");
    let node = legacy.definition.0.nodes[0].clone();
    let registration = wormation_triggers::Registration {
        kind: wormation_triggers::Kind::Callback(
            declaration().resolve(NODE, &node.config).unwrap(),
        ),
        node_id: node.id,
    };
    versions::set_active(&pool, &legacy, None, true, &[registration])
        .await
        .unwrap()
        .unwrap();
    assert_eq!(kind().await, callback::REGISTRATION);
    assert_eq!(send(&a, &event("create", 558)).await, StatusCode::OK);
    assert_eq!(inputs(&pool, legacy.id).await.len(), 1);
    replica_a.abort();
    replica_b.abort();
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn deauthorization_removes_the_link_without_an_active_flow(pool: PgPool) {
    install(&pool, "strava", NODE).await;
    let entries: Vec<Entry> = serde_json::from_value(json!([{
        "package":"strava","kind":"strava.activity","applicationId":111,"tenantId":DEFAULT_TENANT_ID,
        "subscriptionId":444,"callbackToken":CALLBACK,"verifyToken":VERIFY,
    }]))
    .unwrap();
    let mut apps = Apps::default();
    apps.extend(entries).unwrap();
    let app = apps.authenticate("strava", "111", CALLBACK).unwrap();
    let now = chrono::Utc::now().timestamp();
    let revoke = async |time: i64| {
        let event = json!({"object_type":"athlete","aspect_type":"update","object_id":222,
            "owner_id":222,"event_time":time,"subscription_id":444,"updates":{"authorized":"false"}});
        callback_ingress::deliver(&pool, app.route(), &app.value, "444", &event)
            .await
            .unwrap();
        let links: i64 = sqlx::query_scalar("SELECT count(*) FROM callback_accounts")
            .fetch_one(&pool)
            .await
            .unwrap();
        links
    };
    callback_ingress::link(&pool, app.route(), "222")
        .await
        .unwrap();
    assert_eq!(revoke(now - 3600).await, 1, "a newer link stays");
    assert_eq!(revoke(now + 5).await, 0);
}

#[test]
fn rejects_ambiguous_callback_configurations() {
    let entry = |package: &str, kind: &str, app: Value, token: &str| -> Entry {
        serde_json::from_value(json!({"package":package,"kind":kind,"applicationId":app,
            "tenantId":DEFAULT_TENANT_ID,"callbackToken":token.repeat(32),"verifyToken":VERIFY}))
        .unwrap()
    };
    let accepted = |entries: Vec<Entry>| Apps::default().extend(entries).is_ok();
    assert!(accepted(vec![
        entry("strava", "strava.activity", json!(1), "a"),
        entry("shop", "shop.order", json!("eu"), "b"),
    ]));
    for entries in [
        vec![
            entry("strava", "strava.activity", json!(1), "a"),
            entry("strava", "strava.activity", json!("1"), "b"),
        ],
        vec![
            entry("strava", "strava.activity", json!(1), "a"),
            entry("strava", "strava.activity", json!(2), "a"),
        ],
        vec![entry("strava", "strava.activity", json!("x"), "a")],
        vec![entry("a.b", "strava.activity", json!(1), "a")],
        vec![entry("shop", "shop.order", json!("a/b"), "a")],
        vec![entry("shop", "shop.order", json!(1), "ä")],
    ] {
        assert!(!accepted(entries));
    }
}

const LINKED: &str = "devlink.strava.strava.activity";

async fn link_build(pool: &PgPool, digest: u8, declaration: callback::Declaration) {
    use wormation_db::{plugins, plugins_dev as dev};
    let previous = dev::list(pool, DEFAULT_TENANT_ID).await.unwrap().pop();
    let policy = json!({"kinds":{"strava.activity":{
        "automatic_retry":false,"requires":[callback::REQUIREMENT]}}});
    let build = dev::Build {
        upload: plugins::Upload {
            package: "strava",
            version: "dev",
            kinds: &[LINKED.into()],
            digest: &[digest; 32],
            component: &[1],
            hosts: &[],
            credential: false,
            tenant_hosts: false,
            hosts_from_credentials: false,
            recipes: Default::default(),
            icon: "",
            icons: json!({}),
        },
        manifest: json!({"id":"strava","protocol":"0.3.0","hosts":[]}),
        root: "/plugins/strava",
        path: "/plugins/strava",
        component_path: "plugin.wasm",
        extra_hosts: &[],
        actor: None,
        policy: Some(&policy),
        lookups: serde_json::json!({}),
        callback_triggers: [(LINKED.to_owned(), declaration)].into(),
    };
    assert!(
        dev::publish(pool, DEFAULT_TENANT_ID, build, previous.as_ref())
            .await
            .unwrap()
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn linked_builds_receive_callbacks_with_their_current_rules(pool: PgPool) {
    use wormation_db::plugins_dev as dev;
    dev::configure(&pool, true).await.unwrap();
    link_build(&pool, 1, declaration()).await;
    // An installed version on the same callback stays independent.
    install(&pool, "strava", NODE).await;
    let config = json!({"applicationId":"111","athleteId":"222"});
    let linked = save_plugin(&pool, "Linked", LINKED, config.clone())
        .await
        .id;
    let installed = save_plugin(&pool, "Installed", NODE, config).await.id;
    callback_ingress::link(&pool, route("111"), "222")
        .await
        .unwrap();
    let send = async |aspect: &str, id: i64| {
        let event = json!({"object_type":"activity","aspect_type":aspect,"object_id":id,
            "owner_id":222,"event_time":9,"subscription_id":444});
        callback_ingress::deliver(&pool, route("111"), &json!(111), "444", &event)
            .await
            .unwrap();
        (
            inputs(&pool, linked).await.len(),
            inputs(&pool, installed).await.len(),
            outcome(&pool, linked).await.unwrap(),
        )
    };
    assert_eq!(send("update", 1).await, (1, 1, "enqueued".into()));
    assert_eq!(send("update", 1).await, (1, 1, "duplicate".into()));

    // A rebuild changes the filter without publishing the flow again.
    let mut stricter = declaration();
    stricter.require.push(callback::Condition {
        event: "/aspect_type".into(),
        any_of: vec![json!("create")],
        same: None,
    });
    link_build(&pool, 2, stricter).await;
    assert_eq!(send("update", 2).await, (1, 2, "ignored".into()));
    assert_eq!(send("create", 2).await, (2, 3, "enqueued".into()));
    let bound: Vec<Option<String>> = sqlx::query_scalar(
        "SELECT (SELECT value->>'digest' FROM jsonb_each(dev_builds)) FROM runs
         WHERE flow_id = $1 ORDER BY created_at",
    )
    .bind(linked)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(bound, [Some("01".repeat(32)), Some("02".repeat(32))]);

    // Settings that no longer fit block the flow without affecting others.
    let mut renamed = declaration();
    renamed.account.field = "accountId".into();
    link_build(&pool, 3, renamed).await;
    assert_eq!(send("create", 3).await, (2, 4, "denied".into()));
    link_build(&pool, 4, declaration()).await;
    dev::configure(&pool, false).await.unwrap();
    assert_eq!(send("create", 4).await, (2, 5, "denied".into()));
    dev::configure(&pool, true).await.unwrap();
    assert_eq!(send("create", 5).await, (3, 6, "enqueued".into()));
    assert!(
        dev::unlink(&pool, DEFAULT_TENANT_ID, "strava")
            .await
            .unwrap()
    );
    assert_eq!(send("create", 6).await, (3, 7, "denied".into()));
}
