use crate::{TIMEOUT, credential, fixed_http::Client};
use async_trait::async_trait;
use reqwest::{StatusCode, header::RETRY_AFTER};
use serde_json::{Value, json};
use std::sync::Arc;
use wormation_credentials::presets::discord_webhook;
use wormation_expr::{is_template, render};
use wormation_nodes::{
    CredentialField, HttpOptions, MAIN, Node, NodeContext, NodeDescriptor, NodeError, NodeResult,
    Registry,
};
use wormation_triggers::discord_approval::valid_id;

#[cfg(test)]
mod tests;

const UNCERTAIN: &str = "delivery uncertain";
const INVALID: &str = "Message must be nonblank text of at most 2,000 UTF-16 units";

struct Webhook {
    client: Client,
    #[cfg(test)]
    fixture: Option<reqwest::Url>,
}

pub(super) fn register(registry: &mut Registry, network: &HttpOptions) {
    registry.register(Arc::new(Webhook {
        client: Client::new(network),
        #[cfg(test)]
        fixture: None,
    }));
}

fn valid_message(text: &str) -> bool {
    !text.trim().is_empty() && text.encode_utf16().count() <= 2000
}

impl Webhook {
    async fn send(&self, id: &str, token: &str, content: &str) -> Result<Value, String> {
        let request = self
            .client
            .http
            .post(format!(
                "https://discord.com/api/v10/webhooks/{id}/{token}?wait=true"
            ))
            .timeout(TIMEOUT)
            .json(&json!({"content":content,"allowed_mentions":{"parse":[]}}))
            .build()
            .map_err(|_| "invalid webhook request")?;
        #[cfg(test)]
        let request = {
            let mut request = request;
            if let Some(origin) = &self.fixture {
                assert_eq!(
                    request.url().origin().ascii_serialization(),
                    "https://discord.com"
                );
                let url = request.url_mut();
                url.set_scheme(origin.scheme()).unwrap();
                url.set_host(origin.host_str()).unwrap();
                url.set_port(origin.port()).unwrap();
                *request.timeout_mut() = Some(std::time::Duration::from_secs(1));
            }
            request
        };
        let reply = self
            .client
            .send_json(request, None, 2 * 1024 * 1024)
            .await
            .map_err(|reason| {
                if reason.contains("network policy") {
                    reason
                } else {
                    format!("{UNCERTAIN}: {reason}")
                }
            })?;
        match reply.status {
            StatusCode::OK => {
                let snowflake = |name: &str| {
                    reply.body[name]
                        .as_str()
                        .filter(|s| valid_id(s) && *s != token)
                        .ok_or(UNCERTAIN)
                };
                Ok(json!({"messageId":snowflake("id")?,"channelId":snowflake("channel_id")?}))
            }
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::NOT_FOUND => {
                Err("invalid or revoked Discord webhook".into())
            }
            StatusCode::TOO_MANY_REQUESTS => {
                let delay = reply
                    .headers
                    .get(RETRY_AFTER)
                    .and_then(|v| v.to_str().ok())
                    .filter(|v| *v != token && v.bytes().all(|b| b.is_ascii_digit()))
                    .and_then(|v| v.parse::<u64>().ok());
                Err(delay.map_or_else(
                    || "Discord rate limit".into(),
                    |n| format!("Discord rate limit; retry after {n} seconds"),
                ))
            }
            status
                if status.is_server_error()
                    || status.is_success()
                    || status == StatusCode::REQUEST_TIMEOUT =>
            {
                Err(UNCERTAIN.into())
            }
            status => Err(format!(
                "Discord rejected the request (HTTP {})",
                status.as_u16()
            )),
        }
    }
}

#[async_trait]
impl Node for Webhook {
    fn descriptor(&self) -> NodeDescriptor {
        NodeDescriptor {
            kind: "integration.discordWebhook".into(),
            display_name: "Discord Webhook".into(),
            description: "Send text to a Discord channel without a bot.".into(),
            category: "Integrations".into(),
            icon: "brand:discord".into(),
            inputs: vec![MAIN.into()],
            outputs: vec![MAIN.into()],
            dynamic_outputs: false,
            trigger: false,
            config_schema: json!({"fields":[
                {"name":"credential","label":"Credential","type":"credential","required":true},
                {"name":"message","label":"Message","type":"text","required":true,"expression":true}
            ]}),
            credentials: &[CredentialField {
                field: "credential",
                types: &["webhookUrl"],
                required: true,
            }],
        }
    }

    fn allows_automatic_retry(&self) -> bool {
        false
    }

    fn check_config(&self, cfg: &Value) -> Result<(), String> {
        if cfg["message"]
            .as_str()
            .is_some_and(|s| is_template(s) || valid_message(s))
        {
            Ok(())
        } else {
            Err(INVALID.into())
        }
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let items = ctx.take_main();
        if items.is_empty() {
            return Ok(NodeResult::main(vec![]));
        }
        let failure = |index: usize, reason: &str| {
            NodeError::Execution(format!(
                "Discord Webhook item {index}: {reason}; check the channel before retrying to avoid duplicate messages"
            ))
        };
        let auth = credential(&ctx, "webhookUrl")
            .await
            .map_err(|e| failure(0, &e.to_string()))?;
        let (id, token) = auth
            .secrets
            .get("url")
            .and_then(discord_webhook)
            .ok_or_else(|| failure(0, "invalid Discord webhook URL"))?;
        let template = ctx.config["message"]
            .as_str()
            .ok_or_else(|| failure(0, INVALID))?;
        let scope = ctx.scope();
        let mut output = Vec::with_capacity(items.len());
        let mut sources = ctx.output_sources();
        for (index, item) in items.iter().enumerate() {
            let text = match render(template, &scope.item(item, &items, index)) {
                Ok(Value::String(s)) if valid_message(&s) => s,
                _ => return Err(failure(index, INVALID)),
            };
            output.push(
                self.send(id, token, &text)
                    .await
                    .map_err(|e| failure(index, &e))?,
            );
            sources.record(MAIN, (0, index), None);
        }
        ctx.record_sources(sources);
        Ok(NodeResult::main(output))
    }
}
