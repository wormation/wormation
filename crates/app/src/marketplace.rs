//! GitHub discovery and immutable release selections. The only
//! process-wide caches contain anonymous public metadata, never tenant data.
use anyhow::{Context, Result, bail, ensure};
use reqwest::{Client, Response, Url};
use semver::Version;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{net::IpAddr, time::Duration};
use wormation_db::{PgPool, marketplace::github};

pub mod browse;
pub mod curated;
pub mod discovery;
pub mod forge;
#[cfg(test)]
mod github_tests;
pub mod installation;
mod versions;

pub const BUNDLE: usize = 33 * 1024 * 1024;
const API: &str = "https://api.github.com";
const TOPIC: &str = "wormation-plugin";
pub const BUDGET: usize = 64 * 1024 * 1024;

pub fn public_enabled() -> bool {
    !matches!(
        std::env::var("WORMATION_PLUGIN_DISCOVERY").as_deref(),
        Ok("false" | "0")
    )
}

pub fn identifier(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

pub fn repo_name(repo: &str) -> bool {
    let Some((owner, name)) = repo.split_once('/') else {
        return false;
    };
    identifier(owner)
        && !name.is_empty()
        && name.len() <= 100
        && !matches!(name, "." | "..")
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Release {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_path: Option<String>,
    pub repository: String,
    pub repository_id: u64,
    pub release_id: u64,
    pub asset_id: u64,
    pub package: String,
    pub tag: String,
    pub commit: String,
    pub size: usize,
    pub digest: Option<String>,
    pub prerelease: bool,
}

#[derive(Serialize, Deserialize)]
pub enum Task {
    PublicGithub {
        query: String,
        page: u32,
        revision: i64,
        #[serde(default)]
        browse: bool,
    },
    TestInstance(wormation_db::marketplace::Instance),
    Search {
        query: String,
        page: u32,
    },
    Browse {
        page: u32,
    },
    Releases {
        repository: String,
        id: u64,
        prerelease: bool,
        page: u32,
    },
    Github {
        repository: String,
        id: u64,
        #[serde(default)]
        allow_cached: bool,
        prerelease: bool,
        page: u32,
    },
    Git {
        prerelease: bool,
        page: u32,
    },
    Test {
        url: String,
        credential: Option<wormation_db::Uuid>,
    },
    Preview(Release),
    /// A release from the curated catalog, pinned to the tested bundle.
    Curated {
        repository: String,
        id: u64,
        package: String,
        tag: String,
        sha256: String,
    },
}

#[derive(Serialize, Deserialize, Default)]
pub struct Listing {
    pub releases: Vec<Release>,
    pub warnings: Vec<String>,
    pub more: bool,
}

pub fn version(tag: &str) -> Option<Version> {
    let text = tag.strip_prefix('v')?;
    let v = Version::parse(text).ok()?;
    (text.len() <= 64 && v.to_string() == text).then_some(v)
}

pub fn page(
    mut releases: Vec<Release>,
    mut warnings: Vec<String>,
    prerelease: bool,
    page: u32,
) -> Listing {
    releases.retain(|r| !r.prerelease || prerelease);
    releases.sort_by_cached_key(|r| std::cmp::Reverse(version(&r.tag)));
    let start = page as usize * 20;
    let more = releases.len() > start + 20;
    warnings.truncate(20);
    Listing {
        releases: releases.into_iter().skip(start).take(20).collect(),
        warnings,
        more,
    }
}

// Pin a vetted address in the TLS client, including for the Git smart HTTP
// transport. Do not let a proxy or second DNS resolution change the peer.
pub async fn client(url: &Url, git: bool) -> Result<Client> {
    ensure!(
        url.scheme() == "https" && url.username().is_empty() && url.password().is_none(),
        "Expected HTTPS without credentials"
    );
    let host = url
        .host_str()
        .context("missing host")?
        .trim_matches(['[', ']']);
    let internal = git
        && std::env::var("WORMATION_PLUGIN_GIT_ORIGINS")
            .unwrap_or_default()
            .split(',')
            .any(|entry| entry.trim() == url.origin().ascii_serialization());
    let address = tokio::net::lookup_host((host, url.port_or_known_default().unwrap_or(443)))
        .await?
        .find(|a| internal || public_address(a.ip()))
        .context("Destination blocked; check plugin Git origins")?;
    let mut builder = Client::builder()
        .user_agent("Wormation-plugin-marketplace")
        .no_proxy()
        .no_gzip()
        .redirect(reqwest::redirect::Policy::none())
        .https_only(true)
        .resolve(host, address)
        .timeout(Duration::from_secs(40));
    if git && let Some(file) = std::env::var_os("WORMATION_GIT_CA_FILE") {
        builder =
            builder.add_root_certificate(reqwest::Certificate::from_pem(&std::fs::read(file)?)?);
    }
    Ok(builder.build()?)
}

fn public_address(ip: IpAddr) -> bool {
    wormation_nodes::is_public(ip)
        && match ip {
            IpAddr::V4(v) => v.octets()[0] < 224 && !v.octets().starts_with(&[192, 0, 0]),
            IpAddr::V6(v) => {
                v.segments()[0] & 0xe000 == 0x2000
                    && v.segments()[0] != 0x2002
                    && !(v.segments()[0] == 0x2001
                        && (v.segments()[1] < 0x200 || v.segments()[1] == 0xdb8))
            }
        }
}

pub async fn limited(mut response: Response, limit: usize, budget: &mut usize) -> Result<Vec<u8>> {
    ensure!(response.status().is_success(), "Source request failed");
    let max = limit.min(*budget);
    ensure!(
        response.content_length().is_none_or(|n| n <= max as u64),
        "Transfer exceeds allowed size"
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            bytes.len() + chunk.len() <= max,
            "Transfer exceeds allowed size"
        );
        *budget -= chunk.len();
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Search {
    #[serde(default)]
    pub quota: Option<wormation_db::marketplace::github::Quota>,
    #[serde(default)]
    pub stale_age_seconds: Option<u32>,
    #[serde(default)]
    pub retry_seconds: Option<u32>,
    pub repos: Vec<(u64, String, String)>,
    pub partial: bool,
    pub more: bool,
    #[serde(default)]
    pub truncated: bool,
}

/// One worker operation. A credential increases quota; only named instances
/// can opt into private repository visibility.
pub struct Github<'a> {
    pool: &'a PgPool,
    auth: Option<(
        wormation_db::Uuid,
        wormation_db::Uuid,
        &'a reqwest::header::HeaderValue,
    )>,
    private: bool,
    preview: bool,
    quota: std::sync::Mutex<Option<github::Quota>>,
    #[cfg(test)]
    mock: Option<String>,
}
type GithubAuth<'a> = &'a Github<'a>;
impl<'a> Github<'a> {
    pub fn new(pool: &'a PgPool, preview: bool) -> Self {
        Self {
            pool,
            auth: None,
            private: false,
            preview,
            quota: Default::default(),
            #[cfg(test)]
            mock: None,
        }
    }
    pub fn quota(&self) -> Option<github::Quota> {
        *self.quota.lock().unwrap()
    }
    async fn get(&self, url: Url) -> Result<reqwest::RequestBuilder> {
        #[cfg(test)]
        if let Some(mock) = &self.mock {
            let http = Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()?;
            return Ok(http.get(url.as_str().replacen(
                &url.origin().ascii_serialization(),
                mock,
                1,
            )));
        }
        Ok(client(&url, false).await?.get(url))
    }
}
#[derive(Debug)]
pub struct PreviewReserve {
    pub seconds: u32,
    pub quota: Option<github::Quota>,
}
impl std::fmt::Display for PreviewReserve {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Remaining GitHub requests reserved for Preview")
    }
}
impl std::error::Error for PreviewReserve {}

async fn request(url: Url, asset: bool, auth: GithubAuth<'_>) -> Result<Response> {
    ensure!(public_enabled(), "Public plugin discovery is disabled");
    ensure!(
        url.origin().ascii_serialization() == API,
        "invalid GitHub origin"
    );
    // A known limit must be reportable even when GitHub DNS is unavailable.
    let scope = auth.auth.map(|(tenant, id, _)| (tenant, id));
    let ticket = match github::reserve_core(auth.pool, scope, auth.preview).await? {
        Ok(ticket) => ticket,
        Err(e) if e.preview_reserve => {
            return Err(PreviewReserve {
                seconds: e.seconds,
                quota: auth.quota(),
            }
            .into());
        }
        Err(e) => {
            return Err(discovery::Limit {
                seconds: e.seconds,
                quota: auth.quota(),
            }
            .into());
        }
    };
    let mut request = auth.get(url).await?.header(
        "Accept",
        if asset {
            "application/octet-stream"
        } else {
            "application/vnd.github+json"
        },
    );
    if let Some((_, _, header)) = auth.auth {
        request = request.header(reqwest::header::AUTHORIZATION, header.clone());
    }
    let (response, quota) =
        discovery::send_reserved(auth.pool, request, scope, ticket, true).await?;
    if quota.is_some() {
        *auth.quota.lock().unwrap() = quota;
    }
    Ok(response)
}

async fn metadata(path: &str, budget: &mut usize, auth: GithubAuth<'_>) -> Result<(Value, bool)> {
    let response = request(Url::parse(&format!("{API}/{path}"))?, false, auth).await?;
    let more = response
        .headers()
        .get("link")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|s| s.contains("rel=\"next\""));
    let bytes = limited(response, 8 * 1024 * 1024, budget).await?;
    Ok((serde_json::from_slice(&bytes)?, more))
}

fn eligible(repo: &Value, allow_private: bool) -> bool {
    (allow_private || (repo["private"] == false && repo["visibility"] == "public"))
        && repo["archived"] == false
        && repo["fork"] == false
        && repo["topics"]
            .as_array()
            .is_some_and(|topics| topics.iter().any(|v| v == TOPIC))
        && repo["full_name"].as_str().is_some_and(repo_name)
}

pub fn terms(query: &str, page: u32) -> Result<String> {
    ensure!(public_enabled(), "Public plugin discovery is disabled");
    ensure!(
        page < 50
            && query.len() <= 100
            && query
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b" ._-".contains(&c))
            && query
                .split_whitespace()
                .all(|t| !t.starts_with('-') && !matches!(t, "AND" | "OR" | "NOT")),
        "Use literal search terms and pages 1–50"
    );
    Ok(query.split_whitespace().collect::<Vec<_>>().join("+"))
}

fn search_results(body: &Value, more: bool, page: u32, allow_private: bool) -> Result<Search> {
    parse_search(body, more, page, allow_private, 20)
}
fn parse_search(
    body: &Value,
    more: bool,
    page: u32,
    allow_private: bool,
    size: usize,
) -> Result<Search> {
    parse_search_bounded(body, more, page, allow_private, size, 49)
}
fn parse_search_bounded(
    body: &Value,
    more: bool,
    page: u32,
    allow_private: bool,
    size: usize,
    max_page: u32,
) -> Result<Search> {
    let repos = body["items"]
        .as_array()
        .context("Unavailable search results")?
        .iter()
        .filter(|v| eligible(v, allow_private))
        .take(size)
        .filter_map(|v| {
            Some((
                v["id"].as_u64()?,
                v["full_name"].as_str()?.into(),
                v["description"]
                    .as_str()
                    .unwrap_or_default()
                    .chars()
                    .take(500)
                    .collect(),
            ))
        })
        .collect();
    let capped = body["total_count"].as_u64().is_some_and(|n| n > 1000);
    let truncated = more && page >= max_page;
    let result = Search {
        repos,
        partial: body["incomplete_results"] == true || capped || truncated,
        more: more && page < max_page,
        truncated,
        ..Default::default()
    };
    Ok(result)
}

fn release(repo: &str, id: u64, data: &Value) -> Option<Release> {
    if data["draft"] != false || data["published_at"].as_str()?.is_empty() {
        return None;
    }
    let tag = data["tag_name"].as_str()?;
    let v = version(tag)?;
    if !v.build.is_empty() {
        return None;
    }
    let mut assets = data["assets"].as_array()?.iter().filter(|a| {
        a["name"]
            .as_str()
            .is_some_and(|s| s.ends_with(".wormation-plugin"))
    });
    let asset = assets.next()?;
    let package = asset["name"]
        .as_str()?
        .strip_suffix(&format!("-{v}.wormation-plugin"))?;
    let size = usize::try_from(asset["size"].as_u64()?).ok()?;
    if assets.next().is_some()
        || asset["state"] != "uploaded"
        || !identifier(package)
        || !(1..=BUNDLE).contains(&size)
    {
        return None;
    }
    let digest = asset["digest"].as_str().map(String::from);
    if digest.as_ref().is_some_and(|d| {
        d.strip_prefix("sha256:")
            .is_none_or(|h| h.len() != 64 || !h.bytes().all(|b| b.is_ascii_hexdigit()))
    }) {
        return None;
    }
    Some(Release {
        asset_path: None,
        repository: repo.into(),
        repository_id: id,
        release_id: data["id"].as_u64()?,
        asset_id: asset["id"].as_u64()?,
        package: package.into(),
        tag: tag.into(),
        size,
        digest,
        prerelease: data["prerelease"].as_bool()? || !v.pre.is_empty(),
        commit: String::new(),
    })
}

async fn verify_repo(repo: &str, id: u64, budget: &mut usize, auth: GithubAuth<'_>) -> Result<u64> {
    ensure!(repo_name(repo), "Invalid repository");
    let (data, _) = metadata(&format!("repos/{repo}"), budget, auth).await?;
    ensure!(
        eligible(&data, auth.private) && (id == 0 || data["id"] == id) && data["full_name"] == repo,
        "Repository changed or is no longer eligible"
    );
    data["id"]
        .as_u64()
        .filter(|id| *id > 0 && *id <= i64::MAX as u64)
        .context("Invalid repository identity")
}

async fn resolve(
    repo: &str,
    tag: &str,
    budget: &mut usize,
    auth: GithubAuth<'_>,
) -> Result<String> {
    ensure!(version(tag).is_some(), "Invalid tag");
    let mut path = format!("repos/{repo}/git/ref/tags/{tag}");
    for _ in 0..6 {
        let (data, _) = metadata(&path, budget, auth).await?;
        let obj = &data["object"];
        let sha = obj["sha"].as_str().context("Tag missing")?;
        ensure!(
            sha.len() == 40 && sha.bytes().all(|c| c.is_ascii_hexdigit()),
            "Invalid commit"
        );
        if obj["type"] == "commit" {
            return Ok(sha.into());
        }
        ensure!(obj["type"] == "tag", "Tag does not reference a commit");
        path = format!("repos/{repo}/git/tags/{sha}");
    }
    bail!("Too many nested tags")
}

pub use versions::releases;

async fn catalog(
    repo: &str,
    id: u64,
    budget: &mut usize,
    auth: GithubAuth<'_>,
) -> Result<versions::Catalog> {
    let id = verify_repo(repo, id, budget, auth).await?;
    let mut items = Vec::new();
    let mut warnings = Vec::new();
    for n in 1..=10 {
        let (data, more) = metadata(
            &format!("repos/{repo}/releases?per_page=100&page={n}"),
            budget,
            auth,
        )
        .await?;
        for row in data
            .as_array()
            .context("Release listing unavailable")?
            .iter()
            .take(100)
        {
            if row["draft"] == true || row["published_at"].is_null() {
                continue;
            }
            if let Some(candidate) = release(repo, id, row) {
                items.push(candidate);
            } else {
                warnings.push(format!("{}: publish one uploaded <package>-<SemVer>.wormation-plugin asset (≤33 MiB) at a canonical v<SemVer> tag.",row["tag_name"].as_str().unwrap_or("?").chars().take(70).collect::<String>()));
            }
        }
        if !more {
            break;
        }
        if n == 10 {
            warnings.insert(0, "Truncated after 1,000 GitHub releases.".into());
        }
    }
    if let Some(first) = items.first()
        && items.iter().any(|r| r.package != first.package)
    {
        warnings.insert(
            0,
            "Conflicting package IDs. Publish one package per repository.".into(),
        );
        items.clear();
    }
    warnings.truncate(20);
    Ok(versions::Catalog {
        items,
        warnings,
        id,
        checked: chrono::Utc::now().timestamp(),
    })
}

fn approved(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(
            url.host_str(),
            Some(
                "release-assets.githubusercontent.com"
                    | "objects.githubusercontent.com"
                    | "github-releases.githubusercontent.com"
            )
        )
}

pub async fn download(selected: &Release, auth: GithubAuth<'_>) -> Result<Vec<u8>> {
    ensure!(
        selected.repository_id > 0 && auth.preview,
        "Invalid preview"
    );
    let mut budget = BUDGET;
    let repo = &selected.repository;
    verify_repo(repo, selected.repository_id, &mut budget, auth).await?;
    let (data, _) = metadata(
        &format!("repos/{repo}/releases/{}", selected.release_id),
        &mut budget,
        auth,
    )
    .await?;
    let mut current =
        release(repo, selected.repository_id, &data).context("Release removed or invalid")?;
    current.commit = resolve(repo, &current.tag, &mut budget, auth).await?;
    ensure!(
        &current == selected,
        "Release or tag changed; refresh versions"
    );
    asset(selected, &mut budget, auth).await
}

/// The published bundle is not the one the Wormation team tested.
#[derive(Debug)]
pub struct Untested;
impl std::fmt::Display for Untested {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("This release no longer matches the tested file. Installation was stopped.")
    }
}
impl std::error::Error for Untested {}

/// Resolve and download exactly the release named by the curated catalog.
pub async fn download_tested(
    repo: &str,
    id: u64,
    package: &str,
    tag: &str,
    sha256: &str,
    auth: GithubAuth<'_>,
) -> Result<(Release, Vec<u8>)> {
    ensure!(
        id > 0 && auth.preview && version(tag).is_some(),
        "Invalid preview"
    );
    let mut budget = BUDGET;
    verify_repo(repo, id, &mut budget, auth).await?;
    let (data, _) = metadata(
        &format!("repos/{repo}/releases/tags/{tag}"),
        &mut budget,
        auth,
    )
    .await?;
    let mut selected = release(repo, id, &data).context("Release removed or invalid")?;
    ensure!(
        selected.package == package && selected.tag == tag,
        "Release removed or invalid"
    );
    if selected
        .digest
        .as_ref()
        .is_some_and(|d| *d != format!("sha256:{sha256}"))
    {
        bail!(Untested);
    }
    selected.commit = resolve(repo, tag, &mut budget, auth).await?;
    let bytes = asset(&selected, &mut budget, auth).await?;
    if hex::encode(Sha256::digest(&bytes)) != sha256 {
        bail!(Untested);
    }
    Ok((selected, bytes))
}

async fn asset(selected: &Release, budget: &mut usize, auth: GithubAuth<'_>) -> Result<Vec<u8>> {
    let repo = &selected.repository;
    let mut response = request(
        Url::parse(&format!(
            "{API}/repos/{repo}/releases/assets/{}",
            selected.asset_id
        ))?,
        true,
        auth,
    )
    .await?;
    for _ in 0..3 {
        if !response.status().is_redirection() {
            break;
        }
        let url = Url::parse(
            response
                .headers()
                .get("location")
                .context("Missing redirect")?
                .to_str()?,
        )?;
        ensure!(approved(&url), "Unapproved asset redirect");
        // A new request intentionally has no API headers or Core reservation.
        response = auth.get(url).await?.send().await?;
    }
    let bytes = limited(response, selected.size, budget).await?;
    verify_asset(selected, &bytes)?;
    Ok(bytes)
}

fn verify_asset(selected: &Release, bytes: &[u8]) -> Result<()> {
    ensure!(
        bytes.len() == selected.size
            && selected
                .digest
                .as_ref()
                .is_none_or(|d| d == &format!("sha256:{}", hex::encode(Sha256::digest(bytes)))),
        "Release size or checksum changed"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn search_filters_and_bounds_pages() {
        let valid = json!({"full_name":"a/b","topics":[TOPIC],"private":false,"visibility":"public","fork":false,"archived":false,"id":2});
        let mut items = vec![];
        for field in ["topics", "private", "visibility", "fork", "archived"] {
            let mut item = valid.clone();
            item[field] = Value::Null;
            items.push(item);
        }
        items.push(valid);
        let data = json!({"items":items,"incomplete_results":true});
        let response = search_results(&data, true, 0, false).unwrap();
        let private = json!({"items":[{"id":42,"private":true,"visibility":"private","topics":[TOPIC],"archived":false,"fork":false,"full_name":"a/internal"}]});
        assert!(
            search_results(&private, false, 0, false)
                .unwrap()
                .repos
                .is_empty()
        );
        assert_eq!(
            search_results(&private, false, 0, true)
                .unwrap()
                .repos
                .len(),
            1
        );
        assert_eq!(response.repos.len(), 1);
        assert!(response.partial && response.more);
        assert!(!search_results(&data, true, 49, false).unwrap().more);
        let browse = json!({"items":items,"total_count":1500,"incomplete_results":false});
        let first = parse_search_bounded(&browse, true, 0, false, 100, 9).unwrap();
        assert!(first.partial && !first.truncated && first.more);
        let last = parse_search_bounded(&browse, true, 9, false, 100, 9).unwrap();
        assert!(last.partial && last.truncated && !last.more);
    }

    fn fixture(v: &str) -> Value {
        json!({"tag_name":format!("v{v}"),"id":1,"draft":false,"prerelease":false,"published_at":"today",
            "assets":[{"name":format!("my-format-{v}.wormation-plugin"),"id":9,"state":"uploaded","size":3},{"name":"SHA256SUMS"}]})
    }

    #[test]
    fn exact_release_selection() {
        let parse = |data: &Value| release("a/b", 2, data);
        let mut row = fixture("1.10.0");
        let mut selected = parse(&row).unwrap();
        assert_eq!(selected.package, "my-format");
        let candidates = vec![
            parse(&fixture("1.9.0")).unwrap(),
            parse(&fixture("2.0.0-rc.1")).unwrap(),
            selected.clone(),
        ];
        assert_eq!(
            page(candidates.clone(), vec![], false, 0).releases[0],
            selected
        );
        assert_eq!(
            page(candidates, vec![], true, 0).releases[0].tag,
            "v2.0.0-rc.1"
        );
        assert!(parse(&fixture("1.2.3+build")).is_none());
        assert!(parse(&Value::Null).is_none());
        row["draft"] = json!(true);
        assert!(parse(&row).is_none());
        row["draft"] = json!(false);
        row["assets"][1] = row["assets"][0].clone();
        assert!(parse(&row).is_none());
        selected.digest = Some(format!("sha256:{}", hex::encode(Sha256::digest(b"abc"))));
        assert!(verify_asset(&selected, b"abc").is_ok());
        assert!(verify_asset(&selected, b"abd").is_err());
        assert!(verify_asset(&selected, b"ab").is_err());
    }

    #[test]
    fn only_public_https_asset_hosts() {
        for raw in [
            "127.0.0.1",
            "::1",
            "::ffff:10.1.1.1",
            "169.254.169.254",
            "fc00::1",
            "192.168.0.9",
        ] {
            assert!(!public_address(raw.parse().unwrap()));
        }
        assert!(approved(
            &Url::parse("https://release-assets.githubusercontent.com/file").unwrap()
        ));
        for raw in [
            "http://objects.githubusercontent.com",
            "https://objects.githubusercontent.com.invalid",
            "https://user@objects.githubusercontent.com",
            "https://localhost",
        ] {
            assert!(!approved(&Url::parse(raw).unwrap()));
        }
    }
}
