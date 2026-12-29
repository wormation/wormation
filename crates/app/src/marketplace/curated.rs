//! Plugins tested by the Wormation team. The catalog holds metadata and
//! screenshots only; bundles still come from each plugin's GitHub Releases.
use super::{BUDGET, client, identifier, limited, public_enabled, repo_name, version};
use anyhow::{Context, Result, bail, ensure};
use image::{ImageDecoder, ImageFormat, ImageReader, Limits, codecs::webp::WebPDecoder};
use reqwest::{Response, Url, header};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    io::Cursor,
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};
use tokio::sync::Semaphore;
use wormation_db::{
    PgPool,
    marketplace::curated::{self as cache, Outcome},
};

const ROOT: &str = "https://wormation.com/plugin-catalog/";
const CATALOG: usize = 1024 * 1024;
const FRESH: i64 = 6 * 3600;
const MAX_AGE: i64 = 48 * 3600;
/// Repeated clicks on Refresh reuse a copy that was just confirmed.
const SETTLED: i64 = 15;
const PLUGINS: usize = 200;
const SCREENSHOTS: usize = 6;
const IMAGE: usize = 1024 * 1024;
const THUMBNAIL: usize = 80 * 1024;
const IMAGES: usize = 32 * 1024 * 1024;

pub fn enabled() -> bool {
    public_enabled()
        && !matches!(
            std::env::var("WORMATION_PLUGIN_CURATED").as_deref(),
            Ok("false" | "0")
        )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Bronze,
    Silver,
    Gold,
    Platinum,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Done,
    Todo,
    Exempt,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Plugin,
    CredentialProvider,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Rule {
    pub id: String,
    pub level: Level,
    pub title: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Check {
    pub rule: String,
    pub status: Status,
    /// Why a rule does not apply or what is still missing.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tested {
    pub tag: String,
    pub bundle_sha256: String,
    pub wormation: String,
    pub date: chrono::NaiveDate,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Screenshot {
    pub sha256: String,
    pub thumbnail_sha256: String,
    pub width: u32,
    pub height: u32,
    pub alt: String,
    #[serde(default)]
    pub caption: String,
    pub release: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Plugin {
    pub package: String,
    pub name: String,
    pub summary: String,
    pub category: String,
    pub kind: Kind,
    #[serde(default)]
    pub icon: String,
    pub repository: String,
    pub repository_id: u64,
    #[serde(default)]
    pub requires: Vec<String>,
    pub level: Level,
    pub tested: Tested,
    pub checks: Vec<Check>,
    #[serde(default)]
    pub screenshots: Vec<Screenshot>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Catalog {
    pub schema: u32,
    pub rules: Vec<Rule>,
    pub plugins: Vec<Plugin>,
}

fn text(value: &str, max: usize) -> bool {
    !value.trim().is_empty() && value.len() <= max && !value.chars().any(char::is_control)
}

fn sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn icon(value: &str) -> bool {
    value.len() <= 64
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b':'))
}

impl Catalog {
    // Apply this to cached snapshots too. A removed dependency must not leave
    // entries that still offer to install it.
    fn remove_retired(&mut self) {
        let mut hidden = HashSet::new();
        for plugin in &self.plugins {
            if plugin.kind == Kind::CredentialProvider && plugin.package == "google" {
                hidden.insert(plugin.package.clone());
            }
        }
        if hidden.is_empty() {
            return;
        }
        loop {
            let before = hidden.len();
            for plugin in &self.plugins {
                if plugin.requires.iter().any(|id| hidden.contains(id)) {
                    hidden.insert(plugin.package.clone());
                }
            }
            if hidden.len() == before {
                break;
            }
        }
        self.plugins.retain(|p| !hidden.contains(&p.package));
    }

    /// The whole file is accepted or the previous copy stays.
    fn parse(bytes: &[u8]) -> Result<Self> {
        let catalog: Self = serde_json::from_slice(bytes).context("Malformed catalog")?;
        ensure!(catalog.schema == 1, "Unsupported catalog schema");
        ensure!(
            catalog.plugins.len() <= PLUGINS && (1..=64).contains(&catalog.rules.len()),
            "Catalog too large"
        );
        let mut rules = HashSet::new();
        for rule in &catalog.rules {
            ensure!(
                identifier(&rule.id) && text(&rule.title, 200) && rules.insert(rule.id.as_str()),
                "Invalid rule"
            );
        }
        let packages: HashSet<_> = catalog.plugins.iter().map(|p| p.package.as_str()).collect();
        let repositories: HashSet<_> = catalog.plugins.iter().map(|p| p.repository_id).collect();
        ensure!(
            packages.len() == catalog.plugins.len() && repositories.len() == catalog.plugins.len(),
            "Duplicate plugin"
        );
        for p in &catalog.plugins {
            let checked: HashSet<_> = p.checks.iter().map(|c| c.rule.as_str()).collect();
            ensure!(
                identifier(&p.package)
                    && text(&p.name, 80)
                    && text(&p.summary, 300)
                    && identifier(&p.category)
                    && icon(&p.icon)
                    && repo_name(&p.repository)
                    && (1..=i64::MAX as u64).contains(&p.repository_id)
                    && p.requires.len() <= 4
                    && p.requires
                        .iter()
                        .all(|r| *r != p.package && packages.contains(r.as_str()))
                    && version(&p.tested.tag).is_some()
                    && sha256(&p.tested.bundle_sha256)
                    && semver::Version::parse(&p.tested.wormation).is_ok()
                    && checked == rules
                    && p.checks.len() == rules.len()
                    && p.checks
                        .iter()
                        .all(|c| c.note.is_empty() || text(&c.note, 300))
                    && p.screenshots.len() <= SCREENSHOTS
                    && p.screenshots.iter().all(Screenshot::valid),
                "Invalid entry"
            );
        }
        Ok(catalog)
    }

    fn image_limit(&self, package: &str, digest: &str) -> Option<usize> {
        let plugin = self.plugins.iter().find(|p| p.package == package)?;
        plugin.screenshots.iter().find_map(|s| {
            if s.thumbnail_sha256 == digest {
                Some(THUMBNAIL)
            } else {
                (s.sha256 == digest).then_some(IMAGE)
            }
        })
    }
}

impl Screenshot {
    fn valid(&self) -> bool {
        sha256(&self.sha256)
            && sha256(&self.thumbnail_sha256)
            && (1..=2560).contains(&self.width)
            && (1..=1600).contains(&self.height)
            && text(&self.alt, 300)
            && (self.caption.is_empty() || text(&self.caption, 200))
            && version(&self.release).is_some()
    }
}

pub struct Current {
    pub catalog: Catalog,
    pub generation: i64,
    pub age_seconds: u32,
    /// Set while a failed refresh is backing off.
    pub retry_seconds: Option<u32>,
}

/// Local test fixtures only. Release builds always use the fixed address.
fn root() -> Result<(Url, bool)> {
    #[cfg(debug_assertions)]
    if let Ok(value) = std::env::var("WORMATION_TEST_CURATED_URL") {
        let url = Url::parse(&value)?;
        ensure!(
            matches!(url.host_str(), Some("127.0.0.1" | "localhost")) && url.path().ends_with('/'),
            "The test catalog must be a local directory URL"
        );
        return Ok((url, true));
    }
    Ok((Url::parse(ROOT)?, false))
}

async fn get(path: &str, etag: Option<&str>) -> Result<Response> {
    let (base, local) = root()?;
    let url = base.join(path)?;
    let http = if local {
        reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()?
    } else {
        client(&url, false).await?
    };
    let mut request = http.get(url);
    if let Some(tag) = etag {
        request = request.header(header::IF_NONE_MATCH, tag);
    }
    Ok(request.send().await?)
}

#[derive(Debug)]
struct Backoff(u32);
impl std::fmt::Display for Backoff {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Curated catalog unavailable. Retry in {} seconds",
            self.0
        )
    }
}
impl std::error::Error for Backoff {}

fn retry_after(response: &Response) -> u32 {
    response
        .headers()
        .get(header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u32>().ok())
        .unwrap_or(300)
        .clamp(60, 3600)
}

/// `None` means the cached copy is still current.
async fn fetch(etag: Option<String>) -> Result<Option<(Catalog, Option<String>)>> {
    let response = get("v1/catalog.json", etag.as_deref()).await?;
    match response.status().as_u16() {
        304 if etag.is_some() => return Ok(None),
        200 => {}
        429 | 503 => bail!(Backoff(retry_after(&response))),
        _ => bail!("Catalog request failed"),
    }
    let tag = response
        .headers()
        .get(header::ETAG)
        .and_then(|v| v.to_str().ok())
        .filter(|v| v.len() <= 512)
        .map(String::from);
    let mut budget = BUDGET;
    let bytes = limited(response, CATALOG, &mut budget).await?;
    Ok(Some((Catalog::parse(&bytes)?, tag)))
}

fn usable(s: cache::Snapshot) -> Result<Current> {
    let age = s.age.unwrap_or(MAX_AGE);
    let catalog = s.catalog.filter(|_| age < MAX_AGE);
    let Some(catalog) = catalog else {
        if s.retry > 0 {
            bail!(Backoff(s.retry as u32));
        }
        bail!("Curated catalog unavailable");
    };
    let mut catalog: Catalog = serde_json::from_value(catalog)?;
    catalog.remove_retired();
    Ok(Current {
        catalog,
        generation: s.generation,
        age_seconds: age as u32,
        retry_seconds: (s.retry > 0).then_some(s.retry as u32),
    })
}

pub async fn list(pool: &PgPool, refresh: bool) -> Result<Current> {
    ensure!(enabled(), "Curated plugins are disabled");
    load(pool, refresh, fetch).await
}

async fn load<F>(
    pool: &PgPool,
    refresh: bool,
    fetch: impl FnOnce(Option<String>) -> F,
) -> Result<Current>
where
    F: Future<Output = Result<Option<(Catalog, Option<String>)>>>,
{
    let s = cache::read(pool).await?;
    let limit = if refresh { SETTLED } else { FRESH };
    if s.retry > 0 || (s.catalog.is_some() && s.age.is_some_and(|age| age < limit)) {
        return usable(s);
    }
    let Some(lease) = cache::claim(pool).await? else {
        // Another replica is refreshing. An older copy is good enough meanwhile.
        if let Ok(current) = usable(s) {
            return Ok(current);
        }
        for _ in 0..40 {
            tokio::time::sleep(Duration::from_millis(250)).await;
            let s = cache::read(pool).await?;
            if s.retry > 0 || s.catalog.is_some() {
                return usable(s);
            }
        }
        bail!("Curated catalog refresh pending");
    };
    // An entry the current version cannot read is no reason to send its ETag.
    let etag = s
        .catalog
        .and_then(|c| serde_json::from_value::<Catalog>(c).ok())
        .and(s.etag);
    let result = fetch(etag).await;
    match &result {
        Ok(None) => cache::finish(pool, lease, Outcome::Unchanged).await?,
        Ok(Some((catalog, etag))) => {
            let value = serde_json::to_value(catalog)?;
            cache::finish(pool, lease, Outcome::Changed(&value, etag.as_deref())).await?
        }
        Err(error) => {
            tracing::warn!(%error, "could not refresh the curated plugin catalog");
            let seconds = error.downcast_ref::<Backoff>().map_or(60, |b| b.0);
            cache::finish(pool, lease, Outcome::Failed(seconds)).await?
        }
    };
    usable(cache::read(pool).await?)
}

/// The entry shown to the administrator, or `None` once the list has changed.
pub async fn select(pool: &PgPool, package: &str, generation: i64) -> Result<Option<Plugin>> {
    ensure!(enabled(), "Curated plugins are disabled");
    let s = cache::read(pool).await?;
    if s.generation != generation {
        return Ok(None);
    }
    Ok(usable(s)?
        .catalog
        .plugins
        .into_iter()
        .find(|p| p.package == package))
}

#[derive(Default)]
struct Images {
    entries: HashMap<String, (u64, Arc<Vec<u8>>)>,
    pending: HashMap<String, Arc<tokio::sync::Mutex<()>>>,
    clock: u64,
    size: usize,
}

impl Images {
    fn get(&mut self, digest: &str) -> Option<Arc<Vec<u8>>> {
        self.clock += 1;
        let entry = self.entries.get_mut(digest)?;
        entry.0 = self.clock;
        Some(entry.1.clone())
    }

    fn insert(&mut self, digest: &str, data: Arc<Vec<u8>>) {
        self.clock += 1;
        self.size += data.len();
        if let Some((_, old)) = self.entries.insert(digest.into(), (self.clock, data)) {
            self.size -= old.len();
        }
        while self.size > IMAGES {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, (used, _))| *used)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            if let Some((_, old)) = self.entries.remove(&oldest) {
                self.size -= old.len();
            }
        }
    }
}

static CACHE: LazyLock<Mutex<Images>> = LazyLock::new(Default::default);
static DOWNLOADS: Semaphore = Semaphore::const_new(4);

/// Serve a screenshot named by the current catalog, so that browsers never
/// contact the catalog host. `None` means it is not part of the catalog.
pub async fn image(pool: &PgPool, package: &str, digest: &str) -> Result<Option<Arc<Vec<u8>>>> {
    ensure!(enabled(), "Curated plugins are disabled");
    if !identifier(package) || !sha256(digest) {
        return Ok(None);
    }
    let Some(limit) = usable(cache::read(pool).await?)?
        .catalog
        .image_limit(package, digest)
    else {
        return Ok(None);
    };
    let flight = {
        let mut cache = CACHE.lock().unwrap();
        if let Some(data) = cache.get(digest) {
            return Ok(Some(data));
        }
        cache.pending.entry(digest.into()).or_default().clone()
    };
    let guard = flight.lock().await;
    let cached = CACHE.lock().unwrap().get(digest);
    let result = match cached {
        Some(data) => Ok(data),
        None => download(package, digest, limit).await,
    };
    let mut cache = CACHE.lock().unwrap();
    if let Ok(data) = &result {
        cache.insert(digest, data.clone());
    }
    drop(guard);
    // The map, this task and possibly other waiters hold the flight.
    if Arc::strong_count(&flight) <= 2 {
        cache.pending.remove(digest);
    }
    result.map(Some)
}

async fn download(package: &str, digest: &str, limit: usize) -> Result<Arc<Vec<u8>>> {
    let _permit = DOWNLOADS.acquire().await?;
    let response = get(&format!("images/{package}/{digest}.webp"), None).await?;
    ensure!(response.status() == 200, "Screenshot request failed");
    let mut budget = limit;
    let data = limited(response, limit, &mut budget).await?;
    ensure!(
        hex::encode(Sha256::digest(&data)) == digest,
        "Screenshot checksum changed"
    );
    tokio::task::spawn_blocking(move || {
        decode(&data)?;
        Ok(Arc::new(data))
    })
    .await?
}

fn decode(data: &[u8]) -> Result<()> {
    ensure!(
        image::guess_format(data)? == ImageFormat::WebP,
        "Screenshot is not WebP"
    );
    let header = WebPDecoder::new(Cursor::new(data))?;
    let (width, height) = header.dimensions();
    ensure!(
        !header.has_animation() && width <= 2560 && height <= 1600,
        "Unsupported screenshot"
    );
    let mut reader = ImageReader::with_format(Cursor::new(data), ImageFormat::WebP);
    let mut limits = Limits::default();
    limits.max_image_width = Some(2560);
    limits.max_image_height = Some(1600);
    limits.max_alloc = Some(32 * 1024 * 1024);
    reader.limits(limits);
    reader.decode()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

    pub(crate) fn fixture() -> Value {
        json!({"schema":1,
            "rules":[{"id":"tested-release","level":"bronze","title":"Passed the release test"}],
            "plugins":[{
                "package":"demo","name":"Demo","summary":"Create demo records.","category":"other",
                "kind":"plugin","repository":"org/plugin-demo","repositoryId":12,"level":"bronze",
                "tested":{"tag":"v1.2.0","bundleSha256":"a".repeat(64),"wormation":"0.65.0","date":"2026-12-25"},
                "checks":[{"rule":"tested-release","status":"done"}],
                "screenshots":[{"sha256":"b".repeat(64),"thumbnailSha256":"c".repeat(64),"width":1600,
                    "height":1000,"alt":"Demo node","caption":"Create a record","release":"v1.2.0"}],
                "future":"ignored"}]})
    }

    fn parse(value: &Value) -> Result<Catalog> {
        Catalog::parse(&serde_json::to_vec(value).unwrap())
    }

    #[test]
    fn shared_google_is_hidden_without_hiding_other_providers_or_standalone_plugins() {
        let mut catalog = parse(&fixture()).unwrap();
        let mut provider = catalog.plugins[0].clone();
        provider.kind = Kind::CredentialProvider;
        provider.package = "google".into();
        let mut old = catalog.plugins[0].clone();
        old.package = "old-calendar".into();
        old.requires.push("google".into());
        catalog.plugins.extend([old, provider.clone()]);
        provider.package = "adobe-commerce".into();
        catalog.plugins.push(provider);
        catalog.remove_retired();
        assert_eq!(
            catalog
                .plugins
                .iter()
                .map(|p| p.package.as_str())
                .collect::<Vec<_>>(),
            ["demo", "adobe-commerce"]
        );
    }

    #[test]
    fn rejects_the_whole_file_for_one_bad_entry() {
        let valid = parse(&fixture()).unwrap();
        assert_eq!(valid.image_limit("demo", &"b".repeat(64)), Some(IMAGE));
        assert_eq!(valid.image_limit("demo", &"c".repeat(64)), Some(THUMBNAIL));
        assert_eq!(valid.image_limit("demo", &"d".repeat(64)), None);
        assert_eq!(valid.image_limit("other", &"b".repeat(64)), None);
        for (path, bad) in [
            ("/schema", json!(2)),
            ("/rules", json!([])),
            ("/plugins/0/package", json!("../demo")),
            ("/plugins/0/name", json!("Demo\nplugin")),
            ("/plugins/0/repository", json!("https://example.com")),
            ("/plugins/0/repositoryId", json!(0)),
            ("/plugins/0/level", json!("diamond")),
            ("/plugins/0/requires", json!(["missing"])),
            ("/plugins/0/requires", json!(["demo"])),
            ("/plugins/0/tested/tag", json!("1.2.0")),
            ("/plugins/0/tested/bundleSha256", json!("A".repeat(64))),
            ("/plugins/0/tested/date", json!("yesterday")),
            ("/plugins/0/checks", json!([])),
            ("/plugins/0/checks/0/rule", json!("unknown")),
            ("/plugins/0/screenshots/0/alt", json!("")),
            ("/plugins/0/screenshots/0/width", json!(2561)),
            ("/plugins/0/screenshots/0/sha256", json!("../../etc")),
        ] {
            let mut value = fixture();
            // `requires` is optional and absent from the fixture.
            if let Some(slot) = value.pointer_mut(path) {
                *slot = bad.clone();
            } else {
                value["plugins"][0]["requires"] = bad.clone();
            }
            assert!(parse(&value).is_err(), "{path} = {bad}");
        }
        let mut value = fixture();
        let shot = value["plugins"][0]["screenshots"][0].clone();
        value["plugins"][0]["screenshots"] = json!(vec![shot; 7]);
        assert!(parse(&value).is_err());
        let mut value = fixture();
        let copy = value["plugins"][0].clone();
        value["plugins"].as_array_mut().unwrap().push(copy);
        assert!(parse(&value).is_err());
    }

    #[test]
    fn image_cache_stays_within_its_limit() {
        let mut images = Images::default();
        for n in 0..40 {
            images.insert(&n.to_string(), Arc::new(vec![0; IMAGE]));
            assert!(images.get("0").is_some());
        }
        assert!(images.size <= IMAGES);
        assert_eq!(images.entries.len(), 32);
        images.insert("0", Arc::new(vec![0; 10]));
        assert_eq!(images.size, 31 * IMAGE + 10);
    }

    #[test]
    fn only_still_webp_images_within_limits() {
        let encode = |width, format| {
            let mut out = Cursor::new(Vec::new());
            image::DynamicImage::ImageRgb8(image::RgbImage::new(width, 10))
                .write_to(&mut out, format)
                .unwrap();
            out.into_inner()
        };
        assert!(decode(&encode(32, ImageFormat::WebP)).is_ok());
        assert!(decode(&encode(2561, ImageFormat::WebP)).is_err());
        assert!(decode(&encode(32, ImageFormat::Png)).is_err());
        assert!(decode(b"<svg/>").is_err());
        let mut cut = encode(32, ImageFormat::WebP);
        cut.truncate(30);
        assert!(decode(&cut).is_err());
    }

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn shares_refreshes_and_keeps_the_last_valid_copy(pool: PgPool) {
        let calls = AtomicUsize::new(0);
        let ok = |_etag: Option<String>| async {
            calls.fetch_add(1, SeqCst);
            tokio::time::sleep(Duration::from_millis(50)).await;
            Ok(Some((parse(&fixture()).unwrap(), Some("\"v1\"".into()))))
        };
        // The second visit starts while the first one is still fetching.
        let started = tokio::sync::Notify::new();
        let slow = |_etag: Option<String>| async {
            calls.fetch_add(1, SeqCst);
            started.notify_one();
            tokio::time::sleep(Duration::from_secs(1)).await;
            Ok(Some((parse(&fixture()).unwrap(), Some("\"v1\"".into()))))
        };
        let (a, b) = tokio::join!(load(&pool, false, slow), async {
            started.notified().await;
            load(&pool, false, ok).await
        });
        assert_eq!(a.unwrap().generation, 1);
        assert_eq!(b.unwrap().catalog.plugins[0].package, "demo");
        load(&pool, false, ok).await.unwrap();
        load(&pool, true, ok).await.unwrap();
        assert_eq!(calls.load(SeqCst), 1);

        let age = |seconds: i64| {
            sqlx::query("UPDATE curated_plugin_cache SET retry_at=NULL,validated_at=now()-$1::bigint*interval '1 second'")
                .bind(seconds)
                .execute(&pool)
        };
        // Unchanged content keeps the generation that open pages refer to.
        age(FRESH).await.unwrap();
        let same = load(&pool, false, |etag| async move {
            assert_eq!(etag.as_deref(), Some("\"v1\""));
            Ok(None)
        })
        .await
        .unwrap();
        assert_eq!((same.generation, same.age_seconds), (1, 0));
        age(FRESH).await.unwrap();
        assert_eq!(load(&pool, false, ok).await.unwrap().generation, 1);

        age(FRESH).await.unwrap();
        let stale = load(&pool, true, |_| async { bail!(Backoff(120)) })
            .await
            .unwrap();
        assert!(
            stale
                .retry_seconds
                .is_some_and(|s| (100..=120).contains(&s))
        );
        assert_eq!(stale.catalog.plugins.len(), 1);
        // Neither a visit nor Refresh sends another request during the delay.
        load(&pool, true, |_| async { panic!("backing off") })
            .await
            .unwrap();
        assert!(select(&pool, "demo", 1).await.unwrap().is_some());
        assert!(select(&pool, "demo", 2).await.unwrap().is_none());
        assert!(select(&pool, "other", 1).await.unwrap().is_none());

        age(MAX_AGE).await.unwrap();
        assert!(
            load(&pool, false, |_| async { bail!("offline") })
                .await
                .is_err()
        );
        assert!(select(&pool, "demo", 1).await.is_err());
        age(FRESH).await.unwrap();
        let mut changed = fixture();
        changed["plugins"][0]["tested"]["tag"] = json!("v1.3.0");
        let next = load(&pool, false, |_| async {
            Ok(Some((parse(&changed).unwrap(), None)))
        })
        .await
        .unwrap();
        assert_eq!(next.generation, 2);
    }
}
