use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::{
    Json, Router,
    http::{HeaderMap, Uri},
    response::Redirect,
    routing::get,
};
use uuid::Uuid;
use wormation_credentials::{CredentialResolver, ResolveError, SecretFields};

use super::*;
use crate::builtin::http::HttpOptions;
use crate::{
    Node, NodeResult,
    builtin::test_support::{ctx, port},
};

async fn server(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{address}")
}

fn request() -> HttpRequest {
    HttpRequest::new(&HttpOptions::default(), None)
}

#[tokio::test]
async fn collects_bookmarks_in_order_from_relative_and_absolute_links() {
    // The server's own date could change between two runs.
    const DATE: (&str, &str) = ("date", "Thu, 01 Jan 2026 00:00:00 GMT");
    let app = Router::new()
        .route(
            "/bookmarks",
            get(|uri: Uri| async move {
                match uri.query() {
                    Some("collection=work") => (
                        [("x-bookmark-source", "first"), DATE],
                        Json(json!({
                            "data": {"entries": [{"url": "/one"}, {"url": "/two"}]},
                            "links": {"next": "?cursor=second"}
                        })),
                    ),
                    Some("cursor=second") => (
                        [("x-bookmark-source", "second"), DATE],
                        Json(json!({"data": {"entries": []}, "links": {"next": "last"}})),
                    ),
                    query => panic!("unexpected bookmark query: {query:?}"),
                }
            }),
        )
        .route(
            "/last",
            get(|headers: HeaderMap| async move {
                let host = headers["host"].to_str().unwrap();
                Json(json!({
                    "data": {"entries": [{"url": "/three"}]},
                    "links": {"next": format!("http://{host}/end")}
                }))
            }),
        )
        .route(
            "/end",
            get(|| async { Json(json!({"data": {"entries": [{"url": "/four"}]}})) }),
        );
    let base = server(app).await;
    let cfg = json!({
        "url": format!("{base}/bookmarks"),
        "query": [{"name": "collection", "value": "{{ $json.collection }}"}],
        "paginate": true,
        "paginationNext": "/links/next",
        "paginationItems": "/data/entries",
        "paginationMaxPages": 4,
        "paginationMaxItems": 4,
    });
    let input = json!({"collection": "work"});
    let node = request();
    let output = port(
        node.execute(ctx(&cfg, vec![input.clone()])).await.unwrap(),
        "main",
    );
    assert_eq!(output[0]["status"], 200);
    assert_eq!(output[0]["headers"]["x-bookmark-source"], "first");
    assert_eq!(
        output[0]["body"],
        json!([{"url": "/one"}, {"url": "/two"}, {"url": "/three"}, {"url": "/four"}])
    );
    let v2 = request().v2();
    let rows = port(
        v2.execute(ctx(&cfg, vec![input.clone()])).await.unwrap(),
        "main",
    );
    assert_eq!(Value::Array(rows), output[0]["body"]);
    let mut raw = cfg.clone();
    raw["useRawData"] = json!(true);
    let rows = port(
        v2.execute(ctx(&raw, vec![input.clone()])).await.unwrap(),
        "main",
    );
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["headers"]["x-bookmark-source"], "first");
    assert_eq!(rows[0]["body"], output[0]["body"]);

    let mut context = ctx(&cfg, vec![input.clone(), input.clone()]);
    context.collect_item_errors = true;
    let NodeResult::OutputWithErrors {
        output: both,
        errors,
    } = node.execute(context).await.unwrap()
    else {
        panic!("expected the second item to exhaust the shared page budget");
    };
    assert_eq!(both["main"], output);
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].item, input);
    assert!(errors[0].error.contains("page budget"));
}

struct TestCredential(String);

#[async_trait::async_trait]
impl CredentialResolver for TestCredential {
    async fn resolve(&self, _: Uuid) -> Result<Resolved, ResolveError> {
        Ok(Resolved {
            kind: "httpBearer".into(),
            public: BTreeMap::from([("origin".into(), self.0.clone())]),
            secrets: SecretFields::from_strings(BTreeMap::from([(
                "token".into(),
                "fixture-page-auth".into(),
            )])),
        })
    }
}

#[tokio::test]
async fn reapplies_auth_on_same_origin_and_never_sends_cross_origin_links_or_redirects() {
    let outside_calls = Arc::new(AtomicUsize::new(0));
    let outside = server(Router::new().route(
        "/outside",
        get({
            let calls = outside_calls.clone();
            move || async move {
                calls.fetch_add(1, Ordering::SeqCst);
                Json(json!({"results":[]}))
            }
        }),
    ))
    .await
        + "/outside";
    let app = Router::new()
        .route(
            "/same",
            get(|headers: HeaderMap| async move {
                assert_eq!(headers["authorization"], "Bearer fixture-page-auth");
                Json(json!({"results":[{"id": 1}], "next": "/last"}))
            }),
        )
        .route(
            "/last",
            get(|headers: HeaderMap| async move {
                assert_eq!(headers["authorization"], "Bearer fixture-page-auth");
                Json(json!({"results":[{"id": 2, "token":"fixture-page-auth"}]}))
            }),
        )
        .route(
            "/cross",
            get({
                let outside = outside.clone();
                move || async move { Json(json!({"results":[], "next": outside})) }
            }),
        )
        .route(
            "/redirect",
            get(move || async move { Redirect::temporary(&outside) }),
        );
    let base = server(app).await;
    let credentials = TestCredential(base.clone());
    let run = async |path: &str, authenticated: bool| {
        let config = json!({
            "url": format!("{base}/{path}"), "paginate": true,
            "authMode": if authenticated {"credential"} else {"none"}, "credential": Uuid::nil(),
        });
        let mut context = ctx(&config, vec![json!({})]);
        context.credentials = &credentials;
        request().execute(context).await
    };
    let data = port(run("same", true).await.unwrap(), "main");
    assert_eq!(data[0]["body"][0]["id"], 1);
    assert_eq!(data[0]["body"][1]["id"], 2);
    assert!(!data[0].to_string().contains("fixture-page-auth"));
    for paginate in [false, true] {
        let cfg = json!({"url":format!("{base}/last"),"paginate":paginate,
            "authMode":"credential","credential":Uuid::nil()});
        let mut context = ctx(&cfg, vec![json!({})]);
        context.credentials = &credentials;
        let rows = port(request().v2().execute(context).await.unwrap(), "main");
        assert!(!rows[0].to_string().contains("fixture-page-auth"));
        let item = if paginate {
            &rows[0]
        } else {
            &rows[0]["results"][0]
        };
        assert_eq!(item["id"], 2);
    }
    let error = run("cross", true).await.unwrap_err();
    assert!(error.to_string().contains("original origin"), "{error}");
    for authenticated in [false, true] {
        let error = run("redirect", authenticated).await.unwrap_err();
        assert!(error.to_string().contains("307"), "{error}");
    }
    assert_eq!(outside_calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn bounds_page_item_and_byte_counts_and_does_not_fetch_repeated_urls() {
    let first = json!({"results":[{"id":1}],"next":"/last"});
    let first_len = first.to_string().len();
    let last_calls = Arc::new(AtomicUsize::new(0));
    let loop_calls = Arc::new(AtomicUsize::new(0));
    let base = server(
        Router::new()
            .route("/first", get(move || async move { Json(first) }))
            .route(
                "/last",
                get({
                    let calls = last_calls.clone();
                    move || async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        Json(json!({"results":[{"id":2}]}))
                    }
                }),
            )
            .route(
                "/loop",
                get({
                    let calls = loop_calls.clone();
                    move || async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        Json(json!({"results":[], "next":"/loop#same-request"}))
                    }
                }),
            ),
    )
    .await;
    for (field, limit, message, followups) in [
        ("paginationMaxPages", 1, "page budget", 0),
        ("paginationMaxItems", 1, "item budget", 1),
        (
            "paginationMaxBytes",
            first_len + 5,
            "response byte budget",
            1,
        ),
    ] {
        last_calls.store(0, Ordering::SeqCst);
        let mut cfg = json!({"url": format!("{base}/first"), "paginate": true});
        cfg[field] = json!(limit);
        let mut context = ctx(&cfg, vec![json!({"origin": "first"})]);
        context.collect_item_errors = true;
        let NodeResult::OutputWithErrors { output, errors } =
            request().execute(context).await.unwrap()
        else {
            panic!("expected failed page chain");
        };
        assert!(output["main"].is_empty());
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].item, json!({"origin": "first"}));
        assert!(errors[0].error.contains(message), "{}", errors[0].error);
        assert_eq!(last_calls.load(Ordering::SeqCst), followups);
    }
    let cfg = json!({"url": format!("{base}/loop"), "paginate": true});
    let error = request()
        .execute(ctx(&cfg, vec![json!({})]))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("repeated a page URL"), "{error}");
    assert_eq!(loop_calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn checks_network_policy_and_bounds_the_whole_page_chain_timeout() {
    let base = server(
        Router::new()
            .route(
                "/first",
                get(|| async {
                    tokio::time::sleep(Duration::from_millis(650)).await;
                    Json(json!({"results":[], "next":"/last"}))
                }),
            )
            .route(
                "/last",
                get(|| async {
                    tokio::time::sleep(Duration::from_millis(650)).await;
                    Json(json!({"results":[]}))
                }),
            ),
    )
    .await;
    let cfg = json!({"url": format!("{base}/first"), "paginate": true, "timeoutSecs": 1});
    let guarded = HttpRequest::new(
        &HttpOptions {
            deny_private_networks: true,
        },
        None,
    );
    let error = guarded
        .execute(ctx(&cfg, vec![json!({})]))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("blocked"), "{error}");
    let error = request()
        .execute(ctx(&cfg, vec![json!({})]))
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("pagination exceeded the request timeout"),
        "{error}"
    );
    let bad_config = json!({"url": format!("{base}/first"), "paginate": true, "method":"POST"});
    assert!(
        request()
            .check_config(&bad_config)
            .unwrap_err()
            .contains("requires GET")
    );
}
