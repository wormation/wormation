use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;

use crate::Error;

pub const RSS: &str = "trigger.rss";
pub const FILE: &str = "trigger.file";
pub const IMAP: &str = "trigger.imap";
pub const KAFKA: &str = "trigger.kafka";
pub const MQTT: &str = "trigger.mqtt";
pub const RABBITMQ: &str = "trigger.rabbitmq";

/// What a poll does with a message above the payload limit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Oversized {
    /// Leave it in the queue and report a source error.
    #[default]
    Stop,
    /// Discard it, or let the broker move it to a dead-letter exchange.
    Reject,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "camelCase")]
pub enum Source {
    Rss {
        url: String,
    },
    File {
        directory: String,
    },
    Imap {
        credential: uuid::Uuid,
        mailbox: String,
    },
    Kafka {
        credential: uuid::Uuid,
        topic: String,
        #[serde(default)]
        partition: i32,
    },
    Mqtt {
        credential: uuid::Uuid,
        topic: String,
    },
    Rabbitmq {
        credential: uuid::Uuid,
        queue: String,
        #[serde(default)]
        oversized: Oversized,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Poll {
    #[serde(flatten)]
    pub source: Source,
    #[serde(default = "interval")]
    pub interval_seconds: u32,
}

fn interval() -> u32 {
    60
}

impl Poll {
    pub fn parse(kind: &str, config: &Value) -> Result<Self, Error> {
        let config = config.as_object().cloned().unwrap_or_default();
        let mut config = config;
        let source = kind.strip_prefix("trigger.").unwrap_or(kind);
        config.insert("source".into(), Value::String(source.into()));
        let poll: Self = serde_json::from_value(Value::Object(config))?;
        if !(10..=86_400).contains(&poll.interval_seconds) {
            return Err(Error::Event(
                "use a poll interval between 10 and 86400 seconds",
            ));
        }
        match &poll.source {
            Source::Rss { url } => {
                parse_rss_url(url)?;
            }
            Source::File { directory } => {
                if directory.len() > 512
                    || directory.split('/').any(|part| {
                        part.is_empty()
                            || matches!(part, "." | "..")
                            || !part
                                .bytes()
                                .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
                    })
                {
                    return Err(Error::Event(
                        "enter a relative directory below the operator's file trigger root",
                    ));
                }
            }
            Source::Imap { mailbox, .. } => {
                if mailbox.is_empty() || mailbox.len() > 256 || mailbox.contains(['\r', '\n', '\0'])
                {
                    return Err(Error::Event("invalid mailbox"));
                }
            }
            Source::Kafka {
                topic, partition, ..
            } => {
                if *partition < 0 || !topic_valid(topic) {
                    return Err(Error::Event(
                        "enter a Kafka topic and nonnegative partition",
                    ));
                }
            }
            Source::Mqtt { topic, .. } => {
                if topic.is_empty() || topic.len() > 256 || topic.contains(['#', '+', '\0']) {
                    return Err(Error::Event(
                        "enter a concrete MQTT topic without wildcards",
                    ));
                }
            }
            Source::Rabbitmq { queue, .. } => {
                if queue.is_empty() || queue.len() > 255 || queue.contains('\0') {
                    return Err(Error::Event("enter a queue name of at most 255 bytes"));
                }
            }
        }
        Ok(poll)
    }

    pub fn label(&self) -> &'static str {
        match self.source {
            Source::Rss { .. } => "rss",
            Source::File { .. } => "file",
            Source::Imap { .. } => "imap",
            Source::Kafka { .. } => "kafka",
            Source::Mqtt { .. } => "mqtt",
            Source::Rabbitmq { .. } => "rabbitmq",
        }
    }
}

pub fn parse_rss_url(url: &str) -> Result<Url, Error> {
    let invalid = || Error::Event("enter an HTTP(S) feed URL without user info");
    if url.len() > 2048 {
        return Err(invalid());
    }
    let url = Url::parse(url).map_err(|_| invalid())?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(invalid());
    }
    Ok(url)
}

pub fn topic_valid(topic: &str) -> bool {
    !topic.is_empty()
        && topic.len() <= 249
        && !matches!(topic, "." | "..")
        && topic
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
}
