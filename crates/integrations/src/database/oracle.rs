//! The beta driver can block in both connect and Drop. Each session runs
//! synchronously in a disposable copy of the worker, with private pipes.
use super::*;
use serde::{Deserialize, Serialize};
use std::{
    io::{BufRead, Write},
    process::Stdio,
    time::Instant,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdout, Command},
    sync::{Semaphore, SemaphorePermit},
};
use wormation_db::credential_jobs::{DatabaseCatalogRequest, DatabaseColumn};

mod driver;
mod statements;
pub(super) use statements::{Columns, Kind, bind, columns, sql, write};

static SESSIONS: Semaphore = Semaphore::const_new(8);
const CHILD: &str = "--wormation-oracle-session";
const FAILED: &str = "Oracle session ended unexpectedly";
type Entries = Vec<(String, Option<DatabaseColumn>)>;

#[derive(Serialize, Deserialize)]
struct Login {
    descriptor: String,
    username: String,
    password: String,
    wallet: Option<std::path::PathBuf>,
}

impl Login {
    fn new(credential: &Resolved, wallet: Option<std::path::PathBuf>) -> Result<Self, String> {
        let field = |key| {
            let value = crate::field(credential, key)?;
            wormation_credentials::descriptor::validate_oracle_field(key, value)
                .map_err(|e| e.to_string())?;
            Ok::<_, String>(value)
        };
        let host = field("host")?;
        let service = field("serviceName")?;
        let (protocol, port) = if wallet.is_some() {
            ("TCPS", 2484)
        } else {
            ("TCP", 1521)
        };
        let port = crate::port(credential, port)?;
        Ok(Self {
            descriptor: format!(
                "(DESCRIPTION=(ADDRESS=(PROTOCOL={protocol})(HOST={host})(PORT={port}))(CONNECT_DATA=(SERVICE_NAME={service})))"
            ),
            username: field("username")?.into(),
            password: credential
                .secrets
                .get("password")
                .ok_or("database password is missing")?
                .into(),
            wallet,
        })
    }
}

#[derive(Serialize, Deserialize)]
struct ResultPage {
    rows: Vec<Value>,
    nested: usize,
    more: bool,
}

pub(super) struct Connection {
    child: Child,
    replies: Lines<BufReader<ChildStdout>>,
    _permit: SemaphorePermit<'static>,
}

pub(super) async fn connect(credential: &Resolved) -> Result<Box<Connection>, String> {
    // Keep the preview inert until the operator explicitly opts in. The beta
    // follows listener redirects before we can check the final protocol.
    #[cfg(not(test))]
    if std::env::var("WORMATION_ENABLE_ORACLE_PREVIEW").as_deref() != Ok("true") {
        return Err("Oracle preview is disabled. Use only a trusted direct listener and set WORMATION_ENABLE_ORACLE_PREVIEW=true on the worker for local testing.".into());
    }
    let permit = SESSIONS.acquire().await.map_err(|_| FAILED)?;
    // The parent owns cleanup even if the child dies in the handshake.
    let wallet = crate::tls(credential)?
        .then(tempfile::tempdir)
        .transpose()
        .map_err(|_| "cannot create Oracle trust directory")?;
    let login = Login::new(credential, wallet.as_ref().map(|dir| dir.path().to_owned()))?;
    let mut command = Command::new(std::env::current_exe().map_err(|_| FAILED)?);
    command.env_clear();
    for key in ["SSL_CERT_FILE", "SSL_CERT_DIR", "SYSTEMROOT"] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    #[cfg(not(test))]
    command.arg(CHILD);
    #[cfg(test)]
    command
        .args([
            "--exact",
            "database::oracle::session_process",
            "--nocapture",
        ])
        .env("ORACLE_TEST_CHILD", "1");
    #[cfg(test)]
    if let Some(ca) = credential.public.get("testCA") {
        command.env("SSL_CERT_FILE", ca);
    }
    let mut child = command
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "cannot start Oracle session")?;
    let replies = BufReader::new(child.stdout.take().ok_or(FAILED)?).lines();
    let mut conn = Box::new(Connection {
        child,
        replies,
        _permit: permit,
    });
    conn.call::<()>(login).await?;
    Ok(conn)
}

impl Connection {
    async fn call<T: serde::de::DeserializeOwned>(
        &mut self,
        message: impl Serialize,
    ) -> Result<T, String> {
        let mut bytes = serde_json::to_vec(&message).map_err(|_| FAILED)?;
        bytes.push(b'\n');
        self.child
            .stdin
            .as_mut()
            .ok_or(FAILED)?
            .write_all(&bytes)
            .await
            .map_err(|_| FAILED)?;
        loop {
            let line = self
                .replies
                .next_line()
                .await
                .map_err(|_| FAILED)?
                .ok_or(FAILED)?;
            // The test executable also writes libtest's banner to stdout.
            if let Some(reply) = line.strip_prefix("oracle:") {
                return serde_json::from_str::<Result<T, String>>(reply).map_err(|_| FAILED)?;
            }
        }
    }

    pub(super) async fn commit(&mut self) -> Result<(), String> {
        self.call::<()>(Request::<&Statement>::Commit).await
    }

    pub(super) async fn invoke(
        &mut self,
        statement: &Statement,
        output: &mut Output,
        response: Response,
    ) -> Result<bool, String> {
        let page: ResultPage = self
            .call(Request::Execute(Run {
                statement,
                response,
                bytes: output.bytes,
                used: output.rows.len() + output.nested,
            }))
            .await?;
        output.nested += page.nested;
        for row in page.rows {
            output.push(row)?;
        }
        Ok(page.more)
    }

    async fn lookup(&mut self, sql: &str, params: Vec<Value>) -> Result<Vec<Value>, String> {
        let mut output = Output::default();
        self.invoke(
            &Statement {
                oracle: Kind::Sql,
                sql: sql.into(),
                params,
                rows: true,
                modern: true,
                legacy_pg_rows: false,
                page_limit: None,
            },
            &mut output,
            Response::Normal,
        )
        .await?;
        Ok(output.rows)
    }
}

#[derive(Serialize, Deserialize)]
struct Run<S> {
    statement: S,
    response: Response,
    bytes: usize,
    used: usize,
}

#[derive(Serialize, Deserialize)]
enum Request<S> {
    Execute(Run<S>),
    Commit,
}

fn reply<T: Serialize>(result: Result<T, String>) -> Result<(), ()> {
    let mut out = std::io::stdout().lock();
    out.write_all(b"oracle:").map_err(|_| ())?;
    serde_json::to_writer(&mut out, &result).map_err(|_| ())?;
    writeln!(out).and_then(|_| out.flush()).map_err(|_| ())?;
    result.map(|_| ()).map_err(|_| ())
}

fn session() -> Result<(), ()> {
    let mut lines = std::io::stdin().lock().lines();
    let login = serde_json::from_str(&lines.next().ok_or(())?.map_err(|_| ())?).map_err(|_| ())?;
    // Also bound orphaned sessions if the worker itself is killed.
    std::thread::spawn(|| {
        std::thread::sleep(crate::TIMEOUT);
        std::process::exit(1)
    });
    let db = match driver::Session::open(login) {
        Ok(db) => db,
        Err(e) => return reply::<()>(Err(e)),
    };
    reply(Ok(()))?;
    for line in lines {
        match serde_json::from_str::<Request<Statement>>(&line.map_err(|_| ())?).map_err(|_| ())? {
            Request::Commit => return reply(db.commit()),
            Request::Execute(run) => reply(db.execute(run))?,
        }
    }
    Err(())
}

/// Dispatch before initializing logging, Tokio, configuration or worker services.
pub fn oracle_child() {
    if std::env::args_os().nth(1).is_some_and(|arg| arg == CHILD) {
        run_child()
    }
}

fn run_child() -> ! {
    std::panic::set_hook(Box::new(|_| std::process::exit(1)));
    std::process::exit(if session().is_ok() { 0 } else { 1 })
}

#[test]
fn session_process() {
    if std::env::var_os("ORACLE_TEST_CHILD").is_some() {
        run_child()
    }
}
