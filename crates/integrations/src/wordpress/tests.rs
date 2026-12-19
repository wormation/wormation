use std::collections::BTreeMap;

use axum::{
    Json, Router,
    extract::{Path, Query},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect},
    routing::get,
};
use tokio::net::TcpListener;
use wormation_credentials::{CredentialResolver, ResolveError, SecretFields};
use wormation_db::Uuid;
use wormation_nodes::{BuiltinOptions, RunInfo};

use super::*;
mod operations;

const TOKEN: &str = "wp-fixture-token";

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

fn post(id: u64) -> Value {
    json!({
        "id": id, "link": format!("https://example.test/?p={id}"),
        "title": {"rendered": "Rust &amp; WordPress"},
        "content": {"rendered": "<p>Use <strong>this</strong>.</p><script>hidden()</script><style>hidden</style><img src='http://elsewhere.test' onerror='hidden()'><p>Safe text</p>"},
        "ignored": "not projected",
    })
}

fn context<'a>(
    config: &'a Value,
    input: &'a Value,
    inputs: PortItems,
    credentials: &'a dyn CredentialResolver,
) -> NodeContext<'a> {
    NodeContext {
        node_id: "fixture",
        config,
        inputs,
        run: RunInfo {
            timezone: Default::default(),
            run_id: "fixture-run",
            tenant_id: None,
            manual: true,
            input,
            variables: &Value::Null,
        },
        resumed: false,
        credentials,
        collect_item_errors: false,
        cancellation: Default::default(),
        node_outputs: None,
        lineage: None,
        ai: None,
    }
}

#[tokio::test]
async fn finds_bounded_pages_and_reads_posts_through_a_fixed_typed_subflow() {
    let app = Router::new()
        .route(
            POSTS_PATH,
            get(
                |Query(query): Query<BTreeMap<String, String>>, headers: HeaderMap| async move {
                    assert!(!headers.contains_key("authorization"));
                    assert_eq!(query["_fields"], "id,link,title,content");
                    assert_eq!(query["per_page"], "1");
                    assert!(!query.contains_key("_method"));
                    assert_eq!(query["search"], "Rust &_method=DELETE");
                    let id = match query["page"].as_str() {
                        "1" => 12,
                        "2" => 34,
                        _ => panic!("only the requested page should be fetched"),
                    };
                    ([("x-wp-totalpages", "2")], Json(json!([post(id)])))
                },
            ),
        )
        .route(
            &format!("{POSTS_PATH}/{{id}}"),
            get(|Path(id): Path<u64>, headers: HeaderMap| async move {
                match id {
                    7 if headers
                        .get("authorization")
                        .is_some_and(|value| value == format!("Bearer {TOKEN}").as_str()) =>
                    {
                        let mut post = post(id);
                        post["content"]["rendered"] =
                            json!(format!("<p>Private post</p><p>{TOKEN}</p>"));
                        Json(post).into_response()
                    }
                    7 => StatusCode::UNAUTHORIZED.into_response(),
                    8 => Redirect::temporary("http://127.0.0.1:1/other-site").into_response(),
                    _ => StatusCode::NOT_FOUND.into_response(),
                }
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let credential = TestCredential(origin.clone());
    let mut registry = Registry::with_builtins(&BuiltinOptions::default());
    register(&mut registry, &HttpOptions::default());
    let node = registry.get(KIND).unwrap();
    let run = |config: Value, argument: Value| {
        let node = node.clone();
        let trigger = registry.get(wormation_triggers::subflow::KIND).unwrap();
        let credential = &credential;
        async move {
            let schema = json!({"inputSchema":{
                "type":"object", "properties":{"id":{"type":"integer"}}
            }});
            let items = wormation_triggers::input::Input::Json
                .items(&argument, 1024 * 1024)
                .unwrap();
            let NodeResult::Output(inputs) = trigger
                .execute(context(
                    &schema,
                    &argument,
                    PortItems::from([(MAIN.into(), items)]),
                    credential,
                ))
                .await?
            else {
                panic!("expected subflow inputs")
            };
            let NodeResult::Output(mut outputs) = node
                .execute(context(&config, &argument, inputs, credential))
                .await?
            else {
                panic!("expected WordPress outputs")
            };
            Ok::<_, NodeError>(outputs.remove(MAIN).unwrap().remove(0))
        }
    };

    let search = |page: &str| json!({"siteOrigin": origin, "search":"{{ $json.term }}", "page":page, "pageSize":1});
    let term = json!({"term":"Rust &_method=DELETE"});
    let first = run(search("1"), term.clone()).await.unwrap();
    assert_eq!(first["posts"][0]["id"], 12);
    assert_eq!(first["posts"][0]["title"], "Rust & WordPress");
    let content = first["posts"][0]["content"].as_str().unwrap();
    assert!(content.starts_with("Use this"));
    assert!(content.ends_with("Safe text"));
    assert!(!content.contains("hidden"));
    assert!(first["posts"][0].get("ignored").is_none());
    assert_eq!(first["nextPage"], 2);
    let second = run(search("2"), term).await.unwrap();
    assert_eq!(second["posts"][0]["id"], 34);
    assert!(second["nextPage"].is_null());

    let args = json!({"id":7, "siteOrigin":"http://127.0.0.1:1", "credential":Uuid::new_v4()});
    let mut get = json!({
        "operation":"get", "siteOrigin": origin, "postId":"{{ $json.id }}", "credential":Uuid::nil()
    });
    let private = run(get.clone(), args.clone()).await.unwrap();
    assert_eq!(private["id"], 7);
    assert!(
        private["content"]
            .as_str()
            .unwrap()
            .starts_with("Private post")
    );
    assert!(!private.to_string().contains(TOKEN));
    for (id, message) in [(99, "not found (HTTP 404)"), (8, "HTTP 307")] {
        let error = run(get.clone(), json!({"id":id})).await.unwrap_err();
        assert!(error.to_string().contains(message));
    }
    get["siteOrigin"] = json!("http://127.0.0.1:1");
    assert!(
        run(get.clone(), args.clone())
            .await
            .unwrap_err()
            .to_string()
            .contains("exact origin")
    );
    get["siteOrigin"] = json!("{{ $json.siteOrigin }}");
    assert!(
        run(get, args)
            .await
            .unwrap_err()
            .to_string()
            .contains("fixed HTTP")
    );
    assert!(
        node.check_config(&json!({"siteOrigin":origin,"pageSize":26}))
            .is_err()
    );
    server.abort();
}
