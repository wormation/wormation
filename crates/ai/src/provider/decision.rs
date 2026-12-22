//! Both wire formats normalize to answers keyed by the configured question name.
use super::*;
use serde::{Serialize, Serializer, ser::SerializeMap};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Api {
    OpenAi,
    Compatible,
    Opper,
    OpenRouter,
    TypeSafe,
}

impl Api {
    pub(super) fn for_endpoint(kind: &str, base: &Url) -> Option<Self> {
        match kind {
            OPPER_API => Some(Self::Opper),
            OPENROUTER_API => Some(Self::OpenRouter),
            "openAiApi" if base.as_str() == "https://api.typesafe.ai/v1/" => Some(Self::TypeSafe),
            "openAiApi" if base.host_str() == Some("api.openai.com") => Some(Self::OpenAi),
            "openAiApi" => Some(Self::Compatible),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Question {
    pub name: String,
    pub instructions: String,
    #[serde(flatten)]
    pub kind: QuestionKind,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum QuestionKind {
    Predicate,
    Choice {
        #[serde(rename(serialize = "choices"))]
        options: Vec<Choice>,
    },
    Score {
        levels: Vec<Level>,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Choice {
    pub value: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Level {
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

#[derive(Debug)]
pub struct Decision {
    pub usage: Usage,
    // Keep billed usage even if the answer is malformed or truncated.
    pub answers: Result<Value, Error>,
}

#[async_trait::async_trait]
pub trait DecisionModel: Send + Sync {
    async fn decide(
        &self,
        model: &str,
        input: &str,
        questions: &[Question],
    ) -> Result<Decision, Error>;
}

// Serialize directly to preserve user order even when serde_json::Map sorts keys.
#[derive(Serialize)]
struct SystemOne<'a> {
    model: &'a str,
    state: &'a str,
    questions: Ordered<'a, Question>,
}
struct Ordered<'a, T>(&'a [T]);

impl Serialize for Ordered<'_, Choice> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut map = s.serialize_map(Some(self.0.len()))?;
        for choice in self.0 {
            map.serialize_entry(
                &choice.value,
                if choice.description.is_empty() {
                    &choice.value
                } else {
                    &choice.description
                },
            )?;
        }
        map.end()
    }
}

impl Serialize for Ordered<'_, Question> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Selection<'a> {
            r#type: &'static str,
            instructions: &'a str,
            criteria: Ordered<'a, Choice>,
        }
        let mut map = s.serialize_map(Some(self.0.len()))?;
        for q in self.0 {
            match &q.kind {
                QuestionKind::Predicate => map.serialize_entry(
                    &q.name,
                    &json!({"type":"noul","instructions":q.instructions}),
                )?,
                QuestionKind::Choice { options } => map.serialize_entry(
                    &q.name,
                    &Selection {
                        r#type: "choice",
                        instructions: &q.instructions,
                        criteria: Ordered(options),
                    },
                )?,
                QuestionKind::Score { levels } => {
                    let criteria: Vec<_> = levels
                        .iter()
                        .map(|l| {
                            if l.description.is_empty() {
                                l.label.clone()
                            } else {
                                format!("{}: {}", l.label, l.description)
                            }
                        })
                        .collect();
                    map.serialize_entry(
                        &q.name,
                        &json!({"type":"score","instructions":q.instructions,"criteria":criteria}),
                    )?;
                }
            }
        }
        map.end()
    }
}

impl Client {
    pub(super) async fn decision_models(&self) -> Result<Vec<String>, Error> {
        let api = self.decision_api.ok_or(Error::Credential)?;
        let opper = api == Api::Opper;
        let mut ids = Vec::new();
        let mut offset = 0;
        while offset < MAX_MODELS {
            let path = match api {
                Api::Opper => format!(
                    "/v3/models?type=evaluation&sort=id&order=asc&offset={offset}&limit=200"
                ),
                Api::OpenRouter => "models?output_modalities=decisions".into(),
                _ => "models".into(),
            };
            let page = self.send(Method::GET, &path, None).await?;
            let rows = page[if opper { "models" } else { "data" }]
                .as_array()
                .ok_or(Error::Response("model list is missing"))?;
            for row in rows {
                if opper && row.get("type").is_some_and(|t| t != "evaluation") {
                    continue;
                }
                if let Some(id) = row["id"]
                    .as_str()
                    .filter(|id| !id.is_empty() && id.len() <= 200)
                    && (api != Api::OpenAi || id == "gpt-6-luna")
                    && !ids.iter().any(|existing| existing == id)
                {
                    ids.push(id.to_owned());
                    if ids.len() == MAX_MODELS {
                        return Ok(ids);
                    }
                }
            }
            if !opper || page["has_more"] != true {
                break;
            }
            let next = page["next_offset"]
                .as_u64()
                .unwrap_or((offset + rows.len()) as u64) as usize;
            if next <= offset || rows.is_empty() {
                return Err(Error::Response("invalid model pagination"));
            }
            offset = next;
        }
        Ok(ids)
    }
}

#[async_trait::async_trait]
impl DecisionModel for Client {
    #[tracing::instrument(target="wormation", name="gen_ai.decide", skip_all,
        fields(otel.kind="client",gen_ai.operation.name="decide",gen_ai.provider.name=?self.provider,
        gen_ai.response.model=tracing::field::Empty,gen_ai.usage.input_tokens=tracing::field::Empty,
        gen_ai.usage.output_tokens=tracing::field::Empty))]
    async fn decide(
        &self,
        model: &str,
        input: &str,
        questions: &[Question],
    ) -> Result<Decision, Error> {
        let api = self.decision_api.ok_or(Error::Credential)?;
        let system = matches!(api, Api::OpenRouter | Api::TypeSafe);
        let path = if api == Api::TypeSafe {
            "systemone"
        } else {
            "decisions"
        };
        let bytes = if system {
            serde_json::to_vec(&SystemOne {
                model,
                state: input,
                questions: Ordered(questions),
            })
        } else {
            serde_json::to_vec(&json!({"model":model,"input":input,"questions":questions}))
        }
        .map_err(|_| Error::RequestSize)?;
        let response = self
            .send_bytes(Method::POST, path, Some(bytes))
            .await
            .map_err(|e| match e {
                Error::Http(status @ (400 | 404 | 422)) => Error::Rejected(
                    status,
                    "check that the model supports decisions and all requested question types",
                ),
                other => other,
            })?;
        let raw = &response["usage"];
        let input_tokens = raw["input_tokens"].as_u64().unwrap_or_default();
        let cost = raw["cost"]
            .as_f64()
            .filter(|v| *v >= 0.0 && api == Api::OpenRouter)
            .map(|usd| usd * 1_000_000.)
            .or_else(|| self.decision_rate.map(|r| r * input_tokens as f64));
        let usage = Usage {
            model: response["model"]
                .as_str()
                .filter(|m| {
                    !m.is_empty() && m.len() <= 200 && m.chars().all(|c| c.is_ascii_graphic())
                })
                .unwrap_or(model)
                .into(),
            input_tokens,
            output_tokens: raw["output_tokens"].as_u64().unwrap_or_default(),
            cost_micros: cost.map(|v| v.round() as u64),
        };
        tracing::Span::current()
            .record("gen_ai.response.model", &usage.model)
            .record("gen_ai.usage.input_tokens", usage.input_tokens)
            .record("gen_ai.usage.output_tokens", usage.output_tokens);
        Ok(Decision {
            usage,
            answers: normalize(&response, questions, system),
        })
    }
}

// A JSON object decoded straight into Value would silently accept duplicate answers.
pub(super) fn check_keys(bytes: &[u8]) -> Result<(), Error> {
    #[derive(Deserialize)]
    struct Envelope {
        #[serde(deserialize_with = "unique")]
        answers: (),
    }
    fn unique<'de, D: serde::Deserializer<'de>>(d: D) -> Result<(), D::Error> {
        struct Answers;
        impl<'de> serde::de::Visitor<'de> for Answers {
            type Value = ();
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("decision answers")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
                let mut keys = HashSet::new();
                while let Some((key, _)) = map.next_entry::<String, serde::de::IgnoredAny>()? {
                    if !keys.insert(key) {
                        return Err(serde::de::Error::custom("duplicate answer"));
                    }
                }
                Ok(())
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(())
            }
        }
        d.deserialize_any(Answers)
    }
    serde_json::from_slice::<Envelope>(bytes)
        .map(|e| e.answers)
        .map_err(|_| invalid())
}

fn invalid() -> Error {
    Error::Response("missing or invalid decision answer")
}

#[test]
fn malformed_answers_and_tie_breaks() {
    let qs:Vec<Question>=serde_json::from_value(json!([{"type":"score","name":"s","instructions":"score","levels":[{"label":"z"},{"label":"a"}]}])).unwrap();
    let mut value =
        json!({"answers":{"s":{"type":"score","score":0.5,"probabilities":{"1":0.5,"0":0.5}}}});
    assert_eq!(normalize(&value, &qs, true).unwrap()["s"]["level"], "z");
    for bad in [
        json!({"truncated":true,"answers":value["answers"]}),
        json!({"answers":{}}),
        json!({"answers":{"s":{"type":"choice","choice":"z"}}}),
    ] {
        assert!(normalize(&bad, &qs, true).is_err());
    }
    value["answers"]["s"]["probabilities"]["1"] = json!(1.01);
    assert!(normalize(&value, &qs, true).is_err());
    assert!(check_keys(br#"{"answers":{"s":{},"s":{}}}"#).is_err());
    assert!(normalize(&json!({"answers":[{"name":"s","type":"score","score":0},{"name":"s","type":"refusal"}]}),&qs,false).is_err());
    let choices:Vec<Question>=serde_json::from_value(json!([{"type":"choice","name":"q","instructions":"team","options":[{"value":"a"},{"value":"b"}]}])).unwrap();
    assert!(
        normalize(
            &json!({"answers":[{"type":"choice","name":"q","choice":"c"}]}),
            &choices,
            false
        )
        .is_err()
    );
}
fn probability(v: &Value) -> Result<f64, Error> {
    v.as_f64()
        .filter(|p| (0.0..=1.0).contains(p))
        .ok_or_else(invalid)
}

fn normalize(response: &Value, questions: &[Question], system: bool) -> Result<Value, Error> {
    if response["truncated"] == true {
        return Err(Error::Response("decision input was truncated"));
    }
    let answers = &response["answers"];
    let mut result = json!({});
    if system {
        if answers.as_object().map(|a| a.len()) != Some(questions.len()) {
            return Err(invalid());
        }
    } else if answers.as_array().map(|a| a.len()) != Some(questions.len()) {
        return Err(invalid());
    }
    for q in questions {
        let a = if system {
            &answers[&q.name]
        } else {
            answers
                .as_array()
                .unwrap()
                .iter()
                .find(|a| a["name"] == q.name)
                .ok_or_else(invalid)?
        };
        result[&q.name] = answer(a, &q.kind, system)?;
    }
    Ok(result)
}

fn answer(a: &Value, kind: &QuestionKind, system: bool) -> Result<Value, Error> {
    if a["type"] == "refusal" {
        return Ok(json!({"type":"refusal","answer":null}));
    }
    let (mut output, keys, score): (Value, Vec<&str>, bool) = match kind {
        QuestionKind::Predicate if a["type"] == if system { "noul" } else { "predicate" } => {
            let p = probability(&a[if system { "noul" } else { "probability" }])?;
            return Ok(json!({"type":"predicate","answer":p>=0.5,"probability":p}));
        }
        QuestionKind::Choice { options }
            if a["type"] == "choice" && options.iter().any(|o| o.value == a["choice"]) =>
        {
            (
                json!({"type":"choice","answer":a["choice"]}),
                options.iter().map(|o| o.value.as_str()).collect(),
                false,
            )
        }
        QuestionKind::Score { levels }
            if a["type"] == "score"
                && a["score"]
                    .as_f64()
                    .is_some_and(|v| v >= 0. && v <= levels.len() as f64 - 1.) =>
        {
            (
                json!({"type":"score","answer":a["score"]}),
                levels.iter().map(|l| l.label.as_str()).collect(),
                true,
            )
        }
        _ => return Err(invalid()),
    };
    if let Some(confidence) = a.get("confidence") {
        output["confidence"] = json!(probability(confidence)?)
    }
    if let Some(values) = a.get("probabilities") {
        let mut probs = json!({});
        let mut add = |key: &Value, v: &Value, label: Option<&Value>| -> Result<(), Error> {
            let key = if score {
                let index = if system {
                    key.as_str().and_then(|k| k.parse::<usize>().ok())
                } else {
                    key.as_u64().map(|i| i as usize)
                }
                .ok_or_else(invalid)?;
                *keys.get(index).ok_or_else(invalid)?
            } else {
                key.as_str()
                    .filter(|k| keys.contains(k))
                    .ok_or_else(invalid)?
            };
            if label.is_some_and(|l| l != key) || probs.get(key).is_some() {
                return Err(invalid());
            }
            probs[key] = json!(probability(v)?);
            Ok(())
        };
        if system {
            for (key, v) in values.as_object().ok_or_else(invalid)? {
                add(&json!(key), v, None)?
            }
        } else {
            for row in values.as_array().ok_or_else(invalid)? {
                add(&row["value"], &row["probability"], row.get("label"))?
            }
        }
        if score && probs.as_object().unwrap().len() == keys.len() {
            let mut best = keys[0];
            for &k in &keys[1..] {
                if probs[k].as_f64() > probs[best].as_f64() {
                    best = k
                }
            }
            output["level"] = json!(best);
        }
        output["probabilities"] = probs;
    }
    Ok(output)
}
