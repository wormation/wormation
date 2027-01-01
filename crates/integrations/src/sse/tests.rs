//! A scriptable server on loopback stands in for the event service.
use std::{
    collections::HashSet,
    sync::{
        Mutex,
        atomic::{AtomicI64, AtomicUsize, Ordering::SeqCst},
    },
    time::Instant,
};

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::broadcast,
};
use tokio_util::sync::CancellationToken;
use wormation_credentials::SecretFields;
use wormation_db::{
    DEFAULT_TENANT_ID, PgPool, flows,
    stream_triggers::{self as store, Health, Status},
    triggers, versions, workers,
};

use super::{streams, *};

const SECRET: &str = "s3cr3t-token";
const HEAD: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n";

#[derive(Clone, Copy)]
enum Script {
    /// Events from 1 to `total` with IDs and replay. Connections break at random.
    Numbered { total: usize, breaks: bool },
    /// Live numbers without IDs. Each connection ends after 40 events.
    Live,
    /// Raw bytes after the response headers, and then an idle connection.
    Idle(&'static str),
    /// Raw events, sent once per connection, which then ends.
    Ends(&'static str),
    /// The complete response.
    Raw(&'static str),
    /// Endless events, as fast as the client reads.
    Flood,
}

struct Server {
    url: String,
    requests: Arc<Mutex<Vec<String>>>,
    open: Arc<AtomicI64>,
    sent: Arc<Mutex<Vec<usize>>>,
    bytes: Arc<AtomicUsize>,
}

struct Open(Arc<AtomicI64>);
impl Drop for Open {
    fn drop(&mut self) {
        self.0.fetch_sub(1, SeqCst);
    }
}

impl Server {
    async fn new(script: Script) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = Self {
            url: format!("http://{}/events", listener.local_addr().unwrap()),
            requests: Default::default(),
            open: Default::default(),
            sent: Default::default(),
            bytes: Default::default(),
        };
        let (requests, open) = (server.requests.clone(), server.open.clone());
        let (sent, bytes) = (server.sent.clone(), server.bytes.clone());
        let (live, _) = broadcast::channel(1000);
        let source = live.clone();
        tokio::spawn(async move {
            for number in 1..=usize::MAX {
                let _ = source.send(number);
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        });
        tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let (requests, sent, bytes) = (requests.clone(), sent.clone(), bytes.clone());
                let mut live = live.subscribe();
                open.fetch_add(1, SeqCst);
                let open = Open(open.clone());
                tokio::spawn(async move {
                    let _open = open;
                    let mut request = Vec::new();
                    while !request.ends_with(b"\r\n\r\n") {
                        request.push(socket.read_u8().await?);
                    }
                    let request = String::from_utf8(request).unwrap().to_ascii_lowercase();
                    let position = request
                        .lines()
                        .find_map(|line| line.strip_prefix("last-event-id: "))
                        .map_or(0, |id| id.parse::<usize>().unwrap_or(0));
                    requests.lock().unwrap().push(request);
                    match script {
                        Script::Raw(response) => socket.write_all(response.as_bytes()).await?,
                        Script::Idle(text) => {
                            socket.write_all(format!("{HEAD}{text}").as_bytes()).await?;
                            closed(&mut socket).await;
                        }
                        Script::Ends(text) => {
                            socket.write_all(format!("{HEAD}{text}").as_bytes()).await?;
                        }
                        Script::Numbered { total, breaks } => {
                            socket.write_all(HEAD.as_bytes()).await?;
                            let stop = if breaks {
                                position + 1 + rand::random::<u32>() as usize % (total / 4)
                            } else {
                                total
                            };
                            for number in position + 1..=total.min(stop) {
                                let event = format!("id: {number}\ndata: {number}\n\n");
                                socket.write_all(event.as_bytes()).await?;
                            }
                            if stop < total {
                                // Break in the middle of an event.
                                let next = format!("id: {}\ndata: {}\n", stop + 1, stop + 1);
                                socket.write_all(next.as_bytes()).await?;
                            } else {
                                closed(&mut socket).await;
                            }
                        }
                        Script::Live => {
                            socket.write_all(HEAD.as_bytes()).await?;
                            for _ in 0..40 {
                                let number = live.recv().await.unwrap();
                                socket
                                    .write_all(format!("data: {number}\n\n").as_bytes())
                                    .await?;
                                sent.lock().unwrap().push(number);
                            }
                        }
                        Script::Flood => {
                            socket.write_all(HEAD.as_bytes()).await?;
                            let event = format!("data: {}\n\n", "x".repeat(100 * 1024));
                            loop {
                                socket.write_all(event.as_bytes()).await?;
                                bytes.fetch_add(event.len(), SeqCst);
                            }
                        }
                    }
                    socket.shutdown().await
                });
            }
        });
        server
    }

    fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
    fn open(&self) -> i64 {
        self.open.load(SeqCst)
    }
}

async fn closed(socket: &mut TcpStream) {
    let mut buffer = [0; 64];
    while matches!(socket.read(&mut buffer).await, Ok(read) if read > 0) {}
}

fn bearer(url: &str) -> Resolved {
    Resolved {
        kind: "httpBearer".into(),
        public: [(
            "origin".into(),
            Url::parse(url).unwrap().origin().ascii_serialization(),
        )]
        .into(),
        secrets: SecretFields::from_strings([("token".into(), SECRET.into())].into()),
    }
}

async fn resolve(_: Uuid, _: Uuid) -> Result<Resolved, String> {
    Err("no credential".into())
}

async fn eventually(seconds: u64, what: &str, check: impl AsyncFn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    while !check().await {
        assert!(Instant::now() < deadline, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

struct Worker {
    instance: Uuid,
    shutdown: CancellationToken,
    task: tokio::task::JoinHandle<()>,
}

impl Worker {
    async fn new(pool: &PgPool, slots: usize) -> Self {
        Self::with(pool, slots, resolve).await
    }

    async fn with<F>(
        pool: &PgPool,
        slots: usize,
        resolve: impl Fn(Uuid, Uuid) -> F + Clone + Send + Sync + 'static,
    ) -> Self
    where
        F: Future<Output = Result<Resolved, String>> + Send + 'static,
    {
        let instance = Uuid::new_v4();
        workers::report(
            pool,
            workers::Report {
                instance_id: instance,
                worker_id: "test",
                version: "1",
                build_commit: None,
                credential_key_id: "key",
                backends: None,
                claims: Some(0),
            },
        )
        .await
        .unwrap();
        let shutdown = CancellationToken::new();
        let options = streams::Options {
            worker: instance,
            slots,
            network: HttpOptions::default(),
        };
        let task = tokio::spawn(streams::run(
            pool.clone(),
            options,
            resolve,
            shutdown.clone(),
        ));
        Self {
            instance,
            shutdown,
            task,
        }
    }

    async fn stop(self) {
        self.shutdown.cancel();
        self.task.await.unwrap();
    }
}

fn registrations(config: &Value) -> Vec<wormation_triggers::Registration> {
    let definition = json!({"nodes":[{"id":"sse","type":SSE,"config":config}]});
    wormation_triggers::registrations(&serde_json::from_value(definition).unwrap()).unwrap()
}

async fn save(pool: &PgPool, id: Option<Uuid>, config: Value) -> flows::FlowRow {
    let definition = json!({"nodes":[{"id":"sse","type":SSE,"config":config}]});
    let save = flows::Save {
        id,
        name: "SSE fixture",
        definition: &serde_json::from_value(definition).unwrap(),
        enabled: true,
        settings: None,
        credentials: &[],
        registrations: &registrations(&config),
    };
    flows::save(pool, DEFAULT_TENANT_ID, save)
        .await
        .unwrap()
        .unwrap()
}

async fn publish(pool: &PgPool, flow: Uuid, config: Value) {
    let saved = save(pool, Some(flow), config.clone()).await;
    let publish = versions::Publish {
        flow,
        draft_version: saved.draft_version,
        published_version: saved.published_version,
        actor: None,
        registrations: &registrations(&config),
        credentials: &[],
        table_authority: Default::default(),
    };
    versions::publish(pool, DEFAULT_TENANT_ID, publish)
        .await
        .unwrap()
        .unwrap();
}

async fn set_active(pool: &PgPool, flow: Uuid, active: bool) {
    let saved = flows::get(pool, DEFAULT_TENANT_ID, flow)
        .await
        .unwrap()
        .unwrap();
    let registrations = wormation_triggers::registrations(&saved.definition).unwrap();
    versions::set_active(pool, &saved, None, active, &registrations)
        .await
        .unwrap()
        .unwrap();
}

async fn health(pool: &PgPool, flow: Uuid) -> Health {
    triggers::list(pool, DEFAULT_TENANT_ID, flow).await.unwrap()[0]
        .stream
        .clone()
        .unwrap()
        .0
}

/// In the order in which the queue starts them.
async fn inputs(pool: &PgPool, flow: Uuid) -> Vec<Value> {
    sqlx::query_scalar("SELECT input FROM runs WHERE flow_id = $1 ORDER BY priority, run_after, id")
        .bind(flow)
        .fetch_all(pool)
        .await
        .unwrap()
}

async fn runs(pool: &PgPool, flow: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM runs WHERE flow_id = $1")
        .bind(flow)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn numbers(pool: &PgPool, flow: Uuid) -> Vec<usize> {
    inputs(pool, flow)
        .await
        .iter()
        .map(|input| input["data"].as_u64().unwrap() as usize)
        .collect()
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn replayed_events_start_one_run_each_in_order(pool: PgPool) {
    let total = 10_000;
    let server = Server::new(Script::Numbered {
        total,
        breaks: true,
    })
    .await;
    let flow = save(&pool, None, json!({"url":server.url})).await.id;
    let worker = Worker::new(&pool, 5).await;
    eventually(120, "all events", async || {
        runs(&pool, flow).await >= total as i64
    })
    .await;
    worker.stop().await;
    assert_eq!(numbers(&pool, flow).await, (1..=total).collect::<Vec<_>>());
    let health = health(&pool, flow).await;
    assert!(health.reconnects > 0 && health.possible_gaps == 0 && health.resumable);
    assert_eq!(server.requests().len() as u64, health.reconnects + 1);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn without_replay_only_events_sent_while_disconnected_are_missing(pool: PgPool) {
    let server = Server::new(Script::Live).await;
    let flow = save(&pool, None, json!({"url":server.url})).await.id;
    let worker = Worker::new(&pool, 5).await;
    eventually(30, "three connections", async || {
        health(&pool, flow).await.reconnects >= 3
    })
    .await;
    worker.stop().await;
    let received = numbers(&pool, flow).await;
    let sent = server.sent.lock().unwrap().clone();
    // The worker stopped somewhere in the last connection.
    assert!(received.len() >= 120);
    assert_eq!(received, sent[..received.len()]);
    assert!(received.last().unwrap() - received[0] >= received.len());
    let health = health(&pool, flow).await;
    assert_eq!(health.possible_gaps, health.reconnects);
    assert!(!health.resumable);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn a_lost_worker_is_replaced_and_cannot_save_events(pool: PgPool) {
    let server = Server::new(Script::Numbered {
        total: 50,
        breaks: false,
    })
    .await;
    let flow = save(&pool, None, json!({"url":server.url})).await.id;
    let lost = store::claim(&pool, Uuid::new_v4()).await.unwrap().unwrap();
    assert!(
        store::claim(&pool, Uuid::new_v4()).await.unwrap().is_none(),
        "one holder"
    );
    let event = || Event {
        key: Some([1; 32]),
        input: json!({"data":0}),
    };
    let health = Health::default();
    assert_eq!(
        store::commit(&pool, &lost, &[event(), event()], Some("0"), &health)
            .await
            .unwrap(),
        Some(1),
        "the same ID starts one run"
    );
    let worker = Worker::new(&pool, 5).await;
    let started = Instant::now();
    eventually(45, "takeover", async || runs(&pool, flow).await == 51).await;
    assert!(started.elapsed() > Duration::from_secs(20));
    let late = Event {
        key: None,
        input: json!({"data":99}),
    };
    assert_eq!(
        store::commit(&pool, &lost, &[late], Some("99"), &health)
            .await
            .unwrap(),
        None
    );
    store::release(&pool, &lost).await.unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(server.requests().len(), 1, "the new lease stays");
    worker.stop().await;
    assert_eq!(numbers(&pool, flow).await, (0..=50).collect::<Vec<_>>());
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn pause_disable_republish_and_shutdown_close_connections(pool: PgPool) {
    let server = Server::new(Script::Idle("id: 7\ndata: one\n\n")).await;
    let other = Server::new(Script::Idle("")).await;
    let config = json!({"url":server.url});
    let flow = save(&pool, None, config.clone()).await.id;
    let worker = Worker::new(&pool, 5).await;
    let connected = async |server: &Server, count| {
        eventually(5, "connections", async || server.open() == count).await;
    };
    connected(&server, 1).await;
    eventually(5, "first run", async || runs(&pool, flow).await == 1).await;

    workers::set_pause(&pool, Some(worker.instance), true, false)
        .await
        .unwrap();
    connected(&server, 0).await;
    // The connection closes before the lease release saves the status.
    eventually(5, "waiting status", async || {
        health(&pool, flow).await.status == Status::Waiting
    })
    .await;
    workers::set_pause(&pool, Some(worker.instance), false, false)
        .await
        .unwrap();
    connected(&server, 1).await;
    // Accepting the socket precedes reading and recording its HTTP headers.
    eventually(5, "resume request", async || server.requests().len() >= 2).await;
    assert!(server.requests()[1].contains("last-event-id: 7\r\n"));

    // Another address starts without the old position.
    publish(&pool, flow, json!({"url":other.url})).await;
    connected(&server, 0).await;
    connected(&other, 1).await;
    eventually(5, "new address request", async || {
        !other.requests().is_empty()
    })
    .await;
    assert!(!other.requests()[0].contains("last-event-id"));

    set_active(&pool, flow, false).await;
    connected(&other, 0).await;
    set_active(&pool, flow, true).await;
    connected(&other, 1).await;

    // Publishing an unchanged trigger keeps the connection.
    publish(&pool, flow, json!({"url":other.url})).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!((other.open(), other.requests().len()), (1, 2));

    publish(&pool, flow, config).await;
    connected(&server, 1).await;
    worker.stop().await;
    connected(&server, 0).await;
    // The lease was released, so the next worker does not wait for it to expire.
    let next = Worker::new(&pool, 5).await;
    connected(&server, 1).await;
    next.stop().await;
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn a_slow_database_pauses_reading(pool: PgPool) {
    let server = Server::new(Script::Flood).await;
    let flow = save(&pool, None, json!({"url":server.url})).await.id;
    let worker = Worker::new(&pool, 5).await;
    eventually(10, "first runs", async || runs(&pool, flow).await > 0).await;
    let mut lock = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE runs IN EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    let paused = server.bytes.load(SeqCst);
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(server.bytes.load(SeqCst), paused, "reading stopped");
    let before = runs(&pool, flow).await;
    lock.rollback().await.unwrap();
    eventually(10, "reading continues", async || {
        runs(&pool, flow).await > before + 20
    })
    .await;
    worker.stop().await;
    assert_eq!(health(&pool, flow).await.reconnects, 0);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn streams_beyond_the_limit_wait_for_a_slot(pool: PgPool) {
    let server = Server::new(Script::Idle("")).await;
    let mut flows = Vec::new();
    for _ in 0..3 {
        flows.push(save(&pool, None, json!({"url":server.url})).await.id);
    }
    let disabled = Worker::new(&pool, 0).await;
    let worker = Worker::new(&pool, 2).await;
    let statuses = async || {
        let mut statuses = Vec::new();
        for flow in &flows {
            statuses.push(health(&pool, *flow).await.status);
        }
        statuses
    };
    let count = async |status| statuses().await.iter().filter(|s| **s == status).count();
    eventually(5, "both slots", async || {
        count(Status::Connected).await == 2
    })
    .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!((server.open(), count(Status::Waiting).await), (2, 1));
    let more = Worker::new(&pool, 2).await;
    eventually(5, "third stream", async || {
        count(Status::Connected).await == 3
    })
    .await;
    for worker in [disabled, worker, more] {
        worker.stop().await;
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn unusable_responses_and_events_are_reported(pool: PgPool) {
    let target = Server::new(Script::Idle("")).await;
    let redirect: &'static str = Box::leak(
        format!(
            "HTTP/1.1 302 Found\r\nLocation: {}\r\nContent-Length: 0\r\n\r\n",
            target.url
        )
        .into_boxed_str(),
    );
    let big: &'static str = Box::leak(
        format!(
            "id: 1\ndata: {}\n\nid: bad\u{1}id\ndata: kept\n\n",
            "x".repeat(300 * 1024)
        )
        .into_boxed_str(),
    );
    let cases = [
        (
            Script::Raw("HTTP/1.1 204 No Content\r\n\r\n"),
            Status::Stopped,
            None,
            Some(204),
        ),
        (
            Script::Raw("HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n"),
            Status::Failed,
            Some(Problem::Credential),
            Some(401),
        ),
        (
            Script::Raw(redirect),
            Status::Reconnecting,
            Some(Problem::Response),
            Some(302),
        ),
        (
            Script::Raw(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 2\r\n\r\nhi",
            ),
            Status::Reconnecting,
            Some(Problem::Response),
            Some(200),
        ),
        (Script::Idle(big), Status::Connected, None, None),
    ];
    let worker = Worker::new(&pool, 10).await;
    let mut started = Vec::new();
    for (script, status, problem, code) in cases {
        let server = Server::new(script).await;
        let flow = save(&pool, None, json!({"url":server.url})).await.id;
        eventually(8, "reported health", async || {
            let health = health(&pool, flow).await;
            (health.status, health.problem, health.http_status) == (status, problem, code)
        })
        .await;
        started.push((server, flow));
    }
    let (_, last) = &started[4];
    eventually(5, "valid event", async || runs(&pool, *last).await == 1).await;
    let input = &inputs(&pool, *last).await[0];
    assert_eq!(
        (&input["id"], &input["data"]),
        (&Value::Null, &json!("kept"))
    );
    let skipped = health(&pool, *last).await;
    assert!(skipped.skipped_events == 1 && skipped.resumable);
    eventually(20, "repeated failure", async || {
        health(&pool, started[2].1).await.status == Status::Failed
    })
    .await;
    assert_eq!(target.requests().len(), 0, "redirects are not followed");
    // Neither a stopped stream nor a refused sign-in is tried again soon.
    assert_eq!(started[0].0.requests().len(), 1);
    assert_eq!(started[1].0.requests().len(), 1);
    worker.stop().await;
    let restarted = Worker::new(&pool, 10).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(started[0].0.requests().len(), 1);
    assert_eq!(health(&pool, started[0].1).await.status, Status::Stopped);
    // Activating the flow again tries once more.
    set_active(&pool, started[0].1, false).await;
    set_active(&pool, started[0].1, true).await;
    eventually(5, "second attempt", async || {
        started[0].0.requests().len() == 2
    })
    .await;
    restarted.stop().await;
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn events_are_filtered_and_credentials_redacted(pool: PgPool) {
    let server = Server::new(Script::Idle(
        "id: 1\nevent: created\ndata: {\"token\":\"s3cr3t-token\",\"n\":1}\n\n\
         id: 2\nevent: ignored\ndata: 2\n\ndata: 3\n\n",
    ))
    .await;
    let id = Uuid::new_v4();
    let config = json!({"url":server.url,"credential":id,"eventTypes":"created, message"});
    let flow = save(&pool, None, config).await.id;
    let worker = Worker::with(&pool, 5, {
        let url = server.url.clone();
        move |tenant, requested| {
            assert_eq!((tenant, requested), (DEFAULT_TENANT_ID, id));
            std::future::ready(Ok(bearer(&url)))
        }
    })
    .await;
    eventually(5, "two runs", async || runs(&pool, flow).await == 2).await;
    worker.stop().await;
    let inputs = inputs(&pool, flow).await;
    assert_eq!(inputs[0]["id"], "1");
    assert_eq!(inputs[0]["event"], "created");
    assert_eq!(inputs[0]["data"]["n"], 1);
    assert_eq!(
        (&inputs[1]["id"], &inputs[1]["event"]),
        (&Value::Null, &json!("message"))
    );
    assert!(!format!("{inputs:?}").contains(SECRET));
    assert!(server.requests()[0].contains(&format!("authorization: bearer {SECRET}")));
    let tenants: HashSet<Uuid> = sqlx::query_scalar("SELECT tenant_id FROM runs")
        .fetch_all(&pool)
        .await
        .unwrap()
        .into_iter()
        .collect();
    assert_eq!(tenants, [DEFAULT_TENANT_ID].into());
}

#[tokio::test]
async fn unsafe_destinations_are_refused_without_a_request() {
    let server = Server::new(Script::Idle("")).await;
    let port = Url::parse(&server.url).unwrap().port().unwrap();
    let deny = HttpOptions {
        deny_private_networks: true,
    };
    for url in [server.url.clone(), format!("http://localhost:{port}/")] {
        let error = open(&deny.streaming_client(), &deny, &url, None, None)
            .await
            .err()
            .unwrap();
        assert!(matches!(error.problem, Problem::Address | Problem::Network));
    }
    assert!(server.requests().is_empty());
    let allow = HttpOptions::default();
    let url = "http://events.invalid/";
    let error = open(
        &allow.streaming_client(),
        &allow,
        url,
        Some(bearer(url)),
        None,
    )
    .await
    .err()
    .unwrap();
    assert_eq!(error.problem, Problem::Credential);
}

#[tokio::test]
async fn a_sample_takes_the_first_matching_event() {
    let source = |url: &str| Source::Sse {
        url: url.into(),
        credential: None,
        event_types: vec!["wanted".into()],
    };
    let network = HttpOptions::default();
    let server = Server::new(Script::Idle(
        "data: 1\n\nevent: wanted\ndata: 2\n\nevent: wanted\ndata: 3\n\n",
    ))
    .await;
    let taken = sample(&source(&server.url), DEFAULT_TENANT_ID, &resolve, &network)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(taken["data"], 2);
    eventually(2, "connection closed", async || server.open() == 0).await;
    let server = Server::new(Script::Ends("data: 1\n\n")).await;
    let none = sample(&source(&server.url), DEFAULT_TENANT_ID, &resolve, &network).await;
    assert!(none.unwrap().is_none());
}
