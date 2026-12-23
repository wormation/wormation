use std::sync::Arc;

use async_imap::Session;
use async_trait::async_trait;
use bytes::Bytes;
use futures_util::{TryStreamExt, stream};
use mail_parser::{Address, Message, MessageParser, MimeHeaders, PartType};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};
use wormation_credentials::Resolved;
use wormation_db::{PgPool, Uuid, binary};
use wormation_expr::{Scope, render_string};
use wormation_nodes::{
    CredentialField, MAIN, Node, NodeContext, NodeDescriptor, NodeError, NodeResult, PortItems,
    Registry,
};

use super::{connect, mutate};

pub(super) const MAX_MESSAGE_BYTES: usize = 8 * 1024 * 1024;
const MAX_FETCHED_BYTES: usize = 64 * 1024 * 1024;
const MAX_BODY_BYTES: usize = 1024 * 1024;
const MAX_ATTACHMENT_BYTES: usize = 4 * 1024 * 1024;
const MAX_ATTACHMENTS: usize = 32;
const MAX_OUTPUT_BYTES: usize = 16 * 1024 * 1024;

pub(super) const CREDENTIALS: &[CredentialField] = &[CredentialField {
    field: "credential",
    types: &["imap"],
    required: true,
}];

const MAILBOX: &str = "{{ $json.mailbox }}";
const UID: &str = "{{ $json.uid }}";
const UID_VALIDITY: &str = "{{ $json.uidValidity }}";

#[cfg(test)]
pub(super) mod tests;

struct ImapMail(PgPool);

pub fn register(registry: &mut Registry, pool: PgPool) {
    registry.register(Arc::new(ImapMail(pool)));
}

pub(super) fn field(name: &str, label: &str, default: &str) -> Value {
    json!({"name":name,"label":label,"type":"string","expression":true,"default":default})
}

pub(super) fn render(
    config: &Value,
    name: &str,
    default: &str,
    scope: &Scope<'_>,
) -> Result<String, String> {
    let template = config.get(name).and_then(Value::as_str).unwrap_or(default);
    render_string(template, scope).map_err(|error| error.to_string())
}

pub(super) fn mailbox_name(value: &str) -> Result<&str, String> {
    if value.trim().is_empty() || value.len() > 255 || value.chars().any(char::is_control) {
        return Err("select a valid IMAP mailbox name".into());
    }
    Ok(value)
}

pub(super) struct Locator {
    pub mailbox: String,
    pub uid: u32,
    pub validity: u32,
}

impl Locator {
    pub(super) fn fields() -> [Value; 3] {
        [
            field("mailbox", "Mailbox", MAILBOX),
            field("uid", "Message UID", UID),
            field("uidValidity", "UID validity", UID_VALIDITY),
        ]
    }

    pub(super) fn from_item(config: &Value, scope: &Scope<'_>) -> Result<Self, String> {
        let mailbox = render(config, "mailbox", MAILBOX, scope)?;
        mailbox_name(&mailbox)?;
        let number = |name, default| {
            render(config, name, default, scope)?
                .parse::<u32>()
                .ok()
                .filter(|value| *value != 0)
                .ok_or_else(|| format!("{name} must be a positive IMAP number"))
        };
        Ok(Self {
            mailbox,
            uid: number("uid", UID)?,
            validity: number("uidValidity", UID_VALIDITY)?,
        })
    }

    pub(super) fn check_validity(&self, reported: Option<u32>) -> Result<(), String> {
        if reported != Some(self.validity) {
            return Err("mailbox UID validity changed; fetch a new message reference".into());
        }
        Ok(())
    }
}

async fn raw_message<T>(
    session: &mut Session<T>,
    locator: &Locator,
    remaining: &mut usize,
) -> Result<Bytes, String>
where
    T: AsyncRead + AsyncWrite + Unpin + Send + std::fmt::Debug,
{
    let mailbox = session
        .examine(&locator.mailbox)
        .await
        .map_err(|_| "could not examine the IMAP mailbox")?;
    locator.check_validity(mailbox.uid_validity)?;
    let uid = locator.uid.to_string();
    let size = {
        let mut metadata = session
            .uid_fetch(&uid, "(UID RFC822.SIZE)")
            .await
            .map_err(|_| "could not request IMAP message metadata")?;
        let mut size = None;
        while let Some(message) = metadata
            .try_next()
            .await
            .map_err(|_| "could not read IMAP message metadata")?
        {
            if message.uid == Some(locator.uid) {
                size = message.size;
            }
        }
        size.ok_or("IMAP message not found or omitted its size")? as usize
    };
    if size > MAX_MESSAGE_BYTES {
        return Err("IMAP messages are limited to 8 MiB".into());
    }
    *remaining = remaining
        .checked_sub(size)
        .ok_or("IMAP fetch exceeded the 64 MiB message budget")?;
    let query = format!("(UID BODY.PEEK[]<0.{}>)", size + 1);
    let mut messages = session
        .uid_fetch(&uid, query)
        .await
        .map_err(|_| "could not request the IMAP message body")?;
    let mut body = None;
    while let Some(message) = messages
        .try_next()
        .await
        .map_err(|_| "could not read the complete IMAP message body")?
    {
        if message.uid == Some(locator.uid)
            && let Some(bytes) = message.body()
        {
            if bytes.len() != size || body.is_some() {
                return Err("IMAP server returned an incomplete or inconsistent message".into());
            }
            body = Some(Bytes::copy_from_slice(bytes));
        }
    }
    body.ok_or_else(|| "IMAP message body is unavailable".into())
}

fn addresses(value: Option<&Address<'_>>) -> Vec<Value> {
    value
        .into_iter()
        .flat_map(Address::iter)
        .map(|address| json!({"name": address.name, "address": address.address}))
        .collect()
}

fn metadata(message: &Message<'_>, locator: &Locator, raw_size: usize) -> Result<Value, String> {
    let text = message.text_bodies().find_map(|part| match &part.body {
        PartType::Text(text) => Some(text.as_ref()),
        _ => None,
    });
    let html = message.html_bodies().find_map(|part| match &part.body {
        PartType::Html(html) => Some(html.as_ref()),
        _ => None,
    });
    if text.map_or(0, str::len) + html.map_or(0, str::len) > MAX_BODY_BYTES {
        return Err("decoded IMAP text and HTML are limited to 1 MiB together".into());
    }
    let headers = json!({
        "messageId": message.message_id(), "subject": message.subject(),
        "from": addresses(message.from()), "to": addresses(message.to()),
        "cc": addresses(message.cc()), "replyTo": addresses(message.reply_to()),
        "date": message.date().map(|date| date.to_rfc3339()),
    });
    if headers.to_string().len() > 128 * 1024 {
        return Err("decoded IMAP headers are limited to 128 KiB".into());
    }
    Ok(json!({
        "mailbox": locator.mailbox, "uid": locator.uid, "uidValidity": locator.validity,
        "size": raw_size, "headers": headers, "text": text, "html": html,
    }))
}

async fn store_message(
    pool: &PgPool,
    tenant: Uuid,
    run: Uuid,
    locator: &Locator,
    bytes: Bytes,
    include_raw: bool,
) -> Result<Value, String> {
    let message = MessageParser::default()
        .parse(&bytes)
        .ok_or("invalid MIME message")?;
    let mut output = metadata(&message, locator, bytes.len())?;
    if message.attachment_count() > MAX_ATTACHMENTS
        || message
            .attachments()
            .any(|part| part.contents().len() > MAX_ATTACHMENT_BYTES)
    {
        return Err("IMAP messages may contain up to 32 attachments of at most 4 MiB each".into());
    }
    if !include_raw && message.attachment_count() == 0 {
        output["attachments"] = json!([]);
        return Ok(output);
    }

    let mut tx = pool
        .begin()
        .await
        .map_err(|_| "could not start binary storage transaction")?;
    let mut refs = Vec::new();
    for part in message.attachments() {
        let binary = binary::write_in(
            &mut tx,
            tenant,
            run,
            stream::iter([Ok(Bytes::copy_from_slice(part.contents()))]),
        )
        .await
        .map_err(|_| "could not store IMAP attachment")?;
        let content_type = part
            .content_type()
            .and_then(|kind| {
                kind.c_subtype
                    .as_ref()
                    .map(|subtype| format!("{}/{}", kind.c_type, subtype))
            })
            .unwrap_or_else(|| "application/octet-stream".into());
        refs.push(json!({
            "filename":part.attachment_name(), "contentType":content_type,
            "contentId":part.content_id(), "binary":binary,
        }));
    }
    output["attachments"] = json!(refs);
    drop(message);
    if include_raw {
        let reference = binary::write_in(&mut tx, tenant, run, stream::iter([Ok(bytes)]))
            .await
            .map_err(|_| "could not store original IMAP message")?;
        output["binary"] = json!(reference);
    }
    if output.to_string().len() > MAX_OUTPUT_BYTES {
        return Err("decoded IMAP output exceeds 16 MiB".into());
    }
    tx.commit()
        .await
        .map_err(|_| "could not commit IMAP message files")?;
    Ok(output)
}

impl ImapMail {
    async fn fetch(
        &self,
        credential: &Resolved,
        tenant: Uuid,
        run: Uuid,
        locator: &Locator,
        include_raw: bool,
        remaining: &mut usize,
    ) -> Result<Value, String> {
        let mut session = connect(credential).await?;
        let raw = raw_message(&mut session, locator, remaining).await?;
        drop(session);
        store_message(&self.0, tenant, run, locator, raw, include_raw).await
    }
}

#[async_trait]
impl Node for ImapMail {
    fn descriptor(&self) -> NodeDescriptor {
        let show_if = |mut field: Value, operations: &[&str]| {
            field["showIf"] = json!({"operation": operations});
            field
        };
        let mut fields = vec![
            json!({"name":"credential","label":"IMAP credential","type":"credential","required":true}),
            json!({"name":"operation","label":"Operation","type":"select","default":"fetch","options":[
                {"value":"fetch","label":"Fetch message"},
                {"value":"move","label":"Move message"},
                {"value":"draft","label":"Save draft"}
            ]}),
        ];
        fields.extend(Locator::fields().map(|field| show_if(field, &["fetch", "move"])));
        fields.extend([
            show_if(json!({"name":"includeRaw","label":"Keep original EML file","type":"boolean","default":false}), &["fetch"]),
            show_if(field("destination", "Destination mailbox", "Junk"), &["move"]),
            show_if(field("draftsMailbox", "Drafts mailbox", "Drafts"), &["draft"]),
            show_if(field("idempotencyKey", "Draft idempotency key", ""), &["draft"]),
            show_if(field("from", "From address", ""), &["draft"]),
            show_if(field("to", "To (comma-separated addresses)", ""), &["draft"]),
            show_if(field("subject", "Subject", ""), &["draft"]),
            show_if(json!({"name":"text","label":"Plain-text body","type":"text","expression":true}), &["draft"]),
            show_if(json!({"name":"html","label":"HTML body","type":"text","expression":true}), &["draft"]),
        ]);
        NodeDescriptor {
            kind: "integration.imap".into(),
            display_name: "IMAP Email".into(),
            category: "Integrations".into(),
            description:
                "Fetch messages, move them, or save a reply as a draft without sending it.".into(),
            icon: "mail".into(),
            inputs: vec![MAIN.into()],
            outputs: vec![MAIN.into()],
            dynamic_outputs: false,
            trigger: false,
            config_schema: json!({"fields":fields}),
            credentials: CREDENTIALS,
        }
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let operation = ctx.config["operation"].as_str().unwrap_or("fetch");
        if !matches!(operation, "fetch" | "move" | "draft") {
            return Err(NodeError::Config("select an IMAP operation".into()));
        }
        let credential = super::super::credential(&ctx, "imap").await?;
        let tenant = ctx
            .run
            .tenant_id
            .ok_or_else(|| NodeError::Execution("tenant required".into()))?;
        let run = ctx
            .run
            .run_id
            .parse()
            .map_err(|_| NodeError::Execution("execution ID required".into()))?;
        let include_raw = ctx.config["includeRaw"].as_bool().unwrap_or(false);
        let items = ctx.take_main();
        let scope = ctx.scope();
        let mut output = Vec::new();
        let mut errors = Vec::new();
        let mut output_bytes = 2;
        let mut remaining = MAX_FETCHED_BYTES;
        for (index, item) in items.iter().enumerate() {
            let item_scope = scope.item(item, &items, index);
            let request = async {
                match operation {
                    "draft" => {
                        mutate::append_draft(&self.0, tenant, &credential, ctx.config, &item_scope)
                            .await
                    }
                    "move" => {
                        let locator = Locator::from_item(ctx.config, &item_scope)?;
                        let destination = render(ctx.config, "destination", "Junk", &item_scope)?;
                        mutate::move_message(&credential, &locator, &destination).await
                    }
                    _ => {
                        let locator = Locator::from_item(ctx.config, &item_scope)?;
                        self.fetch(
                            &credential,
                            tenant,
                            run,
                            &locator,
                            include_raw,
                            &mut remaining,
                        )
                        .await
                    }
                }
            };
            let result = tokio::select! {
                biased;
                _ = ctx.cancellation.cancelled() => return Err(NodeError::Execution("IMAP operation cancelled".into())),
                result = tokio::time::timeout(super::super::TIMEOUT, request) => {
                    result.unwrap_or_else(|_| Err("IMAP operation timed out; check the mailbox before retrying a change".into()))
                }
            };
            match result {
                Ok(item) => {
                    output_bytes += item.to_string().len() + usize::from(!output.is_empty());
                    if output_bytes > MAX_OUTPUT_BYTES {
                        return Err(NodeError::Execution(
                            "decoded IMAP output exceeds 16 MiB".into(),
                        ));
                    }
                    output.push(item);
                }
                Err(error) => {
                    ctx.item_error(&mut errors, index, item, credential.secrets.redact(&error))?
                }
            }
        }
        Ok(NodeResult::with_errors(
            PortItems::from([(MAIN.into(), output)]),
            errors,
        ))
    }
}
