use crate::credential_resolver::{Resolver, Services};
use std::{sync::Arc, time::Duration};
use wormation_credentials::{Address, OpenKey};
use wormation_db::{
    PgPool,
    remote_directories::{self as jobs, Job, Listing},
};

pub async fn run(pool: PgPool, key: Arc<OpenKey>, services: Arc<Services>) {
    let mut prune = tokio::time::interval(Duration::from_secs(30));
    loop {
        tokio::select! {
            _=prune.tick()=>{
                let _=sqlx::query("DELETE FROM remote_directory_jobs WHERE expires_at<clock_timestamp()").execute(&pool).await;
            }
            _=tokio::time::sleep(Duration::from_millis(500))=>{}
        }
        let job = match jobs::claim(&pool).await {
            Ok(Some(job)) => job,
            Ok(None) => continue,
            Err(_) => {
                tracing::warn!("Remote directory queue unavailable");
                continue;
            }
        };
        let resolver = Resolver {
            pool: &pool,
            tenant: job.tenant_id,
            key: Some(&key),
            services: &services,
        };
        let cancelled = async {
            loop {
                tokio::time::sleep(Duration::from_millis(250)).await;
                if !matches!(jobs::active(&pool, job.tenant_id, job.id).await, Ok(true)) {
                    return;
                }
            }
        };
        let result = tokio::select! {
            _=cancelled=>continue,
            result=tokio::time::timeout(Duration::from_secs(25),execute(&resolver,&job))=>result.unwrap_or(Err("Directory lookup timed out.")),
        };
        if jobs::finish(&pool, &job, result).await.is_err() {
            tracing::warn!("Could not finish remote directory lookup");
        }
    }
}

async fn execute(resolver: &Resolver<'_>, job: &Job) -> Result<Listing, &'static str> {
    const CHANGED: &str = "Check the selected credentials and retry.";
    let address = |credential| Address {
        tenant: job.tenant_id,
        credential,
    };
    let (version, target) = resolver
        .load(address(job.credential_id))
        .await
        .map_err(|_| CHANGED)?;
    if version != job.credential_version
        || !matches!(
            target.kind.as_str(),
            "sshPrivateKey" | "sshPassword" | "sftp" | "ftp"
        )
    {
        return Err(CHANGED);
    }
    let jump = if let Some(id) = job.jump_id {
        let (version, login) = resolver.load(address(id)).await.map_err(|_| CHANGED)?;
        if matches!(target.kind.as_str(), "sftp" | "ftp")
            || Some(version) != job.jump_version
            || !matches!(login.kind.as_str(), "sshPrivateKey" | "sshPassword")
        {
            return Err(CHANGED);
        }
        Some(login)
    } else {
        None
    };
    if !jobs::active(resolver.pool, job.tenant_id, job.id)
        .await
        .map_err(|_| CHANGED)?
    {
        return Err(CHANGED);
    }
    if target.kind == "ftp" {
        return wormation_integrations::browse_ftp(&target, &job.path, job.include_files).await;
    }
    wormation_integrations::browse_remote(&target, jump.as_ref(), &job.path, job.include_files)
        .await
}
