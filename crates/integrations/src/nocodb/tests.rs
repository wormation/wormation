use std::{collections::BTreeMap, sync::Mutex};

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, Method},
    response::IntoResponse,
    routing::get,
};
use tokio::net::TcpListener;
use wormation_credentials::{CredentialResolver, ResolveError, SecretFields};
use wormation_db::Uuid;
use wormation_nodes::{RunInfo, execute_with_parameters};

use super::*;

const TOKEN: &str = "nocodb-fixture-token";
const ROUTE: &str = "/api/v3/data/baseA/tableA/records";
type Requests = Arc<Mutex<Vec<Method>>>;

struct TestCredential(String);

#[async_trait]
impl CredentialResolver for TestCredential {
    async fn resolve(&self, id: Uuid) -> Result<Resolved, ResolveError> {
        assert_eq!(id, Uuid::nil());
        Ok(Resolved {
            kind: "httpHeader".into(),
            public: [
                ("origin".into(), self.0.clone()),
                ("header".into(), "xc-token".into()),
            ]
            .into(),
            secrets: SecretFields::from_strings([("value".into(), TOKEN.into())].into()),
        })
    }
}

async fn run(
    node: &dyn Node,
    config: &Value,
    credential: &TestCredential,
    input: Value,
) -> Result<Value, NodeError> {
    let result = execute_with_parameters(
        node,
        NodeContext {
            node_id: "nocodb",
            config,
            inputs: PortItems::from([(MAIN.into(), vec![input])]),
            run: RunInfo {
                timezone: Default::default(),
                run_id: "nocodb-fixture",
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

async fn list(
    State(requests): State<Requests>,
    Query(query): Query<BTreeMap<String, String>>,
    headers: HeaderMap,
) -> axum::response::Response {
    assert_eq!(headers["xc-token"], TOKEN);
    requests.lock().unwrap().push(Method::GET);
    assert_eq!(query["pageSize"], "1");
    if query["where"].contains("Missing") {
        return (StatusCode::UNPROCESSABLE_ENTITY, TOKEN).into_response();
    }
    assert_eq!(query["where"], r#"("Title",eq,"Coffee, café (draft)")"#);
    match query["page"].as_str() {
        "1" => Json(json!({"records":[{"id":1,"fields":{"Title":"First"}}],
            "next":"https://external.example/api/v3/data/forbidden/foreign/records?page=999"}))
        .into_response(),
        "2" => Json(json!({"records":[{"id":2,"fields":{"Title":"Second"}}],"next":null}))
            .into_response(),
        _ => panic!("unexpected page"),
    }
}

async fn write(
    State(requests): State<Requests>,
    method: Method,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Json<Value> {
    assert_eq!(headers["xc-token"], TOKEN);
    requests.lock().unwrap().push(method.clone());
    if method == Method::POST {
        assert_eq!(body, json!({"fields":{"Title":"New row"}}));
    } else {
        assert_eq!(body, json!({"id":2,"fields":{"Title":"Updated row"}}));
    }
    Json(json!({"records":[{"id":2}]}))
}

#[tokio::test]
async fn nocodb_limits_reads_and_writes_to_the_configured_table_and_fields() {
    let requests = Requests::default();
    let app = Router::new()
        .route(ROUTE, get(list).post(write).patch(write))
        .route(&format!("{ROUTE}/{{id}}"), get(
            |State(requests): State<Requests>, Path(id): Path<u64>, headers: HeaderMap| async move {
                assert_eq!(headers["xc-token"], TOKEN);
                requests.lock().unwrap().push(Method::GET);
                (id == 2).then(|| Json(json!({"id":id,"fields":{"Title":"Second"}}))).ok_or(StatusCode::NOT_FOUND)
            }
        ))
        .with_state(requests.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let fixture = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let credential = TestCredential(origin.clone());
    let mut registry = Registry::with_builtins(&Default::default());
    register(&mut registry, &HttpOptions::default());
    let node = registry.get(KIND).unwrap();
    let mut config = json!({
        "baseUrl":origin, "baseId":"baseA", "tableId":"tableA", "credential":Uuid::nil(),
        "pageSize":1, "filterField":"Title"
    });
    let input = json!({"value":"Coffee, café (draft)","operation":"create","tableId":"foreign","fields":{"Title":"should never be written"}});
    let first = run(node.as_ref(), &config, &credential, input.clone())
        .await
        .unwrap();
    assert_eq!(
        first,
        json!({"records":[{"id":1,"fields":{"Title":"First"}}],"nextPage":2})
    );
    config["maxPages"] = json!(2);
    let pages = run(node.as_ref(), &config, &credential, input.clone())
        .await
        .unwrap();
    assert_eq!(pages["records"][1]["id"], 2);
    assert!(pages["nextPage"].is_null());
    config["$expressions"] =
        json!({"tableId":"{{ $json.tableId }}","operation":"{{ $json.operation }}"});
    let rejected = run(node.as_ref(), &config, &credential, input.clone())
        .await
        .unwrap_err();
    assert!(
        rejected
            .to_string()
            .contains("does not accept a runtime expression")
    );
    config.as_object_mut().unwrap().remove("$expressions");
    let error = run(
        node.as_ref(),
        &config,
        &credential,
        json!({"value":"\")~or(Other,eq,1)"}),
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("use a scalar filter value"));
    config["filterField"] = json!("Missing");
    let error = run(node.as_ref(), &config, &credential, input)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("check the filter field") && !error.contains(TOKEN));
    assert!(
        requests
            .lock()
            .unwrap()
            .iter()
            .all(|method| *method == Method::GET)
    );

    config["operation"] = json!("get");
    assert_eq!(
        run(node.as_ref(), &config, &credential, json!({"id":2}))
            .await
            .unwrap()["id"],
        2
    );
    assert!(
        run(node.as_ref(), &config, &credential, json!({"id":999}))
            .await
            .unwrap_err()
            .to_string()
            .contains("HTTP 404")
    );
    config["operation"] = json!("create");
    config["fieldNames"] = json!("Title");
    assert_eq!(
        run(
            node.as_ref(),
            &config,
            &credential,
            json!({"fields":{"Title":"New row"}})
        )
        .await
        .unwrap()["record"]["id"],
        2
    );
    let denied = run(
        node.as_ref(),
        &config,
        &credential,
        json!({"fields":{"Title":"No","Other":"not allowed"}}),
    )
    .await
    .unwrap_err();
    assert!(denied.to_string().contains("not listed as writable"));
    config["operation"] = json!("update");
    assert_eq!(
        run(
            node.as_ref(),
            &config,
            &credential,
            json!({"id":2,"fields":{"Title":"Updated row"}})
        )
        .await
        .unwrap()["record"]["id"],
        2
    );
    assert_eq!(
        *requests.lock().unwrap(),
        [
            Method::GET,
            Method::GET,
            Method::GET,
            Method::GET,
            Method::GET,
            Method::GET,
            Method::POST,
            Method::PATCH
        ]
    );
    fixture.abort();
}
