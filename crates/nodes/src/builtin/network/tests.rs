use super::*;
use crate::builtin::test_support::{ctx, port};
use rustls::{
    RootCertStore,
    pki_types::{CertificateDer, PrivateKeyDer, UnixTime, pem::PemObject},
};
use simple_dns::{
    CLASS, Name, Packet, RCODE, ResourceRecord,
    rdata::{MX, RData},
};
use tokio::net::{TcpListener, UdpSocket};

fn node(policy: Value) -> Diagnostics {
    Diagnostics::new(&BuiltinOptions {
        network: serde_json::from_value(policy).unwrap(),
        ..Default::default()
    })
}

#[test]
fn public_defaults_and_explicit_modes() {
    let policy = NetworkPolicy::parse(" ").unwrap();
    for op in ["dns", "ping", "tcp", "tls", "rdap"] {
        let config = json!({"operation":op, "target":"example.org","port":443});
        let c = Check::parse(&config).unwrap();
        assert!(policy.grant("example.org".into(), &c).unwrap().implicit);
        for json in [
            r#"{"targets":[]}"#,
            r#"{"mode":"allowlist"}"#,
            r#"{"mode":"disabled","targets":[{"host":"example.org","operation":"dns"}]}"#,
        ] {
            assert!(
                NetworkPolicy::parse(json)
                    .unwrap()
                    .grant("example.org".into(), &c)
                    .is_err()
            );
        }
    }
    assert!(NetworkPolicy::parse(r#"{"mode":"other"}"#).is_err());
}

#[tokio::test]
async fn public_checks_filter_every_address_and_respect_exceptions() {
    let mut n = Diagnostics::new(&BuiltinOptions::default());
    let cfg = json!({"operation":"tcp","target":"{{ $json.host }}","port":443});
    let check = Check::parse(&cfg).unwrap();
    let g = n.policy.grant("example.org".into(), &check).unwrap();
    let public = "8.8.8.8:443".parse().unwrap();
    for host in [
        "127.0.0.1",
        "10.0.0.1",
        "169.254.169.254",
        "::ffff:127.0.0.1",
        "fc00::1",
        "2001:db8::1",
        "64:ff9b::7f00:1",
        "240.0.0.1",
    ] {
        assert!(n.policy.grant(host.into(), &check).is_err());
        let addr = SocketAddr::new(host.parse().unwrap(), 443);
        assert!(n.endpoint(&g, [public, addr].into_iter()).is_err());
    }
    n.connect_override =
        Some(|_| Box::pin(async { Err(std::io::ErrorKind::ConnectionRefused.into()) }));
    let output = port(
        n.execute(ctx(&cfg, vec![json!({"host":"8.8.8.8"})]))
            .await
            .unwrap(),
        MAIN,
    );
    assert_eq!(output[0]["status"], "refused");
    assert!(output[0].get("network").is_none());
    let p = NetworkPolicy::parse(
        r#"{"mode":"public","targets":[{"host":"localhost","operation":"tcp","port":443}]}"#,
    )
    .unwrap();
    assert!(!p.grant("localhost".into(), &check).unwrap().implicit);
    assert!(p.grant("other.local".into(), &check).is_err());
}

#[tokio::test]
async fn preflight_policy_and_order() {
    let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let number = tcp.local_addr().unwrap().port();
    let mut n = node(json!({"targets":[{"host":"127.0.0.1","operation":"tcp","port":number}]}));
    let cfg = json!({"operation":"tcp","target":"{{ $json.host }}","port":number});
    let allowed = json!({"host":"127.0.0.1","status":"old","key":1});
    for bad in [
        "https://service.test",
        "service.test:80",
        "a@b",
        "*.example.org",
        "127.1",
        "::1/128",
        "1.2.3.4-5",
    ] {
        assert!(n.check_config(&json!({"target":bad})).is_err())
    }
    for batch in [
        vec![allowed.clone(); 11],
        vec![allowed.clone(), json!({"host":"other.example"})],
    ] {
        assert!(n.execute(ctx(&cfg, batch)).await.is_err());
    }
    assert!(
        timeout(Duration::from_millis(20), tcp.accept())
            .await
            .is_err()
    );
    let items = port(
        n.execute(ctx(
            &cfg,
            vec![allowed.clone(), json!({"host":"127.0.0.1","key":2})],
        ))
        .await
        .unwrap(),
        MAIN,
    );
    for (i, item) in items.iter().enumerate() {
        assert_eq!(item["key"], i + 1);
        assert_eq!(item["details"]["open"], true);
        assert!(item["durationMs"].is_u64());
        assert_eq!(item["status"], "success")
    }
    drop(tcp);
    let closed = port(
        n.execute(ctx(&cfg, vec![allowed.clone()])).await.unwrap(),
        MAIN,
    );
    assert_eq!(closed[0]["details"]["open"], false);
    assert_eq!(closed[0]["status"], "refused");
    n.restrict = true;
    assert!(n.execute(ctx(&cfg, vec![allowed])).await.is_err());
    assert!(
        n.endpoint(
            &n.policy.targets[0],
            [
                "8.8.8.8:443".parse().unwrap(),
                "127.0.0.1:443".parse().unwrap()
            ]
            .into_iter()
        )
        .is_err()
    );
}

#[tokio::test]
async fn tcp_socket_timeout_is_not_unreachable() {
    let mut n = node(json!({"targets":[{"host":"127.0.0.1","operation":"tcp","port":443}]}));
    n.connect_override = Some(|addr| {
        assert_eq!(addr, SocketAddr::from(([127, 0, 0, 1], 443)));
        Box::pin(async { Err(std::io::ErrorKind::TimedOut.into()) })
    });
    let cfg = json!({"operation":"tcp","target":"127.0.0.1","port":443});
    let output = port(n.execute(ctx(&cfg, vec![json!({})])).await.unwrap(), MAIN);
    assert_eq!(output[0]["status"], "timeout");
    assert_eq!(output[0]["ok"], false);
    assert_eq!(output[0]["details"], json!({"open":null}));
}

#[tokio::test(start_paused = true)]
async fn tcp_deadline_expires_during_connect() {
    let mut n = node(json!({"targets":[{"host":"127.0.0.1","operation":"tcp","port":443}]}));
    n.connect_override = Some(|_| Box::pin(std::future::pending()));
    let cfg = json!({"operation":"tcp","target":"127.0.0.1","port":443,"timeout":2});
    let output = port(n.execute(ctx(&cfg, vec![json!({})])).await.unwrap(), MAIN);
    let result = &output[0];
    assert_eq!(result["status"], "timeout");
    assert_eq!(result["ok"], false);
    assert_eq!(result["details"], json!({"open":null}));
    assert!(result["durationMs"].as_u64().unwrap() >= 2000);
}

#[tokio::test]
async fn public_dns_rejects_mixed_answers() {
    let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let n = node(json!({"mode":"public","resolver":udp.local_addr().unwrap()}));
    let cfg = json!({"target":"example.org","timeout":1});
    for mixed in [false, true] {
        let respond = async {
            let mut buffer = [0; 512];
            let (len, peer) = udp.recv_from(&mut buffer).await.unwrap();
            let mut answer = Packet::parse(&buffer[..len]).unwrap().into_reply();
            for address in [0x08080808, 0x7f000001] {
                answer.answers.push(ResourceRecord::new(
                    Name::new("example.org").unwrap(),
                    CLASS::IN,
                    60,
                    RData::A(simple_dns::rdata::A { address }),
                ));
                if !mixed {
                    break;
                }
            }
            udp.send_to(&answer.build_bytes_vec().unwrap(), peer)
                .await
                .unwrap();
        };
        let (result, ()) = tokio::join!(n.execute(ctx(&cfg, vec![json!({})])), respond);
        if mixed {
            assert!(matches!(result, Err(NodeError::Execution(message)) if message == DENIED));
        } else {
            assert_eq!(port(result.unwrap(), MAIN)[0]["status"], "success");
        }
    }
}

#[tokio::test]
async fn dns_answers_timeout_and_cancellation() {
    let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let n = node(
        json!({"resolver":udp.local_addr().unwrap(),"targets":[{"host":"example.test","operation":"dns"}]}),
    );
    let cfg = json!({"target":"example.test","recordType":"MX","timeout":1});
    for status in ["success", "nxdomain", "no_data", "oversized"] {
        let respond = async {
            let mut buffer = [0; 512];
            let (len, peer) = udp.recv_from(&mut buffer).await.unwrap();
            let mut answer = Packet::parse(&buffer[..len]).unwrap().into_reply();
            if status == "nxdomain" {
                *answer.rcode_mut() = RCODE::NameError
            }
            if matches!(status, "success" | "oversized") {
                let record = ResourceRecord::new(
                    Name::new("example.test").unwrap(),
                    CLASS::IN,
                    60,
                    RData::MX(MX {
                        preference: 5,
                        exchange: Name::new("mx.example.test").unwrap(),
                    }),
                );
                answer.answers = vec![record; if status == "success" { 1 } else { 51 }];
            }
            udp.send_to(&answer.build_bytes_vec().unwrap(), peer)
                .await
                .unwrap();
        };
        let (result, ()) = tokio::join!(n.execute(ctx(&cfg, vec![json!({})])), respond);
        if status == "oversized" {
            assert!(result.is_err());
            continue;
        }
        let output = port(result.unwrap(), MAIN);
        assert_eq!(output[0]["status"], status);
        if status == "success" {
            assert_eq!(
                output[0]["details"]["records"][0],
                json!({"value":"mx.example.test","ttl":60,"preference":5})
            )
        }
    }
    let mut slots = vec![];
    for _ in 0..7 {
        slots.push(CHECKS.acquire().await.unwrap())
    }
    let context = ctx(&cfg, vec![json!({})]);
    let cancel = context.cancellation.clone();
    let (result, ()) = tokio::join!(n.execute(context), async {
        udp.recv_from(&mut [0; 512]).await.unwrap();
        cancel.cancel()
    });
    assert!(result.is_err());
    let result = port(n.execute(ctx(&cfg, vec![json!({})])).await.unwrap(), MAIN);
    assert_eq!(result[0]["status"], "timeout");
}

#[tokio::test]
async fn echo_requires_correlated_reply() {
    let cfg = json!({"operation":"ping","target":"127.0.0.1"});
    let c = Check::parse(&cfg).unwrap();
    let peer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let addr = peer.local_addr().unwrap();
    assert_eq!(
        ping::exchange(&c, addr, Err(std::io::ErrorKind::PermissionDenied.into()))
            .await
            .unwrap_err(),
        "ping_unavailable"
    );
    let socket = || UdpSocket::bind("127.0.0.1:0");
    let (result, ()) = tokio::join!(ping::exchange(&c, addr, socket().await), async {
        let mut buf = [0; 24];
        let (_, src) = peer.recv_from(&mut buf).await.unwrap();
        assert_eq!(buf[0], 8);
        buf[0] = 0;
        peer.send_to(&buf, src).await.unwrap();
    });
    assert_eq!(result.unwrap().1["reachable"], true);
    assert!(
        timeout(
            Duration::from_millis(30),
            ping::exchange(&c, addr, socket().await)
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn registration_projection_and_provider_limits() {
    use axum::{Json, Router, http::StatusCode, routing::get};
    let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", tcp.local_addr().unwrap());
    let router=Router::new().route("/ok",get(async||Json(json!({"objectClassName":"domain","ldhName":"example.test","status":["active"],"entities":[{"roles":["registrar"],"vcardArray":["vcard",[["fn",{},"text","Registrar"],["email",{},"text","private"]]]}]}))))
        .route("/big",get(async||"a".repeat(MAX+1))).route("/rate",get(async||StatusCode::TOO_MANY_REQUESTS));
    let task = tokio::spawn(async move { axum::serve(tcp, router).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let run = async |path: &str| {
        registration::query(
            &client,
            Url::parse(&format!("{origin}/{path}")).unwrap(),
            "example.test",
        )
        .await
    };
    let (_, data) = run("ok").await.unwrap();
    assert_eq!(data["registrar"], "Registrar");
    assert!(!data.to_string().contains("private"));
    assert!(data["expiresAt"].is_null());
    assert_eq!(run("missing").await.unwrap().0, "not_found");
    assert_eq!(run("big").await.unwrap_err(), LIMIT);
    assert_eq!(run("rate").await.unwrap_err(), "RDAP rate limited");
    task.abort();
}

#[derive(Debug)]
struct FutureClock;
impl rustls::time_provider::TimeProvider for FutureClock {
    fn current_time(&self) -> Option<UnixTime> {
        Some(UnixTime::since_unix_epoch(Duration::from_secs(
            UnixTime::now().as_secs() + 172800,
        )))
    }
}

#[tokio::test]
async fn tls_validates_before_projecting() {
    let pem = std::process::Command::new("openssl")
        .args([
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-days",
            "1",
            "-subj",
            "/CN=localhost",
            "-addext",
            "subjectAltName=DNS:localhost",
            "-addext",
            "basicConstraints=CA:FALSE",
            "-keyout",
            "-",
            "-out",
            "-",
        ])
        .output()
        .unwrap()
        .stdout;
    let cert = CertificateDer::from_pem_slice(&pem).unwrap();
    let key = PrivateKeyDer::from_pem_slice(&pem).unwrap();
    let server = rustls::ServerConfig::builder_with_provider(
        rustls::crypto::aws_lc_rs::default_provider().into(),
    )
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(vec![cert.clone()], key)
    .unwrap();
    let accept = tokio_rustls::TlsAcceptor::from(Arc::new(server));
    let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = tcp.local_addr().unwrap();
    let task = tokio::spawn(async move {
        while let Ok((stream, _)) = tcp.accept().await {
            let _ = accept.accept(stream).await;
        }
    });
    for case in ["valid", "near", "wrong", "expired", "untrusted"] {
        let mut roots = RootCertStore::empty();
        if case != "untrusted" {
            roots.add(cert.clone()).unwrap()
        }
        let mut config = tls::trusted(roots);
        if case == "expired" {
            Arc::make_mut(&mut config).time_provider = Arc::new(FutureClock)
        }
        let cfg = json!({"operation":"tls","target":"localhost","warningDays":if case=="valid"{0}else{30}});
        let (status, details) = tls::check(
            &Check::parse(&cfg).unwrap(),
            if case == "wrong" {
                "wrong.test"
            } else {
                "localhost"
            },
            TcpStream::connect(addr).await.unwrap(),
            config,
        )
        .await
        .unwrap();
        if matches!(case, "valid" | "near") {
            assert_eq!(status, "success");
            assert_eq!(details["expiresSoon"], case == "near");
        } else {
            assert_eq!(status, "invalid_certificate", "{case}")
        }
    }
    task.abort();
}
