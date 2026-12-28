use super::*;
use crate::{DecisionModel, Question};
use axum::http::Uri;

fn questions() -> Vec<Question> {
    serde_json::from_value(json!([
        {"name":"spam","type":"predicate","instructions":"Is this spam?"},
        {"name":"team","type":"choice","instructions":"Which team?","options":[{"value":"shipping"},{"value":"billing"}]},
        {"name":"severity","type":"score","instructions":"How serious?","levels":[{"label":"low"},{"label":"medium"},{"label":"high"}]}
    ])).unwrap()
}

// OpenAI-format answer values recorded via Opper, 2026-12-22.
// Only the synthetic answers, model and token counts are retained.
fn recorded() -> Value {
    serde_json::from_str(include_str!("opper-gpt-6-luna.json")).unwrap()
}

async fn fixture(
    State(count): State<Arc<AtomicUsize>>,
    uri: Uri,
    headers: HeaderMap,
    body: String,
) -> Response {
    bearer(&headers);
    if uri.path() == "/v3/models" {
        if count.load(Ordering::SeqCst) == usize::MAX {
            return (StatusCode::FORBIDDEN, format!("private {KEY}")).into_response();
        }
        let query = uri.query().unwrap();
        assert!(query.starts_with("type=evaluation&sort=id&order=asc&offset="));
        if query.contains("offset=0&") {
            return Json(json!({"models":[{"id":"a"},{"id":"chat","type":"llm"},{"id":"embed","type":"embedding"}],"has_more":true,"next_offset":3})).into_response();
        }
        assert!(query.ends_with("offset=3&limit=200"));
        return Json(json!({"models":[{"id":"b","type":"evaluation"}],"has_more":false}))
            .into_response();
    }
    if uri.path().ends_with("/models") {
        if uri.path().starts_with("/api/") {
            assert_eq!(uri.query(), Some("output_modalities=decisions"))
        }
        if uri.path() == "/v3/compat/models" {
            assert_eq!(uri.query(), Some("view=all"));
            return Json(json!({"data":[{"id":"chat","opper":{"type":"llm"}},{"id":"embed","opper":{"type":"embedding"}}]})).into_response();
        }
        return Json(json!({"data":[{"id":"test"},{"id":"gpt-6-luna"}]})).into_response();
    }
    count.fetch_add(1, Ordering::SeqCst);
    let request: Value = serde_json::from_str(&body).unwrap();
    let model = request["model"].as_str().unwrap();
    if let Ok(status) = model.parse::<u16>() {
        return (
            StatusCode::from_u16(status).unwrap(),
            format!("private {KEY}"),
        )
            .into_response();
    }
    if model == "huge" {
        return "x".repeat(MAX_RESPONSE_BYTES + 1).into_response();
    }
    let system = matches!(uri.path(), "/api/v1/decisions" | "/v1/systemone");
    let qs = &request["questions"];
    let reversed = model == "reverse";
    assert_eq!(body.find("\"spam\"") < body.find("\"severity\""), !reversed);
    assert!(body.find("\"shipping\"") < body.find("\"billing\""));
    let mut reply = if system {
        assert_eq!(request["state"], "synthetic");
        assert_eq!(qs["spam"]["type"], "noul");
        assert_eq!(qs["team"]["criteria"]["billing"], "billing");
        assert_eq!(qs["severity"]["criteria"], json!(["low", "medium", "high"]));
        json!({"model":"resolved","usage":{"input_tokens":363,"output_tokens":4,"cost":0.0001},"answers":{
            "spam":{"type":"noul","noul":0.03},
            "team":{"type":"choice","choice":"billing","probabilities":{"billing":1,"shipping":0}},
            "severity":{"type":"score","score":0.99,"probabilities":{"0":0.15,"1":0.71,"2":0.14}}
        }})
    } else {
        assert!(matches!(
            uri.path(),
            "/v1/decisions" | "/v3/compat/decisions"
        ));
        assert_eq!(request["input"], "synthetic");
        assert_eq!(qs[1]["choices"][0]["value"], "shipping");
        assert_eq!(qs[if reversed { 2 } else { 0 }]["type"], "predicate");
        recorded()
    };
    if reversed {
        if system {
            reply["answers"]["spam"] = json!({"type":"refusal"});
            reply["answers"]["team"] = json!({"type":"choice","choice":"billing"});
            reply["answers"]["severity"] = json!({"type":"score","score":0.5});
        } else {
            reply["answers"][0] = json!({"name":"spam","type":"refusal"});
            reply["answers"][1] = json!({"name":"team","type":"choice","choice":"billing"});
            reply["answers"][2] = json!({"name":"severity","type":"score","score":0.5});
        }
    }
    ([("x-opper-cost", "0.000057")], Json(reply)).into_response()
}

#[tokio::test]
async fn decisions_wire_order_models_limits_and_errors() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let count = Arc::new(AtomicUsize::new(0));
    let router = Router::new().fallback(fixture).with_state(count.clone());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    for (kind, base) in [
        ("openAiApi", "https://api.openai.com/v1"),
        ("openAiApi", "https://custom.test/v1"),
        (OPPER_API, OPPER_URL),
        (OPENROUTER_API, OPENROUTER_URL),
        ("openAiApi", "https://api.typesafe.ai/v1"),
    ] {
        let mut c = if kind == "openAiApi" {
            let (public, secrets) = descriptor::by_id(kind)
                .unwrap()
                .split(
                    [
                        ("apiKey".into(), KEY.into()),
                        ("baseUrl".into(), base.into()),
                        ("inputPricePerMillion".into(), "1".into()),
                    ]
                    .into(),
                    true,
                )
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
        } else {
            client(kind, base)
        };
        let path = c.base.path();
        c.base = Url::parse(&format!("{origin}{path}")).unwrap();
        let ids = c.models(Some(ModelPurpose::Decision)).await.unwrap();
        if kind == OPPER_API {
            assert_eq!(ids, ["a", "b"]);
            assert_eq!(c.models(Some(ModelPurpose::Chat)).await.unwrap(), ["chat"]);
            assert_eq!(
                c.models(Some(ModelPurpose::Embedding)).await.unwrap(),
                ["embed"]
            );
            count.store(usize::MAX, Ordering::SeqCst);
            assert!(matches!(
                c.models(Some(ModelPurpose::Decision)).await,
                Err(Error::Http(403))
            ));
            count.store(0, Ordering::SeqCst);
        } else if base.contains("api.openai.com") {
            assert_eq!(ids, ["gpt-6-luna"])
        } else {
            assert_eq!(ids, ["test", "gpt-6-luna"])
        }
        let mut qs = questions();
        let start = count.load(Ordering::SeqCst);
        let d = c.decide("normal", "synthetic", &qs).await.unwrap();
        assert_eq!(count.load(Ordering::SeqCst), start + 1);
        assert_eq!(
            d.usage.cost_micros,
            Some(match kind {
                OPENROUTER_API => 100,
                OPPER_API => 57,
                _ => 363,
            })
        );
        assert_ne!(d.usage.model, "normal");
        let a = d.answers.unwrap();
        assert_eq!(a["spam"]["answer"], false);
        assert_eq!(a["team"]["answer"], "billing");
        assert_eq!(a["severity"]["level"], "medium");
        qs.reverse();
        let a = c
            .decide("reverse", "synthetic", &qs)
            .await
            .unwrap()
            .answers
            .unwrap();
        assert_eq!(count.load(Ordering::SeqCst), start + 2);
        assert_eq!(a["spam"], json!({"type":"refusal","answer":null}));
        assert!(a["severity"].get("level").is_none());
        assert!(a["team"].get("probabilities").is_none());
        for model in ["400", "401", "404", "422", "429", "529", "huge"] {
            let e = c
                .decide(model, "synthetic", &qs)
                .await
                .unwrap_err()
                .to_string();
            assert!(!e.contains(KEY) && !e.contains("private") && !e.contains("synthetic"));
            if matches!(model, "400" | "404" | "422") {
                assert!(e.contains("question types"))
            }
        }
        assert!(matches!(
            c.decide("test", &"x".repeat(MAX_REQUEST_BYTES), &qs).await,
            Err(Error::RequestSize)
        ));
    }
    server.abort();
}
