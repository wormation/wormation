use std::{collections::HashMap, fs::File, io::Read, path::Path, sync::Arc, time::Duration};

use async_trait::async_trait;
use russh::{
    ChannelMsg,
    keys::{HashAlg, ssh_key::Fingerprint},
};
use serde::Deserialize;
use serde_json::{Value, json};
use wormation_credentials::Resolved;
use wormation_db::Uuid;
use wormation_nodes::{
    CredentialField, MAIN, Node, NodeContext, NodeDescriptor, NodeError, NodeResult, Registry,
};

#[cfg(test)]
mod tests;

const KIND: &str = "integration.sshCommand";
const MAX_FILE_BYTES: usize = 1024 * 1024;
const MAX_OUTPUT_BYTES: usize = 256 * 1024;
const MAX_TIMEOUT_SECS: u64 = 30;
const UNKNOWN: &str = "SSH command result is unknown";
const NOT_APPROVED: &str = "operation and credential are not approved for this tenant";

#[derive(Default)]
pub struct SshCommands(HashMap<Uuid, HashMap<String, Approved>>);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Approved {
    operation: String,
    tenant_id: Uuid,
    credential_id: Uuid,
    host: String,
    port: u16,
    username: String,
    fingerprint: String,
    command: String,
    #[serde(default = "default_timeout")]
    timeout_seconds: u64,
}

fn default_timeout() -> u64 {
    MAX_TIMEOUT_SECS
}

impl SshCommands {
    pub fn from_file(path: Option<&Path>) -> Result<Self, String> {
        let Some(path) = path.filter(|path| !path.as_os_str().is_empty()) else {
            return Ok(Self::default());
        };
        let mut bytes = Vec::new();
        File::open(path)
            .and_then(|file| file.take(MAX_FILE_BYTES as u64 + 1).read_to_end(&mut bytes))
            .map_err(|error| error.to_string())?;
        Self::parse(&bytes)
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MAX_FILE_BYTES {
            return Err("SSH command approvals exceed 1 MiB".into());
        }
        let entries: Vec<Approved> =
            serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
        let mut approvals = Self::default();
        for (index, entry) in entries.into_iter().enumerate() {
            entry
                .validate()
                .map_err(|error| format!("approval {}: {error}", index + 1))?;
            if approvals
                .0
                .entry(entry.tenant_id)
                .or_default()
                .insert(entry.operation.clone(), entry)
                .is_some()
            {
                return Err(format!(
                    "approval {} repeats an operation for the same tenant",
                    index + 1
                ));
            }
        }
        Ok(approvals)
    }

    pub(super) fn register(self, registry: &mut Registry) {
        if self.0.is_empty() {
            registry.disable(
                KIND,
                "SSH Command requires operator approvals in WORMATION_SSH_COMMANDS_FILE",
            );
        } else {
            registry.register(Arc::new(self));
        }
    }
}

impl Approved {
    fn validate(&self) -> Result<(), &'static str> {
        if !valid_operation(&self.operation) {
            return Err(
                "operation must contain 1 to 64 ASCII letters, digits, hyphens, or underscores",
            );
        }
        if self.tenant_id.is_nil() || self.credential_id.is_nil() {
            return Err("tenant and credential IDs must be non-nil UUIDs");
        }
        if self.host.is_empty()
            || self.host.len() > 255
            || self
                .host
                .chars()
                .any(|c| c.is_whitespace() || c.is_control())
            || self.port == 0
            || self.username.trim().is_empty()
            || self.username.len() > 255
            || self.username.chars().any(char::is_control)
        {
            return Err("a valid host, port, and username are required");
        }
        if !self
            .fingerprint
            .parse::<Fingerprint>()
            .is_ok_and(|fingerprint| {
                fingerprint.algorithm() == HashAlg::Sha256
                    && fingerprint.to_string() == self.fingerprint
            })
        {
            return Err("a canonical SHA-256 SSH host key fingerprint is required");
        }
        if self.command.trim().is_empty()
            || self.command.len() > 4096
            || self.command.contains('\0')
        {
            return Err("command must contain 1 to 4096 bytes without a NUL");
        }
        if !(1..=MAX_TIMEOUT_SECS).contains(&self.timeout_seconds) {
            return Err("timeoutSeconds must be between 1 and 30");
        }
        Ok(())
    }

    fn check_destination(&self, credential: &Resolved) -> Result<(), NodeError> {
        if super::field(credential, "host").ok() != Some(self.host.as_str())
            || super::port(credential, "sftp").ok() != Some(self.port)
            || super::field(credential, "username").ok() != Some(self.username.as_str())
            || super::field(credential, "fingerprint").ok() != Some(self.fingerprint.as_str())
        {
            return Err(NodeError::Config(
                "SSH credential does not match the approved host, account, and key".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config<'a> {
    operation: &'a str,
    credential: Uuid,
}

fn config(value: &Value) -> Result<Config<'_>, String> {
    let config: Config = Config::deserialize(value)
        .map_err(|_| "select an approved operation and its credential")?;
    if !valid_operation(config.operation) || config.credential.is_nil() {
        return Err("select an approved operation and its credential".into());
    }
    Ok(config)
}

fn valid_operation(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

#[async_trait]
impl Node for SshCommands {
    fn descriptor(&self) -> NodeDescriptor {
        NodeDescriptor {
            kind: KIND.into(),
            display_name: "SSH Command".into(),
            category: "Integrations".into(),
            description: "Run an operator-approved command on a pinned SSH host.".into(),
            icon: "server-cog".into(),
            inputs: vec![MAIN.into()],
            outputs: vec![MAIN.into()],
            dynamic_outputs: false,
            trigger: false,
            config_schema: json!({"fields":[
                {"name":"operation","label":"Approved operation ID","type":"string","required":true},
                {"name":"credential","label":"Approved SFTP credential","type":"credential","required":true},
            ]}),
            credentials: &[CredentialField {
                field: "credential",
                types: &["sftp"],
                required: true,
            }],
        }
    }

    fn allows_automatic_retry(&self) -> bool {
        false
    }

    fn check_config(&self, value: &Value) -> Result<(), String> {
        config(value).map(|_| ())
    }

    async fn execute(&self, ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let config = config(ctx.config).map_err(NodeError::Config)?;
        let approved = ctx
            .run
            .tenant_id
            .and_then(|tenant| self.0.get(&tenant))
            .and_then(|operations| operations.get(config.operation))
            .filter(|entry| entry.credential_id == config.credential)
            .ok_or_else(|| NodeError::Config(NOT_APPROVED.into()))?;
        let timeout = Duration::from_secs(approved.timeout_seconds);
        let result = tokio::select! {
            biased;
            _ = ctx.cancellation.cancelled() => Err(NodeError::Execution(format!("{UNKNOWN}: execution cancelled"))),
            result = tokio::time::timeout(timeout, async {
                let credential = super::credential(&ctx, "sftp").await?;
                approved.check_destination(&credential)?;
                execute(&credential, &approved.command).await
                    .map_err(|error| NodeError::Execution(credential.secrets.redact(&error)))
            }) => {
                result.unwrap_or_else(|_| Err(NodeError::Execution(format!("{UNKNOWN}: SSH command timed out"))))
            }
        }?;
        Ok(NodeResult::main(vec![result]))
    }
}

async fn execute(credential: &Resolved, command: &str) -> Result<Value, String> {
    let ssh = super::sftp::authenticate_pinned(credential).await?;
    execute_on(&ssh, credential, command).await
}

pub(super) async fn execute_on(
    ssh: &russh::client::Handle<super::sftp::HostKey>,
    credential: &Resolved,
    command: &str,
) -> Result<Value, String> {
    let mut channel = ssh
        .channel_open_session()
        .await
        .map_err(|error| error.to_string())?;
    channel
        .exec(true, command)
        .await
        .map_err(|_| format!("{UNKNOWN}: could not send the command request"))?;
    channel
        .eof()
        .await
        .map_err(|_| format!("{UNKNOWN}: could not close command input"))?;
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut exit_code = None;
    let mut acknowledged = false;
    while let Some(message) = channel.wait().await {
        let (is_stderr, data) = match message {
            ChannelMsg::Success => {
                acknowledged = true;
                continue;
            }
            ChannelMsg::Failure => return Err("SSH server refused the command request".into()),
            ChannelMsg::ExitStatus { exit_status } => {
                exit_code = Some(exit_status);
                continue;
            }
            ChannelMsg::ExitSignal { .. } => {
                return Err("SSH command was terminated by a signal".into());
            }
            ChannelMsg::Close => break,
            ChannelMsg::Data { data } => (false, data),
            ChannelMsg::ExtendedData { ext: 1, data } => (true, data),
            _ => continue,
        };
        if data.len() > MAX_OUTPUT_BYTES - stdout.len() - stderr.len() {
            return Err(format!(
                "{UNKNOWN}: combined SSH command output exceeds 256 KiB"
            ));
        }
        if is_stderr {
            stderr.extend_from_slice(&data);
        } else {
            stdout.extend_from_slice(&data);
        }
    }
    let exit_code = exit_code
        .filter(|_| acknowledged)
        .ok_or_else(|| format!("{UNKNOWN}: connection ended without a confirmed exit status"))?;
    Ok(json!({
        "exitCode": exit_code,
        "stdout": credential.secrets.redact(&String::from_utf8_lossy(&stdout)),
        "stderr": credential.secrets.redact(&String::from_utf8_lossy(&stderr)),
    }))
}
