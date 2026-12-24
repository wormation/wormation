//! Public pages are shared locally. Every actual search, including a worker
//! connection test, must first acquire a deployment-wide reservation.
use super::{API, Search, client, limited, parse_search_bounded, search_results, terms};
use anyhow::{Result, bail};
use reqwest::{
    Client, Url,
    header::{HeaderMap, HeaderValue},
};
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::watch;
use wormation_db::{
    PgPool, Uuid,
    marketplace::github::{self, Feedback, Quota},
};

static EVENTS: LazyLock<prometheus::IntCounterVec> = LazyLock::new(|| {
    prometheus::register_int_counter_vec!(
        "wormation_github_search_total",
        "Marketplace repository search events",
        &["mode", "event"]
    )
    .unwrap()
});
fn count(auth: bool, event: &str) {
    EVENTS
        .with_label_values(&[if auth { "authenticated" } else { "anonymous" }, event])
        .inc();
}

#[derive(Clone, Copy, Debug)]
pub struct Limit {
    pub seconds: u32,
    pub quota: Option<Quota>,
}
impl std::fmt::Display for Limit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "GitHub rate limit. Retry in {} seconds", self.seconds)
    }
}
impl std::error::Error for Limit {}

type Outcome = Result<Search, Option<Limit>>;
struct Entry {
    fetched: Instant,
    accessed: Instant,
    page: Search,
}
#[derive(Default)]
struct Cache {
    pages: HashMap<String, Entry>,
    pending: HashMap<String, watch::Receiver<Option<Outcome>>>,
}
static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Default::default);

struct Flight<'a> {
    cache: &'a Mutex<Cache>,
    key: String,
    tx: watch::Sender<Option<Outcome>>,
}
impl Drop for Flight<'_> {
    fn drop(&mut self) {
        self.cache.lock().unwrap().pending.remove(&self.key);
    }
}
impl Cache {
    fn complete(&mut self, key: &str, result: Outcome, now: Instant) -> Outcome {
        self.pages
            .retain(|_, entry| now.duration_since(entry.fetched).as_secs() < 3600);
        match result {
            Ok(page) => {
                if self.pages.len() >= 128
                    && !self.pages.contains_key(key)
                    && let Some(old) = self
                        .pages
                        .iter()
                        .min_by_key(|(_, e)| e.accessed)
                        .map(|(k, _)| k.clone())
                {
                    self.pages.remove(&old);
                }
                let mut cached = page.clone();
                cached.quota = None;
                self.pages.insert(
                    key.into(),
                    Entry {
                        fetched: now,
                        accessed: now,
                        page: cached,
                    },
                );
                Ok(page)
            }
            Err(Some(limit)) if self.pages.contains_key(key) => {
                let entry = self.pages.get_mut(key).unwrap();
                entry.accessed = now;
                let mut page = entry.page.clone();
                page.stale_age_seconds = Some(now.duration_since(entry.fetched).as_secs() as u32);
                page.retry_seconds = Some(limit.seconds);
                page.quota = limit.quota;
                count(false, "stale");
                Ok(page)
            }
            err => err,
        }
    }
}

async fn cached(
    cache: &Mutex<Cache>,
    key: String,
    fetch: impl Future<Output = Result<Search>>,
) -> Outcome {
    let flight = {
        let mut c = cache.lock().unwrap();
        if let Some(entry) = c.pages.get_mut(&key)
            && entry.fetched.elapsed().as_secs() < 600
        {
            entry.accessed = Instant::now();
            count(false, "hit");
            return Ok(entry.page.clone());
        }
        if let Some(rx) = c.pending.get(&key) {
            count(false, "coalesced");
            Err(rx.clone())
        } else {
            if c.pending.len() >= 128 {
                return Err(None);
            }
            let (tx, rx) = watch::channel(None);
            c.pending.insert(key.clone(), rx);
            Ok(Flight { cache, key, tx })
        }
    };
    match flight {
        Err(mut rx) => {
            let value = rx.wait_for(Option::is_some).await.map_err(|_| None)?;
            value.clone().unwrap()
        }
        Ok(guard) => {
            let outcome = match tokio::time::timeout(Duration::from_secs(55), fetch).await {
                Ok(Ok(page)) => Ok(page),
                Ok(Err(err)) => Err(err.downcast_ref::<Limit>().copied()),
                Err(_) => Err(None),
            };
            let result = cache
                .lock()
                .unwrap()
                .complete(&guard.key, outcome, Instant::now());
            guard.tx.send_replace(Some(result.clone()));
            result
        }
    }
}

pub async fn search(pool: &PgPool, query: &str, page: u32) -> Result<Search> {
    let terms = terms(query, page)?;
    cached(
        &CACHE,
        format!("{page}:{terms}"),
        github_search(pool, &terms, page, None, false),
    )
    .await
    .map_err(|limit| match limit {
        Some(l) => l.into(),
        None => anyhow::anyhow!("Search unavailable"),
    })
}

type Auth<'a> = Option<(Uuid, Uuid, &'a HeaderValue)>;
pub(super) async fn github_search(
    pool: &PgPool,
    terms: &str,
    page: u32,
    auth: Auth<'_>,
    allow_private: bool,
) -> Result<Search> {
    let url = search_url(API, terms, page, allow_private)?;
    send(pool, None, url, page, auth, allow_private, SEARCH_PAGE).await
}
const SEARCH_PAGE: (usize, u32) = (20, 49);
const BROWSE_PAGE: (usize, u32) = (100, 9);
pub(super) async fn github_browse(
    pool: &PgPool,
    page: u32,
    auth: Auth<'_>,
    allow_private: bool,
) -> Result<Search> {
    anyhow::ensure!(
        page < 10 && super::public_enabled(),
        "Invalid browse page or discovery disabled"
    );
    let url = browse_url(API, page, allow_private)?;
    send(pool, None, url, page, auth, allow_private, BROWSE_PAGE).await
}
fn search_url(api: &str, terms: &str, page: u32, allow_private: bool) -> Result<Url> {
    let visibility = if allow_private { "" } else { "is:public+" };
    Ok(Url::parse(&format!(
        "{api}/search/repositories?q=topic:wormation-plugin+{visibility}archived:false+fork:false+{terms}&per_page=20&page={}",
        page + 1
    ))?)
}
fn browse_url(api: &str, page: u32, allow_private: bool) -> Result<Url> {
    let visibility = if allow_private { "" } else { "is:public+" };
    Ok(Url::parse(&format!(
        "{api}/search/repositories?q=topic:wormation-plugin+{visibility}archived:false+fork:false&sort=stars&order=desc&per_page=100&page={}",
        page + 1
    ))?)
}
fn feedback(status: u16, h: &HeaderMap, secondary: bool) -> Feedback {
    let value = |k: &str| h.get(k)?.to_str().ok();
    let quota = Quota {
        limit: value("x-ratelimit-limit").and_then(|s| s.parse().ok()),
        remaining: value("x-ratelimit-remaining").and_then(|s| s.parse().ok()),
        reset_epoch: value("x-ratelimit-reset")
            .and_then(|s| s.parse().ok())
            .filter(|s| *s > 0),
    };
    let throttled = status == 429
        || status == 403
            && (quota.remaining == Some(0) || h.contains_key("retry-after") || secondary);
    Feedback {
        quota,
        throttled,
        retry_after: value("retry-after").and_then(|s| s.parse().ok()),
        success: (200..300).contains(&status) || matches!(status, 302 | 304),
    }
}
async fn send(
    pool: &PgPool,
    http: Option<&Client>,
    url: Url,
    page: u32,
    auth: Auth<'_>,
    allow_private: bool,
    (size, max_page): (usize, u32),
) -> Result<Search> {
    let scope = auth.map(|(tenant, id, _)| (tenant, id));
    let ticket = github::reserve(pool, scope).await?.map_err(|seconds| {
        count(auth.is_some(), "refused");
        Limit {
            seconds,
            quota: None,
        }
    })?;
    let http = match http {
        Some(mock) => mock.clone(),
        None => client(&url, false).await?,
    };
    let mut request = http
        .get(url)
        .header("Accept", "application/vnd.github+json");
    if let Some((_, _, header)) = auth {
        request = request.header("Authorization", header.clone());
    }
    count(auth.is_some(), "attempt");
    let (response, quota) = send_reserved(pool, request, scope, ticket, false).await?;
    let more = response
        .headers()
        .get("link")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|s| s.contains("rel=\"next\""));
    let mut budget = super::BUDGET;
    let bytes = limited(response, 8 * 1024 * 1024, &mut budget).await?;
    let body: serde_json::Value = serde_json::from_slice(&bytes)?;
    let mut result = if size == 20 && max_page == 49 {
        search_results(&body, more, page, allow_private)?
    } else {
        parse_search_bounded(&body, more, page, allow_private, size, max_page)?
    };
    result.quota = quota;
    Ok(result)
}

pub(super) async fn send_reserved(
    pool: &PgPool,
    request: reqwest::RequestBuilder,
    scope: github::Scope,
    ticket: github::Ticket,
    core: bool,
) -> Result<(reqwest::Response, Option<Quota>)> {
    let mut response = request.send().await?;
    let status = response.status().as_u16();
    let mut secondary = false;
    if matches!(status, 403 | 429) {
        let mut bytes = Vec::new();
        while let Ok(Some(chunk)) = response.chunk().await {
            if bytes.len() + chunk.len() > 16384 {
                break;
            }
            bytes.extend_from_slice(&chunk);
        }
        secondary = serde_json::from_slice::<serde_json::Value>(&bytes)
            .ok()
            .is_some_and(|v| {
                v["message"]
                    .as_str()
                    .is_some_and(|s| s.to_ascii_lowercase().contains("secondary rate limit"))
            });
    }
    let f = feedback(status, response.headers(), secondary);
    let q = f.quota;
    let quota =
        (q.limit.is_some() || q.remaining.is_some() || q.reset_epoch.is_some()).then_some(q);
    let throttled = f.throttled;
    let seconds = if core {
        github::observe_core(pool, scope, ticket, f).await?
    } else {
        github::observe(pool, scope, ticket, f).await?
    };
    if throttled {
        if secondary {
            github::pause_other(pool, scope, core, seconds).await?;
        }
        if !core {
            count(scope.is_some(), "throttled");
        }
        return Err(Limit { seconds, quota }.into());
    }
    if status == 401 {
        bail!("forge auth")
    }
    if status == 403 {
        bail!("forge permission")
    }
    Ok((response, quota))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::SeqCst},
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use wormation_db::DEFAULT_TENANT_ID;

    #[test]
    fn browse_uses_fixed_topic_pages() {
        let public = browse_url(API, 0, false).unwrap();
        assert!(public.as_str().contains(
            "/search/repositories?q=topic:wormation-plugin+is:public+archived:false+fork:false&sort=stars&order=desc&per_page=100&page=1"
        ));
        let private = browse_url(API, 9, true).unwrap();
        assert!(private.as_str().contains(
            "/search/repositories?q=topic:wormation-plugin+archived:false+fork:false&sort=stars&order=desc&per_page=100&page=10"
        ));
        assert!(!private.as_str().contains("is:public"));
    }

    #[test]
    fn error_evidence() {
        let mut h = HeaderMap::new();
        assert!(!feedback(403, &h, false).throttled);
        assert!(feedback(403, &h, true).throttled);
        assert!(feedback(429, &h, false).throttled);
        h.insert("retry-after", "invalid".parse().unwrap());
        h.insert("x-ratelimit-reset", "missing".parse().unwrap());
        assert!(feedback(403, &h, false).throttled);
        assert!(!feedback(401, &h, true).throttled);
        assert_eq!(feedback(429, &h, false).retry_after, None);
        assert_eq!(feedback(429, &h, false).quota.reset_epoch, None);
    }

    #[test]
    fn eviction_and_stale_cutoff() {
        let mut c = Cache::default();
        let start = Instant::now();
        for i in 0..129 {
            c.complete(
                &i.to_string(),
                Ok(Search::default()),
                start + Duration::from_secs(i),
            )
            .unwrap();
        }
        assert_eq!(c.pages.len(), 128);
        assert!(!c.pages.contains_key("0"));
        let limit = Err(Some(Limit {
            seconds: 5,
            quota: None,
        }));
        assert!(
            c.complete("1", Err(None), start + Duration::from_secs(700))
                .is_err()
        );
        assert_eq!(
            c.complete("1", limit.clone(), start + Duration::from_secs(3600))
                .unwrap()
                .stale_age_seconds,
            Some(3599)
        );
        assert!(
            c.complete("1", limit, start + Duration::from_secs(3601))
                .is_err()
        );
    }
    #[tokio::test]
    async fn cancellation_releases_waiters() {
        let cache = Mutex::new(Cache::default());
        let mut leader = Box::pin(cached(&cache, "key".into(), std::future::pending()));
        let mut waiter = Box::pin(cached(&cache, "key".into(), std::future::pending()));
        tokio::select! {biased; _=&mut leader=>panic!(), _=&mut waiter=>panic!(), _=std::future::ready(())=>{} }
        drop(leader);
        assert!(waiter.await.is_err());
        assert!(cache.lock().unwrap().pending.is_empty());
    }

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn github_search_replicas(pool: PgPool) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let mock = tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut bytes = [0; 4096];
                let n = socket.read(&mut bytes).await.unwrap();
                let request = String::from_utf8_lossy(&bytes[..n]);
                let auth = request.contains("authorization: Bearer fixture");
                let public = request.contains("is:public");
                assert!(auth || public);
                if request.contains("+bound&") {
                    assert!(auth && public);
                }
                counter.fetch_add(1, SeqCst);
                if let Some((_, status, headers)) = [
                    ("+revoked&", "401 Unauthorized", ""),
                    ("+denied&", "403 Forbidden", ""),
                    ("+secondary&", "403 Forbidden", "Retry-After: 70\r\n"),
                    (
                        "+throttle&",
                        "429 Too Many Requests",
                        "Retry-After: invalid\r\n",
                    ),
                    ("+last&", "200 OK", "X-RateLimit-Remaining: 0\r\n"),
                ]
                .into_iter()
                .find(|(term, _, _)| request.contains(term))
                {
                    let body = r#"{"items":[]}"#;
                    let reply = format!(
                        "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    socket.write_all(reply.as_bytes()).await.unwrap();
                    continue;
                }
                let body = r#"{"incomplete_results":true,"items":[{"id":1,"full_name":"a/b","topics":["wormation-plugin"],"archived":false,"fork":false,"private":false,"visibility":"public"},{"id":2,"full_name":"a/c","topics":["wormation-plugin"],"archived":false,"fork":false,"private":true,"visibility":"private"},{"id":3,"full_name":"a/d","topics":["wormation-plugin"],"archived":false,"fork":false,"private":false}]}"#;
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\nLink: <next>; rel=\"next\"\r\nX-RateLimit-Limit: 30\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(reply.as_bytes()).await.unwrap();
            }
        });
        let http = Client::builder().no_proxy().build().unwrap();
        let cache = Arc::new(Mutex::new(Cache::default()));
        let mut set = tokio::task::JoinSet::new();
        for _ in 0..20 {
            let (http, pool, cache) = (http.clone(), pool.clone(), cache.clone());
            let url = search_url(&base, "same+query", 0, false).unwrap();
            set.spawn(async move {
                cached(
                    &cache,
                    terms("same query", 0).unwrap(),
                    send(&pool, Some(&http), url, 0, None, false, SEARCH_PAGE),
                )
                .await
                .unwrap()
            });
        }
        while let Some(page) = set.join_next().await {
            let page = page.unwrap();
            assert!(page.more && page.partial);
            assert_eq!(page.repos.len(), 1);
        }
        assert_eq!(calls.load(SeqCst), 1);
        let warm = cached(&cache, terms(" same   query ", 0).unwrap(), async {
            panic!("warm miss")
        })
        .await
        .unwrap();
        assert!(warm.quota.is_none());
        sqlx::query("UPDATE github_anonymous_budget SET state='{}'")
            .execute(&pool)
            .await
            .unwrap();
        calls.store(0, SeqCst);
        let tenant = DEFAULT_TENANT_ID;
        let actor:Uuid=sqlx::query_scalar("INSERT INTO users(tenant_id,email,password_hash) VALUES($1,'admin@test.invalid','unused') RETURNING id").bind(tenant).fetch_one(&pool).await.unwrap();
        let id:Uuid=sqlx::query_scalar("INSERT INTO credentials (id,tenant_id,name,type,sealed_fields,key_id,public_meta) VALUES(gen_random_uuid(),$1,'GitHub','githubApi','{}','test','{\"baseUrl\":\"https://api.github.com\"}') RETURNING id").bind(tenant).fetch_one(&pool).await.unwrap();
        let other: Uuid = sqlx::query_scalar(
            "INSERT INTO tenants(slug,name) VALUES ('other','Other') RETURNING id",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(github::binding(&pool, other).await.unwrap(), (None, 0));
        assert_eq!(
            github::bind(&pool, other, actor, Some(id), 0)
                .await
                .unwrap(),
            None
        );
        for capacity in [10, 30] {
            if capacity == 30 {
                assert_eq!(
                    github::bind(&pool, tenant, actor, Some(id), 0)
                        .await
                        .unwrap(),
                    Some(1)
                );
                assert_eq!(
                    github::bind(&pool, tenant, actor, None, 0).await.unwrap(),
                    None
                );
                assert!(matches!(
                    wormation_db::credentials::delete(
                        &pool,
                        wormation_credentials::Address {
                            tenant,
                            credential: id
                        },
                        true
                    )
                    .await
                    .unwrap(),
                    wormation_db::credentials::Delete::Referenced
                ));
            }
            let mut workers = tokio::task::JoinSet::new();
            for worker in 0..2 {
                let (pool, http, base) = (pool.clone(), http.clone(), base.clone());
                workers.spawn(async move {
                    let header = HeaderValue::from_static("Bearer fixture");
                    let auth = (capacity == 30).then_some((tenant, id, &header));
                    for i in (worker..capacity).step_by(2) {
                        let private = worker == 1 && auth.is_some();
                        let term = if auth.is_some() && !private {
                            "bound"
                        } else {
                            "test"
                        };
                        let url = search_url(&base, term, i, private).unwrap();
                        let page = send(&pool, Some(&http), url, i, auth, private, SEARCH_PAGE)
                            .await
                            .unwrap();
                        assert_eq!(page.repos.len(), if private { 3 } else { 1 });
                    }
                });
            }
            workers.join_all().await;
            let header = HeaderValue::from_static("Bearer fixture");
            let auth = (capacity == 30).then_some((tenant, id, &header));
            let url = search_url(&base, "extra", 0, false).unwrap();
            assert!(
                send(&pool, Some(&http), url, 0, auth, false, SEARCH_PAGE)
                    .await
                    .unwrap_err()
                    .is::<Limit>()
            );
            assert_eq!(calls.swap(0, SeqCst), capacity as usize);
        }
        let header = HeaderValue::from_static("Bearer fixture");
        let auth = Some((tenant, id, &header));
        let attempt = |term: &str| {
            send(
                &pool,
                Some(&http),
                search_url(&base, term, 0, false).unwrap(),
                0,
                auth,
                false,
                SEARCH_PAGE,
            )
        };
        for (term, delay) in [("secondary", 70), ("throttle", 60), ("last", 60)] {
            sqlx::query(
                "DELETE FROM github_search_budgets WHERE tenant_id=$1 AND credential_id=$2",
            )
            .bind(tenant)
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
            assert_eq!(
                attempt("revoked").await.unwrap_err().to_string(),
                "forge auth"
            );
            assert_eq!(
                attempt("denied").await.unwrap_err().to_string(),
                "forge permission"
            );
            let result = attempt(term).await;
            if term == "last" {
                assert_eq!(result.unwrap().quota.unwrap().remaining, Some(0));
            } else {
                assert_eq!(
                    result.unwrap_err().downcast::<Limit>().unwrap().seconds,
                    delay
                );
            }
            assert!(attempt("blocked").await.unwrap_err().is::<Limit>());
            assert_eq!(calls.swap(0, SeqCst), 3);
        }
        assert_eq!(
            github::bind(&pool, tenant, actor, None, 1).await.unwrap(),
            Some(2)
        );
        assert_eq!(github::binding(&pool, tenant).await.unwrap(), (None, 2));
        mock.abort();
    }
}
