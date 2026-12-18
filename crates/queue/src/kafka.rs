//! Kafka delivery is complete at the PostgreSQL handoff, not at run completion.
use super::*;
use anyhow::{Context, anyhow, ensure};
use config::{Mechanism, Protocol, Strategy};
use futures_util::{StreamExt, TryStreamExt, stream};
use rskafka::{
    client::{
        Client, ClientBuilder, Credentials, SaslConfig,
        partition::{Compression, OffsetAt, PartitionClient, UnknownTopicHandling},
    },
    record::Record,
};
use rustls::pki_types::{CertificateDer, pem::PemObject};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};

const HIGH: &str = "runs.high";
const NORMAL: &str = "runs.normal";
const LOW: &str = "runs.low";
const DLQ: &str = "runs.dlq";
const EVENTS: &str = "run_events";

pub struct Kafka {
    pool: PgPool,
    client: Client,
    prefix: String,
    strategy: Strategy,
    partitions: i32,
    channels: HashMap<(String, i32), Arc<PartitionClient>>,
    events: broadcast::Sender<Uuid>,
    owner: Uuid,
}

fn unavailable<E>(_: E) -> anyhow::Error {
    anyhow!("Kafka request failed")
}
fn record(key: Option<Vec<u8>>, value: Vec<u8>) -> Record {
    Record {
        key,
        value: Some(value),
        headers: Default::default(),
        timestamp: Utc::now(),
    }
}
fn builder(c: &Config) -> Result<ClientBuilder> {
    let mut b = ClientBuilder::new(c.kafka_brokers.clone());
    if matches!(c.kafka_security_protocol, Protocol::Ssl | Protocol::SaslSsl) {
        let mut roots = rustls::RootCertStore::empty();
        if let Some(path) = &c.kafka_ca_file {
            for cert in CertificateDer::pem_file_iter(path)? {
                roots.add(cert?)?;
            }
        } else {
            roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        }
        ensure!(!roots.is_empty(), "no Kafka trust roots");
        let tls = rustls::ClientConfig::builder_with_provider(
            rustls::crypto::aws_lc_rs::default_provider().into(),
        )
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
        b = b.tls_config(Arc::new(tls));
    }
    if matches!(
        c.kafka_security_protocol,
        Protocol::SaslPlaintext | Protocol::SaslSsl
    ) {
        let creds = Credentials::new(
            c.kafka_sasl_username.clone().context("missing SASL user")?,
            c.kafka_sasl_password
                .clone()
                .context("missing SASL password")?,
        );
        b = b.sasl_config(match c.kafka_sasl_mechanism {
            Mechanism::Plain => SaslConfig::Plain(creds),
            Mechanism::Sha256 => SaslConfig::ScramSha256(creds),
            Mechanism::Sha512 => SaslConfig::ScramSha512(creds),
        });
    }
    Ok(b)
}
impl Kafka {
    pub async fn new(pool: PgPool, c: &Config, server: bool) -> Result<Arc<Self>> {
        let client = builder(c)?.build().await.map_err(unavailable)?;
        let prefix = c.kafka_topic_prefix.clone();
        let mut topics = Vec::new();
        if c.queue_backend == Kind::Kafka {
            topics.extend([HIGH, NORMAL, LOW, DLQ]);
        }
        if c.events() == Kind::Kafka {
            topics.push(EVENTS);
        }
        let mut channels = HashMap::new();
        // Only servers provision topics. Serialize bootstrap so a cold fleet
        // does not race the KRaft controller or require worker admin ACLs.
        let mut bootstrap = if server {
            let mut tx = pool.begin().await?;
            sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,164))")
                .bind(&prefix)
                .execute(&mut *tx)
                .await?;
            Some(tx)
        } else {
            None
        };
        for topic in topics {
            let name = format!("{prefix}.{topic}");
            let count = if matches!(topic, EVENTS | DLQ) {
                1
            } else {
                c.kafka_partitions
            };
            if server
                && !client
                    .list_topics()
                    .await
                    .map_err(unavailable)?
                    .iter()
                    .any(|t| t.name == name)
            {
                let _ = client
                    .controller_client()
                    .map_err(unavailable)?
                    .create_topic(&name, count, 1, 5000)
                    .await;
            }
            // CreateTopics can return before metadata reaches every broker.
            loop {
                let metadata = client.list_topics().await.map_err(unavailable)?;
                if let Some(t) = metadata.iter().find(|t| t.name == name) {
                    ensure!(
                        t.partitions.len() == count as usize,
                        "incorrect Kafka partition count: {name}"
                    );
                    break;
                }
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
            for p in 0..count {
                let channel = client
                    .partition_client(&name, p, UnknownTopicHandling::Retry)
                    .await
                    .map_err(unavailable)?;
                channels.insert((topic.to_owned(), p), Arc::new(channel));
            }
            if let Some(tx) = bootstrap.as_mut()
                && !matches!(topic, EVENTS | DLQ)
            {
                sqlx::query(
                    "INSERT INTO kafka_partition_leases(namespace,topic,partition_id)
                    SELECT $1,$2,generate_series(0,$3::int-1) ON CONFLICT DO NOTHING",
                )
                .bind(&prefix)
                .bind(topic)
                .bind(count)
                .execute(&mut **tx)
                .await?;
            }
        }
        if let Some(tx) = bootstrap {
            tx.commit().await?;
        }
        let events = broadcast::channel(1024).0;
        if server && c.events() == Kind::Kafka {
            let channel = channels[&(EVENTS.into(), 0)].clone();
            let mut offset = channel
                .get_offset(OffsetAt::Latest)
                .await
                .map_err(unavailable)?;
            let tx = events.clone();
            let pool = pool.clone();
            tokio::spawn(async move {
                while !pool.is_closed() {
                    match channel.fetch_records(offset, 1..262144, 250).await {
                        Ok((rows, _)) => {
                            for row in rows {
                                offset = row.offset + 1;
                                if let Some(data) = row.record.value
                                    && let Ok(id) = Uuid::from_slice(&data)
                                {
                                    let _ = tx.send(id);
                                }
                            }
                        }
                        Err(_) => {
                            tokio::time::sleep(Duration::from_millis(500)).await;
                            if let Ok(first) = channel.get_offset(OffsetAt::Earliest).await {
                                offset = offset.max(first);
                            }
                        }
                    }
                }
            });
        }
        Ok(Arc::new(Self {
            pool,
            client,
            prefix,
            partitions: c.kafka_partitions,
            strategy: c.kafka_partition_strategy,
            channels,
            events,
            owner: Uuid::new_v4(),
        }))
    }
    fn channel(&self, topic: &str, p: i32) -> Result<&PartitionClient> {
        self.channels
            .get(&(topic.to_owned(), p))
            .map(Arc::as_ref)
            .context("unknown Kafka partition")
    }
    fn key(&self, e: &DispatchEnvelope) -> Vec<u8> {
        if let Some(key) = &e.admission_key {
            [
                e.tenant_id.as_bytes().as_slice(),
                e.flow_id.as_bytes(),
                key.as_bytes(),
            ]
            .concat()
        } else {
            match self.strategy {
                Strategy::Tenant => e.tenant_id,
                Strategy::Run => e.run_id,
            }
            .as_bytes()
            .to_vec()
        }
    }
    async fn ping(&self) -> Result<()> {
        let topics = self.client.list_topics().await.map_err(unavailable)?;
        ensure!(
            self.channels.keys().all(|(name, p)| topics
                .iter()
                .any(|t| t.name == format!("{}.{name}", self.prefix) && t.partitions.contains(p))),
            "Kafka topic unavailable"
        );
        Ok(())
    }

    async fn take(&self, worker: Uuid) -> Result<Option<ClaimedRun>> {
        // A short lease covers just a fetch, never execution. Serialize the
        // generation check and the durable handoff in the same DB transaction.
        let lease:Option<(String,i32,i64,i64)>=sqlx::query_as(
            "WITH candidate AS (
                SELECT topic,partition_id FROM kafka_partition_leases
                WHERE namespace=$1 AND expires_at<=now() AND partition_id<$3
                  AND (next_offset<high_water OR (probed_at<now()-interval '10 seconds'
                       AND NOT EXISTS (SELECT 1 FROM run_dispatch_outbox WHERE run_after<=now())))
                ORDER BY (next_offset<high_water) DESC, CASE topic WHEN 'runs.high' THEN 0 WHEN 'runs.normal' THEN 1 ELSE 2 END,
                         probed_at,partition_id LIMIT 1 FOR UPDATE SKIP LOCKED)
             UPDATE kafka_partition_leases l SET owner=$2,generation=generation+1,expires_at=now()+interval '10 seconds',probed_at=now()
              FROM candidate c WHERE l.namespace=$1 AND l.topic=c.topic AND l.partition_id=c.partition_id
              RETURNING l.topic,l.partition_id,l.generation,l.next_offset")
            .bind(&self.prefix).bind(self.owner).bind(self.partitions).fetch_optional(&self.pool).await?;
        let Some((topic, p, generation, offset)) = lease else {
            return Ok(None);
        };
        let channel = self.channel(&topic, p)?;
        let rows = match channel.fetch_records(offset, 1..8192, 5).await {
            Ok((rows, _)) => rows,
            Err(_) => {
                let first = channel
                    .get_offset(OffsetAt::Earliest)
                    .await
                    .map_err(unavailable)?;
                ensure!(first > offset, "Kafka fetch failed");
                // Retention overtook a consumer. Replay only durable work; the
                // indexed claim fence absorbs overlap with remaining records.
                let mut tx = self.pool.begin().await?;
                sqlx::query("SELECT dispatch_wake(tenant_id,id) FROM dispatchable_runs")
                    .execute(&mut *tx)
                    .await?;
                self.commit(&mut tx, &topic, p, generation, first).await?;
                tx.commit().await?;
                return Ok(None);
            }
        };
        let mut next = offset;
        let mut tx = self.pool.begin().await?;
        let mut run = None;
        let mut locked = false;
        for row in rows {
            let raw = row.record.value.unwrap_or_default();
            match serde_json::from_slice::<DispatchEnvelope>(&raw) {
                Ok(e) => {
                    run = match queue::claim_by_id(&mut tx, worker, e.tenant_id, e.run_id).await {
                        Err(wormation_db::DbError::DispatchBlocked) => break,
                        result => result?,
                    };
                    locked = true;
                    next = row.offset + 1;
                    if run.is_some() {
                        break;
                    }
                }
                // Release the processed prefix before doing broker I/O.
                Err(_) if locked => break,
                Err(_) => {
                    // Never forward arbitrary malformed bytes or headers.
                    let diagnostic = serde_json::to_vec(
                        &serde_json::json!({"topic":topic,"partition":p,"offset":row.offset}),
                    )?;
                    self.channel(DLQ, 0)?
                        .produce(vec![record(None, diagnostic)], Compression::NoCompression)
                        .await
                        .map_err(unavailable)?;
                    next = row.offset + 1;
                }
            }
        }
        self.commit(&mut tx, &topic, p, generation, next).await?;
        tx.commit().await?;
        Ok(run)
    }
    async fn commit(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        topic: &str,
        p: i32,
        generation: i64,
        next: i64,
    ) -> Result<()> {
        let result=sqlx::query("UPDATE kafka_partition_leases SET next_offset=$6,expires_at='-infinity',owner=NULL
            WHERE namespace=$1 AND topic=$2 AND partition_id=$3 AND owner=$4 AND generation=$5 AND expires_at>clock_timestamp()")
            .bind(&self.prefix).bind(topic).bind(p).bind(self.owner).bind(generation).bind(next).execute(&mut **tx).await?;
        ensure!(result.rows_affected() == 1, "Kafka partition lease lost");
        Ok(())
    }
}
#[async_trait]
impl QueueBackend for Kafka {
    fn kind(&self) -> Kind {
        Kind::Kafka
    }
    async fn publish(&self, batch: &[DispatchEnvelope]) -> Result<()> {
        let mut groups = BTreeMap::new();
        for e in batch {
            let key = self.key(e);
            let hash = Sha256::digest(&key);
            let p = (u32::from_be_bytes(hash[..4].try_into()?) % self.partitions as u32) as i32;
            let topic = match e.priority {
                0 | 1 => HIGH,
                2 => NORMAL,
                _ => LOW,
            };
            groups
                .entry((topic.to_owned(), p))
                .or_insert_with(Vec::new)
                .push(record(Some(key), serde_json::to_vec(e)?));
        }
        let marks: Vec<_> = stream::iter(groups)
            .map(|((topic, p), records)| async move {
                let offsets = self
                    .channel(&topic, p)?
                    .produce(records, Compression::NoCompression)
                    .await
                    .map_err(unavailable)?;
                let high = offsets
                    .last()
                    .context("Kafka did not acknowledge publish")?
                    + 1;
                Ok::<_, anyhow::Error>((topic, p, high))
            })
            .buffer_unordered(16)
            .try_collect()
            .await?;
        // Expose all priorities together, irrespective of broker ACK order.
        let mut tx = self.pool.begin().await?;
        for (topic, p, high) in marks {
            sqlx::query("UPDATE kafka_partition_leases SET high_water=greatest(high_water,$4) WHERE namespace=$1 AND topic=$2 AND partition_id=$3")
                .bind(&self.prefix).bind(topic).bind(p).bind(high).execute(&mut *tx).await?;
        }
        tx.commit().await?;
        Ok(())
    }
    async fn claim_next(&self, worker: Uuid) -> Result<Option<ClaimedRun>> {
        tokio::time::timeout(Duration::from_secs(8), self.take(worker)).await?
    }
    async fn wait(&self) -> Result<()> {
        tokio::time::sleep(Duration::from_millis(40)).await;
        Ok(())
    }
    async fn heartbeat(&self, claim: Claim) -> Result<()> {
        Ok(queue::heartbeat(&self.pool, claim).await?)
    }
    async fn ack(&self, _: Claim) -> Result<()> {
        Ok(())
    }
    async fn recover_stale(&self, secs: i64, max: i32) -> Result<u64> {
        Ok(queue::requeue_stale(&self.pool, secs, max).await?)
    }
    async fn depth(&self) -> Result<i64> {
        Ok(queue::depth(&self.pool).await?)
    }
    async fn health(&self) -> Result<()> {
        self.ping().await
    }
}
#[async_trait]
impl RunEventBus for Kafka {
    fn kind(&self) -> Kind {
        Kind::Kafka
    }
    async fn publish(&self, ids: &[Uuid]) -> Result<()> {
        let records = ids
            .iter()
            .map(|id| record(None, id.as_bytes().to_vec()))
            .collect();
        self.channel(EVENTS, 0)?
            .produce(records, Compression::NoCompression)
            .await
            .map_err(unavailable)?;
        Ok(())
    }
    fn subscribe(&self) -> broadcast::Receiver<Uuid> {
        self.events.subscribe()
    }
    async fn health(&self) -> Result<()> {
        self.ping().await
    }
}
