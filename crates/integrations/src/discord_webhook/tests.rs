use super::*;
use axum::{
    Router,
    http::{HeaderMap, Uri},
    response::IntoResponse,
    routing::post,
};
use std::sync::Mutex;
use wormation_credentials::{CredentialResolver, ResolveError, Resolved, SecretFields};
use wormation_db::Uuid;
use wormation_nodes::{PortItems, RunInfo};

const SECRET: &str = "sentinel-private-token";
const URL: &str = "https://discord.com/api/webhooks/123/sentinel-private-token";
struct Credential(&'static str);
#[async_trait]
impl CredentialResolver for Credential {
    async fn resolve(&self, id: Uuid) -> Result<Resolved, ResolveError> {
        if !id.is_nil() {
            return Err(ResolveError::NotFound);
        }
        Ok(Resolved {
            kind: "webhookUrl".into(),
            public: Default::default(),
            secrets: SecretFields::from_strings([("url".into(), self.0.into())].into()),
        })
    }
}

async fn run(
    node: &Webhook,
    url: &'static str,
    id: Value,
    message: &str,
    values: &[&str],
) -> Result<Vec<Value>, String> {
    let cfg = json!({"credential":id,"message":message});
    let items = values.iter().map(|s| json!({"text":s})).collect();
    let result = node
        .execute(NodeContext {
            node_id: "send",
            config: &cfg,
            inputs: PortItems::from([(MAIN.into(), items)]),
            run: RunInfo {
                timezone: Default::default(),
                run_id: "test",
                tenant_id: None,
                manual: true,
                input: &Value::Null,
                variables: &Value::Null,
            },
            resumed: false,
            credentials: &Credential(url),
            collect_item_errors: true,
            cancellation: Default::default(),
            node_outputs: None,
            lineage: None,
            ai: None,
        })
        .await
        .map_err(|e| e.to_string())?;
    let NodeResult::Output(mut output) = result else {
        panic!("expected output")
    };
    Ok(output.remove(MAIN).unwrap())
}

struct Capture(Arc<Mutex<Vec<u8>>>);
impl std::io::Write for Capture {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn confirmed_ordered_sends_and_safe_failures() {
    // The HTTP span callsite is shared with concurrent integrations. Run with
    // a process-local subscriber installed before the first HTTP request.
    const ISOLATED: &str = "WORMATION_DISCORD_TRACE_TEST";
    if std::env::var_os(ISOLATED).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "discord_webhook::tests::confirmed_ordered_sends_and_safe_failures",
            ])
            .env(ISOLATED, "1")
            .output()
            .unwrap();
        let report = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && report.contains("1 passed"),
            "{report}"
        );
        return;
    }
    let logs = Arc::new(Mutex::new(Vec::<u8>::new()));
    let writer = logs.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || Capture(writer.clone()))
        .with_span_events(tracing_subscriber::fmt::format::FmtSpan::FULL)
        .with_max_level(tracing::Level::INFO)
        .finish();
    tracing::subscriber::set_global_default(subscriber).unwrap();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(exercise_webhook());
    let traces = String::from_utf8(logs.lock().unwrap().clone()).unwrap();
    assert!(
        !traces.contains(SECRET),
        "webhook token in captured telemetry"
    );
    assert!(traces.contains("http.client"), "missing HTTP spans");
}

async fn exercise_webhook() {
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", tcp.local_addr().unwrap());
    let log = Arc::new(Mutex::new(Vec::new()));
    let capture = log.clone();
    let app = Router::new().fallback(post(
        move |uri: Uri, h: HeaderMap, axum::Json(body): axum::Json<Value>| {
            let capture = capture.clone();
            async move {
                assert_eq!(
                    uri.to_string(),
                    format!("/api/v10/webhooks/123/{SECRET}?wait=true")
                );
                assert!(!h.contains_key("authorization"));
                let text = body["content"].as_str().unwrap();
                assert_eq!(
                    body,
                    json!({"content":text,"allowed_mentions":{"parse":[]}})
                );
                capture.lock().unwrap().push(text.to_owned());
                if let Ok(status) = text.parse::<u16>() {
                    return (
                        StatusCode::from_u16(status).unwrap(),
                        [("retry-after", "8"), ("location", "/redirect")],
                        URL,
                    )
                        .into_response();
                }
                match text {
                    "big" => return "x".repeat(2 * 1024 * 1024 + 1).into_response(),
                    "malformed" => {
                        return axum::Json(json!({"id":1,"channel_id":SECRET})).into_response();
                    }
                    "timeout" => tokio::time::sleep(std::time::Duration::from_secs(2)).await,
                    _ => {}
                }
                axum::Json(json!({"id":"100000000000000001","channel_id":"2","echo":URL}))
                    .into_response()
            }
        },
    ));
    tokio::spawn(async move { axum::serve(tcp, app).await.unwrap() });
    let mut node = Webhook {
        client: Client::new(&HttpOptions {
            deny_private_networks: true,
        }),
        fixture: Some(origin.parse().unwrap()),
    };
    let id = json!(Uuid::nil());
    let template = "{{ $json.text }}";
    let limit = "😀".repeat(1000);
    assert!(!node.allows_automatic_retry());
    assert!(node.check_config(&json!({"message":limit})).is_ok());
    for bad in [" ".into(), format!("{limit}a")] {
        assert!(node.check_config(&json!({"message":bad})).is_err());
        assert!(
            run(&node, URL, id.clone(), template, &[&bad])
                .await
                .unwrap_err()
                .contains("nonblank")
        );
    }
    assert!(
        run(&node, URL, id.clone(), template, &[])
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        run(&node, URL, id.clone(), template, &["x"])
            .await
            .unwrap_err()
            .contains("network policy")
    );
    node.client = Client::new(&HttpOptions::default());
    for bad in [Value::Null, json!(Uuid::new_v4())] {
        assert!(run(&node, URL, bad, template, &["x"]).await.is_err());
    }
    assert!(
        run(
            &node,
            "https://other.example/secret",
            id.clone(),
            template,
            &["x"]
        )
        .await
        .is_err()
    );
    assert!(
        run(&node, URL, id.clone(), "{{ $json. }}", &["x"])
            .await
            .is_err()
    );
    assert!(log.lock().unwrap().is_empty());
    let output = run(
        &node,
        URL,
        id.clone(),
        "  {{ $json.text }}! ",
        &["@everyone", "two"],
    )
    .await
    .unwrap();
    assert_eq!(
        output,
        vec![json!({"messageId":"100000000000000001","channelId":"2"}); 2]
    );
    assert_eq!(*log.lock().unwrap(), ["  @everyone! ", "  two! "]);
    run(&node, URL, id.clone(), template, &[&limit])
        .await
        .unwrap();
    for (input, reason) in [
        ("401", "revoked"),
        ("403", "revoked"),
        ("404", "revoked"),
        ("429", "retry after 8"),
        ("400", "rejected"),
        ("302", "rejected"),
        ("500", "uncertain"),
        ("200", "uncertain"),
        ("204", "uncertain"),
        ("big", "uncertain"),
        ("malformed", "uncertain"),
        ("timeout", "uncertain"),
    ] {
        let before = log.lock().unwrap().len();
        let err = run(&node, URL, id.clone(), template, &["first", input, "never"])
            .await
            .unwrap_err();
        assert!(
            err.contains(reason)
                && err.contains("item 1")
                && err.contains("check the channel")
                && !err.contains(SECRET),
            "{err}"
        );
        assert_eq!(&log.lock().unwrap()[before..], ["first", input]);
    }
}
