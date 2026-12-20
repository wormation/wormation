//! Reviewed read profiles. A guest cannot supply a URL or run in a lookup job.
use crate::{host::HttpRequest, http::Network};
use anyhow::{Result, ensure};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeSet, HashSet};
use std::time::Duration;
use wormation_credentials::Resolved;
use wormation_db::{PgPool, Uuid, credential_jobs::Job, plugin_choices as jobs};

const INVALID: &str = "Check the lookup field, connection and literal repository.";
const UNAVAILABLE: &str = "Lookup unavailable. Enter a value manually.";
const DENIED: &str = "Check lookup approval, connection access and the installed version.";
const RATE: &str = "Lookup rate limit reached. Retry in a minute.";

fn key(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        && !matches!(
            name,
            "credential" | "constructor" | "prototype" | "__proto__"
        )
}

pub(super) fn requirements(schema: &Value, requires: &mut BTreeSet<String>) -> Result<()> {
    let Some(fields) = schema["fields"].as_array() else {
        return Ok(());
    };
    let mut names = BTreeSet::new();
    for (index, field) in fields.iter().enumerate() {
        if field.get("lookup").is_none() && field.get("lookupParent").is_none() {
            continue;
        }
        let name = field["name"].as_str().unwrap_or_default();
        let profile = field["lookup"].as_str().unwrap_or_default();
        ensure!(
            requires.contains("http")
                && schema.get("protectedHttp").is_none()
                && field["type"] == "string"
                && key(name)
                && fields.iter().filter(|f| f["name"] == name).count() == 1
                && names.insert(name)
                && names.len() <= 16,
            "invalid lookup field"
        );
        let mut op = format!("lookup:{profile}:{name}");
        match profile {
            "repositories" | "projects" => ensure!(
                field.get("lookupParent").is_none(),
                "unexpected lookup parent"
            ),
            "labels" | "labelIds" | "branches" => {
                let parent = field["lookupParent"].as_str().unwrap_or_default();
                ensure!(
                    key(parent)
                        && fields[..index]
                            .iter()
                            .any(|f| f["name"] == parent && f["type"] == "string")
                        && fields.iter().filter(|f| f["name"] == parent).count() == 1,
                    "invalid lookup parent"
                );
                op.push(':');
                op.push_str(parent);
            }
            _ => anyhow::bail!("unknown lookup profile"),
        }
        requires.insert(op);
    }
    Ok(())
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub flow: Uuid,
    pub kind: String,
    pub field: String,
    pub credential: Uuid,
    #[serde(default)]
    pub parents: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub search: String,
    #[serde(default)]
    pub continuation: Option<Uuid>,
}

#[derive(Serialize, Deserialize)]
pub struct Choice {
    pub label: String,
    pub value: String,
}

#[derive(Serialize, Deserialize)]
pub struct Page {
    pub choices: Vec<Choice>,
    pub continuation: Option<Uuid>,
}

fn repository(value: &str) -> bool {
    let mut parts = value.split('/');
    (0..2).all(|_| {
        parts.next().is_some_and(|part| {
            !matches!(part, "" | "." | "..")
                && part.len() <= 128
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        })
    }) && parts.next().is_none()
}

fn plain(value: &str) -> bool {
    !value.trim().is_empty()
        && value.len() <= 512
        && !value.contains("{{")
        && !value.contains("}}")
        && !value.chars().any(|c| {
            c.is_control()
                || matches!(c, '<' | '>' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

fn project(profile: &str, body: &[u8], search: &str, auth: &Resolved) -> Option<Page> {
    let json: Value = serde_json::from_slice(body).ok()?;
    let rows = match profile {
        "repositories" => &json["data"],
        "projects" => &json["values"],
        _ => &json,
    }
    .as_array()?;
    if rows.len() > 25 {
        return None;
    }
    let redactor = auth.secrets.redactor(&[]);
    let mut choices = Vec::new();
    for row in rows {
        let label = row[if profile == "repositories" {
            "full_name"
        } else {
            "name"
        }]
        .as_str()?;
        if !plain(label)
            || redactor.redact(label) != label
            || (profile == "repositories" && !repository(label))
        {
            return None;
        }
        if profile != "repositories" && !label.to_lowercase().contains(&search.to_lowercase()) {
            continue;
        }
        let value = match profile {
            "labelIds" | "projects" => {
                let id = row["id"]
                    .as_u64()
                    .or_else(|| row["id"].as_str()?.parse().ok())?;
                if id == 0 {
                    return None;
                }
                id.to_string()
            }
            _ => label.to_owned(),
        };
        choices.push(Choice {
            label: label.to_owned(),
            value,
        });
    }
    Some(Page {
        choices,
        continuation: (rows.len() == 25).then(Uuid::new_v4),
    })
}

fn url(profile: &str, parent: &str, search: &str, page: i32, auth: &Resolved) -> Option<Url> {
    let base = match (profile, auth.kind.as_str()) {
        ("projects", "httpBearer") => auth.public.get("origin")?,
        ("repositories" | "labels" | "labelIds" | "branches", "forgejoApi") => {
            auth.public.get("baseUrl")?
        }
        _ => return None,
    };
    let mut url = Url::parse(base).ok()?;
    if url.scheme() != "https" || url.query().is_some() || url.fragment().is_some() {
        return None;
    }
    {
        let mut path = url.path_segments_mut().ok()?;
        path.pop_if_empty();
        if profile == "projects" {
            path.extend(["api", "projects"]);
        } else {
            path.extend(["api", "v1", "repos"]);
            if profile == "repositories" {
                path.push("search");
            } else {
                if !repository(parent) {
                    return None;
                }
                path.extend(parent.split('/'))
                    .push(if profile == "branches" {
                        "branches"
                    } else {
                        "labels"
                    });
            }
        }
    }
    if profile == "repositories" && !search.is_empty() {
        url.query_pairs_mut().append_pair("q", search);
    }
    url.query_pairs_mut()
        .append_pair("page", &page.to_string())
        .append_pair("limit", "25");
    Some(url)
}

// Cancel a queued or running job if the RPC is dropped or the caller times out.
struct Pending(PgPool, jobs::Caller, Option<Uuid>);
impl Drop for Pending {
    fn drop(&mut self) {
        if let Some(id) = self.2 {
            let pool = self.0.clone();
            let caller = self.1;
            tokio::spawn(async move {
                let _ = jobs::cancel(&pool, caller, id).await;
            });
        }
    }
}

pub async fn lookup(pool: &PgPool, caller: jobs::Caller, request: Request) -> Result<Page, String> {
    if !key(&request.field)
        || request.kind.len() > 512
        || request.search.len() > 256
        || request.search.chars().any(char::is_control)
        || request.parents.len() > 1
        || request
            .parents
            .iter()
            .any(|(k, v)| !key(k) || !repository(v))
    {
        return Err(INVALID.into());
    }
    let selection = jobs::Selection {
        flow: request.flow,
        kind: &request.kind,
        field: &request.field,
        credential: request.credential,
        parents: serde_json::json!(request.parents),
        search: &request.search,
        continuation: request.continuation,
    };
    let id = match jobs::begin(pool, caller, selection)
        .await
        .map_err(|_| UNAVAILABLE)?
    {
        jobs::Admission::Queued(id) => id,
        jobs::Admission::Denied => return Err(DENIED.into()),
        jobs::Admission::Throttled => return Err(RATE.into()),
    };
    let mut pending = Pending(pool.clone(), caller, Some(id));
    tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            tokio::time::sleep(Duration::from_millis(150)).await;
            let row = jobs::read(pool, caller, id)
                .await
                .map_err(|_| UNAVAILABLE)?
                .ok_or(DENIED)?;
            match row.status.as_str() {
                "queued" | "running" => continue,
                "succeeded" => {
                    let page = serde_json::from_value(row.page.ok_or(UNAVAILABLE)?)
                        .map_err(|_| UNAVAILABLE)?;
                    pending.2 = None;
                    return Ok(page);
                }
                _ => return Err(row.error.unwrap_or_else(|| UNAVAILABLE.to_owned())),
            }
        }
    })
    .await
    .map_err(|_| UNAVAILABLE)?
}

pub async fn execute(
    pool: &PgPool,
    job: &Job,
    resolver: &dyn wormation_credentials::CredentialResolver,
) -> Result<(), String> {
    let authorized = || async {
        jobs::work(pool, job.tenant_id, job.id)
            .await
            .map_err(|_| UNAVAILABLE)?
            .ok_or(DENIED)
    };
    let fetch = async {
        let task = authorized().await?;
        let credential = job.credential_id.ok_or(DENIED)?;
        let auth = resolver.resolve(credential).await.map_err(|_| DENIED)?;
        let target = url(
            &task.profile,
            task.parent.as_deref().unwrap_or_default(),
            &task.search,
            task.page,
            &auth,
        )
        .ok_or(INVALID)?;
        let (hosts, ranges) = wormation_db::plugin_network::for_request(
            pool,
            job.tenant_id,
            task.installation,
            Some(credential),
            None,
            None,
        )
        .await
        .map_err(|_| UNAVAILABLE)?
        .ok_or(DENIED)?;
        let network = Network::scoped(ranges);
        let request = HttpRequest {
            method: "GET".into(),
            url: target.into(),
            headers: vec![],
            body: None,
        };
        let prepared = network
            .prepare(&HashSet::from_iter(hosts), request, Some(&auth), None)
            .map_err(|_| DENIED)?;
        authorized().await?;
        let (response, encoded) = Network::dispatch(prepared).await.map_err(|_| UNAVAILABLE)?;
        match response.status().as_u16() {
            200 => {}
            401 => return Err("Connection expired. Reconnect or enter a value manually."),
            403 => return Err(DENIED),
            429 => return Err(RATE),
            _ => return Err(UNAVAILABLE),
        }
        let response =
            Network::read_response(response, Some(&auth), encoded, Some(2 * 1024 * 1024))
                .await
                .map_err(|_| UNAVAILABLE)?;
        let page =
            project(&task.profile, &response.body, &task.search, &auth).ok_or(UNAVAILABLE)?;
        let payload = serde_json::to_value(&page).map_err(|_| UNAVAILABLE)?;
        if payload.to_string().len() > 32768 {
            return Err(UNAVAILABLE);
        }
        jobs::complete(pool, job.tenant_id, job.id, payload, page.continuation)
            .await
            .map_err(|_| UNAVAILABLE)
    };
    let cancel = async {
        loop {
            tokio::time::sleep(Duration::from_millis(250)).await;
            if authorized().await.is_err() {
                break;
            }
        }
    };
    tokio::select! {
        result = tokio::time::timeout(Duration::from_secs(10), fetch) => result.unwrap_or(Err(UNAVAILABLE)).map_err(str::to_owned),
        _ = cancel => Err(DENIED.into()),
    }
}
