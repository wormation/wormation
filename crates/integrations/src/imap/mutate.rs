use lettre::Message;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use wormation_credentials::Resolved;
use wormation_db::{PgPool, Uuid};
use wormation_expr::Scope;

use super::{
    connect,
    fetch::{Locator, mailbox_name, render},
};
use crate::mail::Content;

const MAX_DRAFT_BYTES: usize = 1024 * 1024;
const MAX_HEADER_BYTES: usize = 4096;

pub(super) async fn move_message(
    credential: &Resolved,
    locator: &Locator,
    destination: &str,
) -> Result<Value, String> {
    mailbox_name(destination)?;
    if locator.mailbox == destination
        || (locator.mailbox.eq_ignore_ascii_case("INBOX")
            && destination.eq_ignore_ascii_case("INBOX"))
    {
        return Err("select a different destination mailbox".into());
    }
    let mut session = connect(credential).await?;
    let source = session
        .select(&locator.mailbox)
        .await
        .map_err(|_| "could not select the source mailbox")?;
    locator.check_validity(source.uid_validity)?;
    let search = session
        .uid_search(format!("UID {}", locator.uid))
        .await
        .map_err(|_| "could not look up the message UID")?;
    let status = if search.contains(&locator.uid) {
        session
            .uid_mv(locator.uid.to_string(), destination)
            .await
            .map_err(|_| "IMAP MOVE was not confirmed; check both mailboxes before retrying")?;
        "moved"
    } else {
        "source_missing"
    };
    Ok(json!({
        "status":status, "mailbox":locator.mailbox, "destination":destination,
        "uid":locator.uid, "uidValidity":locator.validity,
    }))
}

fn draft(config: &Value, scope: &Scope<'_>, message_id: &str) -> Result<Message, String> {
    let header = |key| -> Result<String, String> {
        let value = render(config, key, "", scope)?;
        if value.len() > MAX_HEADER_BYTES || value.chars().any(char::is_control) {
            return Err(format!("invalid draft {key} header"));
        }
        Ok(value)
    };
    let from = header("from")?
        .parse()
        .map_err(|_| "invalid draft From address")?;
    let mut builder = Message::builder()
        .from(from)
        .subject(header("subject")?)
        .message_id(Some(message_id.to_owned()));
    let recipients = header("to")?;
    for recipient in recipients.split(',') {
        builder = builder.to(recipient
            .trim()
            .parse()
            .map_err(|_| "invalid draft To address")?);
    }
    let text = render(config, "text", "", scope)?;
    let html = render(config, "html", "", scope)?;
    if text.len() + html.len() > MAX_DRAFT_BYTES || (text.is_empty() && html.is_empty()) {
        return Err("provide a draft body of at most 1 MiB".into());
    }
    let present = |body: String| (!body.is_empty()).then_some(body);
    Content::new(present(text), present(html), Vec::new())
        .ok_or("provide a draft body of at most 1 MiB")?
        .build(builder)
        .map_err(|_| "could not assemble the draft email".into())
}

pub(super) async fn append_draft(
    pool: &PgPool,
    tenant: Uuid,
    credential: &Resolved,
    config: &Value,
    scope: &Scope<'_>,
) -> Result<Value, String> {
    let mailbox = render(config, "draftsMailbox", "Drafts", scope)?;
    mailbox_name(&mailbox)?;
    let key = render(config, "idempotencyKey", "", scope)?;
    if key.trim().is_empty() || key.len() > 1024 || key.chars().any(char::is_control) {
        return Err("provide a stable draft idempotency key of 1–1,024 bytes".into());
    }
    let mut digest = Sha256::new();
    digest.update(tenant.as_bytes());
    for field in [
        super::super::field(credential, "host")?,
        &super::super::port(credential, "imap")?.to_string(),
        super::super::field(credential, "username")?,
        &mailbox,
        &key,
    ] {
        digest.update((field.len() as u32).to_be_bytes());
        digest.update(field.as_bytes());
    }
    let digest = digest.finalize();
    let message_id = format!("<rustmation-{}@draft.invalid>", hex::encode(&digest[..]));
    let message = draft(config, scope, &message_id)?.formatted();
    if message.len() > MAX_DRAFT_BYTES {
        return Err("the encoded draft email exceeds 1 MiB".into());
    }
    let lock = i64::from_be_bytes(digest[..8].try_into().expect("SHA-256 has 32 bytes"));
    let mut tx = pool
        .begin()
        .await
        .map_err(|_| "could not reserve the draft idempotency key")?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(lock)
        .execute(&mut *tx)
        .await
        .map_err(|_| "could not lock the draft idempotency key")?;
    let mut session = connect(credential).await?;
    let selected = session
        .examine(&mailbox)
        .await
        .map_err(|_| "could not inspect the drafts mailbox")?;
    let validity = selected
        .uid_validity
        .ok_or("drafts mailbox has no UID validity")?;
    let matching = session
        .uid_search(format!("HEADER Message-ID \"{message_id}\""))
        .await
        .map_err(|_| "could not check for an existing draft")?;
    let status = if matching.is_empty() {
        session.append(&mailbox, Some("(\\Draft)"), None, message).await
            .map_err(|_| format!("IMAP APPEND was not confirmed; retry with the same idempotency key and check {message_id}"))?;
        "appended"
    } else {
        "already_present"
    };
    tx.commit()
        .await
        .map_err(|_| "could not confirm the draft idempotency lock; retry with the same key")?;
    Ok(json!({"status":status, "mailbox":mailbox, "uidValidity":validity, "messageId":message_id}))
}
