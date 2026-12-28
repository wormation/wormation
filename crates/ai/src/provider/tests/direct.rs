use axum::extract::Path;

use super::*;
use crate::{Schema, Step};

const GEMINI: &str = "gemini-4-hydrogen";
const DEEPSEEK: &str = "deepseek-flash";
const MISTRAL: &str = "mistral-small-latest";
const SIGNATURE: &str = "Zml4dHVyZS1zaWduYXR1cmU=";

async fn models(Path(model): Path<String>, headers: HeaderMap) -> Json<Value> {
    bearer(&headers);
    Json(json!({"object":"list", "data":[{"id":model,"object":"model"}]}))
}

async fn chat(Path(model): Path<String>, headers: HeaderMap, Json(body): Json<Value>) -> Response {
    bearer(&headers);
    assert_eq!(body["model"], model);
    assert_eq!(body["max_tokens"], 128);
    let reject = |status| (status, Json(json!({"error":{"message":KEY}}))).into_response();
    if body["messages"][1]["content"] == "unsupported" {
        return reject(StatusCode::UNPROCESSABLE_ENTITY);
    }

    let message = if let Some(format) = body.get("response_format") {
        if model == DEEPSEEK {
            if format != &json!({"type":"json_object"})
                || !body["messages"][0]["content"]
                    .as_str()
                    .unwrap()
                    .contains(r#""label""#)
            {
                return reject(StatusCode::BAD_REQUEST);
            }
        } else {
            assert_eq!(format["type"], "json_schema");
            assert_eq!(
                format["json_schema"]["schema"]["properties"]["label"]["type"],
                "string"
            );
        }
        json!({"role":"assistant","content":r#"{"label":"order"}"#})
    } else if let Some(tools) = body.get("tools") {
        assert_eq!(tools[0]["function"]["name"], "lookup");
        let id = "ref000007";
        if let Some(result) = body["messages"].get(3) {
            assert_eq!(
                result,
                &json!({"role":"tool","tool_call_id":id,"content":"Order 7 is ready"})
            );
            let call = &body["messages"][2]["tool_calls"][0];
            assert_eq!(call["id"], id);
            if model == GEMINI && call["extra_content"]["google"]["thought_signature"] != SIGNATURE
            {
                return reject(StatusCode::BAD_REQUEST);
            }
            if model == GEMINI {
                let parallel = &body["messages"][2]["tool_calls"][1];
                assert_eq!(parallel["id"], "ref000008");
                assert!(parallel.get("extra_content").is_none());
                assert_eq!(body["messages"][4]["tool_call_id"], "ref000008");
            }
            if model == DEEPSEEK
                && body["thinking"]["type"] != "disabled"
                && !body["messages"][2]["reasoning_content"].is_string()
            {
                return reject(StatusCode::BAD_REQUEST);
            }
            json!({"role":"assistant","content":"Order ready"})
        } else {
            let mut call = json!({"id":id,"type":"function",
                "function":{"name":"lookup","arguments":"{\"id\":7}"}});
            if model == GEMINI {
                call["extra_content"] = json!({"google":{"thought_signature":SIGNATURE}});
            }
            let mut calls = vec![call];
            if model == GEMINI {
                calls.push(json!({"id":"ref000008","type":"function",
                    "function":{"name":"lookup","arguments":"{\"id\":8}"}}));
            }
            let mut message = json!({"role":"assistant","content":null,"tool_calls":calls});
            if model == DEEPSEEK && body["thinking"]["type"] != "disabled" {
                message["reasoning_content"] = json!("fixture continuation");
            }
            message
        }
    } else {
        json!({"role":"assistant","content":"Order ready"})
    };
    Json(json!({
        "choices":[{"index":0,"message":message}],
        "usage":{"prompt_tokens":12,"completion_tokens":4,"total_tokens":16}
    }))
    .into_response()
}

async fn contract(model: &'static str, official: &str) {
    let (public, secrets) = descriptor::by_id("openAiApi")
        .unwrap()
        .split(
            [
                ("baseUrl".into(), official.into()),
                ("apiKey".into(), KEY.into()),
                ("model".into(), model.into()),
            ]
            .into(),
            true,
        )
        .unwrap();
    let mut client = Client::from_credential(
        reqwest::Client::builder().no_proxy().build().unwrap(),
        &Resolved {
            kind: "openAiApi".into(),
            public,
            secrets,
        },
    )
    .unwrap();
    let official = Url::parse(official).unwrap();
    let path = official.path().trim_end_matches('/');
    assert_eq!(client.base_url().path(), format!("{path}/"));
    let app = Router::new()
        .route(&format!("/{{model}}{path}/models"), get(models))
        .route(&format!("/{{model}}{path}/chat/completions"), post(chat));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    client.base = Url::parse(&format!(
        "http://{}/{model}{path}/",
        listener.local_addr().unwrap()
    ))
    .unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    assert_eq!(client.default_model(), Some(model));
    assert_eq!(
        client.models(Some(ModelPurpose::Chat)).await.unwrap(),
        [model]
    );
    let messages = [Message::User {
        text: "Check order 7".into(),
    }];
    let request = Chat {
        model,
        system: "Help with orders.",
        messages: &messages,
        tools: &[],
        schema: None,
        max_tokens: 128,
        temperature: None,
    };
    let reply = client.complete(Chat { ..request }).await.unwrap();
    assert_eq!(reply.text, "Order ready");
    assert_eq!(
        reply.usage,
        Usage {
            detail: None,
            model: model.into(),
            input_tokens: 12,
            output_tokens: 4,
            cost_micros: None
        }
    );

    let schema = json!({"type":"object","properties":{"label":{"type":"string"}},
        "required":["label"],"additionalProperties":false});
    let structured = client
        .complete(Chat {
            schema: Some(&schema),
            ..request
        })
        .await;
    let tools = [Tool {
        name: "lookup".into(),
        description: "Read an order".into(),
        schema: json!({"type":"object","properties":{"id":{"type":"integer"}},"required":["id"]}),
    }];
    let reply = client
        .complete(Chat {
            tools: &tools,
            ..request
        })
        .await
        .unwrap();
    assert_eq!(reply.calls[0].arguments, json!({"id":7}));
    let id = reply.calls[0].id.clone();
    let assistant = Message::Assistant {
        text: reply.text,
        calls: reply.calls,
    };
    // The worker serializes assistant messages when the tool loop is suspended.
    let step = Step {
        message: assistant,
        tool: None,
        created_at: chrono::Utc::now(),
        usage: Some(reply.usage),
    };
    let persisted = serde_json::to_value(&step).unwrap();
    let visible = serde_json::to_value(step.without_provider_state()).unwrap();
    assert!(!visible.to_string().contains(SIGNATURE));
    let restored: Step = serde_json::from_value(persisted).unwrap();
    let mut history = vec![
        messages[0].clone(),
        restored.message,
        Message::Tool {
            id,
            content: "Order 7 is ready".into(),
        },
    ];
    if model == GEMINI {
        history.push(Message::Tool {
            id: "ref000008".into(),
            content: "Order 8 is ready".into(),
        });
    }
    let follow_up = client
        .complete(Chat {
            messages: &history,
            tools: &tools,
            ..request
        })
        .await;
    let unsupported = [Message::User {
        text: "unsupported".into(),
    }];
    let unsupported = client
        .complete(Chat {
            messages: &unsupported,
            tools: &tools,
            ..request
        })
        .await
        .unwrap_err();
    assert!(!unsupported.to_string().contains(KEY));
    assert!(matches!(unsupported, Error::Rejected(422, hint) if hint.contains("function calling")));

    // Check both features before reporting any transport gap.
    assert!(
        structured.is_ok() && follow_up.is_ok(),
        "{model}: structured = {structured:?}, post-tool = {follow_up:?}"
    );
    let object = serde_json::from_str(&structured.unwrap().text).unwrap();
    serde_json::from_value::<Schema>(schema)
        .unwrap()
        .check(&object)
        .unwrap();
    assert_eq!(object, json!({"label":"order"}));
    assert_eq!(follow_up.unwrap().text, "Order ready");
    server.abort();
}

#[tokio::test]
async fn gemini_compatible_contract() {
    contract(
        GEMINI,
        "https://generativelanguage.googleapis.com/v1beta/openai/",
    )
    .await;
}

#[tokio::test]
async fn deepseek_compatible_contract() {
    contract(DEEPSEEK, "https://api.deepseek.com").await;
}

#[tokio::test]
async fn mistral_compatible_contract() {
    contract(MISTRAL, "https://api.mistral.ai/v1").await;
}
