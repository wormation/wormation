//! A scripted server covers failures. Live tests need `WORMATION_TEST_FTP`, a list such as
//! `disable:2122,explicit:2121,implicit:2990` of servers on localhost with the user `test` and the
//! password `Pa55word-ftp`. TLS tests need `WORMATION_TEST_FTP_CERTS`, a folder with `ca.crt` and
//! a `server.crt` and `server.key` for `localhost`.
use std::{path::PathBuf, sync::Mutex};

use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWrite, BufReader},
    net::TcpListener,
};
use wormation_credentials::{CredentialResolver, ResolveError, SecretFields};
use wormation_db::{DEFAULT_TENANT_ID, flows, queue};
use wormation_nodes::{ItemError, RunInfo};

use super::*;

const PASSWORD: &str = "Pa55word-ftp";

fn credential(host: &str, port: u16, security: &str) -> Resolved {
    Resolved {
        kind: "ftp".into(),
        public: [
            ("host".into(), host.into()),
            ("port".into(), port.to_string()),
            ("username".into(), "test".into()),
            ("tls".into(), security.into()),
        ]
        .into(),
        secrets: SecretFields::from_strings([("password".into(), PASSWORD.into())].into()),
    }
}

struct Resolver(String, u16, String);

#[async_trait]
impl CredentialResolver for Resolver {
    async fn resolve(&self, _: Uuid) -> Result<Resolved, ResolveError> {
        Ok(credential(&self.0, self.1, &self.2))
    }
}

struct Certificates(PathBuf);

impl Certificates {
    fn find() -> Option<Self> {
        std::env::var("WORMATION_TEST_FTP_CERTS")
            .ok()
            .map(|path| Self(path.into()))
    }

    fn read(&self, name: &str) -> Vec<rustls::pki_types::CertificateDer<'static>> {
        use rustls::pki_types::{CertificateDer, pem::PemObject};
        CertificateDer::pem_file_iter(self.0.join(name))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    fn roots(&self) -> RootCertStore {
        let mut roots = RootCertStore::empty();
        roots.add_parsable_certificates(self.read("ca.crt"));
        roots
    }

    fn acceptor(&self, version: &'static SupportedProtocolVersion) -> tokio_rustls::TlsAcceptor {
        use rustls::pki_types::{PrivateKeyDer, pem::PemObject};
        let key = PrivateKeyDer::from_pem_file(self.0.join("server.key")).unwrap();
        let config = rustls::ServerConfig::builder_with_provider(
            rustls::crypto::aws_lc_rs::default_provider().into(),
        )
        .with_protocol_versions(&[version])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(self.read("server.crt"), key)
        .unwrap();
        Arc::new(config).into()
    }
}

/// How the scripted server deviates from one that works.
#[derive(Clone, Default)]
struct Script {
    tls: Option<tokio_rustls::TlsAcceptor>,
    refuse_protection: bool,
    /// `MLSD` is unknown without this.
    facts: Option<Vec<u8>>,
    list: Vec<u8>,
    file: Vec<u8>,
    /// Close the data channel without ending TLS.
    cut: bool,
    transfer_reply: Option<&'static str>,
    /// Close the control channel instead of answering this command.
    hang_up: Option<&'static str>,
    silent: Option<&'static str>,
}

trait Io: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Io for T {}

struct Server {
    port: u16,
    commands: Arc<Mutex<Vec<String>>>,
    received: Arc<Mutex<Vec<u8>>>,
}

impl Server {
    async fn start(script: Script) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = Self {
            port: listener.local_addr().unwrap().port(),
            commands: Default::default(),
            received: Default::default(),
        };
        let (commands, received) = (server.commands.clone(), server.received.clone());
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (script, commands, received) =
                    (script.clone(), commands.clone(), received.clone());
                tokio::spawn(serve(stream, script, commands, received));
            }
        });
        server
    }

    fn commands(&self) -> Vec<String> {
        self.commands.lock().unwrap().clone()
    }
}

async fn serve(
    stream: TcpStream,
    script: Script,
    commands: Arc<Mutex<Vec<String>>>,
    received: Arc<Mutex<Vec<u8>>>,
) -> Option<()> {
    let mut control = BufReader::new(Box::new(stream) as Box<dyn Io>);
    control.write_all(b"220 ready\r\n").await.ok()?;
    let mut passive = None;
    loop {
        let mut line = String::new();
        if control.read_line(&mut line).await.ok()? == 0 {
            return None;
        }
        let line = line.trim_end().to_string();
        commands.lock().unwrap().push(line.clone());
        let command = line.split(' ').next().unwrap();
        if script.hang_up == Some(command) {
            return None;
        }
        if script.silent == Some(command) {
            continue;
        }
        let reply = match command {
            "AUTH" => match &script.tls {
                None => "534 TLS is not available",
                Some(tls) => {
                    control.write_all(b"234 go ahead\r\n").await.ok()?;
                    let secured = tls.accept(control.into_inner()).await.ok()?;
                    control = BufReader::new(Box::new(secured));
                    continue;
                }
            },
            "PROT" if script.refuse_protection => "536 not supported",
            "USER" => "331 password, please",
            "PASS" => "230 welcome",
            "PWD" => "257 \"/home\"",
            "PASV" => {
                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let port = listener.local_addr().unwrap().port();
                passive = Some(listener);
                // An address that nobody may contact.
                let reply = format!("227 Passive (203,0,113,9,{},{})\r\n", port >> 8, port & 255);
                control.write_all(reply.as_bytes()).await.ok()?;
                continue;
            }
            "MLSD" if script.facts.is_none() => "500 unknown command",
            "RETR" | "STOR" | "LIST" | "MLSD" => {
                let (stream, _) = passive.take()?.accept().await.ok()?;
                control.write_all(b"150 here it comes\r\n").await.ok()?;
                let mut data: Box<dyn Io> = match &script.tls {
                    Some(tls) => Box::new(tls.accept(stream).await.ok()?),
                    None => Box::new(stream),
                };
                let content = match command {
                    "RETR" => &script.file,
                    "LIST" => &script.list,
                    "MLSD" => script.facts.as_ref()?,
                    _ => {
                        let mut buffer = Vec::new();
                        if script.cut {
                            data.read_u8().await.ok()?;
                        } else {
                            data.read_to_end(&mut buffer).await.ok()?;
                        }
                        *received.lock().unwrap() = buffer;
                        &Vec::new()
                    }
                };
                let _ = data.write_all(content).await;
                let _ = data.flush().await;
                if !script.cut {
                    let _ = data.shutdown().await;
                }
                drop(data);
                script.transfer_reply.unwrap_or("226 complete")
            }
            "RNFR" => "350 go on",
            "RNTO" | "DELE" | "CWD" => "250 done",
            "QUIT" => "221 bye",
            "OPTS" => "501 what?",
            _ => "200 fine",
        };
        control
            .write_all(format!("{reply}\r\n").as_bytes())
            .await
            .ok()?;
    }
}

fn unused_pool() -> PgPool {
    sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://unused@localhost/unused")
        .unwrap()
}

struct Runner {
    pool: PgPool,
    tenant: Uuid,
    run: Uuid,
    roots: RootCertStore,
    server: Resolver,
}

impl Runner {
    fn new(port: u16) -> Self {
        Self {
            pool: unused_pool(),
            tenant: DEFAULT_TENANT_ID,
            run: Uuid::new_v4(),
            roots: RootCertStore::empty(),
            server: Resolver("127.0.0.1".into(), port, "disable".into()),
        }
    }

    async fn with_store(pool: &PgPool) -> Self {
        let save = flows::Save {
            id: None,
            name: "FTP transfer",
            definition: &Default::default(),
            enabled: false,
            settings: None,
            credentials: &[],
            registrations: &[],
        };
        let flow = flows::save(pool, DEFAULT_TENANT_ID, save)
            .await
            .unwrap()
            .unwrap()
            .id;
        let start = queue::Start::new("manual", queue::RunMode::Manual);
        let run = queue::enqueue(pool, DEFAULT_TENANT_ID, flow, start, &json!({}), None)
            .await
            .unwrap()
            .unwrap();
        queue::claim_next(pool, "ftp-test").await.unwrap().unwrap();
        Self {
            pool: pool.clone(),
            run,
            ..Self::new(0)
        }
    }

    async fn store(&self, data: &[u8]) -> String {
        let chunks: Vec<_> = data
            .chunks(1024 * 1024)
            .map(|chunk| Ok(Bytes::copy_from_slice(chunk)))
            .collect();
        let source = futures_util::stream::iter(chunks);
        binary::write(&self.pool, self.tenant, self.run, source)
            .await
            .unwrap()
            .id
            .to_string()
    }

    async fn load(&self, id: &Value) -> Vec<u8> {
        let id = id.as_str().unwrap().parse().unwrap();
        binary::chunks(&self.pool, self.tenant, id)
            .try_collect::<Vec<_>>()
            .await
            .unwrap()
            .concat()
    }

    async fn objects(&self) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM binary_objects")
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    async fn execute(
        &self,
        config: Value,
        items: Vec<Value>,
        collect: bool,
    ) -> Result<(Vec<Value>, Vec<ItemError>), NodeError> {
        let mut config = config;
        config["credential"] = json!(Uuid::new_v4());
        let ctx = NodeContext {
            node_id: "ftp",
            config: &config,
            inputs: PortItems::from([("main".into(), items)]),
            run: RunInfo {
                timezone: Default::default(),
                run_id: &self.run.to_string(),
                tenant_id: Some(self.tenant),
                manual: false,
                input: &Value::Null,
                variables: &Value::Null,
            },
            resumed: false,
            credentials: &self.server,
            collect_item_errors: collect,
            cancellation: Default::default(),
            node_outputs: None,
            lineage: None,
            ai: None,
        };
        let result = Ftp(self.pool.clone())
            .execute_with(ctx, &self.roots)
            .await?;
        Ok(match result {
            NodeResult::Output(mut output) => (output.remove("main").unwrap(), Vec::new()),
            NodeResult::OutputWithErrors { mut output, errors } => {
                (output.remove("main").unwrap_or_default(), errors)
            }
            _ => panic!("unexpected result"),
        })
    }

    async fn one(&self, config: Value) -> Result<Vec<Value>, String> {
        self.execute(config, vec![json!({})], false)
            .await
            .map(|(output, _)| output)
            .map_err(|error| error.to_string())
    }
}

#[tokio::test]
async fn nothing_is_sent_to_a_server_that_refuses_encryption() {
    let server = Server::start(Script::default()).await;
    let error = test(&credential("localhost", server.port, ""))
        .await
        .unwrap_err();
    assert!(error.contains("534 TLS is not available"), "{error}");
    assert_eq!(server.commands(), ["AUTH TLS"]);

    let Some(certificates) = Certificates::find() else {
        return;
    };
    let script = Script {
        tls: Some(certificates.acceptor(&version::TLS12)),
        refuse_protection: true,
        ..Default::default()
    };
    let server = Server::start(script).await;
    let login = credential("localhost", server.port, "explicit");
    let error = connect(&login, &certificates.roots()).await.err().unwrap();
    assert!(error.contains("no password was sent"), "{error}");
    assert_eq!(server.commands(), ["AUTH TLS", "PBSZ 0", "PROT P"]);

    // An unknown authority, and a certificate for another name.
    for (host, roots) in [
        ("localhost", RootCertStore::empty()),
        ("127.0.0.1", certificates.roots()),
    ] {
        let server = Server::start(Script {
            tls: Some(certificates.acceptor(&version::TLS12)),
            ..Default::default()
        })
        .await;
        let login = credential(host, server.port, "explicit");
        let error = connect(&login, &roots).await.err().unwrap();
        assert!(error.contains("TLS failed"), "{error}");
        assert_eq!(server.commands(), ["AUTH TLS"]);
    }
}

#[tokio::test]
async fn servers_that_require_tls_1_3_work() {
    let Some(certificates) = Certificates::find() else {
        return;
    };
    let script = Script {
        tls: Some(certificates.acceptor(&version::TLS13)),
        facts: Some(b"type=file;size=1; a\r\n".into()),
        ..Default::default()
    };
    let server = Server::start(script).await;
    let login = credential("localhost", server.port, "explicit");
    let mut session = connect(&login, &certificates.roots()).await.unwrap();
    assert_eq!(session.list("/in").await.unwrap().len(), 1);
}

#[tokio::test]
async fn data_channels_use_the_control_address_and_lists_fall_back() {
    let script = Script {
        list: "-rw-r--r-- 1 a a 5 Dec 23 16:02 Bestellung März.csv\r\n".into(),
        ..Default::default()
    };
    let server = Server::start(script).await;
    let runner = Runner::new(server.port);
    let config = json!({"operation": "list", "path": "{{ $json.folder }}"});
    let items = vec![json!({"folder": "/in box"}), json!({"folder": "."})];
    let (output, _) = runner.execute(config, items, false).await.unwrap();
    let entry = |path: &str| {
        json!({"path": path, "name": "Bestellung März.csv", "type": "file", "size": 5,
            "modifiedAt": null})
    };
    assert_eq!(
        output,
        [
            entry("/in box/Bestellung März.csv"),
            entry("Bestellung März.csv")
        ]
    );
    let commands = server.commands();
    let sent = |command: &str| commands.iter().filter(|sent| *sent == command).count();
    assert_eq!(sent("MLSD /in box"), 1);
    assert_eq!(sent("LIST"), 2);
    assert_eq!((sent("CWD /in box"), sent("CWD /home")), (1, 2));
}

#[tokio::test]
async fn listings_are_complete_or_fail() {
    let oversized = b"type=file; a\r\n".repeat(MAX_LISTING / 14 + 1);
    let many = b"type=file; a\r\n".repeat(10_001);
    for (script, expected) in [
        (
            Script {
                facts: Some(oversized),
                ..Default::default()
            },
            "exceeds 8 MiB",
        ),
        (
            Script {
                facts: Some(many),
                ..Default::default()
            },
            "more than 10,000 entries",
        ),
        (
            Script {
                facts: Some(b"type=file; M\xe4rz.csv\r\n".into()),
                ..Default::default()
            },
            "not valid UTF-8",
        ),
        (
            Script {
                facts: Some(b"type=file; a\r\n".into()),
                transfer_reply: Some("451 disk error"),
                ..Default::default()
            },
            "451 disk error",
        ),
    ] {
        let server = Server::start(script).await;
        let runner = Runner::new(server.port);
        let config = json!({"operation": "list", "path": "/"});
        let items = vec![json!({}), json!({})];
        let (output, errors) = runner.execute(config, items, true).await.unwrap();
        assert!(output.is_empty());
        // The connection survives, so both items report the same cause.
        for error in &errors {
            assert!(error.error.contains(expected), "{}", error.error);
        }
        assert_eq!(errors.len(), 2);
    }
}

#[tokio::test]
async fn unsafe_paths_and_unknown_operations_send_no_command() {
    let server = Server::start(Script::default()).await;
    let runner = Runner::new(server.port);
    for path in ["", "a\r\nDELE b", "a\nb", "a\0", &"a".repeat(4097)] {
        for config in [
            json!({"operation": "delete", "path": path}),
            json!({"operation": "rename", "path": "a", "newPath": path}),
        ] {
            let error = runner.one(config).await.unwrap_err();
            assert!(error.contains("1 to 4096 bytes"), "{error}");
        }
    }
    let error = runner
        .one(json!({"operation": "chmod", "path": "a"}))
        .await
        .unwrap_err();
    assert!(error.contains("select an FTP operation"), "{error}");
    let commands = server.commands();
    assert!(
        commands
            .iter()
            .all(|sent| !sent.starts_with("DELE") && !sent.starts_with("RNFR")),
        "{commands:?}"
    );
    // No items, no connection.
    let before = commands.len();
    let config = json!({"operation": "delete", "path": "a"});
    runner.execute(config, Vec::new(), false).await.unwrap();
    assert_eq!(server.commands().len(), before);
}

#[tokio::test]
async fn a_lost_reply_is_an_unknown_outcome_and_ends_the_connection() {
    for (operation, script, expected) in [
        (
            "rename",
            Script {
                hang_up: Some("RNTO"),
                ..Default::default()
            },
            "may already have been renamed",
        ),
        (
            "delete",
            Script {
                silent: Some("DELE"),
                ..Default::default()
            },
            "may already have been deleted",
        ),
    ] {
        let server = Server::start(script).await;
        let runner = Runner::new(server.port);
        let config = json!({"operation": operation, "path": "a", "newPath": "b"});
        let items = vec![json!({}), json!({})];
        let (output, errors) = runner.execute(config, items, true).await.unwrap();
        assert!(output.is_empty());
        assert!(errors[0].error.contains(expected), "{}", errors[0].error);
        assert!(errors[1].error.contains("not attempted"));
    }
}

#[tokio::test]
async fn the_picker_lists_folders_and_files() {
    let script = Script {
        facts: Some(
            b"type=dir; b\r\ntype=file; c.csv\r\ntype=dir; a\r\ntype=OS.unix=slink; d\r\n".into(),
        ),
        ..Default::default()
    };
    let server = Server::start(script).await;
    let login = credential("127.0.0.1", server.port, "disable");
    let listing = browse(&login, "/home", true).await.unwrap();
    assert_eq!(listing.path, "/home");
    assert_eq!(listing.ancestors, ["/"]);
    assert_eq!(listing.directories, ["/home/a", "/home/b"]);
    assert_eq!(listing.files.unwrap(), ["/home/c.csv"]);
    let folders = browse(&login, "", false).await.unwrap();
    assert!(folders.files.is_none());
    assert!(browse(&login, "a\r\nDELE b", false).await.is_err());
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn interrupted_transfers_fail(pool: PgPool) {
    let mut runner = Runner::with_store(&pool).await;
    let id = runner.store(&vec![7; 4 * 1024 * 1024]).await;
    let objects = runner.objects().await;

    let download = json!({"path": "a"});
    for (script, expected) in [
        (
            Script {
                transfer_reply: Some("426 aborted"),
                ..Default::default()
            },
            "426 aborted",
        ),
        (
            Script {
                hang_up: Some("RETR"),
                ..Default::default()
            },
            "connection closed",
        ),
        (
            Script {
                file: vec![0; binary::MAX_BYTES as usize + 1],
                ..Default::default()
            },
            "limited to 64 MiB",
        ),
    ] {
        let server = Server::start(script).await;
        runner.server.1 = server.port;
        let error = runner.one(download.clone()).await.unwrap_err();
        assert!(error.contains(expected), "{error}");
        assert_eq!(runner.objects().await, objects);
    }

    let upload = json!({"operation": "upload", "path": "a", "binaryId": id});
    let server = Server::start(Script {
        cut: true,
        transfer_reply: Some("452 disk full"),
        ..Default::default()
    })
    .await;
    runner.server.1 = server.port;
    runner.one(upload.clone()).await.unwrap_err();
    let commands = server.commands();
    let stored = commands
        .iter()
        .find_map(|sent| sent.strip_prefix("STOR "))
        .unwrap();
    assert!(stored.starts_with("a.wormation-"));
    assert!(commands.contains(&format!("DELE {stored}")));
    assert!(!commands.iter().any(|sent| sent.starts_with("RNFR")));

    let server = Server::start(Script {
        hang_up: Some("RNTO"),
        ..Default::default()
    })
    .await;
    runner.server.1 = server.port;
    let error = runner.one(upload.clone()).await.unwrap_err();
    assert!(error.contains("may already have its final name"), "{error}");
    assert_eq!(server.received.lock().unwrap().len(), 4 * 1024 * 1024);

    let server = Server::start(Script {
        transfer_reply: Some("552 quota exceeded"),
        ..Default::default()
    })
    .await;
    runner.server.1 = server.port;
    let mut direct = upload.clone();
    direct["direct"] = json!(true);
    let error = runner.one(direct).await.unwrap_err();
    assert!(error.contains("552 quota exceeded"), "{error}");
    assert!(error.contains("partial file may remain"), "{error}");
    assert!(server.commands().contains(&"STOR a".into()));

    // Another tenant's file does not exist, and no item error hides a later success.
    let server = Server::start(Script::default()).await;
    runner.server.1 = server.port;
    let items = vec![
        json!({"id": Uuid::new_v4()}),
        json!({"id": "x"}),
        json!({"id": id}),
    ];
    let config = json!({"operation": "upload", "path": "a", "binaryId": "{{ $json.id }}"});
    let (output, errors) = runner.execute(config, items, true).await.unwrap();
    assert_eq!(output, [json!({"path": "a", "size": 4 * 1024 * 1024})]);
    assert_eq!(errors.len(), 2);
    runner.tenant = Uuid::new_v4();
    let error = runner.one(upload).await.unwrap_err();
    assert!(error.contains("binary object not found"), "{error}");
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db); WORMATION_TEST_FTP_CERTS enables it"]
async fn a_download_cut_inside_tls_fails(pool: PgPool) {
    let Some(certificates) = Certificates::find() else {
        return;
    };
    let mut runner = Runner::with_store(&pool).await;
    runner.roots = certificates.roots();
    for (cut, succeeds) in [(false, true), (true, false)] {
        let script = Script {
            tls: Some(certificates.acceptor(&version::TLS12)),
            file: vec![1; 100_000],
            cut,
            ..Default::default()
        };
        let server = Server::start(script).await;
        runner.server = Resolver("localhost".into(), server.port, "explicit".into());
        let result = runner.one(json!({"path": "a"})).await;
        assert_eq!(result.is_ok(), succeeds, "{result:?}");
        assert_eq!(runner.objects().await, 1);
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db); WORMATION_TEST_FTP enables it"]
async fn files_round_trip_through_real_servers(pool: PgPool) {
    let Ok(servers) = std::env::var("WORMATION_TEST_FTP") else {
        return;
    };
    let mut runner = Runner::with_store(&pool).await;
    if let Some(certificates) = Certificates::find() {
        runner.roots = certificates.roots();
    }
    let large: Vec<u8> = (0..binary::MAX_BYTES as u32)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8)
        .collect();
    let files = [Vec::new(), "Umlaute: äöü\r\n\n".into(), large];
    let mut ids = Vec::new();
    for file in &files {
        ids.push(runner.store(file).await);
    }
    for server in servers.split(',') {
        let (security, port) = server.split_once(':').unwrap();
        runner.server = Resolver("localhost".into(), port.parse().unwrap(), security.into());
        let folder = format!("wormation test {}", Uuid::new_v4().simple());
        let login = credential("localhost", runner.server.1, security);
        let mut session = connect(&login, &runner.roots).await.unwrap();
        session.ftp.mkdir(folder.as_str()).await.unwrap();

        // Enough transfers to run out of single-use session tickets.
        let mut items = Vec::new();
        for index in 0..12 {
            let path = format!("{folder}/Bestellung März {index}.bin");
            items.push(json!({"path": path, "id": ids[if index < 3 { index } else { 1 }]}));
        }
        for direct in [false, true] {
            let config = json!({"operation": "upload", "path": "{{ $json.path }}",
                "binaryId": "{{ $json.id }}", "direct": direct});
            let (uploaded, _) = runner.execute(config, items.clone(), false).await.unwrap();
            assert_eq!(uploaded[2]["size"], binary::MAX_BYTES, "{server}");
        }

        let config = json!({"operation": "list", "path": folder});
        let (listed, _) = runner
            .execute(config.clone(), vec![json!({})], false)
            .await
            .unwrap();
        assert_eq!(listed.len(), 12, "{server}: {listed:?}");
        let (downloaded, _) = runner
            .execute(json!({"path": "{{ $json.path }}"}), listed.clone(), false)
            .await
            .unwrap();
        for (listed, downloaded) in listed.iter().zip(&downloaded) {
            let index: usize = listed["name"]
                .as_str()
                .unwrap()
                .trim_start_matches("Bestellung März ")
                .trim_end_matches(".bin")
                .parse()
                .unwrap();
            let expected = &files[if index < 3 { index } else { 1 }];
            assert_eq!(listed["type"], "file");
            assert_eq!(listed["size"], expected.len());
            let content = runner.load(&downloaded["binary"]["id"]).await;
            assert!(Sha256::digest(&content) == Sha256::digest(expected));
        }

        let config = json!({"operation": "rename", "path": "{{ $json.path }}",
            "newPath": "{{ $json.path }}.done"});
        let (renamed, _) = runner.execute(config, listed, false).await.unwrap();
        let config = json!({"operation": "delete", "path": "{{ $json.newPath }}"});
        let (deleted, _) = runner.execute(config, renamed, false).await.unwrap();
        assert_eq!(deleted.len(), 12);
        let (rest, errors) = runner
            .execute(
                json!({"path": "{{ $json.path }}"}),
                vec![json!({"path": folder.clone() + "/missing"})],
                true,
            )
            .await
            .unwrap();
        assert!(rest.is_empty());
        assert!(errors[0].error.contains("550"), "{}", errors[0].error);
        session.ftp.rmdir(folder.as_str()).await.unwrap();
        let missing = json!({"operation": "list", "path": folder});
        assert!(runner.one(missing).await.is_err(), "{server}");
    }
}
