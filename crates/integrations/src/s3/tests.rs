use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicBool, Ordering},
};

use axum::{
    Router,
    body::{Body, Bytes},
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, put},
};
use futures_util::{StreamExt, stream};
use wormation_credentials::{CredentialResolver, ResolveError, SecretFields};
use wormation_db::{DEFAULT_TENANT_ID, flows, queue};
use wormation_nodes::{BuiltinOptions, NodeResult, RunInfo};

use super::*;
use crate::PostgresBinaryStore;

const KEY: &str = "fixtures/http.bin";

struct TestCredential(String);

#[async_trait]
impl CredentialResolver for TestCredential {
    async fn resolve(&self, _: Uuid) -> Result<Resolved, ResolveError> {
        Ok(Resolved {
            kind: "s3".into(),
            public: BTreeMap::from([
                ("baseUrl".into(), self.0.clone()),
                ("bucket".into(), "wormation-test".into()),
                ("region".into(), "us-east-1".into()),
            ]),
            secrets: SecretFields::from_strings(BTreeMap::from([
                ("accessKeyId".into(), "wormation-test".into()),
                ("secretAccessKey".into(), "wormation-test-secret".into()),
            ])),
        })
    }
}

#[tokio::test]
async fn lists_s3_pages_and_creates_exact_folder_marker() {
    let marker_written = Arc::new(AtomicBool::new(false));
    let app = Router::new()
        .route(
            "/wormation-test",
            get(
                |State(created): State<Arc<AtomicBool>>,
                 headers: HeaderMap,
                 Query(query): Query<BTreeMap<String, String>>| async move {
                    assert!(headers["authorization"].to_str().unwrap().starts_with(
                        "AWS4-HMAC-SHA256 Credential=wormation-test/"
                    ));
                    assert_eq!(query["list-type"], "2");
                    assert_eq!(query["encoding-type"], "url");
                    let contents = match query.get("prefix").map(String::as_str) {
                        Some("denied/") => return StatusCode::FORBIDDEN.into_response(),
                        Some("empty/") => "<IsTruncated>false</IsTruncated>",
                        Some("exports/") => {
                            assert_eq!(query["delimiter"], "/");
                            assert_eq!(query["max-keys"], "2");
                            match query.get("continuation-token").map(String::as_str) {
                                None => concat!(
                                    "<IsTruncated>true</IsTruncated>",
                                    "<Contents><Key>exports%2Fa%2Bb.csv</Key><Size>12</Size>",
                                    "<LastModified>2026-01-01T00:00:00Z</LastModified>",
                                    "<ETag>&quot;abc&quot;</ETag><StorageClass>STANDARD</StorageClass>",
                                    "</Contents><CommonPrefixes><Prefix>exports%2F2026%2F</Prefix>",
                                    "</CommonPrefixes><NextContinuationToken>one+/=</NextContinuationToken>"
                                ),
                                Some("one+/=") => concat!(
                                    "<IsTruncated>false</IsTruncated>",
                                    "<Contents><Key>exports%2Fb.csv</Key><Size>0</Size></Contents>"
                                ),
                                other => panic!("unexpected continuation token: {other:?}"),
                            }
                        }
                        Some("exports/café +%/") if created.load(Ordering::SeqCst) => concat!(
                            "<IsTruncated>false</IsTruncated>",
                            "<Contents><Key>exports%2Fcaf%C3%A9%20%2B%25%2F</Key>",
                            "<Size>0</Size></Contents>"
                        ),
                        other => panic!("unexpected prefix: {other:?}"),
                    };
                    format!(
                        r#"<ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><EncodingType>url</EncodingType>{contents}</ListBucketResult>"#
                    )
                    .into_response()
                },
            ),
        )
        .route(
            "/wormation-test/exports/caf%C3%A9%20%2B%25/",
            put(
                |State(created): State<Arc<AtomicBool>>, headers: HeaderMap, body: Bytes| async move {
                    assert!(headers.contains_key("authorization"));
                    assert_eq!(headers["if-none-match"], "*");
                    assert!(body.is_empty());
                    if created.swap(true, Ordering::SeqCst) {
                        StatusCode::PRECONDITION_FAILED
                    } else {
                        StatusCode::OK
                    }
                },
            ),
        )
        .with_state(marker_written);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let credential = TestCredential(format!("http://{}", listener.local_addr().unwrap()));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let node = S3(sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://unused@localhost/unused")
        .unwrap());
    let run = |config: Value| {
        let node = &node;
        let credential = &credential;
        async move {
            let result = node
                .execute(NodeContext {
                    node_id: "s3",
                    config: &config,
                    inputs: PortItems::from([("main".into(), vec![json!({"prefix":"exports/"})])]),
                    run: RunInfo {
                        timezone: Default::default(),
                        run_id: "00000000-0000-0000-0000-000000000001",
                        tenant_id: Some(DEFAULT_TENANT_ID),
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
                })
                .await?;
            let NodeResult::Output(mut ports) = result else {
                panic!("expected output");
            };
            Ok::<_, NodeError>(ports.remove("main").unwrap().remove(0))
        }
    };
    let listing = |pages: usize, token: Value| {
        json!({
            "credential": Uuid::nil(), "operation": "list", "prefix": "{{ $json.prefix }}",
            "delimiter": "/", "pageSize": 2, "maxPages": pages, "continuationToken": token
        })
    };
    let first = run(listing(1, Value::Null)).await.unwrap();
    assert_eq!(
        first,
        json!({
            "objects": [{"key":"exports/a+b.csv", "size":12, "lastModified":"2026-01-01T00:00:00Z",
                         "etag":"\"abc\"", "storageClass":"STANDARD"}],
            "commonPrefixes":["exports/2026/"], "nextContinuationToken":"one+/="
        })
    );
    let second = run(listing(1, first["nextContinuationToken"].clone()))
        .await
        .unwrap();
    assert_eq!(
        second["objects"],
        json!([{"key":"exports/b.csv", "size":0}])
    );
    assert!(second["nextContinuationToken"].is_null());
    let all = run(listing(2, Value::Null)).await.unwrap();
    assert_eq!(
        all["objects"],
        json!([first["objects"][0], second["objects"][0]])
    );
    assert_eq!(all["commonPrefixes"], first["commonPrefixes"]);
    assert!(all["nextContinuationToken"].is_null());
    assert!(
        run(listing(11, Value::Null))
            .await
            .unwrap_err()
            .to_string()
            .contains("maxPages")
    );
    let list_prefix =
        |prefix| json!({"credential": Uuid::nil(), "operation": "list", "prefix": prefix});
    assert_eq!(
        run(list_prefix("empty/")).await.unwrap(),
        json!({"objects":[], "commonPrefixes":[], "nextContinuationToken":null})
    );
    assert!(
        run(list_prefix("denied/"))
            .await
            .unwrap_err()
            .to_string()
            .contains("access denied")
    );
    let folder =
        json!({"credential": Uuid::nil(), "operation": "createFolder", "key": "exports/café +%"});
    let marker = run(folder.clone()).await.unwrap();
    assert_eq!(marker, json!({"key":"exports/café +%/", "size":0}));
    let listed = run(list_prefix("exports/café +%/")).await.unwrap();
    assert_eq!(listed["objects"], json!([marker]));
    assert!(
        run(folder)
            .await
            .unwrap_err()
            .to_string()
            .contains("already exists")
    );
    server.abort();
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db); WORMATION_TEST_S3_URL enables the S3 leg"]
async fn http_files_reach_s3_and_raw_http_without_base64(pool: PgPool) {
    let s3_url = std::env::var("WORMATION_TEST_S3_URL").ok();
    let tenant = DEFAULT_TENANT_ID;
    let flow = flows::save(
        &pool,
        tenant,
        flows::Save {
            id: None,
            name: "HTTP file transfer",
            definition: &Default::default(),
            enabled: false,
            settings: None,
            credentials: &[],
            registrations: &[],
        },
    )
    .await
    .unwrap()
    .unwrap()
    .id;
    let id = queue::enqueue(
        &pool,
        tenant,
        flow,
        queue::Start::new("manual", queue::RunMode::Manual),
        &json!({}),
        None,
    )
    .await
    .unwrap()
    .unwrap();
    queue::claim_next(&pool, "transfer-test")
        .await
        .unwrap()
        .unwrap();
    let run_id = id.to_string();
    let test_data = Bytes::from(b"\0\xffK\xc3\xa4se\n".repeat(90_000));
    let server = Router::new()
        .route(
            "/file",
            get({
                let data = test_data.clone();
                move || async move { ([("content-type", "application/octet-stream")], data) }
            }),
        )
        .route(
            "/receive",
            put({
                let data = test_data.clone();
                move |headers: HeaderMap, body: Bytes| async move {
                    assert_eq!(headers["content-type"], "application/octet-stream");
                    assert_eq!(headers["content-length"], data.len().to_string());
                    assert_eq!(body, data);
                    StatusCode::NO_CONTENT
                }
            }),
        )
        .route(
            "/too-large",
            get(|| async {
                // Empty chunks are avoided so the client must enforce the streaming cap
                // even without a Content-Length header.
                let chunk = Bytes::from(vec![0; 1024 * 1024]);
                Body::from_stream(stream::iter(
                    (0..65).map(move |_| Ok::<_, std::io::Error>(chunk.clone())),
                ))
            }),
        )
        .route(
            "/truncated",
            get(|| async {
                let first = stream::once(async { Ok(Bytes::from_static(b"first bytes")) });
                let broken = stream::once(async {
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    Err(std::io::Error::other("connection interrupted"))
                });
                Body::from_stream(first.chain(broken))
            }),
        )
        .route(
            "/partial",
            get(|| async { (StatusCode::PARTIAL_CONTENT, "a partial file").into_response() }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let listener = tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });

    let credentials = TestCredential(s3_url.clone().unwrap_or_default());
    let mut registry = Registry::with_builtins(&BuiltinOptions {
        binary_store: Some(Arc::new(PostgresBinaryStore(pool.clone()))),
        ..Default::default()
    });
    super::register(&mut registry, pool.clone());
    let run = async |kind: &str, config: Value, input: Value, tenant| {
        let output = registry
            .get(kind)
            .unwrap()
            .execute(NodeContext {
                node_id: "fixture",
                config: &config,
                inputs: PortItems::from([("main".into(), vec![input])]),
                run: RunInfo {
                    timezone: Default::default(),
                    run_id: &run_id,
                    tenant_id: Some(tenant),
                    manual: true,
                    input: &Value::Null,
                    variables: &Value::Null,
                },
                resumed: false,
                credentials: &credentials,
                collect_item_errors: false,
                cancellation: Default::default(),
                node_outputs: None,
                lineage: None,
                ai: None,
            })
            .await?;
        let NodeResult::Output(mut ports) = output else {
            panic!("expected output")
        };
        Ok::<_, NodeError>(ports.remove("main").unwrap().remove(0))
    };
    let download = |path| json!({"url": format!("{base}/{path}"), "responseFormat": "binary"});
    let file = run("core.http", download("file"), json!({}), tenant)
        .await
        .unwrap();
    assert_eq!(file["status"], 200);
    assert_eq!(file["headers"]["content-type"], "application/octet-stream");
    assert_eq!(file["binary"]["size"], test_data.len());
    assert!(file.get("body").is_none());
    assert!(file.to_string().len() < 512);
    let error = run("core.textFile", json!({}), file.clone(), tenant)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("file is not valid UTF-8"));

    let upload = json!({"url": format!("{base}/receive"), "method": "PUT", "bodyType": "binary"});
    let error = run("core.http", upload.clone(), file.clone(), Uuid::new_v4())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("binary object not found"));
    let ack = run("core.http", upload, file.clone(), tenant)
        .await
        .unwrap();
    assert_eq!(ack["status"], 204);
    if s3_url.is_some() {
        let ack = run(
            "integration.s3",
            json!({
                "operation": "upload", "key": KEY, "credential": Uuid::nil(),
            }),
            file,
            tenant,
        )
        .await
        .unwrap();
        assert_eq!(ack["size"], test_data.len());
        let downloaded = run(
            "integration.s3",
            json!({"operation":"download", "key": KEY, "credential": Uuid::nil()}),
            json!({}),
            tenant,
        )
        .await
        .unwrap();
        assert_eq!(downloaded["binary"]["size"], test_data.len());
        let listing = |prefix: &str| {
            run(
                "integration.s3",
                json!({"operation":"list", "prefix": prefix, "credential": Uuid::nil()}),
                json!({}),
                tenant,
            )
        };
        let listed = listing(KEY).await.unwrap();
        assert_eq!(listed["objects"][0]["key"], KEY);
        assert_eq!(listed["objects"][0]["size"], test_data.len());
        let marker = run(
            "integration.s3",
            json!({"operation":"createFolder", "key": format!("fixtures/{id}/café +%"), "credential": Uuid::nil()}),
            json!({}),
            tenant,
        )
        .await
        .unwrap();
        let listed = listing(marker["key"].as_str().unwrap()).await.unwrap();
        assert_eq!(listed["objects"][0]["key"], marker["key"]);
        assert_eq!(listed["objects"][0]["size"], 0);
        let credential = credentials.resolve(Uuid::nil()).await.unwrap();
        let s3 = bucket(&credential).unwrap().store;
        let object = s3.get(&Path::from(KEY)).await.unwrap();
        assert_eq!(object.bytes().await.unwrap(), test_data);
        let deleted = run(
            "integration.s3",
            json!({"operation":"delete", "key": KEY, "credential": Uuid::nil()}),
            json!({}),
            tenant,
        )
        .await
        .unwrap();
        assert_eq!(deleted["deleted"], true);
        assert_eq!(listing(KEY).await.unwrap()["objects"], json!([]));
        println!(
            "S3 round trip verified: {} bytes, HTTP output contained only a reference",
            test_data.len()
        );
    }

    for (path, message) in [
        ("truncated", "could not read binary source"),
        ("too-large", "64 MiB"),
        ("partial", "206"),
    ] {
        let error = run("core.http", download(path), json!({}), tenant)
            .await
            .unwrap_err();
        assert!(error.to_string().contains(message), "{path}: {error}");
    }
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM binary_objects WHERE tenant_id = $1 AND run_id = $2",
    )
    .bind(tenant)
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let expected = if s3_url.is_some() { 2 } else { 1 };
    assert_eq!(
        count, expected,
        "failed downloads must not leave staged files"
    );

    let text = "Käse & Kaffee — Київ\n今週";
    let text_file = run(
        "core.textFile",
        json!({"operation": "write"}),
        json!({"text": format!("\u{feff}{text}")}),
        tenant,
    )
    .await
    .unwrap();
    assert_eq!(
        run("core.textFile", json!({}), text_file, tenant)
            .await
            .unwrap(),
        json!({"text": text})
    );
    listener.abort();
}
