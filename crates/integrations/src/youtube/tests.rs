use std::{collections::BTreeMap, sync::Mutex};

use axum::{
    Json, Router,
    extract::{Query, State},
    http::HeaderMap,
    response::IntoResponse,
    routing::get,
};
use tokio::net::TcpListener;
use wormation_credentials::{CredentialResolver, ResolveError, SecretFields};
use wormation_db::Uuid;
use wormation_nodes::{RunInfo, execute_with_parameters};

use super::*;

const TOKEN: &str = "youtube-fixture-oauth-token";
const NEXT: &str = "page+/=";
type Seen = Arc<Mutex<Vec<String>>>;

struct TestCredential {
    origin: String,
    scope: &'static str,
}

#[async_trait]
impl CredentialResolver for TestCredential {
    async fn resolve(&self, id: Uuid) -> Result<Resolved, ResolveError> {
        assert_eq!(id, Uuid::nil());
        Ok(Resolved {
            kind: "oauth2AuthorizationCode".into(),
            public: [
                ("origin".into(), self.origin.clone()),
                ("scope".into(), self.scope.into()),
            ]
            .into(),
            secrets: SecretFields::from_strings([("accessToken".into(), TOKEN.into())].into()),
        })
    }
}

async fn run(
    node: &YouTube,
    config: Value,
    credential: &TestCredential,
    cursor: &str,
) -> Result<Value, NodeError> {
    let result = execute_with_parameters(
        node,
        NodeContext {
            node_id: "youtube",
            config: &config,
            inputs: PortItems::from([(MAIN.into(), vec![json!({"cursor":cursor})])]),
            run: RunInfo {
                timezone: Default::default(),
                run_id: "youtube-fixture",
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

async fn videos(
    State(seen): State<Seen>,
    Query(query): Query<BTreeMap<String, String>>,
    headers: HeaderMap,
) -> axum::response::Response {
    assert_eq!(headers["authorization"], format!("Bearer {TOKEN}"));
    assert_eq!(query["myRating"], "like");
    assert_eq!(query["part"], "snippet,contentDetails");
    assert_eq!(query["maxResults"], "2");
    assert!(query["fields"].contains("nextPageToken"));
    assert!(!query.contains_key("access_token"));
    let token = query.get("pageToken").map_or("", String::as_str);
    seen.lock().unwrap().push(token.to_owned());
    match token {
        "" => Json(json!({"items":[
            {"id":"video_A","snippet":{"title":"First","description":TOKEN,"publishedAt":"2026-03-01T10:00:00Z"},
             "contentDetails":{"duration":"PT4M"}}
        ],"nextPageToken":NEXT})).into_response(),
        NEXT => Json(json!({"items":[{"id":"video_B","snippet":{"channelTitle":"Fixture"}}]})).into_response(),
        "quota" => (StatusCode::FORBIDDEN, Json(json!({
            "error":{"message":TOKEN,"errors":[{"reason":"quotaExceeded"}]}
        }))).into_response(),
        "denied" => (StatusCode::FORBIDDEN, Json(json!({
            "error":{"errors":[{"reason":"insufficientPermissions"}]}
        }))).into_response(),
        "cycle" => Json(json!({"items":[],"nextPageToken":"cycle"})).into_response(),
        "empty" => Json(json!({})).into_response(),
        "oversized" => Json(json!({"items":[{"id":"a"},{"id":"b"},{"id":"c"}]})).into_response(),
        _ => panic!("unexpected page token"),
    }
}

#[tokio::test]
async fn lists_liked_videos_with_bounded_pagination_and_actionable_quota_errors() {
    let seen = Seen::default();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new()
        .route("/youtube/v3/videos", get(videos))
        .with_state(seen.clone());
    let fixture = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let node = YouTube {
        client: Client::new(&HttpOptions::default()),
        endpoint: Url::parse(&format!("{origin}/youtube/v3/videos")).unwrap(),
    };
    let credential = TestCredential {
        origin: origin.clone(),
        scope: READ_SCOPE,
    };
    let config = |pages| json!({"pageSize":2,"maxPages":pages,"pageToken":"{{ $json.cursor }}","credential":Uuid::nil()});
    let first = json!({"id":"video_A","title":"First","description":"[redacted]","publishedAt":"2026-03-01T10:00:00Z","duration":"PT4M"});
    let second = json!({"id":"video_B","channelTitle":"Fixture"});
    assert_eq!(
        run(&node, config(1), &credential, "").await.unwrap(),
        json!({"videos":[first], "nextPageToken":NEXT})
    );
    assert_eq!(*seen.lock().unwrap(), [""]);
    assert_eq!(
        run(&node, config(2), &credential, "").await.unwrap(),
        json!({"videos":[first, second], "nextPageToken":null})
    );
    assert_eq!(*seen.lock().unwrap(), ["", "", NEXT]);
    for (cursor, message) in [
        ("quota", "YouTube quota or rate limit reached"),
        ("denied", "rejected the OAuth grant"),
        ("cycle", CURSOR_ERROR),
        ("oversized", "exceeded the requested page size"),
    ] {
        let error = run(&node, config(2), &credential, cursor)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains(message), "{error}");
        assert!(!error.contains(TOKEN));
    }
    let broad = TestCredential {
        origin,
        scope: "https://www.googleapis.com/auth/youtube",
    };
    let error = run(&node, config(1), &broad, "")
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains(READ_SCOPE));
    assert_eq!(seen.lock().unwrap().len(), 7);
    assert_eq!(
        run(&node, config(2), &credential, "empty").await.unwrap(),
        json!({"videos":[], "nextPageToken":null})
    );
    assert!(node.check_config(&config(11)).is_err());
    fixture.abort();
}
