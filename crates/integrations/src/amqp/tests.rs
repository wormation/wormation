//! Live tests need RabbitMQ on WORMATION_TEST_AMQP_PORT (guest/guest):
//! docker run -d -p 127.0.0.1:5672:5672 rabbitmq:4
use lapin::options::{ExchangeDeclareOptions, QueueBindOptions, QueueDeclareOptions};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use wormation_credentials::{CredentialResolver, ResolveError, SecretFields};
use wormation_db::{
    DEFAULT_TENANT_ID, PgPool,
    event_triggers::{self, Claim, Outcome, PollResult},
    flows, triggers,
};
use wormation_nodes::{ItemError, RunInfo};

use super::*;

fn credential(host: &str, port: u16, tls: &str) -> Resolved {
    Resolved {
        kind: "amqp".into(),
        public: [
            ("host".into(), host.into()),
            ("port".into(), port.to_string()),
            ("username".into(), "guest".into()),
            ("tls".into(), tls.into()),
        ]
        .into(),
        secrets: SecretFields::from_strings([("password".into(), "guest".into())].into()),
    }
}

fn port() -> Option<u16> {
    std::env::var("WORMATION_TEST_AMQP_PORT")
        .ok()
        .map(|port| port.parse().unwrap())
}

struct Fixture {
    credential: Resolved,
    channel: Channel,
    _connection: Connection,
    queue: String,
}

impl Fixture {
    async fn new(arguments: FieldTable) -> Option<Self> {
        let credential = credential("127.0.0.1", port()?, "disable");
        let (connection, channel) = connect(&credential).await.unwrap();
        let queue = format!("wormation-test-{}", Uuid::new_v4());
        let fixture = Self {
            credential,
            channel,
            _connection: connection,
            queue,
        };
        fixture.declare(&fixture.queue, arguments).await;
        Some(fixture)
    }

    async fn declare(&self, queue: &str, arguments: FieldTable) {
        // Expiring queues clean up after the test connection has closed.
        let mut arguments = arguments;
        arguments.insert("x-expires".into(), AMQPValue::LongInt(120_000));
        let options = QueueDeclareOptions {
            durable: true,
            ..Default::default()
        };
        self.channel
            .queue_declare(queue.into(), options, arguments)
            .await
            .unwrap();
    }

    async fn send(&self, payload: &[u8], id: Option<&str>) {
        let mut properties = BasicProperties::default();
        if let Some(id) = id {
            properties = properties.with_message_id(id.into());
        }
        let options = BasicPublishOptions::default();
        self.channel
            .basic_publish(
                "".into(),
                self.queue.as_str().into(),
                options,
                payload,
                properties,
            )
            .await
            .unwrap()
            .await
            .unwrap();
    }

    async fn count(&self, queue: &str) -> u32 {
        // Closing a connection returns its messages asynchronously.
        tokio::time::sleep(Duration::from_millis(300)).await;
        let options = QueueDeclareOptions {
            passive: true,
            ..Default::default()
        };
        self.channel
            .queue_declare(queue.into(), options, FieldTable::default())
            .await
            .unwrap()
            .message_count()
    }

    async fn read(&self, oversized: Oversized) -> Result<(Vec<Event>, Delivery), String> {
        read(&self.credential, &self.queue, oversized).await
    }
}

struct Resolver(u16);

#[async_trait]
impl CredentialResolver for Resolver {
    async fn resolve(&self, _: Uuid) -> Result<Resolved, ResolveError> {
        Ok(credential("127.0.0.1", self.0, "disable"))
    }
}

async fn publish(
    port: u16,
    config: Value,
    items: Vec<Value>,
    collect: bool,
) -> Result<(Vec<Value>, Vec<ItemError>), NodeError> {
    let mut config = config;
    config["credential"] = json!(Uuid::new_v4());
    let result = RabbitMq
        .execute(NodeContext {
            node_id: "publish",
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
            credentials: &Resolver(port),
            collect_item_errors: collect,
            cancellation: Default::default(),
            node_outputs: None,
            lineage: None,
            ai: None,
        })
        .await?;
    Ok(match result {
        NodeResult::Output(mut output) => (output.remove("main").unwrap(), Vec::new()),
        NodeResult::OutputWithErrors { mut output, errors } => {
            (output.remove("main").unwrap(), errors)
        }
        _ => panic!("expected output"),
    })
}

#[test]
fn payloads_become_json_text_or_base64() {
    for (data, expected) in [
        (&br#"{"id":7}"#[..], Some(json!({"id":7}))),
        (b"42", Some(json!(42))),
        (b"null", Some(json!(null))),
        (b"[1,2]", Some(json!([1, 2]))),
        (b"", Some(json!(""))),
        (b"{broken", Some(json!("{broken"))),
        (b"\xff\x00", None),
        // PostgreSQL cannot store these in a JSON column.
        (b"a\0b", None),
        (br#"{"a":["x\u0000y"]}"#, None),
    ] {
        assert_eq!(payload(data), expected, "{data:?}");
    }
}

#[test]
fn unusual_metadata_stays_storable() {
    let mut nested = FieldTable::default();
    nested.insert("count".into(), AMQPValue::LongLongInt(2));
    let mut headers = FieldTable::default();
    headers.insert(
        "x-death".into(),
        AMQPValue::FieldArray(vec![AMQPValue::FieldTable(nested)].into()),
    );
    headers.insert("binary".into(), AMQPValue::LongString(vec![0xff, 0].into()));
    headers.insert("nul".into(), AMQPValue::LongString("a\0".into()));
    headers.insert("float".into(), AMQPValue::Double(f64::NAN));
    let value = table(&headers);
    assert!(storable(&value));
    assert_eq!(
        value,
        json!({"x-death":[{"count":2}],"binary":"/wA=","nul":"YQA=","float":null})
    );
    assert_eq!(date(0), Some(json!("1970-01-01T00:00:00Z")));
    assert_eq!(date(1_790_000_000_000), None);
    assert_eq!(date(u64::MAX), None);
}

#[tokio::test]
async fn invalid_messages_are_refused_before_connecting() {
    // Nothing listens here, so a connection attempt would change the error.
    let broker = 1;
    for (config, expected) in [
        (json!({}), "enter the queue name"),
        (
            json!({"routingKey":"x".repeat(256)}),
            "routing key must have at most 255 bytes",
        ),
        (
            json!({"routingKey":"q","payload":"x".repeat(MAX_PAYLOAD + 1)}),
            "exceeds 256 KiB",
        ),
        (
            json!({"routingKey":"q","headers":[{"name":"a","value":"x".repeat(MAX_HEADERS)}]}),
            "headers exceed 32 KiB",
        ),
        (
            json!({"routingKey":"q","headers":{"a":"b"}}),
            "list of objects",
        ),
    ] {
        let error = publish(broker, config, vec![json!({})], false)
            .await
            .unwrap_err();
        assert!(error.to_string().contains(expected), "{error}");
    }
}

#[tokio::test]
#[ignore = "needs RabbitMQ on WORMATION_TEST_AMQP_PORT"]
async fn publishes_confirmed_messages_and_reports_refused_ones() {
    let Some(fixture) = Fixture::new(FieldTable::default()).await else {
        return;
    };
    test(&fixture.credential).await.unwrap();
    let exchange = format!("{}-exchange", fixture.queue);
    let options = ExchangeDeclareOptions {
        auto_delete: true,
        ..Default::default()
    };
    fixture
        .channel
        .exchange_declare(
            exchange.as_str().into(),
            lapin::ExchangeKind::Direct,
            options,
            FieldTable::default(),
        )
        .await
        .unwrap();
    fixture
        .channel
        .queue_bind(
            fixture.queue.as_str().into(),
            exchange.as_str().into(),
            "orders".into(),
            QueueBindOptions::default(),
            FieldTable::default(),
        )
        .await
        .unwrap();

    let config = json!({
        "exchange":"{{ $json.exchange }}","routingKey":"{{ $json.key }}","messageId":"{{ $json.id }}",
        "headers":[{"name":"source","value":"flow {{ $json.id }}"}],
    });
    let items = vec![
        json!({"exchange":"","key":fixture.queue,"id":"a"}),
        json!({"exchange":"","key":"missing-queue","id":"b"}),
        json!({"exchange":"missing-exchange","key":"orders","id":"c"}),
        json!({"exchange":exchange,"key":"orders","id":"d"}),
        json!({"exchange":exchange,"key":"orders"}),
    ];
    let (output, errors) = publish(port().unwrap(), config.clone(), items.clone(), true)
        .await
        .unwrap();
    assert_eq!(output.len(), 3);
    assert_eq!(
        output[0],
        json!({"exchange":"","routingKey":fixture.queue,"messageId":"a"})
    );
    assert_eq!(output[1]["exchange"], exchange);
    assert!(Uuid::parse_str(output[2]["messageId"].as_str().unwrap()).is_ok());
    assert_eq!(errors.len(), 2);
    assert!(errors[0].error.contains("NO_ROUTE"), "{}", errors[0].error);
    assert!(errors[1].error.contains("NOT_FOUND"), "{}", errors[1].error);
    assert!(
        publish(port().unwrap(), config, items, false)
            .await
            .is_err()
    );

    let (events, delivery) = fixture.read(Oversized::Stop).await.unwrap();
    // Three messages from the first call, and one before the second call failed.
    assert_eq!(events.len(), 4);
    let first = &events[0].input;
    assert_eq!(
        first["payload"],
        json!({"exchange":"","key":fixture.queue,"id":"a"})
    );
    assert_eq!(first["headers"], json!({"source":"flow a"}));
    assert_eq!(first["contentType"], "application/json");
    assert_eq!(first["messageId"], "a");
    assert_eq!(first["redelivered"], false);
    assert!(first["timestamp"].is_string());
    assert_eq!(events[1].input["exchange"], exchange);
    delivery.acknowledge().await.unwrap();
    assert_eq!(fixture.count(&fixture.queue).await, 0);

    let mut wrong = credential("127.0.0.1", port().unwrap(), "disable");
    wrong.secrets = SecretFields::from_strings([("password".into(), "wrong-secret".into())].into());
    let error = test(&wrong).await.unwrap_err();
    assert!(!error.contains("wrong-secret"), "{error}");
    let mut wrong = credential("127.0.0.1", port().unwrap(), "disable");
    wrong.public.insert("virtualHost".into(), "missing".into());
    assert!(test(&wrong).await.is_err());
}

/// Forwards to the broker, and closes both sides once the client sent `marker`.
async fn cutting_proxy(target: u16, marker: &'static [u8]) -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            tokio::spawn(async move {
                let broker = TcpStream::connect(("127.0.0.1", target)).await.unwrap();
                let (mut client_in, mut client_out) = client.into_split();
                let (mut broker_in, mut broker_out) = broker.into_split();
                let back = tokio::spawn(async move {
                    let _ = tokio::io::copy(&mut broker_in, &mut client_out).await;
                });
                let mut buffer = vec![0; 64 * 1024];
                while let Ok(read @ 1..) = client_in.read(&mut buffer).await {
                    let data = &buffer[..read];
                    if data.windows(marker.len()).any(|part| part == marker) {
                        back.abort();
                        let _ = back.await;
                        broker_out.write_all(data).await.unwrap();
                        tokio::time::sleep(Duration::from_millis(200)).await;
                        return;
                    }
                    broker_out.write_all(data).await.unwrap();
                }
            });
        }
    });
    port
}

#[tokio::test]
#[ignore = "needs RabbitMQ on WORMATION_TEST_AMQP_PORT"]
async fn a_lost_confirm_is_an_unknown_outcome_and_later_items_continue() {
    let Some(fixture) = Fixture::new(FieldTable::default()).await else {
        return;
    };
    let proxy = cutting_proxy(port().unwrap(), b"cut-here").await;
    let config = json!({"routingKey":fixture.queue,"payload":"{{ $json.text }}"});
    let items = ["one", "cut-here", "three"].map(|text| json!({"text":text}));
    let (output, errors) = publish(proxy, config, items.to_vec(), true).await.unwrap();
    assert_eq!(output.len(), 2);
    assert_eq!(errors.len(), 1);
    assert!(
        errors[0].error.contains("may have been published"),
        "{}",
        errors[0].error
    );
    // It was in fact published, exactly once.
    let (events, _delivery) = fixture.read(Oversized::Stop).await.unwrap();
    let payloads: Vec<_> = events
        .iter()
        .map(|event| event.input["payload"].clone())
        .collect();
    assert_eq!(payloads, ["one", "cut-here", "three"]);
}

#[tokio::test]
#[ignore = "needs RabbitMQ with TLS for localhost on WORMATION_TEST_AMQP_TLS_PORT, trusted through SSL_CERT_FILE"]
async fn tls_verifies_the_certificate_and_the_host_name() {
    let Ok(port) = std::env::var("WORMATION_TEST_AMQP_TLS_PORT") else {
        return;
    };
    let port = port.parse().unwrap();
    for mode in ["", "verify-full"] {
        test(&credential("localhost", port, mode)).await.unwrap();
    }
    let error = test(&credential("127.0.0.1", port, "")).await.unwrap_err();
    assert!(error.to_lowercase().contains("certificate"), "{error}");
    assert!(
        test(&credential("localhost", port, "disable"))
            .await
            .is_err()
    );
}

#[tokio::test]
#[ignore = "needs RabbitMQ on WORMATION_TEST_AMQP_PORT"]
async fn oversized_messages_stop_or_leave_the_queue() {
    let large = vec![b'x'; MAX_PAYLOAD + 1];
    for dead_letter in [false, true] {
        let mut arguments = FieldTable::default();
        let dead = format!("wormation-dead-{}", Uuid::new_v4());
        if dead_letter {
            arguments.insert(
                "x-dead-letter-exchange".into(),
                AMQPValue::LongString("".into()),
            );
            arguments.insert(
                "x-dead-letter-routing-key".into(),
                AMQPValue::LongString(dead.as_str().into()),
            );
        }
        let Some(fixture) = Fixture::new(arguments).await else {
            return;
        };
        fixture.declare(&dead, FieldTable::default()).await;
        fixture.send(b"first", None).await;
        fixture.send(&large, None).await;
        fixture.send(b"last", None).await;

        // Earlier messages start before the oversized one stops the trigger.
        let (events, delivery) = fixture.read(Oversized::Stop).await.unwrap();
        assert_eq!(events.len(), 1);
        delivery.acknowledge().await.unwrap();
        assert_eq!(fixture.count(&fixture.queue).await, 2);
        let error = fixture.read(Oversized::Stop).await.err().unwrap();
        assert!(error.contains("exceeds 256 KiB"), "{error}");
        assert_eq!(fixture.count(&fixture.queue).await, 2);

        let (events, delivery) = fixture.read(Oversized::Reject).await.unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].input["payload"], "last");
        delivery.acknowledge().await.unwrap();
        assert_eq!(fixture.count(&fixture.queue).await, 0);
        assert_eq!(fixture.count(&dead).await, u32::from(dead_letter));
    }
}

#[tokio::test]
#[ignore = "needs RabbitMQ on WORMATION_TEST_AMQP_PORT"]
async fn a_poll_is_ordered_and_bounded_and_a_sample_returns_the_message() {
    let Some(fixture) = Fixture::new(FieldTable::default()).await else {
        return;
    };
    assert_eq!(
        sample(&fixture.credential, &fixture.queue).await.unwrap(),
        None
    );
    assert!(sample(&fixture.credential, "missing-queue").await.is_err());
    let full = vec![b'x'; MAX_PAYLOAD];
    for _ in 0..3 {
        fixture.send(&full, Some("same")).await;
    }
    let value = sample(&fixture.credential, &fixture.queue)
        .await
        .unwrap()
        .unwrap();
    wormation_triggers::sample::validate_example(
        wormation_triggers::event::RABBITMQ,
        &json!({}),
        &value,
    )
    .unwrap();
    assert_eq!(fixture.count(&fixture.queue).await, 3);
    let (events, delivery) = fixture.read(Oversized::Stop).await.unwrap();
    assert_eq!(events.len(), 2, "a poll stays within 512 KiB");
    assert_eq!(events[0].key, events[1].key);
    assert_eq!(events[0].input["redelivered"], true);
    delivery.acknowledge().await.unwrap();
    let (_, delivery) = fixture.read(Oversized::Stop).await.unwrap();
    delivery.acknowledge().await.unwrap();

    for index in 0..105 {
        fixture.send(index.to_string().as_bytes(), None).await;
    }
    let (events, delivery) = fixture.read(Oversized::Stop).await.unwrap();
    let payloads: Vec<_> = events
        .iter()
        .map(|event| event.input["payload"].clone())
        .collect();
    assert_eq!(
        payloads,
        (0..100).map(|index| json!(index)).collect::<Vec<_>>()
    );
    // Dropping the delivery is what happens when the runs cannot be saved.
    drop(delivery);
    assert_eq!(fixture.count(&fixture.queue).await, 105);
}

struct Trigger<'a> {
    pool: &'a PgPool,
    flow: Uuid,
    credential: Uuid,
}

impl<'a> Trigger<'a> {
    async fn new(pool: &'a PgPool, fixture: &Fixture) -> Self {
        let credential = Uuid::new_v4();
        let definition = serde_json::from_value(json!({
            "nodes":[{"id":"rabbit","type":"trigger.rabbitmq","config":{
                "queue":fixture.queue,"credential":credential
            }}]
        }))
        .unwrap();
        let flow = flows::save(
            pool,
            DEFAULT_TENANT_ID,
            flows::Save {
                id: None,
                name: "RabbitMQ fixture",
                definition: &definition,
                enabled: true,
                settings: None,
                credentials: &[],
                registrations: &wormation_triggers::registrations(&definition).unwrap(),
            },
        )
        .await
        .unwrap()
        .unwrap();
        Self {
            pool,
            flow: flow.id,
            credential,
        }
    }

    async fn claim(&self) -> Option<Claim> {
        sqlx::query(
            "UPDATE trigger_registrations SET next_fire_at = now()
             WHERE flow_id = $1 AND poll_lease_until IS NULL",
        )
        .bind(self.flow)
        .execute(self.pool)
        .await
        .unwrap();
        event_triggers::claim(self.pool).await.unwrap()
    }

    async fn poll(&self, claim: Claim) {
        let resolve = |tenant, id| async move {
            assert_eq!((tenant, id), (DEFAULT_TENANT_ID, self.credential));
            Ok(credential("127.0.0.1", port().unwrap(), "disable"))
        };
        let rss = crate::rss::RssClient::new();
        crate::events::poll(self.pool, &rss, None, claim, resolve).await;
    }

    async fn release(&self) {
        sqlx::query("UPDATE trigger_registrations SET poll_lease_until = NULL WHERE flow_id = $1")
            .bind(self.flow)
            .execute(self.pool)
            .await
            .unwrap();
    }

    async fn outcome(&self) -> Option<Outcome> {
        triggers::list(self.pool, DEFAULT_TENANT_ID, self.flow)
            .await
            .unwrap()[0]
            .poll
            .outcome
    }

    async fn runs(&self) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM runs WHERE flow_id = $1")
            .bind(self.flow)
            .fetch_one(self.pool)
            .await
            .unwrap()
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres and RabbitMQ on WORMATION_TEST_AMQP_PORT"]
async fn two_workers_start_every_message_once(pool: PgPool) {
    let Some(fixture) = Fixture::new(FieldTable::default()).await else {
        return;
    };
    for index in 0..250 {
        fixture
            .send(format!("{{\"index\":{index}}}").as_bytes(), None)
            .await;
    }
    let trigger = Trigger::new(&pool, &fixture).await;
    let first = trigger.claim().await.unwrap();
    assert!(
        trigger.claim().await.is_none(),
        "one worker holds the lease"
    );
    trigger.poll(first).await;
    assert_eq!(trigger.runs().await, 100);
    let worker = || async {
        for _ in 0..10 {
            if let Some(claim) = trigger.claim().await {
                trigger.poll(claim).await;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    tokio::join!(worker(), worker());
    let distinct: i64 = sqlx::query_scalar(
        "SELECT count(DISTINCT input->'payload'->>'index') FROM runs WHERE flow_id = $1",
    )
    .bind(trigger.flow)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((trigger.runs().await, distinct), (250, 250));
    assert_eq!(fixture.count(&fixture.queue).await, 0);
    assert_eq!(trigger.outcome().await, Some(Outcome::NoRuns));
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres and RabbitMQ on WORMATION_TEST_AMQP_PORT"]
async fn a_worker_lost_before_acknowledging_repeats_only_messages_without_an_id(pool: PgPool) {
    let Some(fixture) = Fixture::new(FieldTable::default()).await else {
        return;
    };
    let trigger = Trigger::new(&pool, &fixture).await;
    fixture.send(b"with", Some("order-1")).await;
    fixture.send(b"without", None).await;
    let claim = trigger.claim().await.unwrap();
    let (events, delivery) = fixture.read(Oversized::Stop).await.unwrap();
    let result = PollResult::Success {
        events,
        cursor: None,
    };
    assert_eq!(
        event_triggers::finish(&pool, &claim, result).await.unwrap(),
        Some(2)
    );
    drop(delivery);
    assert_eq!(fixture.count(&fixture.queue).await, 2);

    let claim = trigger.claim().await.unwrap();
    trigger.poll(claim).await;
    assert_eq!(trigger.runs().await, 3);
    assert_eq!(fixture.count(&fixture.queue).await, 0);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres and RabbitMQ on WORMATION_TEST_AMQP_PORT"]
async fn unsaved_messages_return_to_the_queue(pool: PgPool) {
    let Some(fixture) = Fixture::new(FieldTable::default()).await else {
        return;
    };
    let trigger = Trigger::new(&pool, &fixture).await;
    // NUL characters must not make the commit fail.
    fixture.send(br#"{"a":"\u0000"}"#, None).await;
    fixture.send(b"second", None).await;

    let claim = trigger.claim().await.unwrap();
    sqlx::query("ALTER TABLE trigger_deliveries RENAME TO unavailable")
        .execute(&pool)
        .await
        .unwrap();
    trigger.poll(claim).await;
    assert_eq!(fixture.count(&fixture.queue).await, 2);
    sqlx::query("ALTER TABLE unavailable RENAME TO trigger_deliveries")
        .execute(&pool)
        .await
        .unwrap();

    // A worker whose lease was taken over cannot commit either.
    trigger.release().await;
    let stale = trigger.claim().await.unwrap();
    trigger.release().await;
    let current = trigger.claim().await.unwrap();
    trigger.poll(stale).await;
    assert_eq!(
        (trigger.runs().await, fixture.count(&fixture.queue).await),
        (0, 2)
    );
    trigger.poll(current).await;
    assert_eq!(
        (trigger.runs().await, fixture.count(&fixture.queue).await),
        (2, 0)
    );

    fixture.send(&vec![b'x'; MAX_PAYLOAD + 1], None).await;
    let claim = trigger.claim().await.unwrap();
    trigger.poll(claim).await;
    assert_eq!(trigger.outcome().await, Some(Outcome::SourceError));
    assert_eq!(fixture.count(&fixture.queue).await, 1);
}

#[tokio::test]
#[ignore = "needs RabbitMQ on WORMATION_TEST_AMQP_PORT"]
async fn queues_that_cannot_be_polled_are_explained() {
    let Some(fixture) = Fixture::new(FieldTable::default()).await else {
        return;
    };
    let stream = format!("wormation-test-{}", Uuid::new_v4());
    let mut arguments = FieldTable::default();
    arguments.insert(
        "x-queue-type".into(),
        AMQPValue::LongString("stream".into()),
    );
    let durable = QueueDeclareOptions {
        durable: true,
        ..Default::default()
    };
    fixture
        .channel
        .queue_declare(stream.as_str().into(), durable, arguments)
        .await
        .unwrap();
    let exclusive = format!("wormation-test-{}", Uuid::new_v4());
    let options = QueueDeclareOptions {
        exclusive: true,
        ..Default::default()
    };
    fixture
        .channel
        .queue_declare(exclusive.as_str().into(), options, FieldTable::default())
        .await
        .unwrap();
    for (queue, expected) in [
        (stream.as_str(), "not supported by stream queues"),
        (exclusive.as_str(), "exclusive access"),
        ("missing", "no queue 'missing'"),
    ] {
        let error = read(&fixture.credential, queue, Oversized::Stop)
            .await
            .err()
            .unwrap();
        assert!(error.contains(expected), "{error}");
        let error = sample(&fixture.credential, queue).await.unwrap_err();
        assert!(error.contains(expected), "{error}");
    }
    fixture
        .channel
        .queue_delete(stream.as_str().into(), Default::default())
        .await
        .unwrap();
}
