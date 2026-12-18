use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use russh::{
    Channel, ChannelId,
    keys::{PrivateKey, ssh_key::private::Ed25519Keypair},
    server,
};
use tokio::net::TcpListener;
use wormation_credentials::{CredentialResolver, ResolveError, SecretFields};
use wormation_nodes::{PortItems, RunInfo};

use super::*;

const SECRET: &str = "ssh-fixture-password";

struct TestServer(Arc<AtomicUsize>);

impl server::Handler for TestServer {
    type Error = russh::Error;

    async fn auth_password(
        &mut self,
        user: &str,
        password: &str,
    ) -> Result<server::Auth, Self::Error> {
        self.0.fetch_add(1, Ordering::SeqCst);
        assert_eq!((user, password), ("fixtures", SECRET));
        Ok(server::Auth::Accept)
    }

    async fn channel_open_session(
        &mut self,
        _: Channel<server::Msg>,
        reply: server::ChannelOpenHandle,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        command: &[u8],
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        match command {
            b"/usr/local/bin/service-status" => {
                session.data(channel, "status report")?;
                session.extended_data(channel, 1, format!("warning: {SECRET}"))?;
                session.exit_status_request(channel, 7)?;
                session.close(channel)?;
            }
            b"/usr/local/bin/slow-report" => {}
            b"/usr/local/bin/large-report" => {
                session.data(channel, vec![b'x'; MAX_OUTPUT_BYTES])?;
                session.extended_data(channel, 1, "x")?;
            }
            b"/usr/local/bin/unfinished-report" => session.close(channel)?,
            _ => panic!("unexpected exec command: {command:?}"),
        }
        Ok(())
    }
}

struct Credentials {
    port: u16,
    fingerprint: String,
    resolutions: AtomicUsize,
}

#[async_trait]
impl CredentialResolver for Credentials {
    async fn resolve(&self, _: Uuid) -> Result<Resolved, ResolveError> {
        self.resolutions.fetch_add(1, Ordering::SeqCst);
        Ok(Resolved {
            kind: "sftp".into(),
            public: [
                ("host".into(), "127.0.0.1".into()),
                ("port".into(), self.port.to_string()),
                ("username".into(), "fixtures".into()),
                ("fingerprint".into(), self.fingerprint.clone()),
            ]
            .into(),
            secrets: SecretFields::from_strings([("password".into(), SECRET.into())].into()),
        })
    }
}

#[tokio::test]
async fn pinned_ssh_runs_only_approved_commands_and_bounds_the_result() {
    let server_key = |seed| PrivateKey::from(Ed25519Keypair::from_seed(&[seed; 32]));
    let key = server_key(7);
    let fingerprint = key.public_key().fingerprint(HashAlg::Sha256).to_string();
    let server_config = |key| {
        Arc::new(server::Config {
            keys: vec![key],
            ..Default::default()
        })
    };
    let original = server_config(key);
    let replacement = server_config(server_key(9));
    let changed = Arc::new(AtomicBool::new(false));
    let auth_count = Arc::new(AtomicUsize::new(0));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn({
        let changed = changed.clone();
        let auth_count = auth_count.clone();
        async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                let config = if changed.load(Ordering::SeqCst) {
                    &replacement
                } else {
                    &original
                };
                server::run_stream(config.clone(), stream, TestServer(auth_count.clone()))
                    .await
                    .unwrap();
            }
        }
    });

    let tenant = Uuid::new_v4();
    let credential = Uuid::new_v4();
    let entries: Vec<_> = [
        ("status", "/usr/local/bin/service-status"),
        ("slow", "/usr/local/bin/slow-report"),
        ("large", "/usr/local/bin/large-report"),
        ("unfinished", "/usr/local/bin/unfinished-report"),
    ]
    .into_iter()
    .map(|(operation, command)| {
        json!({
            "operation":operation, "tenantId":tenant, "credentialId":credential,
            "host":"127.0.0.1", "port":port, "username":"fixtures", "fingerprint":fingerprint,
            "command":command, "timeoutSeconds":if operation == "slow" { 1 } else { 5 },
        })
    })
    .collect();
    let commands = SshCommands::parse(&serde_json::to_vec(&entries).unwrap()).unwrap();
    let credentials = Credentials {
        port,
        fingerprint,
        resolutions: AtomicUsize::new(0),
    };
    let run = async |operation: &str, tenant: Uuid, credential: Uuid| {
        let config = json!({"operation":operation, "credential":credential});
        let input = json!({"command":"unapproved item data", "operation":"slow"});
        let result = commands
            .execute(NodeContext {
                node_id: "ssh",
                config: &config,
                inputs: PortItems::from([(MAIN.into(), vec![input.clone(), input])]),
                run: RunInfo {
                    timezone: Default::default(),
                    run_id: "fixture",
                    tenant_id: Some(tenant),
                    manual: true,
                    input: &Value::Null,
                    variables: &Value::Null,
                },
                resumed: false,
                credentials: &credentials,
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
        Ok::<_, NodeError>(ports.remove(MAIN).unwrap())
    };

    for (operation, tenant, credential) in [
        ("unapproved", tenant, credential),
        ("status", Uuid::new_v4(), credential),
        ("status", tenant, Uuid::new_v4()),
    ] {
        let error = run(operation, tenant, credential).await.err().unwrap();
        assert!(error.to_string().contains(NOT_APPROVED));
    }
    assert_eq!(credentials.resolutions.load(Ordering::SeqCst), 0);
    assert_eq!(auth_count.load(Ordering::SeqCst), 0);
    let output = run("status", tenant, credential).await.unwrap();
    assert_eq!(output.len(), 1);
    assert_eq!(output[0]["exitCode"], 7);
    assert_eq!(output[0]["stdout"], "status report");
    assert!(
        output[0]["stderr"]
            .as_str()
            .unwrap()
            .starts_with("warning: ")
    );
    assert!(!output[0]["stderr"].as_str().unwrap().contains(SECRET));
    assert_eq!(auth_count.load(Ordering::SeqCst), 1);

    for (operation, reason) in [
        ("slow", "timed out"),
        ("large", "exceeds 256 KiB"),
        ("unfinished", "without a confirmed exit status"),
    ] {
        let result = run(operation, tenant, credential)
            .await
            .err()
            .unwrap()
            .to_string();
        assert!(
            result.contains(UNKNOWN) && result.contains(reason),
            "{result}"
        );
    }
    let attempts = auth_count.load(Ordering::SeqCst);
    changed.store(true, Ordering::SeqCst);
    let error = run("status", tenant, credential)
        .await
        .err()
        .unwrap()
        .to_string();
    assert!(
        error.contains("does not match the saved fingerprint"),
        "{error}"
    );
    assert_eq!(auth_count.load(Ordering::SeqCst), attempts);
    server.abort();
}

#[test]
fn empty_approvals_hide_the_node() {
    for commands in [
        SshCommands::from_file(None).unwrap(),
        SshCommands::parse(b"[]").unwrap(),
    ] {
        let mut registry = Registry::default();
        commands.register(&mut registry);
        assert!(registry.get(KIND).is_none());
        assert!(
            registry
                .descriptors()
                .iter()
                .all(|descriptor| descriptor.kind != KIND)
        );
        assert!(registry.unavailable(KIND).is_some());
    }
}
