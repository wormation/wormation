//! Public topic discovery. User filters never enter a shared cache key or URL.
use super::{
    API, BUDGET, Search, Task, client, discovery, limited, parse_search, public_enabled, terms,
};
use anyhow::{Context, Result, bail, ensure};
use reqwest::{Client, Url};
use serde::Serialize;
use std::{collections::HashSet, time::Duration};
use wormation_db::{
    PgPool, Uuid,
    marketplace::{
        github,
        topics::{self, Page, Snapshot},
    },
};

const FRESH: i64 = 6 * 3600;
const MAX_AGE: i64 = 48 * 3600;

pub fn enabled() -> bool {
    public_enabled()
        && !matches!(
            std::env::var("WORMATION_GITHUB_BROWSE").as_deref(),
            Ok("false" | "0")
        )
}

/// Only this entry point can request identity resolution (id zero).
pub async fn open(
    pool: &PgPool,
    tenant: Uuid,
    actor: Uuid,
    repository: String,
    prerelease: bool,
    expected: Option<i64>,
) -> Result<Uuid> {
    ensure!(
        public_enabled() && super::repo_name(&repository),
        "Invalid repository or discovery disabled"
    );
    let revision = github::releases(pool, tenant).await?.1;
    ensure!(
        expected.is_none_or(|v| v == revision),
        "Release binding changed"
    );
    let task = Task::Github {
        repository,
        id: 0,
        prerelease,
        page: 0,
        allow_cached: false,
    };
    wormation_db::marketplace::enqueue(
        pool,
        tenant,
        actor,
        None,
        None,
        Some(revision),
        serde_json::to_value(task)?,
    )
    .await?
    .context("Release settings changed or queue full")
}

pub async fn current_release(pool: &PgPool, tenant: Uuid, revision: i64) -> Result<bool> {
    Ok(public_enabled() && github::releases(pool, tenant).await?.1 == revision)
}

pub async fn list_instance(
    pool: &PgPool,
    tenant: Uuid,
    actor: Uuid,
    id: Uuid,
    revision: Option<i64>,
    page: u32,
) -> Result<Uuid> {
    ensure!(public_enabled(), "Discovery disabled");
    ensure!(page < 10, "Too many browse pages");
    let revision = match revision {
        Some(revision) => revision,
        None => wormation_db::marketplace::instances(pool, tenant)
            .await?
            .into_iter()
            .find(|item| item.id == id && item.enabled)
            .map(|item| item.revision)
            .context("Instance unavailable, disabled or changed")?,
    };
    let item = wormation_db::marketplace::instance(pool, tenant, id, revision)
        .await?
        .context("Instance unavailable, disabled or changed")?;
    wormation_db::marketplace::enqueue(
        pool,
        tenant,
        actor,
        None,
        Some((id, item.revision)),
        None,
        serde_json::to_value(Task::Browse { page })?,
    )
    .await?
    .context("Fetch queue full or source changed")
}

pub async fn list_public_github(
    pool: &PgPool,
    tenant: Uuid,
    actor: Uuid,
    expected_revision: i64,
    page: u32,
) -> Result<Uuid> {
    ensure!(enabled(), "GitHub browsing disabled");
    ensure!(page < 10, "Too many browse pages");
    let (credential, revision) = github::binding(pool, tenant).await?;
    ensure!(
        credential.is_some() && revision == expected_revision,
        "GitHub search settings changed"
    );
    wormation_db::marketplace::enqueue(
        pool,
        tenant,
        actor,
        None,
        None,
        None,
        serde_json::to_value(Task::PublicGithub {
            query: String::new(),
            page,
            revision,
            browse: true,
        })?,
    )
    .await?
    .context("GitHub settings changed or queue full")
}

#[derive(Serialize, Debug)]
pub struct Browse {
    pub results: Search,
    pub loaded: u32,
    pub age_seconds: u32,
    pub continuation: String,
}

fn continuation(s: &Snapshot) -> String {
    if s.pages.len() < 10 && s.pages.last().is_some_and(|p| p.more) {
        s.generation.to_string()
    } else {
        String::new()
    }
}

fn filter(s: &Snapshot, query: &str, page: u32) -> Result<Browse> {
    let first = s.pages.first().context("Browse unavailable")?;
    let age = (s.now - first.validated).max(0);
    ensure!(age < MAX_AGE, "Browse unavailable");
    let lower = query.to_ascii_lowercase();
    let mut loaded = 0;
    let mut repos = Vec::new();
    let mut partial = false;
    for batch in s.pages.iter() {
        partial |= batch.partial;
        for (id, name, desc) in &batch.repos {
            loaded += 1;
            let text = format!("{name} {desc}").to_ascii_lowercase();
            if lower.split_whitespace().all(|word| text.contains(word)) {
                repos.push((*id, name, desc));
            }
        }
    }
    let start = page as usize * 20;
    let stale = s.retry > 0 || age >= FRESH;
    let truncated = s.pages.len() == 10 && s.pages.last().is_some_and(|p| p.more);
    Ok(Browse {
        loaded,
        age_seconds: age as u32,
        continuation: continuation(s),
        results: Search {
            more: repos.len() > start + 20,
            repos: repos
                .into_iter()
                .skip(start)
                .take(20)
                .map(|(id, name, desc)| (id, name.clone(), desc.clone()))
                .collect(),
            partial: partial || truncated,
            truncated,
            retry_seconds: (s.retry > 0).then_some(s.retry as u32),
            stale_age_seconds: stale.then_some(age as u32),
            quota: None,
        },
    })
}

pub async fn browse(
    pool: &PgPool,
    tenant: Uuid,
    query: &str,
    page: u32,
    refresh: bool,
    next: &str,
) -> Result<Browse> {
    ensure!(enabled(), "Browse disabled");
    terms(query, page)?;
    ensure!(
        !(refresh && !next.is_empty()),
        "Choose refresh or continuation"
    );
    let binding = github::binding(pool, tenant).await?;
    ensure!(binding.0.is_none(), "Use configured GitHub search");
    let result = load(pool, query, page, refresh, next, |index, etag| async move {
        let url = topic_url(API, index)?;
        fetch(pool, None, url, etag).await
    })
    .await?;
    ensure!(
        enabled() && github::binding(pool, tenant).await? == binding,
        "GitHub settings changed"
    );
    Ok(result)
}

type Fetched = (Option<Page>, Option<github::Quota>);

async fn load<F: Future<Output = Result<Fetched>>>(
    pool: &PgPool,
    query: &str,
    page: u32,
    refresh: bool,
    next: &str,
    fetch_page: impl FnOnce(usize, Option<String>) -> F,
) -> Result<Browse> {
    let mut s = topics::read(pool).await?;
    let append = !next.is_empty();
    if append {
        ensure!(next == continuation(&s), "Repository list changed");
    }
    let expired = s.pages.first().is_none_or(|p| s.now - p.validated >= FRESH);
    if s.retry > 0
        && s.pages
            .first()
            .is_none_or(|p| s.now - p.validated >= MAX_AGE)
    {
        return Err(discovery::Limit {
            seconds: s.retry as u32,
            quota: None,
        }
        .into());
    }
    if s.retry > 0 || (!refresh && !append && !expired) {
        return filter(&s, query, page);
    }
    let Some(lease) = topics::claim(pool, s.generation).await? else {
        // Other replicas can serve the old page while its owner refreshes.
        if !refresh
            && !append
            && let Ok(old) = filter(&s, query, page)
        {
            return Ok(old);
        }
        for _ in 0..40 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let current = topics::read(pool).await?;
            if current.generation != s.generation {
                return filter(&current, query, page);
            }
        }
        bail!("Browse refresh pending")
    };
    let index = if append && !expired { s.pages.len() } else { 0 };
    let etag = s.pages.get(index).and_then(|p| p.etag.clone());
    let fetched = fetch_page(index, etag).await.and_then(|(batch, quota)| {
        let mut batch = match batch {
            Some(p) => {
                ensure!(
                    !p.partial || s.pages.get(index).is_none_or(|old| old.partial),
                    "Incomplete refresh"
                );
                p
            }
            None => {
                ensure!(
                    index == 0 && s.pages.first().is_some_and(|p| p.etag.is_some()),
                    "Unexpected 304"
                );
                s.pages.0.remove(0)
            }
        };
        batch.validated = s.now;
        s.pages.0.truncate(index);
        let mut ids: HashSet<_> = s
            .pages
            .iter()
            .flat_map(|p| p.repos.iter().map(|r| r.0))
            .collect();
        batch.repos.retain(|r| ids.insert(r.0));
        s.pages.0.push(batch);
        Ok(quota)
    });
    let (pages, retry, feedback) = match &fetched {
        Ok(quota) => (Some(s.pages.as_slice()), None, *quota),
        Err(e) => {
            let limit = e.downcast_ref::<discovery::Limit>();
            (
                None,
                Some(limit.map_or(60, |l| l.seconds.max(1))),
                limit.and_then(|l| l.quota),
            )
        }
    };
    ensure!(
        topics::finish(pool, lease, pages, retry).await?,
        "Refresh lease expired"
    );
    let current = topics::read(pool).await?;
    if let Err(e) = fetched
        && filter(&current, query, page).is_err()
    {
        return Err(e);
    }
    let mut result = filter(&current, query, page)?;
    result.results.quota = feedback;
    Ok(result)
}

fn topic_url(base: &str, index: usize) -> Result<Url> {
    Ok(Url::parse(&format!(
        "{base}/search/repositories?q=topic:wormation-plugin+is:public+archived:false+fork:false&sort=stars&order=desc&per_page=100&page={}",
        index + 1
    ))?)
}

async fn fetch(
    pool: &PgPool,
    http: Option<Client>,
    url: Url,
    etag: Option<String>,
) -> Result<Fetched> {
    let ticket = github::reserve(pool, None)
        .await?
        .map_err(|seconds| discovery::Limit {
            seconds,
            quota: None,
        })?;
    let http = match http {
        Some(mock) => mock,
        None => client(&url, false).await?,
    };
    let mut request = http
        .get(url)
        .header("Accept", "application/vnd.github+json");
    if let Some(tag) = etag {
        request = request.header("If-None-Match", tag);
    }
    let (response, quota) = discovery::send_reserved(pool, request, None, ticket, false).await?;
    if response.status() == 304 {
        return Ok((None, quota));
    }
    ensure!(response.status() == 200, "Topic search failed");
    let etag = response
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .filter(|s| s.len() <= 512)
        .map(String::from);
    let more = response
        .headers()
        .get("link")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("rel=\"next\""));
    let mut budget = BUDGET;
    let data: serde_json::Value =
        serde_json::from_slice(&limited(response, 8 * 1024 * 1024, &mut budget).await?)?;
    let items = data["items"].as_array().context("Invalid items")?;
    ensure!(
        data["total_count"].is_u64()
            && data["incomplete_results"].is_boolean()
            && items.len() <= 100
            && items.iter().all(|r| r["id"]
                .as_u64()
                .is_some_and(|id| id > 0 && id <= i64::MAX as u64)
                && r["full_name"].as_str().is_some_and(super::repo_name)
                && r["topics"].is_array()
                && r["archived"].is_boolean()
                && r["fork"].is_boolean()
                && r["private"].is_boolean()
                && r["visibility"].is_string()
                && (r["description"].is_null() || r["description"].is_string())),
        "Malformed topic response"
    );
    let result = parse_search(&data, more, 0, false, 100)?;
    Ok((
        Some(Page {
            repos: result.repos,
            validated: 0,
            etag,
            partial: result.partial,
            more,
        }),
        quota,
    ))
}

#[cfg(test)]
mod tests {
    use super::super::github_tests::mock;
    use super::*;
    use serde_json::json;
    use std::sync::atomic::Ordering::SeqCst;

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn independent_deployment_uses_its_own_page(pool: PgPool) {
        let (base, calls) = mock(|_, _| {
            let repo = json!({"id":1,"full_name":"local/only","topics":["wormation-plugin"],
                "archived":false,"fork":false,"private":false,"visibility":"public"});
            (
                "200 OK",
                "",
                json!({"items":[repo,repo],"total_count":2,"incomplete_results":false}).to_string(),
            )
        })
        .await;
        let send = |i, etag| {
            fetch(
                &pool,
                Some(Client::new()),
                topic_url(&base, i).unwrap(),
                etag,
            )
        };
        assert!(topics::read(&pool).await.unwrap().pages.is_empty());
        for _ in 0..2 {
            let page = load(&pool, "", 0, false, "", send).await.unwrap();
            assert_eq!(page.loaded, 1);
            assert_eq!(page.results.repos[0].1, "local/only");
        }
        assert_eq!(calls.load(SeqCst), 1);
    }

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn topic_replicas(pool: PgPool) {
        let (base,calls)=mock(|n,req|{
            assert!(req.starts_with("GET /search/repositories?q=topic:wormation-plugin+is:public+archived:false+fork:false"));
            assert!(req.contains("per_page=100") && !req.contains("authorization:"));
            if n==3 {
                assert!(req.contains("if-none-match: \"v2\""));
                return ("304 Not Modified","",String::new())
            }
            if n==5 {return ("200 OK","","{}".into())}
            let ids=match n {0=>1..=80,2=>101..=101,_=>1..=100};
            let items:Vec<_>=ids.map(|id|json!({"id":id,"full_name":format!("org/test{id}"),"description":"Demo",
                "topics":["wormation-plugin"],"archived":false,"fork":false,"private":false,"visibility":"public"})).collect();
            let headers=if n==1 {"ETag: \"v2\"\r\nLink: <next>; rel=\"next\"\r\n"}else{""};
            ("200 OK",headers,json!({"items":items,"total_count":if n==0{80}else{101},"incomplete_results":n==4}).to_string())
        }).await;
        let send = |i, etag| {
            fetch(
                &pool,
                Some(Client::new()),
                topic_url(&base, i).unwrap(),
                etag,
            )
        };
        let (left, right) = tokio::join!(
            load(&pool, "", 0, false, "", send),
            load(&pool, "", 1, false, "", send)
        );
        assert_eq!(left.unwrap().loaded, 80);
        assert_eq!(right.unwrap().results.repos[0].0, 21);
        for i in 0..20 {
            let page = load(&pool, &format!("DEMO test{i}"), 0, false, "", send)
                .await
                .unwrap();
            assert_eq!(page.loaded, 80);
            assert_eq!(page.results.repos.is_empty(), i == 0);
        }
        for i in 0..4 {
            assert_eq!(
                load(&pool, "", i, false, "", send)
                    .await
                    .unwrap()
                    .results
                    .repos
                    .len(),
                20
            );
        }
        assert_eq!(calls.load(SeqCst), 1);
        let first = load(&pool, "", 0, true, "", send).await.unwrap();
        let next = load(&pool, "", 5, false, &first.continuation, send)
            .await
            .unwrap();
        assert_eq!(next.loaded, 101);
        assert!(
            load(&pool, "", 0, false, &first.continuation, send)
                .await
                .is_err()
        );
        let age = |seconds: i64| {
            sqlx::query("UPDATE github_topic_cache SET retry_at=NULL,pages=jsonb_set(pages,'{0,validated}',to_jsonb(floor(extract(epoch FROM now()))::bigint-$1::bigint))").bind(seconds).execute(&pool)
        };
        age(FRESH).await.unwrap();
        let revalidated = load(&pool, "", 0, false, "", send).await.unwrap();
        assert_eq!(revalidated.loaded, 100);
        assert!(revalidated.age_seconds < 60);
        let stale = load(&pool, "", 0, true, "", send).await.unwrap();
        assert!(stale.results.retry_seconds.is_some() && !stale.results.partial);
        assert_eq!(
            load(&pool, "", 0, true, "", send).await.unwrap().loaded,
            100
        );
        assert_eq!(calls.load(SeqCst), 5);
        age(MAX_AGE).await.unwrap();
        assert!(load(&pool, "", 0, false, "", send).await.is_err());
        assert_eq!(calls.load(SeqCst), 6);
        age(0).await.unwrap();
        let generation = topics::read(&pool).await.unwrap().generation;
        let lease = topics::claim(&pool, generation).await.unwrap().unwrap();
        sqlx::query("UPDATE github_topic_cache SET lease_until=now()")
            .execute(&pool)
            .await
            .unwrap();
        assert!(topics::claim(&pool, generation).await.unwrap().is_some());
        assert!(!topics::finish(&pool, lease, None, None).await.unwrap());
    }
}
