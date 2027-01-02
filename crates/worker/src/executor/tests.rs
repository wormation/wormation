//! Executor integration tests. They need Postgres: `just test-db`.

use serde_json::{Value, json};
use sqlx::PgPool;
use wormation_db::{DEFAULT_TENANT_ID, RunStatus, Uuid, flows, queue};
use wormation_engine::{Edge, FlowDefinition, Node, OnError, Retry};
use wormation_nodes::BuiltinOptions;

use super::*;

mod agent_results;
mod bookmark_sync;
mod cache;
mod document_conversion;
mod document_retrieval;
mod durable_approvals;
mod dynamic_subflows;
mod expression_dates;
mod file_conversion;
mod flow_packages;
mod interactive_debug;
mod internal_tables;
mod limit;
mod links;
mod log;
mod mapping;
mod mcp_tool;
mod plugin_protocol;
mod screen_text;
mod serial_batches;
mod split_objects;
mod ssh_command;
mod trigger_delivery;
mod workflow_git;
mod workflow_state;
mod workspace;

struct UnexpectedCredential;

#[async_trait::async_trait]
impl CredentialResolver for UnexpectedCredential {
    async fn resolve(
        &self,
        _: Uuid,
    ) -> Result<wormation_credentials::Resolved, wormation_credentials::ResolveError> {
        panic!("disabled HTTP Request resolved a credential");
    }
}

struct TestAiCredential(String);

#[async_trait::async_trait]
impl CredentialResolver for TestAiCredential {
    async fn resolve(
        &self,
        _: Uuid,
    ) -> Result<wormation_credentials::Resolved, wormation_credentials::ResolveError> {
        let (_, secrets) = wormation_credentials::descriptor::by_id("openAiApi")
            .unwrap()
            .split(
                [("apiKey".to_owned(), "test-ai-credential-key".to_owned())].into(),
                true,
            )
            .unwrap();
        Ok(wormation_credentials::Resolved {
            kind: "openAiApi".into(),
            public: [
                ("baseUrl".into(), self.0.clone()),
                ("inputPricePerMillion".into(), "1".into()),
                ("outputPricePerMillion".into(), "2".into()),
            ]
            .into(),
            secrets,
        })
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn three_items_and_a_repair_record_four_requests_under_the_requested_model(pool: PgPool) {
    use axum::{Json, Router, routing::post};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let responses = Arc::new(AtomicUsize::new(0));
    let api = Router::new().route(
        "/v1/chat/completions",
        post({
            let responses = responses.clone();
            move |Json(body): Json<Value>| {
                let first = responses.fetch_add(1, Ordering::Relaxed) == 0;
                async move {
                    assert_eq!(body["model"], "local-alias");
                    let content = if first { "invalid" } else { r#"{"number":8}"# };
                    Json(
                        json!({"model":"internal-id","choices":[{"message":{"content":content}}],
                    "usage":{"prompt_tokens":4,"completion_tokens":2}}),
                    )
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let resolver = TestAiCredential(format!("http://{}/v1", listener.local_addr().unwrap()));
    let server = tokio::spawn(async move { axum::serve(listener, api).await.unwrap() });
    let definition = FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", Value::Null),
            node(
                "extract",
                "ai.extract",
                json!({
                    "model":"local-alias","credential":Uuid::new_v4(),"prompt":"Extract the number",
                    "outputSchema":{"type":"object","properties":{"number":{"type":"integer"}},"required":["number"]}
                }),
            ),
        ],
        edges: vec![Edge::new("start", "extract")],
    };
    use wormation_app::ai_usage::{self, Limit};
    ai_usage::set(&pool, DEFAULT_TENANT_ID, Limit::UsdMicros(Some(1)))
        .await
        .unwrap();
    let run = start(&pool, definition.clone(), json!([{}, {}, {}])).await;
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    assert_eq!(
        super::run(&pool, &registry, LIMITS, run, &resolver)
            .await
            .unwrap(),
        Outcome::Succeeded
    );
    server.abort();
    assert_eq!(responses.load(Ordering::Relaxed), 4);
    let report = wormation_app::ai_reports::read(
        &pool,
        DEFAULT_TENANT_ID,
        wormation_app::ai_reports::View::Overview,
        Default::default(),
    )
    .await
    .unwrap();
    assert_eq!(report.activity.rows[0].model, "local-alias");
    assert_eq!(report.activity.totals.requests, 4);
    assert_eq!(report.activity.totals.input_tokens, 16);
    assert_eq!(report.activity.totals.estimated_micros, 32);
    assert_eq!(report.activity.totals.reported, 0);
    assert_eq!(report.month.unwrap().output_tokens, "8");
    // The batch already admitted above can finish. No subsequent model call
    // should even resolve its credential once the monthly limit is reached.
    let blocked = start(&pool, definition, json!([{}])).await;
    let outcome = super::run(&pool, &registry, LIMITS, blocked, &UnexpectedCredential)
        .await
        .unwrap();
    assert!(matches!(outcome,Outcome::Failed(error) if error.contains("spending limit (USD)")));
    assert_eq!(
        ai_usage::get(&pool, DEFAULT_TENANT_ID, 0)
            .await
            .unwrap()
            .months[0]
            .cost_micros,
        "32"
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn agent_recovers_after_a_subflow_tool_and_persists_usage_once(pool: PgPool) {
    use axum::{Json, Router, routing::post};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    let requests = Arc::new(AtomicUsize::new(0));
    let api = Router::new().route("/v1/chat/completions", post({
        let requests = requests.clone();
        move |Json(body): Json<Value>| {
            let requests = requests.clone();
            async move {
                let count = requests.fetch_add(1, Ordering::Relaxed);
                let message = if count == 0 {
                    json!({"tool_calls":[{"id":"tool-1","type":"function",
                        "function":{"name":"lookup","arguments":"{\"value\":8}"}}]})
                } else {
                    assert_eq!(body["messages"].as_array().unwrap().last().unwrap()["role"], "tool");
                    assert_eq!(body["messages"].as_array().unwrap().last().unwrap()["content"], "[{\"value\":8}]");
                    json!({"content":"Order 8 found"})
                };
                Json(json!({"choices":[{"message": message}], "usage":{"prompt_tokens":4,"completion_tokens":2}}))
            }
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let resolver = TestAiCredential(format!("http://{}/v1", listener.local_addr().unwrap()));
    let provider = tokio::spawn(async move { axum::serve(listener, api).await.unwrap() });
    let child_flow = save_subflow_test(&pool, &FlowDefinition {
        nodes: vec![node("accept", "trigger.subflow", json!({
            "description":"Look up an order",
            "inputSchema":{"type":"object","properties":{"value":{"type":"integer"}},"required":["value"]},
        }))],
        edges: vec![],
    }).await;
    let definition = FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", Value::Null),
            node(
                "agent",
                "ai.agent",
                json!({
                    "model":"mock", "credential":Uuid::new_v4(), "sessionKey":"orders",
                    "tools":[{"kind":"flow","flowId":child_flow,"name":"lookup"}],
                }),
            ),
        ],
        edges: vec![Edge::new("start", "agent")],
    };
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let run = start(&pool, definition, json!({"instruction":"Find order 8"})).await;
    let parent = run.id;
    assert_eq!(
        super::run(&pool, &registry, LIMITS, run, &resolver)
            .await
            .unwrap(),
        Outcome::Suspended
    );
    let child = queue::claim_next(&pool, "replacement-worker")
        .await
        .unwrap()
        .unwrap();
    let claim = child.claim();
    assert_eq!(execute(&pool, child).await, Outcome::Succeeded);
    queue::finish(&pool, claim, RunStatus::Succeeded, None)
        .await
        .unwrap();
    let recovered = queue::claim_next(&pool, "crashed-worker")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(recovered.id, parent);
    assert_eq!(
        queue::node_started(&pool, recovered.claim(), "agent")
            .await
            .unwrap(),
        1
    );
    sqlx::query("UPDATE runs SET heartbeat_at = now() - interval '100 sec' WHERE id = $1")
        .bind(parent)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(queue::requeue_stale(&pool, 60, 10).await.unwrap(), 1);
    let resumed = queue::claim_next(&pool, "replacement-worker")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        super::run(&pool, &registry, LIMITS, resumed, &resolver)
            .await
            .unwrap(),
        Outcome::Succeeded
    );
    assert_eq!(requests.load(Ordering::Relaxed), 2);
    let recorded: (i64, i64) = sqlx::query_as(
        "SELECT requests,input_tokens::bigint FROM ai_usage_daily WHERE tenant_id=$1 AND model='mock'",
    )
    .bind(DEFAULT_TENANT_ID)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(recorded, (2, 8));
    let (_, children) =
        wormation_db::runs::children(&pool, DEFAULT_TENANT_ID, parent, "agent", 10, 0)
            .await
            .unwrap();
    assert_eq!(children, 1);
    let result = queue::port_items(&pool, DEFAULT_TENANT_ID, parent, "agent", "main")
        .await
        .unwrap();
    assert_eq!(result[0]["text"], "Order 8 found");
    let state = states(&pool, parent).await.remove("agent").unwrap();
    assert_eq!(state.usage.unwrap().0["input_tokens"], 8);
    let (_, steps) = wormation_db::ai::trace(&pool, DEFAULT_TENANT_ID, parent, "agent", 10, 0)
        .await
        .unwrap();
    assert_eq!(steps, 4);
    provider.abort();
}

async fn save_subflow_test(pool: &PgPool, definition: &FlowDefinition) -> Uuid {
    flows::save(
        pool,
        DEFAULT_TENANT_ID,
        flows::Save {
            id: None,
            name: "Sub-flow test",
            definition,
            enabled: true,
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

// Put v1 outside the retention window while work from that version is parked.
async fn publish_second_revision(
    pool: &PgPool,
    flow: Uuid,
) -> wormation_app::history::CleanupPreview {
    use wormation_app::history::{PreviewCleanup, preview_cleanup};
    use wormation_db::versions;
    let tenant = DEFAULT_TENANT_ID;
    versions::publish(
        pool,
        tenant,
        versions::Publish {
            flow,
            draft_version: 2,
            published_version: Some(1),
            actor: None,
            registrations: &[],
            credentials: &[],
            table_authority: Default::default(),
        },
    )
    .await
    .unwrap()
    .unwrap();
    sqlx::query("UPDATE tenant_settings SET legacy_history=false,history_limits='{\"revisions\":1}' WHERE tenant_id=$1")
        .bind(tenant).execute(pool).await.unwrap();
    preview_cleanup(
        pool,
        tenant,
        PreviewCleanup {
            flow_id: flow,
            pins_after: 0,
        },
    )
    .await
    .unwrap()
}

fn call_definition(child: Uuid, wait: bool) -> FlowDefinition {
    FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", Value::Null),
            node(
                "call",
                "core.executeFlow",
                json!({
                    "flowId": child,
                    "mode": "perItem",
                    "wait": wait,
                    "mapping": [{"name": "value", "value": "{{ $json.number * 2 }}"}],
                }),
            ),
        ],
        edges: vec![Edge::new("start", "call")],
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn waits_for_children_and_collects_retained_results_in_input_order(pool: PgPool) {
    let mut bypass = node("bypass", "core.merge", json!({"mode": "combine"}));
    bypass.disabled = true;
    let child_flow = save_subflow_test(&pool, &FlowDefinition {
        nodes: vec![node("accept", "trigger.subflow", json!({"inputSchema": {
            "type": "object", "properties": {"value": {"type": "integer"}}, "required": ["value"],
        }})), bypass],
        edges: vec![
            Edge::new("accept", "bypass").ports("main", "input1"),
            Edge::new("accept", "bypass").ports("main", "input2"),
        ],
    }).await;
    let parent_flow = save_subflow_test(&pool, &call_definition(child_flow, true)).await;
    let parent = queue::enqueue(
        &pool,
        DEFAULT_TENANT_ID,
        parent_flow,
        queue::Start::new("webhook", queue::RunMode::Trigger),
        &json!([{"number": 7}, {"number": 1}, {"number": 3}]),
        None,
    )
    .await
    .unwrap()
    .unwrap();
    let run = queue::claim_next(&pool, "only-worker")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(run.id, parent);
    assert_eq!(execute(&pool, run).await, Outcome::Suspended);
    let (children, total) =
        wormation_db::runs::children(&pool, DEFAULT_TENANT_ID, parent, "call", 10, 0)
            .await
            .unwrap();
    assert_eq!(total, 3);
    assert!(
        children
            .iter()
            .all(|child| child.parent_flow_id == Some(parent_flow))
    );
    let mut claims = Vec::new();
    for _ in 0..3 {
        let run = queue::claim_next(&pool, "only-worker")
            .await
            .unwrap()
            .unwrap();
        assert_ne!(run.id, parent);
        claims.push(run);
    }
    assert!(
        queue::claim_next(&pool, "only-worker")
            .await
            .unwrap()
            .is_none()
    );
    // Finish out of order. The parent must still observe input order.
    while let Some(run) = claims.pop() {
        let claim = run.claim();
        assert_eq!(execute(&pool, run).await, Outcome::Succeeded);
        queue::finish(&pool, claim, RunStatus::Succeeded, None)
            .await
            .unwrap();
        assert!(
            queue::port_items(&pool, DEFAULT_TENANT_ID, claim.id, "accept", "main")
                .await
                .unwrap()
                .is_empty()
        );
        if !claims.is_empty() {
            assert!(
                queue::claim_next(&pool, "only-worker")
                    .await
                    .unwrap()
                    .is_none()
            );
        }
    }
    let run = queue::claim_next(&pool, "only-worker")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(run.id, parent);
    assert_eq!(execute(&pool, run).await, Outcome::Succeeded);
    assert_eq!(
        queue::port_items(&pool, DEFAULT_TENANT_ID, parent, "call", "main")
            .await
            .unwrap(),
        vec![
            json!({"value": 14}),
            json!({"value": 14}),
            json!({"value": 2}),
            json!({"value": 2}),
            json!({"value": 6}),
            json!({"value": 6})
        ],
    );
    assert_eq!(states(&pool, parent).await["call"].attempts, 1);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn cancels_waited_children_and_bounds_recursive_calls(pool: PgPool) {
    let child_flow = save_subflow_test(
        &pool,
        &FlowDefinition {
            nodes: vec![node("accept", "trigger.subflow", Value::Null)],
            edges: vec![],
        },
    )
    .await;
    let run = start(
        &pool,
        call_definition(child_flow, true),
        json!([{"number": 1}, {"number": 2}]),
    )
    .await;
    let parent = run.id;
    assert_eq!(execute(&pool, run).await, Outcome::Suspended);
    assert_eq!(
        wormation_db::runs::request_cancel(&pool, DEFAULT_TENANT_ID, parent)
            .await
            .unwrap(),
        Some(RunStatus::Cancelled)
    );
    let (children, count) =
        wormation_db::runs::children(&pool, DEFAULT_TENANT_ID, parent, "call", 10, 0)
            .await
            .unwrap();
    assert_eq!(count, 2);
    assert!(
        children
            .iter()
            .all(|child| child.status == RunStatus::Cancelled)
    );
    assert!(queue::claim_next(&pool, "worker").await.unwrap().is_none());

    let run = start(
        &pool,
        call_definition(child_flow, false),
        json!({"number": 3}),
    )
    .await;
    let parent = run.id;
    assert_eq!(execute(&pool, run).await, Outcome::Succeeded);
    let ids = queue::port_items(&pool, DEFAULT_TENANT_ID, parent, "call", "main")
        .await
        .unwrap();
    let child = queue::claim_next(&pool, "worker").await.unwrap().unwrap();
    assert_eq!(ids, vec![json!({"runId": child.id})]);
    queue::finish(&pool, child.claim(), RunStatus::Succeeded, None)
        .await
        .unwrap();

    let run = start(
        &pool,
        call_definition(child_flow, true),
        json!({"number": 3}),
    )
    .await;
    sqlx::query("UPDATE runs SET depth = 10 WHERE id = $1")
        .bind(run.id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(execute(&pool, run).await, Outcome::Failed(error) if error.contains("depth")));
    assert!(queue::claim_next(&pool, "worker").await.unwrap().is_none());

    let input = Value::Array(vec![
        json!({"number": 1});
        wormation_triggers::subflow::MAX_CALLS + 1
    ]);
    let run = start(&pool, call_definition(child_flow, false), input).await;
    assert!(matches!(execute(&pool, run).await, Outcome::Failed(error) if error.contains("1000")));
    assert!(queue::claim_next(&pool, "worker").await.unwrap().is_none());
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn webhook_response_survives_terminal_payload_cleanup(pool: PgPool) {
    use wormation_db::{runs, triggers};

    for (response_mode, status, expected) in [
        ("whenFinished", 200, json!({"body": {"order": 7}})),
        ("respond", 201, json!({"order": 7})),
    ] {
        let tenant = DEFAULT_TENANT_ID;
        let path = format!("orders/{response_mode}");
        let mut definition = FlowDefinition {
            nodes: vec![
                node("manual", "trigger.start", Value::Null),
                node(
                    "web",
                    "trigger.webhook",
                    json!({"path": path, "responseMode": response_mode}),
                ),
            ],
            edges: vec![],
        };
        if response_mode == "respond" {
            definition.nodes.push(node(
                "reply",
                "core.respond",
                json!({"status": 201, "body": "{{ $json.body }}"}),
            ));
            definition.edges.push(Edge::new("web", "reply"));
        } else {
            let mut bypass = node("bypass", "core.noop", Value::Null);
            bypass.disabled = true;
            definition.nodes.push(bypass);
            definition.nodes.push(node(
                "change",
                "core.set",
                json!({"assignments":[{"name":"changed","value":"yes"}]}),
            ));
            definition.edges.extend([
                Edge::new("web", "bypass"),
                Edge::new("web", "change"),
                Edge::new("change", "bypass"),
            ]);
        }
        flows::save(
            &pool,
            tenant,
            flows::Save {
                id: None,
                name: "Webhook regression",
                definition: &definition,
                enabled: true,
                settings: None,
                credentials: &[],
                registrations: &wormation_triggers::registrations(&definition).unwrap(),
            },
        )
        .await
        .unwrap()
        .unwrap();
        let route = triggers::lookup_webhook(&pool, "default", &path)
            .await
            .unwrap()
            .unwrap();
        let run_id = triggers::enqueue_webhook(&pool, &route, &json!({"body": {"order": 7}}))
            .await
            .unwrap()
            .unwrap();
        let run = queue::claim_next(&pool, "test-worker")
            .await
            .unwrap()
            .unwrap();
        let claim = run.claim();
        assert_eq!(execute(&pool, run).await, Outcome::Succeeded);
        assert_eq!(
            states(&pool, run_id).await["manual"].status,
            RunStatus::Skipped
        );
        queue::finish(&pool, claim, RunStatus::Succeeded, None)
            .await
            .unwrap();
        let (_, response) = runs::webhook_response(&pool, tenant, run_id)
            .await
            .unwrap()
            .unwrap();
        let response = response.unwrap().0;
        assert_eq!(response.status, status);
        assert_eq!(response.body, expected);
        assert!(
            queue::port_items(&pool, tenant, run_id, "web", "main")
                .await
                .unwrap()
                .is_empty()
        );
    }
}

const LIMITS: Limits = Limits {
    max_node_output_bytes: 1024 * 1024,
    parallel_slots: None,
};

fn node(id: &str, kind: &str, config: Value) -> Node {
    Node {
        id: id.into(),
        behavior_version: None,
        kind: kind.into(),
        name: String::new(),
        description: None,
        pin_data: Default::default(),
        config,
        disabled: false,
        settings: Default::default(),
        position: None,
    }
}

fn is_adult() -> Value {
    json!({ "conditions": { "conditions": [
        { "left": "{{ $json.age }}", "operator": "gte", "right": "18" }
    ] } })
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn retired_snapshot_fails_before_the_first_step(pool: PgPool) {
    let mut registry = Registry::with_builtins(&BuiltinOptions::default());
    wormation_app::native_retirement::reserve_retired(&mut registry);
    let definition = FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", Value::Null),
            node("legacy", "integration.slack", json!({"secret":"PRIVATE"})),
        ],
        edges: vec![Edge::new("start", "legacy")],
    };
    let run = start(&pool, definition, json!({})).await;
    let id = run.id;
    let Outcome::Failed(error) = run_once(&pool, &registry, LIMITS, run).await else {
        panic!("retired workflow was accepted")
    };
    assert!(error.contains("integration.slack") && error.contains("was removed"));
    assert!(!error.contains("PRIVATE"));
    assert!(states(&pool, id).await.is_empty());
}

async fn start(pool: &PgPool, definition: FlowDefinition, input: Value) -> queue::ClaimedRun {
    start_with_settings(pool, definition, input, None).await
}

async fn start_with_settings(
    pool: &PgPool,
    definition: FlowDefinition,
    input: Value,
    settings: Option<&wormation_db::retention::FlowSettings>,
) -> queue::ClaimedRun {
    let flow = flows::save(
        pool,
        DEFAULT_TENANT_ID,
        flows::Save {
            id: None,
            name: "test",
            definition: &definition,
            enabled: true,
            settings,
            credentials: &[],
            registrations: &[],
        },
    )
    .await
    .unwrap()
    .unwrap();
    queue::enqueue(
        pool,
        DEFAULT_TENANT_ID,
        flow.id,
        queue::Start {
            trace_detail: true,
            ..queue::Start::new("manual", queue::RunMode::Manual)
        },
        &input,
        None,
    )
    .await
    .unwrap()
    .unwrap();
    queue::claim_next(pool, "test-worker")
        .await
        .unwrap()
        .unwrap()
}

async fn start_parallel(pool: &PgPool, definition: FlowDefinition) -> queue::ClaimedRun {
    let settings = wormation_db::retention::FlowSettings {
        parallel_nodes: true,
        ..Default::default()
    };
    start_with_settings(pool, definition, json!({"order": 42}), Some(&settings)).await
}

async fn execute_parallel(pool: &PgPool, run: queue::ClaimedRun) -> Outcome {
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let limits = Limits {
        parallel_slots: Some(Arc::new(Semaphore::new(1))),
        ..LIMITS
    };
    tokio::time::timeout(
        Duration::from_secs(8),
        run_once(pool, &registry, limits, run),
    )
    .await
    .expect("independent branches should make progress")
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn empty_success_emits_one_main_item_only_when_enabled_in_both_schedulers(pool: PgPool) {
    let mut switch = node("switch", "core.switch", json!({"rules": [is_adult()]}));
    switch.settings.emit_empty_success = true;
    let mut skipped = node("skipped", "core.noop", Value::Null);
    skipped.settings.emit_empty_success = true;
    let mut failed = number_flow().nodes.remove(1);
    failed.settings.emit_empty_success = true;
    failed.settings.on_error = OnError::ErrorOutput;
    let definition = FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", Value::Null),
            switch,
            skipped,
            failed,
            node("default", "core.filter", is_adult()),
            node("after-default", "core.noop", Value::Null),
            node("after-success", "core.noop", Value::Null),
        ],
        edges: vec![
            Edge::new("start", "switch"),
            Edge::new("start", "default"),
            Edge::new("start", "set"),
            Edge::new("switch", "skipped").ports("0", MAIN),
            Edge::new("switch", "after-success"),
            Edge::new("default", "after-default"),
        ],
    };
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    definition.validate(&registry).unwrap();
    for parallel_nodes in [false, true] {
        let settings = wormation_db::retention::FlowSettings {
            parallel_nodes,
            ..Default::default()
        };
        let run = start_with_settings(
            &pool,
            definition.clone(),
            json!([{"age": 12, "amount": "bad"}, {"age": 17, "amount": "bad"}]),
            Some(&settings),
        )
        .await;
        let id = run.id;
        assert_eq!(execute_parallel(&pool, run).await, Outcome::Succeeded);
        let used_parallel: Option<bool> =
            sqlx::query_scalar("SELECT parallel_nodes FROM runs WHERE id = $1")
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(used_parallel.unwrap_or_default(), parallel_nodes);

        let state = states(&pool, id).await;
        assert_eq!(state["switch"].status, RunStatus::Succeeded);
        assert_eq!(state["after-success"].status, RunStatus::Succeeded);
        assert_eq!(state["default"].status, RunStatus::Succeeded);
        assert_eq!(state["after-default"].status, RunStatus::Skipped);
        assert_eq!(state["skipped"].status, RunStatus::Skipped);
        assert_eq!(state["set"].error_count, 2);
        for node in ["switch", "after-success"] {
            let items = queue::port_items(&pool, DEFAULT_TENANT_ID, id, node, MAIN)
                .await
                .unwrap();
            assert_eq!(items, [json!({})], "{node}");
        }
        for node in ["default", "skipped", "set"] {
            let items = queue::port_items(&pool, DEFAULT_TENANT_ID, id, node, MAIN)
                .await
                .unwrap();
            assert!(items.is_empty(), "{node}");
        }

        let input = json!({"age": 19, "amount": "5"});
        let run =
            start_with_settings(&pool, definition.clone(), input.clone(), Some(&settings)).await;
        let id = run.id;
        assert_eq!(execute_parallel(&pool, run).await, Outcome::Succeeded);
        let state = states(&pool, id).await;
        assert_eq!(state["after-success"].status, RunStatus::Skipped);
        let items = queue::port_items(&pool, DEFAULT_TENANT_ID, id, "skipped", MAIN)
            .await
            .unwrap();
        assert_eq!(items, [input]);
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn item_selectors_use_port_order_without_changing_positional_references(pool: PgPool) {
    let definition = FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", Value::Null),
            node(
                "sort",
                "core.sort",
                json!({"field": "n", "descending": true}),
            ),
            node(
                "empty",
                "core.filter",
                json!({"conditions": {"conditions": [
                    {"left": "{{ $json.n }}", "operator": "gte", "right": "10"}
                ]}}),
            ),
            node(
                "inspect",
                "core.set",
                json!({
                    "keepOnlySet": true,
                    "assignments": [{
                        "name": "selection", "type": "auto",
                        "value": "{{ { inputFirst: $input.first().n, inputLast: $input.last().n, sourceFirst: $('start').first().n, sourceLast: $('start').last().n, positional: $('start').item.n, emptyFirst: $('empty').first(), emptyLast: $('empty').last() } }}"
                    }]
                }),
            ),
        ],
        edges: vec![
            Edge::new("start", "sort"),
            Edge::new("start", "empty"),
            Edge::new("sort", "inspect"),
            Edge::new("empty", "inspect"),
        ],
    };
    let expected: Vec<_> = (1..=3)
        .map(|positional| {
            json!({"selection": {
                "inputFirst": 3, "inputLast": 1,
                "sourceFirst": 1, "sourceLast": 3, "positional": positional,
                "emptyFirst": null, "emptyLast": null
            }})
        })
        .collect();
    for parallel_nodes in [false, true] {
        let settings = wormation_db::retention::FlowSettings {
            parallel_nodes,
            ..Default::default()
        };
        let run = start_with_settings(
            &pool,
            definition.clone(),
            json!([{"n": 1}, {"n": 2}, {"n": 3}]),
            Some(&settings),
        )
        .await;
        let id = run.id;
        assert_eq!(execute_parallel(&pool, run).await, Outcome::Succeeded);
        let used_parallel: Option<bool> =
            sqlx::query_scalar("SELECT parallel_nodes FROM runs WHERE id = $1")
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(used_parallel.unwrap_or_default(), parallel_nodes);
        let items = queue::port_items(&pool, DEFAULT_TENANT_ID, id, "inspect", MAIN)
            .await
            .unwrap();
        assert_eq!(items, expected);
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn linked_item_ancestry_survives_fanout_and_reordering_in_both_schedulers(pool: PgPool) {
    let mut inspect_join = node(
        "inspect-join",
        "core.set",
        json!({
            "keepOnlySet": true,
            "assignments": [{"name": "origin", "type": "auto", "value": "{{ $('start').linked().id }}"}]
        }),
    );
    inspect_join.settings.on_error = OnError::ErrorOutput;
    let conditions = json!({
        "conditions": {"conditions": [{"left":"{{ $json.rank }}","operator":"gte","right":"1"}]}
    });
    let definition = FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", Value::Null),
            node("filter", "core.filter", conditions.clone()),
            node("split", "core.splitOut", json!({"field": "tags"})),
            node("sort", "core.sort", json!({"field": "rank"})),
            node("append", "core.merge", Value::Null),
            node("join", "core.merge", json!({"mode": "combineByPosition"})),
            node(
                "inspect",
                "core.set",
                json!({
                    "keepOnlySet": true,
                    "assignments": [{"name": "origin", "type": "auto", "value": "{{ $('start').linked().id }}"}]
                }),
            ),
            inspect_join,
            node("route", "core.if", conditions),
            node("rejoin", "core.merge", Value::Null),
            node(
                "inspect-ports",
                "core.set",
                json!({
                    "keepOnlySet": true,
                    "assignments": [{"name": "origin", "type": "auto", "value": "{{ $('route').linked().id }}"}]
                }),
            ),
        ],
        edges: vec![
            Edge::new("start", "filter"),
            Edge::new("filter", "split"),
            Edge::new("start", "sort"),
            Edge::new("sort", "append").ports("main", "input2"),
            Edge::new("split", "append").ports("main", "input1"),
            Edge::new("append", "inspect"),
            Edge::new("start", "join").ports("main", "input1"),
            Edge::new("sort", "join").ports("main", "input2"),
            Edge::new("join", "inspect-join"),
            Edge::new("start", "route"),
            Edge::new("route", "rejoin").ports("false", "input1"),
            Edge::new("route", "rejoin").ports("true", "input2"),
            Edge::new("rejoin", "inspect-ports"),
        ],
    };
    let input = json!([
        {"id": 3, "rank": 0, "tags": ["w"]},
        {"id": 1, "rank": 2, "tags": ["x", "y"]},
        {"id": 2, "rank": 1, "tags": ["z"]},
    ]);
    let expected: Vec<_> = [1, 1, 2, 3, 2, 1]
        .into_iter()
        .map(|id| json!({"origin": id}))
        .collect();
    for parallel_nodes in [false, true] {
        let settings = wormation_db::retention::FlowSettings {
            parallel_nodes,
            ..Default::default()
        };
        let run =
            start_with_settings(&pool, definition.clone(), input.clone(), Some(&settings)).await;
        let id = run.id;
        assert_eq!(execute_parallel(&pool, run).await, Outcome::Succeeded);
        let used_parallel: Option<bool> =
            sqlx::query_scalar("SELECT parallel_nodes FROM runs WHERE id = $1")
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(used_parallel.unwrap_or_default(), parallel_nodes);
        let items = queue::port_items(&pool, DEFAULT_TENANT_ID, id, "inspect", MAIN)
            .await
            .unwrap();
        assert_eq!(items, expected);
        let ports = queue::port_items(&pool, DEFAULT_TENANT_ID, id, "inspect-ports", MAIN)
            .await
            .unwrap();
        assert_eq!(
            ports,
            [
                json!({"origin": 3}),
                json!({"origin": 1}),
                json!({"origin": 2})
            ]
        );
        let joined = queue::port_items(&pool, DEFAULT_TENANT_ID, id, "inspect-join", MAIN)
            .await
            .unwrap();
        assert_eq!(joined, [json!({"origin": 3})]);
        let failures = queue::port_items(&pool, DEFAULT_TENANT_ID, id, "inspect-join", ERROR_PORT)
            .await
            .unwrap();
        assert_eq!(failures.len(), 2);
        assert!(
            failures
                .iter()
                .all(|item| item["error"].as_str().unwrap().contains("ambiguous"))
        );
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn four_input_merge_preserves_all_linked_rows_in_both_schedulers(pool: PgPool) {
    let branches = [
        ("orders", "key", 1),
        ("warehouse", "order", 2),
        ("shipping", "lookup", 3),
        ("billing", "ref", 4),
    ];
    let mut nodes = vec![
        node("start", "trigger.start", Value::Null),
        node(
            "join",
            "core.merge",
            json!({
                "mode": "combineByField", "combineInputCount": 4,
                "field1": "key", "field2": "order", "field3": "lookup", "field4": "ref",
            }),
        ),
        node(
            "inspect",
            "core.set",
            json!({
                "keepOnlySet": true,
                "assignments": branches.iter().map(|(name, _, _)| json!({
                    "name": name, "type": "auto", "value": format!("{{{{ $('{name}').linked().origin }}}}"),
                })).collect::<Vec<_>>(),
            }),
        ),
    ];
    let mut edges = vec![Edge::new("join", "inspect")];
    for (index, (name, key, origin)) in branches.into_iter().enumerate() {
        nodes.push(node(
            name,
            "core.set",
            json!({
                "keepOnlySet": true,
                "assignments": [
                    {"name": key, "type": "auto", "value": "{{ $json.id }}"},
                    {"name": "origin", "type": "auto", "value": format!("{{{{ {origin} }}}}")},
                ],
            }),
        ));
        edges.push(Edge::new("start", name));
        edges.push(Edge::new(name, "join").ports(MAIN, &format!("input{}", index + 1)));
    }
    let definition = FlowDefinition { nodes, edges };
    for parallel_nodes in [false, true] {
        let settings = wormation_db::retention::FlowSettings {
            parallel_nodes,
            ..Default::default()
        };
        let run = start_with_settings(
            &pool,
            definition.clone(),
            json!({"id": 42}),
            Some(&settings),
        )
        .await;
        let id = run.id;
        assert_eq!(execute_parallel(&pool, run).await, Outcome::Succeeded);
        assert_eq!(
            queue::port_items(&pool, DEFAULT_TENANT_ID, id, "join", MAIN)
                .await
                .unwrap(),
            [json!({"key":42,"order":42,"lookup":42,"ref":42,"origin":4})]
        );
        assert_eq!(
            queue::port_items(&pool, DEFAULT_TENANT_ID, id, "inspect", MAIN)
                .await
                .unwrap(),
            [json!({"orders":1,"warehouse":2,"shipping":3,"billing":4})]
        );
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn typed_parameter_uses_the_first_populated_named_input_and_its_lineage(pool: PgPool) {
    let definition = FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", Value::Null),
            node(
                "tag",
                "core.set",
                json!({"assignments": [{"name": "tagged", "value": "{{ true }}"}]}),
            ),
            node(
                "choose",
                "core.merge",
                json!({
                    "mode": "chooseBranch", "inputCount": "3",
                    "$expressions": {"branch": "{{ $('start').linked().branch }}"}
                }),
            ),
        ],
        edges: vec![
            Edge::new("start", "tag"),
            Edge::new("tag", "choose").ports("main", "input2"),
            Edge::new("start", "choose").ports("main", "input3"),
        ],
    };
    let input = json!([{"branch": "3"}, {"branch": "2"}]);
    let run = start_with_settings(&pool, definition, input.clone(), None).await;
    let id = run.id;
    assert_eq!(execute_parallel(&pool, run).await, Outcome::Succeeded);
    let output = queue::port_items(&pool, DEFAULT_TENANT_ID, id, "choose", MAIN)
        .await
        .unwrap();
    assert_eq!(json!(output), input);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn dataset_comparison_routes_identical_rows_in_ordered_and_parallel_runs(pool: PgPool) {
    let definition = FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", Value::Null),
            node(
                "local",
                "core.splitOut",
                json!({"field": "local", "outputField": "package"}),
            ),
            node(
                "remote",
                "core.splitOut",
                json!({"field": "remote", "outputField": "package"}),
            ),
            node(
                "compare",
                "core.compareDatasets",
                json!({"keys": [{"name": "package.name", "value": "package.name"}]}),
            ),
        ],
        edges: vec![
            Edge::new("start", "local"),
            Edge::new("start", "remote"),
            Edge::new("local", "compare").ports("main", "input1"),
            Edge::new("remote", "compare").ports("main", "input2"),
        ],
    };
    let shared = json!({"name": "common", "version": "2"});
    let outdated = json!({"name": "updated", "version": "1"});
    let updated = json!({"name": "updated", "version": "2"});
    let retired = json!({"name": "retired", "version": "1"});
    let added = json!({"name": "added", "version": "1"});
    let input = json!({
        "local": [outdated, shared, retired],
        "remote": [added, shared, updated],
    });
    let expected = [
        ("leftOnly", json!({"package": retired})),
        ("equal", json!({"package": shared})),
        (
            "changed",
            json!({"left": {"package": outdated}, "right": {"package": updated}}),
        ),
        ("rightOnly", json!({"package": added})),
    ];
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    definition.validate(&registry).unwrap();
    for parallel_nodes in [false, true] {
        let settings = wormation_db::retention::FlowSettings {
            parallel_nodes,
            ..Default::default()
        };
        let run =
            start_with_settings(&pool, definition.clone(), input.clone(), Some(&settings)).await;
        let id = run.id;
        assert_eq!(execute_parallel(&pool, run).await, Outcome::Succeeded);
        if parallel_nodes {
            let parallel: bool =
                sqlx::query_scalar("SELECT parallel_nodes FROM runs WHERE id = $1")
                    .bind(id)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            assert!(parallel);
        }
        for (port, row) in &expected {
            let items = queue::port_items(&pool, DEFAULT_TENANT_ID, id, "compare", port)
                .await
                .unwrap();
            assert_eq!(items.as_slice(), std::slice::from_ref(row), "{port}");
        }
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn merge_keeps_legacy_and_configured_branch_results_in_both_schedulers(pool: PgPool) {
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let cases = [
        (Value::Null, json!([4]), vec![1, 2, 4]),
        (json!({"inputCount": 3}), json!([4]), vec![1, 2, 4, 3]),
        (
            json!({"mode": "chooseBranch", "inputCount": "3", "branch": "3"}),
            json!([4]),
            vec![3],
        ),
        (
            json!({"mode": "chooseBranch", "inputCount": 3, "branch": 2}),
            json!([]),
            vec![],
        ),
    ];
    for (config, middle, values) in cases {
        let split = |id| {
            node(
                id,
                "core.splitOut",
                json!({"field": id, "outputField": "value"}),
            )
        };
        let legacy = config.is_null();
        let mut definition = FlowDefinition {
            nodes: vec![
                node("start", "trigger.start", Value::Null),
                split("left"),
                split("middle"),
                split("right"),
                node("merge", "core.merge", config),
            ],
            edges: vec![
                Edge::new("start", "right"),
                Edge::new("start", "middle"),
                Edge::new("start", "left"),
                Edge::new("right", "merge").ports("main", "input3"),
                Edge::new("middle", "merge").ports("main", "input2"),
                Edge::new("left", "merge").ports("main", "input1"),
            ],
        };
        if legacy {
            assert!(matches!(
                definition.validate(&registry),
                Err(wormation_engine::ValidationError::UnknownPort { port, .. }) if port == "input3"
            ));
            definition.edges.retain(|edge| edge.to_port != "input3");
        }
        definition.validate(&registry).unwrap();
        let input = json!({"left": [1, 2], "middle": middle, "right": [3]});
        let expected: Vec<_> = values
            .into_iter()
            .map(|value| json!({"value": value}))
            .collect();
        for parallel_nodes in [false, true] {
            let settings = wormation_db::retention::FlowSettings {
                parallel_nodes,
                ..Default::default()
            };
            let run =
                start_with_settings(&pool, definition.clone(), input.clone(), Some(&settings))
                    .await;
            let id = run.id;
            assert_eq!(execute_parallel(&pool, run).await, Outcome::Succeeded);
            let used_parallel: Option<bool> =
                sqlx::query_scalar("SELECT parallel_nodes FROM runs WHERE id = $1")
                    .bind(id)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            assert_eq!(used_parallel.unwrap_or_default(), parallel_nodes);
            let items = queue::port_items(&pool, DEFAULT_TENANT_ID, id, "merge", MAIN)
                .await
                .unwrap();
            assert_eq!(items, expected);
        }
    }
}

async fn listen_fixture(
    router: axum::Router,
) -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (address, server)
}

fn fork_flow(address: std::net::SocketAddr) -> FlowDefinition {
    let http = |id| {
        node(
            id,
            "core.http",
            json!({"url": format!("http://{address}/{id}")}),
        )
    };
    FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", Value::Null),
            http("fast"),
            http("slow"),
            http("after-fast"),
            node("merge", "core.merge", json!({"mode": "append"})),
        ],
        edges: vec![
            Edge::new("start", "fast"),
            Edge::new("start", "slow"),
            Edge::new("fast", "after-fast"),
            Edge::new("after-fast", "merge").ports("main", "input1"),
            Edge::new("slow", "merge").ports("main", "input2"),
        ],
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn parallel_successor_starts_before_sibling_finishes(pool: PgPool) {
    use axum::{Router, routing::get};
    use tokio::sync::Notify;

    let sibling_started = Arc::new(Notify::new());
    let release_sibling = Arc::new(Notify::new());
    let fixture = Router::new()
        .route("/fast", get(|| async { "fast" }))
        .route(
            "/slow",
            get({
                let started = sibling_started.clone();
                let release = release_sibling.clone();
                move || async move {
                    started.notify_one();
                    release.notified().await;
                    "slow"
                }
            }),
        )
        .route(
            "/after-fast",
            get(move || async move {
                sibling_started.notified().await;
                release_sibling.notify_one();
                "after-fast"
            }),
        );
    let (address, server) = listen_fixture(fixture).await;
    let run = start_parallel(&pool, fork_flow(address)).await;
    let id = run.id;
    assert_eq!(execute_parallel(&pool, run).await, Outcome::Succeeded);
    server.abort();

    let state = states(&pool, id).await;
    assert!(state["after-fast"].started_at < state["slow"].finished_at.unwrap());
    assert!(state["merge"].started_at >= state["slow"].finished_at.unwrap());
    let (trace, _) = wormation_db::trace::read(&pool, DEFAULT_TENANT_ID, id)
        .await
        .unwrap();
    let phase = |node: &str, phase: &str| {
        trace
            .iter()
            .filter(|segment| segment.node_id == node)
            .flat_map(|segment| &segment.phases.0)
            .find(|timing| timing.phase == phase)
            .unwrap()
    };
    assert!(phase("after-fast", "execute").start_at < phase("slow", "execute").end_at.unwrap());
    let output = phase("slow", "store_output");
    let output_end = output.end_at.unwrap();
    assert!(output_end >= output.start_at);
    assert!(phase("merge", "read_inputs").start_at >= output_end);
    assert!(phase("after-fast", "ready").end_at.is_some());
    let items = queue::port_items(&pool, DEFAULT_TENANT_ID, id, "merge", MAIN)
        .await
        .unwrap();
    assert_eq!(items[0]["body"], "after-fast");
    assert_eq!(items[1]["body"], "slow");
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn parallel_failure_fences_siblings(pool: PgPool) {
    use axum::{Router, http::StatusCode, routing::get};
    use tokio::sync::Notify;

    let sibling_started = Arc::new(Notify::new());
    let fixture = Router::new()
        .route(
            "/slow",
            get({
                let started = sibling_started.clone();
                move || async move {
                    started.notify_one();
                    std::future::pending::<&'static str>().await
                }
            }),
        )
        .route(
            "/fast",
            get(move || async move {
                sibling_started.notified().await;
                StatusCode::INTERNAL_SERVER_ERROR
            }),
        );
    let (address, server) = listen_fixture(fixture).await;
    let run = start_parallel(&pool, fork_flow(address)).await;
    let claim = run.claim();
    let id = run.id;
    assert_eq!(execute_parallel(&pool, run).await, Outcome::Finalized);
    server.abort();

    let state = states(&pool, id).await;
    assert_eq!(state["fast"].status, RunStatus::Failed);
    assert_eq!(state["slow"].status, RunStatus::Cancelled);
    assert!(!state.contains_key("after-fast"));
    assert!(!state.contains_key("merge"));
    assert!(
        queue::node_succeeded(&pool, claim, "slow", Default::default())
            .await
            .is_err()
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn parallel_reclaim_reuses_completed_sibling(pool: PgPool) {
    use axum::{Router, routing::get};

    // The fast endpoint is intentionally absent: it must not be called again.
    let fixture = Router::new()
        .route("/slow", get(|| async { "slow" }))
        .route("/after-fast", get(|| async { "after-fast" }));
    let (address, server) = listen_fixture(fixture).await;
    let run = start_parallel(&pool, fork_flow(address)).await;
    let claim = run.claim();
    assert_eq!(
        queue::set_parallel_nodes(&pool, claim, true).await.unwrap(),
        Some(true)
    );
    for (node, items_json) in [
        ("start", r#"[{"order":42}]"#),
        ("fast", r#"[{"body":"fast"}]"#),
    ] {
        queue::node_started(&pool, claim, node).await.unwrap();
        queue::node_succeeded(
            &pool,
            claim,
            node,
            queue::NodeCompletion {
                outputs: &[queue::PortOutput {
                    port: MAIN,
                    items_json,
                    item_count: 1,
                    lineage_json: None,
                }],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    }
    queue::node_started(&pool, claim, "slow").await.unwrap();
    sqlx::query("UPDATE runs SET heartbeat_at = now() - interval '2 minutes' WHERE id = $1")
        .bind(run.id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(queue::requeue_stale(&pool, 60, 3).await.unwrap(), 1);
    let reclaimed = queue::claim_next(&pool, "replacement-worker")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reclaimed.id, run.id);
    assert_eq!(reclaimed.parallel_nodes, Some(true));
    assert_eq!(execute_parallel(&pool, reclaimed).await, Outcome::Succeeded);
    server.abort();

    let state = states(&pool, run.id).await;
    assert_eq!(state["fast"].attempts, 1);
    assert_eq!(state["slow"].attempts, 2);
    assert_eq!(state["merge"].count(MAIN), 2);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn parallel_opt_in_preserves_implicit_cross_branch_order(pool: PgPool) {
    let definition = FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", Value::Null),
            node("reference", "core.noop", Value::Null),
            node(
                "read",
                "core.set",
                json!({"assignments": [{"name": "copied", "value": "{{ $('reference').item.order }}"}]}),
            ),
        ],
        // The ordered stack visits `reference` first even without an edge to `read`.
        edges: vec![Edge::new("start", "read"), Edge::new("start", "reference")],
    };
    let run = start_parallel(&pool, definition).await;
    let id = run.id;
    assert_eq!(execute_parallel(&pool, run).await, Outcome::Succeeded);
    let parallel: bool = sqlx::query_scalar("SELECT parallel_nodes FROM runs WHERE id = $1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!parallel);
    let items = queue::port_items(&pool, DEFAULT_TENANT_ID, id, "read", MAIN)
        .await
        .unwrap();
    assert_eq!(items[0]["copied"], 42);
}

async fn execute(pool: &PgPool, run: queue::ClaimedRun) -> Outcome {
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    run_once(pool, &registry, LIMITS, run).await
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn parser_routes_http_text_and_failed_items(pool: PgPool) {
    use axum::{Router, routing::get};

    let fixture = Router::new()
        .route("/one", get(|| async { "[1,2]" }))
        .route("/bad", get(|| async { "private invalid document" }))
        .route("/two", get(|| async { "null" }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, fixture).await.unwrap() });

    for policy in [OnError::Stop, OnError::Continue, OnError::ErrorOutput] {
        let mut parser = node(
            "parse",
            "core.parseJson",
            json!({"text":"{{ $json.body }}"}),
        );
        parser.settings.on_error = policy;
        let definition = FlowDefinition {
            nodes: vec![
                node("start", "trigger.start", Value::Null),
                node(
                    "http",
                    "core.http",
                    json!({"url": format!("http://{address}/{{{{ $json.path }}}}"), "responseFormat": "text"}),
                ),
                parser,
            ],
            edges: vec![Edge::new("start", "http"), Edge::new("http", "parse")],
        };
        let run = start(
            &pool,
            definition,
            json!([{"path":"one"},{"path":"bad"},{"path":"two"}]),
        )
        .await;
        let id = run.id;
        let outcome = execute(&pool, run).await;
        let main = queue::port_items(&pool, DEFAULT_TENANT_ID, id, "parse", "main")
            .await
            .unwrap();
        let errors = queue::port_items(&pool, DEFAULT_TENANT_ID, id, "parse", "error")
            .await
            .unwrap();
        let source = queue::port_items(&pool, DEFAULT_TENANT_ID, id, "http", "main")
            .await
            .unwrap();
        assert_eq!(source[1]["body"], "private invalid document");
        let parsed = [json!({"parsed":[1,2]}), json!({"parsed":null})];

        match policy {
            OnError::Stop => {
                assert!(
                    matches!(outcome, Outcome::Failed(error) if error.contains("item 1") && !error.contains("private invalid document"))
                );
                assert!(main.is_empty() && errors.is_empty());
            }
            OnError::Continue => {
                assert_eq!(outcome, Outcome::Succeeded);
                assert_eq!(
                    main,
                    [parsed[0].clone(), parsed[1].clone(), source[1].clone()]
                );
                assert!(errors.is_empty());
            }
            OnError::ErrorOutput => {
                assert_eq!(outcome, Outcome::Succeeded);
                assert_eq!(main, parsed);
                assert_eq!(errors.len(), 1);
                assert_eq!(errors[0]["item"], source[1]);
                let error = errors[0]["error"].as_str().unwrap();
                assert!(error.contains("item 1: JSON"));
                assert!(!error.contains("private invalid document"));
            }
        }
    }
    server.abort();
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn document_nodes_convert_and_persist_worker_output(pool: PgPool) {
    let definition = FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", Value::Null),
            node(
                "read-xml",
                "core.parseDocument",
                json!({"format": "xml", "text": "{{ $json.body }}"}),
            ),
            node(
                "write-yaml",
                "core.writeDocument",
                json!({"format": "yaml"}),
            ),
            node(
                "read-yaml",
                "core.parseDocument",
                json!({"format": "yaml", "text": "{{ $json.text }}"}),
            ),
            node("write-xml", "core.writeDocument", json!({"format": "xml"})),
        ],
        edges: vec![
            Edge::new("start", "read-xml"),
            Edge::new("read-xml", "write-yaml"),
            Edge::new("write-yaml", "read-yaml"),
            Edge::new("read-yaml", "write-xml"),
        ],
    };
    let body = "<order><item>042</item><item>A &amp; B</item></order>";
    let run = start(&pool, definition, json!([{"body": body}])).await;
    let id = run.id;

    assert_eq!(execute(&pool, run).await, Outcome::Succeeded);
    let parsed = queue::port_items(&pool, DEFAULT_TENANT_ID, id, "read-xml", MAIN)
        .await
        .unwrap();
    assert_eq!(parsed, [json!({"order": {"item": ["042", "A & B"]}})]);
    let yaml = queue::port_items(&pool, DEFAULT_TENANT_ID, id, "write-yaml", MAIN)
        .await
        .unwrap();
    assert!(yaml[0]["text"].as_str().unwrap().contains("\"042\""));
    let xml = queue::port_items(&pool, DEFAULT_TENANT_ID, id, "write-xml", MAIN)
        .await
        .unwrap();
    assert_eq!(xml, [json!({"text": body})]);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn pinned_data_changes_only_manual_execution(pool: PgPool) {
    let mut definition = branching_flow();
    definition.nodes[0]
        .pin_data
        .insert("main".into(), vec![json!({"age": 20})]);
    let input = json!({"age": 10});
    let manual = start(&pool, definition, input.clone()).await;
    let manual_id = manual.id;
    let flow_id = manual.flow_id;
    assert!(matches!(execute(&pool, manual).await, Outcome::Succeeded));
    assert_eq!(
        queue::port_items(&pool, DEFAULT_TENANT_ID, manual_id, "start", "main")
            .await
            .unwrap(),
        [json!({"age": 20})],
    );
    let triggered_id = queue::enqueue(
        &pool,
        DEFAULT_TENANT_ID,
        flow_id,
        queue::Start::new("webhook", queue::RunMode::Trigger),
        &input,
        None,
    )
    .await
    .unwrap()
    .unwrap();
    let triggered = queue::claim_next(&pool, "test-worker")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(triggered.id, triggered_id);
    assert!(matches!(
        execute(&pool, triggered).await,
        Outcome::Succeeded
    ));
    assert_eq!(
        queue::port_items(&pool, DEFAULT_TENANT_ID, triggered_id, "start", "main")
            .await
            .unwrap(),
        [input],
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn worker_records_the_selected_trigger_only_for_its_current_claim(pool: PgPool) {
    let run = start(&pool, branching_flow(), json!({"age": 20})).await;
    assert!(run.trigger_node.is_none());
    let stale = queue::Claim {
        attempt: run.attempts - 1,
        id: run.id,
    };
    assert!(
        !queue::record_trigger(&pool, DEFAULT_TENANT_ID, stale, "wrong")
            .await
            .unwrap()
    );
    let id = run.id;
    assert_eq!(execute(&pool, run).await, Outcome::Succeeded);
    let recorded = wormation_db::runs::status(&pool, DEFAULT_TENANT_ID, id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(recorded.trigger_node.as_deref(), Some("start"));
}

async fn run_once(
    pool: &PgPool,
    registry: &Registry,
    limits: Limits,
    run: queue::ClaimedRun,
) -> Outcome {
    super::run(
        pool,
        registry,
        limits,
        run,
        &wormation_credentials::NoCredentials,
    )
    .await
    .unwrap()
}

async fn states(pool: &PgPool, run_id: Uuid) -> HashMap<String, queue::NodeState> {
    queue::node_states(pool, DEFAULT_TENANT_ID, run_id)
        .await
        .unwrap()
        .into_iter()
        .map(|s| (s.node_id.clone(), s))
        .collect()
}

fn branching_flow() -> FlowDefinition {
    FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", Value::Null),
            node("check", "core.if", is_adult()),
            node(
                "adult",
                "core.set",
                json!({ "assignments": [{ "name": "kind", "value": "adult" }] }),
            ),
            node(
                "minor",
                "core.set",
                json!({ "assignments": [{ "name": "kind", "value": "minor" }] }),
            ),
            node("merge", "core.merge", json!({ "mode": "append" })),
        ],
        edges: vec![
            Edge::new("start", "check"),
            Edge::new("check", "adult").ports("true", "main"),
            Edge::new("check", "minor").ports("false", "main"),
            Edge::new("adult", "merge").ports("main", "input1"),
            Edge::new("minor", "merge").ports("main", "input2"),
        ],
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn output_priority_changes_the_walk_but_preserves_join_items(pool: PgPool) {
    use wormation_app::flows::{Patch, apply};

    let mut definition = branching_flow();
    definition.nodes[4] = node("merge", "core.noop", Value::Null);
    for edge in &mut definition.edges[3..] {
        edge.to_port = MAIN.into();
    }
    for (first, second) in [("minor", "adult"), ("adult", "minor")] {
        apply(
            &mut String::new(),
            &mut definition,
            vec![Patch::ReorderOutputs {
                node: "check".into(),
                targets: vec![first.into(), second.into()],
            }],
        )
        .unwrap();
        let run = start(&pool, definition.clone(), json!([{"age":20},{"age":9}])).await;
        let id = run.id;
        assert_eq!(execute(&pool, run).await, Outcome::Succeeded);
        let state = states(&pool, id).await;
        assert!(state[first].finished_at.unwrap() <= state[second].started_at);
        let rows = queue::port_items(&pool, DEFAULT_TENANT_ID, id, "merge", MAIN)
            .await
            .unwrap();
        assert_eq!(rows[0]["kind"], "adult");
        assert_eq!(rows[1]["kind"], "minor");
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn disabled_http_forwards_items_and_can_be_reused(pool: PgPool) {
    use wormation_app::runs::{self, Start};

    let tenant = DEFAULT_TENANT_ID;
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let mut definition = number_flow();
    let mut http = node(
        "http",
        "core.http",
        json!({"url":"http://127.0.0.1:1", "authMode":"credential", "credential":Uuid::new_v4()}),
    );
    http.disabled = true;
    http.pin_data
        .insert("main".into(), vec![json!({"amount": 99})]);
    definition.nodes.push(http);
    definition.nodes[1].config = json!({"assignments": [
        {"name":"amount","value":"{{ $json.amount }}","type":"number"},
        {"name":"first","value":"{{ $('http').all()[0].amount }}","type":"number"}
    ]});
    definition.edges = vec![Edge::new("start", "http"), Edge::new("http", "set")];
    let input = json!([{"amount":3}, {"amount":7}]);
    let run = start(&pool, definition.clone(), input.clone()).await;
    let claim = run.claim();
    let flow = run.flow_id;
    assert_eq!(
        super::run(&pool, &registry, LIMITS, run, &UnexpectedCredential)
            .await
            .unwrap(),
        Outcome::Succeeded
    );
    queue::finish(&pool, claim, RunStatus::Succeeded, None)
        .await
        .unwrap();
    let state = states(&pool, claim.id).await;
    assert_eq!(state["http"].status, RunStatus::Skipped);
    assert_eq!(state["http"].attempts, 0);
    assert_eq!(state["http"].count("main"), 2);
    assert_eq!(
        queue::port_items(&pool, tenant, claim.id, "http", "main")
            .await
            .unwrap(),
        input.as_array().unwrap().as_slice()
    );
    let expected = [json!({"amount":3,"first":3}), json!({"amount":7,"first":3})];
    assert_eq!(
        queue::port_items(&pool, tenant, claim.id, "set", "main")
            .await
            .unwrap(),
        expected
    );

    let mut draft = definition.clone();
    draft.nodes[2].disabled = false;
    let partial = Start {
        flow,
        draft: Some(&draft),
        trace_detail: true,
        trigger_node: None,
        target_node: Some("set"),
        stop_before_target: false,
        pinned_input: false,
        reuse_run: Some(claim.id),
        historical: None,
        breakpoint_nodes: &[],
        settings: None,
        input: &Value::Null,
    };
    assert!(matches!(
        runs::start(&pool, &registry, tenant, Start { ..partial }).await,
        Err(wormation_app::Error::Conflict(_))
    ));
    let id = runs::start(
        &pool,
        &registry,
        tenant,
        Start {
            draft: Some(&definition),
            ..partial
        },
    )
    .await
    .unwrap();
    let run = queue::claim_next(&pool, "reuse-worker")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(run.id, id);
    assert_eq!(
        run_once(&pool, &registry, LIMITS, run).await,
        Outcome::Succeeded
    );
    let reused = states(&pool, id).await;
    assert_eq!(reused["http"].finished_at, state["http"].finished_at);
    assert_eq!(
        queue::port_items(&pool, tenant, id, "set", "main")
            .await
            .unwrap(),
        expected
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn pinned_input_cuts_credentials_and_reuses_only_planned_checkpoints(pool: PgPool) {
    use wormation_app::runs::{self, Start};
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let tenant = DEFAULT_TENANT_ID;
    let flow = start(&pool, number_flow(), json!({})).await;
    queue::finish(&pool, flow.claim(), RunStatus::Succeeded, None)
        .await
        .unwrap();
    let mut graph = number_flow();
    let mut source = node("p", "core.noop", json!({}));
    source
        .pin_data
        .insert("main".into(), vec![json!({"amount":42})]);
    graph.nodes.extend([
        node(
            "fetch",
            "core.http",
            json!({"url":"https://unused.invalid","authMode":"credential","credential":Uuid::new_v4()}),
        ),
        source,
        node("later", "core.noop", json!({})),
    ]);
    graph.edges = vec![
        Edge::new("start", "fetch"),
        Edge::new("fetch", "p"),
        Edge::new("p", "set"),
        Edge::new("set", "later"),
    ];
    let request = Start {
        flow: flow.flow_id,
        draft: Some(&graph),
        trace_detail: false,
        trigger_node: Some("start"),
        target_node: Some("set"),
        stop_before_target: false,
        pinned_input: true,
        reuse_run: None,
        historical: None,
        breakpoint_nodes: &[],
        settings: None,
        input: &Value::Null,
    };
    assert!(matches!(
        runs::start(&pool, &registry, tenant, Start { ..request }).await,
        Err(wormation_app::Error::Conflict(_))
    ));
    sqlx::query("INSERT INTO worker_registrations (instance_id,worker_id,version,build_commit,last_seen_at,credential_key_id,node_capabilities) VALUES (gen_random_uuid(),'pin-test','1','test',now(),'',ARRAY[$1])")
        .bind(wormation_engine::PIN_INPUT_CAPABILITY).execute(&pool).await.unwrap();
    let mut indirect = graph.clone();
    let mut invalid = graph.clone();
    invalid.nodes[1].config =
        json!({"assignments":[{"name":"amount","value":"{{ $('fetch').all()[0].amount }}"}]});
    let failure = runs::start(
        &pool,
        &registry,
        tenant,
        Start {
            draft: Some(&invalid),
            ..request
        },
    )
    .await
    .unwrap_err();
    assert!(
        failure
            .to_string()
            .contains("`fetch` is unavailable behind a pin"),
        "{failure}"
    );
    indirect.nodes.push(node("live", "core.noop", json!({})));
    indirect.edges[2] = Edge::new("p", "live");
    indirect.edges.push(Edge::new("live", "set"));
    assert!(
        runs::start(
            &pool,
            &registry,
            tenant,
            Start {
                draft: Some(&indirect),
                ..request
            }
        )
        .await
        .is_err()
    );
    let mut reuse = None;
    for (definition, before) in [(&graph, false), (&indirect, true), (&indirect, false)] {
        let id = runs::start(
            &pool,
            &registry,
            tenant,
            Start {
                draft: Some(definition),
                stop_before_target: before,
                pinned_input: definition == &graph,
                reuse_run: reuse,
                ..request
            },
        )
        .await
        .unwrap();
        let run = queue::claim_next(&pool, "pin-test").await.unwrap().unwrap();
        assert!(run.pinned_input);
        let claim = run.claim();
        assert_eq!(
            run_once(&pool, &registry, LIMITS, run).await,
            Outcome::Succeeded
        );
        queue::finish(&pool, claim, RunStatus::Succeeded, None)
            .await
            .unwrap();
        let state = states(&pool, id).await;
        assert!(
            !state.contains_key("start")
                && !state.contains_key("fetch")
                && !state.contains_key("later")
        );
        assert_eq!(state.contains_key("set"), !before);
        assert_eq!(state.contains_key("live"), definition == &indirect);
        if before {
            reuse = Some(id);
        } else {
            assert_eq!(
                queue::port_items(&pool, tenant, id, "set", "main")
                    .await
                    .unwrap()[0]["amount"],
                42
            );
        }
        assert!(
            queue::node_states(&pool, Uuid::new_v4(), id)
                .await
                .unwrap()
                .is_empty()
        );
    }

    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let fixture = axum::Router::new().route(
        "/",
        axum::routing::get(move || async move {
            counter.fetch_add(1, Ordering::SeqCst);
            "{}"
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, fixture).await.unwrap() });
    let mut mixed = graph.clone();
    mixed.nodes[2].config = json!({"url": format!("http://{address}/")});
    for expected in [0, 1] {
        if expected == 1 {
            mixed.edges.push(Edge::new("fetch", "set"));
        }
        let id = runs::start(
            &pool,
            &registry,
            tenant,
            Start {
                draft: Some(&mixed),
                pinned_input: false,
                stop_before_target: true,
                ..request
            },
        )
        .await
        .unwrap();
        let run = queue::claim_next(&pool, "pin-test").await.unwrap().unwrap();
        assert_eq!(
            run_once(&pool, &registry, LIMITS, run).await,
            Outcome::Succeeded
        );
        sqlx::query("UPDATE runs SET heartbeat_at=now()-interval '100 seconds' WHERE tenant_id=$1 AND id=$2")
            .bind(tenant).bind(id).execute(&pool).await.unwrap();
        assert_eq!(queue::requeue_stale(&pool, 60, 10).await.unwrap(), 1);
        let resumed = queue::claim_next(&pool, "pin-reclaim")
            .await
            .unwrap()
            .unwrap();
        let claim = resumed.claim();
        assert_eq!(
            run_once(&pool, &registry, LIMITS, resumed).await,
            Outcome::Succeeded
        );
        queue::finish(&pool, claim, RunStatus::Succeeded, None)
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), expected);
    }
    server.abort();
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn loads_input_before_target_and_reuses_it_to_test_only_the_target(pool: PgPool) {
    use wormation_app::runs::{self, Side, Start};
    use wormation_db::retention::FlowSettings;

    let tenant = DEFAULT_TENANT_ID;
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let mut definition = number_flow();
    definition
        .nodes
        .push(node("after", "core.noop", Value::Null));
    definition
        .nodes
        .push(node("unrelated", "core.noop", Value::Null));
    definition.edges.push(Edge::new("set", "after"));
    definition
        .nodes
        .insert(0, node("other-start", "trigger.start", Value::Null));
    definition.edges.push(Edge::new("other-start", "unrelated"));
    let flow = start(&pool, definition.clone(), json!({})).await;
    queue::finish(&pool, flow.claim(), RunStatus::Succeeded, None)
        .await
        .unwrap();
    let input = json!({"lines": [{"price": 4}, {"price": 7}]});
    let mut incomplete = definition.clone();
    let invalid_target = node("set", "core.merge", json!({"inputCount": 100}));
    *incomplete
        .nodes
        .iter_mut()
        .find(|node| node.id == "set")
        .unwrap() = invalid_target;
    let target_edge = incomplete
        .edges
        .iter_mut()
        .find(|edge| edge.to == "set")
        .unwrap();
    target_edge.to_port = "input1".into();
    let settings = FlowSettings {
        parallel_nodes: true,
        ..FlowSettings::default()
    };
    let request = Start {
        flow: flow.flow_id,
        draft: Some(&incomplete),
        trace_detail: true,
        trigger_node: None,
        target_node: Some("set"),
        stop_before_target: true,
        pinned_input: false,
        reuse_run: None,
        historical: None,
        breakpoint_nodes: &[],
        settings: Some(&settings),
        input: &input,
    };
    let id = runs::start(&pool, &registry, tenant, Start { ..request })
        .await
        .unwrap();
    let run = queue::claim_next(&pool, "input-worker")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(run.id, id);
    assert!(run.stop_before_target);
    assert_eq!(run.trigger_node.as_deref(), Some("start"));
    assert_eq!(
        run_once(&pool, &registry, LIMITS, run).await,
        Outcome::Succeeded
    );
    let upstream = states(&pool, id).await;
    assert_eq!(upstream.keys().cloned().collect::<Vec<_>>(), ["start"]);
    let input_page = runs::node_data(
        &pool,
        &registry,
        tenant,
        runs::Page {
            run: id,
            node: "set",
            side: Side::Input,
            source: "start",
            port: "main",
            offset: 0,
            limit: 1,
            max_item_bytes: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(input_page.items, json!([input]));
    assert!(input_page.node_state.is_none());

    // Load input again with the same wiring that the target will use when tested.
    let id = runs::start(
        &pool,
        &registry,
        tenant,
        Start {
            draft: Some(&definition),
            ..request
        },
    )
    .await
    .unwrap();
    let run = queue::claim_next(&pool, "input-worker")
        .await
        .unwrap()
        .unwrap();
    let claim = run.claim();
    assert_eq!(
        run_once(&pool, &registry, LIMITS, run).await,
        Outcome::Succeeded
    );
    queue::finish(&pool, claim, RunStatus::Succeeded, None)
        .await
        .unwrap();
    definition
        .nodes
        .iter_mut()
        .find(|node| node.id == "set")
        .unwrap()
        .config = json!({"assignments": [
        {"name": "total", "value": "{{ sum(mapBy($json.lines, $value.price)) }}", "type": "number"}
    ]});
    let test = runs::start(
        &pool,
        &registry,
        tenant,
        Start {
            draft: Some(&definition),
            trigger_node: Some("start"),
            reuse_run: Some(id),
            stop_before_target: false,
            ..request
        },
    )
    .await
    .unwrap();
    let run = queue::claim_next(&pool, "target-worker")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(run.id, test);
    assert_eq!(
        run_once(&pool, &registry, LIMITS, run).await,
        Outcome::Succeeded
    );
    let tested = states(&pool, test).await;
    assert_eq!(tested["start"].reused_from, Some(id));
    assert!(!tested.contains_key("after") && !tested.contains_key("unrelated"));
    let output = queue::port_items(&pool, tenant, test, "set", "main")
        .await
        .unwrap();
    assert_eq!(output[0]["total"].as_f64(), Some(11.0));
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn disabled_branches_choose_one_route_and_merge_in_input_order(pool: PgPool) {
    let mut definition = branching_flow();
    definition.nodes[1].disabled = true;
    definition.nodes[1].settings.on_error = OnError::Continue;
    definition.nodes[3].disabled = true;
    definition.nodes[4].disabled = true;
    definition
        .nodes
        .push(node("fanout", "core.noop", Value::Null));
    definition
        .nodes
        .push(node("after", "core.noop", Value::Null));
    definition
        .nodes
        .push(node("switch", "core.switch", json!({"rules":[{}, {}]})));
    definition.nodes[7].disabled = true;
    definition
        .edges
        .push(Edge::new("check", "fanout").ports("true", "main"));
    definition
        .edges
        .push(Edge::new("fanout", "merge").ports("main", "input2"));
    definition.edges.push(Edge::new("merge", "switch"));
    definition
        .edges
        .push(Edge::new("switch", "after").ports("1", "main"));
    definition
        .edges
        .retain(|edge| !(edge.from == "minor" && edge.to == "merge"));
    definition.edges.reverse();
    let run = start(&pool, definition, json!([{"age": 20}, {"age": 9}])).await;
    let id = run.id;
    assert_eq!(execute(&pool, run).await, Outcome::Succeeded);
    let state = states(&pool, id).await;
    assert_eq!(state["check"].status, RunStatus::Skipped);
    assert_eq!(state["check"].count("true"), 2);
    assert_eq!(state["minor"].status, RunStatus::Skipped);
    assert_eq!(state["minor"].attempts, 0);
    assert!(state["minor"].item_counts.0.is_empty());
    assert_eq!(state["merge"].status, RunStatus::Skipped);
    let expected = [
        json!({"age":20,"kind":"adult"}),
        json!({"age":9,"kind":"adult"}),
        json!({"age":20}),
        json!({"age":9}),
    ];
    assert_eq!(
        queue::port_items(&pool, DEFAULT_TENANT_ID, id, "switch", "0")
            .await
            .unwrap(),
        expected
    );
    assert_eq!(state["after"].status, RunStatus::Skipped);
    assert!(state["after"].item_counts.0.is_empty());
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn routes_items_and_skips_empty_branches(pool: PgPool) {
    let mut definition = branching_flow();
    definition.nodes.extend([
        node(
            "adult_metrics",
            "core.computeMetrics",
            json!({"valueField":"age"}),
        ),
        node(
            "minor_metrics",
            "core.computeMetrics",
            json!({"valueField":"age"}),
        ),
    ]);
    definition.edges.extend([
        Edge::new("check", "adult_metrics").ports("true", "main"),
        Edge::new("check", "minor_metrics").ports("false", "main"),
    ]);
    let run = start(&pool, definition, json!([{ "age": 20 }, { "age": 40 }])).await;
    let run_id = run.id;
    assert_eq!(execute(&pool, run).await, Outcome::Succeeded);

    let s = states(&pool, run_id).await;
    assert_eq!(s["check"].count("true"), 2);
    assert_eq!(s["check"].count("false"), 0);
    assert_eq!(s["minor"].status, RunStatus::Skipped);
    assert_eq!(s["minor_metrics"].status, RunStatus::Skipped);
    assert_eq!(
        queue::port_items(&pool, DEFAULT_TENANT_ID, run_id, "adult_metrics", "main")
            .await
            .unwrap(),
        [json!({"count":2,"numericCount":2,"sum":60.0,"average":30.0,"min":20.0,"max":40.0})]
    );
    assert_eq!(s["merge"].status, RunStatus::Succeeded);
    let merged = queue::port_items(&pool, DEFAULT_TENANT_ID, run_id, "merge", "main")
        .await
        .unwrap();
    assert_eq!(
        merged,
        vec![
            json!({ "age": 20, "kind": "adult" }),
            json!({ "age": 40, "kind": "adult" })
        ]
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn merges_both_branches(pool: PgPool) {
    let run = start(
        &pool,
        branching_flow(),
        json!([{ "age": 20 }, { "age": 9 }]),
    )
    .await;
    let run_id = run.id;
    assert_eq!(execute(&pool, run).await, Outcome::Succeeded);
    let merged = queue::port_items(&pool, DEFAULT_TENANT_ID, run_id, "merge", "main")
        .await
        .unwrap();
    assert_eq!(merged.len(), 2);
    assert_eq!(merged[1]["kind"], "minor");

    // Paged reads for the editor.
    let (total, page) = wormation_db::runs::output_page(
        &pool,
        DEFAULT_TENANT_ID,
        run_id,
        "merge",
        "main",
        wormation_db::runs::OutputPage {
            offset: 1,
            limit: 10,
            max_item_bytes: None,
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(total, 2);
    assert_eq!(page, json!([{ "age": 9, "kind": "minor" }]));
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn resumes_without_rerunning_finished_nodes(pool: PgPool) {
    let run = start(&pool, branching_flow(), json!({ "age": 30 })).await;
    let run_id = run.id;
    assert_eq!(execute(&pool, run).await, Outcome::Succeeded);
    let before = states(&pool, run_id).await;
    let expected = queue::port_items(&pool, DEFAULT_TENANT_ID, run_id, "merge", "main")
        .await
        .unwrap();

    // Simulate a crash before `merge` finished.
    sqlx::query("DELETE FROM node_runs WHERE run_id = $1 AND node_id = 'merge'")
        .bind(run_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE runs SET heartbeat_at = now() - interval '2 minutes' WHERE id = $1")
        .bind(run_id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(queue::requeue_stale(&pool, 60, 3).await.unwrap(), 1);
    let claimed = queue::claim_next(&pool, "replacement-worker")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claimed.id, run_id);
    assert_eq!(execute(&pool, claimed).await, Outcome::Succeeded);
    let after = states(&pool, run_id).await;
    assert_eq!(after["check"].started_at, before["check"].started_at);
    assert_eq!(after["merge"].status, RunStatus::Succeeded);
    assert_eq!(
        queue::port_items(&pool, DEFAULT_TENANT_ID, run_id, "merge", "main")
            .await
            .unwrap(),
        expected,
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn wait_suspends_and_resumes(pool: PgPool) {
    let mut bypass = node("bypass", "core.noop", Value::Null);
    bypass.disabled = true;
    let flow = FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", Value::Null),
            bypass,
            node(
                "wait",
                "core.wait",
                json!({ "amount": 5, "unit": "minutes" }),
            ),
            node("after", "core.noop", Value::Null),
        ],
        edges: vec![
            Edge::new("start", "bypass"),
            Edge::new("bypass", "wait"),
            Edge::new("wait", "after"),
        ],
    };
    let run = start(&pool, flow, json!({ "x": 1 })).await;
    let run_id = run.id;
    assert_eq!(execute(&pool, run).await, Outcome::Suspended);
    assert_eq!(
        states(&pool, run_id).await["wait"].status,
        RunStatus::Waiting
    );
    assert!(
        queue::claim_next(&pool, "w").await.unwrap().is_none(),
        "not due yet"
    );

    sqlx::query("UPDATE runs SET run_after = now() WHERE id = $1")
        .bind(run_id)
        .execute(&pool)
        .await
        .unwrap();
    let again = queue::claim_next(&pool, "w").await.unwrap().unwrap();
    assert_eq!(again.id, run_id);
    assert_eq!(execute(&pool, again).await, Outcome::Succeeded);
    let (trace, _) = wormation_db::trace::read(&pool, DEFAULT_TENANT_ID, run_id)
        .await
        .unwrap();
    let timed_wait: Vec<_> = trace
        .iter()
        .filter(|segment| segment.node_id == "wait")
        .flat_map(|segment| {
            segment
                .phases
                .0
                .iter()
                .map(|phase| (segment.claim, segment.attempt, phase))
        })
        .filter(|(_, _, phase)| phase.phase == "wait")
        .collect();
    assert_eq!(timed_wait.len(), 1);
    let (claim, attempt, wait) = timed_wait[0];
    assert_eq!((claim, attempt), (1, 1));
    assert!(wait.end_at.unwrap() >= wait.start_at && wait.eligible_at.is_some());
    assert!(
        trace
            .iter()
            .any(|segment| segment.node_id == "wait" && segment.claim == 2 && segment.attempt == 1)
    );
    assert_eq!(
        queue::port_items(&pool, DEFAULT_TENANT_ID, run_id, "after", "main")
            .await
            .unwrap(),
        vec![json!({ "x": 1 })]
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn stops_when_cancelled(pool: PgPool) {
    let run = start(&pool, branching_flow(), json!({ "age": 1 })).await;
    let run_id = run.id;
    wormation_db::runs::request_cancel(&pool, DEFAULT_TENANT_ID, run_id)
        .await
        .unwrap();
    assert_eq!(execute(&pool, run).await, Outcome::Cancelled);
    assert!(states(&pool, run_id).await.is_empty());
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn fails_oversized_outputs(pool: PgPool) {
    let run = start(
        &pool,
        branching_flow(),
        json!([{ "age": 20, "blob": "x".repeat(200) }]),
    )
    .await;
    let run_id = run.id;
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let tiny = Limits {
        max_node_output_bytes: 100,
        ..LIMITS
    };
    let Outcome::Failed(msg) = run_once(&pool, &registry, tiny, run).await else {
        panic!("expected failure")
    };
    assert!(msg.contains("larger than the limit"), "{msg}");
    let s = states(&pool, run_id).await;
    assert_eq!(s["start"].status, RunStatus::Failed);
}

fn number_flow() -> FlowDefinition {
    let set = node(
        "set",
        "core.set",
        json!({"assignments": [{"name": "amount", "value": "{{ $json.amount }}", "type": "number"}]}),
    );
    FlowDefinition {
        nodes: vec![node("start", "trigger.start", Value::Null), set],
        edges: vec![Edge::new("start", "set")],
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn routes_only_failing_items_and_counts_inline_retries(pool: PgPool) {
    let mut definition = number_flow();
    definition.nodes[1].settings.on_error = OnError::ErrorOutput;
    definition.nodes[1].settings.retry = Some(Retry {
        max_attempts: 2,
        delay_ms: 0,
        ..Retry::default()
    });
    definition
        .nodes
        .push(node("handle", "core.noop", Value::Null));
    definition
        .edges
        .push(Edge::new("set", "handle").ports("error", "main"));
    let run = start(
        &pool,
        definition,
        json!([{"amount": "5"}, {"amount": "bad"}]),
    )
    .await;
    let id = run.id;
    assert_eq!(execute(&pool, run).await, Outcome::Succeeded);
    let state = states(&pool, id).await;
    assert_eq!(state["set"].attempts, 2);
    assert_eq!(state["set"].error_count, 1);
    assert_eq!(state["set"].status, RunStatus::Succeeded);
    assert_eq!(
        queue::port_items(&pool, DEFAULT_TENANT_ID, id, "set", "main")
            .await
            .unwrap(),
        [json!({"amount": 5.0})]
    );
    let errors = queue::port_items(&pool, DEFAULT_TENANT_ID, id, "handle", "main")
        .await
        .unwrap();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0]["item"], json!({"amount": "bad"}));
    assert!(errors[0]["error"].as_str().unwrap().contains("item 1"));
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn parks_long_retry_and_fences_old_claim(pool: PgPool) {
    let mut definition = number_flow();
    definition.nodes[1].settings.retry = Some(Retry {
        max_attempts: 2,
        delay_ms: 6000,
        ..Retry::default()
    });
    let run = start(&pool, definition, json!({"amount": "bad"})).await;
    let claim = run.claim();
    assert_eq!(execute(&pool, run).await, Outcome::Suspended);
    let state = states(&pool, claim.id).await;
    assert_eq!(state["set"].attempts, 1);
    assert!(state["set"].retry_at.is_some());
    assert!(queue::claim_next(&pool, "second").await.unwrap().is_none());
    sqlx::query("UPDATE runs SET run_after = now() WHERE id = $1")
        .bind(claim.id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE node_runs SET retry_at = now() WHERE run_id = $1 AND node_id = 'set'")
        .bind(claim.id)
        .execute(&pool)
        .await
        .unwrap();
    let second = queue::claim_next(&pool, "second").await.unwrap().unwrap();
    queue::finish(&pool, claim, RunStatus::Succeeded, None)
        .await
        .unwrap();
    assert!(queue::node_started(&pool, claim, "set").await.is_err());
    assert!(matches!(execute(&pool, second).await, Outcome::Failed(_)));
    let state = states(&pool, claim.id).await;
    assert_eq!(state["start"].attempts, 1);
    assert_eq!(state["set"].attempts, 2);
    assert_eq!(state["set"].status, RunStatus::Failed);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn enforces_node_timeout_in_flight_and_run_timeout_across_waits(pool: PgPool) {
    let wait = |amount| FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", Value::Null),
            node("wait", "core.wait", json!({"amount": amount})),
        ],
        edges: vec![Edge::new("start", "wait")],
    };
    let mut definition = wait(1);
    definition.nodes[1].settings.timeout_ms = Some(20);
    let run = start(&pool, definition, json!({})).await;
    assert_eq!(
        execute(&pool, run).await,
        node_failed("wait", "node exceeded its timeout")
    );
    let mut run = start(&pool, wait(30), json!({})).await;
    run.settings.0.timeout_ms = Some(5000);
    let claim = run.claim();
    let deadline = run.started_at + chrono::Duration::seconds(5);
    assert_eq!(execute(&pool, run).await, Outcome::Suspended);
    let state = states(&pool, claim.id).await;
    assert_eq!(state["wait"].resume_at, Some(deadline));
    sqlx::query("UPDATE runs SET run_after = now(), started_at = now() - interval '1 minute', settings = '{\"timeout_ms\": 5000}' WHERE id = $1")
        .bind(claim.id).execute(&pool).await.unwrap();
    let resumed = queue::claim_next(&pool, "after-timeout")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        execute(&pool, resumed).await,
        Outcome::Failed(RUN_TIMEOUT.into())
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn dispatches_error_flow_once_and_copies_outputs_for_retry(pool: PgPool) {
    use wormation_app::runs::{self, Start};
    use wormation_db::retention::FlowSettings;

    let tenant = DEFAULT_TENANT_ID;
    let error = FlowDefinition {
        nodes: vec![node("error", "trigger.error", Value::Null)],
        edges: vec![],
    };
    let mut definition = number_flow();
    let mut bypass = node("bypass", "core.noop", Value::Null);
    bypass.disabled = true;
    definition.nodes.push(bypass);
    definition.edges = vec![Edge::new("start", "bypass"), Edge::new("bypass", "set")];
    let mut original = start(&pool, definition, json!({"amount": "bad"})).await;
    let target = flows::save(
        &pool,
        tenant,
        flows::Save {
            id: None,
            name: "Error receiver",
            definition: &error,
            enabled: true,
            settings: None,
            credentials: &[],
            registrations: &[],
        },
    )
    .await
    .unwrap()
    .unwrap();
    let settings = FlowSettings {
        error_flow_id: Some(target.id),
        ..Default::default()
    };
    flows::validate_error_flow(&pool, tenant, Some(original.flow_id), Some(&settings))
        .await
        .unwrap();
    sqlx::query("UPDATE runs SET settings = $2 WHERE id = $1")
        .bind(original.id)
        .bind(sqlx::types::Json(&settings))
        .execute(&pool)
        .await
        .unwrap();
    original.settings.0 = settings.clone();
    let flow = original.flow_id;
    let mut input_draft = original.definition.0.clone();
    input_draft
        .nodes
        .push(node("after", "core.noop", Value::Null));
    input_draft.edges.push(Edge::new("set", "after"));
    let claim = original.claim();
    let Outcome::Failed(message) = execute(&pool, original).await else {
        panic!("expected failed node")
    };
    let (a, b) = tokio::join!(
        queue::finish(&pool, claim, RunStatus::Failed, Some(&message)),
        queue::finish(&pool, claim, RunStatus::Failed, Some(&message)),
    );
    a.unwrap();
    b.unwrap();
    let receiver = queue::claim_next(&pool, "error-worker")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(receiver.flow_id, target.id);
    assert_eq!(receiver.input.0["failedNode"], "set");
    assert_eq!(receiver.input.0["run"], claim.id.to_string());
    assert!(
        queue::claim_next(&pool, "unexpected")
            .await
            .unwrap()
            .is_none()
    );
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let partial = runs::start(
        &pool,
        &registry,
        tenant,
        Start {
            flow,
            draft: Some(&input_draft),
            trace_detail: false,
            trigger_node: None,
            target_node: Some("after"),
            stop_before_target: true,
            pinned_input: false,
            reuse_run: None,
            historical: None,
            breakpoint_nodes: &[],
            settings: Some(&settings),
            input: &json!({"amount": "bad"}),
        },
    )
    .await
    .unwrap();
    let run = queue::claim_next(&pool, "input-worker")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(run.id, partial);
    let input_claim = run.claim();
    let Outcome::Failed(message) = execute(&pool, run).await else {
        panic!("expected failed upstream node")
    };
    queue::finish(&pool, input_claim, RunStatus::Failed, Some(&message))
        .await
        .unwrap();
    assert!(
        queue::claim_next(&pool, "unexpected-error-run")
            .await
            .unwrap()
            .is_none()
    );
    let test = runs::start(
        &pool,
        &registry,
        tenant,
        Start {
            flow,
            draft: Some(&input_draft),
            trace_detail: false,
            trigger_node: None,
            target_node: None,
            stop_before_target: false,
            pinned_input: false,
            reuse_run: None,
            historical: Some(runs::HistoricalSource {
                run: claim.id,
                node: "set",
                mode: runs::HistoricalMode::TestNode,
            }),
            breakpoint_nodes: &[],
            settings: Some(&settings),
            input: &Value::Null,
        },
    )
    .await
    .unwrap();
    let run = queue::claim_next(&pool, "recorded-test-worker")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(run.id, test);
    let test_claim = run.claim();
    let Outcome::Failed(message) = execute(&pool, run).await else {
        panic!("expected failed test node")
    };
    queue::finish(&pool, test_claim, RunStatus::Failed, Some(&message))
        .await
        .unwrap();
    assert!(
        queue::claim_next(&pool, "unexpected-error-run")
            .await
            .unwrap()
            .is_none()
    );
    assert!(matches!(
        queue::retry(&pool, tenant, test, false, false)
            .await
            .unwrap(),
        queue::RetryResult::HistoricalSource,
    ));
    assert!(matches!(
        queue::retry(&pool, tenant, partial, false, true)
            .await
            .unwrap(),
        queue::RetryResult::ChangedDefinition,
    ));
    let queue::RetryResult::Queued(retry) = queue::retry(&pool, tenant, partial, true, false)
        .await
        .unwrap()
    else {
        panic!("expected queued input retry")
    };
    let run = queue::claim_next(&pool, "retry-input-worker")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(run.id, retry);
    assert!(run.stop_before_target);
    assert_eq!(run.stop_node.as_deref(), Some("after"));
    assert!(!states(&pool, retry).await.contains_key("after"));

    let queue::RetryResult::Queued(id) = queue::retry(&pool, tenant, claim.id, true, false)
        .await
        .unwrap()
    else {
        panic!("expected queued retry")
    };
    let copied = states(&pool, id).await;
    assert_eq!(copied.len(), 2);
    assert_eq!(copied["start"].status, RunStatus::Succeeded);
    assert_eq!(copied["bypass"].status, RunStatus::Skipped);
    assert_eq!(
        queue::port_items(&pool, tenant, id, "bypass", "main")
            .await
            .unwrap(),
        [json!({"amount": "bad"})]
    );
}
