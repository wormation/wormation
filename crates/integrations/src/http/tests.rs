use std::sync::atomic::{AtomicUsize, Ordering};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{Path, Query},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect},
    routing::get,
};
use futures_util::TryStreamExt;
use serde_json::Value;
use tokio::net::TcpListener;
use wormation_credentials::{CredentialResolver, ResolveError, Resolved, SecretFields};
use wormation_db::{DEFAULT_TENANT_ID, PgPool, binary, flows, queue};
use wormation_nodes::{BuiltinOptions, MAIN, PortItems, Registry, RunInfo};

use super::*;
use crate::PostgresBinaryStore;

const TOKEN: &str = "forgejo-fixture-token";

#[test]
fn dedicated_credentials_are_scoped_to_their_node_and_api_root() {
    let mut registry = Registry::with_builtins(&BuiltinOptions::default());
    register(&mut registry);
    for (provider, path, header, value) in [
        ("github", "/user", "authorization", "Bearer fixture"),
        ("gitlab", "/api/v4/user", "private-token", "fixture"),
        ("forgejo", "/api/v1/user", "authorization", "token fixture"),
    ] {
        let kind = format!("{provider}Api");
        let node = registry.get(&format!("integration.{provider}")).unwrap();
        let types = node.descriptor().credentials[0].types;
        assert_eq!(types[0], kind);
        assert_eq!(&types[1..], HTTP_CREDENTIALS);
        let descriptor = wormation_credentials::descriptor::by_id(&kind).unwrap();
        assert!(descriptor.testable());
        let (public, secrets) = descriptor
            .split(
                [
                    ("baseUrl".into(), "https://Git.Example:443/tools/".into()),
                    ("token".into(), "fixture".into()),
                ]
                .into(),
                true,
            )
            .unwrap();
        assert_eq!(public["baseUrl"], "https://git.example/tools");
        assert!(!public.contains_key("token"));
        let auth = Resolved {
            kind,
            public,
            secrets,
        };
        for root in [
            "https://git.example/tools",
            "https://git.example/tools-other",
            "https://other.example/tools",
        ] {
            let mut request = reqwest::Request::new(
                reqwest::Method::GET,
                format!("{root}{path}").parse().unwrap(),
            );
            let result = wormation_nodes::apply_http_credential(&mut request, &auth);
            if root == auth.public["baseUrl"] {
                assert!(result.is_ok());
                assert_eq!(request.headers()[header], value);
                assert!(request.headers()[header].is_sensitive());
            } else {
                assert!(result.is_err());
                assert!(request.headers().is_empty());
            }
        }
    }
}

struct TestCredential(String);

#[async_trait]
impl CredentialResolver for TestCredential {
    async fn resolve(&self, _: wormation_db::Uuid) -> Result<Resolved, ResolveError> {
        Ok(Resolved {
            kind: "httpBearer".into(),
            public: [("origin".into(), self.0.clone())].into(),
            secrets: SecretFields::from_strings([("token".into(), TOKEN.into())].into()),
        })
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn forgejo_extends_existing_operations_and_streams_only_the_selected_file(pool: PgPool) {
    let escaped = Arc::new(AtomicUsize::new(0));
    let external = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let redirect = format!("http://{}/outside", external.local_addr().unwrap());
    let target = Router::new().route(
        "/outside",
        get({
            let escaped = escaped.clone();
            move || {
                escaped.fetch_add(1, Ordering::SeqCst);
                async { StatusCode::OK }
            }
        }),
    );
    let external = tokio::spawn(async move { axum::serve(external, target).await.unwrap() });
    let bytes = Bytes::from_static(b"\x00\xffForgejo fixture\r\n");
    let routes = Router::new()
        .route(
            "/forgejo/api/v1/repos/acme/demo",
            get(|| async { Json(json!({"id":7,"name":"demo"})) }),
        )
        .route(
            "/forgejo/api/v1/repos/acme/demo/pulls/3",
            get(|| async { Json(json!({"number":3})) }),
        )
        .route(
            "/forgejo/api/v1/repos/acme/demo/pulls",
            get(|| async { Json(json!([{"number":3}])) }),
        )
        .route(
            "/forgejo/api/v1/repos/acme/demo/issues",
            get(|| async { Json(json!([{"number":2}])) })
                .post(|Json(body): Json<Value>| async move { (StatusCode::CREATED, Json(body)) }),
        )
        .route(
            "/forgejo/api/v1/repos/acme/{repo}/raw/{*file}",
            get({
                let bytes = bytes.clone();
                move |Path((repo, file)): Path<(String, String)>,
                      Query(query): Query<std::collections::BTreeMap<String, String>>,
                      headers: HeaderMap| {
                    let bytes = bytes.clone();
                    let redirect = redirect.clone();
                    async move {
                        assert_eq!(headers["authorization"], format!("Bearer {TOKEN}"));
                        if repo == "other" {
                            return StatusCode::FORBIDDEN.into_response();
                        }
                        if file == "redirect" {
                            return Redirect::temporary(&redirect).into_response();
                        }
                        assert_eq!(file, "folder/Résumé #1.bin");
                        assert_eq!(query["ref"], "feature/report & QA");
                        bytes.into_response()
                    }
                }
            }),
        );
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
            name: "Forgejo fixture",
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
    .unwrap();
    queue::claim_next(&pool, "forgejo-fixture")
        .await
        .unwrap()
        .unwrap();
    let run = run_id.to_string();
    let mut registry = Registry::with_builtins(&BuiltinOptions {
        binary_store: Some(Arc::new(PostgresBinaryStore(pool.clone()))),
        ..Default::default()
    });
    register(&mut registry);
    let node = registry.get("integration.forgejo").unwrap();
    let call = |operation: &str, repository: &str, path: &str| {
        let config = json!({
            "operation":operation, "owner":"acme", "repository":repository,
            "baseUrl":format!("{origin}/forgejo"), "credential":wormation_db::Uuid::nil(),
            "number":"3", "ref":"{{ $json.target }}", "filePath":"{{ $json.path }}",
            "body":"{\"title\":\"New issue\"}"
        });
        let input = json!({"target":"feature/report & QA","path":path});
        let run = run.as_str();
        let node = node.clone();
        let credentials = &credentials;
        async move {
            let result = node
                .execute(NodeContext {
                    node_id: "forgejo",
                    config: &config,
                    inputs: PortItems::from([(MAIN.into(), vec![input])]),
                    run: RunInfo {
                        timezone: Default::default(),
                        run_id: run,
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
                panic!("expected Forgejo output")
            };
            Ok::<_, NodeError>(ports.remove(MAIN).unwrap().remove(0))
        }
    };
    for (operation, expected) in [
        ("issues", json!([{"number":2}])),
        ("createIssue", json!({"title":"New issue"})),
        ("pullRequests", json!([{"number":3}])),
        ("pullRequest", json!({"number":3})),
        ("repository", json!({"id":7,"name":"demo"})),
    ] {
        assert_eq!(call(operation, "demo", "").await.unwrap()["body"], expected);
    }
    let result = call("file", "demo", "folder/Résumé #1.bin").await.unwrap();
    let id = result["binary"]["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(
        binary::size_in_run(&pool, tenant, run_id, id)
            .await
            .unwrap(),
        Some(bytes.len() as i64)
    );
    let actual: Vec<_> = binary::chunks(&pool, tenant, id)
        .try_collect()
        .await
        .unwrap();
    assert_eq!(actual.concat(), bytes);
    for (repository, path, error) in [
        ("other", "folder/Résumé #1.bin", "403"),
        ("demo", "redirect", "307"),
        ("demo", "folder/../secret", "traversal"),
    ] {
        assert!(
            call("file", repository, path)
                .await
                .unwrap_err()
                .to_string()
                .contains(error)
        );
    }
    assert_eq!(escaped.load(Ordering::SeqCst), 0);
    task.abort();
    external.abort();
}
