//! RabbitMQ over AMQP 0.9.1: publish with confirms, and poll a queue.
//! Exchanges, queues and bindings belong to the broker and are never declared.
use std::{sync::Arc, time::Duration};

use async_trait::async_trait;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use lapin::{
    BasicProperties, Channel, Confirmation, Connection, ConnectionProperties,
    message::BasicGetMessage,
    options::{
        BasicAckOptions, BasicGetOptions, BasicPublishOptions, BasicRejectOptions,
        ConfirmSelectOptions,
    },
    types::{AMQPValue, FieldTable, LongString},
    uri::{AMQPAuthority, AMQPQueryString, AMQPScheme, AMQPUri, AMQPUserInfo},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::time::{Instant, timeout};
use wormation_credentials::Resolved;
use wormation_db::{Uuid, event_triggers::Event};
use wormation_expr::{Scope, render_string};
use wormation_nodes::{
    CredentialField, Node, NodeContext, NodeDescriptor, NodeError, NodeResult, PortItems, Registry,
};
use wormation_triggers::event::Oversized;

pub(super) const CREDENTIAL: &[CredentialField] = &[CredentialField {
    field: "credential",
    types: &["amqp"],
    required: true,
}];
const MAX_PAYLOAD: usize = 256 * 1024;
const MAX_HEADERS: usize = 32 * 1024;
const MAX_MESSAGES: usize = 100;
const MAX_BATCH: usize = 512 * 1024;
const POLL_WINDOW: Duration = Duration::from_secs(2);
const SETTLE: Duration = Duration::from_secs(10);
/// AMQP short strings hold at most 255 bytes.
const SHORT: usize = 255;
const PERSISTENT: u8 = 2;

fn uri(credential: &Resolved) -> Result<AMQPUri, String> {
    let tls = super::tls(credential)?;
    let port = super::port(credential, if tls { 5671 } else { 5672 })?;
    Ok(AMQPUri {
        scheme: if tls {
            AMQPScheme::AMQPS
        } else {
            AMQPScheme::AMQP
        },
        authority: AMQPAuthority {
            userinfo: AMQPUserInfo {
                username: super::field(credential, "username")?.into(),
                password: credential
                    .secrets
                    .get("password")
                    .ok_or("missing RabbitMQ password")?
                    .into(),
            },
            host: super::field(credential, "host")?.into(),
            port,
        },
        vhost: super::field(credential, "virtualHost")
            .unwrap_or("/")
            .into(),
        query: AMQPQueryString::default(),
    })
}

/// lapin does not reconnect unless asked to, so a lost connection is reported once.
async fn connect(credential: &Resolved) -> Result<(Connection, Channel), String> {
    let uri = uri(credential)?;
    timeout(super::TIMEOUT, async {
        let properties = ConnectionProperties::default().with_connection_name("wormation".into());
        let connection = Connection::connect_uri(uri, properties).await?;
        let channel = connection.create_channel().await?;
        Ok::<_, lapin::Error>((connection, channel))
    })
    .await
    .map_err(|_| "RabbitMQ connection timed out")?
    .map_err(|error| credential.secrets.redact(&error.to_string()))
}

/// Closing waits for the broker, which has then processed everything sent before.
async fn close(connection: Connection) -> Result<(), String> {
    timeout(SETTLE, connection.close(200, "OK".into()))
        .await
        .map_err(|_| "RabbitMQ did not close the connection in time")?
        .map_err(|error| error.to_string())
}

pub(super) async fn test(credential: &Resolved) -> Result<(), String> {
    let (connection, _channel) = connect(credential).await?;
    close(connection).await
}

struct Message {
    exchange: String,
    routing_key: String,
    message_id: String,
    payload: String,
    properties: BasicProperties,
}

fn short(label: &str, value: String) -> Result<String, String> {
    if value.len() > SHORT || value.contains('\0') {
        return Err(format!("{label} must have at most {SHORT} bytes"));
    }
    Ok(value)
}

impl Message {
    fn render(config: &Value, scope: &Scope<'_>) -> Result<Self, String> {
        let value = |field: &str, default: &str| {
            render_string(config[field].as_str().unwrap_or(default), scope)
                .map_err(|error| error.to_string())
        };
        let exchange = short("exchange", value("exchange", "")?)?;
        let routing_key = short("routing key", value("routingKey", "")?)?;
        if exchange.is_empty() && routing_key.is_empty() {
            return Err("enter the queue name as the routing key, or an exchange".into());
        }
        let mut content_type = short("content type", value("contentType", "")?)?;
        if content_type.is_empty() {
            content_type = "application/json".into();
        }
        let mut message_id = short("message ID", value("messageId", "")?)?;
        if message_id.is_empty() {
            message_id = Uuid::new_v4().to_string();
        }
        let payload = value("payload", "{{ $json }}")?;
        if payload.len() > MAX_PAYLOAD {
            return Err("broker payload exceeds 256 KiB".into());
        }
        let mut headers = FieldTable::default();
        let mut size = 0;
        for (name, value) in crate::name_values(&config["headers"], "headers")? {
            let text = match value {
                Value::String(text) => {
                    render_string(text, scope).map_err(|error| error.to_string())?
                }
                other => other.to_string(),
            };
            let name = short("header name", name.to_owned())?;
            size += name.len() + text.len();
            headers.insert(name.into(), AMQPValue::LongString(text.into()));
        }
        if size > MAX_HEADERS {
            return Err("message headers exceed 32 KiB".into());
        }
        let properties = BasicProperties::default()
            .with_delivery_mode(PERSISTENT)
            .with_content_type(content_type.into())
            .with_message_id(message_id.clone().into())
            .with_timestamp(chrono::Utc::now().timestamp().unsigned_abs())
            .with_headers(headers);
        Ok(Self {
            exchange,
            routing_key,
            message_id,
            payload,
            properties,
        })
    }
}

struct Publisher<'a> {
    credential: &'a Resolved,
    open: Option<(Connection, Channel)>,
}

impl Publisher<'_> {
    async fn publish(&mut self, message: Message) -> Result<Value, String> {
        let (connection, channel) = match self.open.take() {
            Some(open) => open,
            None => {
                let (connection, channel) = connect(self.credential).await?;
                timeout(
                    super::TIMEOUT,
                    channel.confirm_select(ConfirmSelectOptions::default()),
                )
                .await
                .map_err(|_| "RabbitMQ connection timed out")?
                .map_err(|error| error.to_string())?;
                (connection, channel)
            }
        };
        let confirm = timeout(super::TIMEOUT, async {
            channel
                .basic_publish(
                    message.exchange.as_str().into(),
                    message.routing_key.as_str().into(),
                    BasicPublishOptions {
                        mandatory: true,
                        ..Default::default()
                    },
                    message.payload.as_bytes(),
                    message.properties,
                )
                .await?
                .await
        })
        .await;
        // Any failure drops the connection, so a late confirm cannot reach the next item.
        let confirmation = match confirm {
            Ok(Ok(confirmation)) => confirmation,
            Ok(Err(error)) if error.is_amqp_soft_error() => {
                return Err(format!("RabbitMQ refused the message: {error}"));
            }
            Ok(Err(error)) => {
                return Err(format!(
                    "RabbitMQ did not confirm the message, so it may have been published: {error}"
                ));
            }
            Err(_) => {
                return Err(
                    "RabbitMQ did not confirm the message in time, so it may have been published"
                        .into(),
                );
            }
        };
        self.open = Some((connection, channel));
        match confirmation {
            Confirmation::Ack(None) => Ok(json!({
                "exchange": message.exchange,
                "routingKey": message.routing_key,
                "messageId": message.message_id,
            })),
            Confirmation::Ack(Some(returned)) | Confirmation::Nack(Some(returned)) => Err(format!(
                "RabbitMQ could not route the message to a queue: {}",
                returned.reply_text
            )),
            Confirmation::Nack(None) => Err("RabbitMQ rejected the message".into()),
            Confirmation::NotRequested => Err("RabbitMQ did not confirm the message".into()),
        }
    }
}

struct RabbitMq;

pub fn register(registry: &mut Registry) {
    registry.register(Arc::new(RabbitMq));
}

#[async_trait]
impl Node for RabbitMq {
    fn descriptor(&self) -> NodeDescriptor {
        NodeDescriptor {
            kind: "integration.rabbitmq".into(),
            display_name: "RabbitMQ Publish".into(),
            category: "Integrations".into(),
            description: "Publish one persistent message per input item and wait until RabbitMQ has routed and confirmed it.".into(),
            icon: "brand:rabbitmq".into(),
            inputs: vec!["main".into()],
            outputs: vec!["main".into()],
            dynamic_outputs: false,
            trigger: false,
            config_schema: json!({"fields":[
                {"name":"credential","label":"Broker credential","type":"credential","required":true},
                {"name":"exchange","label":"Exchange","type":"string","expression":true,
                 "description":"Leave blank to send directly to a queue. The exchange must exist."},
                {"name":"routingKey","label":"Routing key","type":"string","expression":true,
                 "description":"Without an exchange, enter the queue name."},
                {"name":"payload","label":"Payload","type":"text","expression":true,"default":"{{ $json }}"},
                {"name":"contentType","label":"Content type","type":"string","expression":true,"default":"application/json"},
                {"name":"messageId","label":"Message ID","type":"string","expression":true,
                 "description":"Leave blank for a random ID. Map a stable ID so consumers can detect a repeated message."},
                {"name":"headers","label":"Headers","type":"keyValue","expression":true},
            ]}),
            credentials: CREDENTIAL,
        }
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let credential = super::credential(&ctx, "amqp").await?;
        uri(&credential).map_err(NodeError::Config)?;
        let mut publisher = Publisher {
            credential: &credential,
            open: None,
        };
        let items = ctx.take_main();
        let scope = ctx.scope();
        let mut output = Vec::new();
        let mut errors = Vec::new();
        for (index, item) in items.iter().enumerate() {
            let scope = scope.item(item, &items, index);
            let result = match Message::render(ctx.config, &scope) {
                Ok(message) => publisher.publish(message).await,
                Err(error) => Err(error),
            };
            match result {
                Ok(value) => output.push(value),
                Err(error) => {
                    ctx.item_error(&mut errors, index, item, credential.secrets.redact(&error))?;
                }
            }
        }
        if let Some((connection, _channel)) = publisher.open {
            // Every message is already confirmed.
            let _ = close(connection).await;
        }
        Ok(NodeResult::with_errors(
            PortItems::from([("main".into(), output)]),
            errors,
        ))
    }
}

/// Unsettled messages of one poll. Dropping it closes the connection, and the
/// broker then puts the messages back into the queue.
pub(crate) struct Delivery {
    connection: Connection,
    channel: Channel,
    accepted: Option<u64>,
    rejected: Vec<u64>,
}

impl Delivery {
    pub(crate) async fn acknowledge(self) -> Result<(), String> {
        timeout(SETTLE, async {
            for tag in self.rejected {
                self.channel
                    .basic_reject(tag, BasicRejectOptions { requeue: false })
                    .await?;
            }
            if let Some(tag) = self.accepted {
                self.channel
                    .basic_ack(tag, BasicAckOptions { multiple: true })
                    .await?;
            }
            Ok::<_, lapin::Error>(())
        })
        .await
        .map_err(|_| "RabbitMQ acknowledgement timed out")?
        .map_err(|error| error.to_string())?;
        close(self.connection).await
    }
}

async fn get(channel: &Channel, queue: &str) -> Result<Option<BasicGetMessage>, String> {
    channel
        .basic_get(queue.into(), BasicGetOptions { no_ack: false })
        .await
        .map_err(|error| error.to_string())
}

pub(crate) async fn read(
    credential: &Resolved,
    queue: &str,
    oversized: Oversized,
) -> Result<(Vec<Event>, Delivery), String> {
    let (connection, channel) = connect(credential).await?;
    let mut delivery = Delivery {
        connection,
        channel,
        accepted: None,
        rejected: Vec::new(),
    };
    let mut events = Vec::new();
    let mut bytes = 0;
    let deadline = Instant::now() + POLL_WINDOW;
    // Reserve room for one full message, because its size is unknown until it arrives.
    while events.len() + delivery.rejected.len() < MAX_MESSAGES
        && bytes <= MAX_BATCH - MAX_PAYLOAD
        && Instant::now() < deadline
    {
        let Some(message) = get(&delivery.channel, queue).await? else {
            break;
        };
        let tag = message.delivery_tag;
        if message.data.len() > MAX_PAYLOAD {
            if oversized == Oversized::Reject {
                delivery.rejected.push(tag);
                continue;
            }
            if events.is_empty() && delivery.rejected.is_empty() {
                return Err(format!(
                    "a message in queue `{queue}` exceeds 256 KiB; remove it or set Oversized messages to Reject"
                ));
            }
            // Start the earlier messages first. The next poll reports this one.
            break;
        }
        bytes += message.data.len();
        delivery.accepted = Some(tag);
        events.push(Event {
            key: key(&message),
            input: input(queue, &message),
        });
    }
    Ok((events, delivery))
}

pub(crate) async fn sample(credential: &Resolved, queue: &str) -> Result<Option<Value>, String> {
    let (connection, channel) = connect(credential).await?;
    let sample = get(&channel, queue).await?;
    let input = sample.as_ref().map(|message| input(queue, message));
    if let Some(message) = sample {
        channel
            .basic_reject(message.delivery_tag, BasicRejectOptions { requeue: true })
            .await
            .map_err(|error| error.to_string())?;
    }
    close(connection).await?;
    Ok(input)
}

/// A message ID identifies a redelivery. Without one, every delivery is new.
fn key(message: &BasicGetMessage) -> [u8; 32] {
    match message.properties.message_id() {
        Some(id) if !id.is_empty() => Sha256::digest(id.as_str()).into(),
        _ => Sha256::digest(Uuid::new_v4()).into(),
    }
}

fn input(queue: &str, message: &BasicGetMessage) -> Value {
    let properties = &message.properties;
    let mut input = json!({
        "queue": queue,
        "exchange": clean(message.exchange.as_str()),
        "routingKey": clean(message.routing_key.as_str()),
        "messageId": properties.message_id().as_ref().map(|id| clean(id.as_str())),
        "redelivered": message.redelivered,
        "timestamp": properties.timestamp().and_then(date),
        "contentType": properties.content_type().as_ref().map(|value| clean(value.as_str())),
        "headers": properties.headers().as_ref().map_or_else(|| json!({}), table),
    });
    match payload(&message.data) {
        Some(payload) => input["payload"] = payload,
        None => {
            input["payload"] = STANDARD.encode(&message.data).into();
            input["payloadEncoding"] = "base64".into();
        }
    }
    input
}

/// JSON, otherwise text. `None` for bytes that PostgreSQL cannot store as JSON:
/// invalid UTF-8 and NUL characters, which would block the queue forever.
pub(super) fn payload(data: &[u8]) -> Option<Value> {
    let text = std::str::from_utf8(data).ok()?;
    let value = serde_json::from_str(text).unwrap_or_else(|_| text.into());
    storable(&value).then_some(value)
}

fn storable(value: &Value) -> bool {
    match value {
        Value::String(text) => !text.contains('\0'),
        Value::Array(rows) => rows.iter().all(storable),
        Value::Object(fields) => fields
            .iter()
            .all(|(name, value)| !name.contains('\0') && storable(value)),
        _ => true,
    }
}

pub(super) fn clean(text: &str) -> String {
    text.replace('\0', "\u{fffd}")
}

fn date(seconds: u64) -> Option<Value> {
    let date = chrono::DateTime::from_timestamp(i64::try_from(seconds).ok()?, 0)?;
    // RFC 3339 has four-digit years. Some publishers send milliseconds.
    (chrono::Datelike::year(&date) <= 9999).then(|| json!(date))
}

fn table(fields: &FieldTable) -> Value {
    fields
        .inner()
        .iter()
        .map(|(name, value)| (clean(name.as_str()), header(value)))
        .collect::<serde_json::Map<_, _>>()
        .into()
}

fn header(value: &AMQPValue) -> Value {
    let bytes = |bytes: &[u8]| match std::str::from_utf8(bytes) {
        Ok(text) if !text.contains('\0') => text.into(),
        _ => STANDARD.encode(bytes).into(),
    };
    match value {
        AMQPValue::Boolean(value) => json!(value),
        AMQPValue::ShortShortInt(value) => json!(value),
        AMQPValue::ShortShortUInt(value) => json!(value),
        AMQPValue::ShortInt(value) => json!(value),
        AMQPValue::ShortUInt(value) => json!(value),
        AMQPValue::LongInt(value) => json!(value),
        AMQPValue::LongUInt(value) => json!(value),
        AMQPValue::LongLongInt(value) => json!(value),
        AMQPValue::Float(value) => json!(value),
        AMQPValue::Double(value) => json!(value),
        AMQPValue::DecimalValue(value) => {
            json!(f64::from(value.value) / 10f64.powi(value.scale.into()))
        }
        AMQPValue::ShortString(value) => clean(value.as_str()).into(),
        AMQPValue::LongString(value) => bytes(LongString::as_bytes(value)),
        AMQPValue::ByteArray(value) => bytes(value.as_slice()),
        AMQPValue::Timestamp(value) => date(*value).unwrap_or_else(|| json!(value)),
        AMQPValue::FieldArray(values) => values.as_slice().iter().map(header).collect(),
        AMQPValue::FieldTable(fields) => table(fields),
        AMQPValue::Void => Value::Null,
    }
}

#[cfg(test)]
mod tests;
