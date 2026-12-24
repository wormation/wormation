use std::sync::Arc;
use std::time::Duration;

use sqlx::postgres::PgListener;
use tokio::sync::Semaphore;
use wormation_credentials::{CredentialResolver, OpenKey};
use wormation_dashboards::PanelErrorKind;
use wormation_db::{DASHBOARD_QUERIES_CHANNEL, PgPool, dashboard_queries};

use crate::credential_resolver::{Resolver, Services};

/// Maximum concurrent database dashboard queries per worker, completely separate
/// from flow execution slots.
const MAX_CONCURRENT_PER_WORKER: usize = 4;

pub async fn run(pool: PgPool, key: Arc<OpenKey>, services: Arc<Services>, worker_id: String) {
    let slots = Arc::new(Semaphore::new(MAX_CONCURRENT_PER_WORKER));
    let mut listener = PgListener::connect_with(&pool).await.ok();
    if let Some(ref mut l) = listener
        && let Err(error) = l.listen(DASHBOARD_QUERIES_CHANNEL).await
    {
        tracing::warn!(%error, "could not listen for dashboard queries; falling back to polling");
        listener = None;
    }

    loop {
        let Ok(permit) = slots.clone().acquire_owned().await else {
            break;
        };
        match dashboard_queries::claim_next(&pool, &worker_id).await {
            Ok(Some(job)) => {
                let pool = pool.clone();
                let key = key.clone();
                let services = services.clone();
                let worker_id = worker_id.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    execute_job(&pool, &key, &services, &worker_id, job).await;
                });
                continue;
            }
            Ok(None) => drop(permit),
            Err(error) => {
                drop(permit);
                tracing::warn!(%error, "could not claim dashboard query");
            }
        }
        // Wait for NOTIFY or 1-second polling fallback.
        if let Some(ref mut l) = listener {
            let _ = tokio::time::timeout(Duration::from_secs(1), l.recv()).await;
        } else {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }
}

async fn execute_job(
    pool: &PgPool,
    key: &OpenKey,
    services: &Services,
    worker_id: &str,
    job: dashboard_queries::QueryJob,
) {
    let resolver = Resolver {
        pool,
        tenant: job.tenant_id,
        key: Some(key),
        services,
    };
    let resolved = match resolver.resolve(job.credential_id).await {
        Ok(cred) => cred,
        Err(wormation_credentials::ResolveError::NotFound) => {
            let _ = dashboard_queries::fail(
                pool,
                job.id,
                worker_id,
                PanelErrorKind::MissingSource,
                "The connected database credential is missing.",
            )
            .await;
            return;
        }
        Err(_) => {
            let _ = dashboard_queries::fail(
                pool,
                job.id,
                worker_id,
                PanelErrorKind::Unavailable,
                "Could not decrypt database credentials.",
            )
            .await;
            return;
        }
    };

    let req = &job.request.0;
    match wormation_integrations::run_dashboard_query(
        &resolved,
        &req.panel,
        req.range.as_ref(),
        &req.effective_time_zone,
        req.page,
    )
    .await
    {
        Ok(result) => {
            if let Err(error) = dashboard_queries::complete(pool, job.id, worker_id, &result).await
            {
                tracing::warn!(%error, query_id = %job.id, "failed to store dashboard query result");
            }
        }
        Err(error) => {
            if let Err(db_err) =
                dashboard_queries::fail(pool, job.id, worker_id, error.kind, &error.message).await
            {
                tracing::warn!(%db_err, query_id = %job.id, "failed to store dashboard query error");
            }
        }
    }
}
