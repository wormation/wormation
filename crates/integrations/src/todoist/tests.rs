use std::{collections::BTreeMap, sync::Mutex};

use axum::{
    Form, Json, Router,
    extract::{Path, Query, State},
    http::HeaderMap,
    response::IntoResponse,
    routing::{get, post},
};
use tokio::net::TcpListener;
use wormation_credentials::{CredentialResolver, ResolveError, SecretFields};
use wormation_nodes::{RunInfo, execute_with_parameters};

use super::*;

const TOKEN: &str = "todoist-fixture-token";
const PROJECT: &str = "projA";
const FIRST: &str = "4bc39abd-e9c7-4b6a-9c2c-7ce87b048900";
const SECOND: &str = "ca62ff2b-acf7-400b-a998-0ca9e5481823";
const NEXT: &str = "page.cursor";

type Tasks = Arc<Mutex<BTreeMap<String, Value>>>;

struct TestCredential {
    origin: String,
    token: &'static str,
}

#[async_trait]
impl CredentialResolver for TestCredential {
    async fn resolve(&self, id: Uuid) -> Result<Resolved, ResolveError> {
        assert_eq!(id, Uuid::nil());
        Ok(Resolved {
            kind: "httpBearer".into(),
            public: [("origin".into(), self.origin.clone())].into(),
            secrets: SecretFields::from_strings([("token".into(), self.token.into())].into()),
        })
    }
}

async fn run(
    node: &dyn Node,
    config: &Value,
    credential: &TestCredential,
    item: Value,
) -> Result<Value, NodeError> {
    let result = execute_with_parameters(
        node,
        NodeContext {
            node_id: "todoist",
            config,
            inputs: PortItems::from([(MAIN.into(), vec![item])]),
            run: RunInfo {
                timezone: Default::default(),
                run_id: "todoist-fixture",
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

async fn sync(
    State(tasks): State<Tasks>,
    headers: HeaderMap,
    Form(form): Form<BTreeMap<String, String>>,
) -> axum::response::Response {
    if headers["authorization"] != format!("Bearer {TOKEN}") {
        return (StatusCode::UNAUTHORIZED, TOKEN).into_response();
    }
    let commands: Vec<Value> = serde_json::from_str(&form["commands"]).unwrap();
    let [command] = commands.as_slice() else {
        panic!("expected one command")
    };
    let uuid = command["uuid"].as_str().unwrap();
    let temporary = command["temp_id"].as_str().unwrap();
    assert!(Uuid::parse_str(uuid).is_ok() && Uuid::parse_str(temporary).is_ok());
    assert_eq!(command["type"], "item_add");
    assert_eq!(command["args"]["project_id"], PROJECT);
    let mut tasks = tasks.lock().unwrap();
    let id = format!("task{}", tasks.len() + 1);
    let task = tasks.entry(uuid.into()).or_insert_with(|| {
        let mut task = command["args"].clone();
        task["id"] = json!(id);
        task
    });
    Json(json!({"sync_status":{(uuid):"ok"},"temp_id_mapping":{(temporary):task["id"]}}))
        .into_response()
}

#[tokio::test]
async fn todoist_creates_once_and_reads_paged_project_tasks() {
    let tasks = Tasks::default();
    let app = Router::new()
        .route("/api/v1/sync", post(sync))
        .route("/api/v1/tasks/{id}", get(
            |State(tasks): State<Tasks>, Path(id): Path<String>, headers: HeaderMap| async move {
                assert_eq!(headers["authorization"], format!("Bearer {TOKEN}"));
                let tasks = tasks.lock().unwrap();
                tasks.values().find(|task| task["id"] == id).cloned().map(Json).ok_or(StatusCode::NOT_FOUND)
            }
        ))
        .route("/api/v1/tasks", get(
            |State(tasks): State<Tasks>, Query(query): Query<BTreeMap<String, String>>, headers: HeaderMap| async move {
                assert_eq!(headers["authorization"], format!("Bearer {TOKEN}"));
                assert_eq!(query["project_id"], PROJECT);
                assert_eq!(query["limit"], "1");
                let tasks = tasks.lock().unwrap();
                match query.get("cursor").map(String::as_str) {
                    None => Json(json!({"results":[tasks[FIRST]], "next_cursor":NEXT})),
                    Some(NEXT) => Json(json!({"results":[tasks[SECOND]], "next_cursor":null})),
                    _ => panic!("unexpected cursor"),
                }
            }
        ))
        .with_state(tasks.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let fixture = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let credential = TestCredential {
        origin: origin.clone(),
        token: TOKEN,
    };
    let mut registry = Registry::with_builtins(&Default::default());
    register(&mut registry, &HttpOptions::default());
    let node = registry.get(KIND).unwrap();
    let mut config = json!({
        "baseUrl":format!("{origin}/api/v1"), "credential":Uuid::nil(), "projectId":PROJECT,
        "due":"{{ $json.due }}","commandId":"{{ $json.key }}"
    });
    let date = json!({"content":"Order café","due":"2026-12-13","key":FIRST});
    let instant =
        json!({"content":"Review receipt","due":"2026-12-13T12:00:00+02:00","key":SECOND});
    assert_eq!(
        run(node.as_ref(), &config, &credential, date.clone())
            .await
            .unwrap(),
        json!({"id":"task1","commandId":FIRST})
    );
    assert_eq!(
        run(node.as_ref(), &config, &credential, date.clone())
            .await
            .unwrap(),
        json!({"id":"task1","commandId":FIRST})
    );
    assert_eq!(
        run(node.as_ref(), &config, &credential, instant)
            .await
            .unwrap(),
        json!({"id":"task2","commandId":SECOND})
    );
    let rejected = TestCredential {
        origin,
        token: "invalid-token",
    };
    let error = run(node.as_ref(), &config, &rejected, date)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("HTTP 401") && !error.contains(TOKEN));
    assert_eq!(tasks.lock().unwrap().len(), 2);

    config["operation"] = json!("get");
    let task = run(node.as_ref(), &config, &credential, json!({"id":"task1"}))
        .await
        .unwrap();
    assert_eq!(task["due"]["date"], "2026-12-13");
    assert_eq!(task["content"], "Order café");
    let missing = run(node.as_ref(), &config, &credential, json!({"id":"missing"}))
        .await
        .unwrap_err();
    assert!(missing.to_string().contains("HTTP 404"));

    config["operation"] = json!("list");
    config["pageSize"] = json!(1);
    let page = run(node.as_ref(), &config, &credential, json!({}))
        .await
        .unwrap();
    assert_eq!(page, json!({"tasks":[task],"nextCursor":NEXT}));
    config["maxPages"] = json!(2);
    let page = run(node.as_ref(), &config, &credential, json!({}))
        .await
        .unwrap();
    assert_eq!(page["tasks"][1]["id"], "task2");
    assert_eq!(page["tasks"][1]["due"]["date"], "2026-12-13T10:00:00Z");
    assert!(page["nextCursor"].is_null());
    fixture.abort();
}
