use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{CONVERSATION, CRON, Cron, ERROR, MANUAL, WEBHOOK, event, github, strava, subflow};

pub const MAX_BYTES: usize = 256 * 1024;
pub const CONVERSATION_PREFIX: &str = "editor-test-";

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ValueType {
    Any,
    String,
    Boolean,
    Number,
    Integer,
    Object,
    Array,
}

impl ValueType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Any => "any",
            Self::String => "string",
            Self::Boolean => "boolean",
            Self::Number => "number",
            Self::Integer => "integer",
            Self::Object => "object",
            Self::Array => "array",
        }
    }

    fn matches(self, value: &Value) -> bool {
        match self {
            Self::Any => true,
            Self::String => value.is_string(),
            Self::Boolean => value.is_boolean(),
            Self::Number => value.is_number(),
            Self::Integer => value.as_f64().is_some_and(|number| number.fract() == 0.0),
            Self::Object => value.is_object(),
            Self::Array => value.is_array(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Capture {
    Webhook,
    Source,
    Retained,
}

impl Capture {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Webhook => "webhook",
            Self::Source => "source",
            Self::Retained => "retained",
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Contract {
    /// Multi-item inputs map with item and node references rather than $run.input.
    pub item_input: bool,
    pub fields: Vec<Field>,
    pub capture: Option<Capture>,
    pub hint: &'static str,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Field {
    /// Literal object keys. An input schema property can itself contain a dot.
    pub path: Vec<String>,
    pub value_type: ValueType,
    pub required: bool,
    pub nullable: bool,
    pub description: String,
}

impl Field {
    fn new(path: &str, value_type: ValueType) -> Self {
        Self {
            path: path.split('.').map(str::to_owned).collect(),
            value_type,
            required: true,
            nullable: false,
            description: String::new(),
        }
    }

    fn nullable(mut self) -> Self {
        self.nullable = true;
        self
    }

    fn optional(mut self) -> Self {
        self.required = false;
        self
    }
}

pub fn contract(kind: &str) -> Option<Contract> {
    use ValueType::*;
    let field = Field::new;
    let (fields, capture, hint) = match kind {
        MANUAL | subflow::KIND => (vec![], None, ""),
        CONVERSATION => (
            vec![field("message", String), field("conversationId", String)],
            None,
            "The conversation ID is shared by messages in the same thread. Editor examples use test IDs.",
        ),
        CRON => (
            vec![
                field("scheduledAt", String),
                field("scheduledLocal", String).optional(),
                field("triggeredAt", String),
                field("timezone", String),
            ],
            None,
            "A test tick uses the next occurrence of the draft schedule.",
        ),
        ERROR => (
            vec![
                field("run", String),
                field("flow", String),
                field("failedNode", String).nullable(),
                field("error", String).nullable(),
                field("url", String),
            ],
            None,
            "",
        ),
        WEBHOOK => (
            vec![
                field("method", String),
                field("path", String),
                field("headers", Object),
                field("query", Object),
                field("body", Any).nullable(),
            ],
            Some(Capture::Webhook),
            "",
        ),
        event::RSS => (
            vec![
                field("id", String),
                field("title", String).nullable(),
                field("published", String).nullable(),
                field("updated", String).nullable(),
                field("links", Array),
                field("summary", String).nullable(),
            ],
            Some(Capture::Source),
            "",
        ),
        github::KIND => (
            vec![
                field("deliveryId", String),
                field("action", String),
                field("repository", Object),
                field("repository.full_name", String),
                field("issue", Object),
                field("issue.number", Integer).optional(),
                field("issue.title", String).optional(),
                field("issue.state", String).optional(),
                field("issue.html_url", String).optional(),
                field("sender", Object).nullable(),
                field("sender.login", String).optional(),
            ],
            Some(Capture::Retained),
            "",
        ),
        strava::KIND => (
            vec![
                field("verified", Boolean),
                field("applicationId", Integer),
                field("event", Object),
                field("event.object_type", String),
                field("event.object_id", Integer),
                field("event.aspect_type", String),
                field("event.owner_id", Integer),
                field("event.subscription_id", Integer),
                field("event.event_time", Integer),
                field("event.updates", Object),
            ],
            Some(Capture::Retained),
            "This is an activity notification. Fetch activity details separately.",
        ),
        event::FILE => (
            vec![
                field("name", String),
                field("directory", String),
                field("modifiedAt", String),
                field("size", Integer),
            ],
            Some(Capture::Source),
            "Samples contain metadata only.",
        ),
        event::IMAP => (
            vec![
                field("mailbox", String),
                field("uid", Integer),
                field("uidValidity", Integer),
                field("receivedAt", String).nullable(),
                field("size", Integer).nullable(),
            ],
            Some(Capture::Source),
            "Samples contain metadata only.",
        ),
        event::KAFKA => (
            vec![
                field("topic", String),
                field("partition", Integer),
                field("offset", Integer),
                field("key", Any).nullable(),
                field("payload", Any).nullable(),
                field("timestamp", String),
            ],
            Some(Capture::Source),
            "",
        ),
        event::MQTT => (
            vec![
                field("topic", String),
                field("payload", Object),
                field("payload.id", String),
            ],
            Some(Capture::Source),
            "Messages must have a stable, nonempty string payload.id. Capture uses a separate clean session.",
        ),
        event::RABBITMQ => (
            vec![
                field("queue", String),
                field("exchange", String),
                field("routingKey", String),
                field("messageId", String).nullable(),
                field("redelivered", Boolean),
                field("timestamp", String).nullable(),
                field("contentType", String).nullable(),
                field("headers", Object),
                field("payload", Any).nullable(),
                field("payloadEncoding", String).optional(),
            ],
            Some(Capture::Source),
            "Fetching a sample returns the message to the queue. It is then marked as redelivered and may change position.",
        ),
        event::SSE => (
            vec![
                field("id", String).nullable(),
                field("event", String),
                field("data", Any).nullable(),
                field("receivedAt", String),
            ],
            Some(Capture::Source),
            "Listens on a separate connection for up to 15 seconds and takes the next event.",
        ),
        _ => return None,
    };
    Some(Contract {
        item_input: matches!(kind, MANUAL | subflow::KIND),
        fields,
        capture,
        hint,
    })
}

pub fn draft_contract(kind: &str, config: &Value) -> Result<Option<Contract>, String> {
    let mut contract = contract(kind);
    if kind == subflow::KIND
        && let Some(contract) = &mut contract
    {
        contract.fields = subflow::Trigger::parse(config)
            .map_err(|error| error.to_string())?
            .input_schema
            .sample_fields();
    }
    Ok(contract)
}

pub fn example(kind: &str, config: &Value, now: DateTime<Utc>) -> Result<Value, String> {
    example_in_zone(kind, config, now, chrono_tz::UTC)
}

pub fn example_in_zone(
    kind: &str,
    config: &Value,
    now: DateTime<Utc>,
    timezone: chrono_tz::Tz,
) -> Result<Value, String> {
    let text = |field: &str, fallback: &str| {
        config[field]
            .as_str()
            .filter(|value| !value.is_empty())
            .unwrap_or(fallback)
            .to_owned()
    };
    let sample = match kind {
        MANUAL => json!({}),
        subflow::KIND => subflow::Trigger::parse(config)
            .map_err(|error| error.to_string())?
            .input_schema
            .sample_item(),
        CONVERSATION => json!({
            "message": "Hello from Workflow Chat!",
            "conversationId": format!("{CONVERSATION_PREFIX}{}", Uuid::new_v4()),
        }),
        CRON => {
            let mut cron = Cron::parse(config).map_err(|error| error.to_string())?;
            cron.timezone.get_or_insert_with(|| timezone.name().into());
            let next = cron
                .next_after(now)
                .map_err(|error| error.to_string())?
                .ok_or("the draft schedule has no future occurrence")?;
            cron.input(next, next).map_err(|error| error.to_string())?
        }
        ERROR => {
            let run = Uuid::new_v4();
            let flow = Uuid::new_v4();
            json!({"run":run,"flow":flow,"failedNode":"example-step","error":"Example failure","url":format!("/flows/{flow}?run={run}")})
        }
        WEBHOOK => json!({
            "method": config["methods"].as_str().and_then(|methods| methods.split(',').next())
                .map(str::trim).filter(|method| !method.is_empty()).unwrap_or("POST").to_ascii_uppercase(),
            "path": text("path", "orders/new"),
            "headers": {"content-type": "application/json"},
            "query": {},
            "body": {"orderId":"example-order"},
        }),
        event::RSS => json!({"id":"example","title":"Example entry","published":now,"updated":null,
                            "links":["https://example.com/entry"],"summary":"Example feed summary"}),
        event::FILE => {
            json!({"name":"example.txt","directory":text("directory", "incoming"),"modifiedAt":now,"size":128})
        }
        event::IMAP => {
            json!({"mailbox":text("mailbox", "INBOX"),"uid":42,"uidValidity":1,"receivedAt":now,"size":512})
        }
        event::KAFKA => {
            json!({"topic":text("topic", "example"),"partition":config["partition"].as_i64().unwrap_or(0),
                               "offset":42,"key":"example-key","payload":{"orderId":"example-order"},"timestamp":now})
        }
        event::MQTT => {
            json!({"topic":text("topic", "example/events"),"payload":{"id":"example-event","state":"ready"}})
        }
        event::RABBITMQ => json!({
            "queue":text("queue", "example"),"exchange":"","routingKey":text("queue", "example"),
            "messageId":"example-message","redelivered":false,"timestamp":now,
            "contentType":"application/json","headers":{},"payload":{"orderId":"example-order"},
        }),
        event::SSE => json!({
            "id":"42","event":"message","data":{"orderId":"example-order"},"receivedAt":now,
        }),
        github::KIND => json!({
            "deliveryId":Uuid::new_v4(),"action":"opened","repository":{"full_name":"example/project"},
            "issue":{"number":42,"title":"Example issue","state":"open","html_url":"https://github.com/example/project/issues/42"},
            "sender":{"login":"example-user"},
        }),
        strava::KIND => json!({
            "verified":false,"applicationId":1,
            "event":{"object_type":"activity","object_id":42,"aspect_type":"create","owner_id":1,
                     "subscription_id":1,"event_time":now.timestamp(),"updates":{}},
        }),
        _ => return Err("this trigger does not provide samples".into()),
    };
    Ok(sample)
}

pub fn validate_example(kind: &str, config: &Value, value: &Value) -> Result<(), String> {
    let contract = draft_contract(kind, config)?.ok_or("this trigger does not provide samples")?;
    // Start accepts arbitrary JSON and normalizes it at the worker boundary.
    if kind == MANUAL {
        return Ok(());
    }
    if kind == subflow::KIND {
        let schema = subflow::Trigger::parse(config).map_err(|error| error.to_string())?;
        let items = crate::input::Input::Json.items(value, MAX_BYTES)?;
        for (index, item) in items.iter().enumerate() {
            schema
                .validate_item(item)
                .map_err(|error| format!("item {index}: {error}"))?;
        }
        return Ok(());
    }
    check_fields(&contract, value)?;
    if kind == CONVERSATION
        && !value["conversationId"].as_str().is_some_and(|id| {
            id.strip_prefix(CONVERSATION_PREFIX)
                .is_some_and(|id| Uuid::parse_str(id).is_ok())
        })
    {
        return Err("use a generated test conversation ID".into());
    }
    if kind == event::MQTT && value["payload"]["id"].as_str().is_none_or(str::is_empty) {
        return Err("provide a nonempty string payload.id".into());
    }
    Ok(())
}

pub fn check_fields(contract: &Contract, value: &Value) -> Result<(), String> {
    if !value.is_object() {
        return Err("provide one JSON object for this trigger".into());
    }
    for field in &contract.fields {
        let actual = field
            .path
            .iter()
            .try_fold(value, |value, key| value.get(key));
        if actual.is_none() && field.required {
            return Err(format!("missing sample field “{}”", field.path.join(".")));
        }
        if let Some(actual) = actual
            && !(field.value_type.matches(actual) || (field.nullable && actual.is_null()))
        {
            return Err(format!(
                "sample field “{}” must be {}",
                field.path.join("."),
                field.value_type.as_str()
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn examples_match_the_declared_types_and_preserve_item_inputs() {
        let now = DateTime::parse_from_rfc3339("2026-12-13T10:01:00Z")
            .unwrap()
            .to_utc();
        for kind in [
            MANUAL,
            subflow::KIND,
            CONVERSATION,
            CRON,
            ERROR,
            WEBHOOK,
            event::RSS,
            github::KIND,
            strava::KIND,
            event::FILE,
            event::IMAP,
            event::KAFKA,
            event::MQTT,
            event::RABBITMQ,
            event::SSE,
        ] {
            let sample = example(kind, &json!({}), now).unwrap();
            validate_example(kind, &json!({}), &sample)
                .unwrap_or_else(|error| panic!("{kind}: {error}"));
        }
        assert_eq!(
            example(CRON, &json!({"timezone":"Europe/Berlin"}), now).unwrap()["scheduledAt"],
            "2026-12-13T10:15:00Z"
        );
        let zone = chrono_tz::Europe::Berlin;
        let inherited =
            example_in_zone(CRON, &json!({"expression":"0 12 * * *"}), now, zone).unwrap();
        assert_eq!(inherited["timezone"], "Europe/Berlin");
        assert_eq!(inherited["scheduledAt"], "2026-12-13T11:00:00Z");
        assert_eq!(inherited["scheduledLocal"], "2026-12-13T12:00:00+01:00");
        let fixed = example_in_zone(
            CRON,
            &json!({"expression":"0 12 * * *","timezone":"UTC"}),
            now,
            zone,
        )
        .unwrap();
        assert_eq!(fixed["scheduledAt"], "2026-12-13T12:00:00Z");
        let config = json!({"inputSchema":{"type":"object","properties":{
            "customer.name":{"type":"string","maxLength":2},"priority":{"type":"integer"},"active":{"type":"boolean"}
        },"required":["customer.name","priority"]}});
        let contract = draft_contract(subflow::KIND, &config).unwrap().unwrap();
        assert!(contract.item_input);
        assert_eq!(contract.fields[1].path, ["customer.name"]);
        let sample = example(subflow::KIND, &config, now).unwrap();
        validate_example(
            subflow::KIND,
            &config,
            &json!([sample, {"customer.name":"ok","priority":2}]),
        )
        .unwrap();
        assert!(validate_example(subflow::KIND, &config, &json!({"priority":"bad"})).is_err());
        assert!(
            validate_example(subflow::KIND, &config, &json!([sample, 2]))
                .unwrap_err()
                .starts_with("item 1:")
        );
        assert!(validate_example(subflow::KIND, &json!({}), &json!([1, null, {"id":2}])).is_ok());
        assert!(validate_example(MANUAL, &json!({}), &json!([{"id":1},{"id":2}])).is_ok());
        assert!(validate_example(MANUAL, &json!({}), &json!([1, null, {"id":2}])).is_ok());
    }

    #[test]
    fn conversation_examples_are_isolated_from_real_thread_ids() {
        let now = Utc::now();
        let a = example(CONVERSATION, &json!({}), now).unwrap();
        let b = example(CONVERSATION, &json!({}), now).unwrap();
        assert_ne!(a["conversationId"], b["conversationId"]);
        let live = json!({"message":"sample","conversationId":Uuid::new_v4()});
        assert!(validate_example(CONVERSATION, &json!({}), &live).is_err());
    }
}
