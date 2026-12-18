use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicUsize, Ordering},
};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, post},
};
use tokio::net::TcpListener;
use wormation_credentials::{CredentialResolver, ResolveError, SecretFields, oauth};
use wormation_db::{DEFAULT_TENANT_ID, flows, queue};
use wormation_nodes::RunInfo;

use super::*;

const TOKEN: &str = "drive-fixture-token";

struct TestCredential(String);

#[async_trait]
impl CredentialResolver for TestCredential {
    async fn resolve(&self, id: Uuid) -> Result<Resolved, ResolveError> {
        if !id.is_nil() {
            return Err(oauth::Error::NotAuthorized.into());
        }
        Ok(Resolved {
            kind: AUTHORIZATION_CODE.into(),
            public: BTreeMap::from([("origin".into(), self.0.clone())]),
            secrets: SecretFields::from_strings(BTreeMap::from([(
                "accessToken".into(),
                TOKEN.into(),
            )])),
        })
    }
}

#[derive(Clone)]
struct Fixture {
    bytes: Bytes,
    requests: Arc<AtomicUsize>,
}

async fn mock_upload(
    State(fixture): State<Fixture>,
    Query(query): Query<BTreeMap<String, String>>,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    fixture.requests.fetch_add(1, Ordering::SeqCst);
    assert_eq!(query["uploadType"], "multipart");
    assert_eq!(query["supportsAllDrives"], "true");
    assert_eq!(query["fields"], "id,name,mimeType,parents,size,webViewLink");
    assert_eq!(headers["authorization"], format!("Bearer {TOKEN}"));
    assert_eq!(
        headers["content-length"].to_str().unwrap(),
        body.len().to_string()
    );
    let boundary = headers["content-type"]
        .to_str()
        .unwrap()
        .strip_prefix("multipart/related; boundary=")
        .unwrap();
    let head = format!("--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n");
    let divider = format!("\r\n--{boundary}\r\nContent-Type: application/octet-stream\r\n\r\n");
    let tail = format!("\r\n--{boundary}--\r\n");
    let contents = body.strip_prefix(head.as_bytes()).unwrap();
    let metadata_end = contents
        .windows(divider.len())
        .position(|window| window == divider.as_bytes())
        .unwrap();
    let metadata: Value = serde_json::from_slice(&contents[..metadata_end]).unwrap();
    let media = contents[metadata_end + divider.len()..]
        .strip_suffix(tail.as_bytes())
        .unwrap();
    assert_eq!(media, fixture.bytes.as_ref());
    assert_eq!(metadata["name"], "Résumé 例.bin");
    assert_eq!(metadata["mimeType"], "application/octet-stream");
    match metadata["parents"][0].as_str() {
        Some("denied") => return StatusCode::FORBIDDEN.into_response(),
        Some("expired-at-server") => return StatusCode::UNAUTHORIZED.into_response(),
        Some(parent) => assert_eq!(parent, "folder_123"),
        None => assert!(metadata.get("parents").is_none()),
    }
    Json(json!({
        "id":"drive-fixture-file", "name":metadata["name"], "mimeType":metadata["mimeType"],
        "parents":metadata["parents"], "size":media.len().to_string(),
        "webViewLink":"https://drive.google.com/file/d/example/view", "body": TOKEN
    }))
    .into_response()
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn uploads_http_file_as_exact_drive_multipart(pool: PgPool) {
    let fixture = Fixture {
        bytes: Bytes::from(b"\0\xffK\xc3\xa4se\r\n".repeat(90_000)),
        requests: Default::default(),
    };
    let routes = Router::new()
        .route(
            "/file",
            get(|State(fixture): State<Fixture>| async move { fixture.bytes }),
        )
        .route(
            "/oversize",
            get(|| async { vec![0_u8; MAX_FILE_BYTES as usize + 1] }),
        )
        .route(UPLOAD_PATH, post(mock_upload))
        .with_state(fixture.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    let credentials = TestCredential(origin.clone());
    let tenant = DEFAULT_TENANT_ID;
    let flow = flows::save(
        &pool,
        tenant,
        flows::Save {
            id: None,
            name: "Drive file fixture",
            enabled: false,
            definition: &Default::default(),
            settings: None,
            credentials: &[],
            registrations: &[],
        },
    )
    .await
    .unwrap()
    .unwrap();
    let run_id = queue::enqueue(
        &pool,
        tenant,
        flow.id,
        queue::Start::new("manual", queue::RunMode::Manual),
        &json!({}),
        None,
    )
    .await
    .unwrap()
    .unwrap()
    .to_string();
    queue::claim_next(&pool, "drive-fixture-worker")
        .await
        .unwrap()
        .unwrap();
    let mut registry = Registry::with_builtins(&wormation_nodes::BuiltinOptions {
        binary_store: Some(Arc::new(PostgresBinaryStore(pool.clone()))),
        ..Default::default()
    });
    registry.register(Arc::new(GoogleDrive {
        client: Client::new(&HttpOptions::default()),
        endpoint: endpoint(Url::parse(&origin).unwrap()),
        store: PostgresBinaryStore(pool),
    }));
    let run = |kind: &str, config: Value, input: Value| {
        let node = registry.get(kind).unwrap();
        let run_id = run_id.as_str();
        let credentials = &credentials;
        async move {
            let result = node
                .execute(NodeContext {
                    node_id: "fixture",
                    config: &config,
                    inputs: PortItems::from([(MAIN.into(), vec![input])]),
                    run: RunInfo {
                        timezone: Default::default(),
                        run_id,
                        tenant_id: Some(tenant),
                        manual: true,
                        input: &Value::Null,
                        variables: &Value::Null,
                    },
                    resumed: false,
                    credentials,
                    collect_item_errors: false,
                    cancellation: Default::default(),
                    node_outputs: None,
                    lineage: None,
                    ai: None,
                })
                .await?;
            let NodeResult::Output(mut ports) = result else {
                panic!("expected output")
            };
            Ok::<_, NodeError>(ports.remove(MAIN).unwrap().remove(0))
        }
    };
    let download = |path| {
        run(
            "core.http",
            json!({"url": format!("{origin}/{path}"), "responseFormat": "binary"}),
            json!({}),
        )
    };
    let file = download("file").await.unwrap();
    assert_eq!(file["binary"]["size"], fixture.bytes.len());
    let upload = |parent, credential, input| {
        run(
            KIND,
            json!({
                "credential":credential,"filename":"Résumé 例.bin","parentId":parent,
            }),
            input,
        )
    };
    let result = upload("folder_123", Uuid::nil(), file.clone())
        .await
        .unwrap();
    assert_eq!(
        result,
        json!({
            "id":"drive-fixture-file","name":"Résumé 例.bin","mimeType":"application/octet-stream",
            "parents":["folder_123"],"size":fixture.bytes.len().to_string(),
            "webViewLink":"https://drive.google.com/file/d/example/view"
        })
    );
    let root = upload("", Uuid::nil(), file.clone()).await.unwrap();
    assert!(root.get("parents").is_none());
    let denied = upload("denied", Uuid::nil(), file.clone())
        .await
        .unwrap_err();
    assert!(
        denied
            .to_string()
            .contains("check the parent folder and permissions")
    );
    let expired = upload("expired-at-server", Uuid::nil(), file.clone())
        .await
        .unwrap_err();
    assert!(
        expired
            .to_string()
            .contains("authorize the credential again")
    );
    let grant = upload("", Uuid::new_v4(), file).await.unwrap_err();
    assert!(
        grant
            .to_string()
            .contains(&oauth::Error::NotAuthorized.to_string())
    );
    let large = download("oversize").await.unwrap();
    let rejected = upload("", Uuid::nil(), large).await.unwrap_err();
    assert!(rejected.to_string().contains("5,000,000 bytes"));
    assert_eq!(fixture.requests.load(Ordering::SeqCst), 4);
    assert!(!registry.get(KIND).unwrap().allows_automatic_retry());
    task.abort();
}
