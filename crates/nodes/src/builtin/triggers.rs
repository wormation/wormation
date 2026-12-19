use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use wormation_expr::{render, render_string};
use wormation_triggers::{
    CRON, ERROR, WEBHOOK, WEBHOOK_CREDENTIAL_TYPES, WebhookResponse, github, strava,
};

use super::descriptor;
use crate::util::{KeyValue, config, schema};
use crate::{
    CredentialField, MAIN, Node, NodeContext, NodeDescriptor, NodeError, NodeResult, PortItems,
};

pub struct Webhook(pub u32);
pub struct GitHubIssues;
pub struct StravaActivity;
pub struct Cron;
pub struct ErrorTrigger;
pub struct Respond;

#[async_trait]
impl Node for StravaActivity {
    fn descriptor(&self) -> NodeDescriptor {
        NodeDescriptor {
            inputs: vec![],
            trigger: true,
            ..descriptor(
                strava::KIND,
                "Strava Activity Trigger",
                "Triggers",
                "Start a flow on a Strava activity notification for a connected athlete.",
                "bike",
                schema::form(vec![
                    schema::field("applicationId", "Strava application ID", "string"),
                    schema::field("athleteId", "Connected athlete ID", "string"),
                    schema::with(
                        schema::field("aspects", "Activity changes (comma-separated)", "string"),
                        "default",
                        json!("create,update,delete"),
                    ),
                ]),
            )
        }
    }

    fn check_config(&self, config: &Value) -> Result<(), String> {
        strava::Activity::parse(config)
            .map(drop)
            .map_err(|error| error.to_string())
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        Ok(NodeResult::main(ctx.take_main()))
    }
}

#[async_trait]
impl Node for GitHubIssues {
    fn descriptor(&self) -> NodeDescriptor {
        NodeDescriptor {
            inputs: vec![],
            trigger: true,
            ..descriptor(
                github::KIND,
                "GitHub Issues Trigger",
                "Triggers",
                "Start a flow on a signed issue delivery from an allowed GitHub repository.",
                "git-pull-request-arrow",
                schema::form(vec![
                    schema::field("path", "Path", "string"),
                    schema::field(
                        "repositories",
                        "Repositories (comma-separated owner/repo)",
                        "string",
                    ),
                    schema::with(
                        schema::field("actions", "Issue actions (comma-separated)", "string"),
                        "default",
                        json!("opened,reopened,closed"),
                    ),
                ]),
            )
        }
    }

    fn check_config(&self, config: &Value) -> Result<(), String> {
        github::Issues::parse(config)
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        Ok(NodeResult::main(ctx.take_main()))
    }
}

#[async_trait]
impl Node for ErrorTrigger {
    fn descriptor(&self) -> NodeDescriptor {
        NodeDescriptor {
            inputs: vec![],
            trigger: true,
            ..descriptor(
                ERROR,
                "Error Trigger",
                "Triggers",
                "Start when another flow fails.",
                "triangle-alert",
                schema::form(vec![]),
            )
        }
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        Ok(NodeResult::main(ctx.take_main()))
    }
}

const WEBHOOK_AUTH: CredentialField = CredentialField {
    field: "credential",
    types: WEBHOOK_CREDENTIAL_TYPES,
    required: false,
};

#[async_trait]
impl Node for Webhook {
    fn descriptor(&self) -> NodeDescriptor {
        let mut node = NodeDescriptor {
            inputs: vec![],
            trigger: true,
            credentials: &[WEBHOOK_AUTH],
            ..descriptor(
                WEBHOOK,
                "Webhook",
                "Triggers",
                "Start a flow when an HTTP request arrives.",
                "webhook",
                schema::form(vec![
                    schema::field("path", "Path", "string"),
                    schema::with(
                        schema::field("methods", "Methods (comma-separated)", "string"),
                        "default",
                        json!("POST"),
                    ),
                    schema::select(
                        "auth",
                        "Authentication",
                        &[("none", "None"), ("credential", "Credential")],
                        "none",
                    ),
                    schema::show_if(
                        schema::field("credential", "Credential", "credential"),
                        "auth",
                        &["credential"],
                    ),
                    schema::select(
                        "responseMode",
                        "Respond",
                        &[
                            ("immediately", "Immediately"),
                            ("whenFinished", "When finished"),
                            ("respond", "Using Respond to Webhook"),
                        ],
                        "immediately",
                    ),
                    schema::show_if(
                        schema::with(
                            schema::field("timeoutSeconds", "Timeout (seconds)", "number"),
                            "default",
                            json!(30),
                        ),
                        "responseMode",
                        &["whenFinished", "respond"],
                    ),
                    schema::field(
                        "requestsPerMinute",
                        "Requests per minute (0 = unlimited)",
                        "number",
                    ),
                ]),
            )
        };
        if self.0 == 2 {
            node.config_schema["fields"].as_array_mut().expect("form fields").insert(2, json!({
                "name":"useRawData","label":"Use raw data","type":"boolean","widget":"checkbox","default":false,
                "description":"Pass the request body directly to the next node. Each element of a JSON array becomes a separate item. Request details remain available in $run.input."
            }));
        }
        node
    }

    fn check_config(&self, config: &Value) -> Result<(), String> {
        if self.0 == 2 && config.get("useRawData").is_some_and(|v| !v.is_boolean()) {
            return Err("Use raw data must be a boolean".into());
        }
        Ok(())
    }

    fn credential_fields(&self, config: &Value) -> &'static [CredentialField] {
        if config.get("auth").and_then(Value::as_str) == Some("credential") {
            &[CredentialField {
                required: true,
                ..WEBHOOK_AUTH
            }]
        } else {
            &[]
        }
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        Ok(NodeResult::main(ctx.take_main()))
    }
}

#[async_trait]
impl Node for Cron {
    fn descriptor(&self) -> NodeDescriptor {
        NodeDescriptor {
            inputs: vec![],
            trigger: true,
            ..descriptor(
                CRON,
                "Schedule",
                "Triggers",
                "Start a flow on a cron schedule in a time zone.",
                "alarm-clock",
                schema::form(vec![
                    schema::with(
                        schema::field("expression", "Cron expression", "string"),
                        "default",
                        json!("*/15 * * * *"),
                    ),
                    schema::with(
                        schema::field("timezone", "Time zone", "string"),
                        "widget",
                        json!("timezone"),
                    ),
                    schema::select(
                        "missed",
                        "Missed runs",
                        &[("catchUpOnce", "Catch up once"), ("skip", "Skip")],
                        "catchUpOnce",
                    ),
                ]),
            )
        }
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        Ok(NodeResult::main(ctx.take_main()))
    }
}

#[derive(Deserialize)]
struct ResponseConfig {
    #[serde(default = "success")]
    status: u16,
    #[serde(default)]
    headers: Vec<KeyValue>,
    #[serde(default)]
    body: String,
}

fn success() -> u16 {
    200
}

impl Default for ResponseConfig {
    fn default() -> Self {
        Self {
            status: success(),
            headers: Vec::new(),
            body: String::new(),
        }
    }
}

#[async_trait]
impl Node for Respond {
    fn descriptor(&self) -> NodeDescriptor {
        descriptor(
            "core.respond",
            "Respond to Webhook",
            "Network",
            "Send one response to the waiting webhook caller.",
            "reply",
            schema::form(vec![
                schema::with(
                    schema::field("status", "Status code", "number"),
                    "default",
                    json!(200),
                ),
                schema::field("headers", "Headers", "keyValue"),
                schema::with(
                    schema::field("body", "Response body", "text"),
                    "expression",
                    json!(true),
                ),
            ]),
        )
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let cfg: ResponseConfig = config(ctx.config)?;
        if !(200..=599).contains(&cfg.status) {
            return Err(NodeError::Config(
                "response status must be between 200 and 599".into(),
            ));
        }
        let items = ctx.pass_through_main();
        let first = items.first().cloned().unwrap_or(Value::Null);
        let scope = ctx.scope();
        let item = scope.item(&first, &items, 0);
        let body = if cfg.body.is_empty() {
            first.clone()
        } else {
            render(&cfg.body, &item)?
        };
        let headers = cfg
            .headers
            .iter()
            .map(|header| {
                Ok((
                    render_string(&header.name, &item)?,
                    render_string(&header.value, &item)?,
                ))
            })
            .collect::<Result<Vec<_>, NodeError>>()?;
        let response = WebhookResponse {
            status: cfg.status,
            headers,
            body,
        };
        if serde_json::to_vec(&response)
            .map_err(|_| NodeError::Execution("could not encode webhook response".into()))?
            .len()
            > 1024 * 1024
        {
            return Err(NodeError::Execution(
                "webhook response exceeds 1 MiB".into(),
            ));
        }
        Ok(NodeResult::Respond {
            response,
            output: PortItems::from([(MAIN.into(), items)]),
        })
    }
}
