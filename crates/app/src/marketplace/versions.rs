//! Only the built-in anonymous Versions browser may reuse a snapshot.
//! Preview always resolves the selected tag independently in download.
use super::{
    BUDGET, GithubAuth, Listing, Release, catalog, metadata, page, public_enabled, resolve,
};
use anyhow::{Result, ensure};
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};
use wormation_db::marketplace::topics::{self, Summary};

pub(super) struct Catalog {
    pub id: u64,
    pub checked: i64,
    pub items: Vec<Release>,
    pub warnings: Vec<String>,
}

impl Catalog {
    fn summary(&self, repo: &str) -> Summary {
        let highest = |stable: bool| {
            self.items
                .iter()
                .filter(|r| !stable || !r.prerelease)
                .filter_map(|r| super::version(&r.tag))
                .max()
                .map(|v| v.to_string())
                .unwrap_or_default()
        };
        Summary {
            repository_id: self.id,
            repository: repo.to_owned(),
            package: self
                .items
                .first()
                .map(|r| r.package.clone())
                .unwrap_or_default(),
            stable: highest(true),
            overall: highest(false),
            checked_epoch: self.checked,
            incomplete: !self.warnings.is_empty(),
        }
    }
    fn apply_tags(&mut self, data: &Value) {
        // GitHub's list-tags endpoint returns the commit for each tag.
        let commits: HashMap<_, _> = data
            .as_array()
            .into_iter()
            .flatten()
            .take(100)
            .filter_map(|row| {
                let sha = row["commit"]["sha"].as_str()?;
                (sha.len() == 40 && sha.bytes().all(|c| c.is_ascii_hexdigit()))
                    .then_some((row["name"].as_str()?, sha))
            })
            .collect();
        for item in &mut self.items {
            if item.commit.is_empty()
                && let Some(sha) = commits.get(item.tag.as_str())
            {
                item.commit = (*sha).into();
            }
        }
    }

    pub(super) async fn list(
        &mut self,
        repo: &str,
        include: bool,
        index: u32,
        budget: &mut usize,
        auth: GithubAuth<'_>,
    ) -> Result<Listing> {
        if self.items.len() > 1 && self.items.iter().all(|r| r.commit.is_empty()) {
            let (tags, _) =
                metadata(&format!("repos/{repo}/tags?per_page=100"), budget, auth).await?;
            self.apply_tags(&tags);
        }
        let mut listing = page(self.items.clone(), self.warnings.clone(), include, index);
        for item in &mut listing.releases {
            if item.commit.is_empty() {
                item.commit = resolve(repo, &item.tag, budget, auth).await?;
                for source in self.items.iter_mut().filter(|r| r.tag == item.tag) {
                    source.commit.clone_from(&item.commit);
                }
            }
        }
        Ok(listing)
    }
}

const TTL: Duration = Duration::from_secs(600);
type Slot = tokio::sync::Mutex<Option<(Instant, Catalog)>>;
type Slots = HashMap<(String, u64), (Instant, Arc<Slot>)>;
static CACHE: LazyLock<Mutex<Slots>> = LazyLock::new(Default::default);

fn slot(repo: &str, id: u64) -> Arc<Slot> {
    let mut slots = CACHE.lock().unwrap();
    let key = (repo.to_owned(), id);
    if slots.len() >= 32
        && !slots.contains_key(&key)
        && let Some(old) = slots
            .iter()
            .min_by_key(|(_, (used, _))| *used)
            .map(|(key, _)| key.clone())
    {
        slots.remove(&old);
    }
    let (used, slot) = slots
        .entry(key)
        .or_insert_with(|| (Instant::now(), Arc::default()));
    *used = Instant::now();
    slot.clone()
}

pub async fn releases(
    repo: &str,
    id: u64,
    include: bool,
    index: u32,
    allow_cached: bool,
    auth: GithubAuth<'_>,
) -> Result<(Listing, Summary)> {
    ensure!(public_enabled(), "Public plugin discovery is disabled");
    let mut budget = BUDGET;
    if auth.auth.is_some() || id == 0 {
        let mut data = catalog(repo, id, &mut budget, auth).await?;
        let listing = data.list(repo, include, index, &mut budget, auth).await?;
        let summary = data.summary(repo);
        if auth.auth.is_none() {
            topics::record(auth.pool, &summary).await?;
            // A direct lookup resolved the ID live. Keep subsequent pagination
            // and prerelease toggles on that snapshot instead of an older one.
            let slot = slot(repo, data.id);
            if let Ok(mut snapshot) = slot.try_lock()
                && snapshot
                    .as_ref()
                    .is_none_or(|(_, old)| old.checked <= data.checked)
            {
                *snapshot = Some((Instant::now(), data));
            }
        }
        return Ok((listing, summary));
    }
    let slot = slot(repo, id);
    let mut snapshot = slot.lock().await;
    let data = cached(
        &mut snapshot,
        allow_cached,
        catalog(repo, id, &mut budget, auth),
    )
    .await?;
    let listing = data.list(repo, include, index, &mut budget, auth).await?;
    let summary = data.summary(repo);
    topics::record(auth.pool, &summary).await?;
    Ok((listing, summary))
}

async fn cached(
    snapshot: &mut Option<(Instant, Catalog)>,
    allow_cached: bool,
    fetch: impl Future<Output = Result<Catalog>>,
) -> Result<&mut Catalog> {
    if !allow_cached
        || snapshot
            .as_ref()
            .is_none_or(|(time, _)| time.elapsed() >= TTL)
    {
        *snapshot = None;
        let data = fetch.await?;
        *snapshot = Some((Instant::now(), data));
    }
    Ok(&mut snapshot.as_mut().unwrap().1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn cached_tags_cover_pages_and_prereleases_until_refresh_or_expiry() {
        let repo = "org/plugin";
        let sha = "a".repeat(40);
        let mut items = Vec::new();
        let mut tags = Vec::new();
        for i in 0..22 {
            let tag = format!("v1.0.{i}");
            tags.push(json!({"name": tag, "commit": {"sha": sha}}));
            items.push(
                super::super::release(
                    repo,
                    1,
                    &json!({
                        "id": i, "draft": false, "published_at": "today", "tag_name": tag,
                        "prerelease": i == 21,
                        "assets": [{"name": format!("plugin-1.0.{i}.wormation-plugin"),
                            "id": i, "size": 1, "state": "uploaded"}]
                    }),
                )
                .unwrap(),
            );
        }
        let mut data = Catalog {
            id: 1,
            checked: 1,
            items,
            warnings: vec![],
        };
        data.apply_tags(&json!([{"name":"v1.0.0","commit":{"sha":"bad"}}]));
        assert!(data.items[0].commit.is_empty());
        data.apply_tags(&Value::Array(tags));
        let mut snapshot = None;
        cached(&mut snapshot, true, async { Ok(data) })
            .await
            .unwrap();
        let fail = || async { anyhow::bail!("offline") };
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://localhost")
            .unwrap();
        let auth = super::super::Github::new(&pool, false);
        assert_eq!(snapshot.as_ref().unwrap().1.summary(repo).stable, "1.0.20");
        for (include, index, expected) in [
            (false, 0, "v1.0.20"),
            (true, 0, "v1.0.21"),
            (false, 1, "v1.0.0"),
        ] {
            let data = cached(&mut snapshot, true, fail()).await.unwrap();
            let mut budget = 0;
            let listing = data
                .list(repo, include, index, &mut budget, &auth)
                .await
                .unwrap();
            assert_eq!(listing.releases[0].tag, expected);
            assert!(listing.releases.iter().all(|r| r.commit == sha));
        }
        snapshot.as_mut().unwrap().0 -= TTL;
        assert!(cached(&mut snapshot, true, fail()).await.is_err());
        assert!(snapshot.is_none());
        snapshot = Some((
            Instant::now(),
            Catalog {
                id: 1,
                checked: 1,
                items: vec![],
                warnings: vec![],
            },
        ));
        assert!(cached(&mut snapshot, false, fail()).await.is_err());
        assert!(snapshot.is_none());
    }
}
