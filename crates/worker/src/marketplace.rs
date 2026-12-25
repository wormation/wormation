use crate::credential_resolver::{Resolver, Services};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{sync::Arc, time::Duration};
use wormation_app::{
    git::plugin::Remote,
    marketplace::{self, Listing, Release, Task},
};
use wormation_credentials::{CredentialResolver, OpenKey};
use wormation_db::{
    PgPool,
    marketplace::{self as jobs, Claim},
    plugins,
};
use wormation_plugin_host::{installer::Package, tenant::Catalog};

pub async fn run(
    pool: PgPool,
    catalog: Catalog,
    key: Option<Arc<OpenKey>>,
    services: Arc<Services>,
) {
    let mut tick = tokio::time::interval(Duration::from_secs(2));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        let claim = match jobs::claim(&pool).await {
            Ok(Some(job)) => job,
            Ok(None) => continue,
            Err(_) => {
                tracing::warn!("plugin fetch queue unavailable");
                continue;
            }
        };
        let result = execute(&pool, &catalog, key.as_deref(), &services, &claim).await;
        let (data, bytes, failure) = match result {
            Ok((result, bytes)) => (Some(result), bytes, None),
            Err(err) if err.is::<marketplace::PreviewReserve>() => {
                let limit = err.downcast_ref::<marketplace::PreviewReserve>().unwrap();
                (
                    Some(
                        json!({"retry_at":chrono::Utc::now().timestamp()+i64::from(limit.seconds),
                            "reason":"reserve","quota":limit.quota}),
                    ),
                    None,
                    None,
                )
            }
            Err(err) if err.is::<marketplace::discovery::Limit>() => {
                let limit = err.downcast_ref::<marketplace::discovery::Limit>().unwrap();
                let core = claim.request.get("Github").is_some()
                    || claim.request.get("Releases").is_some()
                    || claim.request.get("Preview").is_some()
                    || claim.request.get("Curated").is_some();
                (
                    Some(
                        json!({"retry_at":chrono::Utc::now().timestamp()+i64::from(limit.seconds),"quota":limit.quota,"reason":if core{"core"}else{"search"}}),
                    ),
                    None,
                    None,
                )
            }
            Err(err) => {
                // Never reflect URLs, remote error bodies or credential failures.
                let retry = err
                    .chain()
                    .map(|cause| cause.to_string())
                    .find(|message| message.starts_with("Forge rate limit. Retry in "));
                let message = if claim.source_id.is_none()
                    && let Some(message) = retry
                {
                    message
                } else if let Some(message) = forge_error(&err) {
                    message.into()
                } else if let Some(untested) = err.downcast_ref::<marketplace::Untested>() {
                    untested.to_string()
                } else if err.to_string() == "fetch timeout" {
                    "Fetch exceeded 60 seconds. Check repository size and retry.".into()
                } else if err.to_string() == "validation timeout" {
                    "Component validation exceeded 10 minutes. Check worker load and retry.".into()
                } else if err.to_string() == "plugin protocol" {
                    if err.is::<wormation_db::DbError>() {
                        "Could not check the plugin protocol. Check database availability and retry Preview.".into()
                    } else {
                        wormation_plugin_host::installer::PROTOCOL_REQUIRED.into()
                    }
                } else if err.to_string() == "validation" {
                    "Check tag, package ID, manifest, trusted signature and component exports. Publish a real bundle, not Git LFS.".into()
                } else if err.to_string() == "selection" {
                    "Selection changed or unavailable. Refresh versions, check the tag and release asset or dist/plugin.wormation-plugin.".into()
                } else {
                    "Source unavailable. Check HTTPS origin, read credential, repository visibility and transfer limits.".into()
                };
                (None, None, Some(message))
            }
        };
        if jobs::finish(&pool, &claim, data, bytes.as_deref(), failure.as_deref())
            .await
            .is_err()
        {
            tracing::warn!("could not finish plugin fetch");
        }
    }
}

fn forge_error(error: &anyhow::Error) -> Option<&'static str> {
    error.chain().find_map(|e| match e.to_string().as_str() {
        "forge permission" => Some("GitHub denied access. Check token permissions."),
        "forge auth" | "credential binding" | "forge credential" => {
            Some("Check the marketplace token, instance binding and read permissions.")
        }
        "forge endpoint" => {
            Some("Check the installation root, repository visibility and supported forge API.")
        }
        "forge redirect" => {
            Some("Redirects are unsupported. Use a direct attachment or same-project package link.")
        }
        "forge connection" => {
            Some("Connection failed. Check HTTPS, TLS trust and instance availability.")
        }
        "Destination blocked; check plugin Git origins" => {
            Some("Destination blocked. Ask the operator to check plugin Git origins.")
        }
        _ => None,
    })
}

enum Fetched {
    Metadata(Value),
    Bundle(Box<Release>, Vec<u8>, Option<jobs::github::Quota>),
}

async fn execute(
    pool: &PgPool,
    catalog: &Catalog,
    key: Option<&OpenKey>,
    services: &Services,
    c: &Claim,
) -> Result<(Value, Option<Vec<u8>>)> {
    let fetched = tokio::time::timeout(Duration::from_secs(60), fetch(pool, key, services, c))
        .await
        .context("fetch timeout")??;
    let (release, bytes, quota) = match fetched {
        Fetched::Metadata(data) => return Ok((data, None)),
        Fetched::Bundle(release, bytes, quota) => (release, bytes, quota),
    };

    // Cold compilation of embedded JS/Python runtimes can take minutes,
    // especially when another preview holds the compiler semaphore.
    let package = {
        // Only host milestones are sent, never guest output, URLs or raw errors.
        let start = std::time::Instant::now();
        let (sender, mut events) = tokio::sync::mpsc::channel(16);
        let catalog = catalog.with_progress(move |message| {
            let _ = sender.try_send(format!("{:6.1}s  {message}", start.elapsed().as_secs_f32()));
        });
        let mut log = vec![format!(
            "   0.0s  Download complete ({} bytes). Reading bundle.",
            bytes.len()
        )];
        let validation = tokio::time::timeout(
            Duration::from_secs(600),
            Package::from_bundle(&catalog, &bytes, &release.package, &release.tag),
        );
        tokio::pin!(validation);
        loop {
            ensure!(
                jobs::renew_validation(pool, c, &log).await?,
                "lost preview lease"
            );
            let finished = tokio::select! {
                result = &mut validation => Some(result),
                Some(line) = events.recv() => { log.push(line); None },
                _ = tokio::time::sleep(Duration::from_secs(25)) => {
                    log.push(format!("{:6.1}s  Worker active. Validation still in progress.", start.elapsed().as_secs_f32()));
                    None
                },
            };
            while let Ok(line) = events.try_recv() {
                log.push(line);
            }
            if let Some(result) = finished {
                ensure!(
                    jobs::renew_validation(pool, c, &log).await?,
                    "lost preview lease"
                );
                break result
                    .context("validation timeout")?
                    .context("validation")?;
            }
        }
    };
    package
        .check_protocol(pool)
        .await
        .context("plugin protocol")?;
    let mut preview = json!({
        "release": release, "bundle": hex::encode(Sha256::digest(&bytes)),
        "package": package.summary(), "source": c.source_id,
        "transport": if c.source_id.is_some() { "git" } else { "github" }
    });
    if let Some((id, revision)) = c.instance_id.zip(c.instance_revision) {
        let s = jobs::instance(pool, c.tenant_id, id, revision)
            .await?
            .context("selection")?;
        preview["transport"] = json!(s.provider);
        preview["instance"] = json!({"id":id,"name":s.name,"base_url":s.base_url});
    }
    if let Some(q) = quota {
        preview["quota"] = json!(q);
    }
    Ok((preview, Some(bytes)))
}

fn public_github(credential: wormation_db::Uuid, revision: i64) -> jobs::Instance {
    jobs::Instance {
        id: wormation_db::Uuid::nil(),
        name: "GitHub".into(),
        provider: "github".into(),
        base_url: "https://api.github.com".into(),
        credential_id: Some(credential),
        enabled: true,
        revision,
    }
}

async fn fetch(
    pool: &PgPool,
    key: Option<&OpenKey>,
    services: &Services,
    c: &Claim,
) -> Result<Fetched> {
    let task: Task = serde_json::from_value(c.request.clone())?;
    let instance = if let Task::PublicGithub { revision, .. } = &task {
        let (credential_id, current) = jobs::github::binding(pool, c.tenant_id).await?;
        ensure!(current == *revision && credential_id.is_some(), "selection");
        credential_id.map(|id| public_github(id, current))
    } else if c.source_id.is_none()
        && c.instance_id.is_none()
        && matches!(
            task,
            Task::Github { .. } | Task::Preview(_) | Task::Curated { .. }
        )
    {
        let (credential_id, revision) = jobs::github::releases(pool, c.tenant_id).await?;
        ensure!(
            c.release_revision.unwrap_or_default() == revision,
            "selection"
        );
        credential_id.map(|id| public_github(id, revision))
    } else if let Some((id, revision)) = c.instance_id.zip(c.instance_revision) {
        Some(
            jobs::instance(pool, c.tenant_id, id, revision)
                .await?
                .context("selection")?,
        )
    } else {
        None
    };
    let config = match &task {
        Task::TestInstance(s) => Some(s),
        _ => instance.as_ref(),
    };
    if c.source_id.is_none() && !matches!(task, Task::Test { .. }) {
        ensure!(marketplace::public_enabled(), "Discovery disabled");
    }
    let mut forge = if let Some(s) = config {
        let credential = if let Some(id) = s.credential_id {
            Some(
                Resolver {
                    pool,
                    tenant: c.tenant_id,
                    key,
                    services,
                }
                .resolve(id)
                .await
                .context("forge credential")?,
            )
        } else {
            None
        };
        // A credential can be rotated while the resolver is awaiting a secret manager.
        if let Some(revision) = c.release_revision {
            ensure!(
                marketplace::browse::current_release(pool, c.tenant_id, revision).await?,
                "selection"
            );
        }
        Some(marketplace::forge::Forge::open(s, credential.as_ref()).await?)
    } else {
        None
    };
    let source = if let Some(id) = c.source_id {
        Some(
            jobs::sources(pool, c.tenant_id)
                .await?
                .into_iter()
                .find(|s| s.id == id && Some(s.revision) == c.source_revision)
                .context("source changed")?,
        )
    } else {
        None
    };
    let endpoint = match (&task, &source) {
        (Task::Test { url, credential }, None) => Some((url, *credential)),
        (_, Some(s)) => Some((&s.repository, s.credential_id)),
        _ => None,
    };
    let credential = if let Some((_, Some(id))) = endpoint {
        Some(
            Resolver {
                pool,
                tenant: c.tenant_id,
                key,
                services,
            }
            .resolve(id)
            .await?,
        )
    } else {
        None
    };
    let mut git = if let Some((url, _)) = endpoint {
        Some(Remote::open(url, credential.as_ref()).await?)
    } else {
        None
    };
    let is_github = instance.as_ref().is_some_and(|s| s.provider == "github")
        || (c.instance_id.is_none()
            && c.source_id.is_none()
            && matches!(
                task,
                Task::Github { .. } | Task::Preview(_) | Task::Curated { .. }
            ));
    let mut summary = None;
    let mut quota = None;
    let mut listing: Listing = match task {
        Task::TestInstance(_) => {
            let result = forge
                .as_mut()
                .context("missing instance")?
                .search(pool, c.tenant_id, "", 0, false)
                .await?;
            return Ok(Fetched::Metadata(
                json!({"tested":true,"quota":result.quota}),
            ));
        }
        Task::Search { ref query, page } => {
            let search = forge
                .as_mut()
                .context("missing instance")?
                .search(pool, c.tenant_id, query, page, false)
                .await?;
            return Ok(Fetched::Metadata(json!({"search":search})));
        }
        Task::PublicGithub {
            ref query,
            page,
            browse: false,
            ..
        } => {
            let search = forge
                .as_mut()
                .context("missing instance")?
                .search(pool, c.tenant_id, query, page, true)
                .await?;
            return Ok(Fetched::Metadata(json!({"search":search})));
        }
        Task::PublicGithub {
            page, browse: true, ..
        } => {
            ensure!(
                marketplace::browse::enabled(),
                "GitHub browsing is disabled by the operator"
            );
            let search = forge
                .as_mut()
                .context("missing instance")?
                .browse(pool, c.tenant_id, page, true)
                .await?;
            return Ok(Fetched::Metadata(json!({"search":search, "browse":true})));
        }
        Task::Browse { page } => {
            let search = forge
                .as_mut()
                .context("missing instance")?
                .browse(pool, c.tenant_id, page, false)
                .await?;
            return Ok(Fetched::Metadata(json!({"search":search, "browse":true})));
        }
        Task::Releases {
            ref repository,
            id,
            prerelease,
            page,
        } if !is_github => {
            forge
                .as_mut()
                .context("missing instance")?
                .releases(repository, id, prerelease, page)
                .await?
        }
        Task::Releases {
            ref repository,
            id,
            prerelease,
            page,
        }
        | Task::Github {
            ref repository,
            id,
            prerelease,
            page,
            ..
        } => {
            let auth = match &forge {
                Some(f) => f.github(pool, c.tenant_id, false)?,
                None => marketplace::Github::new(pool, false),
            };
            let cached = matches!(
                task,
                Task::Github {
                    allow_cached: true,
                    ..
                }
            );
            let (listing, info) =
                marketplace::releases(repository, id, prerelease, page, cached, &auth).await?;
            quota = auth.quota();
            summary = Some(info);
            listing
        }
        Task::Git { prerelease, page } => {
            git.as_mut()
                .context("missing Git source")?
                .list(
                    &source.as_ref().context("missing source")?.package,
                    prerelease,
                    page,
                )
                .await?
        }
        Task::Test { .. } => {
            git.as_mut()
                .context("missing Git source")?
                .list("", false, 0)
                .await?;
            return Ok(Fetched::Metadata(json!({"tested":true})));
        }
        Task::Curated {
            ref repository,
            id,
            ref package,
            ref tag,
            ref sha256,
        } => {
            ensure!(is_github && marketplace::curated::enabled(), "selection");
            let auth = match &forge {
                Some(f) => f.github(pool, c.tenant_id, true)?,
                None => marketplace::Github::new(pool, true),
            };
            let (release, bytes) =
                marketplace::download_tested(repository, id, package, tag, sha256, &auth)
                    .await
                    .map_err(|e| {
                        if e.is::<marketplace::Untested>() {
                            e
                        } else {
                            e.context("selection")
                        }
                    })?;
            return Ok(Fetched::Bundle(Box::new(release), bytes, auth.quota()));
        }
        Task::Preview(ref release) => {
            let bytes = if is_github {
                let auth = match &forge {
                    Some(f) => f.github(pool, c.tenant_id, true)?,
                    None => marketplace::Github::new(pool, true),
                };
                let bytes = marketplace::download(release, &auth)
                    .await
                    .context("selection")?;
                quota = auth.quota();
                bytes
            } else if let Some(forge) = forge.as_mut() {
                forge.download(release).await.context("selection")?
            } else if let Some(remote) = git.as_mut() {
                ensure!(
                    release.repository_id == 0
                        && source
                            .as_ref()
                            .is_some_and(|s| s.package == release.package),
                    "selection"
                );
                remote.bundle(release).await.context("selection")?
            } else {
                anyhow::bail!("selection")
            };
            return Ok(Fetched::Bundle(Box::new(release.clone()), bytes, quota));
        }
    };
    for installed in plugins::list(pool, c.tenant_id).await? {
        if let Some(old) = installed
            .provenance
            .filter(|v| v["instance"]["id"] == json!(c.instance_id))
            .and_then(|v| serde_json::from_value::<marketplace::Release>(v["release"].clone()).ok())
            && listing
                .releases
                .iter()
                .any(|r| r.repository == old.repository && r.tag == old.tag && *r != old)
        {
            listing.warnings.push(format!(
                "Source drift: {} {} changed upstream. Installed bytes are unchanged.",
                installed.package, installed.version
            ));
        }
    }
    let mut result = serde_json::to_value(listing)?;
    if let Some(info) = summary {
        result["github_update"] = json!(info);
        result["quota"] = json!(quota);
    }
    Ok(Fetched::Metadata(result))
}
