use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use axum::{
    Json, Router,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use wormation_credentials::descriptor;

use super::*;

mod decisions;
mod direct;

#[test]
fn agent_result_wire_contract_with_and_without_tools() {
    let mut client = client(OPPER_API, OPPER_URL);
    let schema = json!({"type":"object","properties":{"answer":{"type":"boolean"}},"required":["answer"],"additionalProperties":false});
    let lookup = [Tool {
        name: "lookup".into(),
        description: "Find order".into(),
        schema: json!({"type":"object"}),
    }];
    for (provider, base, plain, combined) in [
        (
            Provider::Anthropic,
            "https://api.anthropic.com/v1/",
            true,
            true,
        ),
        (
            Provider::Compatible,
            "https://api.openai.com/v1/",
            true,
            true,
        ),
        (
            Provider::Compatible,
            "http://127.0.0.1:11434/v1/",
            false,
            false,
        ),
        (
            Provider::Compatible,
            "https://example.test/v1/",
            false,
            false,
        ),
        (
            Provider::DeepSeek,
            "https://api.deepseek.com/v1/",
            false,
            false,
        ),
        (
            Provider::Gemini,
            "https://generativelanguage.googleapis.com/v1beta/openai/",
            true,
            false,
        ),
        (Provider::OpenRouter, OPENROUTER_URL, true, true),
        (Provider::Opper, OPPER_URL, true, false),
    ] {
        client.provider = provider;
        client.base = Url::parse(base).unwrap();
        for (tools, native) in [(&lookup[..], combined), (&[][..], plain)] {
            let request = Chat {
                model: "fixture",
                system: "instructions",
                messages: &[Message::User {
                    text: "ticket".into(),
                }],
                tools,
                schema: None,
                max_tokens: 128,
                temperature: None,
            };
            let legacy = client.chat_body(&request);
            let mut expected = if provider == Provider::Anthropic {
                json!({"model":"fixture","messages":[{"role":"user","content":"ticket"}],
                       "max_tokens":128,"system":"instructions"})
            } else {
                json!({"model":"fixture","messages":[{"role":"system","content":"instructions"},
                       {"role":"user","content":"ticket"}],"max_tokens":128})
            };
            if !tools.is_empty() {
                expected["tools"] = if provider == Provider::Anthropic {
                    json!([{"name":"lookup","description":"Find order","input_schema":{"type":"object"}}])
                } else {
                    json!([{"type":"function","function":{"name":"lookup","description":"Find order","parameters":{"type":"object"}}}])
                };
                if provider == Provider::DeepSeek {
                    expected["thinking"] = json!({"type":"disabled"});
                }
                if provider == Provider::OpenRouter {
                    expected["provider"] = json!({"require_parameters":true});
                }
            }
            assert_eq!(
                serde_json::to_vec(&legacy).unwrap(),
                serde_json::to_vec(&expected).unwrap()
            );
            let body = client.chat_body(&Chat {
                schema: client.agent_schema(&schema, tools),
                ..request
            });
            assert_eq!(body["tools"], legacy["tools"]);
            if !native {
                assert_eq!(body.to_string(), legacy.to_string());
                continue;
            }
            match provider {
                Provider::Anthropic => {
                    assert_eq!(body["output_config"]["format"]["schema"], schema)
                }
                _ => assert_eq!(body["response_format"]["json_schema"]["schema"], schema),
            }
            if provider == Provider::OpenRouter {
                assert_eq!(body["provider"]["require_parameters"], true)
            }
        }
    }
}

const KEY: &str = "gateway-key-only-for-tests";
const OPPER_URL: &str = "https://api.opper.ai/v3/compat/";
const OPENROUTER_URL: &str = "https://openrouter.ai/api/v1/";

fn client(kind: &str, official_url: &str) -> Client {
    let fields = [
        ("apiKey".to_owned(), KEY.to_owned()),
        ("model".to_owned(), "vendor/chat:stable".to_owned()),
        ("inputPricePerMillion".to_owned(), "1".to_owned()),
        ("outputPricePerMillion".to_owned(), "2".to_owned()),
    ];
    let descriptor = descriptor::by_id(kind).unwrap();
    assert!(descriptor.split(Default::default(), true).is_err());
    assert!(
        descriptor
            .split(
                [("baseUrl".to_owned(), "https://example.invalid/".to_owned())].into(),
                false
            )
            .is_err()
    );
    let (mut public, secrets) = descriptor.split(fields.into(), true).unwrap();
    // Even unexpected public metadata cannot redirect a gateway credential.
    public.insert("baseUrl".into(), "https://example.invalid/".into());
    let client = Client::from_credential(
        reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap(),
        &Resolved {
            kind: kind.into(),
            public,
            secrets,
        },
    )
    .unwrap();
    assert_eq!(client.base_url().as_str(), official_url);
    assert_eq!(client.default_model(), Some("vendor/chat:stable"));
    client
}

fn bearer(headers: &HeaderMap) {
    assert_eq!(headers["authorization"], format!("Bearer {KEY}"));
}

#[derive(Clone)]
struct Gateway {
    provider: Provider,
    attempts: Arc<AtomicUsize>,
}

async fn chat(
    State(gateway): State<Gateway>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    bearer(&headers);
    let model = body["model"].as_str().unwrap();
    match model {
        "vendor/missing-counts" => {
            return Json(json!({"choices":[{"message":{"content":"Ready"}}]})).into_response();
        }
        "vendor/bad-cost" => {
            return (
                [("x-opper-cost", "-0.123")],
                Json(json!({
                    "choices":[{"message":{"content":"Ready"}}],
                    "cost":"not a price","usage":{"prompt_tokens":10,"completion_tokens":2}
                })),
            )
                .into_response();
        }
        "vendor/invalid-key" => {
            return (
                StatusCode::UNAUTHORIZED,
                Json(json!({"error":{"message":KEY}})),
            )
                .into_response();
        }
        "vendor/secret-echo" => {
            return Json(json!({"choices":[{"message":{"content":KEY}}]})).into_response();
        }
        "vendor/upstream-error" => {
            return Json(json!({"error":{"code":404,"message":"raw upstream payload"}}))
                .into_response();
        }
        "vendor/choice-error" => {
            return Json(json!({
                "choices":[{"error":{"code":429,"message":"raw upstream payload"},
                    "message":{"content":"partial output"}}]
            }))
            .into_response();
        }
        _ => {}
    }

    assert_eq!(model, "vendor/chat:stable");
    assert_eq!(body["max_tokens"], 64);
    assert_eq!(body["messages"][0]["role"], "system");
    let needs_parameters = !body["tools"].is_null() || !body["response_format"].is_null();
    if gateway.provider == Provider::OpenRouter && needs_parameters {
        assert_eq!(body["provider"]["require_parameters"], true);
    } else {
        assert!(body.get("provider").is_none());
    }
    let message = if !body["response_format"].is_null() {
        assert_eq!(body["response_format"]["type"], "json_schema");
        let schema = &body["response_format"]["json_schema"];
        assert_eq!(schema["schema"]["properties"]["label"]["type"], "string");
        assert!(schema.get("strict").is_none());
        json!({"content":r#"{"label":"order"}"#})
    } else if !body["tools"].is_null() {
        assert_eq!(body["tools"][0]["function"]["name"], "lookup");
        if body["messages"][3].is_null() {
            json!({"content":null,"tool_calls":[{"id":"call-7","type":"function",
                "function":{"name":"lookup","arguments":"{\"id\":7}"}}]})
        } else {
            assert_eq!(body["messages"][2]["tool_calls"][0]["id"], "call-7");
            assert_eq!(
                body["messages"][3],
                json!({"role":"tool","tool_call_id":"call-7","content":"Order 7 is ready"})
            );
            json!({"content":"Ready"})
        }
    } else {
        if gateway.attempts.fetch_add(1, Ordering::Relaxed) == 0 {
            return (
                StatusCode::TOO_MANY_REQUESTS,
                [("retry-after", "0"), ("x-opper-cost", "1")],
            )
                .into_response();
        }
        json!({"content":"Ready"})
    };
    let price = if needs_parameters {
        "invalid"
    } else {
        "0.000842"
    };
    (
        [("x-opper-cost", price)],
        Json(json!({
            "cost":0.000123,
            "choices":[{"message": message}],
            "usage":{"prompt_tokens": 10, "completion_tokens": 2}
        })),
    )
        .into_response()
}

async fn embeddings(headers: HeaderMap, Json(body): Json<Value>) -> Response {
    bearer(&headers);
    assert_eq!(body["model"], "vendor/embedding");
    assert_eq!(body["input"], json!(["first", "second"]));
    assert_eq!(body["encoding_format"], "float");
    (
        [("x-opper-cost", "0")],
        Json(json!({
            "data": [{"index":1,"embedding":[0.0,1.0]},{"index":0,"embedding":[1.0,0.0]}],
            "usage": {"prompt_tokens":9}
        })),
    )
        .into_response()
}

async fn opper_models(
    Query(query): Query<std::collections::BTreeMap<String, String>>,
    headers: HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    assert_eq!(query.get("view").map(String::as_str), Some("all"));
    if headers["authorization"] == "Bearer revoked" {
        return Err(StatusCode::UNAUTHORIZED);
    }
    if headers["authorization"] == "Bearer restricted" {
        return Ok(Json(
            json!({"data":[{"id":"allowed/chat","opper":{"type":"llm"}}]}),
        ));
    }
    bearer(&headers);
    let embedding = json!({"id":"vendor/embedding","opper":{"type":"embedding"}});
    let mut data = vec![embedding.clone(), embedding];
    let description = "model metadata ".repeat(45);
    data.extend((0..1_250).map(|id| {
        json!({"id":format!("vendor/chat-{id}"),"opper":{"type":"llm","description":description}})
    }));
    data.push(json!({"id":"deepseek/deepseek-v4.1-flash-1214","opper":{"type":"llm"}}));
    data.push(json!({"id":"deepseek-v4.1-flash-1214","opper":{"type":"llm","kind":"pool"}}));
    data.push(json!({"id":"dynamic/my-mistral-large","opper":{"kind":"dynamic_route"}}));
    Ok(Json(json!({"data":data})))
}

#[tokio::test]
async fn gateway_contracts_cover_discovery_chat_tools_schema_and_embeddings() {
    for (kind, url, catalogue) in [
        (
            OPPER_API,
            OPPER_URL,
            Router::new().route("/models", get(opper_models)),
        ),
        (
            OPENROUTER_API,
            OPENROUTER_URL,
            Router::new()
                .route(
                    "/models",
                    get(|headers: HeaderMap| async move {
                        bearer(&headers);
                        Json(json!({"data":[{"id":"vendor/chat:stable"}]}))
                    }),
                )
                .route(
                    "/embeddings/models",
                    get(|headers: HeaderMap| async move {
                        bearer(&headers);
                        Json(json!({"data":[{"id":"vendor/embedding"}]}))
                    }),
                ),
        ),
    ] {
        let mut client = client(kind, url).track(uuid::Uuid::new_v4(), kind);
        let attempts = Arc::new(AtomicUsize::new(0));
        let api = Router::new().nest(
            client.base_url().path().trim_end_matches('/'),
            catalogue
                .route("/chat/completions", post(chat))
                .route("/embeddings", post(embeddings))
                .with_state(Gateway {
                    provider: client.provider,
                    attempts: attempts.clone(),
                }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let local = format!("http://{}", listener.local_addr().unwrap());
        client.base = Url::parse(&local)
            .unwrap()
            .join(client.base_url().path())
            .unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, api).await.unwrap() });

        let models = client.models(Some(ModelPurpose::Chat)).await.unwrap();
        if kind == OPPER_API {
            assert_eq!(models.len(), 1_253);
            assert_eq!(models[0], "dynamic/my-mistral-large");
            assert_eq!(models[1], "vendor/chat-0");
            assert_eq!(models[1251], "deepseek/deepseek-v4.1-flash-1214");
            assert_eq!(models[1252], "deepseek-v4.1-flash-1214");
            assert!(!models.iter().any(|id| id == "vendor/embedding"));
            client.key = Some(Zeroizing::new("restricted".into()));
            assert_eq!(client.models(None).await.unwrap(), ["allowed/chat"]);
            assert!(
                client
                    .models(Some(ModelPurpose::Embedding))
                    .await
                    .unwrap()
                    .is_empty()
            );
            client.key = Some(Zeroizing::new("revoked".into()));
            assert!(matches!(client.models(None).await, Err(Error::Http(401))));
            client.key = Some(Zeroizing::new(KEY.into()));
        } else {
            assert_eq!(models, ["vendor/chat:stable"]);
        }
        assert_eq!(client.models(None).await.unwrap(), models);
        assert_eq!(
            client.models(Some(ModelPurpose::Embedding)).await.unwrap(),
            ["vendor/embedding"]
        );

        let input = Message::User {
            text: "One order arrived".into(),
        };
        let request = Chat {
            model: client.default_model().unwrap(),
            system: "Summarize",
            messages: std::slice::from_ref(&input),
            tools: &[],
            schema: None,
            max_tokens: 64,
            temperature: None,
        };
        let reply = client.complete(Chat { ..request }).await.unwrap();
        assert_eq!(reply.text, "Ready");
        assert_eq!(reply.usage.model, "vendor/chat:stable");
        assert_eq!(
            reply.usage.cost_micros,
            Some(if kind == OPPER_API { 842 } else { 14 })
        );
        assert_eq!(
            reply.usage.detail.unwrap().reported,
            i64::from(kind == OPPER_API)
        );
        assert_eq!(attempts.load(Ordering::Relaxed), 2);
        let missing = client
            .complete(Chat {
                model: "vendor/missing-counts",
                ..request
            })
            .await
            .unwrap();
        assert_eq!(missing.usage.cost_micros, None);
        assert_eq!(missing.usage.detail.unwrap().priced, 0);
        let invalid = client
            .complete(Chat {
                model: "vendor/bad-cost",
                ..request
            })
            .await
            .unwrap();
        assert_eq!(invalid.usage.cost_micros, Some(14));
        assert_eq!(invalid.usage.detail.unwrap().reported, 0);

        let schema = json!({"type":"object","properties":{"label":{"type":"string"}}});
        let reply = client
            .complete(Chat {
                schema: Some(&schema),
                ..request
            })
            .await
            .unwrap();
        assert_eq!(reply.text, r#"{"label":"order"}"#);
        assert_eq!(
            reply.usage.cost_micros,
            Some(if kind == OPPER_API { 123 } else { 14 })
        );

        let tools = [Tool {
            name: "lookup".into(),
            description: "Find an order".into(),
            schema: json!({"type":"object"}),
        }];
        let reply = client
            .complete(Chat {
                tools: &tools,
                ..request
            })
            .await
            .unwrap();
        assert_eq!(reply.calls[0].arguments, json!({"id":7}));
        let messages = [
            input.clone(),
            Message::Assistant {
                text: reply.text,
                calls: reply.calls,
            },
            Message::Tool {
                id: "call-7".into(),
                content: "Order 7 is ready".into(),
            },
        ];
        let reply = client
            .complete(Chat {
                messages: &messages,
                tools: &tools,
                ..request
            })
            .await
            .unwrap();
        assert_eq!(reply.text, "Ready");

        let result = client
            .embed("vendor/embedding", &["first".into(), "second".into()])
            .await
            .unwrap();
        assert_eq!(result.vectors, [vec![1.0, 0.0], vec![0.0, 1.0]]);
        assert_eq!(result.usage.input_tokens, 9);
        assert_eq!(
            result.usage.cost_micros,
            Some(if kind == OPPER_API { 0 } else { 9 })
        );
        assert_eq!(result.usage.detail.unwrap().priced, 1);

        let error = client
            .complete(Chat {
                model: "vendor/invalid-key",
                ..request
            })
            .await
            .unwrap_err();
        assert!(matches!(error, Error::Http(401)));
        assert!(!error.to_string().contains(KEY));
        let error = client
            .complete(Chat {
                model: "vendor/secret-echo",
                ..request
            })
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            Error::Response("response contained credential material")
        ));
        assert!(!error.to_string().contains(KEY));
        if kind == OPENROUTER_API {
            for model in ["vendor/upstream-error", "vendor/choice-error"] {
                let error = client
                    .complete(Chat { model, ..request })
                    .await
                    .unwrap_err();
                assert!(matches!(error, Error::Upstream(_)));
                assert!(!error.to_string().contains("raw upstream payload"));
            }
        }
        server.abort();
    }
}
