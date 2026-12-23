use std::sync::Arc;

use async_trait::async_trait;
use lettre::{
    AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor,
    transport::smtp::authentication::Credentials,
};
use serde_json::{Value, json};
use wormation_credentials::Resolved;
use wormation_db::PgPool;
use wormation_expr::{Scope, render_string};
use wormation_nodes::{
    CredentialField, Node, NodeContext, NodeDescriptor, NodeError, NodeResult, PortItems, Registry,
};

mod v2;

struct Smtp;

pub fn register(registry: &mut Registry, pool: PgPool) {
    registry.register(Arc::new(Smtp));
    registry
        .register_version(2, Arc::new(v2::Smtp { pool }))
        .expect("unique Send Email version");
}

const CREDENTIALS: &[CredentialField] = &[CredentialField {
    field: "credential",
    types: &["smtp"],
    required: true,
}];

fn transport(credential: &Resolved) -> Result<AsyncSmtpTransport<Tokio1Executor>, String> {
    let host = super::field(credential, "host")?;
    let (builder, port) = match credential.public.get("tls").map(String::as_str) {
        None | Some("" | "starttls") => (
            AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(host),
            587,
        ),
        Some("implicit") => (AsyncSmtpTransport::<Tokio1Executor>::relay(host), 465),
        Some(_) => return Err("choose starttls or implicit for SMTP TLS".into()),
    };
    let user = super::field(credential, "username")?;
    let password = credential
        .secrets
        .get("password")
        .ok_or("SMTP password is missing")?;
    Ok(builder
        .map_err(|_| "invalid SMTP host")?
        .port(super::port(credential, port)?)
        .timeout(Some(super::TIMEOUT))
        .credentials(Credentials::new(user.into(), password.into()))
        .build())
}

pub async fn test(credential: &Resolved) -> Result<(), String> {
    match transport(credential)?.test_connection().await {
        Ok(true) => Ok(()),
        _ => Err("SMTP connection or authentication failed".into()),
    }
}

fn message(config: &Value, scope: &Scope<'_>) -> Result<Message, String> {
    let get = |field: &str| {
        let value = config[field]
            .as_str()
            .ok_or_else(|| format!("fill in `{field}`"))?;
        render_string(value, scope).map_err(|error| error.to_string())
    };
    let from = get("from")?.parse().map_err(|_| "invalid From address")?;
    let mut builder = Message::builder().from(from).subject(get("subject")?);
    for recipient in get("to")?.split(',') {
        let address = recipient.trim().parse().map_err(|_| "invalid To address")?;
        builder = builder.to(address);
    }
    builder
        .body(get("text")?)
        .map_err(|_| "invalid email content".into())
}

#[async_trait]
impl Node for Smtp {
    fn descriptor(&self) -> NodeDescriptor {
        NodeDescriptor {
            kind: "integration.smtp".into(),
            display_name: "Send Email".into(),
            category: "Integrations".into(),
            description: "Send one plain-text message per item over authenticated SMTP.".into(),
            icon: "send".into(),
            inputs: vec!["main".into()],
            outputs: vec!["main".into()],
            dynamic_outputs: false,
            trigger: false,
            config_schema: json!({"fields":[
                {"name":"credential","label":"SMTP credential","type":"credential","required":true},
                {"name":"from","label":"From","type":"string","expression":true,"required":true},
                {"name":"to","label":"To (comma-separated addresses)","type":"string","expression":true,"required":true},
                {"name":"subject","label":"Subject","type":"string","expression":true,"required":true},
                {"name":"text","label":"Message","type":"text","expression":true,"required":true}
            ]}),
            credentials: CREDENTIALS,
        }
    }

    // v1 has always ignored these keys, so saved flows must keep running.
    fn check_editor_config(&self, config: &Value) -> Result<(), String> {
        if v2::OPTIONS.iter().any(|key| !config[key].is_null()) {
            return Err("HTML, copies, replies and attachments require Send Email v2. Upgrade this node to use them.".into());
        }
        Ok(())
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let credential = super::credential(&ctx, "smtp").await?;
        let smtp = transport(&credential).map_err(NodeError::Config)?;
        let items = ctx.take_main();
        let scope = ctx.scope();
        let mut output = Vec::new();
        let mut errors = Vec::new();
        for (index, item) in items.iter().enumerate() {
            let result = match message(ctx.config, &scope.item(item, &items, index)) {
                Ok(message) => smtp
                    .send(message)
                    .await
                    .map_err(|error| credential.secrets.redact(&error.to_string())),
                Err(error) => Err(error),
            };
            match result {
                Ok(response) => output.push(json!({"code": u16::from(response.code())})),
                Err(error) => ctx.item_error(&mut errors, index, item, error)?,
            }
        }
        Ok(NodeResult::with_errors(
            PortItems::from([("main".into(), output)]),
            errors,
        ))
    }
}
