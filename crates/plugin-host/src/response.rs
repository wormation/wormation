//! An installed or linked bot may request one signed response on its own run and node.
//! The host binds the recipient and action IDs and owns the durable receipt.
use super::{extended::Access, host::HttpRequest};
use serde_json::{Value, json};
use std::collections::HashSet;
use wormation_credentials::Resolved;
use wormation_db::{Uuid, discord_waits};
use wormation_nodes::NodeContext;
use wormation_triggers::discord_approval::{response_id, valid_id};

const UNKNOWN: &str = "Discord prompt delivery unresolved; check the channel before retrying";

pub(super) fn selected(config: &Value) -> bool {
    config["resource"].as_str().unwrap_or("message") == "message" && config["operation"] == "wait"
}

pub(super) struct Prompt {
    application: String,
    channel: String,
    responder: String,
    modal: bool,
    seconds: i32,
}

impl Prompt {
    pub fn new(ctx: &NodeContext<'_>, items: &[Value]) -> Result<Self, String> {
        let [item] = items else {
            return Err("Discord wait requires exactly one input".into());
        };
        let scope = ctx.scope().item(item, items, 0);
        let id = |key: &str| {
            let raw = ctx.config[key].as_str().ok_or("missing response target")?;
            let value =
                wormation_expr::render(raw, &scope).map_err(|_| "invalid response target")?;
            value
                .as_str()
                .filter(|s| valid_id(s))
                .map(str::to_owned)
                .ok_or("invalid response ID")
        };
        let application = std::env::var("WORMATION_DISCORD_APPLICATION_ID")
            .ok()
            .filter(|s| valid_id(s))
            .ok_or("configure the Discord application on server and worker")?;
        let modal = match ctx.config.get("mode").map_or(Some("choice"), Value::as_str) {
            Some("choice") => false,
            Some("text") => true,
            _ => return Err("invalid response mode".into()),
        };
        let minutes = ctx
            .config
            .get("minutes")
            .map_or(Some(1440), Value::as_i64)
            .filter(|m| (1..=10080).contains(m))
            .ok_or("invalid response timeout")?;
        Ok(Self {
            application,
            channel: id("channelId")?,
            responder: id("responderId")?,
            modal,
            seconds: minutes as i32 * 60,
        })
    }

    pub async fn send(
        &self,
        access: &Access,
        node: &str,
        hosts: &HashSet<String>,
        credential: &Resolved,
        url: &str,
        body: &[u8],
    ) -> Result<Value, String> {
        if url
            != format!(
                "https://discord.com/api/v10/channels/{}/messages",
                self.channel
            )
            || body.len() > 65536
            || access.recipe.is_none()
            || !credential
                .secrets
                .get("value")
                .and_then(|v| v.strip_prefix("Bot "))
                .is_some_and(|s| !s.trim().is_empty())
        {
            return Err("invalid response prompt or bot credential".into());
        }
        let mut payload: Value =
            serde_json::from_slice(body).map_err(|_| "invalid response prompt")?;
        let buttons = buttons(&mut payload, self.modal)?;
        let run = access.authorize(Some("signed-response")).await?;
        let (wait, created) = discord_waits::reserve(
            &access.pool,
            access.tenant,
            run,
            node,
            discord_waits::Prompt {
                application: &self.application,
                channel: &self.channel,
                responder: &self.responder,
                modal: self.modal,
                seconds: self.seconds,
            },
        )
        .await
        .map_err(|_| "cannot reserve Discord response")?;
        if created {
            bind(buttons, access.tenant, wait.reference);
            payload["nonce"] = json!(&wait.reference.simple().to_string()[..24]);
            payload["enforce_nonce"] = json!(true);
            let (network, hosts) = access.refresh(hosts, Some("signed-response")).await?;
            let reply = network
                .fetch_limited(
                    &hosts,
                    HttpRequest {
                        method: "POST".into(),
                        url: url.into(),
                        headers: vec![
                            ("Content-Type".into(), "application/json".into()),
                            ("Accept".into(), "application/json".into()),
                        ],
                        body: Some(payload.to_string().into_bytes()),
                    },
                    Some(credential),
                    Some(2 * 1024 * 1024),
                )
                .await
                .map_err(|_| UNKNOWN)?;
            if !(200..300).contains(&reply.status) {
                return Err(format!("HTTP {}; {UNKNOWN}", reply.status));
            }
            let receipt: Value = serde_json::from_slice(&reply.body).map_err(|_| UNKNOWN)?;
            let message = receipt["id"]
                .as_str()
                .filter(|s| valid_id(s))
                .ok_or(UNKNOWN)?;
            discord_waits::sent(&access.pool, access.tenant, wait.reference, message)
                .await
                .map_err(|_| UNKNOWN)?;
        } else if wait.message.is_none() {
            return Err(UNKNOWN.into());
        } else if wait.answered_at.is_some() || wait.expired {
            return Ok(
                json!({"item":{"status":if wait.response.is_some(){"answered"}else{"timedOut"},
                "channelId":wait.channel,"messageId":wait.message,"responderId":wait.answered_at.map(|_|wait.responder),
                "response":wait.response,"respondedAt":wait.answered_at}}),
            );
        }
        Ok(json!({"until":wait.deadline}))
    }
}

fn buttons(payload: &mut Value, modal: bool) -> Result<&mut [Value], String> {
    let actions: &[&str] = if modal { &["open"] } else { &["yes", "no"] };
    let [row] = payload
        .get_mut("components")
        .and_then(Value::as_array_mut)
        .ok_or("missing response row")?
        .as_mut_slice()
    else {
        return Err("expected one response row".into());
    };
    let buttons = row
        .get_mut("components")
        .and_then(Value::as_array_mut)
        .ok_or("missing response buttons")?;
    if buttons.len() != actions.len()
        || buttons
            .iter()
            .zip(actions)
            .any(|(b, a)| b["custom_id"] != json!({"$response":a}))
    {
        return Err("invalid response actions".into());
    }
    Ok(buttons)
}

fn bind(buttons: &mut [Value], tenant: Uuid, reference: Uuid) {
    for b in buttons {
        let action = b["custom_id"]["$response"].as_str().unwrap();
        b["custom_id"] = json!(response_id(tenant, reference, action));
    }
}

#[test]
fn bind_only_the_saved_response_mode_and_current_reference() {
    let tenant = Uuid::new_v4();
    let reference = Uuid::new_v4();
    for (modal, actions) in [(false, vec!["yes", "no"]), (true, vec!["open"])] {
        let rows: Vec<_> = actions
            .iter()
            .map(|action| json!({"custom_id":{"$response":action}}))
            .collect();
        let mut payload = json!({"components":[{"components":rows}]});
        assert!(buttons(&mut payload, !modal).is_err());
        let controls = buttons(&mut payload, modal).unwrap();
        bind(controls, tenant, reference);
        for (control, action) in controls.iter().zip(actions) {
            assert_eq!(control["custom_id"], response_id(tenant, reference, action));
        }
        assert!(buttons(&mut payload, modal).is_err());
    }
}
