use std::str::FromStr;

use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;
use wormation_engine::FlowDefinition;

use address::AddressList;

pub mod address;
pub mod callback;
pub mod event;
pub mod github;
pub mod input;
pub mod package;
pub mod sample;
pub mod subflow;

pub const MANUAL: &str = "trigger.start";
pub const WEBHOOK: &str = "trigger.webhook";
pub const CRON: &str = "trigger.cron";
pub const ERROR: &str = "trigger.error";
pub const CONVERSATION: &str = "trigger.conversation";
pub const CONVERSATION_REPLY: &str = "core.conversationReply";
pub const WEBHOOK_CREDENTIAL_TYPES: &[&str] = &["webhookHeader", "webhookBasic", "webhookBearer"];

#[derive(thiserror::Error, Debug)]
pub enum Error {
    #[error("webhook path must contain URL-safe segments (e.g. `orders/new`)")]
    Path,
    #[error("invalid trigger configuration: {0}")]
    Config(#[from] serde_json::Error),
    #[error("webhook must specify at least one HTTP method")]
    Method,
    #[error("select a webhook authentication credential")]
    Credential,
    #[error("webhook timeout must be between 1 and 120 seconds")]
    Timeout,
    #[error("webhook rate limit must not exceed 100,000 requests per minute")]
    RateLimit,
    #[error("cron expression must have five or six fields")]
    CronFields,
    #[error("invalid cron expression")]
    Cron,
    #[error("use a valid IANA time zone, such as UTC or Europe/Berlin")]
    TimeZone,
    #[error("sub-flow input: {0}")]
    Subflow(String),
    #[error("event trigger: {0}")]
    Event(&'static str),
    #[error("GitHub Issues trigger: {0}")]
    GitHub(&'static str),
    #[error("callback trigger: {0}")]
    Callback(String),
    #[error("trigger `{node}`: {error}")]
    Node { node: String, error: Box<Error> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Method {
    Get,
    Post,
    Put,
    Patch,
    Delete,
    Head,
}

impl Method {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
            Self::Head => "HEAD",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ResponseMode {
    #[default]
    Immediately,
    WhenFinished,
    Respond,
}

impl ResponseMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Immediately => "immediately",
            Self::WhenFinished => "when_finished",
            Self::Respond => "respond",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AuthMode {
    #[default]
    None,
    Credential,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Webhook {
    pub path: String,
    #[serde(deserialize_with = "methods")]
    pub methods: Vec<Method>,
    pub auth: AuthMode,
    pub credential: String,
    pub response_mode: ResponseMode,
    pub timeout_seconds: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requests_per_minute: Option<u32>,
    /// Empty allows every address.
    #[serde(skip_serializing_if = "AddressList::is_empty")]
    pub allowed_ips: AddressList,
}

fn methods<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Vec<Method>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Input {
        List(Vec<Method>),
        Text(String),
    }
    match Input::deserialize(input)? {
        Input::List(list) => Ok(list),
        Input::Text(text) => text
            .split(',')
            .map(|method| {
                serde_json::from_value(Value::String(method.trim().to_ascii_uppercase()))
                    .map_err(serde::de::Error::custom)
            })
            .collect(),
    }
}

impl Default for Webhook {
    fn default() -> Self {
        Self {
            path: String::new(),
            methods: vec![Method::Post],
            auth: AuthMode::None,
            credential: String::new(),
            response_mode: ResponseMode::Immediately,
            timeout_seconds: 30,
            requests_per_minute: None,
            allowed_ips: AddressList::default(),
        }
    }
}

impl Webhook {
    pub fn parse(config: &Value) -> Result<Self, Error> {
        let config: Self = serde_json::from_value(config.clone())?;
        if !valid_path(&config.path) {
            return Err(Error::Path);
        }
        if config.methods.is_empty() {
            return Err(Error::Method);
        }
        if !(1..=120).contains(&config.timeout_seconds) {
            return Err(Error::Timeout);
        }
        if config
            .requests_per_minute
            .is_some_and(|limit| limit > 100_000)
        {
            return Err(Error::RateLimit);
        }
        config.credential_id()?;
        Ok(config)
    }

    pub fn credential_id(&self) -> Result<Option<Uuid>, Error> {
        match self.auth {
            AuthMode::None => Ok(None),
            AuthMode::Credential => self
                .credential
                .parse()
                .map(Some)
                .map_err(|_| Error::Credential),
        }
    }
}

pub fn valid_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 200
        && path.split('/').all(|part| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~'))
        })
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Missed {
    #[default]
    CatchUpOnce,
    Skip,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Cron {
    pub expression: String,
    /// Omitted in a draft when inheriting. Registrations store a concrete zone.
    pub timezone: Option<String>,
    pub missed: Missed,
}

impl Default for Cron {
    fn default() -> Self {
        Self {
            expression: "*/15 * * * *".into(),
            timezone: None,
            missed: Missed::CatchUpOnce,
        }
    }
}

impl Cron {
    pub fn parse(config: &Value) -> Result<Self, Error> {
        let config: Self = serde_json::from_value(config.clone())?;
        config.schedule()?;
        Ok(config)
    }

    fn schedule(&self) -> Result<(cron::Schedule, Tz), Error> {
        let expression = match self.expression.split_whitespace().count() {
            5 => format!("0 {}", self.expression),
            6 => self.expression.clone(),
            _ => return Err(Error::CronFields),
        };
        let schedule = cron::Schedule::from_str(&expression).map_err(|_| Error::Cron)?;
        Ok((schedule, self.zone()?))
    }

    fn zone(&self) -> Result<Tz, Error> {
        self.timezone
            .as_deref()
            .unwrap_or("UTC")
            .parse()
            .map_err(|_| Error::TimeZone)
    }

    pub fn next_after(&self, time: DateTime<Utc>) -> Result<Option<DateTime<Utc>>, Error> {
        Ok(self.occurrences()?(time))
    }

    /// Reuse one parsed rule when projecting many disjoint time intervals.
    pub fn occurrences(
        &self,
    ) -> Result<impl Fn(DateTime<Utc>) -> Option<DateTime<Utc>> + use<>, Error> {
        let (schedule, timezone) = self.schedule()?;
        Ok(move |time: DateTime<Utc>| {
            schedule
                .after(&time.with_timezone(&timezone))
                .next()
                .map(|next| next.to_utc())
        })
    }

    pub fn input(
        &self,
        scheduled: DateTime<Utc>,
        triggered: DateTime<Utc>,
    ) -> Result<Value, Error> {
        let zone = self.zone()?;
        Ok(serde_json::json!({
            "scheduledAt": scheduled,
            "scheduledLocal": scheduled.with_timezone(&zone).to_rfc3339(),
            "triggeredAt": triggered,
            "timezone": zone.name(),
        }))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Kind {
    Webhook(Webhook),
    /// A webhook with an IP allowlist. Older servers ignore unknown settings,
    /// but cannot read this tag, so they never serve it to every address.
    RestrictedWebhook(Webhook),
    #[serde(rename = "github_issues")]
    GitHubIssues(github::Issues),
    /// Declared by an installed plugin and served by the shared callback route.
    Callback(callback::Trigger),
    Cron(Cron),
    Poll(event::Poll),
    /// Keeps a connection open instead of polling.
    Stream(event::Stream),
}

impl From<Webhook> for Kind {
    fn from(webhook: Webhook) -> Self {
        if webhook.allowed_ips.is_empty() {
            Self::Webhook(webhook)
        } else {
            Self::RestrictedWebhook(webhook)
        }
    }
}

#[derive(Clone)]
pub struct Registration {
    pub node_id: String,
    pub kind: Kind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WebhookResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Value,
}

pub fn registrations(definition: &FlowDefinition) -> Result<Vec<Registration>, Error> {
    let mut result = Vec::new();
    let mut has_subflow = false;
    for node in &definition.nodes {
        let kind = match node.kind.as_str() {
            WEBHOOK => Webhook::parse(&node.config).map(Kind::from),
            github::KIND => {
                if node.disabled {
                    continue;
                }
                github::Issues::parse(&node.config).map(Kind::GitHubIssues)
            }
            CRON => Cron::parse(&node.config).map(Kind::Cron),
            event::RSS
            | event::FILE
            | event::IMAP
            | event::KAFKA
            | event::MQTT
            | event::RABBITMQ => event::Poll::parse(&node.kind, &node.config).map(Kind::Poll),
            event::SSE => event::Stream::parse(&node.kind, &node.config).map(Kind::Stream),
            subflow::KIND => {
                if has_subflow {
                    return Err(Error::Subflow(
                        "a flow can have only one Sub-flow trigger".into(),
                    ));
                }
                has_subflow = true;
                subflow::Trigger::parse(&node.config).map_err(|error| Error::Node {
                    node: node.id.clone(),
                    error: Box::new(error),
                })?;
                continue;
            }
            _ => continue,
        }
        .map_err(|error| Error::Node {
            node: node.id.clone(),
            error: Box::new(error),
        })?;
        result.push(Registration {
            node_id: node.id.clone(),
            kind,
        });
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_path_segments() {
        assert!(valid_path("orders/new"));
        for path in ["", "/", "../private", "foo/%2f", "foo//bar", "a?b", "foo/"] {
            assert!(!valid_path(path), "{path}");
        }
    }

    #[test]
    fn restricted_webhooks_use_a_tag_that_older_servers_cannot_read() {
        let stored = |config: Value| {
            serde_json::to_value(Kind::from(Webhook::parse(&config).unwrap())).unwrap()
        };
        let open = stored(serde_json::json!({"path": "orders", "allowedIps": " "}));
        assert_eq!(open["kind"], "webhook");
        assert!(open.get("allowedIps").is_none());
        let restricted = stored(serde_json::json!({"path": "orders", "allowedIps": "10.0.0.1"}));
        assert_eq!(restricted["kind"], "restricted_webhook");
        assert_eq!(restricted["allowedIps"], serde_json::json!(["10.0.0.1"]));
        let error = Webhook::parse(&serde_json::json!({"path": "orders", "allowedIps": "nope"}))
            .unwrap_err()
            .to_string();
        assert!(error.contains("`nope`"), "{error}");
    }

    #[test]
    fn five_fields_use_zero_seconds_and_honor_the_timezone() {
        let time: DateTime<Utc> = "2026-07-01T04:30:55Z".parse().unwrap();
        let cron = Cron {
            expression: "0 9 * * *".into(),
            timezone: Some("Europe/Berlin".into()),
            ..Cron::default()
        };
        assert_eq!(
            cron.next_after(time).unwrap().unwrap().to_rfc3339(),
            "2026-07-01T07:00:00+00:00"
        );
    }
}
