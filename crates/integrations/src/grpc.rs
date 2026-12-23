//! Calls one unary gRPC method per item with a saved service definition.

use std::{sync::Arc, time::Duration};

use async_trait::async_trait;
use prost::Message as _;
use prost_reflect::{DeserializeOptions, DynamicMessage, MethodDescriptor, SerializeOptions};
use reqwest::Url;
use serde_json::{Value, json};
use tonic::metadata::{Ascii, MetadataKey, MetadataMap, MetadataValue};
use wormation_credentials::Resolved;
use wormation_expr::{Scope, render_string};
use wormation_nodes::{
    CredentialField, HttpOptions, JsonTemplate, MAIN, Node, NodeContext, NodeDescriptor, NodeError,
    NodeResult, PortItems, Registry, redact_http_json,
};

mod client;
mod definition;
#[cfg(test)]
mod tests;

use client::{Client, MAX_MESSAGE_BYTES, Reply};
pub use definition::{Definition, Method, compile, select};

const KIND: &str = "integration.grpc";
const CREDENTIALS: &[&str] = &["httpBearer", "httpBasic", "httpHeader"];
/// JSON is larger than the encoded message, which has its own limit.
const MAX_JSON_BYTES: usize = 8 * 1024 * 1024;
const MAX_OUTPUT_BYTES: usize = 8 * 1024 * 1024;
const MAX_METADATA_BYTES: usize = 8 * 1024;

pub(super) fn register(registry: &mut Registry, network: &HttpOptions) {
    registry.register(Arc::new(GrpcRequest(network.clone())));
}

/// Loads a server's definition through reflection, for the worker's editor jobs.
pub async fn reflect(
    server: &str,
    network: &HttpOptions,
    credential: Option<&Resolved>,
) -> Result<Definition, String> {
    let redact = |text: String| match credential {
        Some(credential) => credential.secrets.redact(&text),
        None => text,
    };
    let client = Client::connect(&client::endpoint(server)?, network, credential)
        .await
        .map_err(redact)?;
    client.reflect().await.map_err(redact)
}

struct GrpcRequest(HttpOptions);

struct Config {
    endpoint: Url,
    method: MethodDescriptor,
    message: JsonTemplate,
    metadata: Vec<(MetadataKey<Ascii>, String)>,
    deadline: Duration,
    raw: bool,
}

impl Config {
    fn new(config: &Value) -> Result<Self, String> {
        let text = |key: &str| config[key].as_str().unwrap_or_default().trim();
        let endpoint = client::endpoint(text("endpoint"))?;
        if !text("credential").is_empty() && !client::may_authenticate(&endpoint) {
            return Err(client::PLAINTEXT.into());
        }
        if text("schema").is_empty() {
            return Err("load a service definition from the server or upload .proto files".into());
        }
        let method = definition::saved(text("schema"), text("method"))?;
        let mut metadata = Vec::new();
        match &config["metadata"] {
            Value::Null => {}
            Value::Object(entries) => {
                for (name, value) in entries {
                    metadata.push((
                        metadata_name(name)?,
                        value
                            .as_str()
                            .map_or_else(|| value.to_string(), str::to_owned),
                    ));
                }
            }
            _ => return Err("metadata must be names with values".into()),
        }
        let seconds = match &config["timeoutSeconds"] {
            Value::Null => 30,
            value => value
                .as_u64()
                .or_else(|| {
                    value
                        .as_f64()
                        .filter(|n| n.fract() == 0.0)
                        .map(|n| n as u64)
                })
                .filter(|seconds| (1..=300).contains(seconds))
                .ok_or("deadline must be an integer from 1 to 300 seconds")?,
        };
        let raw = match &config["useRawData"] {
            Value::Null => false,
            value => value
                .as_bool()
                .ok_or("Raw data (full response) must be a boolean")?,
        };
        Ok(Self {
            endpoint,
            method,
            message: JsonTemplate::new("message", config.get("message"), MAX_JSON_BYTES)?,
            metadata,
            deadline: Duration::from_secs(seconds),
            raw,
        })
    }

    fn message(&self, scope: &Scope<'_>) -> Result<DynamicMessage, String> {
        let options = DeserializeOptions::new().deny_unknown_fields(true);
        let message = DynamicMessage::deserialize_with_options(
            self.method.input(),
            self.message.render(scope)?,
            &options,
        )
        .map_err(|error| {
            let error = definition::clip(&error.to_string());
            format!(
                "message does not match {}: {error}",
                self.method.input().full_name()
            )
        })?;
        if message.encoded_len() > MAX_MESSAGE_BYTES {
            return Err("message exceeds 4 MiB".into());
        }
        Ok(message)
    }

    fn metadata(&self, scope: &Scope<'_>) -> Result<MetadataMap, String> {
        let mut metadata = MetadataMap::new();
        let mut size = 0;
        for (name, template) in &self.metadata {
            let value = render_string(template, scope)
                .map_err(|error| format!("could not map metadata `{name}`: {error}"))?;
            size += name.as_str().len() + value.len();
            if size > MAX_METADATA_BYTES {
                return Err("metadata exceeds 8 KiB".into());
            }
            let value = MetadataValue::try_from(value)
                .map_err(|_| format!("metadata `{name}` may contain only printable ASCII text"))?;
            metadata.insert(name.clone(), value);
        }
        Ok(metadata)
    }

    fn row(&self, reply: &Reply) -> Result<Value, String> {
        let options = SerializeOptions::new()
            .skip_default_fields(false)
            .stringify_64_bit_integers(true);
        let mut message = reply
            .message
            .serialize_with_options(serde_json::value::Serializer, &options)
            .map_err(|error| {
                format!(
                    "cannot show the response as JSON: {}. The call has completed",
                    definition::clip(&error.to_string())
                )
            })?;
        whole_numbers(&mut message);
        Ok(if self.raw {
            json!({
                "message": message,
                "metadata": client::metadata_json(&reply.metadata),
                "trailers": client::metadata_json(&reply.trailers),
            })
        } else if message.is_object() {
            message
        } else {
            json!({"value": message})
        })
    }
}

fn metadata_name(name: &str) -> Result<MetadataKey<Ascii>, String> {
    let name = name.trim().to_ascii_lowercase();
    if client::reserved(&name) {
        return Err(format!("metadata name `{name}` is reserved by gRPC"));
    }
    if name.ends_with("-bin") {
        return Err(format!(
            "metadata `{name}` is binary, which is not supported"
        ));
    }
    MetadataKey::from_bytes(name.as_bytes())
        .map_err(|_| format!("`{name}` is not a valid metadata name"))
}

/// `Struct` and `double` values arrive as floats. Shows 2.0 as 2, like other nodes do.
fn whole_numbers(value: &mut Value) {
    match value {
        Value::Number(number) => {
            if let Some(float) = number.as_f64().filter(|_| number.is_f64())
                && float.fract() == 0.0
                && float.abs() < 9_007_199_254_740_992.0
                && !(float == 0.0 && float.is_sign_negative())
            {
                *value = json!(float as i64);
            }
        }
        Value::Array(values) => values.iter_mut().for_each(whole_numbers),
        Value::Object(fields) => fields.values_mut().for_each(whole_numbers),
        _ => {}
    }
}

/// Opened for the first valid item and replaced when a failure may have left it
/// unusable. A server that could not be reached is not tried again for every item.
enum Connection {
    New,
    Open(Client),
    Failed(String),
}

impl GrpcRequest {
    async fn call(
        &self,
        connection: &mut Connection,
        config: &Config,
        credential: Option<&Resolved>,
        scope: &Scope<'_>,
    ) -> Result<Value, String> {
        let message = config.message(scope)?;
        let metadata = config.metadata(scope)?;
        if matches!(connection, Connection::New) {
            *connection = match Client::connect(&config.endpoint, &self.0, credential).await {
                Ok(client) => Connection::Open(client),
                Err(error) => Connection::Failed(error),
            };
        }
        let client = match connection {
            Connection::Open(client) => client,
            Connection::Failed(error) => return Err(error.clone()),
            Connection::New => unreachable!("opened above"),
        };
        if let Some(name) = metadata.keys().find_map(|key| match key {
            tonic::metadata::KeyRef::Ascii(name) if client.owns(name.as_str()) => Some(name),
            _ => None,
        }) {
            return Err(format!("metadata `{name}` is set by the credential"));
        }
        let redactor = credential.map(|c| c.secrets.redactor(&[client.secret()]));
        let result = client
            .call(&config.method, message, metadata, config.deadline)
            .await
            .map_err(|status| {
                let error = client::describe(&status);
                let error = redactor
                    .as_ref()
                    .map_or_else(|| error.clone(), |r| r.redact(&error));
                (client::needs_new_connection(&status), error)
            })
            .and_then(|reply| config.row(&reply).map_err(|error| (false, error)))
            .map(|row| match &redactor {
                Some(redactor) => redact_http_json(redactor, row),
                None => row,
            });
        result.map_err(|(broken, error)| {
            if broken {
                *connection = Connection::New;
            }
            error
        })
    }
}

#[async_trait]
impl Node for GrpcRequest {
    fn descriptor(&self) -> NodeDescriptor {
        NodeDescriptor {
            kind: KIND.into(),
            display_name: "gRPC Request".into(),
            category: "Integrations".into(),
            description: "Call a unary gRPC method with a JSON message for each item.".into(),
            icon: "arrow-left-right".into(),
            inputs: vec![MAIN.into()],
            outputs: vec![MAIN.into()],
            dynamic_outputs: false,
            trigger: false,
            config_schema: json!({"fields":[
                {"name":"endpoint","label":"Server URL","type":"string","required":true,"runtimeExpression":false,"placeholder":"https://api.example.com"},
                {"name":"credential","label":"Credential","type":"credential"},
                {"name":"schema","label":"Service definition","type":"code","widget":"grpcDefinition","required":true,"runtimeExpression":false},
                {"name":"method","label":"Method","type":"string","widget":"grpcMethod","required":true,"runtimeExpression":false,"placeholder":"orders.v1.Orders/Get"},
                {"name":"message","label":"Message (JSON)","type":"code","expression":true,"default":"{}"},
                {"name":"metadata","label":"Metadata","type":"keyValue","expression":true},
                {"name":"timeoutSeconds","label":"Deadline (seconds)","type":"number","default":30},
                {"name":"useRawData","label":"Raw data (full response)","type":"boolean","default":false}
            ]}),
            credentials: &[CredentialField {
                field: "credential",
                types: CREDENTIALS,
                required: false,
            }],
        }
    }

    fn check_config(&self, config: &Value) -> Result<(), String> {
        Config::new(config).map(|_| ())
    }

    // The method may already have acted. Only the author's retry setting repeats it.
    fn repeats_after_worker_loss(&self) -> bool {
        false
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let config = Config::new(ctx.config).map_err(NodeError::Config)?;
        let credential = match ctx.config["credential"].as_str() {
            None | Some("") => None,
            Some(_) => Some(super::credential_of(&ctx, "credential", CREDENTIALS).await?),
        };
        let items = ctx.take_main();
        let mut connection = Connection::New;
        let mut output = Vec::new();
        let mut errors = Vec::new();
        let mut sources = ctx.output_sources();
        let mut remaining = MAX_OUTPUT_BYTES;
        for (index, item) in items.iter().enumerate() {
            let scope = ctx.scope();
            let result = self
                .call(
                    &mut connection,
                    &config,
                    credential.as_ref(),
                    &scope.item(item, &items, index),
                )
                .await
                .and_then(|row| {
                    let bytes = serde_json::to_vec(&row).map_or(usize::MAX, |json| json.len());
                    remaining = remaining.checked_sub(bytes).ok_or(
                        "responses of this execution exceed 8 MiB; the call may have taken effect",
                    )?;
                    Ok(row)
                });
            match result {
                Ok(row) => {
                    sources.record(MAIN, (0, index), None);
                    output.push(row);
                }
                Err(error) => ctx.item_error(&mut errors, index, item, error)?,
            }
        }
        ctx.record_sources(sources);
        Ok(NodeResult::with_errors(
            PortItems::from([(MAIN.into(), output)]),
            errors,
        ))
    }
}
