use std::time::Duration;

use anyhow::{Context, ensure};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use chrono::Utc;
use ed25519_dalek::{Signature, VerifyingKey};
use serde::Deserialize;
use serde_json::{Value, json};
use wormation_db::{PgPool, approvals, users};
use wormation_triggers::discord_approval::{parse_button_id, valid_id};

#[cfg(test)]
mod tests;

const PATH: &str = "/discord/interactions";
const MAX_SKEW_SECONDS: u64 = 300;

#[derive(Clone)]
struct Application {
    id: String,
    key: VerifyingKey,
    pool: PgPool,
}

pub(super) fn router(
    pool: PgPool,
    id: Option<&str>,
    public_key: Option<&str>,
) -> anyhow::Result<Router> {
    let (id, public_key) = match (id, public_key) {
        (None, None) => return Ok(Router::new()),
        (Some(id), Some(key)) => (id, key),
        _ => anyhow::bail!(
            "configure both the Discord application ID and its interaction public key"
        ),
    };
    ensure!(valid_id(id), "invalid Discord application ID");
    let mut bytes = [0; 32];
    hex::decode_to_slice(public_key, &mut bytes)
        .context("invalid Discord interaction public key")?;
    let key = VerifyingKey::from_bytes(&bytes).context("invalid Discord interaction public key")?;
    ensure!(!key.is_weak(), "invalid Discord interaction public key");
    Ok(Router::new().route(
        PATH,
        post(interaction)
            .layer(DefaultBodyLimit::max(64 * 1024))
            .with_state(Application {
                id: id.into(),
                key,
                pool,
            }),
    ))
}

#[derive(Debug, clap::Subcommand)]
pub(super) enum AccountCommand {
    /// Link a Discord account whose ownership has been verified.
    Link {
        #[arg(long)]
        email: String,
        #[arg(long)]
        discord_user_id: String,
    },
    /// Revoke a Discord account link.
    Unlink {
        #[arg(long)]
        discord_user_id: String,
    },
}

pub(super) async fn account_command(
    pool: &PgPool,
    application: Option<&str>,
    tenant: &str,
    action: AccountCommand,
) -> anyhow::Result<()> {
    let application = application
        .filter(|id| valid_id(id))
        .context("set WORMATION_DISCORD_APPLICATION_ID to the configured Discord application ID")?;
    let tenant = users::tenant_by_slug(pool, tenant)
        .await?
        .context("tenant does not exist")?;
    match action {
        AccountCommand::Link {
            email,
            discord_user_id,
        } => {
            ensure!(valid_id(&discord_user_id), "invalid Discord user ID");
            ensure!(
                approvals::discord_link(pool, tenant, application, &email, &discord_user_id)
                    .await?,
                "select a tenant member with Operator access or higher"
            );
            println!("Discord approval account linked");
        }
        AccountCommand::Unlink { discord_user_id } => {
            ensure!(valid_id(&discord_user_id), "invalid Discord user ID");
            let removed =
                approvals::discord_unlink(pool, tenant, application, &discord_user_id).await?;
            println!(
                "{}",
                if removed {
                    "Discord approval account link revoked"
                } else {
                    "No Discord approval account link found"
                }
            );
        }
    }
    Ok(())
}

fn header<'a>(headers: &'a HeaderMap, name: &'static str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

fn verify(key: &VerifyingKey, headers: &HeaderMap, body: &[u8]) -> Option<()> {
    let timestamp = header(headers, "x-signature-timestamp")?;
    let seconds: i64 = timestamp.parse().ok()?;
    if seconds.abs_diff(Utc::now().timestamp()) > MAX_SKEW_SECONDS {
        return None;
    }
    let mut signature = [0; 64];
    hex::decode_to_slice(header(headers, "x-signature-ed25519")?, &mut signature).ok()?;
    let mut message = Vec::with_capacity(timestamp.len() + body.len());
    message.extend_from_slice(timestamp.as_bytes());
    message.extend_from_slice(body);
    key.verify_strict(&message, &Signature::from_bytes(&signature))
        .ok()
}

#[derive(Deserialize)]
struct Interaction {
    channel_id: Option<String>,
    message: Option<Value>,
    #[serde(rename = "type")]
    kind: u8,
    application_id: String,
    data: Option<Button>,
    member: Option<Member>,
    user: Option<User>,
}

#[derive(Deserialize)]
struct Button {
    #[serde(default)]
    component_type: u8,
    components: Option<Value>,
    custom_id: String,
}

#[derive(Deserialize)]
struct Member {
    user: User,
}

#[derive(Deserialize)]
struct User {
    id: String,
}

async fn interaction(
    State(app): State<Application>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, StatusCode> {
    verify(&app.key, &headers, &body).ok_or(StatusCode::UNAUTHORIZED)?;
    let event: Interaction = serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)?;
    if event.application_id != app.id {
        return Err(StatusCode::UNAUTHORIZED);
    }
    if event.kind == 1 {
        return Ok(Json(json!({"type":1})));
    }
    let Some(button) = event.data else {
        return Err(StatusCode::BAD_REQUEST);
    };
    let user = event
        .member
        .map(|member| member.user)
        .or(event.user)
        .filter(|user| valid_id(&user.id))
        .ok_or(StatusCode::BAD_REQUEST)?;
    if let Some((tenant, reference, action)) =
        wormation_triggers::discord_approval::parse_response_id(&button.custom_id)
    {
        use wormation_db::discord_waits::{Interaction, interact};
        let channel = event.channel_id.as_deref().ok_or(StatusCode::BAD_REQUEST)?;
        let message = event
            .message
            .as_ref()
            .and_then(|v| v["id"].as_str())
            .ok_or(StatusCode::BAD_REQUEST)?;
        let answer = match (event.kind, button.component_type, action) {
            (3, 2, "yes" | "no") => Some(json!(action == "yes")),
            (3, 2, "open") => None,
            (5, 0, "submit") => {
                let fields = button.components.as_ref().ok_or(StatusCode::BAD_REQUEST)?;
                let field = &fields[0]["components"][0];
                if field["custom_id"] != "answer" || field["type"] != 4 {
                    return Err(StatusCode::BAD_REQUEST);
                }
                let text = field["value"]
                    .as_str()
                    .filter(|v| !v.trim().is_empty() && v.encode_utf16().count() <= 2000)
                    .ok_or(StatusCode::BAD_REQUEST)?;
                Some(json!(text))
            }
            _ => return Err(StatusCode::BAD_REQUEST),
        };
        let accepted = matches!(
            tokio::time::timeout(
                Duration::from_secs(2),
                interact(
                    &app.pool,
                    tenant,
                    reference,
                    Interaction {
                        application: &app.id,
                        channel,
                        message,
                        user: &user.id,
                        answer
                    }
                )
            )
            .await,
            Ok(Ok(true))
        );
        if accepted && action == "open" {
            let id = wormation_triggers::discord_approval::response_id(tenant, reference, "submit");
            return Ok(Json(
                json!({"type":9,"data":{"custom_id":id,"title":"Respond","components":[{"type":1,"components":[{"type":4,"custom_id":"answer","label":"Response","style":2,"required":true,"min_length":1,"max_length":2000}]}]}}),
            ));
        }
        let content = if accepted {
            "Response recorded."
        } else {
            "Response unavailable or already closed."
        };
        return Ok(Json(
            json!({"type":4,"data":{"content":content,"flags":64}}),
        ));
    }
    if button.component_type != 2 || event.kind != 3 {
        return Err(StatusCode::BAD_REQUEST);
    }
    let (tenant, button, approve) =
        parse_button_id(&button.custom_id).ok_or(StatusCode::BAD_REQUEST)?;
    let decision = if approve {
        approvals::Decision::Approve
    } else {
        approvals::Decision::Reject
    };
    let result = tokio::time::timeout(
        Duration::from_secs(2),
        approvals::decide_from_discord(&app.pool, tenant, &app.id, &user.id, button, decision),
    )
    .await;
    let message = match result {
        Ok(Ok(approvals::DecisionResult::Recorded)) if approve => "Approval recorded.",
        Ok(Ok(approvals::DecisionResult::Recorded)) => "Rejection recorded.",
        Ok(Ok(approvals::DecisionResult::Closed)) => "This approval request is closed.",
        Ok(Ok(
            approvals::DecisionResult::RequiresInbox | approvals::DecisionResult::Invalid(_),
        )) => "Open Approvals in Wormation to review this request and submit your decision.",
        Ok(Ok(approvals::DecisionResult::Unavailable)) => {
            "This approval request is unavailable to your Discord account."
        }
        Ok(Err(error)) => {
            tracing::warn!(%error, "Discord approval decision failed");
            "Could not confirm your decision. Check Approvals in Wormation."
        }
        Err(_) => "Could not confirm your decision. Check Approvals in Wormation.",
    };
    Ok(Json(
        json!({"type":4,"data":{"content":message,"flags":64}}),
    ))
}
