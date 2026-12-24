//! Instance-local discovery. Only constructed paths ever receive a credential.
#[cfg(test)]
mod tests;
use super::{
    BUDGET, BUNDLE, Listing, Release, Search, TOPIC, client, identifier, limited, page, version,
};
use anyhow::{Context, Result, bail, ensure};
use reqwest::{Client, Url, header::HeaderValue};
use serde_json::Value;
use sha2::{Digest, Sha256};
use wormation_credentials::{
    Resolved,
    forge::{Provider, root},
};
use wormation_db::marketplace::Instance;

fn segment(s: &str) -> bool {
    !matches!(s, "" | "." | "..")
        && s.len() <= 255
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

pub fn repository(provider: &str, name: &str) -> bool {
    if provider == "github" {
        return super::repo_name(name);
    }
    let depth = name.split('/').count();
    name.len() <= 1024
        && (2..=32).contains(&depth)
        && (provider == "gitlab" || depth == 2)
        && name.split('/').all(segment)
}

pub fn valid_root(provider: &str, base: &str, authenticated: bool) -> bool {
    match provider {
        "github" => authenticated && base == super::API,
        "gitlab" | "forgejo" => {
            root(base).as_deref() == Some(base)
                && Url::parse(base).is_ok_and(|url| {
                    !matches!(url.host_str(), Some("github.com" | "api.github.com"))
                })
        }
        _ => false,
    }
}

pub struct Forge<'a> {
    instance: &'a Instance,
    http: Option<Client>,
    authenticated: bool,
    budget: usize,
    auth: Option<(&'static str, HeaderValue)>,
}

fn authorization(instance: &Instance, c: &Resolved) -> Result<(&'static str, HeaderValue)> {
    let provider = Provider::from_kind(&c.kind).context("credential binding")?;
    ensure!(
        provider.name() == instance.provider
            && c.public.get("baseUrl").and_then(|v| root(v)).as_ref() == Some(&instance.base_url),
        "credential binding"
    );
    provider.header(c).map_err(anyhow::Error::msg)
}

impl<'a> Forge<'a> {
    pub async fn open(instance: &'a Instance, credential: Option<&Resolved>) -> Result<Self> {
        ensure!(
            super::public_enabled()
                && valid_root(&instance.provider, &instance.base_url, credential.is_some())
                && instance.credential_id.is_some() == credential.is_some(),
            "invalid instance"
        );
        let auth = credential.map(|c| authorization(instance, c)).transpose()?;
        // GitHub uses its own pinned client after reserving request budget.
        let http = if instance.provider == "github" {
            None
        } else {
            Some(client(&Url::parse(&instance.base_url)?, true).await?)
        };
        Ok(Self {
            instance,
            http,
            authenticated: auth.is_some(),
            auth,
            budget: BUDGET,
        })
    }
    fn gitlab(&self) -> bool {
        self.instance.provider == "gitlab"
    }
    pub fn github<'b>(
        &'b self,
        pool: &'b wormation_db::PgPool,
        tenant: wormation_db::Uuid,
        preview: bool,
    ) -> Result<super::Github<'b>> {
        ensure!(self.instance.provider == "github", "credential binding");
        let mut job = super::Github::new(pool, preview);
        job.private = !self.instance.id.is_nil();
        job.auth = Some((
            tenant,
            self.instance.credential_id.context("credential binding")?,
            &self.auth.as_ref().context("credential binding")?.1,
        ));
        Ok(job)
    }
    fn repo_path(&self, name: &str, id: u64) -> Result<String> {
        ensure!(
            id > 0 && repository(&self.instance.provider, name),
            "invalid repository"
        );
        Ok(if self.gitlab() {
            format!("/api/v4/projects/{id}")
        } else {
            format!("/api/v1/repos/{name}")
        })
    }
    async fn get(&mut self, path: &str, limit: usize) -> Result<(Vec<u8>, bool)> {
        let http = self.http.as_ref().context("missing forge client")?;
        let mut req = http.get(format!("{}{path}", self.instance.base_url));
        if let Some((name, value)) = &self.auth {
            req = req.header(*name, value.clone())
        }
        let response = req.send().await.context("forge connection")?;
        match response.status().as_u16() {
            401 | 403 => bail!("forge auth"),
            429 => {
                let retry = response
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.parse::<u32>().ok())
                    .unwrap_or(60);
                bail!("Forge rate limit. Retry in {retry} seconds.")
            }
            300..=399 => bail!("forge redirect"),
            404 | 405 => bail!("forge endpoint"),
            _ => {}
        }
        let more = response
            .headers()
            .get("x-next-page")
            .is_some_and(|v| !v.is_empty())
            || response
                .headers()
                .get("link")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|s| s.contains("rel=\"next\""));
        Ok((limited(response, limit, &mut self.budget).await?, more))
    }
    async fn json(&mut self, path: &str) -> Result<(Value, bool)> {
        let (bytes, more) = self.get(path, 8 * 1024 * 1024).await?;
        Ok((
            serde_json::from_slice(&bytes).context("forge endpoint")?,
            more,
        ))
    }

    pub async fn search(
        &mut self,
        pool: &wormation_db::PgPool,
        tenant: wormation_db::Uuid,
        query: &str,
        index: u32,
        public_only: bool,
    ) -> Result<Search> {
        if self.instance.provider == "github" {
            return super::discovery::github_search(
                pool,
                &super::terms(query, index)?,
                index,
                Some((
                    tenant,
                    self.instance.credential_id.context("credential binding")?,
                    &self.auth.as_ref().context("credential binding")?.1,
                )),
                !public_only,
            )
            .await;
        }
        self.search_projects(query, index).await
    }

    pub async fn browse(
        &mut self,
        pool: &wormation_db::PgPool,
        tenant: wormation_db::Uuid,
        index: u32,
        public_only: bool,
    ) -> Result<Search> {
        ensure!(index < 10, "Invalid browse page");
        if self.instance.provider == "github" {
            return super::discovery::github_browse(
                pool,
                index,
                Some((
                    tenant,
                    self.instance.credential_id.context("credential binding")?,
                    &self.auth.as_ref().context("credential binding")?.1,
                )),
                !public_only,
            )
            .await;
        }
        self.browse_projects(index).await
    }

    async fn browse_projects(&mut self, index: u32) -> Result<Search> {
        let size = if self.gitlab() { 100 } else { 50 };
        let mut url = Url::parse(&self.instance.base_url)?;
        {
            let mut q = url.query_pairs_mut();
            if self.gitlab() {
                q.append_pair("topic", TOPIC)
                    .append_pair("order_by", "id")
                    .append_pair("sort", "asc")
                    .append_pair("per_page", &size.to_string());
            } else {
                q.append_pair("topic", "true")
                    .append_pair("q", TOPIC)
                    .append_pair("sort", "id")
                    .append_pair("order", "asc")
                    .append_pair("limit", &size.to_string());
            }
            q.append_pair("page", &(index + 1).to_string());
        }
        let endpoint = if self.gitlab() {
            "/api/v4/projects"
        } else {
            "/api/v1/repos/search"
        };
        let (data, next) = self
            .json(&format!("{endpoint}?{}", url.query().unwrap_or_default()))
            .await?;
        let rows = if self.gitlab() { &data } else { &data["data"] }
            .as_array()
            .context("forge endpoint")?;
        let mut repos = Vec::new();
        for row in rows.iter().take(size) {
            if let Some((id, name)) = eligible(row, self.gitlab(), self.authenticated) {
                let desc: String = row["description"]
                    .as_str()
                    .unwrap_or_default()
                    .chars()
                    .take(500)
                    .collect();
                repos.push((id, name.into(), desc));
            }
        }
        let more = next || rows.len() >= size;
        let truncated = more && index >= 9;
        Ok(Search {
            repos,
            partial: rows.len() > size || truncated,
            more: more && index < 9,
            truncated,
            ..Default::default()
        })
    }

    async fn search_projects(&mut self, query: &str, index: u32) -> Result<Search> {
        let mut url = Url::parse(&self.instance.base_url)?;
        {
            let mut q = url.query_pairs_mut();
            if self.gitlab() {
                q.append_pair("topic", TOPIC)
                    .append_pair("search", query)
                    .append_pair("per_page", "20");
            } else {
                q.append_pair("topic", "true")
                    .append_pair("q", TOPIC)
                    .append_pair("limit", "20");
            }
            q.append_pair("page", &(index + 1).to_string());
        }
        let endpoint = if self.gitlab() {
            "/api/v4/projects"
        } else {
            "/api/v1/repos/search"
        };
        let (data, more) = self
            .json(&format!("{endpoint}?{}", url.query().unwrap_or_default()))
            .await?;
        let rows = if self.gitlab() { &data } else { &data["data"] }
            .as_array()
            .context("forge endpoint")?;
        let mut repos = Vec::new();
        for row in rows.iter().take(20) {
            if let Some((id, name)) = eligible(row, self.gitlab(), self.authenticated) {
                let desc: String = row["description"]
                    .as_str()
                    .unwrap_or_default()
                    .chars()
                    .take(512)
                    .collect();
                let text = format!("{name} {desc}").to_lowercase();
                if query
                    .to_lowercase()
                    .split_whitespace()
                    .all(|term| text.contains(term))
                {
                    repos.push((id, name.into(), desc));
                }
            }
        }
        Ok(Search {
            repos,
            partial: rows.len() > 20,
            more: more || rows.len() == 20,
            ..Default::default()
        })
    }

    async fn verify(&mut self, name: &str, id: u64) -> Result<String> {
        let path = self.repo_path(name, id)?;
        let (data, _) = self.json(&path).await?;
        ensure!(
            eligible(&data, self.gitlab(), self.authenticated) == Some((id, name)),
            "selection"
        );
        Ok(path)
    }

    async fn resolve(&mut self, path: &str, r: &mut Release) -> Result<()> {
        let api = if self.gitlab() {
            "repository/tags"
        } else {
            "tags"
        };
        let (tag, _) = self.json(&format!("{path}/{api}/{}", r.tag)).await?;
        let sha = tag["commit"][if self.gitlab() { "id" } else { "sha" }]
            .as_str()
            .context("selection")?;
        ensure!(
            tag["name"] == r.tag
                && matches!(sha.len(), 40 | 64)
                && sha.bytes().all(|b| b.is_ascii_hexdigit())
                && (r.commit.is_empty() || r.commit == sha),
            "selection"
        );
        r.commit = sha.into();
        Ok(())
    }

    pub async fn releases(
        &mut self,
        name: &str,
        id: u64,
        include: bool,
        index: u32,
    ) -> Result<Listing> {
        ensure!(
            self.instance.provider != "github",
            "GitHub requires a quota scope"
        );
        let path = self.verify(name, id).await?;
        let limit = if self.gitlab() { "per_page" } else { "limit" };
        let mut releases = vec![];
        let mut warnings = vec![];
        for i in 1..=10 {
            let (data, more) = self
                .json(&format!("{path}/releases?{limit}=100&page={i}"))
                .await?;
            let rows = data.as_array().context("forge endpoint")?;
            for row in rows.iter().take(100) {
                if let Some(r) = release(self.instance, name, id, row) {
                    releases.push(r);
                } else if warnings.is_empty() {
                    warnings.push("Skipped incompatible releases. Publish one matching bundle as a Forgejo attachment or same-project GitLab Generic Package link.".into());
                }
            }
            if !more && rows.len() < 100 {
                break;
            }
            if i == 10 {
                warnings.insert(0, "Only the first ten release pages were checked.".into())
            }
        }
        let mut listing = page(releases, warnings, include, index);
        for r in &mut listing.releases {
            self.resolve(&path, r).await?
        }
        Ok(listing)
    }

    pub async fn download(&mut self, selected: &Release) -> Result<Vec<u8>> {
        ensure!(
            self.instance.provider != "github",
            "GitHub requires a quota scope"
        );
        let path = self
            .verify(&selected.repository, selected.repository_id)
            .await?;
        ensure!(version(&selected.tag).is_some(), "selection");
        let key = if self.gitlab() {
            selected.tag.clone()
        } else {
            selected.release_id.to_string()
        };
        let (data, _) = self.json(&format!("{path}/releases/{key}")).await?;
        let mut current = release(
            self.instance,
            &selected.repository,
            selected.repository_id,
            &data,
        )
        .context("selection")?;
        self.resolve(&path, &mut current).await?;
        ensure!(&current == selected, "selection");
        let (bytes, _) = self
            .get(current.asset_path.as_deref().context("selection")?, BUNDLE)
            .await?;
        ensure!(
            !bytes.is_empty()
                && (current.size == 0 || current.size == bytes.len())
                && current
                    .digest
                    .is_none_or(|d| d == format!("sha256:{}", hex::encode(Sha256::digest(&bytes)))),
            "selection"
        );
        Ok(bytes)
    }
}

fn eligible(row: &Value, gitlab: bool, authenticated: bool) -> Option<(u64, &str)> {
    let name = row[if gitlab {
        "path_with_namespace"
    } else {
        "full_name"
    }]
    .as_str()?;
    let id = row["id"].as_u64()?;
    let visible = if gitlab {
        row["forked_from_project"].is_null() && (authenticated || row["visibility"] == "public")
    } else {
        row["fork"] == false
            && (authenticated || (row["private"] == false && row["internal"] != true))
    };
    (visible
        && id > 0
        && row["archived"] == false
        && repository(if gitlab { "gitlab" } else { "forgejo" }, name)
        && row["topics"].as_array()?.iter().any(|t| t == TOPIC))
    .then_some((id, name))
}

fn release(instance: &Instance, name: &str, id: u64, data: &Value) -> Option<Release> {
    let gitlab = instance.provider == "gitlab";
    let tag = data["tag_name"].as_str()?;
    let v = version(tag)?;
    let date = data[if gitlab {
        "released_at"
    } else {
        "published_at"
    }]
    .as_str()?;
    if !v.build.is_empty()
        || chrono::DateTime::parse_from_rfc3339(date).ok()? > chrono::Utc::now()
        || data["upcoming_release"] == true
        || (!gitlab && data["draft"] != false)
    {
        return None;
    }
    let assets = if gitlab {
        &data["assets"]["links"]
    } else {
        &data["assets"]
    };
    let mut bundles = assets.as_array()?.iter().filter(|a| {
        a["name"]
            .as_str()
            .is_some_and(|s| s.ends_with(".wormation-plugin"))
    });
    let asset = bundles.next()?;
    let filename = asset["name"].as_str()?;
    let package = filename.strip_suffix(&format!("-{v}.wormation-plugin"))?;
    if bundles.next().is_some() || !identifier(package) {
        return None;
    }
    let (asset_path, release_id, size, commit) = if gitlab {
        let path = asset["url"].as_str()?.strip_prefix(&instance.base_url)?;
        // GitLab's release tooling can encode the namespace and even dots in
        // package versions. Verify the project, then rebuild using its stable ID.
        let (project, package_path) = path.strip_prefix("/api/v4/projects/")?.split_once('/')?;
        let project = project
            .replace("%2F", "/")
            .replace("%2f", "/")
            .replace("%2E", ".")
            .replace("%2e", ".");
        if project != id.to_string() && project != name {
            return None;
        }
        let tail = package_path
            .strip_prefix("packages/generic/")?
            .replace("%2E", ".")
            .replace("%2e", ".");
        let parts: Vec<_> = tail.split('/').collect();
        if parts.len() != 3 || !parts.iter().all(|p| segment(p)) || parts[2] != filename {
            return None;
        }
        (
            format!("/api/v4/projects/{id}/packages/generic/{tail}"),
            0,
            0,
            data["commit"]["id"].as_str()?.into(),
        )
    } else {
        let path = format!("/{name}/releases/download/{tag}/{filename}");
        let size = usize::try_from(asset["size"].as_u64()?).ok()?;
        if asset["browser_download_url"] != format!("{}{path}", instance.base_url)
            || !(1..=BUNDLE).contains(&size)
        {
            return None;
        }
        (path, data["id"].as_u64()?, size, String::new())
    };
    Some(Release {
        repository: name.into(),
        repository_id: id,
        release_id,
        asset_id: asset["id"].as_u64()?,
        asset_path: Some(asset_path),
        package: package.into(),
        tag: tag.into(),
        commit,
        size,
        digest: asset["digest"].as_str().map(String::from),
        prerelease: data["prerelease"] == true || !v.pre.is_empty(),
    })
}
