use std::{
    sync::{
        Arc,
        atomic::{AtomicI32, Ordering},
    },
    time::Duration,
};

use tokio::time::{MissedTickBehavior, interval, timeout};
use tokio_util::sync::CancellationToken;
use wormation_db::{PgPool, Uuid, workers};

#[derive(Clone, Default)]
pub struct Claims(Arc<AtomicI32>);

impl Claims {
    pub fn track(&self) -> impl Drop + use<> {
        struct Active(Arc<AtomicI32>);
        impl Drop for Active {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::Relaxed);
            }
        }
        self.0.fetch_add(1, Ordering::Relaxed);
        Active(self.0.clone())
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn report(
    pool: PgPool,
    instance_id: Uuid,
    worker_id: String,
    backend: String,
    credential_key_id: String,
    shutdown: CancellationToken,
    mut capabilities: Vec<String>,
    claims: Claims,
) {
    capabilities.push(workers::PLUGIN_CREDENTIALS.into());
    capabilities.push(workers::PLUGIN_REUSE.into());
    capabilities.push(workers::PLUGIN_ROUTE_REUSE.into());
    capabilities.push(workers::PLUGIN_CHOICES.into());
    capabilities.push(workers::A1_HEADER_CHOICES.into());
    capabilities.push(workers::SCOPED_CHOICES.into());
    capabilities.push(workers::FOUR_PARENT_CHOICES.into());
    capabilities.push(workers::PUBLIC_CHOICES.into());
    capabilities.push(workers::CONNECTION_TOKEN.into());
    capabilities.push(workers::OAUTH1_SIGNING.into());
    capabilities.push(workers::SHARED_CHOICES.into());
    // Older servers still check this capability during a rolling upgrade.
    capabilities.push("host:plugin-oauth-permissions-v3".into());
    capabilities.push(workers::OAUTH_PERMISSIONS.into());
    capabilities.push(workers::OAUTH_LOOKUP_PATHS.into());
    capabilities.push(workers::PROTECTED_HTTP.into());
    capabilities.push(workers::PROTECTED_FORGEJO.into());
    capabilities.push(workers::FORGEJO_SIGNING.into());
    for version in [
        wormation_db::LEGACY_PLUGIN_PROTOCOL,
        wormation_db::PLUGIN_PROTOCOL,
    ] {
        capabilities.push(format!("host:plugin-protocol:{version}"));
    }
    capabilities.sort_unstable();
    let version = env!("CARGO_PKG_VERSION");
    let build_commit = option_env!("WORMATION_COMPILED_COMMIT");
    let query_timeout = Duration::from_secs(3);
    let mut tick = interval(Duration::from_secs(10));
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _ = shutdown.cancelled() => break,
            _ = tick.tick() => {}
        }
        let report = workers::report(
            &pool,
            workers::Report {
                instance_id,
                worker_id: &worker_id,
                version,
                build_commit,
                credential_key_id: &credential_key_id,
                backends: Some((&backend, "postgres")),
                claims: Some(claims.0.load(Ordering::Relaxed)),
            },
        );
        match timeout(query_timeout, report).await {
            Ok(Ok(())) => {
                if let Err(error) =
                    workers::report_capabilities(&pool, instance_id, &capabilities).await
                {
                    tracing::warn!(%error, %worker_id, "could not report node capabilities");
                }
            }
            Ok(Err(error)) => {
                tracing::warn!(%error, %worker_id, "could not report worker heartbeat")
            }
            Err(_) => tracing::warn!(%worker_id, "worker heartbeat timed out"),
        }
    }

    match timeout(query_timeout, workers::stop(&pool, instance_id)).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => tracing::warn!(%error, %worker_id, "could not mark worker offline"),
        Err(_) => tracing::warn!(%worker_id, "marking worker offline timed out"),
    }
}
