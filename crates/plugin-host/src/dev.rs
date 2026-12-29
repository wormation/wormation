//! Development-only filesystem access. Workers use only the published snapshot.
pub use crate::dev_policy::{CredentialAccess, KindAccess, Preview};
use crate::{
    cli, icon,
    tenant::{Catalog, MAX_HOSTS, MAX_ICONS, MAX_MANIFEST, Manifest, valid_host},
};
use anyhow::{Context, Result, ensure};
use cap_std::fs::Dir;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io::Read,
    path::{Component, Path},
    sync::Arc,
    time::Duration,
};
use wormation_db::{
    PgPool, Uuid,
    plugins::Upload,
    plugins_dev::{self as db, Link},
};

pub fn enabled() -> bool {
    std::env::var("WORMATION_PLUGIN_DEV_LINKS").is_ok_and(|value| value == "true")
}

fn project(path: &str, pinned: Option<&str>) -> Result<(String, Dir)> {
    ensure!(!path.starts_with("//"), "use a local directory");
    let path = Path::new(path);
    #[cfg(windows)]
    if let Some(Component::Prefix(prefix)) = path.components().next() {
        use std::path::Prefix;
        ensure!(
            matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)),
            "use a local drive"
        );
    }
    ensure!(
        path.is_absolute() && !path.components().any(|c| c == Component::ParentDir),
        "use an absolute local path without .."
    );
    let path = path.canonicalize().context("plugin directory not found")?;
    ensure!(
        path.parent().is_some(),
        "link a plugin project, not a filesystem root"
    );
    ensure!(
        pinned.is_none_or(|root| Path::new(root) == path),
        "project directory changed target; unlink and link it again"
    );
    let dir = Dir::open_ambient_dir(&path, cap_std::ambient_authority())?;
    Ok((
        path.to_str().context("non-UTF8 plugin path")?.to_owned(),
        dir,
    ))
}

fn relative(path: &str) -> Result<()> {
    ensure!(
        Path::new(path)
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir)),
        "plugin files must be relative paths without .."
    );
    Ok(())
}

fn read(dir: &Dir, path: &str, max: usize) -> Result<Vec<u8>> {
    relative(path)?;
    let meta = dir
        .metadata(path)
        .with_context(|| format!("check {path}"))?;
    ensure!(
        meta.is_file() && meta.len() <= max as u64,
        "invalid or oversized {path}"
    );
    let mut bytes = Vec::new();
    dir.open(path)?
        .take(max as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= max, "oversized {path}");
    Ok(bytes)
}

fn manifest(dir: &Dir, name: &str, bytes: &[u8], stamp: &mut Stamp) -> Result<Manifest> {
    let mut m: Manifest = if name == "manifest.toml" {
        toml::from_str(std::str::from_utf8(bytes)?)?
    } else {
        serde_json::from_slice(bytes)?
    };
    ensure!(m.icons.len() <= MAX_ICONS, "at most {MAX_ICONS} icons");
    for markup in m.icons.values_mut() {
        if !markup.trim_start().starts_with('<') {
            stamp.insert(markup.clone(), metadata(dir, markup)?);
            *markup = String::from_utf8(read(dir, markup, icon::MAX_MARKUP)?)?;
        }
        *markup = icon::parse(markup)?.to_svg();
    }
    Ok(m)
}

pub struct Source {
    pub path: String,
    pub component: String,
    pub hosts: Vec<String>,
    pub actor: Option<Uuid>,
}

struct Files {
    root: String,
    path: String,
    component: String,
    manifest: Manifest,
    /// `provider.toml` of a project that uses a credential provider.
    provider: Option<Manifest>,
    bytes: Arc<[u8]>,
}

type FileStamp = (cap_std::time::SystemTime, u64);
type Stamp = BTreeMap<String, FileStamp>;

fn metadata(dir: &Dir, name: &str) -> Result<FileStamp> {
    relative(name)?;
    let meta = dir
        .metadata(name)
        .with_context(|| format!("check {name}"))?;
    ensure!(meta.is_file(), "expected a file: {name}");
    Ok((meta.modified()?, meta.len()))
}

fn load(
    path: &str,
    pinned: Option<&str>,
    component: &str,
    previous: Option<Stamp>,
    failed: &mut Option<Vec<u8>>,
) -> Result<Option<(Files, Stamp)>> {
    let (root, dir) = project(path, pinned)?;
    let component = if component.is_empty() {
        "plugin.wasm"
    } else {
        component
    };
    let bundle = component.ends_with(".wormation-plugin");
    ensure!(
        bundle || component.ends_with(".wasm"),
        "choose a .wasm component or .wormation-plugin bundle"
    );
    let name = if bundle {
        None
    } else if dir.try_exists("manifest.toml")? {
        Some("manifest.toml")
    } else {
        Some("manifest.json")
    };
    let mut stamp = Stamp::new();
    // Only a credential provider may omit the component.
    let data_only = match name {
        Some(name) if !dir.try_exists(component)? => read(&dir, name, MAX_MANIFEST)
            .and_then(|raw| manifest(&dir, name, &raw, &mut Stamp::new()))
            .is_ok_and(|m| m.credential_provider),
        _ => false,
    };
    if !data_only {
        stamp.insert(component.to_owned(), metadata(&dir, component)?);
    }
    if name.is_some() && dir.try_exists(PROVIDER)? {
        stamp.insert(PROVIDER.into(), metadata(&dir, PROVIDER)?);
    }
    if let Some(name) = name {
        stamp.insert(name.into(), metadata(&dir, name)?);
    }
    // Include icon dependencies, but don't reopen an obsolete icon if
    // the manifest itself changed and may have removed it.
    if let Some(previous) = previous
        && stamp
            .iter()
            .all(|(path, value)| previous.get(path) == Some(value))
        && previous.iter().all(|(path, value)| {
            stamp.contains_key(path) || metadata(&dir, path).is_ok_and(|v| v == *value)
        })
    {
        return Ok(None);
    }
    // When parsing fails there is no decoded component to fingerprint.
    // Identify the malformed manifest or bundle instead.
    let raw = match name {
        Some(name) => read(&dir, name, MAX_MANIFEST)?,
        None => read(&dir, component, 33 * 1024 * 1024)?,
    };
    let (manifest, bytes) = match name {
        None => cli::decode_bundle(&raw),
        Some(name) => manifest(&dir, name, &raw, &mut stamp).and_then(|m| {
            let bytes = if m.credential_provider {
                Vec::new()
            } else {
                read(&dir, component, 24 * 1024 * 1024)?
            };
            Ok((m, bytes))
        }),
    }
    .inspect_err(|_| *failed = Some(Sha256::digest(&raw).to_vec()))?;
    let provider = if manifest.requires_provider.is_some() && stamp.contains_key(PROVIDER) {
        let raw = read(&dir, PROVIDER, MAX_MANIFEST)?;
        let parsed = std::str::from_utf8(&raw)
            .map_err(anyhow::Error::from)
            .and_then(|text| Ok(toml::from_str(text)?));
        Some(parsed.context("read provider.toml")?)
    } else {
        None
    };
    ensure!(
        serde_json::to_vec(&manifest)?.len() <= MAX_MANIFEST,
        "manifest exceeds 96 KiB"
    );
    Ok(Some((
        Files {
            root,
            path: path.to_owned(),
            component: if data_only {
                String::new()
            } else {
                component.into()
            },
            manifest,
            provider,
            bytes: bytes.into(),
        },
        stamp,
    )))
}

/// The provider manifest that `plugin pack --provider-manifest` also uses.
const PROVIDER: &str = "provider.toml";

/// Add the provider's credential types and hosts, as `plugin pack` does.
/// `provider.toml` always decides, so linking or unlinking a provider never
/// changes a consumer that has one.
async fn resolve_provider(
    pool: &PgPool,
    tenant: Uuid,
    manifest: &mut Manifest,
    local: Option<&Manifest>,
) -> Result<()> {
    let Some(reference) = manifest.requires_provider.clone() else {
        return Ok(());
    };
    // Bundles already carry the resolved contract.
    if !manifest.credential_types.is_empty() {
        return Ok(());
    }
    let name = reference.split('#').next().unwrap_or_default();
    let id = name.split('@').next().unwrap_or_default();
    let (provider, source): (Manifest, _) = match local {
        Some(local) => (
            serde_json::from_value(serde_json::to_value(local)?)?,
            PROVIDER,
        ),
        None => {
            let link = db::list(pool, tenant)
                .await?
                .into_iter()
                .find(|l| l.package == id && l.manifest["credential_provider"] == true)
                .with_context(|| {
                    format!(
                        "This plugin uses the credential provider `{name}`. Copy the provider's manifest into this project as provider.toml, or link the provider first."
                    )
                })?;
            (
                serde_json::from_value(link.manifest)?,
                "the linked provider",
            )
        }
    };
    let found = provider.provider_pin().unwrap_or_default();
    manifest
        .resolve_provider(provider)
        .with_context(|| format!("This plugin requires `{reference}`, but {source} is `{found}`"))
}

/// A validated build and the permission set it would run with.
struct Candidate {
    manifest: Manifest,
    digest: [u8; 32],
    qualified_kinds: Vec<String>,
    callback_triggers: BTreeMap<String, wormation_triggers::callback::Declaration>,
    lookups: serde_json::Value,
    hosts: Vec<String>,
    extra: Vec<String>,
    /// Access of a protocol 0.3.0 plugin or provider.
    policy: Option<serde_json::Value>,
}

const OAUTH_WORKER_REQUIRED: &str =
    "Start a worker and upgrade all live workers before linking plugin OAuth access.";
const LOOKUP_WORKER_REQUIRED: &str =
    "Start a worker and upgrade all live workers before linking multiple OAuth lookup paths.";

async fn candidate(
    catalog: &Catalog,
    pool: &PgPool,
    tenant: Uuid,
    requested_hosts: Vec<String>,
    files: &Files,
    old: Option<&Link>,
) -> Result<Candidate> {
    let mut manifest: Manifest = serde_json::from_value(serde_json::to_value(&files.manifest)?)?;
    // A watcher may reload a previously reviewed legacy link, but it cannot
    // turn another project into a new Google provider or pinned consumer.
    if !old.is_some_and(|link| {
        link.manifest["credential_provider"]
            .as_bool()
            .unwrap_or(false)
            == manifest.credential_provider
            && link.manifest["requires_provider"].as_str() == manifest.requires_provider.as_deref()
    }) {
        manifest.check_new_install()?;
    }
    resolve_provider(pool, tenant, &mut manifest, files.provider.as_ref()).await?;
    let prepared = catalog
        .prepare_build(manifest, files.bytes.clone(), true)
        .await?;
    let m = prepared.manifest;
    ensure!(
        old.is_none_or(|l| l.package == m.id),
        "manifest ID changed; unlink before changing package"
    );
    ensure!(
        old.is_none_or(|l| l.protocol() == m.protocol.as_deref()),
        "plugin protocol changed; unlink the project and link it again"
    );
    let mut hosts = m.requested_hosts().clone();
    let extra = if m.tenant_hosts {
        requested_hosts
    } else {
        ensure!(
            old.is_some() || requested_hosts.is_empty(),
            "manifest does not request tenant_hosts"
        );
        vec![]
    };
    ensure!(extra.iter().all(|h| valid_host(h)), "invalid tenant host");
    hosts.extend(extra.iter().cloned());
    ensure!(hosts.len() <= MAX_HOSTS, "too many hosts");
    // Linking must never activate the protocol.
    ensure!(
        m.protocol.is_none() || wormation_db::plugin_protocol_v3(pool).await?,
        "Plugin protocol 0.3.0 is not active. Open Workers → Update protocol, then link the project again."
    );
    // Older workers cannot read a type with a token path.
    ensure!(
        m.requested_types().all(|d| d.auth.token_path().is_none())
            || wormation_db::workers::supports(pool, wormation_db::workers::CONNECTION_TOKEN)
                .await?,
        "Start a worker and upgrade all live workers before linking a credential type that signs in at its Service URL."
    );
    ensure!(
        !m.requested_types().any(|d| d.auth.signs_requests())
            || wormation_db::workers::supports(pool, wormation_db::workers::OAUTH1_SIGNING).await?,
        "Start a worker and upgrade all live workers before linking a credential type that signs requests with OAuth 1.0a."
    );
    ensure!(
        !m.requested_types().any(|d| d.auth.multiple_lookup_paths())
            || wormation_db::workers::supports(pool, wormation_db::workers::OAUTH_LOOKUP_PATHS)
                .await?,
        LOOKUP_WORKER_REQUIRED
    );
    ensure!(
        !m.requested_types()
            .any(|d| d.auth.selectable_access()
                || m.provider_pin().is_none() && d.requires_consent())
            || wormation_db::workers::supports(pool, wormation_db::workers::OAUTH_PERMISSIONS)
                .await?,
        OAUTH_WORKER_REQUIRED
    );
    let policy = (m.protocol.is_some() || m.credential_provider)
        .then(|| crate::dev_policy::canonical(&m, &extra));
    Ok(Candidate {
        manifest: m,
        digest: prepared.digest,
        qualified_kinds: prepared.qualified_kinds,
        callback_triggers: prepared.callback_triggers,
        lookups: prepared.lookups,
        hosts: hosts.into_iter().collect(),
        extra,
        policy,
    })
}

async fn publish(
    catalog: &Catalog,
    pool: &PgPool,
    tenant: Uuid,
    source: Source,
    files: Files,
    old: Option<&Link>,
) -> Result<String> {
    let c = candidate(catalog, pool, tenant, source.hosts, &files, old).await?;
    let m = &c.manifest;
    if (c.policy.is_some() || m.requires_provider.is_some())
        && let Some(old) = old
        && old.approved_policy == c.policy
        && old.digest == c.digest
        && old.manifest == serde_json::to_value(m)?
    {
        // Identical to the active build: never invalidate admitted runs.
        ensure!(
            db::settled(pool, tenant, old).await?,
            "link exists or changed concurrently"
        );
        return Ok(hex::encode(c.digest));
    }
    // Accounts belong to the provider, so linked consumers can share them.
    let owner = m
        .requires_provider
        .as_deref()
        .and_then(|pin| pin.split('@').next())
        .unwrap_or(&m.id);
    let recipes = m
        .recipes(&c.digest)
        .into_values()
        .map(|r| {
            // Only the optional lookup can be added to an existing development
            // connection. Its own scope still requires explicit consent.
            let mut identity = r.definition.clone();
            if let wormation_credentials::plugin::Auth::OAuth2AuthorizationCode { lookup, .. } =
                &mut identity.auth
            {
                *lookup = None;
            }
            let hash = wormation_db::plugin_links::fingerprint(
                &identity,
                m.tenant_hosts,
                m.hosts_from_credentials,
            );
            let suffix = format!(".{}:{}", r.definition.id, hex::encode(hash));
            // Preserve a matching account on this exact link when it takes
            // ownership of its previously bound provider type.
            let previous = old
                .filter(|_| m.requires_provider.is_none() && r.definition.requires_consent())
                .and_then(|l| l.approved_types.iter().find(|id| id.ends_with(&suffix)));
            (
                previous
                    .cloned()
                    .unwrap_or_else(|| format!("plugin:devlink.{owner}{suffix}")),
                r,
            )
        })
        .collect();
    let upload = Upload {
        recipes,
        package: &m.id,
        version: "dev",
        digest: &c.digest,
        kinds: &c.qualified_kinds,
        hosts: &c.hosts,
        tenant_hosts: m.tenant_hosts,
        hosts_from_credentials: m.hosts_from_credentials,
        credential: m.http_credential,
        component: &files.bytes,
        icon: m.icon.as_deref().unwrap_or_default(),
        icons: serde_json::to_value(m.glyphs()?)?,
    };
    let build = db::Build {
        upload,
        manifest: serde_json::to_value(m)?,
        root: &files.root,
        path: &files.path,
        component_path: &files.component,
        extra_hosts: &c.extra,
        actor: source.actor,
        policy: c.policy.as_ref(),
        callback_triggers: c.callback_triggers,
        lookups: c.lookups,
    };
    ensure!(
        db::publish(pool, tenant, build, old).await?,
        "link exists or changed concurrently"
    );
    Ok(hex::encode(c.digest))
}

/// Validate the project without storing anything. Cancel leaves the
/// catalog unchanged.
pub async fn preview(
    catalog: &Catalog,
    pool: &PgPool,
    tenant: Uuid,
    source: Source,
) -> Result<Preview> {
    ensure!(enabled(), "development plugin links disabled");
    let path = source.path.clone();
    let component = source.component.clone();
    let (files, _) =
        tokio::task::spawn_blocking(move || load(&path, None, &component, None, &mut None))
            .await??
            .context("no build")?;
    let c = candidate(catalog, pool, tenant, source.hosts, &files, None).await?;
    let m = &c.manifest;
    Ok(Preview {
        package: m.id.clone(),
        version: m.version.clone(),
        protocol: m.protocol.clone().unwrap_or_else(|| "0.2.0".into()),
        digest: hex::encode(c.digest),
        kinds: m
            .kinds
            .iter()
            .map(|kind| KindAccess {
                kind: kind.clone(),
                requires: m
                    .execution
                    .get(kind)
                    .map(|p| p.requires.iter().cloned().collect())
                    .unwrap_or_default(),
                automatic_retry: m.execution.get(kind).is_none_or(|p| p.automatic_retry),
            })
            .collect(),
        hosts: m.requested_hosts().iter().cloned().collect(),
        tenant_hosts: c.extra.clone(),
        hosts_from_credentials: m.hosts_from_credentials,
        http_credential: m.http_credential,
        credentials: m
            .requested_types()
            .map(|d| {
                let bound = m
                    .credential_bindings
                    .iter()
                    .filter(|b| b.local_id == d.id)
                    .collect::<Vec<_>>();
                CredentialAccess {
                    id: d.id.clone(),
                    label: d.label.clone(),
                    origin: d.origin.clone().unwrap_or_default(),
                    kinds: bound.iter().flat_map(|b| b.kinds.iter().cloned()).collect(),
                    required: bound.iter().any(|b| b.required),
                }
            })
            .collect(),
    })
}

pub async fn link(
    catalog: &Catalog,
    pool: &PgPool,
    tenant: Uuid,
    source: Source,
) -> Result<String> {
    ensure!(enabled(), "development plugin links disabled");
    let path = source.path.clone();
    let component = source.component.clone();
    let (files, _) =
        tokio::task::spawn_blocking(move || load(&path, None, &component, None, &mut None))
            .await??
            .context("no build")?;
    publish(catalog, pool, tenant, source, files, None).await
}

async fn check(
    catalog: &Catalog,
    pool: &PgPool,
    tenant: Uuid,
    old: &Link,
    stamps: &mut HashMap<Uuid, Stamp>,
    force: bool,
) -> Result<String> {
    let path = old.path.clone();
    let root = old.root.clone();
    let component = old.component_path.clone();
    // `just dev` starts the server first. A worker joining can make the
    // same files usable; retry once it does, without recompiling every tick.
    let mut previous = stamps.get(&old.installation).cloned();
    let waiting_for = match old.last_error.as_deref() {
        Some(OAUTH_WORKER_REQUIRED) => Some(wormation_db::workers::OAUTH_PERMISSIONS),
        Some(LOOKUP_WORKER_REQUIRED) => Some(wormation_db::workers::OAUTH_LOOKUP_PATHS),
        _ => None,
    };
    if previous.is_some()
        && let Some(capability) = waiting_for
        && wormation_db::workers::supports(pool, capability).await?
    {
        previous = None;
    }
    let mut digest = None;
    let mut attempted = None;
    let result = async {
        let (loaded, failed) = tokio::task::spawn_blocking(move || {
            let mut failed = None;
            let result = load(&path, Some(&root), &component, previous, &mut failed);
            (result, failed)
        })
        .await?;
        digest = failed;
        let Some((files, stamp)) = loaded? else {
            return Ok(hex::encode(&old.digest));
        };
        let hash = Sha256::digest(&files.bytes).to_vec();
        digest = Some(hash.clone());
        if !force
            && old.last_error.is_none()
            && hash == old.digest
            && serde_json::to_value(&files.manifest)? == old.manifest
        {
            stamps.insert(old.installation, stamp);
            return Ok(hex::encode(hash));
        }
        let source = Source {
            path: old.path.clone(),
            component: old.component_path.clone(),
            hosts: old.extra_hosts.clone(),
            actor: None,
        };
        attempted = Some(stamp.clone());
        let build = publish(catalog, pool, tenant, source, files, Some(old)).await?;
        stamps.insert(old.installation, stamp);
        Ok(build)
    }
    .await;
    if let Err(ref error) = result {
        let message = format!("{error:#}").chars().take(4096).collect::<String>();
        if old.last_error.as_deref() != Some(&message) || old.failed_digest != digest {
            db::checked(pool, tenant, old, Some(&message), digest.as_deref()).await?;
        }
        stamps.remove(&old.installation);
        // Avoid recompiling a broken component every tick. A changed
        // manifest, icon or component (or Reload now) retries validation.
        if let Some(stamp) = attempted {
            stamps.insert(old.installation, stamp);
        }
    }
    result
}

async fn find(pool: &PgPool, tenant: Uuid, package: &str) -> Result<Link> {
    db::list(pool, tenant)
        .await?
        .into_iter()
        .find(|l| l.package == package)
        .context("plugin not linked")
}

pub async fn reload(
    catalog: &Catalog,
    pool: &PgPool,
    tenant: Uuid,
    package: &str,
) -> Result<String> {
    ensure!(enabled(), "development plugin links disabled");
    let link = find(pool, tenant, package).await?;
    check(catalog, pool, tenant, &link, &mut HashMap::new(), true).await
}

pub async fn poll(catalog: Catalog, pool: PgPool) {
    let ms = std::env::var("WORMATION_PLUGIN_DEV_POLL_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(1500)
        .max(250);
    let mut interval = tokio::time::interval(Duration::from_millis(ms));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut stamps = HashMap::new();
    let mut leader = None;
    loop {
        interval.tick().await;
        let result: Result<()> = async {
            if leader.is_none() {
                leader = db::elect_poller(&pool).await?;
            }
            let Some(session) = leader.as_mut() else {
                return Ok(());
            };
            let mut active = BTreeSet::new();
            for tenant in db::poll_tenants(session).await? {
                for link in db::list(&pool, tenant).await? {
                    active.insert(link.installation);
                    if let Err(error) =
                        check(&catalog, &pool, tenant, &link, &mut stamps, false).await
                    {
                        tracing::debug!(%tenant,%error,"plugin reload failed");
                    }
                }
            }
            stamps.retain(|id, _| active.contains(id));
            Ok(())
        }
        .await;
        if let Err(error) = result {
            leader = None;
            stamps.clear();
            tracing::warn!(%error,"development plugin poll failed")
        } else if leader.is_none() {
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    }
}

#[cfg(test)]
#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn retry_unchanged_provider_after_worker_start(pool: PgPool) {
    use crate::dev_transfers::{database, register_worker};
    use wormation_db::DEFAULT_TENANT_ID as TENANT;
    let pool = database(&pool).await;
    let catalog = Catalog::default();
    let project = std::env::temp_dir().join(format!("wormation-provider-{}", Uuid::new_v4()));
    std::fs::create_dir(&project).unwrap();
    let manifest = project.join("manifest.toml");
    let original = include_str!("../fixtures/scoped/provider.toml");
    std::fs::write(&manifest, original).unwrap();
    let source = Source {
        path: project.to_str().unwrap().into(),
        component: String::new(),
        hosts: vec![],
        actor: None,
    };
    link(&catalog, &pool, TENANT, source).await.unwrap();
    let old = find(&pool, TENANT, "fixture").await.unwrap();
    // Replace fixed consent with access choices, which require an upgraded worker.
    let mut provider: Manifest = toml::from_str(original).unwrap();
    let selectable: Manifest =
        toml::from_str(include_str!("../fixtures/scoped/oauth.toml")).unwrap();
    provider.credential_types = selectable.credential_types;
    std::fs::write(&manifest, toml::to_string(&provider).unwrap()).unwrap();
    let mut stamps = HashMap::new();
    check(&catalog, &pool, TENANT, &old, &mut stamps, false)
        .await
        .unwrap_err();
    let blocked = find(&pool, TENANT, "fixture").await.unwrap();
    assert_eq!(blocked.last_error.as_deref(), Some(OAUTH_WORKER_REQUIRED));
    assert_eq!(blocked.revision, old.revision);
    assert!(stamps.contains_key(&blocked.installation));
    register_worker(&pool).await;
    check(&catalog, &pool, TENANT, &blocked, &mut stamps, false)
        .await
        .unwrap();
    let current = find(&pool, TENANT, "fixture").await.unwrap();
    assert!(current.last_error.is_none() && current.failed_digest.is_none());
    assert_ne!(current.revision, old.revision);

    // A worker supporting selectable access alone cannot resolve a second path.
    let updated = format!(
        "{}\n[credential_types.auth.lookup]\npath = '/labels'\naccess = ['read']\n\
         additional = [{{ path = '/folders', access = ['read', 'edit'] }}]\n",
        toml::to_string(&provider).unwrap()
    );
    std::fs::write(&manifest, updated).unwrap();
    check(&catalog, &pool, TENANT, &current, &mut stamps, false)
        .await
        .unwrap_err();
    let blocked = find(&pool, TENANT, "fixture").await.unwrap();
    assert_eq!(blocked.last_error.as_deref(), Some(LOOKUP_WORKER_REQUIRED));
    assert_eq!(blocked.revision, current.revision);
    sqlx::query(
        "UPDATE worker_registrations SET node_capabilities = array_append(node_capabilities,$1)",
    )
    .bind(wormation_db::workers::OAUTH_LOOKUP_PATHS)
    .execute(&pool)
    .await
    .unwrap();
    check(&catalog, &pool, TENANT, &blocked, &mut stamps, false)
        .await
        .unwrap();
    let linked = find(&pool, TENANT, "fixture").await.unwrap();
    assert!(linked.last_error.is_none() && linked.failed_digest.is_none());
    assert_ne!(linked.revision, current.revision);
    std::fs::remove_dir_all(project).unwrap();
}

#[test]
fn path_policy() {
    let base = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let dir = base.join("plugin");
    std::fs::create_dir_all(&dir).unwrap();
    assert!(project("plugin", None).is_err());
    assert!(project("/", None).is_err());
    assert!(project(dir.join("../plugin").to_str().unwrap(), None).is_err());
    let (root, opened) = project(dir.to_str().unwrap(), None).unwrap();
    let other = base.join("elsewhere/another-plugin");
    std::fs::create_dir_all(&other).unwrap();
    assert!(project(other.to_str().unwrap(), None).is_ok());
    assert!(project(other.to_str().unwrap(), Some(&root)).is_err());
    assert!(read(&opened, "../outside", 32).is_err());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&base, dir.join("escape")).unwrap();
        assert!(project(dir.join("escape").to_str().unwrap(), Some(&root)).is_err());
        std::fs::write(base.join("outside"), "hidden").unwrap();
        assert!(read(&opened, "escape/outside", 32).is_err());
    }
    assert!(!crate::tenant::is_qualified("devlink.shop.shop.api"));
    std::fs::remove_dir_all(base).unwrap();
}
