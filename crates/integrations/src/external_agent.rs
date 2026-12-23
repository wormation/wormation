use std::{sync::Arc, time::Duration};

use async_trait::async_trait;
use reqwest::{Url, header::CONTENT_TYPE};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use wormation_ai::Schema;
use wormation_credentials::Resolved;
use wormation_db::Uuid;
use wormation_expr::{Scope, render_bounded_value, value_size};
use wormation_nodes::{
    CredentialField, HttpOptions, MAIN, Node, NodeContext, NodeDescriptor, NodeError, NodeResult,
    PortItems, Registry,
};

use crate::fixed_http::{Client, fixed_url};

#[cfg(test)]
mod tests;

const KIND: &str = "ai.callExternalAgent";
const MAX_CONFIG_BYTES: usize = 16 * 1024;
const MAX_REQUEST_BYTES: usize = 64 * 1024;
const MAX_REPLY_BYTES: usize = 256 * 1024;

pub(super) fn register(registry: &mut Registry, network: &HttpOptions) {
    registry.register(Arc::new(CallExternalAgent(Client::new(network))));
}

struct CallExternalAgent(Client);

struct Config {
    endpoint: Url,
    arguments: Value,
    input_schema: Schema,
    result_schema: Schema,
    timeout: Duration,
}

fn object(value: &Value, label: &str) -> Result<Value, String> {
    let object = match value {
        Value::String(source) if source.len() <= MAX_CONFIG_BYTES => {
            serde_json::from_str(source).map_err(|_| format!("{label} must be a JSON object"))?
        }
        Value::Object(_) if value_size(value).is_ok_and(|bytes| bytes <= MAX_CONFIG_BYTES) => {
            value.clone()
        }
        Value::String(_) | Value::Object(_) => return Err(format!("{label} exceeds 16 KiB")),
        _ => return Err(format!("{label} must be a JSON object")),
    };
    if !object.is_object() {
        return Err(format!("{label} must be a JSON object"));
    }
    Ok(object)
}

fn schema(value: &Value, label: &str) -> Result<Schema, String> {
    let object = object(value, label)?;
    if object["type"] != "object" {
        return Err(format!("{label} must declare type object"));
    }
    serde_json::from_value(object).map_err(|error| format!("unsupported {label}: {error}"))
}

impl Config {
    fn new(config: &Value) -> Result<Self, String> {
        let endpoint = fixed_url(config["endpoint"].as_str().unwrap_or_default())?;
        let arguments = config
            .get("arguments")
            .map_or_else(|| Ok(json!({})), |value| object(value, "arguments"))?;
        let seconds = config.get("timeoutSeconds").map_or(Ok(30), |value| {
            value
                .as_u64()
                .filter(|seconds| (1..=120).contains(seconds))
                .ok_or("timeout must be an integer from 1 to 120 seconds")
        })?;
        Ok(Self {
            endpoint,
            arguments,
            input_schema: schema(&config["inputSchema"], "input schema")?,
            result_schema: schema(&config["resultSchema"], "result schema")?,
            timeout: Duration::from_secs(seconds),
        })
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Invocation {
    correlation_id: Uuid,
    arguments: Value,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AgentReply {
    correlation_id: Uuid,
    result: Value,
}

impl CallExternalAgent {
    async fn invoke(
        &self,
        config: &Config,
        scope: &Scope<'_>,
        credential: &Resolved,
        correlation_id: Uuid,
    ) -> Result<Value, String> {
        let arguments = render_bounded_value(&config.arguments, scope, MAX_REQUEST_BYTES)
            .map_err(|err| format!("could not map external agent arguments: {err}"))?;
        config
            .input_schema
            .check(&arguments)
            .map_err(|error| format!("arguments do not match the input schema: {error}"))?;
        let payload = serde_json::to_vec(&Invocation {
            correlation_id,
            arguments,
        })
        .map_err(|_| "could not encode external agent request")?;
        if payload.len() > MAX_REQUEST_BYTES {
            return Err("agent request exceeds 64 KiB".into());
        }
        let request = self
            .0
            .http
            .post(config.endpoint.clone())
            .header(CONTENT_TYPE, "application/json")
            .header("x-request-id", correlation_id.to_string())
            .timeout(config.timeout)
            .body(payload)
            .build()
            .map_err(|_| "could not build external agent request")?;
        let response = self
            .0
            .send_json(request, credential, MAX_REPLY_BYTES)
            .await?;
        if !response.status.is_success() {
            return Err(format!("agent endpoint returned HTTP {}", response.status));
        }
        let reply: AgentReply = serde_json::from_value(response.body)
            .map_err(|_| "agent response must contain a correlationId and result")?;
        if reply.correlation_id != correlation_id {
            return Err("agent response correlation ID does not match the request".into());
        }
        config
            .result_schema
            .check(&reply.result)
            .map_err(|error| format!("result does not match the result schema: {error}"))?;
        serde_json::to_value(reply).map_err(|_| "could not encode external agent result".into())
    }
}

#[async_trait]
impl Node for CallExternalAgent {
    fn descriptor(&self) -> NodeDescriptor {
        NodeDescriptor {
            kind: KIND.into(),
            display_name: "Call External Agent".into(),
            category: "AI".into(),
            description:
                "Call a configured agent endpoint with typed arguments and a validated result."
                    .into(),
            icon: "bot-message-square".into(),
            inputs: vec![MAIN.into()],
            outputs: vec![MAIN.into()],
            dynamic_outputs: false,
            trigger: false,
            config_schema: json!({"fields":[
                {"name":"endpoint","label":"Agent endpoint","type":"string","required":true,"runtimeExpression":false,
                 "placeholder":"https://agent.example.com/v1/invoke"},
                {"name":"credential","label":"HTTP Bearer credential","type":"credential","required":true},
                {"name":"arguments","label":"Arguments (JSON)","type":"code","default":"{}","runtimeExpression":false},
                {"name":"inputSchema","label":"Input JSON schema","type":"code","required":true,"runtimeExpression":false},
                {"name":"resultSchema","label":"Result JSON schema","type":"code","required":true,"runtimeExpression":false},
                {"name":"timeoutSeconds","label":"Timeout (seconds)","type":"number","default":30,"runtimeExpression":false}
            ]}),
            credentials: &[CredentialField {
                field: "credential",
                types: &["httpBearer"],
                required: true,
            }],
        }
    }

    fn check_config(&self, config: &Value) -> Result<(), String> {
        Config::new(config).map(|_| ())
    }

    // The remote agent may already have acted if the connection or worker is lost.
    fn allows_automatic_retry(&self) -> bool {
        false
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let config = Config::new(ctx.config).map_err(NodeError::Config)?;
        let credential = super::credential(&ctx, "httpBearer").await?;
        let items = ctx.take_main();
        let scope = ctx.scope();
        let mut out = Vec::with_capacity(items.len());
        let mut errors = Vec::new();
        for (index, item) in items.iter().enumerate() {
            let scope = scope.item(item, &items, index);
            let correlation_id = Uuid::new_v4();
            match self
                .invoke(&config, &scope, &credential, correlation_id)
                .await
            {
                Ok(result) => out.push(result),
                Err(error) => {
                    let error = credential.secrets.redact(&error);
                    ctx.item_error(
                        &mut errors,
                        index,
                        item,
                        format!("external agent request {correlation_id}: {error}"),
                    )?;
                }
            }
        }
        Ok(NodeResult::with_errors(
            PortItems::from([(MAIN.into(), out)]),
            errors,
        ))
    }
}
