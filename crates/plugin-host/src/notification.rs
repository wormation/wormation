//! Bind two action placeholders to the host's existing signed interaction
//! callback. The component cannot reserve a button for another run or choose
//! a different target from the saved node configuration.
use super::{extended::Access, host::HttpRequest};
use serde_json::Value;
use std::collections::HashSet;
use wormation_credentials::Resolved;
use wormation_db::{Uuid, approvals};
use wormation_triggers::discord_approval::{button_id, valid_id};

pub(super) struct Target {
    node: String,
    channel: String,
}

impl Target {
    pub fn new(config: &Value) -> Result<Self, String> {
        let node = config["approvalNodeId"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 256)
            .ok_or("select an Approval node")?;
        let channel = config["channelId"]
            .as_str()
            .filter(|s| valid_id(s))
            .ok_or("invalid notification channel")?;
        Ok(Self {
            node: node.into(),
            channel: channel.into(),
        })
    }

    pub async fn send(
        self,
        access: &Access,
        hosts: &HashSet<String>,
        credential: &Resolved,
        message: String,
    ) -> Result<String, String> {
        let path = credential
            .public
            .get("approvalPath")
            .ok_or("notification credential required")?;
        let origin = credential
            .public
            .get("origin")
            .ok_or("notification origin required")?;
        if message.len() > 64 * 1024 || access.recipe.is_none() || access.credential.is_none() {
            return Err("invalid approval notification".into());
        }
        let mut payload: Value =
            serde_json::from_str(&message).map_err(|_| "invalid notification JSON")?;
        let run = access.authorize(Some("approval")).await?;
        let button = approvals::discord_button(&access.pool, access.tenant, run, &self.node)
            .await
            .map_err(|_| "could not reserve approval actions")?
            .ok_or("select an Approval node in this run")?;
        bind(&mut payload, access.tenant, button)?;
        let (network, hosts) = access.refresh(hosts).await?;
        access.authorize(Some("approval")).await?;
        let response = network
            .fetch_limited(
                &hosts,
                HttpRequest {
                    method: "POST".into(),
                    url: format!("{origin}{}", path.replace("{channelId}", &self.channel)),
                    headers: vec![("Content-Type".into(), "application/json".into())],
                    body: Some(payload.to_string().into_bytes()),
                },
                Some(credential),
                Some(0),
            )
            .await?;
        if !(200..300).contains(&response.status) {
            return Err(format!(
                "approval notification returned HTTP {}",
                response.status
            ));
        }
        Ok(serde_json::json!({"status":response.status}).to_string())
    }
}

fn bind(payload: &mut Value, tenant: Uuid, button: Uuid) -> Result<(), String> {
    if !payload.is_object() {
        return Err("expected notification object".into());
    }
    let mut found = [false; 2];
    let mut stack = vec![payload];
    while let Some(value) = stack.pop() {
        match value {
            Value::Object(map) if map.contains_key("$approval") => {
                let approve = match map["$approval"].as_str() {
                    Some("approve") => true,
                    Some("reject") => false,
                    _ => return Err("unknown approval action".into()),
                };
                if map.len() != 1 || std::mem::replace(&mut found[usize::from(approve)], true) {
                    return Err("invalid or duplicate approval action".into());
                }
                *value = Value::String(button_id(tenant, button, approve));
            }
            Value::Object(map) => stack.extend(map.values_mut()),
            Value::Array(values) => stack.extend(values),
            _ => {}
        }
    }
    if found != [true, true] {
        return Err("provide both approval actions".into());
    }
    Ok(())
}

#[test]
fn callback_actions_are_bound_once_to_the_same_reference() {
    use serde_json::json;
    use wormation_triggers::discord_approval::parse_button_id;
    let tenant = Uuid::new_v4();
    let button = Uuid::new_v4();
    let mut payload = json!({"actions":[{"$approval":"approve"},{"$approval":"reject"}]});
    bind(&mut payload, tenant, button).unwrap();
    for (index, approve) in [true, false].into_iter().enumerate() {
        assert_eq!(
            parse_button_id(payload["actions"][index].as_str().unwrap()),
            Some((tenant, button, approve))
        );
    }
    for mut bad in [
        payload,
        json!({"actions":[{"$approval":"approve"},{"$approval":"approve"}]}),
        json!({"$approval":"other"}),
    ] {
        assert!(bind(&mut bad, tenant, button).is_err());
    }
    assert!(Target::new(&json!({"approvalNodeId":"review","channelId":"123/other"})).is_err());
}
