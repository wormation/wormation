use super::*;
use russh::{
    Channel, ChannelId,
    keys::{
        HashAlg, PrivateKey,
        ssh_key::{LineEnding, private::Ed25519Keypair},
    },
    server,
};
use russh_sftp::protocol::{
    Data, File, FileAttributes, Handle, Name, OpenFlags, SftpHandle, SftpString, Status, StatusCode,
};
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::net::TcpListener;
use wormation_credentials::{CredentialResolver, ResolveError, Resolved, SecretFields};
use wormation_db::{DEFAULT_TENANT_ID, flows, queue};
use wormation_nodes::RunInfo;

fn key(seed: u8) -> PrivateKey {
    PrivateKey::from(Ed25519Keypair::from_seed(&[seed; 32]))
}

struct Fixture {
    channel: Option<Channel<server::Msg>>,
    renamed: Arc<AtomicBool>,
}

impl server::Handler for Fixture {
    type Error = russh::Error;
    async fn auth_publickey(
        &mut self,
        user: &str,
        proof: server::VerifiedPublicKey<'_>,
    ) -> Result<server::Auth, Self::Error> {
        assert_eq!(user, "fixture");
        assert_eq!(proof.public_key, key(2).public_key());
        Ok(server::Auth::Accept)
    }
    async fn auth_password(
        &mut self,
        user: &str,
        password: &str,
    ) -> Result<server::Auth, Self::Error> {
        assert_eq!((user, password), ("fixture", "test-password"));
        Ok(server::Auth::Accept)
    }
    async fn channel_open_session(
        &mut self,
        channel: Channel<server::Msg>,
        reply: server::ChannelOpenHandle,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        self.channel = Some(channel);
        reply.accept().await;
        Ok(())
    }
    async fn exec_request(
        &mut self,
        id: ChannelId,
        cmd: &[u8],
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        assert_eq!(cmd, b"CDPATH='' cd './a'\\''b' || exit $?\npwd");
        session.channel_success(id)?;
        session.data(id, "fixture")?;
        session.exit_status_request(id, 7)?;
        session.close(id)?;
        Ok(())
    }
    async fn subsystem_request(
        &mut self,
        id: ChannelId,
        name: &str,
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        assert_eq!(name, "sftp");
        session.channel_success(id)?;
        russh_sftp::server::run(
            self.channel.take().unwrap().into_stream(),
            Files(self.renamed.clone(), false),
        )
        .await;
        Ok(())
    }
}

struct Files(Arc<AtomicBool>, bool);
fn ok(id: u32) -> Status {
    Status {
        id,
        status_code: StatusCode::Ok,
        error_message: String::new(),
        language_tag: String::new(),
    }
}
impl russh_sftp::server::Handler for Files {
    type Error = StatusCode;
    fn unimplemented(&self) -> StatusCode {
        StatusCode::OpUnsupported
    }
    async fn realpath(&mut self, id: u32, path: SftpString) -> Result<Name, StatusCode> {
        let value = if path.as_bytes() == b"." {
            "/home/fixture".into()
        } else {
            path
        };
        Ok(Name {
            id,
            files: vec![File::dummy(value)],
        })
    }
    async fn opendir(&mut self, id: u32, path: SftpString) -> Result<Handle, StatusCode> {
        if path.as_bytes() == b"/denied" {
            return Err(StatusCode::PermissionDenied);
        }
        self.1 = false;
        Ok(Handle {
            id,
            handle: path.into(),
        })
    }
    async fn readdir(&mut self, id: u32, handle: SftpHandle) -> Result<Name, StatusCode> {
        if std::mem::replace(&mut self.1, true) {
            return Err(StatusCode::Eof);
        }
        let make = |name: &str, mode| {
            File::new(
                name,
                FileAttributes {
                    permissions: Some(mode),
                    ..Default::default()
                },
            )
        };
        let files = if handle.as_bytes() == b"/large" {
            (0..1001).map(|i| make(&i.to_string(), 0o100644)).collect()
        } else {
            vec![
                make("out", 0o040755),
                make("in box", 0o040755),
                make("link", 0o120777),
                make("report", 0o100644),
            ]
        };
        Ok(Name { id, files })
    }
    async fn open(
        &mut self,
        id: u32,
        path: SftpString,
        _: OpenFlags,
        _: FileAttributes,
    ) -> Result<Handle, StatusCode> {
        Ok(Handle {
            id,
            handle: path.into(),
        })
    }
    async fn read(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        _: u32,
    ) -> Result<Data, StatusCode> {
        assert_eq!(handle.as_bytes(), b"/in/report");
        if offset > 0 {
            return Err(StatusCode::Eof);
        }
        Ok(Data {
            id,
            data: vec![0, 255, 42],
        })
    }
    async fn write(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, StatusCode> {
        assert!(handle.as_bytes().starts_with(b"/out/copy.bin.wormation-"));
        assert_eq!(offset, 0);
        assert_eq!(data, [0, 255, 42]);
        Ok(ok(id))
    }
    async fn close(&mut self, id: u32, _: SftpHandle) -> Result<Status, StatusCode> {
        Ok(ok(id))
    }
    async fn rename(
        &mut self,
        id: u32,
        old: SftpString,
        new: SftpString,
    ) -> Result<Status, StatusCode> {
        assert!(old.to_string().starts_with("/out/copy.bin.wormation-"));
        assert_eq!(new.to_string(), "/out/copy.bin");
        self.0.store(true, Ordering::SeqCst);
        Ok(ok(id))
    }
}

struct Bastion(Arc<AtomicBool>);

impl server::Handler for Bastion {
    type Error = russh::Error;

    async fn auth_password(
        &mut self,
        user: &str,
        password: &str,
    ) -> Result<server::Auth, Self::Error> {
        assert_eq!((user, password), ("jump", "jump-password"));
        Ok(server::Auth::Accept)
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<server::Msg>,
        host: &str,
        port: u32,
        _: &str,
        _: u32,
        reply: server::ChannelOpenHandle,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        assert_eq!((host, port), ("private.invalid", 2222));
        reply.accept().await;
        // The target has no listening socket: only a tunneled client can reach it.
        let target = Fixture {
            channel: None,
            renamed: self.0.clone(),
        };
        tokio::spawn(async move {
            let config = Arc::new(server::Config {
                keys: vec![key(1)],
                ..Default::default()
            });
            let _ = server::run_stream(config, channel.into_stream(), target).await;
        });
        Ok(())
    }
}

const JUMP: Uuid = Uuid::from_u128(10);
const BAD_JUMP: Uuid = Uuid::from_u128(11);
const BAD_TARGET: Uuid = Uuid::from_u128(12);

struct Login {
    port: u16,
    kind: &'static str,
    jump_port: Option<u16>,
}
#[async_trait]
impl CredentialResolver for Login {
    async fn resolve(&self, id: Uuid) -> Result<Resolved, ResolveError> {
        let jump = matches!(id, JUMP | BAD_JUMP);
        let (host, port, user, seed, kind) = if jump {
            (
                "127.0.0.1",
                self.jump_port.unwrap(),
                "jump",
                3,
                "sshPassword",
            )
        } else if self.jump_port.is_some() {
            ("private.invalid", 2222, "fixture", 1, self.kind)
        } else {
            ("127.0.0.1", self.port, "fixture", 1, self.kind)
        };
        let seed = if matches!(id, BAD_JUMP | BAD_TARGET) {
            9
        } else {
            seed
        };
        let secret = if jump {
            ("password", "jump-password".into())
        } else if kind == "sshPrivateKey" {
            (
                "privateKey",
                key(2).to_openssh(LineEnding::LF).unwrap().to_string(),
            )
        } else {
            ("password", "test-password".into())
        };
        Ok(Resolved {
            kind: kind.into(),
            public: [
                ("host".into(), host.into()),
                ("username".into(), user.into()),
                ("port".into(), port.to_string()),
                (
                    "fingerprint".into(),
                    key(seed)
                        .public_key()
                        .fingerprint(HashAlg::Sha256)
                        .to_string(),
                ),
            ]
            .into(),
            secrets: SecretFields::from_strings([(secret.0.into(), secret.1)].into()),
        })
    }
}

#[test]
fn filename_must_stay_inside_target_directory() {
    for name in ["..", ".", "a/b", "a\\b", "x\0", ""] {
        assert!(filename("", Some(name)).is_err());
    }
    assert_eq!(filename("copy.txt", None).unwrap(), "copy.txt");
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn ssh_commands_and_binary_round_trip(pool: PgPool) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let renamed = Arc::new(AtomicBool::new(false));
    let server = tokio::spawn({
        let renamed = renamed.clone();
        async move {
            let config = Arc::new(server::Config {
                keys: vec![key(1)],
                ..Default::default()
            });
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                server::run_stream(
                    config.clone(),
                    stream,
                    Fixture {
                        channel: None,
                        renamed: renamed.clone(),
                    },
                )
                .await
                .unwrap();
            }
        }
    });
    let gateway = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let jump_port = gateway.local_addr().unwrap().port();
    let bastion = tokio::spawn({
        let renamed = renamed.clone();
        async move {
            let config = Arc::new(server::Config {
                keys: vec![key(3)],
                ..Default::default()
            });
            loop {
                let (stream, _) = gateway.accept().await.unwrap();
                let _ = server::run_stream(config.clone(), stream, Bastion(renamed.clone())).await;
            }
        }
    });
    for via in [None, Some(jump_port)] {
        let login = Login {
            port,
            kind: "sshPassword",
            jump_port: via,
        };
        let target = login.resolve(Uuid::new_v4()).await.unwrap();
        let jump = if via.is_some() {
            Some(login.resolve(JUMP).await.unwrap())
        } else {
            None
        };
        let result = sftp::browse_remote(&target, jump.as_ref(), "", false)
            .await
            .unwrap();
        assert_eq!(result.ancestors, ["/", "/home"]);
        assert!(result.files.is_none());
        let all = sftp::browse_remote(&target, jump.as_ref(), "", true)
            .await
            .unwrap();
        assert_eq!(all.files.unwrap(), ["/home/fixture/report"]);
        assert_eq!(all.directories, result.directories);
        assert_eq!(
            result.directories,
            ["/home/fixture/in box", "/home/fixture/out"]
        );
        assert!(
            sftp::browse_remote(&target, jump.as_ref(), "/denied", true)
                .await
                .is_err()
        );
        assert!(
            sftp::browse_remote(&target, jump.as_ref(), "/large", true)
                .await
                .is_err()
        );
        if via.is_some() {
            let wrong = login.resolve(BAD_JUMP).await.unwrap();
            assert!(
                sftp::browse_remote(&target, Some(&wrong), "", true)
                    .await
                    .is_err()
            );
            let bad = login.resolve(BAD_TARGET).await.unwrap();
            assert!(
                sftp::browse_remote(&bad, jump.as_ref(), "", true)
                    .await
                    .is_err()
            );
        }
    }
    let tenant = DEFAULT_TENANT_ID;
    let flow = flows::save(
        &pool,
        tenant,
        flows::Save {
            id: None,
            name: "SSH fixture",
            enabled: false,
            definition: &Default::default(),
            settings: None,
            credentials: &[],
            registrations: &[],
        },
    )
    .await
    .unwrap()
    .unwrap();
    let run_id = queue::enqueue(
        &pool,
        tenant,
        flow.id,
        queue::Start::new("manual", queue::RunMode::Manual),
        &json!({}),
        None,
    )
    .await
    .unwrap()
    .unwrap()
    .to_string();
    queue::claim_next(&pool, "ssh-test").await.unwrap().unwrap();
    let node = Ssh(pool);
    assert!(!node.allows_automatic_retry());
    let run = async |kind, mut config: Value, item: Value| {
        config
            .as_object_mut()
            .unwrap()
            .entry("credential")
            .or_insert_with(|| json!(Uuid::new_v4()));
        let login = Login {
            port,
            kind,
            jump_port: config.get("jumpCredential").map(|_| jump_port),
        };
        let result = node
            .execute(NodeContext {
                node_id: "ssh",
                config: &config,
                inputs: PortItems::from([(MAIN.into(), vec![item])]),
                run: RunInfo {
                    timezone: Default::default(),
                    run_id: &run_id,
                    tenant_id: Some(tenant),
                    manual: true,
                    input: &Value::Null,
                    variables: &Value::Null,
                },
                resumed: false,
                credentials: &login,
                collect_item_errors: false,
                cancellation: Default::default(),
                node_outputs: None,
                lineage: None,
                ai: None,
            })
            .await?;
        let NodeResult::Output(mut ports) = result else {
            panic!("expected output")
        };
        Ok::<_, NodeError>(ports.remove(MAIN).unwrap().remove(0))
    };
    let cmd = json!({"operation":"execute","command":"pwd","workingDirectory":"{{ $json.dir }}"});
    assert!(matches!(
        run("sftp", cmd.clone(), json!({})).await,
        Err(NodeError::Config(_))
    ));
    let output = run("sshPrivateKey", cmd.clone(), json!({"dir":"a'b"}))
        .await
        .unwrap();
    assert_eq!(output, json!({"stdout":"fixture","stderr":"","exitCode":7}));
    for (jump, target, reason) in [
        (BAD_JUMP, Uuid::new_v4(), "Jump host:"),
        (JUMP, BAD_TARGET, "does not match"),
        (JUMP, JUMP, "different target"),
    ] {
        let mut bad = cmd.clone();
        bad["jumpCredential"] = json!(jump);
        bad["credential"] = json!(target);
        let error = run("sshPrivateKey", bad, json!({"dir":"a'b"}))
            .await
            .unwrap_err();
        assert!(error.to_string().contains(reason), "{error}");
    }
    let mut tunneled = cmd;
    tunneled["jumpCredential"] = json!(JUMP);
    assert_eq!(
        run("sshPrivateKey", tunneled, json!({"dir":"a'b"}))
            .await
            .unwrap(),
        output
    );
    let file = run(
        "sshPassword",
        json!({"jumpCredential":JUMP,"operation":"download","path":"/in/report","fileProperty":"doc","fileName":"copy.bin"}),
        json!({"keep":1}),
    ).await.unwrap();
    assert_eq!(file["keep"], 1);
    assert_eq!(file["doc"]["size"], 3);
    let uploaded = run(
        "sshPassword",
        json!({"jumpCredential":JUMP,"operation":"upload","targetDirectory":"/out/","inputBinaryField":"doc"}),
        file,
    )
    .await
    .unwrap();
    assert_eq!(uploaded, json!({"path":"/out/copy.bin","size":3}));
    assert!(renamed.load(Ordering::SeqCst));
    server.abort();
    bastion.abort();
}
