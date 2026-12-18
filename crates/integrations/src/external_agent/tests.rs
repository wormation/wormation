use std::{collections::BTreeMap, sync::Mutex};

use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect},
    routing::post,
};
use tokio::net::TcpListener;
use wormation_credentials::{CredentialResolver, ResolveError, SecretFields};
use wormation_nodes::{RunInfo, execute_with_parameters};

use super::*;

const TOKEN: &str = "external-agent-fixture-token";

type SeenRequests = Arc<Mutex<Vec<(String, Uuid)>>>;

struct TestCredential(String);

#[async_trait]
impl CredentialResolver for TestCredential {
    async fn resolve(&self, id: Uuid) -> Result<Resolved, ResolveError> {
        assert_eq!(
            id,
            Uuid::nil(),
            "only the configured credential can resolve"
        );
        Ok(Resolved {
            kind: "httpBearer".into(),
            public: BTreeMap::from([("origin".into(), self.0.clone())]),
            secrets: SecretFields::from_strings(BTreeMap::from([("token".into(), TOKEN.into())])),
        })
    }
}

fn config(origin: &str, mode: &str) -> Value {
    json!({
        "endpoint": format!("{origin}/invoke/{mode}"),
        "credential": Uuid::nil(),
        "arguments": r#"{"limit":"{{ $json.limit }}","criteria":"{{ $json.criteria }}"}"#,
        "inputSchema": {
            "type":"object", "required":["limit","criteria"], "additionalProperties":false,
            "properties":{"limit":{"type":"integer"},"criteria":{"type":"object"}}
        },
        "resultSchema": {
            "type":"object", "required":["summary","count"], "additionalProperties":false,
            "properties":{"summary":{"type":"string"},"count":{"type":"integer"}}
        },
        "timeoutSeconds":1
    })
}

#[tokio::test]
async fn sends_typed_arguments_and_handles_invalid_oversized_and_timed_out_replies() {
    let requests = SeenRequests::default();
    let app = Router::new()
        .route(
            "/invoke/{mode}",
            post(
                |State(requests): State<SeenRequests>,
                 Path(mode): Path<String>,
                 headers: HeaderMap,
                 Json(body): Json<Value>| async move {
                    assert_eq!(headers["authorization"], format!("Bearer {TOKEN}"));
                    assert_eq!(headers["accept"], "application/json");
                    assert_eq!(headers["content-type"], "application/json");
                    assert_eq!(
                        body["correlationId"].as_str(),
                        headers["x-request-id"].to_str().ok()
                    );
                    let id = Uuid::parse_str(body["correlationId"].as_str().unwrap()).unwrap();
                    assert_eq!(
                        body["arguments"],
                        json!({
                            "limit":2, "criteria":{"active":true,"tags":["{{ literal }}",null]}
                        })
                    );
                    requests.lock().unwrap().push((mode.clone(), id));
                    let reply = |id, count| {
                        Json(json!({
                            "correlationId": id, "result":{"summary":TOKEN,"count":count}
                        }))
                    };
                    match mode.as_str() {
                        "ok" => reply(id, json!(2)).into_response(),
                        "invalid" => reply(id, json!("two")).into_response(),
                        "wrong-id" => reply(Uuid::nil(), json!(2)).into_response(),
                        "too-large" => "x".repeat(MAX_REPLY_BYTES + 1).into_response(),
                        "timeout" => Body::from_stream(futures_util::stream::pending::<
                            Result<Bytes, std::io::Error>,
                        >())
                        .into_response(),
                        "redirect" => Redirect::temporary("/invoke/ok").into_response(),
                        "unavailable" => (StatusCode::SERVICE_UNAVAILABLE, TOKEN).into_response(),
                        _ => panic!("request reached a different endpoint"),
                    }
                },
            ),
        )
        .with_state(requests.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut registry = Registry::default();
    register(&mut registry, &HttpOptions::default());
    let implementation = registry.get(KIND).unwrap();
    let credential = TestCredential(origin.clone());
    let input = json!({
        "limit":2, "criteria":{"active":true,"tags":["{{ literal }}",null]},
        "endpoint": format!("{origin}/invoke/override"),
        "credential": Uuid::new_v4(),
    });
    let run = |node: Arc<dyn Node>, config: Value, item: Value| {
        let resolver = &credential;
        async move {
            let result = execute_with_parameters(
                node.as_ref(),
                NodeContext {
                    node_id: "call-agent",
                    config: &config,
                    inputs: PortItems::from([(MAIN.into(), vec![item])]),
                    run: RunInfo {
                        timezone: Default::default(),
                        run_id: "fixture-run",
                        tenant_id: None,
                        manual: true,
                        input: &Value::Null,
                        variables: &Value::Null,
                    },
                    resumed: false,
                    credentials: resolver,
                    collect_item_errors: false,
                    cancellation: Default::default(),
                    node_outputs: None,
                    lineage: None,
                    ai: None,
                },
            )
            .await?;
            let NodeResult::Output(mut outputs) = result else {
                panic!("expected successful output")
            };
            Ok::<_, NodeError>(outputs.remove(MAIN).unwrap().remove(0))
        }
    };
    let invoke = |mode: &str| run(implementation.clone(), config(&origin, mode), input.clone());
    let ok = invoke("ok").await.unwrap();
    let first_id = requests.lock().unwrap()[0].1;
    assert_eq!(
        ok,
        json!({"correlationId": first_id, "result":{"summary":"[redacted]","count":2}})
    );
    for (mode, message) in [
        ("invalid", "result does not match the result schema"),
        ("wrong-id", "correlation ID does not match"),
        ("too-large", "response exceeds 262144 bytes"),
        ("timeout", "request timed out"),
        ("redirect", "HTTP 307"),
        ("unavailable", "HTTP 503"),
    ] {
        let error = invoke(mode).await.unwrap_err().to_string();
        let (seen_mode, id) = requests.lock().unwrap().last().unwrap().clone();
        assert_eq!(seen_mode, mode);
        assert_ne!(id, first_id);
        assert!(error.contains(message), "{mode}: {error}");
        assert!(error.contains(&id.to_string()), "{mode}: {error}");
        assert!(!error.contains(TOKEN), "{mode}: {error}");
    }

    let valid_config = config(&origin, "ok");
    let mut invalid = input.clone();
    invalid["limit"] = json!("2");
    let error = run(implementation.clone(), valid_config.clone(), invalid)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("arguments do not match"));

    let mut oversized = input.clone();
    oversized["criteria"] = json!({"large": "x".repeat(MAX_REQUEST_BYTES)});
    let error = run(implementation.clone(), valid_config.clone(), oversized)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("rendered JSON data size"));

    for field in ["endpoint", "credential"] {
        let mut substituted = valid_config.clone();
        substituted["$expressions"] = json!({ (field): format!("{{{{ $json.{field} }}}}") });
        let error = run(implementation.clone(), substituted, input.clone())
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("does not accept a runtime expression")
        );
    }
    let error = run(
        implementation.clone(),
        config("http://127.0.0.1:1", "ok"),
        input.clone(),
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("exact origin"));
    let blocked = Arc::new(CallExternalAgent(Client::new(&HttpOptions {
        deny_private_networks: true,
    })));
    let error = run(blocked, valid_config, input).await.unwrap_err();
    assert!(
        error
            .to_string()
            .contains("blocked by the HTTP network policy")
    );
    assert_eq!(requests.lock().unwrap().len(), 7);
    assert!(!implementation.allows_automatic_retry());
    server.abort();
}
