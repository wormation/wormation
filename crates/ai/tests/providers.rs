use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, post},
};
use serde_json::{Value, json};
use wormation_ai::{Chat, ChatModel, Client, EmbeddingModel, Message, Tool};
use wormation_credentials::{Resolved, descriptor};

const KEY: &str = "mock-provider-key-only-for-tests";

async fn mock_open_ai(
    State(attempts): State<Arc<AtomicUsize>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    assert_eq!(headers["authorization"], format!("Bearer {KEY}"));
    assert_eq!(body["messages"][0]["role"], "system");
    if attempts.fetch_add(1, Ordering::Relaxed) == 0 {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [("retry-after", "0")],
            Json(json!({})),
        );
    }
    (
        StatusCode::OK,
        [("x-opper-cost", "1000")],
        Json(json!({
            "cost": 123.4,
            "choices": [{"message": {"content": "Summary"}}],
            "usage": {"prompt_tokens": 10, "completion_tokens": 2},
        })),
    )
}

async fn mock_anthropic(headers: HeaderMap, Json(body): Json<Value>) -> Json<Value> {
    assert_eq!(headers["x-api-key"], KEY);
    assert_eq!(headers["anthropic-version"], "2023-06-01");
    assert_eq!(body["system"], "Summarize");
    assert_eq!(body["tools"][0]["name"], "lookup");
    Json(json!({
        "content": [{"type":"tool_use","id":"t1","name":"lookup","input":{"id":7}}],
        "usage":{"input_tokens":11,"output_tokens":5},
    }))
}

fn client(url: &str, kind: &str) -> Client {
    let mut fields = [
        ("baseUrl".to_owned(), url.to_owned()),
        ("inputPricePerMillion".to_owned(), "1".to_owned()),
        ("outputPricePerMillion".to_owned(), "2".to_owned()),
    ]
    .into_iter()
    .collect::<std::collections::BTreeMap<_, _>>();
    if kind != "ollama" {
        fields.insert("apiKey".to_owned(), KEY.to_owned());
    }
    let (public, secrets) = descriptor::by_id(kind)
        .unwrap()
        .split(fields, true)
        .unwrap();
    Client::from_credential(
        reqwest::Client::builder().no_proxy().build().unwrap(),
        &Resolved {
            kind: kind.into(),
            public,
            secrets,
        },
    )
    .unwrap()
}

fn request<'a>(messages: &'a [Message], tools: &'a [Tool]) -> Chat<'a> {
    Chat {
        model: "test-model",
        system: "Summarize",
        messages,
        tools,
        schema: None,
        max_tokens: 32,
        temperature: None,
    }
}

#[tokio::test]
async fn provider_clients_retry_rate_limits_decode_tools_and_preserve_embedding_order() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let api = Router::new()
        .route("/v1/chat/completions", post(mock_open_ai))
        .route("/v1/messages", post(mock_anthropic))
        .route("/v1/models", get(|| async { Json(json!({"data":[{"id":"test-model"}]})) }))
        .route("/v1/embeddings", post(|| async {
            Json(json!({"data":[{"index":1,"embedding":[0.0,1.0]},{"index":0,"embedding":[1.0,0.0]}],
                "usage":{"prompt_tokens":9}}))
        }))
        .with_state(attempts.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, api).await.unwrap() });
    let messages = [Message::User {
        text: "One order arrived".into(),
    }];
    let openai = client(&url, "openAiApi");
    let reply = openai.complete(request(&messages, &[])).await.unwrap();
    assert_eq!(reply.text, "Summary");
    assert_eq!(reply.usage.cost_micros, Some(14));
    assert_eq!(attempts.load(Ordering::Relaxed), 2);
    assert_eq!(openai.models(None).await.unwrap(), ["test-model"]);
    let ollama_url = url.strip_suffix("/v1").unwrap();
    assert_eq!(
        client(ollama_url, "ollama").models(None).await.unwrap(),
        ["test-model"]
    );
    assert_eq!(
        client(&url, "ollama").models(None).await.unwrap(),
        ["test-model"]
    );
    let batch = openai
        .track(uuid::Uuid::nil(), "openAiApi")
        .embed("test-model", &["first".into(), "second".into()])
        .await
        .unwrap();
    assert_eq!(batch.usage.detail.as_ref().unwrap().requests, 1);
    assert!(
        serde_json::to_value(&batch.usage)
            .unwrap()
            .get("detail")
            .is_none()
    );
    assert_eq!(batch.vectors, [vec![1.0, 0.0], vec![0.0, 1.0]],);
    let anthropic = client(&url, "anthropicApi");
    let tools = [Tool {
        name: "lookup".into(),
        description: "Lookup an order".into(),
        schema: json!({"type":"object"}),
    }];
    let reply = anthropic
        .complete(request(&messages, &tools))
        .await
        .unwrap();
    assert_eq!(reply.calls[0].arguments, json!({"id":7}));
    assert_eq!(reply.usage.input_tokens, 11);
    server.abort();
}
