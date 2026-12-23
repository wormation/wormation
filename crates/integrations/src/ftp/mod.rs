use std::{future::Future, sync::Arc, time::Duration};

use async_trait::async_trait;
use bytes::{Bytes, BytesMut};
use futures_util::{Stream, TryStreamExt};
use rustls::{RootCertStore, SupportedProtocolVersion, version};
use serde_json::{Value, json};
use suppaftp::{
    FtpError, FtpResult, Mode, Status,
    tokio::{AsyncRustlsConnector, AsyncRustlsFtpStream, AsyncRustlsStream, TransferStream},
    types::{FileType, Response},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};
use wormation_credentials::{Resolved, descriptor::FtpSecurity};
use wormation_db::{PgPool, Uuid, binary, remote_directories::Listing};
use wormation_expr::{Scope, render_string};
use wormation_nodes::{
    CredentialField, Node, NodeContext, NodeDescriptor, NodeError, NodeResult, PortItems, Registry,
};

mod list;
#[cfg(test)]
mod tests;

const MAX_LISTING: usize = 8 * 1024 * 1024;
const CHUNK: usize = 64 * 1024;
const IDLE: Duration = if cfg!(test) {
    Duration::from_secs(2)
} else {
    super::TIMEOUT
};

type Transfer = TransferStream<AsyncRustlsStream>;

struct Ftp(PgPool);

pub fn register(registry: &mut Registry, pool: PgPool) {
    registry.register(Arc::new(Ftp(pool)));
}

#[derive(Debug)]
enum Failure {
    /// The operation failed, but the connection still works.
    Refused(String),
    /// Nothing more can be read from or sent to the server.
    Lost(String),
}

impl From<FtpError> for Failure {
    fn from(error: FtpError) -> Self {
        match error {
            FtpError::UnexpectedResponse(response) if response.status != Status::NotAvailable => {
                Self::Refused(reply(&response))
            }
            FtpError::UnexpectedResponse(response) => Self::Lost(reply(&response)),
            FtpError::ConnectionError(error) => Self::Lost(error.to_string()),
            FtpError::SecureError(error) => Self::Lost(format!("TLS failed: {error}")),
            error => Self::Lost(error.to_string()),
        }
    }
}

impl Failure {
    fn message(self) -> String {
        match self {
            Self::Refused(message) | Self::Lost(message) => message,
        }
    }

    /// The server may have completed a command whose reply never arrived.
    fn unknown(self, action: &str) -> Self {
        match self {
            Self::Lost(message) => Self::Lost(format!(
                "{message}; {action}. Check the server before retrying"
            )),
            refused => refused,
        }
    }
}

fn reply(response: &Response) -> String {
    let text = String::from_utf8_lossy(&response.body);
    let text: String = text.trim().chars().take(500).collect();
    format!("the FTP server replied: {text}")
}

fn refused(error: impl ToString) -> Failure {
    Failure::Refused(error.to_string())
}

async fn timed<T>(work: impl Future<Output = FtpResult<T>>) -> Result<T, Failure> {
    tokio::time::timeout(IDLE, work)
        .await
        .map_err(|_| Failure::Lost("the FTP server did not respond in time".into()))?
        .map_err(Into::into)
}

fn check_path(path: &str) -> Result<(), String> {
    if path.is_empty() || path.len() > 4096 || path.contains(['\0', '\r', '\n']) {
        return Err("a remote path must have 1 to 4096 bytes without a line break or NUL".into());
    }
    Ok(())
}

fn system_roots() -> RootCertStore {
    let mut roots = RootCertStore::empty();
    roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    roots
}

struct Session {
    ftp: AsyncRustlsFtpStream,
    mlsd: bool,
}

async fn open(
    host: &str,
    port: u16,
    security: FtpSecurity,
    roots: &RootCertStore,
    version: &'static SupportedProtocolVersion,
) -> Result<AsyncRustlsFtpStream, Failure> {
    let tcp = TcpStream::connect((host, port))
        .await
        .map_err(|error| Failure::Lost(error.to_string()))?;
    if security == FtpSecurity::Disable {
        return Ok(AsyncRustlsFtpStream::connect_with_stream(tcp).await?);
    }
    // One configuration for all channels: servers may require the data channels to resume the
    // TLS session of the control channel.
    let config = rustls::ClientConfig::builder_with_provider(
        rustls::crypto::aws_lc_rs::default_provider().into(),
    )
    .with_protocol_versions(&[version])
    .expect("supported TLS version")
    .with_root_certificates(roots.clone())
    .with_no_client_auth();
    let tls = AsyncRustlsConnector::from(tokio_rustls::TlsConnector::from(Arc::new(config)));
    let unprotected = |error: FtpError| match Failure::from(error) {
        Failure::Refused(reply) => Failure::Refused(format!(
            "the server refused to encrypt commands and files, so no password was sent; {reply}"
        )),
        lost => lost,
    };
    if security == FtpSecurity::Explicit {
        // Also requests protection of the data channels.
        return AsyncRustlsFtpStream::connect_with_stream(tcp)
            .await?
            .into_secure(tls, host)
            .await
            .map_err(unprotected);
    }
    let mut ftp = AsyncRustlsFtpStream::connect_secure_implicit_with_stream(tcp, tls, host).await?;
    for command in ["PBSZ 0", "PROT P"] {
        ftp.custom_command(command, &[Status::CommandOk])
            .await
            .map_err(unprotected)?;
    }
    Ok(ftp)
}

async fn connect(credential: &Resolved, roots: &RootCertStore) -> Result<Session, String> {
    let host = super::field(credential, "host")?;
    let user = super::field(credential, "username")?;
    let password = credential.secrets.get("password").unwrap_or_default();
    let security = FtpSecurity::parse(credential.public.get("tls").map(String::as_str))
        .map_err(|error| error.to_string())?;
    let default = if security == FtpSecurity::Implicit {
        990
    } else {
        21
    };
    let port = super::port(credential, default)?;
    let signed_in = async {
        // A TLS 1.2 session can be resumed for every transfer. TLS 1.3 tickets are single-use, and
        // some servers accept only the few issued on the control channel.
        let mut ftp = match open(host, port, security, roots, &version::TLS12).await {
            Err(Failure::Lost(error)) if error.contains("ProtocolVersion") => {
                open(host, port, security, roots, &version::TLS13).await?
            }
            result => result?,
        };
        // Use the control connection's address, whatever the server announces.
        ftp.set_passive_nat_workaround(true);
        let peer = ftp.get_ref().await.peer_addr();
        if peer.is_ok_and(|peer| peer.is_ipv6()) {
            ftp.set_mode(Mode::ExtendedPassive);
        }
        ftp.login(user, password).await?;
        ftp.transfer_type(FileType::Binary).await?;
        match ftp
            .custom_command("OPTS UTF8 ON", &[Status::CommandOk])
            .await
        {
            Ok(_) | Err(FtpError::UnexpectedResponse(_)) => {}
            Err(error) => return Err(error.into()),
        }
        Ok(ftp)
    };
    let ftp = tokio::time::timeout(super::TIMEOUT, signed_in)
        .await
        .map_err(|_| "FTP connection timed out")?
        .map_err(|error: Failure| format!("FTP connection failed: {}", error.message()))?;
    Ok(Session { ftp, mlsd: true })
}

fn read(data: &mut Transfer) -> impl Stream<Item = Result<Bytes, String>> + '_ {
    futures_util::stream::try_unfold(data, |data| async move {
        let mut buffer = BytesMut::with_capacity(CHUNK);
        while buffer.len() < CHUNK {
            let count = tokio::time::timeout(IDLE, data.read_buf(&mut buffer))
                .await
                .map_err(|_| "the server stopped sending data".to_string())?
                .map_err(|error| format!("the transfer ended early: {error}"))?;
            if count == 0 {
                break;
            }
        }
        Ok((!buffer.is_empty()).then(|| (buffer.freeze(), data)))
    })
}

impl Session {
    async fn download(
        &mut self,
        pool: &PgPool,
        tenant: Uuid,
        run: Uuid,
        path: &str,
    ) -> Result<binary::Reference, Failure> {
        let mut data = timed(self.ftp.retr_as_stream(path)).await?;
        let mut tx = pool.begin().await.map_err(refused)?;
        let saved = binary::write_in(&mut tx, tenant, run, read(&mut data)).await;
        // Only the final reply tells whether the server sent the whole file.
        let finished = timed(data.finish()).await;
        match (saved, finished) {
            (Ok(saved), Ok(())) => {
                tx.commit().await.map_err(refused)?;
                Ok(saved)
            }
            (Err(error), Ok(()) | Err(Failure::Refused(_))) => Err(refused(error)),
            (_, Err(error)) => Err(error),
        }
    }

    async fn upload(
        &mut self,
        pool: &PgPool,
        tenant: Uuid,
        id: Uuid,
        path: &str,
        direct: bool,
    ) -> Result<i64, Failure> {
        let size = binary::size(pool, tenant, id)
            .await
            .map_err(refused)?
            .ok_or_else(|| refused("binary object not found"))?;
        let name = if direct {
            path.to_owned()
        } else {
            format!("{path}.wormation-{}", Uuid::new_v4())
        };
        let mut data = timed(self.ftp.put_with_stream(&name)).await?;
        let sent = async {
            let mut source = binary::chunks(pool, tenant, id);
            let mut copied = 0;
            while let Some(bytes) = source.try_next().await.map_err(|e| e.to_string())? {
                copied += bytes.len() as i64;
                tokio::time::timeout(IDLE, data.write_all(&bytes))
                    .await
                    .map_err(|_| "the server stopped accepting data".to_string())?
                    .map_err(|error| format!("the transfer ended early: {error}"))?;
            }
            if copied != size {
                return Err("binary object disappeared during transfer".into());
            }
            Ok(())
        }
        .await;
        let stored = match sent {
            Ok(()) => timed(data.finish()).await.map_err(Failure::message),
            Err(error) => {
                drop(data);
                Err(error)
            }
        };
        let failed = match stored {
            Ok(()) if direct => return Ok(size),
            Ok(()) => match timed(self.ftp.rename(name.as_str(), path)).await {
                Ok(()) => return Ok(size),
                Err(Failure::Refused(error)) => error,
                lost => {
                    return lost.map(|()| size).map_err(|error| {
                        error.unknown("the file may already have its final name")
                    });
                }
            },
            Err(error) => error,
        };
        // The next command also shows whether the connection survived.
        let (cleaned, remains) = if direct {
            (
                timed(self.ftp.noop()).await,
                "a partial file may remain at the target",
            )
        } else {
            (
                timed(self.ftp.rm(&name)).await,
                "the temporary file may remain",
            )
        };
        Err(match cleaned {
            Err(Failure::Lost(_)) => Failure::Lost(format!("{failed}; {remains}")),
            Err(Failure::Refused(_)) => Failure::Refused(format!("{failed}; {remains}")),
            Ok(()) if direct => Failure::Refused(format!("{failed}; {remains}")),
            Ok(()) => Failure::Refused(failed),
        })
    }

    async fn lines(&mut self, command: String) -> Result<Result<String, Response>, Failure> {
        const OPEN: &[Status] = &[Status::AboutToSend, Status::AlreadyOpen];
        let opened = tokio::time::timeout(IDLE, self.ftp.custom_data_command(command, OPEN))
            .await
            .map_err(|_| Failure::Lost("the FTP server did not respond in time".into()))?;
        let mut data = match opened {
            Ok((_, data)) => data,
            Err(FtpError::UnexpectedResponse(response))
                if response.status != Status::NotAvailable =>
            {
                return Ok(Err(response));
            }
            Err(error) => return Err(error.into()),
        };
        let received = async {
            let mut listing = Vec::new();
            let chunks = read(&mut data);
            futures_util::pin_mut!(chunks);
            while let Some(chunk) = chunks.try_next().await? {
                if listing.len() + chunk.len() > MAX_LISTING {
                    return Err("the folder listing exceeds 8 MiB".to_string());
                }
                listing.extend_from_slice(&chunk);
            }
            Ok(listing)
        }
        .await;
        let finished = timed(data.finish()).await;
        match (received, finished) {
            (Ok(listing), Ok(())) => String::from_utf8(listing)
                .map(Ok)
                .map_err(|_| refused("the folder contains a file name that is not valid UTF-8")),
            (Err(error), Ok(()) | Err(Failure::Refused(_))) => Err(refused(error)),
            (_, Err(error)) => Err(error),
        }
    }

    async fn list(&mut self, folder: &str) -> Result<Vec<list::Entry>, Failure> {
        if self.mlsd {
            let command = match folder {
                "" | "." => "MLSD".into(),
                folder => format!("MLSD {folder}"),
            };
            match self.lines(command).await? {
                Ok(text) => return list::parse(&text, true).map_err(refused),
                Err(response)
                    if matches!(
                        response.status,
                        Status::BadCommand
                            | Status::BadArguments
                            | Status::NotImplemented
                            | Status::NotImplementedParameter
                    ) =>
                {
                    self.mlsd = false;
                }
                Err(response) => return Err(Failure::Refused(reply(&response))),
            }
        }
        // Servers disagree on how `LIST` treats spaces and options in a path, so enter the folder.
        let home = timed(self.ftp.pwd()).await?;
        if !matches!(folder, "" | ".") {
            timed(self.ftp.cwd(folder)).await?;
        }
        let listed = self.lines("LIST".into()).await?;
        timed(self.ftp.cwd(&home))
            .await
            .map_err(|error| Failure::Lost(error.message()))?;
        let text = listed.map_err(|response| Failure::Refused(reply(&response)))?;
        list::parse(&text, false).map_err(refused)
    }

    async fn close(mut self) {
        let _ = tokio::time::timeout(Duration::from_secs(2), self.ftp.quit()).await;
    }
}

pub async fn test(credential: &Resolved) -> Result<(), String> {
    let mut session = connect(credential, &system_roots()).await?;
    timed(session.ftp.pwd()).await.map_err(Failure::message)?;
    session.close().await;
    Ok(())
}

/// Folders and, on request, files for the editor's path picker.
pub async fn browse(
    credential: &Resolved,
    path: &str,
    include_files: bool,
) -> Result<Listing, &'static str> {
    const FAILED: &str = "Cannot list directory. Check access, or enter a path manually.";
    let mut session = connect(credential, &system_roots())
        .await
        .map_err(|_| "Check the FTP credential and its security mode.")?;
    if !path.is_empty() {
        check_path(path).map_err(|_| FAILED)?;
        timed(session.ftp.cwd(path)).await.map_err(|_| FAILED)?;
    }
    let current = timed(session.ftp.pwd()).await.map_err(|_| FAILED)?;
    let entries = session.list("").await.map_err(|_| FAILED)?;
    session.close().await;
    let (current, ancestors) = super::sftp::ancestors(&current).ok_or(FAILED)?;
    if entries.len() > 1000 {
        return Err("More than 1,000 entries. Enter the path manually.");
    }
    let named = |kind: &str| {
        let mut paths: Vec<_> = entries
            .iter()
            .filter(|entry| entry.kind == kind)
            .map(|entry| list::join(&current, &entry.name))
            .collect();
        paths.sort();
        paths
    };
    Ok(Listing {
        directories: named("directory"),
        files: include_files.then(|| named("file")),
        ancestors,
        path: current,
    })
}

const OPERATIONS: [&str; 5] = ["download", "upload", "list", "rename", "delete"];

fn operation(config: &Value) -> &str {
    config["operation"].as_str().unwrap_or("download")
}

impl Ftp {
    async fn run(
        &self,
        session: &mut Session,
        config: &Value,
        scope: &Scope<'_>,
        (tenant, run): (Uuid, Uuid),
    ) -> Result<Vec<Value>, Failure> {
        let text = |name: &str, default: &str| {
            render_string(config[name].as_str().unwrap_or(default), scope).map_err(refused)
        };
        let path = text("path", "")?;
        check_path(&path).map_err(refused)?;
        let item = match operation(config) {
            "download" => {
                let saved = session.download(&self.0, tenant, run, &path).await?;
                json!({"path": path, "binary": saved})
            }
            "upload" => {
                let id = text("binaryId", "{{ $json.binary.id }}")?
                    .parse()
                    .map_err(|_| refused("binary object reference is invalid"))?;
                let direct = config["direct"] == true;
                let size = session.upload(&self.0, tenant, id, &path, direct).await?;
                json!({"path": path, "size": size})
            }
            "list" => {
                let entries = session.list(&path).await?;
                return Ok(entries
                    .into_iter()
                    .map(|entry| entry.output(&path))
                    .collect());
            }
            "rename" => {
                let target = text("newPath", "")?;
                check_path(&target).map_err(refused)?;
                timed(session.ftp.rename(&path, &target))
                    .await
                    .map_err(|error| error.unknown("the file may already have been renamed"))?;
                json!({"path": path, "newPath": target})
            }
            "delete" => {
                timed(session.ftp.rm(&path))
                    .await
                    .map_err(|error| error.unknown("the file may already have been deleted"))?;
                json!({"path": path, "deleted": true})
            }
            _ => return Err(refused("select an FTP operation")),
        };
        Ok(vec![item])
    }

    async fn execute_with(
        &self,
        mut ctx: NodeContext<'_>,
        roots: &RootCertStore,
    ) -> Result<NodeResult, NodeError> {
        self.check_config(ctx.config).map_err(NodeError::Config)?;
        let tenant = ctx
            .run
            .tenant_id
            .ok_or_else(|| NodeError::Execution("tenant required".into()))?;
        let run = ctx
            .run
            .run_id
            .parse()
            .map_err(|_| NodeError::Execution("execution ID required".into()))?;
        let items = ctx.take_main();
        let mut output = Vec::new();
        let mut errors = Vec::new();
        if items.is_empty() {
            return Ok(NodeResult::main(output));
        }
        let credential = super::credential(&ctx, "ftp").await?;
        let mut session = Some(
            connect(&credential, roots)
                .await
                .map_err(|error| NodeError::Execution(credential.secrets.redact(&error)))?,
        );
        let mut sources = ctx.output_sources();
        let scope = ctx.scope();
        for (index, item) in items.iter().enumerate() {
            let result = match &mut session {
                Some(session) => {
                    let scope = scope.item(item, &items, index);
                    self.run(session, ctx.config, &scope, (tenant, run)).await
                }
                None => Err(refused(
                    "not attempted, because the FTP connection was lost at an earlier item",
                )),
            };
            match result {
                Ok(results) => {
                    for result in results {
                        sources.record("main", (0, index), None);
                        output.push(result);
                    }
                }
                Err(error) => {
                    if matches!(error, Failure::Lost(_)) {
                        session = None;
                    }
                    let error = credential.secrets.redact(&error.message());
                    ctx.item_error(&mut errors, index, item, error)?;
                }
            }
        }
        if let Some(session) = session {
            session.close().await;
        }
        ctx.record_sources(sources);
        Ok(NodeResult::with_errors(
            PortItems::from([("main".into(), output)]),
            errors,
        ))
    }
}

#[async_trait]
impl Node for Ftp {
    fn descriptor(&self) -> NodeDescriptor {
        NodeDescriptor {
            kind: "integration.ftp".into(),
            display_name: "FTP / FTPS".into(),
            category: "Integrations".into(),
            description: "Transfer, list, rename and delete files on an FTP or FTPS server.".into(),
            icon: "folder-sync".into(),
            inputs: vec!["main".into()],
            outputs: vec!["main".into()],
            dynamic_outputs: false,
            trigger: false,
            config_schema: json!({"fields":[
                {"name":"credential","label":"FTP / FTPS credential","type":"credential","required":true},
                {"name":"operation","label":"Operation","type":"select","default":"download",
                 "options":[{"value":"download","label":"Download"},{"value":"upload","label":"Upload"},
                            {"value":"list","label":"List folder"},{"value":"rename","label":"Rename or move"},
                            {"value":"delete","label":"Delete file"}]},
                {"name":"path","label":"Remote path","type":"string","expression":true,"required":true},
                {"name":"newPath","label":"New path","type":"string","expression":true,"required":true,
                 "description":"Include the file name. The server decides whether an existing file is replaced.",
                 "showIf":{"operation":["rename"]}},
                {"name":"binaryId","label":"Binary object ID","type":"string","expression":true,"default":"{{ $json.binary.id }}",
                 "showIf":{"operation":["upload"]}},
                {"name":"direct","label":"Upload directly","type":"boolean","default":false,
                 "description":"For servers that forbid renaming. Others may see a partial file during the upload or after a failure.",
                 "showIf":{"operation":["upload"]}}
            ]}),
            credentials: &[CredentialField {
                field: "credential",
                types: &["ftp"],
                required: true,
            }],
        }
    }

    fn check_config(&self, config: &Value) -> Result<(), String> {
        if !OPERATIONS.contains(&operation(config)) {
            return Err("select an FTP operation".into());
        }
        Ok(())
    }

    async fn execute(&self, ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        self.execute_with(ctx, &system_roots()).await
    }
}
