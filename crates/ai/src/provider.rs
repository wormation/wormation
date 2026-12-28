use std::{collections::HashSet, time::Duration};

use reqwest::{Method, RequestBuilder, StatusCode, Url, header};
use serde::Deserialize;
use serde_json::{Value, json};
use wormation_credentials::{
    Resolved,
    descriptor::{OPENROUTER_API, OPPER_API},
};
use zeroize::Zeroizing;

use crate::{
    Chat, ChatModel, Completion, Embedding, EmbeddingModel, Error, MAX_OUTPUT_TOKENS,
    MAX_RESPONSE_BYTES, Message, ModelPurpose, Tool, ToolCall, Usage,
};

const MAX_REQUEST_BYTES: usize = 1024 * 1024;
const MAX_MODELS: usize = 200;
pub(crate) mod decision;
mod pricing;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Provider {
    Anthropic,
    Compatible,
    DeepSeek,
    Gemini,
    Opper,
    OpenRouter,
}

pub struct Client {
    tracking: Option<(uuid::Uuid, &'static str)>,
    http: reqwest::Client,
    provider: Provider,
    base: Url,
    key: Option<Zeroizing<String>>,
    default_model: Option<String>,
    input_rate: Option<f64>,
    output_rate: Option<f64>,
    decision_api: Option<decision::Api>,
}

impl Client {
    /// Use a pooled authenticated client with redirects and environment proxies disabled.
    pub fn from_credential(http: reqwest::Client, credential: &Resolved) -> Result<Self, Error> {
        let provider = match credential.kind.as_str() {
            "anthropicApi" => Provider::Anthropic,
            "openAiApi" | "ollama" => Provider::Compatible,
            OPPER_API => Provider::Opper,
            OPENROUTER_API => Provider::OpenRouter,
            _ => return Err(Error::Credential),
        };
        let key = credential
            .secrets
            .get("apiKey")
            .map(|key| Zeroizing::new(key.to_owned()));
        if credential.kind != "ollama" && key.as_ref().is_none_or(|key| key.trim().is_empty()) {
            return Err(Error::Credential);
        }
        let base = match provider {
            Provider::Opper => {
                Url::parse("https://api.opper.ai/v3/compat/").map_err(|_| Error::Endpoint)?
            }
            Provider::OpenRouter => {
                Url::parse("https://openrouter.ai/api/v1/").map_err(|_| Error::Endpoint)?
            }
            _ => wormation_credentials::edit::ai_base(
                &credential.kind,
                credential.public.get("baseUrl").map_or("", String::as_str),
            )
            .map_err(|_| Error::Endpoint)?,
        };
        let provider = if credential.kind == "openAiApi"
            && base.scheme() == "https"
            && base.port().is_none()
        {
            match (base.host_str(), base.path()) {
                (Some("api.deepseek.com"), "/" | "/v1/") => Provider::DeepSeek,
                (Some("generativelanguage.googleapis.com"), "/v1beta/openai/") => Provider::Gemini,
                _ => provider,
            }
        } else {
            provider
        };
        Ok(Self {
            tracking: None,
            decision_api: decision::Api::for_endpoint(&credential.kind, &base),
            http,
            provider,
            base,
            key,
            input_rate: rate(credential, "inputPricePerMillion"),
            output_rate: rate(credential, "outputPricePerMillion"),
            default_model: credential
                .public
                .get("model")
                .filter(|name| !name.is_empty())
                .cloned(),
        })
    }

    pub fn track(mut self, id: uuid::Uuid, kind: &str) -> Self {
        self.tracking = Some((id, crate::inventory::provider(kind, self.base.as_str())));
        self
    }

    pub fn base_url(&self) -> &Url {
        &self.base
    }

    pub fn default_model(&self) -> Option<&str> {
        self.default_model.as_deref()
    }

    pub async fn models(&self, purpose: Option<ModelPurpose>) -> Result<Vec<String>, Error> {
        if purpose == Some(ModelPurpose::Decision) {
            return self.decision_models().await;
        }
        let path = match (self.provider, purpose) {
            // Opper applies the bearer key's allowlist in every view. Ask for
            // provider-specific IDs even when the default view is curated.
            (Provider::Opper, _) => "models?view=all",
            (Provider::OpenRouter, Some(ModelPurpose::Embedding)) => "embeddings/models",
            _ => "models",
        };
        let (response, _) = self.send(Method::GET, path, None).await?;
        let choices = response["data"]
            .as_array()
            .ok_or(Error::Response("model list is missing"))?;
        let is_route = |model: &Value| model["opper"]["kind"] == "dynamic_route";
        let opper_chat =
            self.provider == Provider::Opper && purpose != Some(ModelPurpose::Embedding);
        let routes = choices.iter().filter(|model| opper_chat && is_route(model));
        let models = choices.iter().filter(|model| match self.provider {
            Provider::Opper if opper_chat => !is_route(model) && model["opper"]["type"] == "llm",
            Provider::Opper => !is_route(model) && model["opper"]["type"] == "embedding",
            _ => true,
        });
        let mut seen = HashSet::new();
        let ids = routes
            .chain(models)
            .filter_map(|choice| choice["id"].as_str())
            .filter(|id| !id.is_empty() && id.len() <= 200 && seen.insert(*id))
            .map(str::to_owned);
        // The unpaginated Opper catalogue is bounded by MAX_RESPONSE_BYTES.
        Ok(if self.provider == Provider::Opper {
            ids.collect()
        } else {
            ids.take(MAX_MODELS).collect()
        })
    }

    fn request(&self, method: Method, path: &str) -> Result<RequestBuilder, Error> {
        let url = self.base.join(path).map_err(|_| Error::Endpoint)?;
        let evaluation = self.provider == Provider::Opper
            && method == Method::GET
            && url.path() == "/v3/models"
            && path.starts_with("/v3/models?type=evaluation&");
        if url.origin() != self.base.origin()
            || !(evaluation || url.path().starts_with(self.base.path()))
        {
            return Err(Error::Endpoint);
        }
        let mut request = self
            .http
            .request(method, url)
            .timeout(Duration::from_secs(60));
        if let Some(key) = &self.key {
            request = match self.provider {
                Provider::Anthropic => {
                    let mut value =
                        header::HeaderValue::from_str(key).map_err(|_| Error::Credential)?;
                    value.set_sensitive(true);
                    request
                        .header("x-api-key", value)
                        .header("anthropic-version", "2023-06-01")
                }
                _ => request.bearer_auth(key.as_str()),
            };
        }
        Ok(request)
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<(Value, Option<u64>), Error> {
        let body = body.map(|body| serde_json::to_vec(&body).expect("JSON value serializes"));
        self.send_bytes(method, path, body).await
    }

    async fn send_bytes(
        &self,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
    ) -> Result<(Value, Option<u64>), Error> {
        if body
            .as_ref()
            .is_some_and(|body| body.len() > MAX_REQUEST_BYTES)
        {
            return Err(Error::RequestSize);
        }
        let mut request = self.request(method, path)?;
        if let Some(body) = body {
            request = request
                .header(header::CONTENT_TYPE, "application/json")
                .body(body);
        }
        let mut response = match request.try_clone() {
            Some(first) => {
                let result = wormation_observability::http_client::send(first)
                    .await
                    .map_err(|_| Error::Transport)?;
                let wait = result
                    .headers()
                    .get(header::RETRY_AFTER)
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| value.parse::<u64>().ok());
                if result.status() == StatusCode::TOO_MANY_REQUESTS
                    && wait.is_some_and(|seconds| seconds <= 5)
                {
                    drop(result);
                    tokio::time::sleep(Duration::from_secs(wait.unwrap_or_default())).await;
                    wormation_observability::http_client::send(request)
                        .await
                        .map_err(|_| Error::Transport)?
                } else {
                    result
                }
            }
            None => wormation_observability::http_client::send(request)
                .await
                .map_err(|_| Error::Transport)?,
        };
        if !response.status().is_success() {
            return Err(Error::Http(response.status().as_u16()));
        }
        let reported = if self.provider == Provider::Opper {
            pricing::opper_cost(response.headers())
        } else {
            None
        };
        let mut buffer = Vec::new();
        while let Some(bytes) = response.chunk().await.map_err(|_| Error::Transport)? {
            if buffer.len() + bytes.len() > MAX_RESPONSE_BYTES {
                return Err(Error::ResponseSize);
            }
            buffer.extend_from_slice(&bytes);
        }
        if matches!(path, "decisions" | "systemone") {
            decision::check_keys(&buffer)?;
        }
        let body_cost = pricing::take_json_cost(self.provider, path, &mut buffer);
        let value: Value =
            serde_json::from_slice(&buffer).map_err(|_| Error::Response("invalid JSON"))?;
        if let Some(key) = &self.key {
            // Avoid returning raw credentials even if the configured provider echoes its header.
            if contains_secret(&value, key) {
                return Err(Error::Response("response contained credential material"));
            }
        }
        if self.provider == Provider::OpenRouter
            && let Some(error) = openrouter_error(&value)
        {
            return Err(error);
        }
        Ok((value, reported.or(body_cost)))
    }
}

fn openrouter_error(response: &Value) -> Option<Error> {
    let choice = &response["choices"][0];
    let error = [&response["error"], &choice["error"]]
        .into_iter()
        .find(|error| !error.is_null());
    if error.is_none() && choice["finish_reason"] != "error" {
        return None;
    }
    let reason = match error.and_then(|error| error["code"].as_u64()) {
        Some(400) => "the request or model options are invalid",
        Some(401) => "the API key is invalid",
        Some(402) => "the provider account has insufficient credits",
        Some(403) => "access to the model was denied",
        Some(404) => "no compatible model endpoint is available",
        Some(429) => "the provider rate limit was reached",
        Some(500..=599) => "the upstream provider is unavailable",
        _ => "the completion failed",
    };
    Some(Error::Upstream(reason))
}

fn rate(credential: &Resolved, field: &str) -> Option<f64> {
    credential
        .public
        .get(field)?
        .parse::<f64>()
        .ok()
        .filter(|rate| rate.is_finite() && *rate >= 0.0)
}

fn contains_secret(value: &Value, key: &str) -> bool {
    match value {
        Value::String(text) => text.contains(key),
        Value::Array(values) => values.iter().any(|value| contains_secret(value, key)),
        Value::Object(object) => object
            .iter()
            .any(|(name, value)| name.contains(key) || contains_secret(value, key)),
        _ => false,
    }
}

impl Client {
    /// Only opt in where the adapter can request this combination. Arbitrary
    /// compatible endpoints have no common tool + structured output contract.
    pub fn agent_schema<'a>(&self, schema: &'a Value, tools: &[Tool]) -> Option<&'a Value> {
        fn closed(schema: &Value) -> bool {
            match schema["type"].as_str() {
                Some("object") => {
                    schema["additionalProperties"] == false
                        && schema["properties"]
                            .as_object()
                            .is_some_and(|p| p.values().all(closed))
                }
                Some("array") => closed(&schema["items"]),
                Some(_) => true,
                None => false,
            }
        }
        match self.provider {
            Provider::Anthropic if closed(schema) => Some(schema),
            Provider::OpenRouter => Some(schema),
            Provider::Compatible if self.base.as_str() == "https://api.openai.com/v1/" => {
                Some(schema)
            }
            Provider::Gemini | Provider::Opper if tools.is_empty() => Some(schema),
            _ => None,
        }
    }

    fn chat_body(&self, request: &Chat<'_>) -> Value {
        let anthropic = self.provider == Provider::Anthropic;
        let mut messages = Vec::with_capacity(request.messages.len() + 1);
        let deepseek_schema = request
            .schema
            .filter(|_| self.provider == Provider::DeepSeek);
        if let Some(schema) = deepseek_schema {
            messages.push(json!({"role":"system","content":format!(
                "{}\n\nReturn one JSON object matching this schema, without Markdown:\n{schema}",
                request.system
            )}));
        } else if !anthropic && !request.system.is_empty() {
            messages.push(json!({"role": "system", "content": request.system}));
        }
        for message in request.messages {
            if anthropic {
                anthropic_message(&mut messages, message);
            } else {
                messages.push(compatible_message(message, self.provider));
            }
        }
        let mut body = json!({
            "model": request.model, "messages": messages,
            "max_tokens": request.max_tokens.clamp(1, MAX_OUTPUT_TOKENS),
        });
        if anthropic && !request.system.is_empty() {
            body["system"] = json!(request.system);
        }
        if let Some(temperature) = request.temperature {
            body["temperature"] = json!(temperature);
        }
        if !request.tools.is_empty() {
            body["tools"] = json!(request.tools.iter().map(|tool| {
                if anthropic {
                    json!({"name": tool.name, "description": tool.description, "input_schema": tool.schema})
                } else {
                    json!({"type": "function", "function": {
                        "name": tool.name, "description": tool.description, "parameters": tool.schema,
                    }})
                }
            }).collect::<Vec<_>>());
            if self.provider == Provider::DeepSeek {
                // Thinking mode requires reasoning_content on every assistant
                // message in a tool conversation, including persisted history.
                body["thinking"] = json!({"type": "disabled"});
            }
        }
        if let Some(schema) = request.schema {
            if anthropic {
                body["output_config"] =
                    json!({"format": {"type": "json_schema", "schema": schema}});
            } else if deepseek_schema.is_some() {
                body["response_format"] = json!({"type": "json_object"});
            } else {
                body["response_format"] = json!({"type": "json_schema", "json_schema": {
                    "name": "result", "schema": schema,
                }});
            }
        }
        if self.provider == Provider::OpenRouter
            && (!request.tools.is_empty() || request.schema.is_some())
        {
            body["provider"] = json!({"require_parameters": true});
        }
        body
    }
}

#[async_trait::async_trait]
impl ChatModel for Client {
    #[tracing::instrument(target = "wormation", name = "gen_ai.chat", skip_all,
        fields(otel.kind = "client", gen_ai.operation.name = "chat", gen_ai.provider.name = ?self.provider,
        gen_ai.usage.input_tokens = tracing::field::Empty, gen_ai.usage.output_tokens = tracing::field::Empty))]
    async fn complete(&self, request: Chat<'_>) -> Result<Completion, Error> {
        let body = self.chat_body(&request);
        let path = if self.provider == Provider::Anthropic {
            "messages"
        } else {
            "chat/completions"
        };
        let (response, reported) = self.send(Method::POST, path, Some(body)).await.map_err(|error| {
            let Error::Http(status @ (400 | 422)) = error else {
                return error;
            };
            let hint = match (request.schema.is_some(), !request.tools.is_empty()) {
                (true, true) => "check that the model supports structured output together with tool calls",
                (true, false) => "check that the model supports structured output and accepts this JSON schema",
                (false, true) => "check that the model supports function calling and accepts the configured tool schemas",
                (false, false) => return error,
            };
            Error::Rejected(status, hint)
        })?;
        let completion = parse_completion(response, request.model, self, reported)?;
        tracing::Span::current()
            .record("gen_ai.usage.input_tokens", completion.usage.input_tokens)
            .record("gen_ai.usage.output_tokens", completion.usage.output_tokens);
        Ok(completion)
    }
}

fn anthropic_message(messages: &mut Vec<Value>, message: &Message) {
    match message {
        Message::User { text } => messages.push(json!({"role": "user", "content": text})),
        Message::Assistant { text, calls } => {
            let mut blocks = Vec::new();
            if !text.is_empty() {
                blocks.push(json!({"type": "text", "text": text}));
            }
            blocks.extend(calls.iter().map(|call| json!({"type": "tool_use", "id": call.id, "name": call.name, "input": call.arguments})));
            messages.push(json!({"role": "assistant", "content": blocks}));
        }
        Message::Tool { id, content } => {
            let block = json!({"type": "tool_result", "tool_use_id": id, "content": content});
            // Anthropic requires consecutive results for parallel calls in one user message.
            if let Some(blocks) = messages
                .last_mut()
                .filter(|last| last["role"] == "user")
                .and_then(|last| last["content"].as_array_mut())
            {
                blocks.push(block);
            } else {
                messages.push(json!({"role": "user", "content": [block]}));
            }
        }
    }
}

fn compatible_message(message: &Message, provider: Provider) -> Value {
    match message {
        Message::User { text } => json!({"role": "user", "content": text}),
        Message::Tool { id, content } => {
            json!({"role": "tool", "tool_call_id": id, "content": content})
        }
        Message::Assistant { text, calls } => {
            let mut message = json!({"role": "assistant", "content": text});
            if !calls.is_empty() {
                message["tool_calls"] = Value::Array(calls.iter().map(|call| {
                    let mut tool = json!({
                        "type": "function", "id": call.id,
                        "function": {"name": call.name, "arguments": call.arguments.to_string()},
                    });
                    if provider == Provider::Gemini && let Some(signature) = &call.gemini_thought_signature {
                        tool["extra_content"] = json!({"google":{"thought_signature":signature}});
                    }
                    tool
                }).collect());
            }
            message
        }
    }
}

fn parse_completion(
    response: Value,
    model: &str,
    client: &Client,
    reported: Option<u64>,
) -> Result<Completion, Error> {
    let provider = client.provider;
    let mut text = String::new();
    let mut calls = Vec::new();
    let usage = &response["usage"];
    let (input, output) = if provider == Provider::Anthropic {
        for block in response["content"]
            .as_array()
            .ok_or(Error::Response("content is missing"))?
        {
            match block["type"].as_str() {
                Some("text") => text.push_str(block["text"].as_str().unwrap_or_default()),
                Some("tool_use") => calls.push(ToolCall {
                    id: tool_string(&block["id"])?,
                    name: tool_string(&block["name"])?,
                    arguments: block["input"].clone(),
                    gemini_thought_signature: None,
                }),
                _ => {}
            }
        }
        ("input_tokens", "output_tokens")
    } else {
        let message = response
            .pointer("/choices/0/message")
            .ok_or(Error::Response("message is missing"))?;
        text.push_str(message["content"].as_str().unwrap_or_default());
        if let Some(results) = message["tool_calls"].as_array() {
            for call in results {
                let function = &call["function"];
                let arguments = function["arguments"]
                    .as_str()
                    .ok_or(Error::Response("tool arguments are missing"))?;
                let signature = if provider == Provider::Gemini {
                    call.pointer("/extra_content/google/thought_signature")
                        .and_then(Value::as_str)
                        .filter(|signature| !signature.is_empty())
                        .map(str::to_owned)
                } else {
                    None
                };
                calls.push(ToolCall {
                    id: tool_string(&call["id"])?,
                    name: tool_string(&function["name"])?,
                    arguments: serde_json::from_str(arguments)
                        .map_err(|_| Error::Response("tool arguments must be JSON"))?,
                    gemini_thought_signature: signature,
                });
            }
        }
        ("prompt_tokens", "completion_tokens")
    };
    if text.is_empty() && calls.is_empty() {
        return Err(Error::Response("no text or tool calls"));
    }
    let input = usage[input].as_u64();
    let output = usage[output].as_u64();
    let estimate = client
        .input_rate
        .zip(client.output_rate)
        .zip(input.zip(output))
        .map(|((i, o), (a, b))| i * a as f64 + o * b as f64);
    let mut usage = Usage {
        model: model.to_owned(),
        input_tokens: input.unwrap_or_default(),
        output_tokens: output.unwrap_or_default(),
        ..Usage::default()
    };
    client.price(&mut usage, model, reported, estimate);
    Ok(Completion { text, calls, usage })
}

fn tool_string(value: &Value) -> Result<String, Error> {
    value
        .as_str()
        .filter(|value| !value.is_empty() && value.len() <= 200)
        .map(str::to_owned)
        .ok_or(Error::Response("invalid tool name or ID"))
}

#[derive(Deserialize)]
struct EmbeddingResult {
    index: usize,
    embedding: Vec<f32>,
}

#[derive(Deserialize)]
struct EmbeddingResponse {
    data: Vec<EmbeddingResult>,
    #[serde(default)]
    usage: EmbeddingUsage,
}

#[derive(Default, Deserialize)]
struct EmbeddingUsage {
    #[serde(default)]
    prompt_tokens: Option<u64>,
}

#[async_trait::async_trait]
impl EmbeddingModel for Client {
    #[tracing::instrument(target = "wormation", name = "gen_ai.embeddings", skip_all,
        fields(otel.kind = "client", gen_ai.operation.name = "embeddings", gen_ai.provider.name = ?self.provider,
        gen_ai.usage.input_tokens = tracing::field::Empty))]
    async fn embed(&self, model: &str, input: &[String]) -> Result<Embedding, Error> {
        if self.provider == Provider::Anthropic {
            return Err(Error::NoEmbeddings);
        }
        let mut body = json!({"model": model, "input": input});
        if matches!(self.provider, Provider::Opper | Provider::OpenRouter) {
            body["encoding_format"] = json!("float");
        }
        let (response, reported) = self.send(Method::POST, "embeddings", Some(body)).await?;
        let mut response: EmbeddingResponse = serde_json::from_value(response)
            .map_err(|_| Error::Response("embeddings are missing or invalid"))?;
        response.data.sort_unstable_by_key(|row| row.index);
        if response.data.len() != input.len()
            || response.data.iter().enumerate().any(|(index, row)| {
                index != row.index
                    || row.embedding.is_empty()
                    || row.embedding.iter().any(|value| !value.is_finite())
            })
        {
            return Err(Error::Response(
                "embedding count, index, or values are invalid",
            ));
        }
        let mut usage = Usage {
            model: model.to_owned(),
            input_tokens: response.usage.prompt_tokens.unwrap_or_default(),
            ..Usage::default()
        };
        let estimate = self
            .input_rate
            .zip(response.usage.prompt_tokens)
            .map(|(rate, tokens)| rate * tokens as f64);
        self.price(&mut usage, model, reported, estimate);
        tracing::Span::current().record("gen_ai.usage.input_tokens", usage.input_tokens);
        Ok(Embedding {
            vectors: response.data.into_iter().map(|row| row.embedding).collect(),
            usage,
        })
    }
}

#[cfg(test)]
mod tests;
