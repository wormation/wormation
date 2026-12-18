use super::{
    db_err, parse_id,
    pb::{WatchFlowRequest, WatchFlowResponse},
};
use crate::auth;
use std::time::Duration;
use tokio::sync::{broadcast, mpsc};
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Request, Response, Status};
use wormation_auth::{Principal, Scope};
use wormation_db::{
    PgPool, Uuid,
    flow_watch::{self, Viewer, Wake},
};

const TICK: Duration = Duration::from_secs(15);

pub fn start(pool: PgPool) -> broadcast::Sender<Wake> {
    let events = flow_watch::listen(pool.clone());
    tokio::spawn(async move {
        while !pool.is_closed() {
            if let Err(error) = flow_watch::purge(&pool).await {
                tracing::warn!(%error, "flow presence cleanup failed");
            }
            tokio::time::sleep(TICK).await;
        }
    });
    events
}

struct Watch {
    pool: PgPool,
    viewer: Viewer,
    original: Principal,
    hash: Vec<u8>,
}

impl Watch {
    async fn snapshot(&self) -> Result<WatchFlowResponse, Status> {
        let current = wormation_auth::recheck_stream(&self.pool, &self.hash, &self.original)
            .await
            .map_err(|_| Status::unavailable("authentication failed"))?
            .ok_or_else(|| Status::unauthenticated("session no longer active"))?;
        if !current.allows(Scope::FlowsRead) {
            return Err(Status::permission_denied("draft access revoked"));
        }
        let state = self
            .viewer
            .read(&self.pool, current.allows(Scope::FlowsWrite))
            .await
            .map_err(db_err)?
            .ok_or_else(|| Status::not_found("flow not found"))?;
        Ok(WatchFlowResponse {
            id: self.viewer.flow.to_string(),
            draft_version: state.draft_version,
            published_version: state.published_version.unwrap_or_default(),
            tenant_timezone: state.tenant_timezone,
            published_timezone: state.published_timezone.unwrap_or_default(),
            active: state.enabled,
            archived: state.archived,
            editable: state.editable,
            author: state.author,
            additional_viewers: u32::try_from(state.overflow).unwrap_or(u32::MAX),
            viewers: state.viewers,
        })
    }

    async fn follow(
        &self,
        mut events: broadcast::Receiver<Wake>,
        tx: &mpsc::Sender<Result<WatchFlowResponse, Status>>,
        mut last: WatchFlowResponse,
    ) -> Result<(), Status> {
        self.viewer.renew(&self.pool).await.map_err(db_err)?;
        let mut ticks = tokio::time::interval_at(tokio::time::Instant::now() + TICK, TICK);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            let tick = tokio::select! {
                biased;
                _ = tx.closed() => return Ok(()),
                _ = ticks.tick() => true,
                event = events.recv() => match event {
                    Ok(Some(key)) if key != (self.viewer.tenant, self.viewer.flow) => continue,
                    Err(broadcast::error::RecvError::Closed) => return Ok(()),
                    _ => false,
                }
            };
            // Every queued hint is covered by the next authoritative read.
            events = events.resubscribe();
            let next = self.snapshot().await?;
            if tick {
                self.viewer.renew(&self.pool).await.map_err(db_err)?;
            }
            // A heartbeat also keeps idle gRPC-Web proxies open. Never block lease
            // expiry or access checks on an unresponsive browser.
            if (tick || next != last) && tx.try_send(Ok(next.clone())).is_err() {
                return Ok(());
            }
            last = next;
        }
    }
}

pub async fn subscribe(
    pool: PgPool,
    events: broadcast::Receiver<Wake>,
    req: Request<WatchFlowRequest>,
) -> Result<Response<ReceiverStream<Result<WatchFlowResponse, Status>>>, Status> {
    let original = auth::principal(&req)?.clone();
    let headers = req.metadata().clone().into_headers();
    let token =
        auth::session_token(&headers).ok_or_else(|| Status::unauthenticated("login required"))?;
    let viewer = Viewer {
        tenant: original.tenant_id,
        flow: parse_id(&req.get_ref().id)?,
        user: original.user_id,
        stream: Uuid::new_v4(),
    };
    let watch = Watch {
        pool,
        viewer,
        original,
        hash: wormation_auth::token_hash(token),
    };
    let first = watch.snapshot().await?;
    let (tx, rx) = mpsc::channel(2);
    tokio::spawn(async move {
        if tx.send(Ok(first.clone())).await.is_ok() {
            if let Err(status) = watch.follow(events, &tx, first).await {
                let _ = tx.try_send(Err(status));
            }
            let _ = viewer.leave(&watch.pool).await;
        }
    });
    Ok(Response::new(ReceiverStream::new(rx)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_stream::StreamExt;
    use wormation_db::{DEFAULT_TENANT_ID as TENANT, flows, versions};

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn watch_flow_reconciles_missed_events_and_stops_on_logout(pool: PgPool) {
        let email = "watch@example.test";
        let password = "watch-test-password";
        wormation_auth::create_user(&pool, "default", email, "Viewer", password)
            .await
            .unwrap();
        let (token, principal) = wormation_auth::login(&pool, email, password)
            .await
            .unwrap()
            .unwrap();
        let flow = flows::save(
            &pool,
            TENANT,
            flows::Save {
                id: None,
                name: "shared",
                definition: &wormation_app::flows::default_definition(),
                enabled: true,
                settings: None,
                credentials: &[],
                registrations: &[],
            },
        )
        .await
        .unwrap()
        .unwrap();
        let request = || {
            let mut req = Request::new(WatchFlowRequest {
                id: flow.id.to_string(),
            });
            req.extensions_mut().insert(principal.clone());
            req.metadata_mut()
                .insert("authorization", format!("Bearer {token}").parse().unwrap());
            req
        };
        let (events, _) = broadcast::channel(2);
        let mut stream = subscribe(pool.clone(), events.subscribe(), request())
            .await
            .unwrap()
            .into_inner();
        assert!(stream.next().await.unwrap().unwrap().active);
        versions::set_active(&pool, &flow, principal.user_id, false, &[])
            .await
            .unwrap()
            .unwrap();
        // A reconnect invalidates cached state even if the notification was dropped.
        events.send(None).unwrap();
        let next = tokio::time::timeout(Duration::from_secs(3), stream.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(!next.active);
        assert_eq!(next.draft_version, flow.draft_version);
        assert!(next.editable);
        sqlx::query("UPDATE memberships SET role='viewer' WHERE tenant_id=$1 AND user_id=$2")
            .bind(TENANT)
            .bind(principal.user_id)
            .execute(&pool)
            .await
            .unwrap();
        events.send(Some((TENANT, flow.id))).unwrap();
        let next = tokio::time::timeout(Duration::from_secs(3), stream.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(!next.editable);
        wormation_auth::logout(&pool, &token).await.unwrap();
        events.send(Some((TENANT, flow.id))).unwrap();
        assert_eq!(
            stream.next().await.unwrap().unwrap_err().code(),
            tonic::Code::Unauthenticated
        );
        assert!(stream.next().await.is_none());
        assert!(
            subscribe(pool, events.subscribe(), request())
                .await
                .is_err()
        );
    }
}
