//! Keeps the connections of published stream triggers open. See the streaming trigger ADR.
use std::{collections::HashMap, future::Future, sync::Arc, time::Duration};

use chrono::Utc;
use tokio::{
    sync::Semaphore,
    time::{Instant, MissedTickBehavior},
};
use tokio_util::sync::CancellationToken;
use wormation_credentials::Resolved;
use wormation_db::{
    PgPool, Uuid,
    stream_triggers::{self as store, Event, Health, Key, Lease, Problem, Status},
    workers,
};
use wormation_nodes::HttpOptions;
use wormation_observability::metrics;
use wormation_triggers::{Kind, event::Source};

use super::{Failure, Item, Opened, Stream, open, resolve_credential, wanted};

const RENEW: Duration = Duration::from_secs(10);
const MAX_BATCH: usize = 100;
const MAX_BATCH_BYTES: usize = 1024 * 1024;
const BATCH_DELAY: Duration = Duration::from_secs(1);
/// Saving only a new position, for events that the trigger does not include.
const POSITION_DELAY: Duration = Duration::from_secs(10);
const MIN_RETRY: Duration = Duration::from_secs(1);
const MAX_RETRY: Duration = Duration::from_secs(300);
/// A connection that lasted this long was healthy, even without events.
const HEALTHY: Duration = Duration::from_secs(10);
/// Claims per second, so that several workers share a large number of streams.
const CLAIMS: usize = 10;
const SHUTDOWN: Duration = Duration::from_secs(5);

pub struct Options {
    /// The worker registration, which decides whether this worker is paused.
    pub worker: Uuid,
    /// Zero disables streams on this worker.
    pub slots: usize,
    pub network: HttpOptions,
}

struct Running {
    key: Key,
    stop: CancellationToken,
}

pub async fn run<F, R>(pool: PgPool, options: Options, resolve: R, shutdown: CancellationToken)
where
    F: Future<Output = Result<Resolved, String>> + Send + 'static,
    R: Fn(Uuid, Uuid) -> F + Clone + Send + Sync + 'static,
{
    metrics::STREAM_SLOTS.set(options.slots as i64);
    if options.slots == 0 {
        return;
    }
    let owner = Uuid::new_v4();
    let client = options.network.streaming_client();
    // Runs share the pool. Streams use at most one connection for commits.
    let database = Arc::new(Semaphore::new(1));
    let mut running = HashMap::<tokio::task::Id, Running>::new();
    let mut tasks = tokio::task::JoinSet::new();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut renewed = Instant::now();
    loop {
        tokio::select! {
            _ = shutdown.cancelled() => break,
            Some(result) = tasks.join_next_with_id(), if !tasks.is_empty() => {
                let id = match result {
                    Ok((id, ())) => id,
                    Err(error) => {
                        tracing::warn!(%error, "event stream task stopped");
                        error.id()
                    }
                };
                running.remove(&id);
                metrics::STREAMS.set(running.len() as i64);
            }
            _ = tick.tick() => {
                let result = async {
                    if !workers::eligible(&pool, options.worker).await? {
                        running.values().for_each(|stream| stream.stop.cancel());
                        return Ok(());
                    }
                    if !running.is_empty() {
                        if renewed.elapsed() >= RENEW {
                            store::renew(&pool, owner).await?;
                            renewed = Instant::now();
                        }
                        let held = store::held(&pool, owner).await?;
                        for stream in running.values().filter(|stream| !held.contains(&stream.key)) {
                            stream.stop.cancel();
                        }
                    }
                    for _ in 0..CLAIMS.min(options.slots.saturating_sub(running.len())) {
                        let Some(lease) = store::claim(&pool, owner).await? else {
                            break;
                        };
                        let key = lease.key();
                        let stop = CancellationToken::new();
                        let session = Session {
                            pool: pool.clone(),
                            database: database.clone(),
                            client: client.clone(),
                            network: options.network.clone(),
                            health: lease.stream_health.0.clone(),
                            position: lease.last_event_id().map(str::to_owned),
                            position_changed: None,
                            lease,
                            stop: stop.clone(),
                        };
                        let task = tasks.spawn(session.run(resolve.clone()));
                        running.insert(task.id(), Running { key, stop });
                    }
                    metrics::STREAMS.set(running.len() as i64);
                    Ok::<_, wormation_db::DbError>(())
                };
                if let Err(error) = result.await {
                    tracing::warn!(%error, "could not manage event streams");
                }
            }
        }
    }
    // Release the leases, so that another worker can connect at once.
    running.values().for_each(|stream| stream.stop.cancel());
    let _ = tokio::time::timeout(SHUTDOWN, async {
        while tasks.join_next().await.is_some() {}
    })
    .await;
    metrics::STREAMS.set(0);
}

struct Session {
    pool: PgPool,
    database: Arc<Semaphore>,
    client: reqwest::Client,
    network: HttpOptions,
    lease: Lease,
    health: Health,
    /// `Last-Event-ID` for the next connection.
    position: Option<String>,
    position_changed: Option<Instant>,
    stop: CancellationToken,
}

#[derive(Default)]
struct Batch {
    events: Vec<Event>,
    bytes: usize,
    since: Option<Instant>,
}

/// The lease is gone, or the worker wants the connection closed.
struct Stopped;

/// Delay before the next attempt, with up to 20 % jitter.
fn delay(base: Duration, failures: u32) -> Duration {
    let base = base.clamp(MIN_RETRY, MAX_RETRY);
    let wait = base.saturating_mul(1 << failures.saturating_sub(1).min(16));
    wait.min(MAX_RETRY)
        .mul_f64(1.0 + rand::random::<f64>() / 5.0)
}

impl Session {
    async fn run<F>(mut self, resolve: impl Fn(Uuid, Uuid) -> F)
    where
        F: Future<Output = Result<Resolved, String>>,
    {
        // `Stopped` ends the session at any point. Release does nothing for a lost lease.
        let _ = self.connections(resolve).await;
        match tokio::time::timeout(SHUTDOWN, store::release(&self.pool, &self.lease)).await {
            Ok(Ok(())) => {}
            _ => tracing::warn!(flow_id = %self.lease.flow_id, "could not release an event stream"),
        }
    }

    async fn connections<F>(&mut self, resolve: impl Fn(Uuid, Uuid) -> F) -> Result<(), Stopped>
    where
        F: Future<Output = Result<Resolved, String>>,
    {
        let Kind::Stream(stream) = &self.lease.config.0 else {
            return Ok(());
        };
        let Source::Sse {
            url,
            credential,
            event_types,
        } = stream.source.clone()
        else {
            return Ok(());
        };
        let mut failures = 0;
        let mut retry = MIN_RETRY;
        self.health.status = Status::Connecting;
        self.save(&[]).await?;
        loop {
            let opened = tokio::select! {
                () = self.stop.cancelled() => return Err(Stopped),
                opened = async {
                    let credential =
                        resolve_credential(&resolve, self.lease.tenant_id, credential).await?;
                    open(&self.client, &self.network, &url, credential, self.position.as_deref()).await
                } => opened,
            };
            let failure = match opened {
                Ok(Opened::Stop) => {
                    self.health.status = Status::Stopped;
                    self.health.problem = None;
                    self.health.http_status = Some(204);
                    return self.save(&[]).await;
                }
                Ok(Opened::Stream(mut stream)) => {
                    let opened = Instant::now();
                    self.connected().await?;
                    let events = self.health.last_event_at;
                    let failure = self.read(&mut stream, &event_types).await?;
                    if opened.elapsed() >= HEALTHY || self.health.last_event_at != events {
                        failures = 0;
                    }
                    retry = stream.parser.retry.unwrap_or(retry);
                    failure
                }
                Err(failure) => failure,
            };
            failures += 1;
            tracing::info!(flow_id = %self.lease.flow_id, node_id = %self.lease.node_id,
                error = %failure.detail, "event stream disconnected");
            let refused = failure.problem == Problem::Credential;
            self.health.status = if refused || failures >= 3 {
                Status::Failed
            } else {
                Status::Reconnecting
            };
            self.health.problem = Some(failure.problem);
            self.health.http_status = failure.status;
            self.save(&[]).await?;
            let wait = if refused {
                MAX_RETRY
            } else {
                delay(retry, failures)
            };
            tokio::select! {
                () = self.stop.cancelled() => return Err(Stopped),
                () = tokio::time::sleep(wait) => {}
            }
        }
    }

    async fn connected(&mut self) -> Result<(), Stopped> {
        if self.health.connected_at.is_some() {
            self.health.reconnects += 1;
            self.health.possible_gaps += u64::from(self.position.is_none());
        }
        self.health.connected_at = Some(Utc::now());
        self.health.status = Status::Connected;
        self.health.problem = None;
        self.health.http_status = None;
        self.save(&[]).await
    }

    /// Reads until the connection ends. Saving a batch pauses reading.
    async fn read(&mut self, stream: &mut Stream, types: &[String]) -> Result<Failure, Stopped> {
        let mut batch = Batch::default();
        loop {
            let due = [
                batch.since.map(|since| since + BATCH_DELAY),
                self.position_changed.map(|since| since + POSITION_DELAY),
            ]
            .into_iter()
            .flatten()
            .min();
            let items = tokio::select! {
                biased;
                () = self.stop.cancelled() => {
                    // Another worker continues after these events.
                    let _ = tokio::time::timeout(SHUTDOWN, self.commit(&batch.events)).await;
                    return Err(Stopped);
                }
                () = tokio::time::sleep_until(due.unwrap_or_else(Instant::now)), if due.is_some() => {
                    self.flush(&mut batch).await?;
                    continue;
                }
                items = stream.next() => items,
            };
            let items = match items {
                Ok(Some(items)) => items,
                ended => {
                    self.flush(&mut batch).await?;
                    return Ok(match ended {
                        Err(error) => Failure::new(Problem::Network, error),
                        _ => Failure::new(Problem::Ended, "the server closed the connection"),
                    });
                }
            };
            for item in items {
                match item {
                    Item::Message(message) if wanted(types, &message) => {
                        match stream.event(message) {
                            Some(event) => {
                                self.health.last_event_at = Some(Utc::now());
                                batch.bytes += event.input.to_string().len();
                                batch.events.push(event);
                                batch.since.get_or_insert_with(Instant::now);
                            }
                            None => self.skipped(),
                        }
                    }
                    Item::Message(_) => {}
                    Item::Skipped => self.skipped(),
                    Item::Position(id) => {
                        self.position = (!id.is_empty()).then_some(id);
                        self.position_changed.get_or_insert_with(Instant::now);
                    }
                }
                if batch.events.len() >= MAX_BATCH || batch.bytes >= MAX_BATCH_BYTES {
                    self.flush(&mut batch).await?;
                }
            }
        }
    }

    fn skipped(&mut self) {
        self.health.skipped_events += 1;
        self.position_changed.get_or_insert_with(Instant::now);
    }

    async fn flush(&mut self, batch: &mut Batch) -> Result<(), Stopped> {
        self.save(&batch.events).await?;
        *batch = Batch::default();
        Ok(())
    }

    async fn commit(&mut self, events: &[Event]) -> wormation_db::Result<Option<usize>> {
        let _turn = self.database.acquire().await.expect("never closed");
        self.health.resumable = self.position.is_some();
        store::commit(
            &self.pool,
            &self.lease,
            events,
            self.position.as_deref(),
            &self.health,
        )
        .await
    }

    /// Repeats a failed commit instead of dropping events, until the lease is lost.
    async fn save(&mut self, events: &[Event]) -> Result<(), Stopped> {
        loop {
            match self.commit(events).await {
                Ok(Some(_)) => {
                    self.position_changed = None;
                    return Ok(());
                }
                Ok(None) => return Err(Stopped),
                Err(error) => {
                    tracing::warn!(%error, flow_id = %self.lease.flow_id, "could not save events");
                }
            }
            tokio::select! {
                () = self.stop.cancelled() => return Err(Stopped),
                () = tokio::time::sleep(Duration::from_secs(1)) => {}
            }
        }
    }
}
