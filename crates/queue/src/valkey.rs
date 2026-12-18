use super::*;
use anyhow::{Context, anyhow};
use futures_util::StreamExt;
use redis::{
    Script,
    aio::{ConnectionManager, ConnectionManagerConfig},
};
use std::collections::HashMap;
use tokio::sync::Notify;

pub struct Valkey {
    pool: PgPool,
    conn: ConnectionManager,
    prefix: String,
    script: Script,
    lease_ms: u64,
    leases: Mutex<HashMap<(Uuid, i32), Uuid>>,
    wake: Arc<Notify>,
    events: broadcast::Sender<Uuid>,
}

fn unavailable(_: redis::RedisError) -> anyhow::Error {
    anyhow!("Redis unavailable")
}
impl Valkey {
    pub fn new(pool: PgPool, c: &Config, server: bool) -> Result<Arc<Self>> {
        let client = redis::Client::open(c.redis_url.as_deref().context("missing Redis URL")?)
            .map_err(unavailable)?;
        let conn = ConnectionManager::new_lazy_with_config(
            client.clone(),
            ConnectionManagerConfig::new()
                .set_connection_timeout(Some(Duration::from_secs(2)))
                .set_response_timeout(Some(Duration::from_secs(3))),
        )
        .map_err(unavailable)?;
        let prefix = format!("{{{}}}:", c.redis_prefix);
        let wake = Arc::new(Notify::new());
        let events = broadcast::channel(1024).0;
        let this = Arc::new(Self {
            pool: pool.clone(),
            conn,
            prefix: prefix.clone(),
            script: Script::new(include_str!("redis.lua")),
            lease_ms: c.redis_lease_secs * 1000,
            leases: Mutex::new(HashMap::new()),
            wake: wake.clone(),
            events: events.clone(),
        });
        if (server && c.events() == Kind::Redis) || (!server && c.queue_backend == Kind::Redis) {
            let channel = format!("{prefix}{}", if server { "run_events" } else { "wake" });
            tokio::spawn(async move {
                while !pool.is_closed() {
                    if let Ok(mut sub) = client.get_async_pubsub().await
                        && sub.subscribe(&channel).await.is_ok()
                    {
                        let mut stream = sub.on_message();
                        while let Some(msg) = stream.next().await {
                            if server {
                                if let Ok(id) = Uuid::from_slice(msg.get_payload_bytes()) {
                                    let _ = events.send(id);
                                }
                            } else {
                                wake.notify_one();
                            }
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
            });
        }
        Ok(this)
    }
    async fn release(&self, id: Uuid, retry: bool) -> Result<()> {
        self.script
            .key(&self.prefix)
            .arg(if retry { "return" } else { "release" })
            .arg(id.to_string())
            .invoke_async::<()>(&mut self.conn.clone())
            .await
            .map_err(unavailable)
    }
    async fn ping(&self) -> Result<()> {
        redis::cmd("PING")
            .query_async::<()>(&mut self.conn.clone())
            .await
            .map_err(unavailable)
    }
}
#[async_trait]
impl QueueBackend for Valkey {
    fn kind(&self) -> Kind {
        Kind::Redis
    }
    fn heartbeat_interval(&self) -> Duration {
        Duration::from_millis(self.lease_ms / 3)
    }
    async fn publish(&self, batch: &[DispatchEnvelope]) -> Result<()> {
        let mut call = self.script.key(&self.prefix);
        call.arg("enqueue");
        for e in batch {
            call.arg(format!("{}:{}", e.run_id, e.seq))
                // Never truncate the due time to an earlier millisecond.
                .arg(e.run_after.timestamp_millis() + 1)
                .arg(serde_json::to_vec(e)?);
        }
        call.invoke_async::<()>(&mut self.conn.clone())
            .await
            .map_err(unavailable)
    }
    async fn claim_next(&self, worker: Uuid) -> Result<Option<ClaimedRun>> {
        for _ in 0..32 {
            let id = Uuid::new_v4();
            let raw: Option<Vec<u8>> = self
                .script
                .key(&self.prefix)
                .arg("claim")
                .arg(id.to_string())
                .arg(self.lease_ms)
                .invoke_async(&mut self.conn.clone())
                .await
                .map_err(unavailable)?;
            let Some(raw) = raw else { return Ok(None) };
            let e: DispatchEnvelope = serde_json::from_slice(&raw)?;
            let mut tx = self.pool.begin().await?;
            let run = match queue::claim_by_id(&mut tx, worker, e.tenant_id, e.run_id).await {
                Err(wormation_db::DbError::DispatchBlocked) => {
                    tx.rollback().await?;
                    self.release(id, true).await?;
                    return Ok(None);
                }
                result => result?,
            };
            tx.commit().await?;
            if let Some(run) = run {
                self.leases.lock().await.insert((run.id, run.attempts), id);
                return Ok(Some(run));
            }
            self.release(id, false).await?;
        }
        Ok(None)
    }
    async fn wait(&self) -> Result<()> {
        tokio::select! {_=self.wake.notified()=>{},_=tokio::time::sleep(Duration::from_millis(100))=>{}}
        Ok(())
    }
    async fn heartbeat(&self, claim: Claim) -> Result<()> {
        let id = self
            .leases
            .lock()
            .await
            .get(&(claim.id, claim.attempt))
            .copied()
            .context("no Redis lease")?;
        self.script
            .key(&self.prefix)
            .arg("heartbeat")
            .arg(id.to_string())
            .arg(self.lease_ms)
            .invoke_async::<()>(&mut self.conn.clone())
            .await
            .map_err(unavailable)
    }
    async fn ack(&self, claim: Claim) -> Result<()> {
        let lease = self.leases.lock().await.remove(&(claim.id, claim.attempt));
        if let Some(id) = lease {
            self.release(id, false).await?;
        }
        Ok(())
    }
    async fn recover_stale(&self, _: i64, max: i32) -> Result<u64> {
        // A fresh primary may have lost acknowledged ready and delayed entries.
        // Set the marker only AFTER committing replay, so a crash can at worst
        // produce duplicates (which the claim fence already handles).
        let marker = format!("{}initialized", self.prefix);
        let mut conn = self.conn.clone();
        if !redis::cmd("EXISTS")
            .arg(&marker)
            .query_async::<bool>(&mut conn)
            .await
            .map_err(unavailable)?
        {
            let mut tx = self.pool.begin().await?;
            if sqlx::query_scalar::<_, bool>(
                "SELECT pg_try_advisory_xact_lock(hashtextextended($1,164))",
            )
            .bind(&marker)
            .fetch_one(&mut *tx)
            .await?
            {
                sqlx::query("SELECT dispatch_wake(tenant_id,id) FROM runs r
                    WHERE status IN ('queued','waiting') AND (isfinite(run_after) OR awaiting_node IS NOT NULL)
                      AND NOT EXISTS (SELECT 1 FROM run_dispatch_outbox o WHERE o.tenant_id=r.tenant_id AND o.run_id=r.id)")
                    .execute(&mut *tx).await?;
                tx.commit().await?;
                redis::cmd("SET")
                    .arg(marker)
                    .arg(1)
                    .query_async::<()>(&mut conn)
                    .await
                    .map_err(unavailable)?;
            }
        }
        let ids: Vec<String> = self
            .script
            .key(&self.prefix)
            .arg("recover")
            .invoke_async(&mut self.conn.clone())
            .await
            .map_err(unavailable)?;
        let live = ids
            .iter()
            .map(|s| s.parse())
            .collect::<Result<Vec<Uuid>, _>>()?;
        Ok(queue::requeue_unleased(&self.pool, (self.lease_ms / 1000) as i64, max, &live).await?)
    }
    async fn depth(&self) -> Result<i64> {
        Ok(queue::depth(&self.pool).await?)
    }
    async fn health(&self) -> Result<()> {
        self.ping().await
    }
}
#[async_trait]
impl RunEventBus for Valkey {
    fn kind(&self) -> Kind {
        Kind::Redis
    }
    async fn publish(&self, ids: &[Uuid]) -> Result<()> {
        let mut pipe = redis::pipe();
        for id in ids {
            pipe.cmd("PUBLISH")
                .arg(format!("{}run_events", self.prefix))
                .arg(id.as_bytes().as_slice())
                .ignore();
        }
        pipe.query_async::<()>(&mut self.conn.clone())
            .await
            .map_err(unavailable)
    }
    fn subscribe(&self) -> broadcast::Receiver<Uuid> {
        self.events.subscribe()
    }
    async fn health(&self) -> Result<()> {
        self.ping().await
    }
}
