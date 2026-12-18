use std::sync::Mutex;

use axum::{
    Json, Router,
    extract::{OriginalUri, State},
    http::HeaderMap,
    response::IntoResponse,
    routing::{get, post},
};
use wormation_credentials::{CredentialResolver, ResolveError, SecretFields};
use wormation_nodes::{RunInfo, execute_with_parameters};

use super::*;

const SPACE: &str = "ac7abb59-b1fd-4102-b549-78e5443610ac";
const OBJECT: &str = "7d2e7f8a-4c3b-4e1d-9f0a-123456789abc";
const CUSTOM: &str = "4ba6e5c6-3f31-45f2-93a0-27a8b2d91551";
const TOKEN: &str = "capacities-fixture-token";

struct TestCredential(String);

#[async_trait]
impl CredentialResolver for TestCredential {
    async fn resolve(&self, id: Uuid) -> Result<Resolved, ResolveError> {
        assert_eq!(id, Uuid::nil());
        Ok(Resolved {
            kind: "httpBearer".into(),
            public: [("origin".into(), self.0.clone())].into(),
            secrets: SecretFields::from_strings([("token".into(), TOKEN.into())].into()),
        })
    }
}

async fn run(
    node: &dyn Node,
    config: &Value,
    credential: &TestCredential,
) -> Result<Value, NodeError> {
    let result = execute_with_parameters(
        node,
        NodeContext {
            node_id: "capacities",
            config,
            inputs: PortItems::from([(
                MAIN.into(),
                vec![json!({"markdown":"# Über Café\n\n- 東京","key":"note-1"})],
            )]),
            run: RunInfo {
                timezone: Default::default(),
                run_id: "capacities-fixture",
                tenant_id: None,
                manual: true,
                input: &Value::Null,
                variables: &Value::Null,
            },
            resumed: false,
            credentials: credential,
            collect_item_errors: false,
            cancellation: Default::default(),
            node_outputs: None,
            lineage: None,
            ai: None,
        },
    )
    .await?;
    let NodeResult::Output(mut output) = result else {
        panic!("expected successful output")
    };
    Ok(output.remove(MAIN).unwrap().remove(0))
}

fn check_headers(headers: &HeaderMap) {
    assert_eq!(headers["authorization"], format!("Bearer {TOKEN}"));
    assert_eq!(headers["x-capacities-api-version"], "1.0.0");
}

type Writes = Arc<Mutex<Vec<(String, Value)>>>;

async fn write(
    State(writes): State<Writes>,
    OriginalUri(path): OriginalUri,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> axum::response::Response {
    check_headers(&headers);
    if headers
        .get("idempotency-key")
        .is_some_and(|key| key == "rate-limited")
    {
        return (StatusCode::TOO_MANY_REQUESTS, TOKEN).into_response();
    }
    if path == "/object/markdown" && body["structureId"] != CUSTOM {
        return StatusCode::NOT_FOUND.into_response();
    }
    let mut writes = writes.lock().unwrap();
    match path.path() {
        "/blocks/daily-note/append" => {
            assert_eq!(headers["idempotency-key"], "note-1");
            if !writes.iter().any(|(route, _)| route == path.path()) {
                writes.push((path.to_string(), body));
            }
            StatusCode::OK.into_response()
        }
        "/object/markdown" | "/object/url" => {
            writes.push((path.to_string(), body));
            Json(json!({"id":OBJECT,"properties":{"echo":TOKEN}})).into_response()
        }
        _ => panic!("unexpected path {path}"),
    }
}

#[tokio::test]
async fn checks_the_space_and_sends_all_three_capacities_writes() {
    let writes = Writes::default();
    let app = Router::new()
        .route(
            "/space",
            get(|headers: HeaderMap| async move {
                check_headers(&headers);
                Json(json!({"id":SPACE, "title":"Fixture"}))
            }),
        )
        .route("/blocks/daily-note/append", post(write))
        .route("/object/markdown", post(write))
        .route("/object/url", post(write))
        .with_state(writes.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let fixture = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let credential = TestCredential(origin.clone());
    let mut registry = Registry::with_builtins(&Default::default());
    register(&mut registry, &HttpOptions::default());
    let implementation = registry.get(KIND).unwrap();
    let node = implementation.as_ref();
    assert!(!node.allows_automatic_retry());
    let mut config = json!({
        "baseUrl":origin, "spaceId":SPACE, "credential":Uuid::nil(),
        "date":"2026-12-13", "retryKey":"{{ $json.key }}"
    });
    let append = json!({"spaceId":SPACE,"status":"accepted"});
    assert_eq!(run(node, &config, &credential).await.unwrap(), append);
    assert_eq!(run(node, &config, &credential).await.unwrap(), append);
    config["operation"] = json!("createObject");
    config["structureId"] = json!(CUSTOM);
    config["retryKey"] = Value::Null;
    let result = json!({"spaceId":SPACE,"id":OBJECT});
    assert_eq!(run(node, &config, &credential).await.unwrap(), result);
    config["structureId"] = json!("RootPage");
    assert!(
        run(node, &config, &credential)
            .await
            .unwrap_err()
            .to_string()
            .contains(UNSUPPORTED)
    );
    config["operation"] = json!("saveWebLink");
    config["url"] = json!("https://example.test/guide?q=notes#examples");
    config["markdown"] = json!("An **Überblick**.");
    assert_eq!(run(node, &config, &credential).await.unwrap(), result);
    config["retryKey"] = json!("rate-limited");
    let error = run(node, &config, &credential)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("rate limit") && error.contains("429"));
    assert!(!error.contains(TOKEN));
    config["spaceId"] = json!(Uuid::nil());
    assert!(
        run(node, &config, &credential)
            .await
            .unwrap_err()
            .to_string()
            .contains("does not have access")
    );
    assert_eq!(
        *writes.lock().unwrap(),
        [
            (
                "/blocks/daily-note/append".into(),
                json!({"date":"2026-12-13T00:00:00.000Z","markdown":"# Über Café\n\n- 東京"})
            ),
            (
                "/object/markdown".into(),
                json!({"structureId":CUSTOM,"markdown":"# Über Café\n\n- 東京"})
            ),
            (
                "/object/url".into(),
                json!({"url":"https://example.test/guide?q=notes#examples","markdown":"An **Überblick**."})
            ),
        ]
    );
    fixture.abort();
}
