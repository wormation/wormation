use std::{
    collections::BTreeMap,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use axum::{Router, extract::State, response::Response, routing::post};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::Notify,
};
use tonic::{Code, Request, Status, body::Body, server::Grpc};
use wormation_credentials::{CredentialResolver, ResolveError, SecretFields};
use wormation_db::Uuid;
use wormation_nodes::{ItemError, Items, RunInfo};

use super::*;
use client::testing::{answer_reflection, dynamic};

const TOKEN: &str = "grpc-fixture-token";
const TYPES: &str = r#"
syntax = "proto3";
package shop.v1;
import "google/protobuf/struct.proto";
import "google/protobuf/timestamp.proto";
import "google/protobuf/wrappers.proto";
enum State { STATE_UNSPECIFIED = 0; STATE_OPEN = 1; }
message Line { string sku = 1; uint32 quantity = 2; }
message Order {
  int64 id = 1;
  State state = 2;
  repeated Line lines = 3;
  map<string, int64> totals = 4;
  oneof payer { string person = 5; Line company = 6; }
  optional string note = 7;
  bytes blob = 8;
  google.protobuf.Timestamp at = 9;
  google.protobuf.Struct extra = 10;
  google.protobuf.Int64Value limit = 11;
  double ratio = 12;
  string mode = 13;
  Line first = 14;
}
"#;
const SERVICE: &str = r#"
syntax = "proto3";
package shop.v1;
import "shop/v1/types.proto";
import "google/protobuf/wrappers.proto";
service Orders {
  rpc Echo(Order) returns (Order);
  rpc Count(Order) returns (google.protobuf.Int32Value);
  rpc Watch(Order) returns (stream Order);
}
"#;

fn uploads() -> Vec<(String, String)> {
    // A browser sends only the file name, not `shop/v1/types.proto`.
    vec![
        ("types.proto".into(), TYPES.into()),
        ("orders.proto".into(), SERVICE.into()),
    ]
}

fn stored(method: &str) -> String {
    select(&compile(uploads()).unwrap().descriptor, Some(method))
        .unwrap()
        .descriptor
}

struct Fixture {
    calls: Mutex<Vec<(Value, BTreeMap<String, String>)>>,
    connections: AtomicUsize,
    cut: Notify,
    reflection: Mutex<Option<&'static str>>,
}

struct Orders(Arc<Fixture>);

impl tonic::server::UnaryService<DynamicMessage> for Orders {
    type Response = DynamicMessage;
    type Future = std::pin::Pin<
        Box<dyn Future<Output = Result<tonic::Response<DynamicMessage>, Status>> + Send>,
    >;

    fn call(&mut self, request: Request<DynamicMessage>) -> Self::Future {
        let state = self.0.clone();
        Box::pin(async move {
            let metadata = request
                .metadata()
                .clone()
                .into_headers()
                .iter()
                .map(|(name, value)| (name.to_string(), value.to_str().unwrap().to_owned()))
                .collect();
            let mut message = request.into_inner();
            let json = message
                .serialize_with_options(serde_json::value::Serializer, &SerializeOptions::new())
                .unwrap();
            let mode = json["mode"].as_str().unwrap_or_default().to_owned();
            state.calls.lock().unwrap().push((json, metadata));
            if let Some(code) = mode.strip_prefix("status:") {
                let text = format!("refused {TOKEN} {}", "ä".repeat(4000));
                return Err(Status::with_details(
                    Code::from_i32(code.parse().unwrap()),
                    text,
                    b"binary details"[..].into(),
                ));
            }
            match mode.as_str() {
                "hang" => std::future::pending::<()>().await,
                "cut" => {
                    state.cut.notify_waiters();
                    std::future::pending::<()>().await;
                }
                "secret" => {
                    message.set_field_by_name("note", prost_reflect::Value::String(TOKEN.into()))
                }
                "large" | "wide" => {
                    let size = if mode == "large" {
                        MAX_MESSAGE_BYTES
                    } else {
                        2 * 1024 * 1024
                    };
                    message.set_field_by_name(
                        "blob",
                        prost_reflect::Value::Bytes(vec![0; size].into()),
                    );
                }
                _ => {}
            }
            let mut response = tonic::Response::new(message);
            response
                .metadata_mut()
                .insert("x-region", "eu".parse().unwrap());
            Ok(response)
        })
    }
}

async fn echo(State(state): State<Arc<Fixture>>, request: axum::extract::Request) -> Response {
    let order = definition::saved(&stored("shop.v1.Orders/Echo"), "shop.v1.Orders/Echo")
        .unwrap()
        .input();
    Grpc::new(dynamic(order))
        .max_decoding_message_size(MAX_MESSAGE_BYTES + 1024)
        .unary(Orders(state), request.map(Body::new))
        .await
        .map(axum::body::Body::new)
}

async fn count(request: axum::extract::Request) -> Response {
    let method =
        definition::saved(&stored("shop.v1.Orders/Count"), "shop.v1.Orders/Count").unwrap();
    let output = method.output();
    let service = tower_fn(move |_| {
        let mut message = DynamicMessage::new(output.clone());
        message.set_field_by_name("value", prost_reflect::Value::I32(3));
        Ok(tonic::Response::new(message))
    });
    Grpc::new(dynamic(method.input()))
        .unary(service, request.map(Body::new))
        .await
        .map(axum::body::Body::new)
}

struct TowerFn<F>(F);

fn tower_fn<F>(f: F) -> TowerFn<F>
where
    F: FnMut(Request<DynamicMessage>) -> Result<tonic::Response<DynamicMessage>, Status>,
{
    TowerFn(f)
}

impl<F> tonic::server::UnaryService<DynamicMessage> for TowerFn<F>
where
    F: FnMut(Request<DynamicMessage>) -> Result<tonic::Response<DynamicMessage>, Status>,
{
    type Response = DynamicMessage;
    type Future = std::future::Ready<Result<tonic::Response<DynamicMessage>, Status>>;

    fn call(&mut self, request: Request<DynamicMessage>) -> Self::Future {
        std::future::ready((self.0)(request))
    }
}

async fn reflection(
    State(state): State<Arc<Fixture>>,
    axum::extract::Path(version): axum::extract::Path<String>,
    request: axum::extract::Request,
) -> Response {
    let offered = *state.reflection.lock().unwrap();
    if version
        != format!(
            "grpc.reflection.{}.ServerReflection",
            offered.unwrap_or("none")
        )
    {
        return Status::unimplemented("").into_http();
    }
    assert_eq!(
        request.headers()["authorization"],
        format!("Bearer {TOKEN}")
    );
    let files = compile(uploads()).unwrap().descriptor;
    answer_reflection(&files, request.map(Body::new))
        .await
        .map(axum::body::Body::new)
}

/// The gRPC server sits behind a proxy, so that a test can cut its connections.
async fn server() -> (String, Arc<Fixture>) {
    let state = Arc::new(Fixture {
        calls: Default::default(),
        connections: Default::default(),
        cut: Notify::new(),
        reflection: Mutex::new(Some("v1")),
    });
    let app = Router::new()
        .route("/shop.v1.Orders/Echo", post(echo))
        .route("/shop.v1.Orders/Count", post(count))
        .route("/{service}/ServerReflectionInfo", post(reflection))
        .with_state(state.clone());
    let backend = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target = backend.local_addr().unwrap();
    tokio::spawn(
        tonic::transport::Server::builder()
            .add_routes(app.into())
            .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(backend)),
    );
    let front = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", front.local_addr().unwrap());
    let shared = state.clone();
    tokio::spawn(async move {
        loop {
            let (mut inbound, _) = front.accept().await.unwrap();
            let state = shared.clone();
            state.connections.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let mut outbound = TcpStream::connect(target).await.unwrap();
                tokio::select! {
                    _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound) => {}
                    _ = state.cut.notified() => {}
                }
            });
        }
    });
    (url, state)
}

struct Auth {
    origin: String,
    kind: &'static str,
}

#[async_trait]
impl CredentialResolver for Auth {
    async fn resolve(&self, _: Uuid) -> Result<Resolved, ResolveError> {
        let secret = match self.kind {
            "httpBearer" => "token",
            "httpBasic" => "password",
            _ => "value",
        };
        Ok(Resolved {
            kind: self.kind.into(),
            public: [
                ("origin".into(), self.origin.clone()),
                ("username".into(), "shop".into()),
                ("header".into(), "x-api-key".into()),
            ]
            .into(),
            secrets: SecretFields::from_strings([(secret.into(), TOKEN.into())].into()),
        })
    }
}

fn config(url: &str) -> Value {
    json!({
        "endpoint": url,
        "schema": stored("shop.v1.Orders/Echo"),
        "method": "shop.v1.Orders/Echo",
        "message": "{{ $json }}",
        "timeoutSeconds": 1,
    })
}

fn bearer(url: &str) -> Auth {
    Auth {
        origin: url.into(),
        kind: "httpBearer",
    }
}

async fn run(
    network: HttpOptions,
    auth: &Auth,
    config: &Value,
    items: Items,
    collect: bool,
) -> Result<(Items, Vec<ItemError>), NodeError> {
    let result = GrpcRequest(network)
        .execute(NodeContext {
            node_id: "grpc",
            config,
            inputs: PortItems::from([(MAIN.into(), items)]),
            run: RunInfo {
                timezone: Default::default(),
                run_id: "fixture",
                tenant_id: None,
                manual: false,
                input: &Value::Null,
                variables: &Value::Null,
            },
            resumed: false,
            credentials: auth,
            collect_item_errors: collect,
            cancellation: Default::default(),
            node_outputs: None,
            lineage: None,
            ai: None,
        })
        .await?;
    Ok(match result {
        NodeResult::Output(mut ports) => (ports.remove(MAIN).unwrap(), vec![]),
        NodeResult::OutputWithErrors { mut output, errors } => {
            (output.remove(MAIN).unwrap(), errors)
        }
        other => panic!("unexpected {other:?}"),
    })
}

#[tokio::test]
async fn round_trips_every_field_kind_in_order_over_one_connection() {
    let (url, state) = server().await;
    let full = json!({
        "id": "9007199254740993", "state": "STATE_OPEN",
        "lines": [{"sku": "a", "quantity": 2}, {"sku": "b", "quantity": 0}],
        "totals": {"eur": "12"}, "company": {"sku": "c", "quantity": 1}, "note": "",
        "blob": "AAE=", "at": "2026-12-23T10:00:00Z",
        "extra": {"a": [1, 1.5, null, {"b": true}]}, "limit": "5", "ratio": 0.25, "mode": "",
        "first": {"sku": "z", "quantity": 0},
    });
    let items = vec![full.clone(), json!({"id": 7}), json!({"person": "Zoe"})];
    let (output, errors) = run(
        Default::default(),
        &bearer(&url),
        &config(&url),
        items,
        true,
    )
    .await
    .unwrap();
    assert!(errors.is_empty());
    assert_eq!(output[0], full);
    // Fields with their default value are present. Only fields that track presence are not.
    assert_eq!(
        output[1],
        json!({"id":"7","state":"STATE_UNSPECIFIED","lines":[],"totals":{},"blob":"","ratio":0,"mode":""})
    );
    assert_eq!(output[2]["person"], "Zoe");
    assert_eq!(state.calls.lock().unwrap().len(), 3);
    assert_eq!(state.connections.load(Ordering::SeqCst), 1);

    let mut counted = config(&url);
    counted["method"] = json!("shop.v1.Orders/Count");
    let (output, _) = run(
        Default::default(),
        &bearer(&url),
        &counted,
        vec![json!({})],
        false,
    )
    .await
    .unwrap();
    assert_eq!(output, [json!({"value": 3})]);
}

#[tokio::test]
async fn sends_credentials_deadline_and_metadata_and_returns_the_full_response() {
    let (url, state) = server().await;
    let mut config = config(&url);
    config["credential"] = json!(Uuid::nil());
    config["useRawData"] = json!(true);
    config["message"] = json!({"mode": "secret"});
    config["metadata"] = json!([{"name": "X-Order", "value": "{{ $json.id }}"}]);
    let item = vec![json!({"id": 7})];
    let (output, _) = run(
        Default::default(),
        &bearer(&url),
        &config,
        item.clone(),
        false,
    )
    .await
    .unwrap();
    assert_eq!(output[0]["message"]["note"], "[redacted]");
    assert_eq!(output[0]["metadata"]["x-region"], "eu");
    assert_eq!(output[0]["trailers"], json!({}));
    for (kind, name) in [("httpBasic", "authorization"), ("httpHeader", "x-api-key")] {
        let auth = Auth {
            origin: url.clone(),
            kind,
        };
        run(Default::default(), &auth, &config, item.clone(), false)
            .await
            .unwrap();
        assert!(
            state
                .calls
                .lock()
                .unwrap()
                .last()
                .unwrap()
                .1
                .contains_key(name),
            "{kind}"
        );
    }
    {
        let calls = state.calls.lock().unwrap();
        let metadata = &calls[0].1;
        assert_eq!(metadata["authorization"], format!("Bearer {TOKEN}"));
        assert_eq!(metadata["x-order"], "7");
        assert!(metadata.contains_key("grpc-timeout"));
    }

    // The credential belongs to one origin, and its metadata cannot be replaced.
    let calls = state.calls.lock().unwrap().len();
    let foreign = bearer("https://other.example");
    let error = run(Default::default(), &foreign, &config, item.clone(), false)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("exact origin") && !error.contains(TOKEN),
        "{error}"
    );
    config["metadata"] = json!([{"name": "Authorization", "value": "mine"}]);
    let error = run(Default::default(), &bearer(&url), &config, item, false)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("set by the credential"), "{error}");
    assert_eq!(state.calls.lock().unwrap().len(), calls);
}

#[tokio::test]
async fn invalid_messages_and_metadata_send_nothing() {
    let (url, state) = server().await;
    let items = vec![
        json!({"unknown": 1}),
        json!({"id": "seven"}),
        json!({"state": "STATE_NOPE"}),
        json!({"lines": {}}),
        json!({"blob": "?"}),
        json!({"mode": "x".repeat(MAX_MESSAGE_BYTES)}),
    ];
    let (output, errors) = run(
        Default::default(),
        &bearer(&url),
        &config(&url),
        items.clone(),
        true,
    )
    .await
    .unwrap();
    assert!(output.is_empty());
    for error in &errors[..5] {
        assert!(
            error.error.contains("message does not match shop.v1.Order"),
            "{}",
            error.error
        );
    }
    assert!(errors[5].error.contains("exceeds 4 MiB"));
    let mut metadata = config(&url);
    metadata["message"] = json!("{}");
    metadata["metadata"] = json!([{"name": "x-note", "value": "{{ $json.mode }}"}]);
    let items = vec![json!({"mode": "zwölf"}), json!({"mode": "x".repeat(9000)})];
    let (_, errors) = run(Default::default(), &bearer(&url), &metadata, items, true)
        .await
        .unwrap();
    assert!(errors[0].error.contains("printable ASCII"));
    assert!(errors[1].error.contains("exceeds 8 KiB"));
    assert!(state.calls.lock().unwrap().is_empty());
    assert_eq!(state.connections.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn every_failure_belongs_to_its_item_and_is_sent_once() {
    let (url, state) = server().await;
    let mut config = config(&url);
    config["credential"] = json!(Uuid::nil());
    let names = [
        "CANCELLED",
        "UNKNOWN",
        "INVALID_ARGUMENT",
        "DEADLINE_EXCEEDED",
        "NOT_FOUND",
        "ALREADY_EXISTS",
        "PERMISSION_DENIED",
        "RESOURCE_EXHAUSTED",
        "FAILED_PRECONDITION",
        "ABORTED",
        "OUT_OF_RANGE",
        "UNIMPLEMENTED",
        "INTERNAL",
        "UNAVAILABLE",
        "DATA_LOSS",
        "UNAUTHENTICATED",
    ];
    let mut items: Vec<_> = (1..=names.len())
        .map(|code| json!({"mode": format!("status:{code}")}))
        .collect();
    items.extend(["hang", "large", "cut", "ok"].map(|mode| json!({"mode": mode})));
    let (output, errors) = run(
        Default::default(),
        &bearer(&url),
        &config,
        items.clone(),
        true,
    )
    .await
    .unwrap();
    assert_eq!(output.len(), 1, "{errors:?}");
    for (name, error) in names.iter().zip(&errors) {
        assert!(
            error.error.contains(&format!(": {name}: refused")),
            "{name}: {}",
            error.error
        );
        assert!(!error.error.contains(TOKEN) && !error.error.contains("binary"));
        assert!(error.error.chars().count() <= 2200);
    }
    assert!(errors[4].error.contains("refused [redacted]"));
    assert!(
        errors[16].error.contains("DEADLINE_EXCEEDED")
            && errors[16].error.contains("outcome is unknown")
    );
    assert!(
        errors[17].error.contains("too large"),
        "{}",
        errors[17].error
    );
    assert!(
        errors[18].error.contains("outcome is unknown"),
        "{}",
        errors[18].error
    );
    assert_eq!(state.calls.lock().unwrap().len(), items.len());
    // One to start with, then one after each deadline, oversized reply and lost connection.
    assert_eq!(state.connections.load(Ordering::SeqCst), 6);

    // Without continue-on-error the first failure ends the node.
    let failing = vec![json!({"mode": "status:14"}), json!({"mode": "ok"})];
    let error = run(Default::default(), &bearer(&url), &config, failing, false)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("UNAVAILABLE"));
    assert_eq!(state.calls.lock().unwrap().len(), items.len() + 1);
}

#[tokio::test]
async fn output_of_one_execution_is_bounded() {
    let (url, _) = server().await;
    let items = vec![json!({"mode": "wide"}); 4];
    let (output, errors) = run(
        Default::default(),
        &bearer(&url),
        &config(&url),
        items,
        true,
    )
    .await
    .unwrap();
    assert_eq!((output.len(), errors.len()), (2, 2));
    assert!(errors[0].error.contains("exceed 8 MiB"));
}

#[tokio::test]
async fn unreachable_private_and_plaintext_servers_get_no_call() {
    let (url, state) = server().await;
    let port = Url::parse(&url).unwrap().port().unwrap();
    let public = HttpOptions {
        deny_private_networks: true,
    };
    // `localhost` stands for any name that resolves to a private address.
    for url in [url.clone(), format!("http://localhost:{port}")] {
        let error = run(
            public.clone(),
            &bearer(&url),
            &config(&url),
            vec![json!({})],
            false,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(error.contains("blocked by network policy"), "{error}");
        let error = reflect(
            &url,
            &public,
            Some(&bearer(&url).resolve(Uuid::nil()).await.unwrap()),
        )
        .await
        .unwrap_err();
        assert!(error.contains("blocked by network policy"), "{error}");
    }
    assert_eq!(state.connections.load(Ordering::SeqCst), 0);

    let remote = "http://192.0.2.1:50051";
    let credential = bearer(remote).resolve(Uuid::nil()).await.unwrap();
    let error = reflect(remote, &Default::default(), Some(&credential))
        .await
        .unwrap_err();
    assert!(error.contains("require https://"), "{error}");
    let mut plaintext = config(remote);
    assert!(Config::new(&plaintext).is_ok());
    plaintext["credential"] = json!(Uuid::nil());
    assert!(
        Config::new(&plaintext)
            .err()
            .unwrap()
            .contains("require https://")
    );

    let closed = "http://127.0.0.1:1";
    let (_, errors) = run(
        Default::default(),
        &bearer(closed),
        &config(closed),
        vec![json!({}); 2],
        true,
    )
    .await
    .unwrap();
    assert_eq!(errors.len(), 2);
    assert!(
        errors[0]
            .error
            .contains("cannot connect to the gRPC server")
    );
}

#[tokio::test]
async fn reflection_and_uploads_give_the_same_definition() {
    let (url, state) = server().await;
    let uploaded = compile(uploads()).unwrap();
    let methods: Vec<_> = uploaded
        .methods
        .iter()
        .map(|m| (m.name.as_str(), m.streaming))
        .collect();
    assert_eq!(
        methods,
        [
            ("shop.v1.Orders/Count", false),
            ("shop.v1.Orders/Echo", false),
            ("shop.v1.Orders/Watch", true)
        ]
    );
    let credential = bearer(&url).resolve(Uuid::nil()).await.unwrap();
    for version in ["v1", "v1alpha"] {
        *state.reflection.lock().unwrap() = Some(version);
        let reflected = reflect(&url, &Default::default(), Some(&credential))
            .await
            .unwrap();
        let pick = |definition: &Definition| {
            select(&definition.descriptor, Some("shop.v1.Orders/Echo")).unwrap()
        };
        assert_eq!(pick(&reflected).descriptor, pick(&uploaded).descriptor);
        assert_eq!(
            pick(&reflected).message.unwrap()["first"],
            json!({"sku":"","quantity":0})
        );
    }
    *state.reflection.lock().unwrap() = None;
    let error = reflect(&url, &Default::default(), Some(&credential))
        .await
        .unwrap_err();
    assert!(error.contains("does not offer reflection"), "{error}");
    // A saved definition is all an execution needs.
    run(
        Default::default(),
        &bearer(&url),
        &config(&url),
        vec![json!({"id": 1})],
        false,
    )
    .await
    .unwrap();
}

#[test]
fn a_selected_method_keeps_only_the_files_it_needs() {
    let other = r#"syntax = "proto3"; package other; message Big { string text = 1; }
        service Other { rpc Run(Big) returns (Big); }"#;
    let mut files = uploads();
    files.push(("other.proto".into(), other.into()));
    let all = compile(files).unwrap();
    let one = select(&all.descriptor, Some("other.Other/Run")).unwrap();
    assert!(one.descriptor.len() < 300);
    assert_eq!(one.methods.len(), 1);
    assert_eq!(one.message, Some(json!({"text": ""})));
    assert!(
        select(&all.descriptor, Some("shop.v1.Orders/Watch"))
            .unwrap_err()
            .contains("streaming")
    );
    assert!(
        select(&all.descriptor, Some("shop.v1.Orders/Nope"))
            .unwrap_err()
            .contains("does not contain")
    );
}

#[test]
fn the_message_template_is_bounded() {
    let wide = |of: &str, count| {
        (1..=count)
            .map(|n| format!("{of} f{n} = {n};"))
            .collect::<String>()
    };
    let source = format!(
        r#"syntax = "proto3"; message A {{ {} }} message B {{ {} }} message C {{ {} }}
        service S {{ rpc Run(A) returns (C); }}"#,
        wide("B", 100),
        wide("C", 100),
        wide("string", 100),
    );
    let all = compile(vec![("a.proto".into(), source)]).unwrap();
    let message = select(&all.descriptor, Some("S/Run"))
        .unwrap()
        .message
        .unwrap();
    assert_eq!(message["f1"]["f1"]["f1"], "");
    assert!(message.to_string().len() < 20_000);
}

#[test]
fn uploads_report_what_is_wrong() {
    let service = ("orders.proto".to_owned(), SERVICE.to_owned());
    assert_eq!(
        compile(vec![service.clone()]).unwrap_err(),
        "missing import `shop/v1/types.proto`"
    );
    let broken = compile(vec![("a.proto".into(), "message {".into())]).unwrap_err();
    assert!(broken.starts_with("a.proto:"), "{broken}");
    assert!(
        compile(vec![("a.txt".into(), String::new())])
            .unwrap_err()
            .contains("not a .proto")
    );
    assert!(compile(vec![]).is_err());
    assert!(
        compile(vec![service.clone(), service])
            .unwrap_err()
            .contains("twice")
    );
    let empty = r#"syntax = "proto3"; message A {}"#;
    assert!(
        compile(vec![("a.proto".into(), empty.into())])
            .unwrap_err()
            .contains("no gRPC service")
    );
    let large = format!("// {}", "x".repeat(1024 * 1024));
    assert!(
        compile(vec![("a.proto".into(), large)])
            .unwrap_err()
            .contains("1 MiB")
    );
    // Nothing is read from disk, not even a file that exists.
    for file in [
        concat!(env!("CARGO_MANIFEST_DIR"), "/src/lib.rs"),
        "../Cargo.toml",
        "src/lib.rs",
    ] {
        let source = format!(r#"syntax = "proto3"; import "{file}"; message A {{}}"#);
        compile(vec![("a.proto".into(), source)]).unwrap_err();
    }
}

#[test]
fn checks_the_configuration_before_a_run() {
    let node = GrpcRequest(Default::default());
    let valid = config("https://api.example.com");
    node.check_config(&valid).unwrap();
    assert!(!node.repeats_after_worker_loss());
    for (key, value) in [
        ("endpoint", json!("https://api.example.com/path")),
        ("endpoint", json!("https://user@api.example.com")),
        ("endpoint", json!("ftp://api.example.com")),
        ("endpoint", json!("{{ $json.url }}")),
        ("schema", json!("")),
        ("schema", json!("AAAA")),
        ("method", json!("shop.v1.Orders/Watch")),
        ("method", json!("Echo")),
        ("message", json!("[]")),
        ("metadata", json!([{"name": "grpc-timeout", "value": "1S"}])),
        ("metadata", json!([{"name": "trace-bin", "value": "AA"}])),
        ("metadata", json!([{"name": "content-type", "value": "x"}])),
        ("metadata", json!([{"name": "not valid", "value": "x"}])),
        ("metadata", json!({"x-note": "x"})),
        (
            "metadata",
            json!([{"name": "a", "value": ""}, {"name": "A", "value": ""}]),
        ),
        ("timeoutSeconds", json!(0)),
        ("timeoutSeconds", json!(301)),
        ("useRawData", json!("yes")),
    ] {
        let mut config = valid.clone();
        config[key] = value;
        assert!(
            node.check_config(&config).is_err(),
            "{key}: {}",
            config[key]
        );
    }
}
