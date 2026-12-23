use std::collections::HashSet;

use async_trait::async_trait;
use futures_util::TryStreamExt;
use lettre::{
    AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor,
    address::Envelope,
    message::{
        Attachment, Body, Mailbox, SinglePart,
        header::{ContentTransferEncoding, ContentType},
    },
};
use serde_json::{Value, json};
use wormation_db::{PgPool, Uuid, binary};
use wormation_expr::{Scope, render_string, render_value};
use wormation_nodes::{Node, NodeContext, NodeDescriptor, NodeError, NodeResult, PortItems};

use super::{CREDENTIALS, transport};
use crate::mail::{Content, MAX_BODY_BYTES};

#[cfg(test)]
mod tests;

const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_RECIPIENTS: usize = 100;
const MAX_FILES: usize = 32;
const MAX_FILE_BYTES: i64 = 10 * 1024 * 1024;
const MAX_NAME_BYTES: usize = 255;

/// Configuration keys that v1 does not know.
pub(super) const OPTIONS: &[&str] = &[
    "format",
    "html",
    "cc",
    "bcc",
    "replyTo",
    "inReplyTo",
    "references",
    "attachments",
];

pub(super) struct Smtp {
    pub pool: PgPool,
}

#[derive(Clone, Copy, PartialEq)]
enum Format {
    Text,
    Html,
    Both,
}

impl Format {
    fn parse(config: &Value) -> Result<Self, String> {
        match &config["format"] {
            Value::Null => Ok(Self::Text),
            Value::String(value) => match value.as_str() {
                "text" => Ok(Self::Text),
                "html" => Ok(Self::Html),
                "both" => Ok(Self::Both),
                _ => Err("choose text, html or both as the email format".into()),
            },
            _ => Err("choose text, html or both as the email format".into()),
        }
    }

    fn fields(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Text => &[("text", "Message")],
            Self::Html => &[("html", "HTML message")],
            Self::Both => &[("html", "HTML message"), ("text", "Message")],
        }
    }
}

fn header(config: &Value, key: &str, scope: &Scope<'_>) -> Result<String, String> {
    let template = match &config[key] {
        Value::Null => return Ok(String::new()),
        Value::String(value) => value,
        _ => return Err(format!("`{key}` must be text")),
    };
    let value = render_string(template, scope).map_err(|error| error.to_string())?;
    if value.len() > MAX_HEADER_BYTES {
        return Err(format!("`{key}` is limited to 16 KiB"));
    }
    if value.chars().any(char::is_control) {
        return Err(format!(
            "`{key}` must not contain line breaks or control characters"
        ));
    }
    Ok(value.trim().to_owned())
}

/// lettre ignores text after a valid mailbox, which would silently drop
/// recipients. Accept an entry only if all of it is the parsed address.
fn mailbox(entry: &str, label: &str) -> Result<Mailbox, String> {
    let entry = entry.trim();
    let invalid = || format!("invalid {label} address");
    let mailbox: Mailbox = entry.parse().map_err(|_| invalid())?;
    let written = match entry.strip_suffix('>') {
        Some(named) => named.rsplit_once('<').ok_or_else(invalid)?.1.trim(),
        None => entry,
    };
    if written != mailbox.email.to_string() {
        return Err(invalid());
    }
    Ok(mailbox)
}

fn mailboxes(value: &str, label: &str) -> Result<Vec<Mailbox>, String> {
    if value.is_empty() {
        return Ok(Vec::new());
    }
    let (mut quoted, mut escaped) = (false, false);
    value
        .split(|c| {
            let separator = c == ',' && !quoted;
            if escaped {
                escaped = false;
            } else if quoted && c == '\\' {
                escaped = true;
            } else if c == '"' {
                quoted = !quoted;
            }
            separator
        })
        .map(|entry| mailbox(entry, label))
        .collect()
}

/// Identifiers are ASCII tokens, with or without angle brackets.
fn identifier(value: &str) -> Option<&str> {
    let id = value
        .strip_prefix('<')
        .map_or(Some(value), |id| id.strip_suffix('>'))?;
    (!id.is_empty()
        && id.len() <= MAX_NAME_BYTES
        && id
            .bytes()
            .all(|b| b.is_ascii_graphic() && !matches!(b, b'<' | b'>')))
    .then_some(id)
}

fn message_ids(value: &str, label: &str) -> Result<String, String> {
    value
        .split_whitespace()
        .map(|id| {
            identifier(id)
                .filter(|id| id.contains('@'))
                .map(|id| format!("<{id}>"))
                .ok_or_else(|| format!("invalid {label} Message-ID"))
        })
        .collect::<Result<Vec<_>, _>>()
        .map(|ids| ids.join(" "))
}

fn message_id(from: &Mailbox) -> Result<String, String> {
    let domain = from.email.domain();
    let domain = if domain.is_ascii() {
        domain.to_owned()
    } else {
        url::Host::parse(domain)
            .map_err(|_| "invalid From address")?
            .to_string()
    };
    Ok(format!("<{}@{domain}>", Uuid::new_v4()))
}

#[derive(Debug, PartialEq)]
struct File {
    id: Uuid,
    name: String,
    content_type: String,
    /// Set for files displayed inside the HTML.
    content_id: Option<String>,
}

fn files(config: &Value, scope: &Scope<'_>, format: Format) -> Result<Vec<File>, String> {
    let value = render_value(&config["attachments"], scope).map_err(|error| error.to_string())?;
    let entries = match value {
        Value::Null => return Ok(Vec::new()),
        Value::String(value) if value.trim().is_empty() => return Ok(Vec::new()),
        Value::Array(entries) => entries,
        entry @ Value::Object(_) => vec![entry],
        _ => return Err("attachments must be a file object or an array of file objects".into()),
    };
    if entries.len() > MAX_FILES {
        return Err(format!("attach up to {MAX_FILES} files per message"));
    }
    let mut content_ids = HashSet::new();
    entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let number = index + 1;
            let invalid = |reason: &str| format!("attachment {number}: {reason}");
            let text = |key: &str| match &entry[key] {
                Value::Null => Ok(None),
                Value::String(value) if value.trim().is_empty() => Ok(None),
                Value::String(value) => Ok(Some(value.trim())),
                _ => Err(invalid(&format!("`{key}` must be text"))),
            };
            let id = entry["binary"]["id"]
                .as_str()
                .and_then(|id| id.parse().ok())
                .ok_or_else(|| invalid("provide `binary.id` from an earlier step"))?;
            let name =
                text("filename")?.map_or_else(|| format!("attachment-{number}"), str::to_owned);
            if name.len() > MAX_NAME_BYTES
                || name
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '/' | '\\'))
            {
                return Err(invalid("invalid filename"));
            }
            let mut content_type = text("contentType")?
                .unwrap_or("application/octet-stream")
                .to_owned();
            if content_type.len() > MAX_NAME_BYTES
                || !content_type.bytes().all(|b| matches!(b, b' '..=b'~'))
                || ContentType::parse(&content_type).is_err()
            {
                return Err(invalid("invalid content type"));
            }
            // MIME forbids Base64 for composite types such as message/rfc822.
            let kind = content_type.to_ascii_lowercase();
            if kind.starts_with("message/") || kind.starts_with("multipart/") {
                content_type = "application/octet-stream".into();
            }
            let content_id = match &entry["inline"] {
                Value::Null | Value::Bool(false) => None,
                Value::Bool(true) => {
                    if format == Format::Text {
                        return Err(invalid("inline files require an HTML message"));
                    }
                    let id = text("contentId")?
                        .and_then(identifier)
                        .ok_or_else(|| invalid("inline files require a valid `contentId`"))?;
                    if !content_ids.insert(id.to_owned()) {
                        return Err(invalid("`contentId` is already used in this message"));
                    }
                    Some(id.to_owned())
                }
                _ => return Err(invalid("`inline` must be true or false")),
            };
            Ok(File {
                id,
                name,
                content_type,
                content_id,
            })
        })
        .collect()
}

struct Draft {
    builder: lettre::message::MessageBuilder,
    message_id: String,
    text: Option<String>,
    html: Option<String>,
    files: Vec<File>,
}

impl Draft {
    /// Check everything known from the item before loading any file.
    fn new(config: &Value, scope: &Scope<'_>) -> Result<Self, String> {
        let format = Format::parse(config)?;
        let get = |key| header(config, key, scope);
        let from = mailbox(&get("from")?, "From")?;
        let to = mailboxes(&get("to")?, "To")?;
        if to.is_empty() {
            return Err("fill in `to`".into());
        }
        let cc = mailboxes(&get("cc")?, "Cc")?;
        let bcc = mailboxes(&get("bcc")?, "Bcc")?;
        if to.len() + cc.len() + bcc.len() > MAX_RECIPIENTS {
            return Err(format!(
                "send to at most {MAX_RECIPIENTS} addresses across To, Cc and Bcc"
            ));
        }
        let message_id = message_id(&from)?;
        let mut builder = Message::builder()
            .from(from)
            .message_id(Some(message_id.clone()))
            .subject(get("subject")?);
        for address in to {
            builder = builder.to(address);
        }
        for address in cc {
            builder = builder.cc(address);
        }
        for address in bcc {
            builder = builder.bcc(address);
        }
        for address in mailboxes(&get("replyTo")?, "Reply-To")? {
            builder = builder.reply_to(address);
        }
        let reply = message_ids(&get("inReplyTo")?, "In reply to")?;
        if reply.contains(' ') {
            return Err("In reply to accepts one Message-ID".into());
        }
        let mut references = message_ids(&get("references")?, "References")?;
        if references.is_empty() {
            references.clone_from(&reply);
        }
        if !reply.is_empty() {
            builder = builder.in_reply_to(reply);
        }
        if !references.is_empty() {
            builder = builder.references(references);
        }

        let (mut text, mut html, mut bytes) = (None, None, 0);
        for (key, label) in format.fields() {
            let template = config[key]
                .as_str()
                .ok_or_else(|| format!("fill in {label}"))?;
            let body = render_string(template, scope).map_err(|error| error.to_string())?;
            if format != Format::Text && body.trim().is_empty() {
                return Err(format!("{label} is empty"));
            }
            bytes += body.len();
            if bytes > MAX_BODY_BYTES {
                return Err("message bodies are limited to 1 MiB together".into());
            }
            *(if *key == "html" { &mut html } else { &mut text }) = Some(body);
        }
        Ok(Self {
            builder,
            message_id,
            text,
            html,
            files: files(config, scope, format)?,
        })
    }

    async fn build(self, pool: &PgPool, tenant: Option<Uuid>) -> Result<(Message, String), String> {
        let (mut inline, mut attached) = (Vec::new(), Vec::new());
        for (part, is_inline) in load(self.files, pool, tenant).await? {
            if is_inline {
                inline.push(part);
            } else {
                attached.push(part);
            }
        }
        let message = Content::new(self.text, self.html, inline)
            .ok_or("fill in the message")?
            .attach(attached)
            .build(self.builder)
            .map_err(|_| "could not assemble the email")?;
        Ok((message, self.message_id))
    }
}

async fn load(
    files: Vec<File>,
    pool: &PgPool,
    tenant: Option<Uuid>,
) -> Result<Vec<(SinglePart, bool)>, String> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let tenant = tenant.ok_or("attachments require a tenant")?;
    let mut sizes = Vec::with_capacity(files.len());
    for (index, file) in files.iter().enumerate() {
        let size = binary::size(pool, tenant, file.id)
            .await
            .map_err(|_| "could not read attachments")?
            .ok_or_else(|| format!("attachment {}: file not found or expired", index + 1))?;
        sizes.push(size);
    }
    if sizes.iter().sum::<i64>() > MAX_FILE_BYTES {
        return Err("attachments are limited to 10 MiB per message".into());
    }
    let mut parts = Vec::with_capacity(files.len());
    for (index, (file, size)) in files.into_iter().zip(sizes).enumerate() {
        let changed = || format!("attachment {}: file changed while reading", index + 1);
        let size = usize::try_from(size).map_err(|_| changed())?;
        let mut bytes = Vec::with_capacity(size);
        let mut chunks = binary::chunks(pool, tenant, file.id);
        while let Some(chunk) = chunks
            .try_next()
            .await
            .map_err(|_| "could not read attachments")?
        {
            if bytes.len() + chunk.len() > size {
                return Err(changed());
            }
            bytes.extend_from_slice(&chunk);
        }
        if bytes.len() != size {
            return Err(changed());
        }
        // Base64 preserves line endings, unlike the automatic text encodings.
        let body = Body::new_with_encoding(bytes, ContentTransferEncoding::Base64)
            .map_err(|_| "could not encode attachments")?;
        let content_type =
            ContentType::parse(&file.content_type).map_err(|_| "invalid content type")?;
        let inline = file.content_id.is_some();
        let attachment = match file.content_id {
            Some(id) => Attachment::new_inline_with_name(id, file.name),
            None => Attachment::new(file.name),
        };
        parts.push((attachment.body(body, content_type), inline));
    }
    Ok(parts)
}

/// Server replies often repeat the recipient, so report only the status.
fn send_error(error: &lettre::transport::smtp::Error) -> String {
    if let Some(code) = error.status() {
        return format!("the SMTP server rejected the message or a recipient (code {code})");
    }
    if error.is_client() {
        return "the message is not supported by this SMTP server or credential".into();
    }
    if error.is_tls() {
        return "could not establish a verified TLS connection to the SMTP server".into();
    }
    "SMTP delivery was not confirmed; check whether the message arrived before retrying".into()
}

async fn send(smtp: &AsyncSmtpTransport<Tokio1Executor>, message: Message) -> Result<u16, String> {
    let envelope: Envelope = message.envelope().clone();
    let bytes = message.formatted();
    drop(message);
    smtp.send_raw(&envelope, &bytes)
        .await
        .map(|response| response.code().into())
        .map_err(|error| send_error(&error))
}

#[async_trait]
impl Node for Smtp {
    fn descriptor(&self) -> NodeDescriptor {
        NodeDescriptor {
            kind: "integration.smtp".into(),
            display_name: "Send Email".into(),
            category: "Integrations".into(),
            description: "Send one plain-text or HTML message per item over authenticated SMTP."
                .into(),
            icon: "send".into(),
            inputs: vec!["main".into()],
            outputs: vec!["main".into()],
            dynamic_outputs: false,
            trigger: false,
            config_schema: json!({"fields":[
                {"name":"credential","label":"SMTP credential","type":"credential","required":true},
                {"name":"from","label":"From","type":"string","expression":true,"required":true},
                {"name":"to","label":"To (comma-separated addresses)","type":"string","expression":true,"required":true},
                {"name":"cc","label":"Cc","type":"string","expression":true},
                {"name":"bcc","label":"Bcc","type":"string","expression":true,
                    "description":"Receives a copy. Other recipients do not see these addresses."},
                {"name":"replyTo","label":"Reply-To","type":"string","expression":true},
                {"name":"subject","label":"Subject","type":"string","expression":true,"required":true},
                {"name":"format","label":"Format","type":"select","default":"text","runtimeExpression":false,"options":[
                    {"value":"text","label":"Plain text"},
                    {"value":"html","label":"HTML"},
                    {"value":"both","label":"HTML and plain text"}
                ]},
                {"name":"html","label":"HTML message","type":"text","expression":true,"required":true,
                    "showIf":{"format":["html","both"]},
                    "description":"Sent as written. In Expression mode, use {{ escapeHtml($json.name) }} to insert a value as text."},
                {"name":"text","label":"Message","type":"text","expression":true,"required":true,
                    "showIf":{"format":["text","both"]}},
                {"name":"attachments","label":"Attachments","type":"string","expression":true,
                    "placeholder":"{{ $json.attachments }}",
                    "description":"An expression returning a file or a list of files, each with binary.id and optional filename, contentType, inline and contentId."},
                {"name":"inReplyTo","label":"In reply to (Message-ID)","type":"string","expression":true,
                    "placeholder":"{{ $json.headers.messageId }}"},
                {"name":"references","label":"References (Message-IDs)","type":"string","expression":true,
                    "description":"Earlier messages in the thread, separated by spaces. Defaults to In reply to."}
            ]}),
            credentials: CREDENTIALS,
        }
    }

    fn check_config(&self, config: &Value) -> Result<(), String> {
        Format::parse(config)?;
        for key in OPTIONS.iter().filter(|key| **key != "attachments") {
            if !(config[*key].is_null() || config[*key].is_string()) {
                return Err(format!("`{key}` must be text"));
            }
        }
        Ok(())
    }

    fn check_editor_config(&self, config: &Value) -> Result<(), String> {
        for (key, label) in Format::parse(config)?.fields() {
            if config[key].as_str().is_none_or(|v| v.trim().is_empty()) {
                return Err(format!("Fill in {label}."));
            }
        }
        Ok(())
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let credential = crate::credential(&ctx, "smtp").await?;
        let smtp = transport(&credential).map_err(NodeError::Config)?;
        let (output, errors) = self.deliver(&mut ctx, &smtp).await?;
        Ok(NodeResult::with_errors(
            PortItems::from([("main".into(), output)]),
            errors,
        ))
    }
}

impl Smtp {
    async fn deliver(
        &self,
        ctx: &mut NodeContext<'_>,
        smtp: &AsyncSmtpTransport<Tokio1Executor>,
    ) -> Result<(Vec<Value>, Vec<wormation_nodes::ItemError>), NodeError> {
        let items = ctx.take_main();
        let scope = ctx.scope();
        let mut output = Vec::new();
        let mut errors = Vec::new();
        for (index, item) in items.iter().enumerate() {
            if ctx.cancellation.is_cancelled() {
                return Err(NodeError::Execution("cancelled".into()));
            }
            let result: Result<Value, String> = async {
                let draft = Draft::new(ctx.config, &scope.item(item, &items, index))?;
                let (message, id) = draft.build(&self.pool, ctx.run.tenant_id).await?;
                let code = send(smtp, message).await?;
                Ok(json!({"code": code, "messageId": id}))
            }
            .await;
            match result {
                Ok(sent) => output.push(sent),
                Err(error) => ctx.item_error(&mut errors, index, item, error)?,
            }
        }
        Ok((output, errors))
    }
}
