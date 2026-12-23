//! A scripted server covers failures. Live tests need `WORMATION_TEST_LDAP_CERTS`, a folder with
//! `ca.crt` for `localhost`, and `WORMATION_TEST_OPENLDAP` or `WORMATION_TEST_SAMBA` with a plain
//! and an LDAPS port such as `389:636`. The live tests name the entries that they expect.
use std::{path::PathBuf, sync::Mutex, time::Duration};

use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpListener,
};
use wormation_credentials::{CredentialResolver, ResolveError, SecretFields};
use wormation_db::Uuid;
use wormation_nodes::{ItemError, RunInfo};

use super::{
    ber::{ENUMERATED, INTEGER, OCTETS, Reader, SEQUENCE, SET, number, sequence, tlv},
    *,
};

const PASSWORD: &str = "Ldap-Secret-1";

#[derive(Clone)]
struct Login {
    host: String,
    port: u16,
    security: &'static str,
    user: String,
    password: String,
}

impl Login {
    fn new(port: u16, security: &'static str) -> Self {
        Self {
            host: "127.0.0.1".into(),
            port,
            security,
            user: "cn=reader".into(),
            password: PASSWORD.into(),
        }
    }

    fn resolved(&self) -> Resolved {
        Resolved {
            kind: "ldap".into(),
            public: [
                ("host".into(), self.host.clone()),
                ("port".into(), self.port.to_string()),
                ("tls".into(), self.security.into()),
                ("bindDn".into(), self.user.clone()),
                ("baseDn".into(), "dc=example,dc=test".into()),
            ]
            .into(),
            secrets: SecretFields::from_strings(
                [("password".into(), self.password.clone())].into(),
            ),
        }
    }
}

#[async_trait]
impl CredentialResolver for Login {
    async fn resolve(&self, _: Uuid) -> Result<Resolved, ResolveError> {
        Ok(self.resolved())
    }
}

#[derive(Debug)]
struct Results {
    main: Vec<Value>,
    summary: Vec<Value>,
    errors: Vec<ItemError>,
}

fn untrusting() -> Arc<rustls::ClientConfig> {
    trusting(rustls::RootCertStore::empty())
}

fn trusting(roots: rustls::RootCertStore) -> Arc<rustls::ClientConfig> {
    let provider = rustls::crypto::aws_lc_rs::default_provider().into();
    Arc::new(
        rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth(),
    )
}

async fn run(
    login: &Login,
    tls: &Arc<rustls::ClientConfig>,
    mut config: Value,
    items: Vec<Value>,
    collect: bool,
) -> Result<Results, String> {
    config["credential"] = json!(Uuid::new_v4());
    let ctx = NodeContext {
        node_id: "ldap",
        config: &config,
        inputs: PortItems::from([("main".into(), items)]),
        run: RunInfo {
            timezone: Default::default(),
            run_id: "run",
            tenant_id: None,
            manual: false,
            input: &Value::Null,
            variables: &Value::Null,
        },
        resumed: false,
        credentials: login,
        collect_item_errors: collect,
        cancellation: Default::default(),
        node_outputs: None,
        lineage: None,
        ai: None,
    };
    let result = Ldap.execute_with(ctx, tls.clone()).await;
    let (mut output, errors) = match result.map_err(|error| error.to_string())? {
        NodeResult::Output(output) => (output, Vec::new()),
        NodeResult::OutputWithErrors { output, errors } => (output, errors),
        _ => panic!("unexpected result"),
    };
    Ok(Results {
        main: output.remove("main").unwrap_or_default(),
        summary: output.remove(SUMMARY).unwrap_or_default(),
        errors,
    })
}

type Reply = Vec<(Vec<u8>, Option<Vec<u8>>)>;
type Script = Arc<dyn Fn(u8, &[u8]) -> Option<Reply> + Send + Sync>;

struct Server {
    port: u16,
    received: Arc<Mutex<Vec<u8>>>,
}

impl Server {
    /// Answers each request with what `script` returns, or hangs up on `None`.
    async fn start(script: Script) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let received = Arc::new(Mutex::new(Vec::new()));
        let log = received.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(serve(stream, script.clone(), log.clone()));
            }
        });
        Self { port, received }
    }

    fn login(&self) -> Login {
        Login::new(self.port, "disable")
    }

    fn saw(&self, text: &str) -> bool {
        let received = self.received.lock().unwrap();
        received
            .windows(text.len())
            .any(|part| part == text.as_bytes())
    }
}

async fn serve(
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    script: Script,
    log: Arc<Mutex<Vec<u8>>>,
) -> Option<()> {
    let mut data = Vec::new();
    loop {
        while let Some((_, start, length)) = ber::header(&data)
            .ok()?
            .filter(|(_, start, length)| data.len() >= start + length)
        {
            let message = data[start..start + length].to_vec();
            data.drain(..start + length);
            let mut reader = Reader(&message);
            let id = reader.number(INTEGER).ok()?;
            let (op, body) = reader.next().ok()?;
            for (reply, controls) in script(op, body)? {
                let mut parts = vec![number(INTEGER, id), reply];
                parts.extend(controls);
                stream.write_all(&sequence(SEQUENCE, &parts)).await.ok()?;
            }
        }
        if stream.read_buf(&mut data).await.ok()? == 0 {
            return None;
        }
        log.lock().unwrap().extend(&data);
    }
}

fn done(tag: u8, code: u32, text: &str) -> Vec<u8> {
    let parts = [
        number(ENUMERATED, code),
        tlv(OCTETS, b""),
        tlv(OCTETS, text.as_bytes()),
    ];
    sequence(tag, &parts)
}

fn entry(dn: &str, attributes: &[(&str, Vec<&[u8]>)]) -> Vec<u8> {
    let attributes: Vec<_> = attributes
        .iter()
        .map(|(name, values)| {
            let values: Vec<_> = values.iter().map(|value| tlv(OCTETS, value)).collect();
            sequence(
                SEQUENCE,
                &[tlv(OCTETS, name.as_bytes()), sequence(SET, &values)],
            )
        })
        .collect();
    sequence(
        0x64,
        &[tlv(OCTETS, dn.as_bytes()), sequence(SEQUENCE, &attributes)],
    )
}

fn cookie(value: &[u8]) -> Option<Vec<u8>> {
    let paging = sequence(SEQUENCE, &[number(INTEGER, 0), tlv(OCTETS, value)]);
    let control = [tlv(OCTETS, b"1.2.840.113556.1.4.319"), tlv(OCTETS, &paging)];
    Some(tlv(0xa0, &sequence(SEQUENCE, &control)))
}

/// Accepts every bind and answers searches with `search`.
fn directory(search: impl Fn(&[u8]) -> Option<Reply> + Send + Sync + 'static) -> Script {
    Arc::new(move |op, body| match op {
        0x60 => Some(vec![(done(0x61, 0, ""), None)]),
        0x63 => search(body),
        _ => Some(Vec::new()),
    })
}

fn contains(body: &[u8], text: &str) -> bool {
    body.windows(text.len()).any(|part| part == text.as_bytes())
}

const ALL: &str = r#"{"attributes": "*"}"#;

fn all() -> Value {
    serde_json::from_str(ALL).unwrap()
}

#[test]
fn the_configuration_is_checked_before_a_run() {
    let ok = json!({"attributes": "cn, mail\nmemberOf;lang-de * +",
        "filter": "(&(mail=:mail)(cn=x))", "filterValues": [{"name": "mail", "value": "{{ $json.mail }}"}]});
    Ldap.check_config(&ok).unwrap();
    for (key, value, message) in [
        ("attributes", json!(" "), "attributes"),
        ("attributes", json!("cn;range=0-9"), "attribute name"),
        ("filterValues", json!([]), "`mail`"),
        (
            "filterValues",
            json!([{"name": "mail", "value": "a"}, {"name": "other", "value": "b"}]),
            "does not use",
        ),
        (
            "filterValues",
            json!([{"name": "mail", "value": "a"}, {"name": "a b", "value": "b"}]),
            "not a valid",
        ),
        (
            "filterValues",
            json!([{"name": "mail"}, {"name": "mail"}]),
            "set twice",
        ),
        ("filterValues", json!({"mail": "a"}), "list of objects"),
        ("filter", json!("(mail={{ $json.mail }})"), "Filter values"),
        ("filter", json!("(mail=:mail"), "expected `)`"),
        ("scope", json!("children"), "scope"),
        ("limit", json!(0), "limit"),
        ("limit", json!(10_001), "limit"),
        ("limit", json!(1.5), "limit"),
    ] {
        let mut config = ok.clone();
        config[key] = value;
        let error = Ldap.check_config(&config).unwrap_err();
        assert!(error.contains(message), "{key}: {error}");
    }
}

#[tokio::test]
async fn no_password_is_sent_without_encryption() {
    let refusing = Server::start(Arc::new(|op, _| match op {
        0x77 => Some(vec![(done(0x78, 52, "no TLS here"), None)]),
        _ => Some(vec![(done(0x61, 0, ""), None)]),
    }))
    .await;
    let mut login = refusing.login();
    login.security = "starttls";
    let error = run(&login, &untrusting(), all(), vec![json!({})], false)
        .await
        .unwrap_err();
    assert!(error.contains("refused StartTLS"), "{error}");
    assert!(error.contains("no TLS here"), "{error}");
    assert!(!refusing.saw("cn=reader") && !refusing.saw(PASSWORD));

    // Data after the StartTLS reply could have been injected.
    let injecting = Server::start(Arc::new(|op, _| match op {
        0x77 => Some(vec![(done(0x78, 0, ""), None), (done(0x61, 0, ""), None)]),
        _ => None,
    }))
    .await;
    let mut login = injecting.login();
    login.security = "starttls";
    assert!(test(&login.resolved()).await.is_err());
    assert!(!injecting.saw(PASSWORD));

    let plain = Server::start(directory(|_| None)).await;
    let mut login = plain.login();
    login.security = "ldaps";
    assert!(test(&login.resolved()).await.is_err());
    assert!(!plain.saw(PASSWORD));
}

#[tokio::test]
async fn a_name_without_a_password_is_rejected() {
    let server = Server::start(directory(|_| None)).await;
    for (user, password) in [("cn=reader", ""), ("", PASSWORD)] {
        let mut login = server.login();
        (login.user, login.password) = (user.into(), password.into());
        let error = test(&login.resolved()).await.unwrap_err();
        assert!(error.contains("both a bind DN and a password"), "{error}");
    }
    assert!(server.received.lock().unwrap().is_empty());
    let mut login = server.login();
    (login.user, login.password) = Default::default();
    test(&login.resolved()).await.unwrap();
}

#[tokio::test]
async fn errors_belong_to_their_item_and_hide_the_password() {
    let server = Server::start(directory(|body| {
        let end = |code, text: &str| Some(vec![(done(0x65, code, text), None)]);
        if contains(body, "size") {
            let partial = entry("cn=partial", &[("cn", vec![b"partial"])]);
            return Some(vec![(partial, None), (done(0x65, 4, ""), None)]);
        }
        if contains(body, "missing") {
            return end(32, "");
        }
        if contains(body, "echo") {
            return end(50, PASSWORD);
        }
        if contains(body, "cut") {
            return None;
        }
        Some(vec![
            (entry("cn=ok", &[("cn", vec![b"ok"])]), None),
            (tlv(0x73, &tlv(OCTETS, b"ldap://other/")), None),
            (done(0x65, 0, ""), None),
        ])
    }))
    .await;
    let config = json!({"attributes": "*", "baseDn": "ou={{ $json.ou }}",
        "filter": "(cn=:cn)", "filterValues": [{"name": "cn", "value": "{{ $json.cn }}"}]});
    let items: Vec<_> = ["size", "missing", "echo", "cut", "fine"]
        .iter()
        .map(|ou| json!({"ou": ou, "cn": "x"}))
        .chain([
            json!({"ou": "fine", "cn": ""}),
            json!({"ou": "fine", "cn": [1]}),
        ])
        .collect();
    let results = run(
        &server.login(),
        &untrusting(),
        config.clone(),
        items.clone(),
        true,
    )
    .await
    .unwrap();
    assert_eq!(
        results.main,
        [json!({"dn": "cn=ok", "attributes": {"cn": ["ok"]}})]
    );
    assert_eq!(
        results.summary,
        [json!({"returned": 1, "truncated": false, "skippedReferrals": 1})]
    );
    let expected = [
        "size limit",
        "base DN does not exist",
        "access was denied",
        "closed",
        "`cn` is empty",
        "must be text",
    ];
    assert_eq!(results.errors.len(), expected.len(), "{:?}", results.errors);
    for (error, expected) in results.errors.iter().zip(expected) {
        assert!(error.error.contains(expected), "{}", error.error);
        assert!(!error.error.contains(PASSWORD), "{}", error.error);
    }
    let error = run(&server.login(), &untrusting(), config, items, false)
        .await
        .unwrap_err();
    assert!(error.contains("size limit"), "{error}");

    let mut empty = all();
    empty["onEmpty"] = json!("error");
    let none = Server::start(directory(|_| Some(vec![(done(0x65, 0, ""), None)]))).await;
    let error = run(&none.login(), &untrusting(), empty, vec![json!({})], false).await;
    assert!(error.unwrap_err().contains("no entry matches"));
}

#[tokio::test]
async fn a_silent_server_times_out() {
    let server = Server::start(directory(|body| {
        if contains(body, "silent") {
            return Some(Vec::new());
        }
        Some(vec![(done(0x65, 0, ""), None)])
    }))
    .await;
    let mut config = all();
    config["baseDn"] = json!("{{ $json.base }}");
    let items = vec![json!({"base": "o=silent"}), json!({"base": "o=fine"})];
    let results = run(&server.login(), &untrusting(), config, items, true)
        .await
        .unwrap();
    assert!(results.errors[0].error.contains("timed out"));
    assert_eq!(results.summary.len(), 1);
}

#[tokio::test]
async fn long_attributes_are_complete_or_fail() {
    for broken in [false, true] {
        let server = Server::start(directory(move |body| {
            let found = if contains(body, "member;range=2-*") {
                let values = if broken { vec![] } else { vec![&b"c"[..]] };
                entry("cn=big", &[("member;range=2-*", values)])
            } else {
                entry(
                    "cn=big",
                    &[
                        ("member", vec![]),
                        ("member;range=0-1", vec![b"a", b"b"]),
                        ("cn;lang-de", vec![b"gro\xc3\x9f"]),
                    ],
                )
            };
            Some(vec![(found, None), (done(0x65, 0, ""), None)])
        }))
        .await;
        let results = run(&server.login(), &untrusting(), all(), vec![json!({})], true)
            .await
            .unwrap();
        if broken {
            assert!(results.main.is_empty());
            assert!(results.errors[0].error.contains("all values of `member`"));
        } else {
            let attributes = json!({"member": ["a", "b", "c"], "cn;lang-de": ["groß"]});
            assert_eq!(results.main[0]["attributes"], attributes);
        }
    }
}

#[tokio::test]
async fn pages_stop_at_the_limit() {
    let server = Server::start(directory(|_| {
        // Always reports another page.
        let mut reply: Reply = (0..2)
            .map(|_| {
                (
                    entry(
                        "cn=x",
                        &[("userPassword", vec![b"x"]), ("UNICODEPWD;x", vec![b"x"])],
                    ),
                    None,
                )
            })
            .collect();
        reply.push((done(0x65, 0, ""), cookie(b"next")));
        Some(reply)
    }))
    .await;
    let mut config = all();
    config["limit"] = json!(5);
    let results = run(
        &server.login(),
        &untrusting(),
        config.clone(),
        vec![json!({}); 2],
        false,
    )
    .await
    .unwrap();
    assert_eq!(results.main.len(), 10);
    assert_eq!(results.main[0], json!({"dn": "cn=x", "attributes": {}}));
    assert_eq!(results.summary[1]["truncated"], true);

    // Exercise the execution-wide cap with full pages. Two-entry pages would
    // require thousands of TCP round trips within the test search deadline.
    let server = Server::start(directory(|_| {
        let mut reply = vec![(entry("cn=x", &[]), None); 500];
        reply.push((done(0x65, 0, ""), cookie(b"next")));
        Some(reply)
    }))
    .await;
    // The last entry on page 12 proves truncation for the first input.
    config["limit"] = json!(5_999);
    let results = run(
        &server.login(),
        &untrusting(),
        config,
        vec![json!({}); 2],
        true,
    )
    .await
    .unwrap();
    assert_eq!(results.summary.len(), 1, "{:?}", results.errors);
    assert_eq!(results.main.len(), 5_999);
    assert_eq!(results.summary[0]["truncated"], true);
    assert_eq!(results.errors.len(), 1);
    assert!(results.errors[0].error.contains("at most 10,000 entries"));
}

#[tokio::test]
async fn oversized_and_hostile_replies_fail() {
    let large = vec![b'x'; 1024 * 1024 + 1];
    let server = Server::start(directory(move |_| {
        Some(vec![
            (entry("cn=x", &[("photo", vec![&large])]), None),
            (done(0x65, 0, ""), None),
        ])
    }))
    .await;
    let results = run(&server.login(), &untrusting(), all(), vec![json!({})], true)
        .await
        .unwrap();
    assert!(results.errors[0].error.contains("exceeds 1 MiB"));

    // Control characters take six bytes each in the stored JSON.
    let escapes = vec![1; 900 * 1024];
    let server = Server::start(directory(move |_| {
        Some(vec![
            (entry("cn=x", &[("a", vec![&escapes, &escapes])]), None),
            (done(0x65, 0, ""), None),
        ])
    }))
    .await;
    let results = run(&server.login(), &untrusting(), all(), vec![json!({})], true)
        .await
        .unwrap();
    assert!(results.errors[0].error.contains("exceed 8 MiB"));

    // Deeply nested, oversized, cut and random messages.
    let nested = (0..200_000).fold(Vec::new(), |mut all: Vec<u8>, _| {
        all.extend([0x30, 0x80]);
        all
    });
    for data in [
        nested,
        vec![0x30, 0x84, 0xff, 0xff, 0xff, 0xff],
        vec![0x30, 3, 2, 1],
        vec![0x30, 0],
        b"HTTP/1.1 400 Bad Request\r\n\r\n".to_vec(),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let login = Login::new(listener.local_addr().unwrap().port(), "disable");
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let _ = stream.write_all(&data).await;
        });
        let result = tokio::time::timeout(Duration::from_secs(10), test(&login.resolved())).await;
        assert!(result.unwrap().is_err());
    }
}

fn live(name: &str) -> Option<(u16, u16, Arc<rustls::ClientConfig>)> {
    use rustls::pki_types::{CertificateDer, pem::PemObject};
    let ports = std::env::var(name).ok()?;
    let folder = PathBuf::from(std::env::var("WORMATION_TEST_LDAP_CERTS").ok()?);
    let mut roots = rustls::RootCertStore::empty();
    roots.add_parsable_certificates(
        CertificateDer::pem_file_iter(folder.join("ca.crt"))
            .unwrap()
            .map(Result::unwrap),
    );
    let (plain, tls) = ports.split_once(':').unwrap();
    Some((
        plain.parse().unwrap(),
        tls.parse().unwrap(),
        trusting(roots),
    ))
}

/// Expects `ou=people` with the people below and `ou=many` with 1,200 people, a group `cn=large`
/// with all of them as members, and `uid=limited`, for whom the server allows 50 results.
#[tokio::test]
async fn openldap() {
    let Some((plain, encrypted, tls)) = live("WORMATION_TEST_OPENLDAP") else {
        return;
    };
    let mut login = Login::new(encrypted, "ldaps");
    login.host = "localhost".into();
    login.user = "cn=admin,dc=example,dc=test".into();
    login.password = "ldap-secret".into();
    let mut starttls = login.clone();
    (starttls.port, starttls.security) = (plain, "starttls");
    let mut unencrypted = login.clone();
    (unencrypted.port, unencrypted.security) = (plain, "disable");
    let zoe = json!({"attributes": "*", "filter": "(mail=:mail)", "filterValues": [{"name": "mail", "value": "zoe@example.test"}]});
    for login in [&login, &starttls, &unencrypted] {
        let results = run(login, &tls, zoe.clone(), vec![json!({})], false)
            .await
            .unwrap();
        assert_eq!(results.main.len(), 1);
        let person = &results.main[0]["attributes"];
        assert_eq!(person["cn"], json!(["Zoë Müller"]));
        assert_eq!(
            person["mail"],
            json!(["zoe@example.test", "z.mueller@example.test"])
        );
        assert_eq!(person["jpegPhoto"], json!([{"base64": "/9j/4ABiaW5hcnk="}]));
        assert!(person.get("userPassword").is_none());
    }
    // The certificate is valid for `localhost` only.
    for mut login in [login.clone(), starttls.clone()] {
        let error = run(&login, &untrusting(), zoe.clone(), vec![json!({})], false).await;
        assert!(error.unwrap_err().contains("TLS failed"));
        login.host = "127.0.0.1".into();
        let error = run(&login, &tls, zoe.clone(), vec![json!({})], false).await;
        assert!(error.unwrap_err().contains("TLS failed"));
    }
    let mut wrong = login.clone();
    wrong.password = "wrong-secret".into();
    let error = run(&wrong, &tls, zoe.clone(), vec![json!({})], false)
        .await
        .unwrap_err();
    assert!(
        error.contains("rejected") && !error.contains("wrong-secret"),
        "{error}"
    );

    // Special characters match only literally.
    let names = [
        "*",
        "a)(uid=*",
        "(",
        "back\\slash",
        "nul\0byte",
        "Zoë Müller",
        "nobody",
    ];
    let config = json!({"attributes": "cn", "filter": "(cn=:cn)", "filterValues": [{"name": "cn", "value": "{{ $json.cn }}"}]});
    let items = names.iter().map(|name| json!({"cn": name})).collect();
    let results = run(&login, &tls, config, items, false).await.unwrap();
    let found: Vec<_> = results
        .main
        .iter()
        .map(|entry| entry["attributes"]["cn"][0].as_str().unwrap())
        .collect();
    assert_eq!(found, names[..6]);
    assert_eq!(results.summary[6]["returned"], 0);

    let search = async |base: &str, scope: &str, limit: usize| {
        let config = json!({"attributes": "ou", "baseDn": base, "scope": scope, "limit": limit});
        let results = run(&login, &tls, config, vec![json!({})], false).await?;
        Ok::<_, String>((results.main.len(), results.summary[0]["truncated"] == true))
    };
    let many = "ou=many,dc=example,dc=test";
    assert_eq!(search(many, "base", 100).await, Ok((1, false)));
    assert_eq!(search(many, "oneLevel", 1200).await, Ok((1200, false)));
    assert_eq!(search(many, "subtree", 1201).await, Ok((1201, false)));
    assert_eq!(search(many, "subtree", 1200).await, Ok((1200, true)));
    assert_eq!(search(many, "oneLevel", 3).await, Ok((3, true)));
    assert!(
        search("ou=none,dc=example,dc=test", "subtree", 3)
            .await
            .unwrap_err()
            .contains("base DN")
    );
    assert!(
        search("no dn", "subtree", 3)
            .await
            .unwrap_err()
            .contains("DN is invalid")
    );

    let config = json!({"attributes": "member, missing", "filter": "(cn=large)"});
    let results = run(&login, &tls, config, vec![json!({})], false)
        .await
        .unwrap();
    assert_eq!(
        results.main[0]["attributes"]["member"]
            .as_array()
            .unwrap()
            .len(),
        1200
    );
    assert!(results.main[0]["attributes"].get("missing").is_none());

    let mut limited = login.clone();
    limited.user = "uid=limited,ou=people,dc=example,dc=test".into();
    limited.password = "limited-secret".into();
    let config = json!({"attributes": "cn", "baseDn": many, "limit": 1000});
    let error = run(&limited, &tls, config, vec![json!({})], false)
        .await
        .unwrap_err();
    assert!(error.contains("limit"), "{error}");
}

/// Expects the domain `ad.example.test` with the group `CN=Large,OU=Many`, which has 3,200 members.
#[tokio::test]
async fn samba_domain_controller() {
    let Some((plain, encrypted, tls)) = live("WORMATION_TEST_SAMBA") else {
        return;
    };
    let mut login = Login::new(encrypted, "ldaps");
    login.host = "localhost".into();
    login.user = "administrator@ad.example.test".into();
    let base = "DC=ad,DC=example,DC=test";
    let config = json!({"attributes": "*", "baseDn": base, "filter": "(sAMAccountName=:name)",
        "filterValues": [{"name": "name", "value": "administrator"}]});
    let mut starttls = login.clone();
    (starttls.port, starttls.security) = (plain, "starttls");
    for login in [&login, &starttls] {
        let results = run(login, &tls, config.clone(), vec![json!({})], false)
            .await
            .unwrap();
        let person = &results.main[0]["attributes"];
        assert!(person["objectGUID"][0]["base64"].is_string(), "{person}");
        assert!(person["memberOf"].as_array().unwrap().len() > 1);
        assert!(person.get("unicodePwd").is_none());
        assert!(results.summary[0]["skippedReferrals"].as_u64().unwrap() > 0);
    }
    // A domain controller refuses passwords over an unencrypted connection.
    let mut unencrypted = starttls.clone();
    unencrypted.security = "disable";
    let error = run(&unencrypted, &tls, config, vec![json!({})], false)
        .await
        .unwrap_err();
    assert!(error.contains("encrypted"), "{error}");

    for (scope, filter, expected) in [
        ("subtree", "(objectClass=contact)", 3200),
        ("oneLevel", "(objectClass=contact)", 0),
        ("base", "(objectClass=*)", 1),
    ] {
        let config = json!({"attributes": "cn", "baseDn": base, "scope": scope, "filter": filter, "limit": 4000});
        let results = run(&login, &tls, config, vec![json!({})], false)
            .await
            .unwrap();
        assert_eq!(results.main.len(), expected, "{scope}");
    }
    let config = json!({"attributes": "member", "baseDn": base, "filter": "(cn=Large)"});
    let results = run(&login, &tls, config, vec![json!({})], false)
        .await
        .unwrap();
    let members = results.main[0]["attributes"]["member"].as_array().unwrap();
    assert_eq!(members.len(), 3200);
    let config = json!({"attributes": "cn", "baseDn": format!("OU=None,{base}")});
    assert!(
        run(&login, &tls, config, vec![json!({})], false)
            .await
            .is_err()
    );
    // Nested groups, with the matching rule from the user guide.
    let config = json!({"attributes": "cn", "baseDn": base,
        "filter": "(&(sAMAccountName=administrator)(memberOf:1.2.840.113556.1.4.1941:=:group))",
        "filterValues": [{"name": "group", "value": "{{ $json.group }}"}]});
    let groups = [
        format!("CN=Denied RODC Password Replication Group,CN=Users,{base}"),
        format!("CN=Large,OU=Many,{base}"),
    ];
    let items = groups.iter().map(|group| json!({"group": group})).collect();
    let results = run(&login, &tls, config, items, false).await.unwrap();
    assert_eq!(results.summary[0]["returned"], 1);
    assert_eq!(results.summary[1]["returned"], 0);
}
