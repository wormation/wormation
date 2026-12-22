use std::{collections::BTreeSet, sync::Arc, time::Duration};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use reqwest::{Method, Url};
use rmcp::{
    ClientLifecycleMode, ClientServiceExt,
    model::{CallToolRequestParams, PaginatedRequestParams, ProtocolVersion},
    transport::{
        StreamableHttpClientTransport, streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
use serde::Deserialize;
use serde_json::{Value, json};
use wormation_ai::{
    CHAT_CREDENTIALS, Chat, ChatModel, Client, Completion, FlowToolResult, Message, Runtime,
    Schema, Step, Tool, ToolCall, Usage,
};
use wormation_credentials::Reference;

use super::{
    ai::parse_structured_result,
    descriptor,
    http_auth::{self, HTTP_CREDENTIALS},
};
use crate::{
    CredentialField, HttpOptions, Node, NodeContext, NodeDescriptor, NodeError, NodeResult,
    Registry,
    util::{config, schema},
};

const KEY: &[CredentialField] = &[CredentialField {
    field: "credential",
    types: CHAT_CREDENTIALS,
    required: true,
}];
const MCP_CREDENTIALS: &[&str] = &["mcpServer"];
const MAX_TOOL_BYTES: usize = 16 * 1024;
const MAX_TRANSCRIPT_BYTES: usize = 512 * 1024;
const MAX_MESSAGE_BYTES: usize = 32 * 1024;
const MAX_RESULT_SCHEMA_BYTES: usize = 16 * 1024;

pub fn register(registry: &mut Registry, network: &HttpOptions) {
    let agent = Agent {
        native_results: false,
        http: network.authenticated_client(),
        network: network.clone(),
    };
    registry.register(Arc::new(agent.clone()));
    registry
        .register_version(
            2,
            Arc::new(Agent {
                native_results: true,
                ..agent
            }),
        )
        .expect("AI Agent v2");
}

#[derive(Clone)]
struct Agent {
    native_results: bool,
    http: reqwest::Client,
    network: HttpOptions,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Config {
    credential: String,
    model: String,
    system: String,
    prompt: Option<String>,
    session_key: String,
    max_steps: Option<usize>,
    max_tokens: Option<u64>,
    max_seconds: Option<i64>,
    tools: Value,
    skills: Value,
    output_schema: Value,
    repair_output: bool,
}

struct StructuredResult {
    json_schema: Value,
    validator: Schema,
    repair: bool,
}

impl StructuredResult {
    fn parse(value: &Value, repair: bool) -> Result<Option<Self>, String> {
        if value.is_null() || value.as_str().is_some_and(|text| text.trim().is_empty()) {
            return if repair {
                Err("set a final result schema to enable repair".into())
            } else {
                Ok(None)
            };
        }
        let json_schema = match value {
            Value::String(text) if text.len() <= MAX_RESULT_SCHEMA_BYTES => {
                serde_json::from_str(text).map_err(|_| "final result schema must be JSON")?
            }
            Value::String(_) => return Err("final result schema exceeds 16 KiB".into()),
            value
                if wormation_expr::value_size(value)
                    .is_ok_and(|bytes| bytes <= MAX_RESULT_SCHEMA_BYTES) =>
            {
                value.clone()
            }
            _ => return Err("final result schema exceeds 16 KiB".into()),
        };
        if json_schema["type"] != "object" {
            return Err("final result schema must declare type object".into());
        }
        let validator = serde_json::from_value(json_schema.clone())
            .map_err(|error| format!("unsupported final result schema: {error}"))?;
        Ok(Some(Self {
            json_schema,
            validator,
            repair,
        }))
    }
}

#[derive(Deserialize)]
struct ToolSpec {
    #[serde(default, rename = "previewAutomatic")]
    preview_automatic: bool,
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default = "object_schema")]
    schema: Value,
    #[serde(flatten)]
    action: Action,
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum Action {
    Flow {
        flow_id: String,
    },
    Http {
        url: String,
        method: Option<String>,
        credential: Option<String>,
    },
    Mcp {
        credential: String,
        remote_tool: String,
        #[serde(default)]
        pinned: bool,
    },
    #[serde(skip)]
    LoadSkill(Vec<wormation_ai::SkillBinding>),
}

fn object_schema() -> Value {
    json!({"type": "object"})
}

fn tools(value: &Value) -> Result<Vec<ToolSpec>, NodeError> {
    let specs: Vec<ToolSpec> = match value {
        Value::Null => return Ok(Vec::new()),
        Value::String(text) if text.trim().is_empty() => return Ok(Vec::new()),
        Value::String(text) => serde_json::from_str(text),
        value => serde_json::from_value(value.clone()),
    }
    .map_err(|_| {
        NodeError::Config("tools must be a JSON array of flow, http, or mcp tool objects".into())
    })?;
    let mut names = BTreeSet::new();
    if specs.len() > 16
        || specs.iter().any(|tool| {
            tool.name.is_empty()
                || tool.name.len() > 64
                || !tool
                    .name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
                || !names.insert(&tool.name)
        })
    {
        return Err(NodeError::Config(
            "define at most 16 tools with unique URL-safe names (up to 64 bytes)".into(),
        ));
    }
    Ok(specs)
}

/// Arguments are checked with the authored subset, except for MCP tools, whose
/// schemas come from third-party servers and may use any standard keyword.
enum ArgumentCheck {
    Local(Schema),
    Mcp(Box<jsonschema::Validator>),
}

impl ArgumentCheck {
    fn check(&self, arguments: &Value) -> Result<(), String> {
        match self {
            Self::Local(schema) => schema.check(arguments),
            // Masked errors keep argument values out of run errors.
            Self::Mcp(validator) => validator
                .validate(arguments)
                .map_err(|error| format!("${}: {}", error.instance_path(), error.masked())),
        }
    }
}

/// Compiles a remote schema without references, so validation never fetches
/// anything and its cost cannot grow through nested definitions.
fn mcp_schema(schema: &Value) -> Result<jsonschema::Validator, String> {
    if schema["type"] != "object" {
        return Err("it must declare type object".into());
    }
    let mut pending = vec![schema];
    while let Some(value) = pending.pop() {
        match value {
            Value::Object(object) => {
                if ["$ref", "$dynamicRef", "$recursiveRef"]
                    .iter()
                    .any(|key| object.get(*key).is_some_and(Value::is_string))
                {
                    return Err("schema references are not supported".into());
                }
                pending.extend(object.values());
            }
            Value::Array(array) => pending.extend(array),
            _ => {}
        }
    }
    jsonschema::options()
        .with_pattern_options(jsonschema::PatternOptions::regex())
        .build(schema)
        .map_err(|error| error.to_string())
}

fn agent_tools(value: &Value, skills: &Value) -> Result<Vec<ToolSpec>, NodeError> {
    let mut allowed = tools(value)?;
    for tool in &allowed {
        if matches!(tool.action, Action::Mcp { pinned: true, .. }) {
            mcp_schema(&tool.schema).map_err(|error| {
                NodeError::Config(format!(
                    "unsupported MCP input schema for `{}`: {error}",
                    tool.name
                ))
            })?;
        }
    }
    let bindings = wormation_ai::skill_bindings(skills).map_err(NodeError::Config)?;
    if bindings.is_empty() {
        return Ok(allowed);
    }
    if allowed.len() >= 16 || allowed.iter().any(|t| t.name == "load_skill") {
        return Err(NodeError::Config(
            "skills reserve one tool slot and the name load_skill".into(),
        ));
    }
    if bindings
        .iter()
        .flat_map(|b| b.bindings.values())
        .any(|name| !allowed.iter().any(|t| &t.name == name))
    {
        return Err(NodeError::Config(
            "bind skill aliases to configured tools".into(),
        ));
    }
    allowed.push(ToolSpec {
        preview_automatic: true,
        name: "load_skill".into(),
        description: String::new(),
        schema: json!({
            "type":"object", "properties":{"id":{"type":"string"}},
            "required":["id"], "additionalProperties":false
        }),
        action: Action::LoadSkill(bindings),
    });
    Ok(allowed)
}

#[async_trait]
impl Node for Agent {
    fn descriptor(&self) -> NodeDescriptor {
        let mut node = descriptor(
            "ai.agent",
            "AI Agent",
            "AI",
            "Use a model with explicitly configured tools and optional conversation memory.",
            "bot",
            schema::form(vec![
                schema::field("credential", "AI provider", "credential"),
                schema::field("model", "Model (optional override)", "aiModel"),
                schema::with(
                    schema::field("system", "Instructions", "text"),
                    "expression",
                    json!(true),
                ),
                schema::with(
                    schema::with(
                        schema::field("prompt", "Input text", "text"),
                        "expression",
                        json!(true),
                    ),
                    "default",
                    json!("{{ $json }}"),
                ),
                schema::with(
                    schema::field("sessionKey", "Session key (optional)", "string"),
                    "expression",
                    json!(true),
                ),
                schema::with(
                    schema::with(
                        schema::field("tools", "Tools", "code"),
                        "widget",
                        json!("agentTools"),
                    ),
                    "httpCredentials",
                    json!(HTTP_CREDENTIALS),
                ),
                schema::with(
                    schema::with(
                        schema::field("skills", "Skills", "code"),
                        "widget",
                        json!("agentSkills"),
                    ),
                    "runtimeExpression",
                    json!(false),
                ),
                schema::with(
                    schema::with(
                        schema::field("outputSchema", "Result", "code"),
                        "widget",
                        json!("agentResult"),
                    ),
                    "runtimeExpression",
                    json!(false),
                ),
                schema::with(
                    schema::with(
                        schema::field("repairOutput", "Repair an invalid final result", "boolean"),
                        "widget",
                        json!("agentRepair"),
                    ),
                    "runtimeExpression",
                    json!(false),
                ),
                schema::with(
                    schema::field("maxSteps", "Maximum model steps", "number"),
                    "widget",
                    json!("agentLimits"),
                ),
                schema::with(
                    schema::field("maxTokens", "Maximum tokens per item", "number"),
                    "widget",
                    json!("agentLimit"),
                ),
                schema::with(
                    schema::field("maxSeconds", "Maximum seconds per item", "number"),
                    "widget",
                    json!("agentLimit"),
                ),
            ]),
        );
        node.credentials = KEY;
        node
    }

    fn check_config(&self, value: &Value) -> Result<(), String> {
        agent_tools(&value["tools"], &value["skills"]).map_err(|e| e.to_string())?;
        StructuredResult::parse(&value["outputSchema"], value["repairOutput"] == true).map(|_| ())
    }

    fn additional_credentials(&self, config: &Value) -> Result<Vec<Reference>, String> {
        tools(&config["tools"])
            .map_err(|error| error.to_string())?
            .into_iter()
            .filter_map(|tool| match tool.action {
                Action::Http {
                    credential: Some(id),
                    ..
                } => Some((id, HTTP_CREDENTIALS)),
                Action::Mcp { credential, .. } => Some((credential, MCP_CREDENTIALS)),
                _ => None,
            })
            .map(|(id, allowed_types)| {
                Ok(Reference {
                    id: id.parse().map_err(|_| "invalid tool credential ID")?,
                    allowed_types: allowed_types.iter().map(|s| s.to_string()).collect(),
                })
            })
            .collect()
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let cfg: Config = config(ctx.config)?;
        let structured = StructuredResult::parse(&cfg.output_schema, cfg.repair_output)
            .map_err(NodeError::Config)?;
        let output_instructions = structured.as_ref().map(|output| format!(
            "\n\nUse the configured tools as needed. For the final answer, return only a JSON object \
             without Markdown or commentary. Final result JSON schema: {}",
            output.json_schema
        ));
        let runtime = ctx
            .ai
            .ok_or_else(|| NodeError::Execution("AI agent state is unavailable".into()))?;
        let id = cfg
            .credential
            .parse()
            .map_err(|_| NodeError::Config("select an AI provider credential".into()))?;
        let credential = ctx
            .credentials
            .resolve(id)
            .await
            .map_err(|error| NodeError::Execution(error.to_string()))?;
        let client = Client::from_credential(self.http.clone(), &credential).map_err(execution)?;
        if !self.network.allows(client.base_url()) {
            return Err(execution(wormation_ai::Error::Blocked));
        }
        let model = if !cfg.model.trim().is_empty() {
            cfg.model.trim()
        } else if let Some(model) = client.default_model() {
            model
        } else if credential.kind == "anthropicApi" {
            "claude-opus-5-5"
        } else {
            return Err(NodeError::Config(
                "enter a model or set the credential's default model".into(),
            ));
        };
        if model.len() > 200 {
            return Err(NodeError::Config("model name exceeds 200 bytes".into()));
        }
        let allowed = agent_tools(&cfg.tools, &cfg.skills)?;
        let mut definitions = Vec::new();
        for tool in &allowed {
            let definition = if let Action::Flow { flow_id } = &tool.action {
                runtime
                    .flow_tool(flow_id, &tool.name)
                    .await
                    .map_err(execution)?
            } else if let Action::LoadSkill(bindings) = &tool.action {
                let mut catalogue = Vec::new();
                for binding in bindings {
                    catalogue.push(runtime.skill(binding, false).await.map_err(execution)?);
                }
                Tool {
                    name: tool.name.clone(),
                    description: format!(
                        "Load a relevant procedure by id only when needed. Available skills: {}",
                        json!(catalogue)
                    ),
                    schema: tool.schema.clone(),
                }
            } else {
                Tool {
                    name: tool.name.clone(),
                    description: tool.description.clone(),
                    schema: tool.schema.clone(),
                }
            };
            if definition.schema["type"] != "object" {
                return Err(NodeError::Config(format!(
                    "tool `{}` must accept an object schema",
                    tool.name
                )));
            }
            definitions.push(definition);
        }
        let schemas: Vec<ArgumentCheck> = allowed
            .iter()
            .zip(&definitions)
            .map(|(tool, definition)| {
                if matches!(tool.action, Action::Mcp { .. }) {
                    mcp_schema(&definition.schema)
                        .map(|validator| ArgumentCheck::Mcp(Box::new(validator)))
                } else {
                    serde_json::from_value(definition.schema.clone())
                        .map(ArgumentCheck::Local)
                        .map_err(|error| error.to_string())
                }
                .map_err(|error| {
                    NodeError::Config(format!(
                        "tool `{}` has an unsupported schema: {error}",
                        tool.name
                    ))
                })
            })
            .collect::<Result<_, _>>()?;
        let items = ctx.take_main();
        if items.len() > 100 {
            return Err(NodeError::Execution(
                "AI Agent can process up to 100 input items".into(),
            ));
        }
        let session = ItemSession {
            owner: self,
            runtime,
            client: &client,
            model,
            tools: &allowed,
            checked: (0..allowed.len())
                .map(|_| tokio::sync::OnceCell::new())
                .collect(),
            definitions: &definitions,
            schemas: &schemas,
            structured: structured.as_ref(),
            max_steps: cfg.max_steps.unwrap_or(10).clamp(1, 25),
            max_tokens: cfg.max_tokens.unwrap_or(16_384).clamp(128, 128_000),
            seconds: cfg.max_seconds.unwrap_or(120).clamp(1, 900),
        };
        let mut output = Vec::new();
        let mut errors = Vec::new();
        let mut sources = ctx.output_sources();
        for (index, item) in items.iter().enumerate() {
            let scope = ctx.scope().item(item, &items, index);
            let prompt = if let Some(text) = runtime.preview().and_then(|p| p["message"].as_str()) {
                text.to_owned()
            } else {
                wormation_expr::render_string(
                    cfg.prompt.as_deref().unwrap_or("{{ $json }}"),
                    &scope,
                )?
            };
            let mut system = wormation_expr::render_string(&cfg.system, &scope)?;
            if let Some(instructions) = &output_instructions {
                system.push_str(instructions);
            }
            let key = if runtime.preview().is_some() {
                // Outside the production key range, including after a downgrade.
                "preview:".repeat(26)
            } else {
                wormation_expr::render_string(&cfg.session_key, &scope)?
            };
            if runtime.preview().is_none() && key.len() > 200 {
                return Err(NodeError::Config("session key exceeds 200 bytes".into()));
            }
            match session.run(&ctx, index, &system, prompt, &key).await {
                Ok(ItemResult::Waiting) => return Ok(NodeResult::Parked),
                Ok(ItemResult::Done(value)) => {
                    sources.record(crate::MAIN, (0, index), None);
                    output.push(value);
                }
                Err(error) => ctx.item_error(&mut errors, index, item, error)?,
            }
        }
        ctx.record_sources(sources);
        Ok(NodeResult::with_errors(
            crate::PortItems::from([(crate::MAIN.into(), output)]),
            errors,
        ))
    }
}

struct ItemSession<'a> {
    owner: &'a Agent,
    runtime: &'a dyn Runtime,
    client: &'a Client,
    model: &'a str,
    tools: &'a [ToolSpec],
    // At most 16 flags per execution attempt. Never retain a server catalogue.
    checked: Vec<tokio::sync::OnceCell<()>>,
    definitions: &'a [Tool],
    schemas: &'a [ArgumentCheck],
    structured: Option<&'a StructuredResult>,
    max_steps: usize,
    max_tokens: u64,
    seconds: i64,
}

enum ItemResult {
    Waiting,
    Done(Value),
}

impl ItemSession<'_> {
    async fn run(
        &self,
        ctx: &NodeContext<'_>,
        item: usize,
        system: &str,
        prompt: String,
        key: &str,
    ) -> Result<ItemResult, NodeError> {
        let mut history = self.runtime.steps(item).await.map_err(execution)?;
        if history.is_empty() {
            self.append(
                item,
                &mut history,
                Message::User { text: prompt },
                None,
                None,
            )
            .await?;
        }
        let deadline = history[0].created_at
            + chrono::Duration::seconds(self.seconds)
            + chrono::Duration::milliseconds(self.runtime.preview_wait_ms());
        let mut messages = if key.is_empty() {
            Vec::new()
        } else {
            self.runtime.memory(key).await.map_err(execution)?
        };
        // Keep only a small context window; the current trace is always retained.
        while serde_json::to_vec(&messages).map_or(0, |content| content.len()) > 128 * 1024 {
            messages.drain(..2.min(messages.len()));
        }
        let mut usage = Usage::default();
        let mut model_steps = 0;
        for step in &history {
            if let Some(used) = &step.usage {
                usage.add(used.clone());
                model_steps += 1;
            }
            messages.push(step.message.clone());
        }
        loop {
            if let Some((index, step)) = history
                .iter()
                .enumerate()
                .rev()
                .find(|(_, step)| matches!(step.message, Message::Assistant { .. }))
            {
                let Message::Assistant { text, calls } = &step.message else {
                    unreachable!()
                };
                if calls.is_empty() {
                    let mut structured_result = None;
                    if let Some(output) = self.structured {
                        // Only the repair path writes a noninitial user step.
                        // Its checkpoint fences repair across worker recovery.
                        let repaired =
                            index > 1 && matches!(history[index - 1].message, Message::User { .. });
                        if repaired && total_tokens(&usage) > self.max_tokens {
                            return Err(execution("agent result repair exceeded its token limit"));
                        }
                        match parse_structured_result(text, &output.validator) {
                            Ok(result) => structured_result = Some(result),
                            Err(error) if repaired || !output.repair => {
                                return Err(execution(format!(
                                    "invalid agent final result: {error}"
                                )));
                            }
                            Err(_) => {
                                if history.len() != index + 1 {
                                    return Err(execution("agent result repair was interrupted"));
                                }
                                let max_tokens = self.model_allowance(model_steps, &usage).await?;
                                let invalid = text.clone();
                                let used = self
                                    .repair(
                                        item,
                                        &mut history,
                                        invalid,
                                        output,
                                        deadline,
                                        max_tokens,
                                    )
                                    .await?;
                                usage.add(used);
                                model_steps += 1;
                                continue;
                            }
                        }
                    }
                    if !key.is_empty() {
                        self.runtime
                            .remember(
                                key,
                                item,
                                &[history[0].message.clone(), step.message.clone()],
                            )
                            .await
                            .map_err(execution)?;
                    }
                    let mut value = json!({"text": text, "usage": usage});
                    if let Some(result) = structured_result {
                        value["result"] = result;
                    }
                    return Ok(ItemResult::Done(value));
                }
                let consumed = history.len() - index - 1;
                let remaining = calls.iter().skip(consumed).cloned().collect::<Vec<_>>();
                for call in &remaining {
                    let ordinal = history.len();
                    let started = std::time::Instant::now();
                    let mut trace = json!({"alias":call.name});
                    let result = tokio::time::timeout(
                        remaining_time(deadline)?,
                        self.run_tool(ctx, item, ordinal, call, deadline, &mut trace),
                    )
                    .await
                    .map_err(|_| execution("agent reached its wall-time limit"))?;
                    let result = match result {
                        Ok(FlowToolResult::Waiting) => return Ok(ItemResult::Waiting),
                        Ok(FlowToolResult::Output(items)) => json!(items),
                        Err(error)
                            if self.tools.iter().any(|t| {
                                t.name == call.name
                                    && matches!(t.action, Action::Mcp { .. } | Action::Http { .. })
                            }) =>
                        {
                            return Err(error);
                        }
                        Err(error) => json!({"error": error.to_string()}),
                    };
                    trace["duration_ms"] = json!(started.elapsed().as_millis());
                    trace["outcome"] = json!(if result.get("error").is_some()
                        || result[0]["isError"] == true
                    {
                        "error"
                    } else {
                        "ok"
                    });
                    let result = result.to_string();
                    let content = if result.len() > MAX_TOOL_BYTES {
                        json!({"truncated": true, "serialized_bytes":result.len()}).to_string()
                    } else {
                        result
                    };
                    let message = Message::Tool {
                        id: call.id.clone(),
                        content,
                    };
                    self.append(item, &mut history, message.clone(), None, Some(trace))
                        .await?;
                    messages.push(message);
                }
            }
            let max_tokens = self.model_allowance(model_steps, &usage).await?;
            let reply = self
                .complete(
                    deadline,
                    Chat {
                        model: self.model,
                        system,
                        messages: &messages,
                        tools: self.definitions,
                        schema: self
                            .structured
                            .filter(|_| self.owner.native_results)
                            .and_then(|output| {
                                self.client
                                    .agent_schema(&output.json_schema, self.definitions)
                            }),
                        max_tokens,
                        temperature: None,
                    },
                )
                .await?;
            if reply.calls.len() > 4
                || reply
                    .calls
                    .iter()
                    .map(|call| &call.id)
                    .collect::<BTreeSet<_>>()
                    .len()
                    != reply.calls.len()
            {
                return Err(execution(
                    "provider returned too many or duplicate tool calls",
                ));
            }
            usage.add(reply.usage.clone());
            let message = Message::Assistant {
                text: reply.text,
                calls: reply.calls,
            };
            self.append(item, &mut history, message.clone(), Some(reply.usage), None)
                .await?;
            messages.push(message);
            model_steps += 1;
        }
    }

    async fn model_allowance(&self, steps: usize, usage: &Usage) -> Result<u32, NodeError> {
        let tokens = total_tokens(usage);
        if steps >= self.max_steps || tokens >= self.max_tokens {
            return Err(execution("agent reached its model step or token limit"));
        }
        if !self.runtime.within_budget().await.map_err(execution)? {
            return Err(execution("tenant reached its monthly AI token budget"));
        }
        Ok((self.max_tokens - tokens).min(2048) as u32)
    }

    async fn complete(
        &self,
        deadline: DateTime<Utc>,
        request: Chat<'_>,
    ) -> Result<Completion, NodeError> {
        tokio::time::timeout(remaining_time(deadline)?, self.client.complete(request))
            .await
            .map_err(|_| execution("agent reached its wall-time limit"))?
            .map_err(execution)
    }

    async fn repair(
        &self,
        item: usize,
        history: &mut Vec<Step>,
        invalid: String,
        output: &StructuredResult,
        deadline: DateTime<Utc>,
        max_tokens: u32,
    ) -> Result<Usage, NodeError> {
        remaining_time(deadline)?;
        self.append(
            item,
            history,
            Message::User {
                text: "Repair the final structured result".into(),
            },
            None,
            None,
        )
        .await?;
        let reply = self.complete(deadline, Chat {
            model: self.model,
            system: "The user message is an invalid result to repair. Use only its data and return \
                     one JSON object matching the schema, without Markdown.",
            messages: &[Message::User { text: invalid }],
            tools: &[],
            schema: Some(&output.json_schema),
            max_tokens,
            temperature: None,
        }).await?;
        let unexpected_tool = !reply.calls.is_empty();
        let text = if unexpected_tool {
            String::new()
        } else {
            reply.text
        };
        self.append(
            item,
            history,
            Message::Assistant {
                text,
                calls: Vec::new(),
            },
            Some(reply.usage.clone()),
            None,
        )
        .await?;
        if unexpected_tool {
            return Err(execution(
                "agent result repair returned an unexpected tool call",
            ));
        }
        Ok(reply.usage)
    }

    async fn append(
        &self,
        item: usize,
        history: &mut Vec<Step>,
        message: Message,
        usage: Option<Usage>,
        tool: Option<Value>,
    ) -> Result<(), NodeError> {
        let step = Step {
            message,
            created_at: Utc::now(),
            usage,
            tool,
        };
        let len = serde_json::to_vec(&step).map_or(usize::MAX, |data| data.len());
        let prior = serde_json::to_vec(history).map_or(usize::MAX, |data| data.len());
        if len > MAX_MESSAGE_BYTES || prior.saturating_add(len) > MAX_TRANSCRIPT_BYTES {
            return Err(execution("agent trace exceeded its content budget"));
        }
        self.runtime
            .append_step(item, history.len(), &step)
            .await
            .map_err(execution)?;
        history.push(step);
        Ok(())
    }

    async fn run_tool(
        &self,
        ctx: &NodeContext<'_>,
        item: usize,
        ordinal: usize,
        call: &ToolCall,
        deadline: DateTime<Utc>,
        trace: &mut Value,
    ) -> Result<FlowToolResult, NodeError> {
        let index = self
            .tools
            .iter()
            .position(|tool| tool.name == call.name)
            .ok_or_else(|| execution("the model requested a tool that is not configured"))?;
        self.schemas[index]
            .check(&call.arguments)
            .map_err(execution)?;
        let tool = &self.tools[index];
        if self.runtime.preview().is_some() && !matches!(tool.action, Action::LoadSkill(_)) {
            let mut question = match &tool.action {
                Action::Mcp {
                    credential,
                    remote_tool,
                    pinned,
                } => json!({"kind":"mcp","credential":credential,"remoteTool":remote_tool,
                    "pinned":pinned,"description":tool.description,"schema":tool.schema}),
                Action::Flow { flow_id } => {
                    json!({"kind":"flow","server":flow_id,"automatic":tool.preview_automatic})
                }
                Action::Http { url, method, .. } => {
                    json!({"kind":"http","server":self.owner.endpoint(url)?.origin().ascii_serialization(),
                    "method":method.as_deref().unwrap_or("POST"),"automatic":tool.preview_automatic})
                }
                Action::LoadSkill(_) => unreachable!(),
            };
            question["name"] = json!(call.name);
            question["call_id"] = json!(call.id);
            question["arguments"] = call.arguments.clone();
            match self
                .runtime
                .review(ordinal, question)
                .await
                .map_err(execution)?
            {
                wormation_ai::ToolDecision::Waiting => return Ok(FlowToolResult::Waiting),
                wormation_ai::ToolDecision::Sample(reply) => {
                    trace["sample"] = json!(true);
                    return Ok(FlowToolResult::Output(vec![reply]));
                }
                wormation_ai::ToolDecision::Run => {}
            }
        }
        match &self.tools[index].action {
            Action::LoadSkill(bindings) => {
                let binding = bindings
                    .iter()
                    .find(|b| call.arguments["id"] == b.id)
                    .ok_or_else(|| execution("skill is not attached"))?;
                let mut skill = self.runtime.skill(binding, true).await.map_err(execution)?;
                trace["skill"] =
                    json!({"id":skill["id"],"name":skill["name"],"revision":skill["revision"]});
                skill["bindings"] = json!(binding.bindings);
                if json!([skill]).to_string().len() > MAX_TOOL_BYTES {
                    return Err(execution("skill and bindings exceed 16 KiB"));
                }
                Ok(FlowToolResult::Output(vec![skill]))
            }
            Action::Flow { flow_id } => self
                .runtime
                .call_flow(flow_id, item, ordinal, call.arguments.clone(), deadline)
                .await
                .map_err(execution),
            Action::Http {
                url,
                method,
                credential,
            } => {
                let key = format!("{}:{}:{item}:{ordinal}", ctx.run.run_id, ctx.node_id);
                self.runtime
                    .reserve_remote(item, ordinal)
                    .await
                    .map_err(execution)?;
                let value = self
                    .owner
                    .http_tool(
                        ctx,
                        url,
                        method.as_deref(),
                        credential.as_deref(),
                        &call.arguments,
                        &key,
                    )
                    .await?;
                Ok(FlowToolResult::Output(vec![value]))
            }
            Action::Mcp {
                credential,
                remote_tool,
                pinned,
            } => {
                let credential = ctx
                    .credentials
                    .resolve(
                        credential
                            .parse()
                            .map_err(|_| execution("invalid MCP credential"))?,
                    )
                    .await
                    .map_err(execution)?;
                if *pinned {
                    let check = || async {
                        let catalogue = discover_mcp_tools(&self.owner.network, &credential)
                            .await
                            .map_err(execution)?;
                        if !catalogue.iter().any(|t| {
                            t["name"] == *remote_tool
                                && t["schema"] == self.tools[index].schema
                                && t["description"] == self.tools[index].description
                        }) {
                            return Err(execution(
                                "MCP tool contract changed; review and refresh the binding",
                            ));
                        }
                        Ok::<(), NodeError>(())
                    };
                    if self.runtime.preview().is_some() {
                        // A server can change its definition between preview calls.
                        check().await?;
                    } else {
                        self.checked[index].get_or_try_init(check).await?;
                    }
                }
                let client = self.owner.mcp_client(&credential, MAX_TOOL_BYTES).await?;
                trace["protocol"] = json!(client.peer_info().map(|p| p.protocol_version.clone()));
                self.runtime
                    .reserve_remote(item, ordinal)
                    .await
                    .map_err(execution)?;
                let value = self
                    .owner
                    .mcp_tool(client, &credential, remote_tool, &call.arguments)
                    .await?;
                Ok(FlowToolResult::Output(vec![value]))
            }
        }
    }
}

fn total_tokens(usage: &Usage) -> u64 {
    usage.input_tokens.saturating_add(usage.output_tokens)
}

fn remaining_time(deadline: DateTime<Utc>) -> Result<Duration, NodeError> {
    (deadline - Utc::now())
        .to_std()
        .map_err(|_| execution("agent reached its wall-time limit"))
}

fn execution(error: impl std::fmt::Display) -> NodeError {
    NodeError::Execution(error.to_string())
}

impl Agent {
    fn endpoint(&self, value: &str) -> Result<Url, NodeError> {
        let url = Url::parse(value).map_err(|_| execution("invalid tool URL"))?;
        if !self.network.allows(&url)
            || url.host().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return Err(execution("tool URL is blocked by network policy"));
        }
        Ok(url)
    }

    async fn http_tool(
        &self,
        ctx: &NodeContext<'_>,
        url: &str,
        method: Option<&str>,
        credential: Option<&str>,
        arguments: &Value,
        idempotency_key: &str,
    ) -> Result<Value, NodeError> {
        let method = match method.unwrap_or("POST") {
            "GET" => Method::GET,
            "POST" => Method::POST,
            _ => return Err(execution("HTTP tools support GET or POST")),
        };
        let url = self.endpoint(url)?;
        let mut request = self
            .http
            .request(method.clone(), url)
            .timeout(Duration::from_secs(30));
        if method == Method::POST {
            request = request
                .json(arguments)
                .header("Idempotency-Key", idempotency_key);
        } else if let Some(object) = arguments.as_object() {
            let values: Vec<_> = object
                .iter()
                .map(|(key, value)| {
                    (
                        key,
                        value
                            .as_str()
                            .map_or_else(|| value.to_string(), str::to_owned),
                    )
                })
                .collect();
            request = request.query(&values);
        }
        let mut request = request
            .build()
            .map_err(|_| execution("invalid HTTP tool request"))?;
        let mut secret = None;
        let mut extra = None;
        if let Some(id) = credential {
            let id = id
                .parse()
                .map_err(|_| execution("invalid HTTP tool credential"))?;
            let credential = ctx.credentials.resolve(id).await.map_err(execution)?;
            extra = Some(http_auth::apply(&mut request, &credential).map_err(execution)?);
            secret = Some(credential);
        }
        let mut response = wormation_observability::http_client::execute(&self.http, request, true)
            .await
            .map_err(|_| execution("HTTP tool request failed"))?;
        let status = response.status().as_u16();
        let mut body = Vec::new();
        while let Some(bytes) = response
            .chunk()
            .await
            .map_err(|_| execution("HTTP tool response failed"))?
        {
            if body.len() + bytes.len() > MAX_TOOL_BYTES {
                return Ok(json!({"status":status,"truncated":true}));
            }
            body.extend_from_slice(&bytes);
        }
        let body = String::from_utf8_lossy(&body);
        let body = if let Some(secret) = secret.as_ref() {
            let extra = extra
                .as_ref()
                .map(|value| value.as_str())
                .unwrap_or_default();
            secret.secrets.redactor(&[extra]).redact(&body)
        } else {
            body.into_owned()
        };
        Ok(json!({"status":status,"body":body}))
    }

    async fn mcp_client(
        &self,
        credential: &wormation_credentials::Resolved,
        limit: usize,
    ) -> Result<McpClient, NodeError> {
        if credential.kind != "mcpServer" {
            return Err(execution("select an MCP Server credential"));
        }
        let url = self.endpoint(
            credential
                .public
                .get("baseUrl")
                .ok_or_else(|| execution("missing MCP URL"))?,
        )?;
        let mut config = StreamableHttpClientTransportConfig::with_uri(url.to_string())
            .reinit_on_expired_session(false)
            .max_json_response_size(limit)
            .max_error_response_size(0)
            .max_sse_event_size(limit)
            .control_request_timeout(Duration::from_secs(10));
        if let Some(token) = credential.secrets.get("token") {
            config = config.auth_header(token.to_owned());
        }
        let transport = StreamableHttpClientTransport::with_client(self.http.clone(), config);
        ().serve_with_lifecycle(
            transport,
            ClientLifecycleMode::Auto {
                preferred_versions: vec![ProtocolVersion::V_2026_07_28],
                legacy_version: Some(ProtocolVersion::V_2025_11_25),
            },
        )
        .await
        .map_err(|_| execution("could not connect to MCP tool server"))
    }

    async fn mcp_tool(
        &self,
        client: McpClient,
        credential: &wormation_credentials::Resolved,
        remote_tool: &str,
        args: &Value,
    ) -> Result<Value, NodeError> {
        let arguments = args
            .as_object()
            .cloned()
            .ok_or_else(|| execution("MCP arguments must be an object"))?;
        let response = client
            .call_tool(CallToolRequestParams::new(remote_tool.to_owned()).with_arguments(arguments))
            .await
            .map_err(|_| execution("MCP outcome unknown; reconcile before retrying"))?;
        if response.is_error == Some(true) {
            return Ok(json!({"isError":true,"error":"MCP tool reported an error"}));
        }
        let response = serde_json::to_value(response)
            .map_err(|_| execution("could not read MCP tool result"))?;
        Ok(http_auth::redact_json(
            &credential.secrets.redactor(&[]),
            response,
        ))
    }
}

type McpClient = rmcp::service::RunningService<rmcp::RoleClient, ()>;

pub async fn discover_mcp_tools(
    network: &HttpOptions,
    credential: &wormation_credentials::Resolved,
) -> Result<Vec<Value>, String> {
    Ok(inspect_mcp_server(network, credential).await?.0)
}

pub async fn try_mcp_tool(
    network: &HttpOptions,
    credential: &wormation_credentials::Resolved,
    call: &Value,
) -> Result<Value, String> {
    let agent = Agent {
        native_results: false,
        network: network.clone(),
        http: network.authenticated_client(),
    };
    let name = call["name"].as_str().ok_or("missing MCP tool name")?;
    let args = &call["arguments"];
    let schema = mcp_schema(&call["schema"])
        .map_err(|error| format!("unsupported MCP input schema: {error}"))?;
    if !schema.is_valid(args) {
        return Err("arguments do not match this tool's schema".into());
    }
    let send = async {
        let client = agent
            .mcp_client(credential, MAX_TOOL_BYTES)
            .await
            .map_err(|e| e.to_string())?;
        agent
            .mcp_tool(client, credential, name, args)
            .await
            .map_err(|e| e.to_string())
    };
    tokio::time::timeout(Duration::from_secs(10), send)
        .await
        .map_err(|_| "MCP outcome unknown; check the external service before trying again")?
}

pub async fn inspect_mcp_server(
    network: &HttpOptions,
    credential: &wormation_credentials::Resolved,
) -> Result<(Vec<Value>, String), String> {
    const LIMIT: usize = 256 * 1024;
    let agent = Agent {
        native_results: false,
        network: network.clone(),
        http: network.authenticated_client(),
    };
    let discover = async {
        let client = agent
            .mcp_client(credential, LIMIT)
            .await
            .map_err(|_| "Could not connect to MCP server. Check the URL and network policy. For authorization, use a bearer token; OAuth sign-in is unavailable.")?;
        let protocol = client
            .peer_info()
            .map(|p| p.protocol_version.as_str().to_owned())
            .unwrap_or_default();
        let mut cursors = BTreeSet::new();
        let mut names = BTreeSet::new();
        let mut cursor = None;
        let mut result = Vec::new();
        let mut bytes = 0;
        let redactor = credential.secrets.redactor(&[]);
        for _ in 0..10 {
            let params = PaginatedRequestParams::default().with_cursor(cursor);
            let page = client
                .list_tools(Some(params))
                .await
                .map_err(|_| "MCP tools/list failed. Check permissions and the bearer token; OAuth sign-in is unavailable.")?;
            bytes += serde_json::to_vec(&page)
                .map_err(|_| "invalid MCP tools")?
                .len();
            if bytes > LIMIT || result.len() + page.tools.len() > 100 {
                return Err("MCP catalogue exceeds 100 tools or 256 KiB".into());
            }
            for tool in page.tools {
                if !names.insert(tool.name.to_string()) {
                    return Err("duplicate MCP tool name".into());
                }
                let value = json!({
                    "name":tool.name, "description":tool.description.unwrap_or_default(),
                    "schema":tool.input_schema,
                    "readOnlyHint":tool.annotations.as_ref().and_then(|a|a.read_only_hint)
                });
                result.push(http_auth::redact_json(&redactor, value));
            }
            cursor = page.next_cursor;
            let Some(next) = &cursor else {
                return Ok((result, protocol));
            };
            if !cursors.insert(next.clone()) {
                return Err("repeated MCP catalogue cursor".into());
            }
        }
        Err("MCP catalogue exceeds ten pages".into())
    };
    tokio::time::timeout(Duration::from_secs(10), discover)
        .await
        .map_err(|_| "MCP discovery timed out")?
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Json, Router, extract::State, http::StatusCode, response::IntoResponse, routing::post,
    };
    use wormation_credentials::{Resolved, SecretFields};

    async fn fixture(
        State(version): State<&'static str>,
        uri: axum::http::Uri,
        Json(body): Json<Value>,
    ) -> impl IntoResponse {
        let modern = version == "2026-07-28";
        let info = json!({"name":"fixture","version":"1"});
        let mut result = match body["method"].as_str().unwrap() {
            "server/discover" if modern => json!({
                "supportedVersions":[version],"capabilities":{"tools":{}},
                "_meta":{"io.modelcontextprotocol/serverInfo":info}
            }),
            "server/discover" => return Json(json!({
                "jsonrpc":"2.0","id":body["id"],"error":{"code":-32601,"message":"Method not found"}
            }))
            .into_response(),
            "initialize" if !modern => json!({
                "protocolVersion":version,"capabilities":{"tools":{}},"serverInfo":info
            }),
            "notifications/initialized" if !modern => return StatusCode::ACCEPTED.into_response(),
            "tools/list" if uri.path() == "/loop" => json!({"tools":[],"nextCursor":"repeat"}),
            "tools/list" if uri.path() == "/oversize" => json!({"tools":[{
                "name":"lookup","inputSchema":{"type":"object"},"description":"x".repeat(256*1024)
            }]}),
            "tools/list" if body["params"]["cursor"].is_null() => {
                json!({"tools":[],"nextCursor":"page2"})
            }
            "tools/list" => json!({"tools":[{
                "name":"lookup","description":"fixture-secret","inputSchema":{"type":"object"}
            }]}),
            "tools/call" => {
                assert_eq!(body["params"]["name"], "lookup");
                json!({"content":[{"type":"text","text":"found"}]})
            }
            method => panic!("unexpected {method}"),
        };
        if modern {
            result["resultType"] = json!("complete");
            result["ttlMs"] = json!(0);
            result["cacheScope"] = json!("private");
        }
        let response = json!({"jsonrpc":"2.0","id":body["id"],"result":result});
        if body["method"] == "tools/call" {
            return (
                [("content-type", "text/event-stream")],
                format!("event: message\ndata: {response}\n\n"),
            )
                .into_response();
        }
        Json(response).into_response()
    }

    #[test]
    fn skill_bindings_cannot_grant_tools_or_replace_the_loader() {
        let skills = json!([{"id":"revision","bindings":{"find":"missing"}}]);
        assert!(agent_tools(&json!([]), &skills).is_err());
        let reserved = json!([{"kind":"http","url":"https://example.invalid","name":"load_skill"}]);
        assert!(agent_tools(&reserved, &json!([{"id":"revision"}])).is_err());
        assert!(agent_tools(&reserved, &Value::Null).is_ok());
        let unsupported = json!([{"kind":"mcp","name":"remote","remoteTool":"get","credential":"id",
            "pinned":true,"schema":{"type":"object","$ref":"https://example.invalid/schema"}}]);
        assert!(agent_tools(&unsupported, &Value::Null).is_err());
    }

    #[test]
    fn pinned_mcp_tools_accept_standard_schema_keywords() {
        // Shape published by the magento.watch `find_patch` and `find_upstream_fix` tools.
        let schema = json!({"$schema":"http://json-schema.org/draft-07/schema#","type":"object",
            "properties":{
                "version":{"type":"string"},
                "since":{"type":"string","format":"date"},
                "fixedIn":{"type":["string","null"]},
                "limit":{"type":"integer","minimum":1,"maximum":50,"default":10}
            },"required":["version"]});
        let pinned = json!([{"kind":"mcp","name":"find_patch","remoteTool":"find_patch",
            "credential":"id","pinned":true,"schema":schema}]);
        assert!(agent_tools(&pinned, &Value::Null).is_ok());

        let check = ArgumentCheck::Mcp(Box::new(mcp_schema(&schema).unwrap()));
        assert!(
            check
                .check(&json!({"version":"2.4.8","fixedIn":null,"limit":50}))
                .is_ok()
        );
        assert!(check.check(&json!({"limit":5})).is_err());
        let error = check
            .check(&json!({"version":"2.4.8","limit":7351}))
            .unwrap_err();
        assert!(error.starts_with("$/limit: "), "{error}");
        assert!(!error.contains("7351"), "{error}");

        for invalid in [
            json!({"type":"string"}),
            json!({"type":"object","minProperties":"one"}),
            json!({"type":"object","properties":{"a":{"$ref":"#/$defs/a"}},"$defs":{"a":{}}}),
        ] {
            assert!(mcp_schema(&invalid).is_err(), "{invalid}");
        }
    }

    #[tokio::test]
    async fn mcp_discovery_and_dispatch_support_both_generations() {
        for version in ["2025-03-26", "2025-06-18", "2025-11-25", "2026-07-28"] {
            let server = Router::new()
                .route("/", post(fixture))
                .route("/loop", post(fixture))
                .route("/oversize", post(fixture))
                .with_state(version);
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let mut credential = Resolved {
                kind: "mcpServer".into(),
                public: [(
                    "baseUrl".into(),
                    format!("http://{}", listener.local_addr().unwrap()),
                )]
                .into(),
                secrets: SecretFields::from_strings(
                    [("token".into(), "fixture-secret".into())].into(),
                ),
            };
            let task = tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });
            let network = HttpOptions::default();
            let tools = discover_mcp_tools(&network, &credential).await.unwrap();
            assert_eq!(tools[0]["name"], "lookup");
            assert!(!json!(tools).to_string().contains("fixture-secret"));
            let agent = Agent {
                native_results: false,
                http: network.authenticated_client(),
                network,
            };
            let client = agent.mcp_client(&credential, MAX_TOOL_BYTES).await.unwrap();
            assert_eq!(
                client.peer_info().unwrap().protocol_version.as_str(),
                version
            );
            let result = agent
                .mcp_tool(client, &credential, "lookup", &json!({}))
                .await
                .unwrap();
            assert_eq!(result["content"][0]["text"], "found");
            if version == "2026-07-28" {
                let base = credential.public["baseUrl"].clone();
                for path in ["loop", "oversize"] {
                    credential
                        .public
                        .insert("baseUrl".into(), format!("{base}/{path}"));
                    let error = discover_mcp_tools(&HttpOptions::default(), &credential)
                        .await
                        .unwrap_err();
                    assert!(!error.contains("fixture-secret"));
                    if path == "loop" {
                        assert!(error.contains("repeated"))
                    }
                }
                let private = HttpOptions {
                    deny_private_networks: true,
                };
                assert!(discover_mcp_tools(&private, &credential).await.is_err());
            }
            task.abort();
        }
    }
}
