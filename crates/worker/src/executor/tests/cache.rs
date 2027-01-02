use super::{Outcome, execute, node};
use crate::executor::cache::FIXTURE;
use serde_json::{Value, json};
use sqlx::PgPool;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use wormation_db::{
    DEFAULT_TENANT_ID as TENANT, RunStatus, Uuid, flows, node_cache,
    queue::{self, RunMode, Start},
    workers,
};
use wormation_engine::{Edge, FlowDefinition};
use wormation_nodes::{BuiltinOptions, LookupResult, Registry};

mod benchmark;

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn cache_ai_step_obeys_credential_rotation_and_budget(pool: PgPool) {
    use axum::{Json, Router, routing::post};
    use wormation_app::ai_usage::{self, Limit};

    let legacy = super::mapping::versioned_pool(pool).await;
    let pool = wormation_db::pool_options(5)
        .connect_with(legacy.connect_options().as_ref().clone())
        .await
        .unwrap();
    let credential = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO credentials (id,tenant_id,name,type,sealed_fields,key_id,public_meta)
        VALUES ($1,$2,'Extractor','openAiApi','{}','initial','{}')",
    )
    .bind(credential)
    .bind(TENANT)
    .execute(&pool)
    .await
    .unwrap();
    let mut definition = chain();
    definition.nodes.truncate(3);
    definition.edges.truncate(2);
    definition.nodes[2] = node(
        "lookup",
        "ai.extract",
        json!({
            "model":"local-alias","credential":credential,"prompt":"Extract the number",
            "outputSchema":{"type":"object","properties":{"number":{"type":"integer"}},"required":["number"]}
        }),
    );
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    definition.validate(&registry).unwrap();
    let flow = flows::save(
        &pool,
        TENANT,
        flows::Save {
            id: None,
            name: "Cached AI",
            definition: &definition,
            enabled: true,
            settings: None,
            credentials: &registry.credential_references(&definition).unwrap(),
            registrations: &[],
        },
    )
    .await
    .unwrap()
    .unwrap()
    .id;
    let calls = Arc::new(AtomicUsize::new(0));
    let api = Router::new().route(
        "/v1/chat/completions",
        post({
            let calls = calls.clone();
            move || async move {
                let content = json!({"number":calls.fetch_add(1,Ordering::Relaxed)+1}).to_string();
                Json(json!({"choices":[{"message":{"content":content}}],
                "usage":{"prompt_tokens":4,"completion_tokens":2}}))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let resolver = super::TestAiCredential(format!("http://{}/v1", listener.local_addr().unwrap()));
    let server = tokio::spawn(async move { axum::serve(listener, api).await.unwrap() });
    for pass in 0..4 {
        if pass == 2 {
            sqlx::query("UPDATE credentials SET key_id='rotated' WHERE tenant_id=$1 AND id=$2")
                .bind(TENANT)
                .bind(credential)
                .execute(&pool)
                .await
                .unwrap();
        } else if pass == 3 {
            ai_usage::set(&pool, TENANT, Limit::UsdMicros(Some(1)))
                .await
                .unwrap();
        }
        let id = queue::enqueue(
            &pool,
            TENANT,
            flow,
            Start::new("test", RunMode::Trigger),
            &json!([{}]),
            None,
        )
        .await
        .unwrap()
        .unwrap();
        let job = queue::claim_next(&pool, "ai").await.unwrap().unwrap();
        let claim = job.claim();
        let outcome = super::super::run(&pool, &registry, super::LIMITS, job, &resolver)
            .await
            .unwrap();
        if pass == 3 {
            assert!(matches!(outcome, Outcome::Failed(_)), "{outcome:?}");
            break;
        }
        assert_eq!(outcome, Outcome::Succeeded);
        let states = queue::node_states(&pool, TENANT, id).await.unwrap();
        let summary = states
            .iter()
            .find_map(|s| s.cache_summary.as_ref())
            .unwrap();
        assert_eq!(summary.hits, u32::from(pass == 1), "{summary:?}");
        assert_eq!(calls.load(Ordering::Relaxed), if pass == 2 { 2 } else { 1 });
        queue::finish(&pool, claim, RunStatus::Succeeded, None)
            .await
            .unwrap();
    }
    server.abort();
    assert_eq!(calls.load(Ordering::Relaxed), 2);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres and WORMATION_RUST_TEMPLATE"]
async fn cache_installed_plugin_and_transform(pool: PgPool) {
    use wormation_db::plugins;
    use wormation_plugin_host::{installer::Package, tenant::Catalog};
    let Some(dir) = std::env::var_os("WORMATION_RUST_TEMPLATE") else {
        return;
    };
    let dir = std::path::Path::new(&dir);
    let legacy = super::mapping::versioned_pool(pool).await;
    let pool = wormation_db::pool_options(5)
        .connect_with(legacy.connect_options().as_ref().clone())
        .await
        .unwrap();
    let catalog = Catalog::default();
    let package = Package::prepare(
        &catalog,
        serde_json::from_value(json!({
            "id":"pilot","version":"1.0.0","kinds":["example.hello-rust"],
            "icons":{"hello":std::fs::read_to_string(dir.join("assets/hello.svg")).unwrap()}
        }))
        .unwrap(),
        std::fs::read(dir.join("plugin.wasm")).unwrap(),
    )
    .await
    .unwrap();
    package.check_protocol(&pool).await.unwrap();
    let plugins::UploadResult::Installed(version) =
        plugins::upload(&pool, TENANT, package.upload())
            .await
            .unwrap()
    else {
        panic!()
    };
    let enable = |enabled| {
        plugins::activate(
            &pool,
            TENANT,
            plugins::Activation {
                package: "pilot",
                version: "1.0.0",
                enabled,
                hosts: &[],
                credential: false,
                approved_types: &[],
            },
        )
    };
    enable(true).await.unwrap().unwrap();
    let mut definition = chain();
    definition.nodes[2] = node("lookup", &version.kinds[0], json!({}));
    definition.nodes[3] = node(
        "format",
        "core.set",
        json!({"assignments":[{"name":"greeting","value":"{{ $json.message }}"}]}),
    );
    definition.nodes.pop();
    definition.edges.pop();
    let flow = flows::save(
        &pool,
        TENANT,
        flows::Save {
            id: None,
            name: "Cached plugin",
            definition: &definition,
            enabled: true,
            settings: None,
            credentials: &[],
            registrations: &[],
        },
    )
    .await
    .unwrap()
    .unwrap()
    .id;
    let base = Registry::with_builtins(&BuiltinOptions::default());
    for pass in 0..3 {
        let id = queue::enqueue(
            &pool,
            TENANT,
            flow,
            Start::new("test", RunMode::Trigger),
            &json!([{"name":"Ada"}]),
            None,
        )
        .await
        .unwrap()
        .unwrap();
        let job = queue::claim_next(&pool, "plugin").await.unwrap().unwrap();
        let claim = job.claim();
        let registry = catalog
            .for_claim(claim)
            .registry(&pool, TENANT, &base, None)
            .await
            .unwrap();
        if pass == 2 {
            enable(false).await.unwrap().unwrap();
        }
        let result = super::run_once(&pool, &registry, super::LIMITS, job).await;
        if pass == 2 {
            assert!(matches!(result, Outcome::Failed(_)), "{result:?}");
            break;
        }
        assert_eq!(result, Outcome::Succeeded);
        let states = queue::node_states(&pool, TENANT, id).await.unwrap();
        let summary = states
            .iter()
            .find_map(|s| s.cache_summary.as_ref())
            .unwrap();
        assert_eq!(summary.hits, pass, "{summary:?}");
        assert_eq!(states.iter().any(|s| s.node_id == "lookup"), pass == 0);
        let rows = queue::port_items(&pool, TENANT, id, "catalog", "main")
            .await
            .unwrap();
        assert_eq!(rows[0]["greeting"], "Hello Ada");
        queue::finish(&pool, claim, RunStatus::Succeeded, None)
            .await
            .unwrap();
    }
}

fn chain() -> FlowDefinition {
    let mut definition = graph();
    definition.nodes[1].config = json!({"mode":"preserve","ttlSeconds":3600});
    definition.nodes[2] = node(
        "lookup",
        "core.set",
        json!({"assignments":[{"name":"price","value":"{{ $json.qty * 3 }}"}]}),
    );
    definition.nodes.push(node(
        "format",
        "core.set",
        json!({"assignments":[{"name":"total","value":"{{ $json.price + 1 }}"}]}),
    ));
    definition.nodes.push(node(
        "verify",
        "core.set",
        json!({"assignments":[{"name":"original","value":"{{ $('start').linked().qty }}"}]}),
    ));
    definition.edges.extend([
        Edge::new("lookup", "format"),
        Edge::new("catalog", "verify"),
    ]);
    definition
}

#[test]
fn cache_accepts_older_drafts_regardless_of_checkbox_value() {
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let mut definition = chain();
    for flag in [false, true] {
        definition.nodes[1].config["confirmSkip"] = json!(flag);
        definition.validate(&registry).unwrap();
    }
}

#[test]
fn cache_chain_requires_private_steps() {
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let mut definition = chain();
    assert_eq!(definition.validate(&registry).unwrap().len(), 3);
    assert!(definition.is_cache_body("format"));
    let scope = definition.execution_scope(Some("start"), "verify", true, false);
    assert!(scope.contains("format") && scope.contains("lookup"));
    assert!(
        !definition
            .execution_scope(Some("start"), "catalog", true, false)
            .contains("lookup")
    );
    assert!(definition.validate_through(&registry, "format").is_err());
    assert!(
        wormation_app::mcp_workflows::result_ports(&registry, &definition, &definition.nodes[3])
            .is_empty()
    );
    definition.nodes[3].config["assignments"][0]["value"] = json!("{{ $('lookup').price }}");
    assert!(definition.validate(&registry).is_ok());
    definition.nodes[3].config["assignments"][0]["value"] = json!("{{ $('start').qty }}");
    assert!(definition.validate(&registry).is_err());
    let mut branched = chain();
    branched.edges.push(Edge::new("lookup", "verify"));
    assert!(branched.validate(&registry).is_err());
    let mut control = chain();
    control.nodes[2] = node("lookup", "core.wait", json!({}));
    assert!(control.validate(&registry).is_err());
    let mut single = chain();
    single.edges.retain(|e| e.to != "format");
    single.nodes.remove(3);
    assert_eq!(single.validate(&registry).unwrap().len(), 3);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn cache_chain_preserves_output_and_skips_steps_only_for_matching_batches(pool: PgPool) {
    let legacy = super::mapping::versioned_pool(pool).await;
    let pool = wormation_db::pool_options(5)
        .connect_with(legacy.connect_options().as_ref().clone())
        .await
        .unwrap();
    let definition = chain();
    let flow = flows::save(
        &pool,
        TENANT,
        flows::Save {
            id: None,
            name: "Cached calculations",
            definition: &definition,
            enabled: true,
            settings: None,
            credentials: &[],
            registrations: &[],
        },
    )
    .await
    .unwrap()
    .unwrap()
    .id;
    let worker = register_worker(&pool, "chain").await;
    for (mode, qty, hit) in [
        (RunMode::Trigger, 2, false),
        (RunMode::Trigger, 2, true),
        (RunMode::Manual, 2, false),
        (RunMode::Manual, 2, true),
        (RunMode::Trigger, 3, false),
        (RunMode::Trigger, 2, true),
        (RunMode::Trigger, 2, false),
    ] {
        let batch = json!([{"qty":qty},{"qty":7}]);
        let id = queue::enqueue(&pool, TENANT, flow, cache_start(mode), &batch, None)
            .await
            .unwrap()
            .unwrap();
        let job = queue::claim_next(&pool, worker).await.unwrap().unwrap();
        let claim = job.claim();
        assert_eq!(execute(&pool, job).await, Outcome::Succeeded);
        let states = queue::node_states(&pool, TENANT, id).await.unwrap();
        let summary = states
            .iter()
            .find_map(|s| s.cache_summary.as_ref())
            .unwrap();
        assert_eq!(summary.hits, u32::from(hit), "{summary:?}");
        for step in ["lookup", "format"] {
            assert_eq!(states.iter().any(|s| s.node_id == step), !hit);
        }
        let rows = queue::port_items(&pool, TENANT, id, "catalog", "main")
            .await
            .unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["total"], qty * 3 + 1);
        assert_eq!(rows[1]["total"], 22);
        let linked = queue::port_items(&pool, TENANT, id, "verify", "main")
            .await
            .unwrap();
        assert_eq!(linked[0]["original"], qty);
        assert_eq!(linked[1]["original"], 7);
        queue::finish(&pool, claim, RunStatus::Succeeded, None)
            .await
            .unwrap();
        if hit
            && sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM node_cache_entries WHERE tenant_id=$1",
            )
            .bind(TENANT)
            .fetch_one(&pool)
            .await
            .unwrap()
                == 3
        {
            sqlx::query("INSERT INTO credentials (id,tenant_id,name,type,sealed_fields,key_id,public_meta) VALUES (gen_random_uuid(),$1,'Access change','http','{}','test','{}')").bind(TENANT).execute(&pool).await.unwrap();
        }
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn cache_chain_resumes_committed_steps_and_never_fills_after_failure_or_clear(pool: PgPool) {
    let legacy = super::mapping::versioned_pool(pool).await;
    let pool = wormation_db::pool_options(5)
        .connect_with(legacy.connect_options().as_ref().clone())
        .await
        .unwrap();
    let mut definition = chain();
    definition.nodes.pop();
    definition.edges.pop();
    let flow = flows::save(
        &pool,
        TENANT,
        flows::Save {
            id: None,
            name: "Recovery",
            definition: &definition,
            enabled: true,
            settings: None,
            credentials: &[],
            registrations: &[],
        },
    )
    .await
    .unwrap()
    .unwrap()
    .id;
    let enqueue = async |input: Value| {
        queue::enqueue(
            &pool,
            TENANT,
            flow,
            Start::new("test", RunMode::Trigger),
            &input,
            None,
        )
        .await
        .unwrap()
        .unwrap();
        queue::claim_next(&pool, "initial").await.unwrap().unwrap()
    };
    let failed = enqueue(json!([{"qty":"invalid"}])).await;
    let claim = failed.claim();
    assert!(matches!(execute(&pool, failed).await, Outcome::Failed(_)));
    queue::finish(&pool, claim, RunStatus::Failed, None)
        .await
        .unwrap();
    let job = enqueue(json!([{"qty":2}])).await;
    let claim = job.claim();
    for (id, items) in [
        ("start", r#"[{"qty":2}]"#),
        ("catalog", ""),
        ("lookup", r#"[{"price":99}]"#),
    ] {
        queue::node_started(&pool, claim, id).await.unwrap();
        if !items.is_empty() {
            queue::node_succeeded(
                &pool,
                claim,
                id,
                queue::NodeCompletion {
                    outputs: &[queue::PortOutput {
                        port: "main",
                        items_json: items,
                        item_count: 1,
                        lineage_json: None,
                    }],
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        }
    }
    assert_eq!(
        node_cache::clear(&pool, TENANT, flow, "catalog", 1, None)
            .await
            .unwrap(),
        Some(0)
    );
    sqlx::query(
        "UPDATE runs SET heartbeat_at=now()-interval '2 minutes' WHERE tenant_id=$1 AND id=$2",
    )
    .bind(TENANT)
    .bind(job.id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(queue::requeue_stale(&pool, 60, 3).await.unwrap(), 1);
    let resumed = queue::claim_next(&pool, "replacement")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(execute(&pool, resumed).await, Outcome::Succeeded);
    let output = queue::port_items(&pool, TENANT, job.id, "catalog", "main")
        .await
        .unwrap();
    assert_eq!(output[0]["total"], 100);
    assert_eq!(
        node_cache::clear(&pool, TENANT, flow, "catalog", 1, None)
            .await
            .unwrap(),
        Some(0)
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn cache_chain_passes_through_uncacheable_outputs(pool: PgPool) {
    let legacy = super::mapping::versioned_pool(pool).await;
    let pool = wormation_db::pool_options(5)
        .connect_with(legacy.connect_options().as_ref().clone())
        .await
        .unwrap();
    for (reason, input) in [
        ("too_large", json!({"payload": "x".repeat(17_000)})),
        ("binary_reference", json!({"binary":{"id":"fixture"}})),
        ("run_identity", json!({})),
        ("step_errors", json!({"qty":"invalid"})),
    ] {
        let mut definition = chain();
        definition.nodes.truncate(3);
        definition.edges.truncate(2);
        match reason {
            "step_errors" => {
                definition.nodes[2].settings.on_error = wormation_engine::OnError::Continue
            }
            "run_identity" => {
                definition.nodes[2].config["assignments"][0]["value"] = json!("{{ $run.id }}")
            }
            _ => definition.nodes[2] = node("lookup", "core.noop", json!({})),
        }
        let flow = flows::save(
            &pool,
            TENANT,
            flows::Save {
                id: None,
                name: reason,
                definition: &definition,
                enabled: true,
                settings: None,
                credentials: &[],
                registrations: &[],
            },
        )
        .await
        .unwrap()
        .unwrap()
        .id;
        for _ in 0..2 {
            let id = queue::enqueue(
                &pool,
                TENANT,
                flow,
                Start::new("test", RunMode::Trigger),
                &json!([input]),
                None,
            )
            .await
            .unwrap()
            .unwrap();
            let job = queue::claim_next(&pool, "bypass").await.unwrap().unwrap();
            let claim = job.claim();
            assert_eq!(execute(&pool, job).await, Outcome::Succeeded, "{reason}");
            let states = queue::node_states(&pool, TENANT, id).await.unwrap();
            let summary = states
                .iter()
                .find_map(|s| s.cache_summary.as_ref())
                .unwrap();
            assert_eq!((summary.hits, summary.bypasses), (0, 1));
            assert!(summary.reasons.contains(reason), "{summary:?}");
            let output = queue::port_items(&pool, TENANT, id, "catalog", "main")
                .await
                .unwrap();
            let step = queue::port_items(&pool, TENANT, id, "lookup", "main")
                .await
                .unwrap();
            assert_eq!(output, step);
            if reason == "run_identity" {
                assert_eq!(output[0]["price"], id.to_string());
            }
            queue::finish(&pool, claim, RunStatus::Succeeded, None)
                .await
                .unwrap();
        }
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn cache_chain_preserves_filtered_and_empty_batches(pool: PgPool) {
    let legacy = super::mapping::versioned_pool(pool).await;
    let pool = wormation_db::pool_options(5)
        .connect_with(legacy.connect_options().as_ref().clone())
        .await
        .unwrap();
    let file = include_str!("../../../../../examples/node-smoke-tests/81-cache-chain.json");
    let decoded = wormation_app::bundles::decode(file).unwrap();
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    registry.enable_versioned_writes();
    wormation_app::bundles::prepare_draft_import(decoded.flows, None, &[], &registry).unwrap();
    let bundle: Value = serde_json::from_str(file).unwrap();
    let definition: FlowDefinition =
        serde_json::from_value(bundle["flows"][0]["definition"].clone()).unwrap();
    definition.validate(&registry).unwrap();
    let flow = flows::save(
        &pool,
        TENANT,
        flows::Save {
            id: None,
            name: "Cached filter",
            definition: &definition,
            enabled: true,
            settings: None,
            credentials: &[],
            registrations: &[],
        },
    )
    .await
    .unwrap()
    .unwrap()
    .id;
    for (sku, count) in [("Pencil", 1), ("Pen", 0)] {
        let batch = json!([{"sku":"Pen","qty":1},{"sku":sku,"qty":3}]);
        for hits in 0..=1 {
            let id = queue::enqueue(
                &pool,
                TENANT,
                flow,
                Start::new("test", RunMode::Trigger),
                &batch,
                None,
            )
            .await
            .unwrap()
            .unwrap();
            let job = queue::claim_next(&pool, "filter").await.unwrap().unwrap();
            let claim = job.claim();
            assert_eq!(execute(&pool, job).await, Outcome::Succeeded);
            let states = queue::node_states(&pool, TENANT, id).await.unwrap();
            let frame = states.iter().find(|s| s.node_id == "calculate").unwrap();
            assert_eq!(frame.cache_summary.as_ref().unwrap().hits, hits);
            assert_eq!(frame.count("main"), count);
            assert_eq!(states.iter().any(|s| s.node_id == "filter"), hits == 0);
            if count > 0 {
                let rows = queue::port_items(&pool, TENANT, id, "orders", "main")
                    .await
                    .unwrap();
                assert_eq!(rows, vec![json!({"sku":"Pencil","qty":3,"total":9})]);
            }
            queue::finish(&pool, claim, RunStatus::Succeeded, None)
                .await
                .unwrap();
        }
    }
}

fn graph() -> FlowDefinition {
    let mut wrapper = node(
        "catalog",
        "core.cache",
        json!({"inputs":["sku"],"ttlSeconds":3600,"resultField":"product"}),
    );
    wrapper.behavior_version = Some(1);
    let mut get = node(
        "lookup",
        "core.http",
        json!({"url":"https://catalog.example.org/product","responseFormat":"json",
        "query":[{"name":"sku","value":"{{ $json.sku }}"}]}),
    );
    get.behavior_version = Some(2);
    FlowDefinition {
        nodes: vec![node("start", "trigger.start", Value::Null), wrapper, get],
        edges: vec![
            Edge::new("start", "catalog"),
            Edge::new("catalog", "lookup").ports("body", "main"),
        ],
    }
}

#[test]
fn cache_owns_only_one_anonymous_read() {
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let offered = || {
        registry
            .versioned_descriptors()
            .iter()
            .any(|(node, version, default)| {
                node.kind == "core.cache" && *version == Some(1) && *default
            })
    };
    assert!(!offered());
    registry.enable_versioned_writes();
    assert!(offered());
    let flow = graph();
    assert_eq!(flow.validate(&registry).unwrap().len(), 2);
    assert!(flow.validate_through(&registry, "lookup").is_err());
    let results = |node| wormation_app::mcp_workflows::result_ports(&registry, &flow, node);
    assert_eq!(results(&flow.nodes[1]), ["main"]);
    assert!(results(&flow.nodes[2]).is_empty());
    for (field, bad) in [
        ("method", json!("POST")),
        ("authMode", json!("credential")),
        ("url", json!("https://{{ $json.host }}/")),
        ("url", json!("https://127.0.0.1/")),
        ("url", json!("https://localhost/")),
        ("paginate", json!(true)),
        ("headers", json!([{"name":"cookie","value":"private"}])),
        ("query", json!([{"name":"x","value":"{{ kv('secret') }}"}])),
    ] {
        let mut changed = flow.clone();
        changed.nodes[2].config[field] = bad;
        assert!(changed.validate(&registry).is_err(), "{field}");
    }
    let mut empty = graph();
    empty.nodes.pop();
    empty.edges.pop();
    assert!(empty.validate_draft(&registry).is_ok());
    assert!(empty.validate(&registry).is_err());
    for edit in [
        "shared",
        "outgoing",
        "nested",
        "pinned",
        "reference",
        "plugin",
        "legacy",
        "unknown",
    ] {
        let mut bad = graph();
        match edit {
            "shared" => bad.edges.push(Edge::new("start", "lookup")),
            "outgoing" => {
                bad.nodes.push(node("other", "core.noop", json!({})));
                bad.edges.push(Edge::new("lookup", "other"));
            }
            "nested" => {
                bad.nodes[0].kind = "core.loop".into();
                bad.edges[0].from_port = "body".into();
            }
            "pinned" => {
                bad.nodes[1].pin_data.insert("main".into(), vec![json!({})]);
            }
            "reference" => {
                bad.nodes.push(node(
                    "other",
                    "core.set",
                    json!({"value":"{{ $('lookup').price }}"}),
                ));
                bad.edges.push(Edge::new("catalog", "other"));
            }
            "plugin" => bad.nodes[2].kind = "plugin.catalog".into(),
            "legacy" => bad.nodes[2].behavior_version = Some(1),
            _ => bad.nodes[2].config["pathSegments"] = json!(["hidden"]),
        }
        assert!(bad.validate(&registry).is_err(), "{edit}");
    }
}

#[test]
fn cache_projection_and_smoke_bundle() {
    use wormation_engine::cache::Config;
    let config = graph().nodes[1].config.clone();
    let parsed = Config::parse(&config).unwrap();
    for bad in [Value::Null, json!({}), json!([]), json!("a".repeat(4096))] {
        assert!(parsed.project(&json!({"sku":bad}), 1).is_err());
    }
    for ttl in [json!(0), json!(86401), json!("60"), json!(3.5)] {
        let mut value = config.clone();
        value["ttlSeconds"] = ttl;
        assert!(Config::parse(&value).is_err());
    }
    for field in ["__proto__", "constructor", "prototype", "1a", "path.nested"] {
        let mut value = config.clone();
        value["resultField"] = json!(field);
        assert!(Config::parse(&value).is_err());
    }
    let file = include_str!("../../../../../examples/node-smoke-tests/80-cache.json");
    let decoded = wormation_app::bundles::decode(file).unwrap();
    let canonical = wormation_app::bundles::canonical_json(&decoded).unwrap();
    let restored = wormation_app::bundles::decode(&canonical).unwrap();
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    registry.enable_versioned_writes();
    wormation_app::bundles::prepare_draft_import(restored.flows, None, &[], &registry).unwrap();
    let bundle: Value = serde_json::from_str(file).unwrap();
    let flow: FlowDefinition =
        serde_json::from_value(bundle["flows"][0]["definition"].clone()).unwrap();
    assert_eq!(
        flow.validate(&Registry::with_builtins(&BuiltinOptions::default()))
            .unwrap()
            .len(),
        3
    );
}

async fn register_worker(pool: &PgPool, label: &str) -> Uuid {
    let instance_id = Uuid::new_v4();
    workers::report(
        pool,
        workers::Report {
            instance_id,
            worker_id: label,
            version: "test",
            build_commit: None,
            credential_key_id: "",
            backends: None,
            claims: Some(0),
        },
    )
    .await
    .unwrap();
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    workers::report_capabilities(pool, instance_id, &registry.capabilities())
        .await
        .unwrap();
    instance_id
}

fn cache_start(mode: RunMode) -> Start<'static> {
    let mut start = Start::new("test", mode);
    if mode == RunMode::Manual {
        start.trigger = "manual";
        start.table_authority.actor = Some(Uuid::from_u128(42));
        start.trace_detail = true;
    }
    start
}

async fn run(
    pool: &PgPool,
    flow: Uuid,
    mode: RunMode,
    worker: impl Into<queue::Claimant>,
    input: &Value,
) -> node_cache::Summary {
    let id = queue::enqueue(pool, TENANT, flow, cache_start(mode), input, None)
        .await
        .unwrap()
        .unwrap();
    let job = queue::claim_next(pool, worker).await.unwrap().unwrap();
    assert_eq!(job.id, id);
    let claim = job.claim();
    assert_eq!(execute(pool, job).await, Outcome::Succeeded);
    let rows = queue::port_items(pool, TENANT, id, "catalog", "main")
        .await
        .unwrap();
    let mut expected = input.clone();
    for item in expected.as_array_mut().unwrap() {
        item["product"] = json!({"id":item["sku"].as_str().map(String::from).unwrap_or_else(|| item["sku"].to_string())});
    }
    assert_eq!(Value::Array(rows), expected);
    let states = queue::node_states(pool, TENANT, id).await.unwrap();
    assert!(states.iter().all(|n| n.node_id != "lookup"));
    if states.iter().any(|n| n.node_id == "verify") {
        let linked = queue::port_items(pool, TENANT, id, "verify", "main")
            .await
            .unwrap();
        assert_eq!(linked.len(), input.as_array().unwrap().len());
        for (index, row) in linked.iter().enumerate() {
            assert_eq!(row["original"], input[index]["qty"]);
        }
    }
    let summary = states
        .into_iter()
        .find(|n| n.node_id == "catalog")
        .unwrap()
        .cache_summary
        .unwrap()
        .0;
    queue::finish(pool, claim, RunStatus::Succeeded, None)
        .await
        .unwrap();
    summary
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn cache_lookup(pool: PgPool) {
    let legacy = super::mapping::versioned_pool(pool).await;
    let pool = wormation_db::pool_options(5)
        .connect_with(legacy.connect_options().as_ref().clone())
        .await
        .unwrap();
    let mut definition = graph();
    definition.nodes.push(node(
        "verify",
        "core.set",
        json!({"assignments":[{"name":"original","value":"{{ $('start').linked().qty }}"}]}),
    ));
    definition.edges.push(Edge::new("catalog", "verify"));
    let saved = flows::save(
        &pool,
        TENANT,
        flows::Save {
            id: None,
            name: "Cache",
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
    let flow = saved.id;
    let version = saved.published_version.unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let fixture = Arc::new(move |request: &reqwest::Request| {
        counter.fetch_add(1, Ordering::Relaxed);
        let sku = request.url().query_pairs().next().unwrap().1;
        Ok(LookupResult {
            body: json!({"id":sku}),
            freshness: if sku == "private" {
                Err("origin_policy")
            } else {
                Ok(chrono::Utc::now() + chrono::Duration::minutes(10))
            },
        })
    });
    let first = register_worker(&pool, "first").await;
    let second = register_worker(&pool, "second").await;
    let exercise = async {
        let batch = json!([{"sku":"A","qty":2},{"sku":"B","qty":3},{"sku":"A","qty":7}]);
        let stats = run(&pool, flow, RunMode::Trigger, first, &batch).await;
        assert_eq!(
            (stats.misses, stats.reused, stats.skipped_writes),
            (2, 1, 0)
        );
        assert_eq!(
            run(&pool, flow, RunMode::Trigger, second, &batch)
                .await
                .hits,
            3
        );
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        let manual = run(&pool, flow, RunMode::Manual, second, &batch).await;
        assert_eq!((manual.misses, manual.reused), (2, 1));
        assert_eq!(
            run(&pool, flow, RunMode::Manual, first, &batch).await.hits,
            3
        );
        assert_eq!(calls.load(Ordering::Relaxed), 4);
        sqlx::query(
            "UPDATE node_cache_entries SET expires_at=now()
            WHERE tenant_id=$1 AND result->>'id'='A'",
        )
        .bind(TENANT)
        .execute(&pool)
        .await
        .unwrap();
        let mixed = run(&pool, flow, RunMode::Trigger, first, &batch).await;
        assert_eq!((mixed.hits, mixed.misses, mixed.reused), (1, 1, 1));
        let manual = run(&pool, flow, RunMode::Manual, second, &batch).await;
        assert_eq!((manual.hits, manual.misses, manual.reused), (1, 1, 1));
        assert_eq!(calls.load(Ordering::Relaxed), 6);
        assert_eq!(
            node_cache::clear(&pool, TENANT, flow, "catalog", version + 1, None)
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            node_cache::clear(&pool, TENANT, flow, "catalog", version, None)
                .await
                .unwrap(),
            Some(4)
        );
        assert_eq!(
            run(&pool, flow, RunMode::Trigger, second, &batch)
                .await
                .misses,
            2
        );
        let private = json!([{"sku":"private","qty":1},{"sku":"private","qty":2}]);
        let skipped = run(&pool, flow, RunMode::Trigger, first, &private).await;
        assert_eq!(skipped.bypasses, 2);
        assert!(skipped.reasons.contains("origin_policy"));
        assert_eq!(calls.load(Ordering::Relaxed), 10);
    };
    FIXTURE.scope(fixture.clone(), exercise).await;

    // Both dispatch paths reject an old connection without losing the job.
    let one = json!([{"sku":"C","qty":1}]);
    let id = queue::enqueue(
        &pool,
        TENANT,
        flow,
        Start::new("test", RunMode::Trigger),
        &one,
        None,
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        workers::set_pause(&pool, Some(first), true, false)
            .await
            .unwrap(),
        workers::ControlResult::Applied
    );
    assert!(queue::claim_next(&pool, first).await.unwrap().is_none());
    assert!(queue::claim_next(&legacy, "old").await.is_err());
    let mut tx = legacy.begin().await.unwrap();
    assert!(
        queue::claim_by_id(&mut tx, "old", TENANT, id)
            .await
            .is_err()
    );
    tx.rollback().await.unwrap();
    let job = queue::claim_next(&pool, second).await.unwrap().unwrap();
    assert_eq!(job.id, id);
    let scope = node_cache::Scope {
        tenant: TENANT,
        flow,
        node: "catalog",
        claim: job.claim(),
    };
    let mut pending = node_cache::Pending::default();
    scope.read(&pool, &[], &mut pending).await.unwrap();
    assert!(pending.generation.is_some());
    pending.fills.push(node_cache::Fill {
        digest: vec![0; 32],
        result: "{}".into(),
        deadline: chrono::Utc::now() + chrono::Duration::minutes(1),
    });
    node_cache::clear(&pool, TENANT, flow, "catalog", version, None)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    scope.checkpoint(&mut tx, pending, 60).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        node_cache::clear(&pool, TENANT, flow, "catalog", version, None)
            .await
            .unwrap(),
        Some(0)
    );
    let claim = job.claim();
    assert_eq!(
        FIXTURE.scope(fixture.clone(), execute(&pool, job)).await,
        Outcome::Succeeded
    );
    // Simulate worker loss after checkpoint and before run finalization.
    sqlx::query(
        "UPDATE runs SET heartbeat_at=now()-interval '2 minutes' WHERE tenant_id=$1 AND id=$2",
    )
    .bind(TENANT)
    .bind(claim.id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(queue::requeue_stale(&pool, 60, 3).await.unwrap(), 1);
    let resumed = queue::claim_next(&pool, "replacement")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resumed.id, claim.id);
    let claim = resumed.claim();
    let reject = Arc::new(|_: &reqwest::Request| panic!("completed Cache must not execute twice"));
    assert_eq!(
        FIXTURE.scope(reject, execute(&pool, resumed)).await,
        Outcome::Succeeded
    );
    queue::finish(&pool, claim, RunStatus::Succeeded, None)
        .await
        .unwrap();
    let before = calls.load(Ordering::Relaxed);
    for input in [
        json!([{"sku":"D"},{"sku":null}]),
        Value::Array(vec![json!({"sku":"E"}); 101]),
    ] {
        queue::enqueue(
            &pool,
            TENANT,
            flow,
            Start::new("test", RunMode::Trigger),
            &input,
            None,
        )
        .await
        .unwrap();
        let job = queue::claim_next(&pool, "invalid").await.unwrap().unwrap();
        let claim = job.claim();
        assert!(matches!(
            FIXTURE.scope(fixture.clone(), execute(&pool, job)).await,
            Outcome::Failed(_)
        ));
        queue::finish(&pool, claim, RunStatus::Failed, None)
            .await
            .unwrap();
    }
    assert_eq!(calls.load(Ordering::Relaxed), before);
    let input = json!([{"sku":"D"},{"sku":"E"}]);
    queue::enqueue(
        &pool,
        TENANT,
        flow,
        Start::new("test", RunMode::Trigger),
        &input,
        None,
    )
    .await
    .unwrap();
    let job = queue::claim_next(&pool, "partial").await.unwrap().unwrap();
    let claim = job.claim();
    let fail = Arc::new(move |request: &reqwest::Request| {
        if request.url().query() == Some("sku=E") {
            Err("Cache lookup failed".into())
        } else {
            fixture(request)
        }
    });
    assert!(matches!(
        FIXTURE.scope(fail, execute(&pool, job)).await,
        Outcome::Failed(_)
    ));
    queue::finish(&pool, claim, RunStatus::Failed, None)
        .await
        .unwrap();
    assert_eq!(calls.load(Ordering::Relaxed), before + 1);
    assert_eq!(
        node_cache::clear(&pool, TENANT, flow, "catalog", version, None)
            .await
            .unwrap(),
        Some(1)
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn cache_typed_keys_retry_and_size_bypass(pool: PgPool) {
    let pool = super::mapping::versioned_pool(pool).await;
    let pool = wormation_db::pool_options(5)
        .connect_with(pool.connect_options().as_ref().clone())
        .await
        .unwrap();
    let mut definition = graph();
    definition.nodes[1].settings.retry = Some(wormation_engine::Retry {
        max_attempts: 2,
        delay_ms: 0,
        ..Default::default()
    });
    definition.nodes[1].config["inputs"] = json!(["sku", "store", "locale"]);
    definition.nodes[2].config["query"] = json!([
        {"name":"sku","value":"{{ $json.sku }}"},
        {"name":"store","value":"{{ $json.store }}"},
        {"name":"locale","value":"{{ $json.locale }}"}
    ]);
    let flow = flows::save(
        &pool,
        TENANT,
        flows::Save {
            id: None,
            name: "Typed",
            definition: &definition,
            enabled: true,
            settings: None,
            credentials: &[],
            registrations: &[],
        },
    )
    .await
    .unwrap()
    .unwrap()
    .id;
    let batch = json!([
        {"sku":7,"store":"one","locale":"de"},
        {"sku":"7","store":"one","locale":"de"},
        {"sku":7,"store":"two","locale":"de"},
        {"sku":7,"store":"two","locale":"en"},
        {"sku":7,"store":"one","locale":"de"}
    ]);
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let fixture = Arc::new(move |_: &reqwest::Request| {
        if counter.fetch_add(1, Ordering::Relaxed) == 1 {
            return Err("Cache lookup failed".into());
        }
        Ok(LookupResult {
            body: json!({"id":"7"}),
            freshness: Ok(chrono::Utc::now() + chrono::Duration::minutes(1)),
        })
    });
    let stats = FIXTURE
        .scope(
            fixture.clone(),
            run(&pool, flow, RunMode::Trigger, "a", &batch),
        )
        .await;
    assert_eq!((stats.misses, stats.reused, stats.hits), (4, 1, 0));
    assert_eq!(calls.load(Ordering::Relaxed), 6);
    assert_eq!(
        FIXTURE
            .scope(fixture, run(&pool, flow, RunMode::Trigger, "b", &batch))
            .await
            .hits,
        5
    );
    let sku = "x".repeat(100);
    let big =
        json!([{"sku":sku,"store":"one","locale":"de"},{"sku":sku,"store":"one","locale":"de"}]);
    let job = queue::enqueue(
        &pool,
        TENANT,
        flow,
        Start::new("test", RunMode::Trigger),
        &big,
        None,
    )
    .await
    .unwrap()
    .unwrap();
    let claim = queue::claim_next(&pool, "a").await.unwrap().unwrap();
    let oversized = Arc::new(|_: &reqwest::Request| {
        Ok(LookupResult {
            body: json!({"description":"x".repeat(16384)}),
            freshness: Ok(chrono::Utc::now() + chrono::Duration::minutes(1)),
        })
    });
    assert_eq!(
        FIXTURE.scope(oversized, execute(&pool, claim)).await,
        Outcome::Succeeded
    );
    let states = queue::node_states(&pool, TENANT, job).await.unwrap();
    let summary = states
        .iter()
        .find_map(|s| s.cache_summary.as_ref())
        .unwrap();
    assert_eq!(summary.bypasses, 2);
    assert!(summary.reasons.contains("too_large"));
    assert!(!serde_json::to_string(summary).unwrap().contains(&sku));
    assert_eq!(
        node_cache::clear(&pool, TENANT, flow, "catalog", 1, None)
            .await
            .unwrap(),
        Some(4)
    );
    definition.nodes[1].disabled = true;
    let job = super::start(&pool, definition, big.clone()).await;
    let id = job.id;
    let reject = Arc::new(|_: &reqwest::Request| panic!("disabled Cache must not send requests"));
    assert_eq!(
        FIXTURE.scope(reject, execute(&pool, job)).await,
        Outcome::Succeeded
    );
    assert_eq!(
        Value::Array(
            queue::port_items(&pool, TENANT, id, "catalog", "main")
                .await
                .unwrap()
        ),
        big
    );
}
