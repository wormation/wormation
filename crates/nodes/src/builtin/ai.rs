use std::sync::Arc;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use wormation_ai::{
    CHAT_CREDENTIALS, Chat, ChatModel, Client, EMBEDDING_CREDENTIALS, EmbeddingModel, Message,
    Schema, Usage,
};

use super::descriptor;
use crate::{
    CredentialField, HttpOptions, MAIN, Node, NodeContext, NodeDescriptor, NodeError, NodeResult,
    PortItems, Registry,
    util::{KeyValue, config, schema},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Chat,
    Extract,
    Classify,
    Embed,
}

pub fn register(registry: &mut Registry, network: &HttpOptions) {
    let http = network.authenticated_client();
    for kind in [Kind::Chat, Kind::Extract, Kind::Classify, Kind::Embed] {
        registry.register(Arc::new(Ai {
            http: http.clone(),
            network: network.clone(),
            kind,
        }));
    }
}

struct Ai {
    http: reqwest::Client,
    network: HttpOptions,
    kind: Kind,
}

const CHAT_KEY: &[CredentialField] = &[CredentialField {
    field: "credential",
    types: CHAT_CREDENTIALS,
    required: true,
}];
const EMBED_KEY: &[CredentialField] = &[CredentialField {
    field: "credential",
    types: EMBEDDING_CREDENTIALS,
    required: true,
}];

#[derive(Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Config {
    credential: String,
    model: String,
    system: String,
    prompt: String,
    max_tokens: u32,
    temperature: Option<f32>,
    output_schema: Value,
    categories: Vec<KeyValue>,
    include_input: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            credential: String::new(),
            model: String::new(),
            system: String::new(),
            prompt: "{{ $json }}".into(),
            max_tokens: 1024,
            temperature: None,
            output_schema: Value::Null,
            categories: Vec::new(),
            include_input: false,
        }
    }
}

#[async_trait]
impl Node for Ai {
    fn descriptor(&self) -> NodeDescriptor {
        let (kind, name, description, icon) = match self.kind {
            Kind::Chat => (
                "ai.chat",
                "AI Chat",
                "Generate text for each input item.",
                "message-square-text",
            ),
            Kind::Extract => (
                "ai.extract",
                "AI Extract",
                "Extract JSON matching a schema.",
                "scan-text",
            ),
            Kind::Classify => (
                "ai.classify",
                "AI Classify",
                "Route each item to a configured category.",
                "tags",
            ),
            Kind::Embed => (
                "ai.embed",
                "Embeddings",
                "Create one embedding vector per input item.",
                "binary",
            ),
        };
        let mut fields = vec![
            schema::field("credential", "AI provider", "credential"),
            schema::field("model", "Model (optional override)", "aiModel"),
            schema::with(
                schema::with(
                    schema::field("prompt", "Input text", "text"),
                    "expression",
                    json!(true),
                ),
                "default",
                json!("{{ $json }}"),
            ),
        ];
        if self.kind != Kind::Embed {
            fields.extend([
                schema::with(
                    schema::field("system", "Instructions", "text"),
                    "expression",
                    json!(true),
                ),
                schema::field("maxTokens", "Maximum output tokens", "number"),
                schema::field("temperature", "Temperature", "number"),
            ]);
        }
        match self.kind {
            Kind::Extract => fields.push(schema::with(
                schema::field("outputSchema", "Result", "code"),
                "widget",
                json!("extractResult"),
            )),
            Kind::Classify => fields.push(schema::field(
                "categories",
                "Categories (name and description)",
                "keyValue",
            )),
            Kind::Embed => fields.push(schema::with(
                schema::field("includeInput", "Include input fields", "boolean"),
                "default",
                json!(false),
            )),
            _ => {}
        }
        let mut node = descriptor(kind, name, "AI", description, icon, schema::form(fields));
        node.credentials = if self.kind == Kind::Embed {
            EMBED_KEY
        } else {
            CHAT_KEY
        };
        if self.kind == Kind::Classify {
            node.outputs = vec!["other".into()];
            node.dynamic_outputs = true;
        }
        node
    }

    fn output_ports(&self, config: &Value) -> Vec<String> {
        if self.kind != Kind::Classify {
            return vec![MAIN.into()];
        }
        let cfg: Config = crate::util::config(config).unwrap_or_default();
        (0..cfg.categories.len())
            .map(|index| index.to_string())
            .chain(["other".into()])
            .collect()
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let cfg: Config = config(ctx.config)?;
        let id = cfg
            .credential
            .parse()
            .map_err(|_| NodeError::Config("select an AI provider credential".into()))?;
        let credential = ctx
            .credentials
            .resolve(id)
            .await
            .map_err(|error| NodeError::Execution(error.to_string()))?;
        let client = Client::from_credential(self.http.clone(), &credential)
            .map_err(provider)?
            .track(id, &credential.kind);
        if !self.network.allows(client.base_url()) {
            return Err(provider(wormation_ai::Error::Blocked));
        }
        let model = if !cfg.model.trim().is_empty() {
            cfg.model.trim()
        } else if let Some(model) = client.default_model() {
            model
        } else if let Some(model) = wormation_ai::inventory::fallback(
            &credential.kind,
            match self.kind {
                Kind::Extract | Kind::Classify => "ai.extract",
                _ => "ai.chat",
            },
        ) {
            model
        } else {
            return Err(NodeError::Config(
                "enter a model or set the credential's default model".into(),
            ));
        };
        if model.len() > 200 {
            return Err(NodeError::Config("model name exceeds 200 bytes".into()));
        }
        if cfg
            .temperature
            .is_some_and(|value| !(0.0..=1.0).contains(&value))
        {
            return Err(NodeError::Config(
                "temperature must be between 0 and 1".into(),
            ));
        }
        let extract = if self.kind == Kind::Extract {
            let raw = match &cfg.output_schema {
                Value::String(text) => serde_json::from_str(text)
                    .map_err(|_| NodeError::Config("output schema must be JSON".into()))?,
                value => value.clone(),
            };
            if raw["type"] != "object" {
                return Err(NodeError::Config(
                    "output schema must declare type object".into(),
                ));
            }
            let schema = serde_json::from_value::<Schema>(raw.clone()).map_err(|error| {
                NodeError::Config(format!("unsupported output schema: {error}"))
            })?;
            Some((raw, schema))
        } else {
            None
        };
        if self.kind == Kind::Classify
            && (cfg.categories.is_empty()
                || cfg.categories.len() > 50
                || cfg.categories.iter().any(|category| {
                    category.name.trim().is_empty() || category.name.eq_ignore_ascii_case("other")
                }))
        {
            return Err(NodeError::Config(
                "define 1–50 nonempty categories; `other` is reserved".into(),
            ));
        }
        let items = ctx.take_main();
        let base = ctx.scope();
        let mut output = PortItems::new();
        let mut errors = Vec::new();
        let mut usage = Usage::default();
        let mut lineage = ctx.output_sources();
        if self.kind == Kind::Embed {
            // Bound batches independently of the size of the node's input.
            for (batch_index, batch) in items.chunks(32).enumerate() {
                let mut inputs = Vec::new();
                let mut accepted = Vec::new();
                for (offset, item) in batch.iter().enumerate() {
                    let index = batch_index * 32 + offset;
                    match wormation_expr::render_string(
                        &cfg.prompt,
                        &base.item(item, &items, index),
                    ) {
                        Ok(input) => {
                            inputs.push(input);
                            accepted.push((index, item));
                        }
                        Err(error) => record_error(&ctx, &mut errors, index, item, error),
                    }
                }
                if inputs.is_empty() {
                    continue;
                }
                match client.embed(model, &inputs).await {
                    Ok(result) => {
                        usage.add(result.usage);
                        let rows = output.entry(MAIN.into()).or_default();
                        for ((index, item), vector) in accepted.into_iter().zip(result.vectors) {
                            let mut row = if cfg.include_input {
                                item.as_object().cloned().unwrap_or_default()
                            } else {
                                Default::default()
                            };
                            row.insert("embedding".into(), json!(vector));
                            rows.push(Value::Object(row));
                            lineage.record(MAIN, (0, index), None);
                        }
                    }
                    Err(error) => {
                        for (index, item) in accepted {
                            record_error(&ctx, &mut errors, index, item, &error);
                        }
                    }
                }
                if !ctx.collect_item_errors && !errors.is_empty() {
                    break;
                }
            }
            ctx.record_sources(lineage);
            return Ok(NodeResult::Ai {
                output,
                errors,
                usage,
            });
        }
        for (index, item) in items.iter().enumerate() {
            let scope = base.item(item, &items, index);
            let result: Result<(String, Value), NodeError> = async {
                let text = wormation_expr::render_string(&cfg.prompt, &scope)?;
                let mut instructions = wormation_expr::render_string(&cfg.system, &scope)?;
                if self.kind == Kind::Classify {
                    instructions.push_str("\nChoose exactly one category. Return only its name, or other if none match. Categories:\n");
                    for category in &cfg.categories {
                        instructions.push_str(&format!("- {}: {}\n", category.name, category.value));
                    }
                }
                let messages = [Message::User { text }];
                let request = || Chat {
                    model, system: &instructions, messages: &messages, tools: &[],
                    schema: extract.as_ref().map(|(raw, _)| raw),
                    max_tokens: cfg.max_tokens, temperature: cfg.temperature,
                };
                let mut reply = client.complete(request()).await.map_err(provider)?;
                usage.add(reply.usage.clone());
                if let Some((_, schema)) = &extract {
                    let parse = |text: &str| parse_structured_result(text, schema);
                    let value = match parse(&reply.text) {
                        Ok(value) => value,
                        Err(_) => {
                            reply = client.complete(request()).await.map_err(provider)?;
                            usage.add(reply.usage);
                            parse(&reply.text).map_err(NodeError::Execution)?
                        }
                    };
                    return Ok((MAIN.into(), value));
                }
                if self.kind == Kind::Classify {
                    let port = cfg.categories.iter().position(|category| category.name.eq_ignore_ascii_case(reply.text.trim()))
                        .map_or_else(|| "other".into(), |index| index.to_string());
                    return Ok((port, item.clone()));
                }
                Ok((MAIN.into(), json!({"text": reply.text, "usage": reply.usage})))
            }.await;
            match result {
                Ok((port, item)) => {
                    lineage.record(&port, (0, index), None);
                    output.entry(port).or_default().push(item);
                }
                Err(error) => record_error(&ctx, &mut errors, index, item, error),
            }
            if !ctx.collect_item_errors && !errors.is_empty() {
                break;
            }
        }
        ctx.record_sources(lineage);
        Ok(NodeResult::Ai {
            output,
            errors,
            usage,
        })
    }
}

pub(super) fn parse_structured_result(text: &str, schema: &Schema) -> Result<Value, String> {
    let value = serde_json::from_str(text).map_err(|_| "result is not JSON".to_owned())?;
    schema.check(&value)?;
    Ok(value)
}

fn provider(error: wormation_ai::Error) -> NodeError {
    NodeError::Execution(error.to_string())
}

pub(super) fn record_error(
    ctx: &NodeContext<'_>,
    errors: &mut Vec<crate::ItemError>,
    index: usize,
    item: &Value,
    error: impl std::fmt::Display,
) {
    if let Err(failure) = ctx.item_error(errors, index, item, error) {
        errors.push(crate::ItemError {
            item: item.clone(),
            error: failure.to_string(),
            origin: Some((0, index)),
        });
    }
}
