//! Durable dispatch and status fan-out. Broker deliveries never carry flow data.
mod config;
mod kafka;
mod relay;
mod store;
mod valkey;
use anyhow::Result;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
pub use config::{Config, Kind};
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgListener;
use std::{sync::Arc, time::Duration};
pub use store::{ExecutionPayloadStore, PostgresExecutionStore};
use tokio::sync::{Mutex, broadcast};
use wormation_db::{
    PgPool, Uuid,
    queue::{self, Claim, ClaimedRun},
};

#[derive(Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct DispatchEnvelope {
    pub seq: i64,
    pub tenant_id: Uuid,
    pub flow_id: Uuid,
    pub run_id: Uuid,
    pub priority: i16,
    pub run_after: DateTime<Utc>,
    pub admission_key: Option<String>,
    pub admission_order: Option<i64>,
    pub tenant_max_concurrent: Option<i32>,
    pub flow_max_concurrent: Option<i32>,
}

#[async_trait]
pub trait QueueBackend: Send + Sync {
    fn kind(&self) -> Kind;
    fn heartbeat_interval(&self) -> Duration {
        Duration::from_secs(10)
    }
    async fn publish(&self, batch: &[DispatchEnvelope]) -> Result<()>;
    async fn claim_next(&self, worker: Uuid) -> Result<Option<ClaimedRun>>;
    async fn wait(&self) -> Result<()>;
    async fn heartbeat(&self, claim: Claim) -> Result<()>;
    async fn ack(&self, claim: Claim) -> Result<()>;
    async fn recover_stale(&self, seconds: i64, max: i32) -> Result<u64>;
    async fn depth(&self) -> Result<i64>;
    async fn health(&self) -> Result<()>;
}

#[derive(Clone)]
pub struct Runtime {
    wake: Arc<tokio::sync::Notify>,
    pub queue: Arc<dyn QueueBackend>,
    pub events: Arc<dyn RunEventBus>,
    pub config: Config,
}
impl Runtime {
    pub async fn start(pool: PgPool, mut config: Config, server: bool) -> Result<Self> {
        config.validate()?;
        wormation_observability::metrics::backend_info(
            config.queue_backend.name(),
            config.events().name(),
            "postgres",
        );
        let redis = if [config.queue_backend, config.events()].contains(&Kind::Redis) {
            Some(valkey::Valkey::new(pool.clone(), &config, server)?)
        } else {
            None
        };
        let kafka = if [config.queue_backend, config.events()].contains(&Kind::Kafka) {
            Some(
                tokio::time::timeout(
                    Duration::from_secs(30),
                    kafka::Kafka::new(pool.clone(), &config, server),
                )
                .await??,
            )
        } else {
            None
        };
        let queue: Arc<dyn QueueBackend> = match config.queue_backend {
            Kind::Redis => redis.clone().expect("configured"),
            Kind::Postgres => Arc::new(PostgresQueueBackend::new(pool.clone())),
            Kind::Kafka => kafka.clone().expect("configured"),
        };
        let events: Arc<dyn RunEventBus> = match config.events() {
            Kind::Redis => redis.expect("configured"),
            Kind::Postgres if server => PostgresEventBus::start(pool.clone()),
            Kind::Postgres => Arc::new(PostgresEventBus {
                pool: pool.clone(),
                tx: broadcast::channel(1).0,
            }),
            Kind::Kafka => kafka.expect("configured"),
        };
        let runtime = Self {
            wake: Arc::new(tokio::sync::Notify::new()),
            queue,
            events,
            config,
        };
        if server {
            runtime.configure(&pool).await?;
        }
        Ok(runtime)
    }
    pub fn wake_relay(&self) {
        if self.queue.kind() != Kind::Postgres || self.events.kind() != Kind::Postgres {
            self.wake.notify_one();
        }
    }
    pub async fn matches(&self, pool: &PgPool) -> Result<bool> {
        Ok(sqlx::query_scalar("SELECT queue_backend=$1 AND event_bus=$2 AND execution_store='postgres' FROM queue_runtime_config")
            .bind(self.config.identity(self.queue.kind())).bind(self.config.identity(self.events.kind())).fetch_one(pool).await?)
    }
    pub async fn health(&self, pool: &PgPool) -> Result<()> {
        anyhow::ensure!(self.matches(pool).await?, "backend configuration mismatch");
        if self.queue.kind() != Kind::Postgres {
            self.queue.health().await?;
        }
        if self.events.kind() != Kind::Postgres && self.events.kind() != self.queue.kind() {
            self.events.health().await?;
        }
        Ok(())
    }
}

#[async_trait]
pub trait RunEventBus: Send + Sync {
    fn kind(&self) -> Kind;
    async fn publish(&self, ids: &[Uuid]) -> Result<()>;
    fn subscribe(&self) -> broadcast::Receiver<Uuid>;
    async fn health(&self) -> Result<()>;
}

pub struct PostgresQueueBackend {
    pool: PgPool,
    listener: Mutex<Option<PgListener>>,
}
impl PostgresQueueBackend {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            listener: Mutex::new(None),
        }
    }
}
#[async_trait]
impl QueueBackend for PostgresQueueBackend {
    fn kind(&self) -> Kind {
        Kind::Postgres
    }
    async fn publish(&self, batch: &[DispatchEnvelope]) -> Result<()> {
        if !batch.is_empty() {
            sqlx::query("SELECT pg_notify('runs_queued','')")
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }
    async fn claim_next(&self, worker: Uuid) -> Result<Option<ClaimedRun>> {
        Ok(queue::claim_next(&self.pool, worker).await?)
    }
    async fn wait(&self) -> Result<()> {
        let mut listener = self.listener.lock().await;
        if listener.is_none() {
            let mut l = PgListener::connect_with(&self.pool).await?;
            l.listen(wormation_db::RUNS_QUEUED_CHANNEL).await?;
            *listener = Some(l);
            // Close the gap between the first empty claim and LISTEN.
            return Ok(());
        }
        if let Some(l) = listener.as_mut() {
            l.recv().await?;
        }
        Ok(())
    }
    async fn heartbeat(&self, claim: Claim) -> Result<()> {
        Ok(queue::heartbeat(&self.pool, claim).await?)
    }
    async fn ack(&self, _: Claim) -> Result<()> {
        Ok(())
    }
    async fn recover_stale(&self, seconds: i64, max: i32) -> Result<u64> {
        Ok(queue::requeue_stale(&self.pool, seconds, max).await?)
    }
    async fn depth(&self) -> Result<i64> {
        Ok(queue::depth(&self.pool).await?)
    }
    async fn health(&self) -> Result<()> {
        sqlx::query("SELECT 1").execute(&self.pool).await?;
        Ok(())
    }
}

pub struct PostgresEventBus {
    pool: PgPool,
    tx: broadcast::Sender<Uuid>,
}
impl PostgresEventBus {
    pub fn start(pool: PgPool) -> Arc<Self> {
        let (tx, _) = broadcast::channel(1024);
        let bus = Arc::new(Self {
            pool: pool.clone(),
            tx: tx.clone(),
        });
        tokio::spawn(async move {
            loop {
                let result: Result<(), sqlx::Error> = async {
                    let mut l = PgListener::connect_with(&pool).await?;
                    l.listen(wormation_db::RUN_EVENTS_CHANNEL).await?;
                    loop {
                        let event = l.recv().await?;
                        if let Ok(id) = event.payload().parse() {
                            let _ = tx.send(id);
                        }
                    }
                }
                .await;
                if pool.is_closed() {
                    break;
                }
                if let Err(err) = result {
                    tracing::warn!(%err,"run event listener reconnecting");
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        });
        bus
    }
}
#[async_trait]
impl RunEventBus for PostgresEventBus {
    fn kind(&self) -> Kind {
        Kind::Postgres
    }
    async fn publish(&self, ids: &[Uuid]) -> Result<()> {
        sqlx::query("SELECT pg_notify('run_events',id::text) FROM unnest($1::uuid[]) AS id")
            .bind(ids)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
    fn subscribe(&self) -> broadcast::Receiver<Uuid> {
        self.tx.subscribe()
    }
    async fn health(&self) -> Result<()> {
        sqlx::query("SELECT 1").execute(&self.pool).await?;
        Ok(())
    }
}
