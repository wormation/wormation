use super::*;
use wormation_db::assistant;

pub(super) async fn versioned_pool(pool: PgPool) -> PgPool {
    sqlx::query("SELECT activate_node_behavior_versions()")
        .execute(&pool)
        .await
        .unwrap();
    let options = pool.connect_options().as_ref().clone().options([
        ("wormation.behavior_epoch", "1"),
        ("wormation.shared_kv", "1"),
    ]);
    PgPool::connect_with(options).await.unwrap()
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn mapping_bundles_round_trip_and_execute(pool: PgPool) {
    use wormation_app::bundles;
    let pool = versioned_pool(pool).await;
    for file in [
        include_str!("../../../../../examples/node-smoke-tests/fixtures/49-map-fields-v2.json"),
        include_str!("../../../../../examples/node-smoke-tests/49-map-fields.json"),
        include_str!("../../../../../examples/node-smoke-tests/fixtures/49-mysql-to-postgres.json"),
    ] {
        let bundle = bundles::decode(file).unwrap();
        let mut registry = Registry::with_builtins(&BuiltinOptions::default());
        wormation_integrations::register(
            &mut registry,
            pool.clone(),
            Default::default(),
            &Default::default(),
        );
        if bundle.format == 3 {
            registry.enable_versioned_writes();
        }
        let copy = bundles::decode(&bundles::canonical_json(&bundle).unwrap()).unwrap();
        assert_eq!(copy.flows, bundle.flows);
        bundles::prepare_draft_import(copy.flows, None, &[], &registry).unwrap();
        let flow = bundle.flows.into_iter().next().unwrap();
        if flow.credentials.is_empty() {
            let run = start(&pool, flow.definition, json!({})).await;
            let id = run.id;
            assert_eq!(execute(&pool, run).await, Outcome::Succeeded);
            assert_eq!(
                queue::port_items(&pool, DEFAULT_TENANT_ID, id, "contact", MAIN)
                    .await
                    .unwrap(),
                if registry.versioned_writes() {
                    vec![
                        json!({"contact":{"email":"ada@example.org"},"tags":["red","blue"],"customerId":"007"}),
                    ]
                } else {
                    vec![json!({"customerId":"007","full_name":"Ada L.","email":"a@b.test"})]
                }
            );
        }
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn mapping_preserves_ancestry_after_bad_rows(pool: PgPool) {
    let pool = versioned_pool(pool).await;
    let mut mapper = node(
        "map",
        "core.mapFields",
        json!({"version":1,"rules":[{"from":["qty"],"type":"integer","to":["units"]}]}),
    );
    mapper.settings.on_error = OnError::ErrorOutput;
    let definition = FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", Value::Null),
            mapper,
            node(
                "check",
                "core.set",
                json!({"assignments":[{"name":"id","value":"{{ $('start').linked().id }}"}]}),
            ),
        ],
        edges: vec![Edge::new("start", "map"), Edge::new("map", "check")],
    };
    for batch in 0..3 {
        let mut definition = definition.clone();
        if batch == 1 {
            definition.nodes[1].behavior_version = Some(1);
        }
        if batch == 2 {
            definition.nodes[1].behavior_version = Some(2);
            definition.nodes[1].config = json!({"version":2,"rules":[{"from":["qty"],"to":["units"],"transforms":["{{ trim($value) }}","{{ parseJson($value) }}"],"type":"integer"}]});
        }
        let run = start(
            &pool,
            definition.clone(),
            json!([{"id":"skip","qty":"bad"},{"id":batch,"qty":"2"}]),
        )
        .await;
        let id = run.id;
        assert_eq!(execute(&pool, run).await, Outcome::Succeeded);
        assert_eq!(
            queue::port_items(&pool, DEFAULT_TENANT_ID, id, "check", MAIN)
                .await
                .unwrap(),
            vec![json!({"units":2,"id":batch})]
        );
        assert_eq!(
            queue::port_items(&pool, DEFAULT_TENANT_ID, id, "map", "error")
                .await
                .unwrap()
                .len(),
            1
        );
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn mapping_suggestions_send_only_reviewed_schema(pool: PgPool) {
    use axum::{Json, Router, routing::post};
    use wormation_app::mapping::suggest;
    let tenant = DEFAULT_TENANT_ID;
    let user:Uuid=sqlx::query_scalar("INSERT INTO users (tenant_id,email,password_hash) VALUES ($1,'mapper@example.test','test') RETURNING id").bind(tenant).fetch_one(&pool).await.unwrap();
    let credential:Uuid=sqlx::query_scalar("INSERT INTO credentials (id, tenant_id, name, type, sealed_fields, key_id, public_meta) VALUES (gen_random_uuid(), $1, 'AI provider', 'openAiApi', '{}', 'test','{}') RETURNING id").bind(tenant).fetch_one(&pool).await.unwrap();
    let flow = save_subflow_test(
        &pool,
        &FlowDefinition {
            nodes: vec![node(
                "start",
                "trigger.start",
                json!({"private":"never-send"}),
            )],
            edges: vec![],
        },
    )
    .await;
    let fields = json!({"sources":[{"path":["surname"],"type":"string"}],"targets":[{"path":["familyName"],"type":"text"}]});
    let mut settings = assistant::Settings {
        credential_id: Some(credential),
        model: "mock".into(),
        include_run_data: true,
        enabled: true,
    };
    assistant::save_settings(&pool, tenant, &settings)
        .await
        .unwrap();
    assert!(
        suggest(&pool, Uuid::new_v4(), user, flow, fields.clone())
            .await
            .is_err()
    );
    let approved = fields.clone();
    let provider=Router::new().route("/v1/chat/completions",post(move |Json(body):Json<Value>| {
        let approved=approved.clone();
        async move {
            assert!(!body.to_string().contains("never-send"));
            let prompt:Value=serde_json::from_str(body["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap()).unwrap();
            assert_eq!(prompt["fields"],approved);
            assert_eq!(prompt.as_object().unwrap().len(),2);
            let answer=json!([{"source":0,"target":0,"transform":"copy","reason":"Same meaning"}]);
            Json(json!({"choices":[{"message":{"content":json!({"answer":answer.to_string()}).to_string()}}],"usage":{"prompt_tokens":4,"completion_tokens":2}}))
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let resolver = TestAiCredential(format!("http://{}/v1", listener.local_addr().unwrap()));
    let server = tokio::spawn(async move { axum::serve(listener, provider).await.unwrap() });
    let worker = async {
        let job = loop {
            if let Some(job) = assistant::claim(&pool).await.unwrap() {
                break job;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        };
        assert!(!job.allow_patch);
        let client = wormation_ai::Client::from_credential(
            reqwest::Client::new(),
            &resolver.resolve(credential).await.unwrap(),
        )
        .unwrap();
        let result = wormation_assistant::request(&client, &job.model, job.prompt.clone())
            .await
            .unwrap();
        assistant::complete(&pool, &job, &json!(result), &result.usage)
            .await
            .unwrap();
    };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(8), async {
        tokio::join!(suggest(&pool, tenant, user, flow, fields.clone()), worker)
    })
    .await
    .unwrap();
    assert_eq!(result.unwrap()[0]["transform"], "copy");
    server.abort();
    settings.enabled = false;
    assistant::save_settings(&pool, tenant, &settings)
        .await
        .unwrap();
    assert!(suggest(&pool, tenant, user, flow, fields).await.is_err());
    let rows = wormation_nodes::preview_mapping(
        &json!({"version":1,"rules":[{"from":["surname"],"to":["familyName"]}]}),
        &[json!({"surname":"L."})],
    )
    .unwrap();
    assert_eq!(rows[0]["value"]["familyName"], "L.");
}
