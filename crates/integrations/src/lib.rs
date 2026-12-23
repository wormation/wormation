mod amqp;
mod binary;
mod brokers;
mod capacities;
mod csv;
mod database;
mod discord;
mod discord_approval;
mod discord_webhook;
pub mod events;
mod external_agent;
mod fixed_http;
mod ftp;
mod google_calendar;
mod google_drive;
pub mod grpc;
mod home_assistant;
mod http;
mod imap;
mod kv;
mod ldap;
mod mail;
mod mqtt;
mod nocodb;
mod postiz;
mod rss;
mod s3;
mod sftp;
mod soap;
pub mod sse;
pub use ftp::browse as browse_ftp;
pub use sftp::browse_remote;
mod smtp;
mod ssh;
mod ssh_command;
mod todoist;
mod wordpress;
mod youtube;

pub use binary::PostgresBinaryStore;
pub use database::browse as browse_database;
pub use ssh_command::SshCommands;

use serde_json::Value;
use std::time::Duration;
use wormation_credentials::Resolved;
use wormation_nodes::{HttpOptions, NodeContext, NodeError, Registry};

const TIMEOUT: Duration = Duration::from_secs(30);

fn field<'a>(credential: &'a Resolved, name: &str) -> Result<&'a str, String> {
    credential
        .public
        .get(name)
        .filter(|value| !value.is_empty())
        .map(String::as_str)
        .ok_or_else(|| format!("credential is missing `{name}`"))
}

fn port(credential: &Resolved, default: u16) -> Result<u16, String> {
    credential
        .public
        .get("port")
        .filter(|value| !value.is_empty())
        .map_or(Ok(default), |value| {
            value
                .parse::<u16>()
                .ok()
                .filter(|port| *port > 0)
                .ok_or_else(|| "invalid credential port".into())
        })
}

fn tls(credential: &Resolved) -> Result<bool, String> {
    match credential.public.get("tls").map(String::as_str) {
        None | Some("" | "verify-full") => Ok(true),
        Some("disable") => Ok(false),
        Some(_) => Err("choose verify-full or disable for TLS".into()),
    }
}

/// The rows of a `keyValue` field: `[{"name": "…", "value": …}]`.
fn name_values<'a>(rows: &'a Value, label: &str) -> Result<Vec<(&'a str, &'a Value)>, String> {
    let rows = match rows {
        Value::Null => return Ok(Vec::new()),
        Value::Array(rows) => rows.as_slice(),
        _ => &[Value::Null],
    };
    let mut pairs: Vec<(&str, &Value)> = Vec::with_capacity(rows.len());
    for row in rows {
        let name = row["name"]
            .as_str()
            .ok_or_else(|| format!("{label} must be a list of objects with `name` and `value`"))?;
        let name = name.trim();
        if name.is_empty() {
            return Err(format!("{label}: enter a name in each row"));
        }
        if pairs.iter().any(|(other, _)| *other == name) {
            return Err(format!("{label}: `{name}` is set twice"));
        }
        pairs.push((name, &row["value"]));
    }
    Ok(pairs)
}

async fn credential(ctx: &NodeContext<'_>, kind: &str) -> Result<Resolved, NodeError> {
    credential_of(ctx, "credential", &[kind]).await
}

async fn credential_of(
    ctx: &NodeContext<'_>,
    field: &str,
    kinds: &[&str],
) -> Result<Resolved, NodeError> {
    let id = ctx.config[field]
        .as_str()
        .and_then(|id| id.parse().ok())
        .ok_or_else(|| NodeError::Config("select a valid credential".into()))?;
    let credential = ctx
        .credentials
        .resolve(id)
        .await
        .map_err(|error| NodeError::Execution(error.to_string()))?;
    if !kinds.contains(&credential.kind.as_str()) {
        return Err(NodeError::Config(format!(
            "select a {} credential",
            kinds.join(" or ")
        )));
    }
    Ok(credential)
}

pub fn register(
    registry: &mut Registry,
    pool: wormation_db::PgPool,
    ssh_commands: SshCommands,
    network: &HttpOptions,
) {
    http::register(registry);
    discord::register(registry, pool.clone(), network);
    discord_webhook::register(registry, network);
    capacities::register(registry, network);
    discord_approval::register(registry, pool.clone(), network);
    wordpress::register(registry, network);
    youtube::register(registry, network);
    external_agent::register(registry, network);
    google_calendar::register(registry, network);
    google_drive::register(registry, pool.clone(), network);
    grpc::register(registry, network);
    soap::register(registry, network);
    sse::register(registry);
    home_assistant::register(registry, network);
    nocodb::register(registry, network);
    postiz::register(registry, network);
    todoist::register(registry, network);
    database::register(registry);
    brokers::register(registry);
    amqp::register(registry);
    events::register(registry);
    kv::register(registry);
    rss::register(registry);
    smtp::register(registry, pool.clone());
    imap::register(registry, pool.clone());
    csv::register(registry, pool.clone());
    s3::register(registry, pool.clone());
    ssh::register(registry, pool.clone());
    ftp::register(registry, pool.clone());
    ldap::register(registry);
    sftp::register(registry, pool);
    ssh_commands.register(registry);
}

pub enum ConnectionTest {
    Passed,
    UntrustedSftpHostKey(String),
}

pub async fn test_credential(credential: &Resolved) -> Option<Result<ConnectionTest, String>> {
    let result = match credential.kind.as_str() {
        "postgres" | "mysql" | "mssql" => database::test(credential).await,
        "redis" => kv::test(credential).await,
        "smtp" => smtp::test(credential).await,
        "s3" => s3::test(credential).await,
        "sftp" | "sshPassword" | "sshPrivateKey" => return Some(sftp::test(credential).await),
        "imap" => imap::test(credential).await,
        "kafka" => brokers::test_kafka(credential).await,
        "mqtt" => mqtt::test(credential).await,
        "ftp" => ftp::test(credential).await,
        "ldap" => ldap::test(credential).await,
        "amqp" => amqp::test(credential).await,
        _ => return None,
    };
    Some(result.map(|()| ConnectionTest::Passed))
}

fn tls_client() -> std::sync::Arc<rustls::ClientConfig> {
    let mut roots = rustls::RootCertStore::empty();
    roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    std::sync::Arc::new(
        rustls::ClientConfig::builder_with_provider(
            rustls::crypto::aws_lc_rs::default_provider().into(),
        )
        .with_safe_default_protocol_versions()
        .expect("default TLS protocol versions")
        .with_root_certificates(roots)
        .with_no_client_auth(),
    )
}
