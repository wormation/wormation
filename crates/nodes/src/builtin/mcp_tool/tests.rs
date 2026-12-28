use std::sync::{Arc, Mutex};

use axum::{
    Json, Router,
    body::Body,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use wormation_credentials::{CredentialResolver, ResolveError, Resolved, SecretFields};

use super::*;
use crate::{ItemError, builtin::test_support::ctx};

const TOKEN: &str = "fixture-secret";

#[derive(Default)]
struct Log {
    connections: usize,
    calls: Vec<Value>,
}

type Shared = Arc<Mutex<Log>>;

async fn fixture(
    State(log): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    assert_eq!(headers["authorization"], format!("Bearer {TOKEN}"));
    let reply = |result: Value| {
        let mut result = result;
        result["resultType"] = json!("complete");
        Json(json!({"jsonrpc":"2.0","id":body["id"],"result":result})).into_response()
    };
    match body["method"].as_str().unwrap() {
        "server/discover" => {
            log.lock().unwrap().connections += 1;
            reply(
                json!({"supportedVersions":["2026-07-28"],"capabilities":{"tools":{}},
                "ttlMs":0,"cacheScope":"private"}),
            )
        }
        "tools/call" => {
            let arguments = body["params"]["arguments"].clone();
            log.lock().unwrap().calls.push(arguments.clone());
            let text = json!([{"type":"text","text":"found"}]);
            match arguments["mode"].as_str().unwrap_or("object") {
                "object" => {
                    reply(json!({"content":text,"structuredContent":{"id":arguments["id"]}}))
                }
                "array" => reply(json!({"content":text,"structuredContent":[{"a":1},2]})),
                "scalar" => reply(json!({"content":text,"structuredContent":7})),
                "text" => reply(json!({"content":text})),
                "secret" => reply(
                    json!({"content":[{"type":"text","text":TOKEN}],"structuredContent":{"echo":TOKEN}}),
                ),
                "error" => reply(json!({"isError":true,"content":[
                    {"type":"text","text":format!("No ticket for {TOKEN} {}", "ä".repeat(2000))}]})),
                "rejected" => Json(json!({"jsonrpc":"2.0","id":body["id"],
                    "error":{"code":-32602,"message":format!("bad {TOKEN}")}}))
                .into_response(),
                "large" => reply(
                    json!({"content":[],"structuredContent":{"text":"x".repeat(MAX_RESULT_BYTES)}}),
                ),
                "wide" => reply(
                    json!({"content":[],"structuredContent":{"text":"x".repeat(1000 * 1024)}}),
                ),
                "large-stream" => {
                    let event = json!({"jsonrpc":"2.0","id":body["id"],"result":{"resultType":"complete",
                        "content":[],"structuredContent":{"text":"x".repeat(MAX_RESULT_BYTES)}}});
                    (
                        [("content-type", "text/event-stream")],
                        format!("data: {event}\n\n"),
                    )
                        .into_response()
                }
                "slow" => {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    reply(json!({"content":text}))
                }
                "input" => Json(json!({"jsonrpc":"2.0","id":body["id"],"result":{
                    "resultType":"input_required","requestState":"next"}}))
                .into_response(),
                "dropped" => {
                    // The call is recorded, then the body breaks off.
                    let body = futures_util::stream::iter([
                        Ok(&b"{\"jsonrpc\":"[..]),
                        Err(std::io::Error::other("connection lost")),
                    ]);
                    (
                        [("content-type", "application/json")],
                        Body::from_stream(body),
                    )
                        .into_response()
                }
                mode => panic!("unexpected mode {mode}"),
            }
        }
        method if method.starts_with("notifications/") => StatusCode::ACCEPTED.into_response(),
        method => panic!("unexpected {method}"),
    }
}

struct Server(String);

#[async_trait]
impl CredentialResolver for Server {
    async fn resolve(&self, _: uuid::Uuid) -> Result<Resolved, ResolveError> {
        Ok(Resolved {
            kind: "mcpServer".into(),
            public: [("baseUrl".into(), self.0.clone())].into(),
            secrets: SecretFields::from_strings([("token".into(), TOKEN.into())].into()),
        })
    }
}

async fn server() -> (Server, Shared) {
    let log = Shared::default();
    let app = Router::new()
        .route("/", post(fixture))
        .with_state(log.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (Server(url), log)
}

fn config(raw: bool) -> Value {
    json!({
        "credential": uuid::Uuid::nil(),
        "tool": {"name":"lookup","description":"Find a ticket","schema":{
            "type":"object","properties":{"id":{"type":"integer"},"mode":{"type":"string"}},
            "required":["id"],"additionalProperties":false}},
        "arguments": "{\"id\":\"{{ $json.id }}\",\"mode\":\"{{ $json.mode }}\"}",
        "timeoutSeconds": 1,
        "useRawData": raw,
    })
}

async fn run(
    server: &Server,
    config: &Value,
    items: Vec<Value>,
    collect: bool,
) -> Result<(Items, Vec<ItemError>), NodeError> {
    let mut context = ctx(config, items);
    context.credentials = server;
    context.collect_item_errors = collect;
    Ok(
        match McpToolCall::new(&HttpOptions::default())
            .execute(context)
            .await?
        {
            NodeResult::Output(mut ports) => (ports.remove(MAIN).unwrap(), Vec::new()),
            NodeResult::OutputWithErrors { mut output, errors } => {
                (output.remove(MAIN).unwrap(), errors)
            }
            other => panic!("unexpected {other:?}"),
        },
    )
}

fn item(id: u32, mode: &str) -> Value {
    json!({"id":id,"mode":mode})
}

#[tokio::test]
async fn agent_handles_large_responses_without_replaying_calls() {
    let (server, log) = server().await;
    let credential = server.resolve(uuid::Uuid::nil()).await.unwrap();
    let network = HttpOptions::default();
    let call = |mode: &str| {
        json!({
            "name":"lookup", "schema":{"type":"object"}, "arguments":{"mode":mode}
        })
    };
    let result = mcp::try_mcp_tool(&network, &credential, &call("wide"))
        .await
        .unwrap();
    assert_eq!(result["keys"], json!(["text"]));
    for (mode, expected) in [
        ("large", "lookup: MCP tool result exceeds 1024 KiB"),
        ("dropped", "lookup: MCP outcome unknown"),
    ] {
        let error = mcp::try_mcp_tool(&network, &credential, &call(mode))
            .await
            .unwrap_err();
        assert!(error.contains(expected), "{error}");
    }
    assert_eq!(log.lock().unwrap().calls.len(), 3);
}

#[tokio::test]
async fn calls_once_per_item_in_order_over_one_connection() {
    let (server, log) = server().await;
    let items = (1..=3).map(|id| item(id, "object")).collect();
    let (output, _) = run(&server, &config(false), items, false).await.unwrap();
    assert_eq!(output, [json!({"id":1}), json!({"id":2}), json!({"id":3})]);
    let log = log.lock().unwrap();
    assert_eq!(log.connections, 1);
    let ids: Vec<_> = log.calls.iter().map(|call| call["id"].clone()).collect();
    assert_eq!(ids, [1, 2, 3]);
}

#[tokio::test]
async fn maps_structured_text_and_raw_results() {
    let (server, _) = server().await;
    let text = json!([{"type":"text","text":"found"}]);
    let items = vec![
        item(1, "array"),
        item(2, "scalar"),
        item(3, "text"),
        item(4, "secret"),
    ];
    let (output, _) = run(&server, &config(false), items, false).await.unwrap();
    assert_eq!(
        output,
        [
            json!({"a":1}),
            json!({"value":2}),
            json!({"value":7}),
            json!({"content":text}),
            json!({"echo":"[redacted]"}),
        ]
    );
    let items = vec![item(1, "array"), item(2, "text")];
    let (output, _) = run(&server, &config(true), items, false).await.unwrap();
    assert_eq!(
        output,
        [
            json!({"content":text,"structuredContent":[{"a":1},2]}),
            json!({"content":text,"structuredContent":null}),
        ]
    );
}

#[tokio::test]
async fn failures_belong_to_their_item_and_are_never_sent_twice() {
    let (server, log) = server().await;
    let modes = [
        (
            "error",
            "MCP tool reported an error: No ticket for [redacted]",
        ),
        ("rejected", "MCP server rejected the call: bad [redacted]"),
        ("large", "result exceeds 1024 KiB"),
        ("large-stream", "outcome is unknown"),
        (
            "slow",
            "did not answer within 1 seconds; its outcome is unknown",
        ),
        ("dropped", "outcome is unknown"),
        ("input", "asked for more input"),
    ];
    let mut items: Vec<_> = modes.iter().map(|(mode, _)| item(1, mode)).collect();
    items.push(item(9, "object"));
    let (output, errors) = run(&server, &config(false), items, true).await.unwrap();
    assert_eq!(output, [json!({"id":9})]);
    assert_eq!(errors.len(), modes.len());
    for ((mode, expected), error) in modes.iter().zip(&errors) {
        assert!(error.error.contains(expected), "{mode}: {}", error.error);
        assert!(!error.error.contains(TOKEN));
        assert!(error.error.len() < 2300, "{mode}");
        assert_eq!(error.item["mode"], *mode);
    }
    assert_eq!(log.lock().unwrap().calls.len(), modes.len() + 1);

    log.lock().unwrap().calls.clear();
    let items = vec![item(1, "dropped"), item(2, "object")];
    assert!(run(&server, &config(false), items, false).await.is_err());
    assert_eq!(log.lock().unwrap().calls.len(), 1);
}

#[tokio::test]
async fn invalid_arguments_send_nothing() {
    let (server, log) = server().await;
    let items = vec![
        json!({"id":"seven","mode":"object"}),
        json!({"id":1,"mode":"x".repeat(MAX_ARGUMENT_BYTES)}),
    ];
    let (output, errors) = run(&server, &config(false), items, true).await.unwrap();
    assert!(output.is_empty());
    assert!(errors[0].error.contains("do not match the tool's schema"));
    assert!(!errors[0].error.contains("seven"));
    assert!(errors[1].error.contains("could not map arguments"));
    let mut whole = config(false);
    whole["arguments"] = json!("{{ $json.list }}");
    let (_, errors) = run(&server, &whole, vec![json!({"list":[1]})], true)
        .await
        .unwrap();
    assert!(errors[0].error.contains("must be a JSON object"));
    let log = log.lock().unwrap();
    assert_eq!((log.connections, log.calls.len()), (0, 0));
}

#[tokio::test]
async fn output_of_one_execution_is_bounded() {
    let (server, _) = server().await;
    let items = (0..10).map(|id| item(id, "wide")).collect();
    let (output, errors) = run(&server, &config(false), items, true).await.unwrap();
    assert_eq!((output.len(), errors.len()), (8, 2));
    assert!(errors[0].error.contains("exceed 8 MiB"));
}

#[tokio::test]
async fn an_unreachable_or_private_server_fails_without_a_call() {
    let (server, log) = server().await;
    let config = config(false);
    let mut context = ctx(&config, vec![item(1, "object"), item(2, "object")]);
    context.credentials = &server;
    context.collect_item_errors = true;
    let private = McpToolCall::new(&HttpOptions {
        deny_private_networks: true,
    });
    let NodeResult::OutputWithErrors { errors, .. } = private.execute(context).await.unwrap()
    else {
        panic!("expected item errors");
    };
    assert_eq!(errors.len(), 2);
    assert!(errors[0].error.contains("blocked by network policy"));
    assert_eq!(log.lock().unwrap().connections, 0);
}

#[test]
fn checks_the_configuration_before_a_run() {
    let node = McpToolCall::new(&HttpOptions::default());
    assert!(node.check_config(&config(false)).is_ok());
    assert!(node.allows_automatic_retry());
    assert!(!node.repeats_after_worker_loss());
    for (key, value) in [
        ("tool", json!(null)),
        ("tool", json!({"name":"lookup","schema":{"type":"string"}})),
        ("arguments", json!("[1]")),
        ("arguments", json!("{\"id\": {{ $json.id }}}")),
        ("arguments", json!([1])),
        ("timeoutSeconds", json!(0)),
        ("timeoutSeconds", json!(301)),
        ("timeoutSeconds", json!(1.5)),
        ("useRawData", json!("yes")),
    ] {
        let mut config = config(false);
        config[key] = value;
        assert!(node.check_config(&config).is_err(), "{key}: {config}");
    }
}
