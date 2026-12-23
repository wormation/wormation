use std::{future::Future, path::Path, sync::Arc, time::Duration};

use async_trait::async_trait;
use cap_std::{ambient_authority, fs::Dir};
use feed_rs::model::Entry;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use wormation_credentials::Resolved;
use wormation_db::{
    PgPool, Uuid,
    event_triggers::{self, Claim, Event},
    trigger_samples::{self, Outcome},
};
use wormation_nodes::{
    CredentialField, HttpOptions, Node, NodeContext, NodeDescriptor, NodeError, NodeResult,
    Registry,
};
use wormation_triggers::{
    Kind,
    event::{FILE, IMAP, KAFKA, MQTT, RABBITMQ, RSS, Source},
};

use super::rss::{ReadMode, RssClient};

const MAX_FILE_ENTRIES: usize = 1_000;

#[derive(Clone)]
struct Trigger {
    legacy: bool,
    kind: &'static str,
    title: &'static str,
    icon: &'static str,
    field: &'static str,
    label: &'static str,
    rss: Arc<RssClient>,
}

pub fn register(registry: &mut Registry) {
    let rss = Arc::new(RssClient::new());
    for (kind, title, icon, field, label) in [
        (RSS, "RSS Feed", "rss", "url", "Feed URL"),
        (
            FILE,
            "File Trigger",
            "folder-search",
            "directory",
            "Directory",
        ),
        (IMAP, "IMAP Trigger", "inbox", "mailbox", "Mailbox"),
        (KAFKA, "Kafka Trigger", "brand:kafka", "topic", "Topic"),
        (MQTT, "MQTT Trigger", "brand:mqtt", "topic", "Topic"),
    ] {
        let trigger = Trigger {
            legacy: true,
            kind,
            title,
            icon,
            field,
            label,
            rss: rss.clone(),
        };
        registry.register(Arc::new(trigger.clone()));
        registry
            .register_version(
                2,
                Arc::new(Trigger {
                    legacy: false,
                    ..trigger
                }),
            )
            .expect("event trigger v2");
    }
    registry.register(Arc::new(Trigger {
        legacy: false,
        kind: RABBITMQ,
        title: "RabbitMQ Trigger",
        icon: "brand:rabbitmq",
        field: "queue",
        label: "Queue",
        rss,
    }));
}

#[async_trait]
impl Node for Trigger {
    fn descriptor(&self) -> NodeDescriptor {
        let credentials: &'static [CredentialField] = match self.kind {
            IMAP => &[CredentialField {
                field: "credential",
                types: &["imap"],
                required: true,
            }],
            KAFKA => &[CredentialField {
                field: "credential",
                types: &["kafka"],
                required: true,
            }],
            MQTT => &[CredentialField {
                field: "credential",
                types: &["mqtt"],
                required: true,
            }],
            RABBITMQ => super::amqp::CREDENTIAL,
            _ => &[],
        };
        let mut fields = vec![
            json!({"name":self.field,"label":self.label,"type":"string","required":true}),
            json!({"name":"intervalSeconds","label":"Poll interval (seconds)","type":"number","default":60}),
        ];
        if self.kind == IMAP {
            fields[0]["default"] = json!("INBOX");
        }
        if !credentials.is_empty() {
            fields.push(json!({"name":"credential","label":"Credential","type":"credential","required":true}));
        }
        if self.kind == KAFKA {
            fields
                .push(json!({"name":"partition","label":"Partition","type":"number","default":0}));
        }
        if self.kind == RABBITMQ {
            fields[0]["description"] =
                json!("An existing queue. Every message it delivers starts a run.");
            fields.push(json!({"name":"oversized","label":"Oversized messages","type":"select","default":"stop","options":[
                {"value":"stop","label":"Stop the trigger"},
                {"value":"reject","label":"Reject"},
            ],"description":"Applies above 256 KiB. Stop leaves the message in the queue and reports an error. Reject discards it, or moves it to the dead-letter exchange if the queue has one."}));
        }
        NodeDescriptor {
            kind: self.kind.into(),
            display_name: self.title.into(),
            category: "Triggers".into(),
            description: if self.kind == RSS {
                "Start a run for each new feed entry. Run manually to fetch the latest entry."
            } else if self.kind == RABBITMQ {
                "Start a run for each message in a queue, at least once. A redelivered message starts no second run if it has a message ID."
            } else {
                "Start a run for each newly discovered event."
            }
            .into(),
            icon: self.icon.into(),
            inputs: Vec::new(),
            outputs: vec!["main".into()],
            dynamic_outputs: false,
            trigger: true,
            config_schema: json!({"fields":fields}),
            credentials,
        }
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        if self.kind == RSS
            && ctx.run.manual
            && (ctx.run.input.is_null()
                || ctx.run.input.as_object().is_some_and(|obj| obj.is_empty()))
        {
            let url = ctx.config["url"]
                .as_str()
                .ok_or_else(|| NodeError::Config("enter a feed URL".into()))?;
            let latest = latest_rss(&self.rss, url)
                .await?
                .ok_or_else(|| NodeError::Execution("feed contains no entries".into()))?;
            return Ok(NodeResult::main(vec![latest]));
        }
        // Historical event nodes ignored non-object manual inputs, including
        // mixed lists. Preserve that output only on v1 snapshots.
        if self.legacy
            && !ctx.run.input.is_object()
            && !ctx
                .run
                .input
                .as_array()
                .is_some_and(|rows| rows.iter().all(Value::is_object))
        {
            return Ok(NodeResult::main(Vec::new()));
        }
        Ok(NodeResult::main(ctx.take_main()))
    }
}

async fn latest_rss(rss: &RssClient, url: &str) -> Result<Option<Value>, NodeError> {
    // max_by_key takes the last entry on ties; prefer the first in feed order.
    Ok(rss
        .read(url, ReadMode::Trigger)
        .await?
        .into_iter()
        .rev()
        .max_by_key(|entry| entry.published.or(entry.updated))
        .map(|entry| rss_event(entry).input))
}

/// Read one preview event without consulting or advancing production trigger state.
pub async fn sample<F>(
    source: &Source,
    tenant: Uuid,
    resolve: impl Fn(Uuid, Uuid) -> F,
    network: &HttpOptions,
) -> Result<Option<Value>, String>
where
    F: Future<Output = Result<Resolved, String>>,
{
    let credential = |id, kind| {
        let resolve = resolve(tenant, id);
        async move {
            let credential = resolve
                .await
                .map_err(|_| "the sample credential is unavailable")?;
            if credential.kind == kind {
                Ok::<_, &str>(credential)
            } else {
                Err("select a compatible sample credential")
            }
        }
    };
    match source {
        Source::Sse { .. } => super::sse::sample(source, tenant, &resolve, network).await,
        Source::Rss { url } => latest_rss(&RssClient::new(), url)
            .await
            .map_err(|error| error.to_string()),
        Source::File { directory } => {
            let directory = directory.clone();
            tokio::task::spawn_blocking(move || {
                let root = std::env::var_os("WORMATION_EVENT_FILE_ROOT")
                    .ok_or("file triggers need WORMATION_EVENT_FILE_ROOT")?;
                let root = Dir::open_ambient_dir(root, ambient_authority())
                    .and_then(|root| root.open_dir(tenant.to_string()))
                    .map_err(|_| "the tenant file root is unavailable")?;
                latest_file(&root, Path::new(&directory))
            })
            .await
            .map_err(|_| "could not read file metadata")?
        }
        Source::Imap {
            credential: id,
            mailbox,
        } => {
            let credential = credential(*id, "imap").await?;
            super::imap::sample(&credential, mailbox)
                .await
                .map_err(|error| credential.secrets.redact(&error))
        }
        Source::Kafka {
            credential: id,
            topic,
            partition,
        } => {
            let credential = credential(*id, "kafka").await?;
            super::brokers::sample_kafka(&credential, topic, *partition)
                .await
                .map_err(|error| credential.secrets.redact(&error))
        }
        Source::Mqtt {
            credential: id,
            topic,
        } => {
            let credential = credential(*id, "mqtt").await?;
            super::mqtt::sample(&credential, topic)
                .await
                .map_err(|error| credential.secrets.redact(&error))
        }
        Source::Rabbitmq {
            credential: id,
            queue,
            ..
        } => {
            let credential = credential(*id, "amqp").await?;
            super::amqp::sample(&credential, queue)
                .await
                .map_err(|error| credential.secrets.redact(&error))
        }
    }
}

pub async fn run<F>(pool: PgPool, resolve: impl Fn(Uuid, Uuid) -> F + Clone + Send + Sync + 'static)
where
    F: Future<Output = Result<Resolved, String>> + Send + 'static,
{
    let root =
        std::env::var_os("WORMATION_EVENT_FILE_ROOT").and_then(|path| match Dir::open_ambient_dir(
            path,
            ambient_authority(),
        ) {
            Ok(dir) => Some(Arc::new(dir)),
            Err(error) => {
                tracing::warn!(%error, "could not open file trigger root");
                None
            }
        });
    let rss = Arc::new(RssClient::new());
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut tasks = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            result = tasks.join_next(), if !tasks.is_empty() => {
                if let Some(Err(error)) = result {
                    tracing::warn!(%error, "event poll task stopped");
                }
            }
            _ = tick.tick() => {
                while tasks.len() < 4 {
                    match event_triggers::claim(&pool).await {
                        Ok(Some(claim)) => {
                            let (pool, rss, root) = (pool.clone(), rss.clone(), root.clone());
                            let resolve = resolve.clone();
                            tasks.spawn(async move { poll(&pool, &rss, root, claim, resolve).await });
                        }
                        Ok(None) => break,
                        Err(error) => {
                            tracing::warn!(%error, "could not claim event triggers");
                            break;
                        }
                    }
                }
            }
        }
    }
}

pub async fn run_samples<F>(pool: PgPool, resolve: impl Fn(Uuid, Uuid) -> F, network: HttpOptions)
where
    F: Future<Output = Result<Resolved, String>>,
{
    let mut tick = tokio::time::interval(Duration::from_millis(500));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        let job = match trigger_samples::claim(&pool).await {
            Ok(Some(job)) => job,
            Ok(None) => continue,
            Err(error) => {
                tracing::warn!(%error, "could not claim trigger sample");
                continue;
            }
        };
        let result = tokio::time::timeout(
            Duration::from_secs(15),
            sample(&job.worker_source.0, job.tenant_id, &resolve, &network),
        )
        .await;
        let outcome = match result {
            Ok(Ok(Some(value))) => Outcome::from_input(value),
            Ok(Ok(None)) => Outcome::Empty,
            Ok(Err(_)) => Outcome::SourceError,
            Err(_) => Outcome::TimedOut,
        };
        if let Err(error) = trigger_samples::finish(&pool, job, outcome).await {
            tracing::warn!(%error, "could not finish trigger sample");
        }
    }
}

#[derive(Default)]
struct Batch {
    events: Vec<Event>,
    cursor: Option<Value>,
    delivery: Option<Delivery>,
}

/// Messages that the broker keeps until their runs are committed.
enum Delivery {
    Mqtt(super::mqtt::MqttDelivery),
    RabbitMq(Box<super::amqp::Delivery>),
}

impl Delivery {
    async fn acknowledge(self) -> Result<(), String> {
        match self {
            Self::Mqtt(delivery) => delivery.acknowledge().await,
            Self::RabbitMq(delivery) => delivery.acknowledge().await,
        }
    }
}

pub(super) async fn poll<F>(
    pool: &PgPool,
    rss: &RssClient,
    root: Option<Arc<Dir>>,
    claim: Claim,
    resolve: impl Fn(Uuid, Uuid) -> F,
) where
    F: Future<Output = Result<Resolved, String>>,
{
    let Kind::Poll(poll) = &claim.config.0 else {
        return;
    };
    let tenant = claim.tenant_id;
    let credential = |id, kind| {
        let resolve = resolve(tenant, id);
        async move {
            let credential = resolve.await?;
            if credential.kind == kind {
                Ok::<_, String>(credential)
            } else {
                Err("incompatible event credential".into())
            }
        }
    };
    let discover = async {
        let batch = match &poll.source {
            Source::Sse { .. } => return Err("this source is not polled".into()),
            Source::Rss { url } => Batch {
                events: rss
                    .read(url, ReadMode::Trigger)
                    .await
                    .map_err(|error| error.to_string())?
                    .into_iter()
                    .rev()
                    .map(rss_event)
                    .collect(),
                ..Default::default()
            },
            Source::File { directory } => {
                let root = root.ok_or("file triggers need WORMATION_EVENT_FILE_ROOT")?;
                let directory = directory.clone();
                let events = tokio::task::spawn_blocking(move || {
                    let tenant = root
                        .open_dir(tenant.to_string())
                        .map_err(|error| error.to_string())?;
                    files(&tenant, Path::new(&directory))
                })
                .await
                .map_err(|error| error.to_string())??;
                Batch {
                    events,
                    ..Default::default()
                }
            }
            Source::Imap {
                credential: id,
                mailbox,
            } => {
                let credential = credential(*id, "imap").await?;
                let (events, cursor) = super::imap::read(&credential, mailbox, &claim.state.0)
                    .await
                    .map_err(|error| credential.secrets.redact(&error))?;
                Batch {
                    events,
                    cursor: Some(cursor),
                    delivery: None,
                }
            }
            Source::Kafka {
                credential: id,
                topic,
                partition,
            } => {
                let credential = credential(*id, "kafka").await?;
                let (events, cursor) =
                    super::brokers::read_kafka(&credential, topic, *partition, &claim.state.0)
                        .await
                        .map_err(|error| credential.secrets.redact(&error))?;
                Batch {
                    events,
                    cursor: Some(cursor),
                    delivery: None,
                }
            }
            Source::Mqtt {
                credential: id,
                topic,
            } => {
                let credential = credential(*id, "mqtt").await?;
                let (events, mqtt) = super::mqtt::read(&credential, topic, claim.mqtt_session_id())
                    .await
                    .map_err(|error| credential.secrets.redact(&error))?;
                Batch {
                    events,
                    cursor: None,
                    delivery: Some(Delivery::Mqtt(mqtt)),
                }
            }
            Source::Rabbitmq {
                credential: id,
                queue,
                oversized,
            } => {
                let credential = credential(*id, "amqp").await?;
                let (events, delivery) = super::amqp::read(&credential, queue, *oversized)
                    .await
                    .map_err(|error| credential.secrets.redact(&error))?;
                Batch {
                    events,
                    cursor: None,
                    delivery: Some(Delivery::RabbitMq(Box::new(delivery))),
                }
            }
        };
        Ok::<Batch, String>(batch)
    };
    let (result, delivery) = match tokio::time::timeout(super::TIMEOUT, discover).await {
        Ok(Ok(batch)) => (
            event_triggers::PollResult::Success {
                events: batch.events,
                cursor: batch.cursor,
            },
            batch.delivery,
        ),
        Ok(Err(error)) => {
            tracing::warn!(%error, flow_id = %claim.flow_id, node_id = %claim.node_id, "event poll failed");
            (event_triggers::PollResult::SourceError, None)
        }
        Err(_) => {
            tracing::warn!(flow_id = %claim.flow_id, node_id = %claim.node_id, "event poll timed out");
            (event_triggers::PollResult::TimedOut, None)
        }
    };
    match event_triggers::finish(pool, &claim, result).await {
        Ok(Some(_)) => {
            if let Some(delivery) = delivery
                && let Err(error) = delivery.acknowledge().await
            {
                tracing::warn!(%error, flow_id = %claim.flow_id, "could not acknowledge committed deliveries");
            }
        }
        Ok(None) => {}
        Err(error) => {
            tracing::warn!(%error, flow_id = %claim.flow_id, node_id = %claim.node_id, "could not commit events");
        }
    }
}

fn rss_event(entry: Entry) -> Event {
    let key = Sha256::digest(entry.id.as_bytes()).into();
    let input = json!({
        "id": entry.id, "title": entry.title.map(|title| title.content),
        "published": entry.published, "updated": entry.updated,
        "links": entry.links.into_iter().map(|link| link.href).collect::<Vec<_>>(),
        "summary": entry.summary.map(|summary| summary.content),
    });
    Event { key, input }
}

fn files(root: &Dir, directory: &Path) -> Result<Vec<Event>, String> {
    let dir = root
        .open_dir(directory)
        .map_err(|error| error.to_string())?;
    let mut output = Vec::new();
    for (index, entry) in dir
        .entries()
        .map_err(|error| error.to_string())?
        .enumerate()
    {
        if index == MAX_FILE_ENTRIES {
            return Err("file trigger directory contains more than 1000 entries".into());
        }
        let entry = entry.map_err(|error| error.to_string())?;
        if !entry
            .file_type()
            .map_err(|error| error.to_string())?
            .is_file()
        {
            continue;
        }
        let metadata = entry.metadata().map_err(|error| error.to_string())?;
        let modified = metadata
            .modified()
            .map_err(|error| error.to_string())?
            .into_std();
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let modified = chrono::DateTime::<chrono::Utc>::from(modified);
        let key = Sha256::digest(format!("{name}\0{modified:?}\0{}", metadata.len())).into();
        let input = json!({"name": name, "directory": directory, "modifiedAt": modified, "size": metadata.len()});
        output.push(Event { key, input });
    }
    Ok(output)
}

fn latest_file(root: &Dir, directory: &Path) -> Result<Option<Value>, String> {
    Ok(files(root, directory)?
        .into_iter()
        .max_by_key(|event| {
            let modified = event.input["modifiedAt"]
                .as_str()
                .and_then(|date| chrono::DateTime::parse_from_rfc3339(date).ok());
            (
                modified,
                event.input["name"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .map(|event| event.input))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };
    use wormation_credentials::NoCredentials;
    use wormation_nodes::RunInfo;

    #[test]
    fn full_catalog_declares_all_trigger_inputs() {
        let mut registry = Registry::with_builtins(&wormation_nodes::BuiltinOptions::default());
        register(&mut registry);
        crate::sse::register(&mut registry);
        let descriptors = registry.descriptors();
        let triggers = descriptors
            .iter()
            .filter(|node| node.trigger)
            .collect::<Vec<_>>();
        assert_eq!(triggers.len(), 15);
        for node in triggers {
            assert!(
                node.trigger_input().is_some(),
                "missing contract for {}",
                node.kind
            );
        }
    }

    #[test]
    fn file_sample_uses_only_regular_file_metadata() {
        let parent = Dir::open_ambient_dir(std::env::temp_dir(), ambient_authority()).unwrap();
        let directory = format!("wormation-trigger-test-{}", Uuid::new_v4());
        parent.create_dir(&directory).unwrap();
        let root = parent.open_dir(&directory).unwrap();
        root.create_dir("incoming").unwrap();
        let empty = latest_file(&root, Path::new("incoming")).unwrap();
        root.create_dir("incoming/subdir").unwrap();
        root.write("incoming/data.txt", b"private file contents")
            .unwrap();
        let latest = latest_file(&root, Path::new("incoming")).unwrap();
        let poll = files(&root, Path::new("incoming")).unwrap();
        let escaped = latest_file(&root, Path::new("../"));
        parent.remove_dir_all(directory).unwrap();
        assert!(empty.is_none());
        let file = latest.unwrap();
        wormation_triggers::sample::validate_example(FILE, &json!({}), &file).unwrap();
        assert_eq!(file["name"], "data.txt");
        assert_eq!(file["size"], 21);
        assert!(!file.to_string().contains("private file contents"));
        assert_eq!(poll[0].input, file);
        assert!(escaped.is_err());
    }

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn slow_sample_times_out_without_completing_a_production_poll(pool: PgPool) {
        use wormation_db::{DEFAULT_TENANT_ID, flows, trigger_samples::Acquisition};

        let tenant = DEFAULT_TENANT_ID;
        let credential = Uuid::new_v4();
        let actor = Uuid::new_v4();
        let graph = serde_json::from_value(json!({
            "nodes": [{"id":"mail","type":IMAP,"config":{"credential":credential,"mailbox":"INBOX"}}]
        })).unwrap();
        let flow = flows::save(
            &pool,
            tenant,
            flows::Save {
                id: None,
                name: "Sample timeout fixture",
                definition: &graph,
                enabled: true,
                settings: None,
                credentials: &[],
                registrations: &wormation_triggers::registrations(&graph).unwrap(),
            },
        )
        .await
        .unwrap()
        .unwrap();
        let sample = trigger_samples::create(
            &pool,
            trigger_samples::Selection {
                tenant,
                actor,
                flow: flow.id,
                node: "mail",
                draft_key: &[1; 32],
            },
            Acquisition::Read(&Source::Imap {
                credential,
                mailbox: "INBOX".into(),
            }),
        )
        .await
        .unwrap()
        .unwrap();
        let started = tokio::time::Instant::now();
        let worker = tokio::spawn(run_samples(
            pool.clone(),
            |_, _| std::future::pending(),
            HttpOptions::default(),
        ));
        let status = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let result = trigger_samples::get(&pool, tenant, actor, sample.id)
                    .await
                    .unwrap()
                    .unwrap();
                if result.status != "pending" {
                    break result.status;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await;
        worker.abort();
        assert_eq!(status.unwrap(), "timed_out");
        assert!(started.elapsed() >= Duration::from_secs(15));
        let health = wormation_db::triggers::list(&pool, tenant, flow.id)
            .await
            .unwrap();
        assert!(health[0].poll.last_attempt_at.is_none());
        assert_eq!(
            wormation_db::runs::list(&pool, tenant, flow.id, 10, 0)
                .await
                .unwrap()
                .1,
            0
        );
    }

    async fn serve_feeds(feeds: [&'static str; 2]) -> (Value, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let config = json!({"url": format!("http://{}/feed", listener.local_addr().unwrap())});
        let server = tokio::spawn(async move {
            for feed in feeds {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = [0; 1024];
                assert!(socket.read(&mut request).await.unwrap() > 0);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{feed}",
                    feed.len()
                );
                socket.write_all(response.as_bytes()).await.unwrap();
            }
        });
        (config, server)
    }

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn rss_polls_enqueue_one_normalized_event_per_unseen_story(pool: PgPool) {
        use wormation_db::{DEFAULT_TENANT_ID, flows};

        let (config, server) = serve_feeds([
            r#"<rss version="2.0"><channel><title>News</title>
               <item><guid>old</guid><title>First</title></item></channel></rss>"#,
            r#"<rss version="2.0"><channel><title>News</title>
               <item><guid>new</guid><title>Breaking</title><link>https://example.org/news</link>
               <description>Details</description><pubDate>Sat, 19 Dec 2026 12:00:00 GMT</pubDate></item>
               <item><guid>old</guid><title>Edited</title></item></channel></rss>"#,
        ]).await;
        let tenant = DEFAULT_TENANT_ID;
        let definition = serde_json::from_value(json!({
            "nodes":[{"id":"news","type":RSS,"config":config}]
        }))
        .unwrap();
        let flow = flows::save(
            &pool,
            tenant,
            flows::Save {
                id: None,
                name: "News",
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
        let rss = RssClient::with_policy(HttpOptions::default());
        for _ in 0..2 {
            sqlx::query("UPDATE trigger_registrations SET next_fire_at = now() WHERE tenant_id = $1 AND flow_id = $2")
                .bind(tenant).bind(flow.id).execute(&pool).await.unwrap();
            let claim = event_triggers::claim(&pool).await.unwrap().unwrap();
            poll(&pool, &rss, None, claim, |_, _| async {
                panic!("unexpected credential")
            })
            .await;
        }
        server.await.unwrap();
        let events: Vec<Value> = sqlx::query_scalar(
            "SELECT input FROM runs WHERE tenant_id = $1 AND flow_id = $2 AND trigger_node = 'news' ORDER BY input->>'title'",
        ).bind(tenant).bind(flow.id).fetch_all(&pool).await.unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[1]["title"], "First");
        assert_eq!(
            events[0],
            json!({
                "id":"new", "title":"Breaking", "links":["https://example.org/news"],
                "summary":"Details", "published":"2026-12-19T12:00:00Z", "updated":"2026-12-19T12:00:00Z",
            })
        );
    }

    #[tokio::test]
    async fn manual_rss_without_sample_fetches_only_the_newest_entry() {
        let feed = r#"<rss version="2.0"><channel>
            <title>Example</title><link>https://example.com/</link><description>Example feed</description>
            <item><guid>older</guid><title>Older</title><pubDate>Mon, 7 Dec 2026 10:00:00 GMT</pubDate></item>
            <item><guid>newest</guid><title>Newest</title><pubDate>Wed, 9 Dec 2026 10:00:00 GMT</pubDate></item>
            <item><guid>undated</guid><title>Undated</title></item>
        </channel></rss>"#;
        let (config, server) = serve_feeds([feed, feed]).await;
        let trigger = Trigger {
            legacy: false,
            kind: RSS,
            title: "RSS Feed",
            icon: "rss",
            field: "url",
            label: "Feed URL",
            rss: Arc::new(RssClient::with_policy(HttpOptions::default())),
        };
        let empty = json!({});
        let sample = json!({"id": "sample"});
        let context = |manual, input| NodeContext {
            node_id: "rss",
            config: &config,
            inputs: wormation_nodes::PortItems::from([("main".into(), vec![Value::clone(input)])]),
            run: RunInfo {
                timezone: Default::default(),
                run_id: "run",
                tenant_id: None,
                manual,
                input,
                variables: &Value::Null,
            },
            resumed: false,
            credentials: &NoCredentials,
            collect_item_errors: false,
            cancellation: Default::default(),
            node_outputs: None,
            lineage: None,
            ai: None,
        };
        let NodeResult::Output(output) = trigger.execute(context(true, &empty)).await.unwrap()
        else {
            panic!("expected preview output");
        };
        let preview = latest_rss(&trigger.rss, config["url"].as_str().unwrap())
            .await
            .unwrap()
            .unwrap();
        wormation_triggers::sample::validate_example(RSS, &config, &preview).unwrap();
        assert_eq!(preview["id"], "newest");
        server.await.unwrap();
        assert_eq!(output["main"].len(), 1);
        assert_eq!(output["main"][0]["id"], "newest");

        for (manual, input) in [(true, &sample), (false, &empty)] {
            let NodeResult::Output(output) = trigger.execute(context(manual, input)).await.unwrap()
            else {
                panic!("expected run input to pass through");
            };
            assert_eq!(output["main"], vec![input.clone()]);
        }
    }

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres and a broker on WORMATION_TEST_MQTT_PORT"]
    async fn mqtt_versions_enqueue_offline_messages_once(pool: PgPool) {
        use crate::mqtt::tests::{VERSIONS, credential, publish_fixture};
        use wormation_credentials::descriptor::MqttVersion;
        use wormation_db::{DEFAULT_TENANT_ID, flows, triggers};

        let Ok(port) = std::env::var("WORMATION_TEST_MQTT_PORT") else {
            return;
        };
        let port = port.parse().unwrap();
        let tenant = DEFAULT_TENANT_ID;
        let rss = RssClient::new();
        for version in VERSIONS {
            // Exercise the same new broker with a pre-change credential as well.
            let selected = (version != MqttVersion::V311).then_some(version);
            let broker = credential(port, selected);
            crate::mqtt::test(&broker).await.unwrap();

            let credential_id = Uuid::new_v4();
            let topic = format!("wormation/test/{credential_id}");
            let definition = serde_json::from_value(json!({
                "nodes":[{"id":"mqtt","type":"trigger.mqtt","config":{
                    "topic":topic,"credential":credential_id
                }}]
            }))
            .unwrap();
            let flow = flows::save(
                &pool,
                tenant,
                flows::Save {
                    id: None,
                    name: "MQTT version fixture",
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
            let due = || {
                sqlx::query(
                    "UPDATE trigger_registrations SET next_fire_at = now() \
                 WHERE tenant_id = $1 AND flow_id = $2",
                )
                .bind(tenant)
                .bind(flow.id)
            };
            let resolver = |tenant_id, id| async move {
                assert_eq!((tenant_id, id), (tenant, credential_id));
                Ok(credential(port, selected))
            };
            let claim = event_triggers::claim(&pool).await.unwrap().unwrap();
            poll(&pool, &rss, None, claim, resolver).await;

            publish_fixture(&broker, &topic).await;
            due().execute(&pool).await.unwrap();
            let stale = event_triggers::claim(&pool).await.unwrap().unwrap();
            // Cancel the lease before this worker reads the delivery. It must leave the
            // delivery pending at the broker because it cannot commit under this claim.
            sqlx::query(
                "UPDATE trigger_registrations SET next_fire_at = now(), poll_lease_until = NULL \
                 WHERE tenant_id = $1 AND flow_id = $2",
            )
            .bind(tenant)
            .bind(flow.id)
            .execute(&pool)
            .await
            .unwrap();
            poll(&pool, &rss, None, stale, resolver).await;
            let current = event_triggers::claim(&pool).await.unwrap().unwrap();
            let (events, delivery) = crate::mqtt::read(&broker, &topic, current.mqtt_session_id())
                .await
                .unwrap();
            assert_eq!(
                events.len(),
                1,
                "stale claim must not acknowledge the delivery"
            );
            let result = event_triggers::PollResult::Success {
                events,
                cursor: None,
            };
            assert_eq!(
                event_triggers::finish(&pool, &current, result)
                    .await
                    .unwrap(),
                Some(1)
            );
            // A worker can lose its connection after the database commit and before PUBACK.
            drop(delivery);
            let health = triggers::list(&pool, tenant, flow.id).await.unwrap();
            assert_eq!(
                health[0].poll.outcome,
                Some(event_triggers::Outcome::RunsEnqueued)
            );

            due().execute(&pool).await.unwrap();
            let duplicate = event_triggers::claim(&pool).await.unwrap().unwrap();
            let session_id = duplicate.mqtt_session_id();
            poll(&pool, &rss, None, duplicate, resolver).await;
            let health = triggers::list(&pool, tenant, flow.id).await.unwrap();
            assert_eq!(
                health[0].poll.outcome,
                Some(event_triggers::Outcome::NoRuns)
            );
            let (remaining, _) = crate::mqtt::read(&broker, &topic, session_id)
                .await
                .unwrap();
            assert!(
                remaining.is_empty(),
                "committed redeliveries must be acknowledged"
            );
            let runs: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM runs WHERE tenant_id = $1 AND flow_id = $2",
            )
            .bind(tenant)
            .bind(flow.id)
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(runs, 1, "MQTT {}", version.as_str());
        }
    }
}
