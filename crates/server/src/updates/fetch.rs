use super::{Checker, LIMIT, digest};
use chrono::{DateTime, Utc};
use reqwest::{
    StatusCode,
    header::{self, HeaderMap},
};
use serde::{Deserialize, Serialize};
use url::Url;
use wormation_app::changelog::{Publication, parse_all};

#[derive(Serialize, Deserialize)]
pub(super) struct Snapshot {
    pub notes: Page<String>,
    pub pages: Vec<Page<Vec<Publication>>>,
}

// Keep validators with the exact representation they validate. Discard GitHub
// bodies, assets and author data as soon as each page has been decoded.
#[derive(Serialize, Deserialize)]
pub(super) struct Page<T> {
    key: String,
    etag: Option<String>,
    modified: Option<String>,
    next: Option<String>,
    pub body: T,
}

pub(super) struct Failure {
    pub message: &'static str,
    pub retry_at: Option<DateTime<Utc>>,
}

impl From<&'static str> for Failure {
    fn from(message: &'static str) -> Self {
        Self {
            message,
            retry_at: None,
        }
    }
}

fn rate_limit(headers: &HeaderMap) -> Failure {
    let now = Utc::now();
    let retry = headers
        .get(header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| {
            if let Ok(seconds) = s.parse::<i64>() {
                now.checked_add_signed(chrono::Duration::try_seconds(seconds)?)
            } else {
                DateTime::parse_from_rfc2822(s).ok().map(|t| t.to_utc())
            }
        });
    let reset = headers
        .get("x-ratelimit-reset")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| DateTime::from_timestamp(s.parse().ok()?, 0));
    Failure {
        message: "Update source denied or rate-limited the request",
        retry_at: Some(
            retry
                .max(reset)
                .filter(|t| *t > now)
                .unwrap_or(now + chrono::Duration::minutes(1)),
        ),
    }
}

const BAD_LINK: &str = "Invalid release pagination";

fn next_link(headers: &HeaderMap, base: &Url) -> Result<Option<String>, Failure> {
    let mut next = None;
    for header in headers.get_all(header::LINK) {
        for link in header.to_str().map_err(|_| BAD_LINK)?.split(',') {
            let (target, params) = link
                .trim()
                .strip_prefix('<')
                .and_then(|s| s.split_once('>'))
                .ok_or(BAD_LINK)?;
            let relation = params
                .split(';')
                .map(str::trim)
                .find_map(|s| s.strip_prefix("rel="))
                .ok_or(BAD_LINK)?;
            match relation.trim_matches('"') {
                "first" | "last" | "prev" => continue,
                "next" if next.is_none() => {
                    let url = base.join(target).map_err(|_| BAD_LINK)?;
                    if url.origin() != base.origin()
                        || !url.username().is_empty()
                        || url.password().is_some()
                        || url.fragment().is_some()
                    {
                        return Err(BAD_LINK.into());
                    }
                    next = Some(url.into());
                }
                _ => return Err(BAD_LINK.into()),
            }
        }
    }
    Ok(next)
}

fn notes(bytes: Vec<u8>) -> Result<String, &'static str> {
    let text = String::from_utf8(bytes).map_err(|_| "Changelog is not UTF-8")?;
    let releases = parse_all(&text);
    if releases.is_empty() {
        return Err("No valid releases in changelog");
    }
    // Security matches repeat the section title for each item.
    let title_bytes: usize = releases
        .iter()
        .flat_map(|r| &r.sections)
        .map(|s| s.title.len().saturating_mul(s.items.len()))
        .sum();
    if text.contains('\0') || title_bytes > LIMIT {
        return Err("Invalid changelog content");
    }
    Ok(text)
}

fn inventory(bytes: Vec<u8>) -> Result<Vec<Publication>, &'static str> {
    let mut records: Vec<Publication> =
        serde_json::from_slice(&bytes).map_err(|_| "Invalid release inventory")?;
    if records.is_empty() {
        return Err("Empty release page");
    }
    records.retain(Publication::published);
    Ok(records)
}

impl Checker {
    async fn page<T>(
        &self,
        url: &Url,
        previous: Option<Page<T>>,
        paginated: bool,
        decode: fn(Vec<u8>) -> Result<T, &'static str>,
    ) -> Result<Page<T>, Failure> {
        let key = digest(&self.source_key, url.as_str());
        let previous =
            previous.filter(|p| p.key == key && (p.etag.is_some() || p.modified.is_some()));
        let mut request = self.client.get(url.clone());
        if let Some(page) = &previous {
            if let Some(tag) = &page.etag {
                request = request.header(header::IF_NONE_MATCH, tag);
            }
            if let Some(date) = &page.modified {
                request = request.header(header::IF_MODIFIED_SINCE, date);
            }
        }
        let mut response = request
            .send()
            .await
            .map_err(|_| "Could not reach update source")?;
        let headers = response.headers();
        let value = |key| headers.get(key)?.to_str().ok().map(str::to_owned);
        let etag = value(header::ETAG);
        let modified = value(header::LAST_MODIFIED);
        match response.status() {
            StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS => {
                return Err(rate_limit(headers));
            }
            StatusCode::NOT_MODIFIED => {
                let mut page = previous.ok_or("Unexpected 304 from update source")?;
                page.etag = etag.or(page.etag);
                page.modified = modified.or(page.modified);
                if paginated && headers.contains_key(header::LINK) {
                    page.next = next_link(headers, response.url())?;
                }
                return Ok(page);
            }
            StatusCode::OK => (),
            _ => return Err("Unexpected HTTP status from update source".into()),
        }
        let next = if paginated {
            next_link(headers, response.url())?
        } else {
            None
        };
        let mut bytes = vec![];
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "Could not read update source")?
        {
            if chunk.len() > LIMIT - bytes.len() {
                return Err("Update response exceeds 2 MiB".into());
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(Page {
            key,
            etag,
            modified,
            next,
            body: decode(bytes)?,
        })
    }

    pub(super) async fn fetch(
        &self,
        releases: &Url,
        previous: Option<&str>,
    ) -> Result<String, Failure> {
        let (old_notes, mut old_pages) = previous
            .and_then(|s| serde_json::from_str::<Snapshot>(s).ok())
            .map(|s| (Some(s.notes), s.pages))
            .unwrap_or_default();
        let notes = self.page(&self.url, old_notes, false, notes).await?;
        let mut pages = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut url = releases.clone();
        loop {
            let key = digest(&self.source_key, url.as_str());
            if url.origin() != releases.origin() || pages.len() == 10 || !seen.insert(key.clone()) {
                return Err(BAD_LINK.into());
            }
            let previous = old_pages
                .iter()
                .position(|p| p.key == key)
                .map(|i| old_pages.swap_remove(i));
            let page = self.page(&url, previous, true, inventory).await?;
            let next = page
                .next
                .as_deref()
                .map(Url::parse)
                .transpose()
                .map_err(|_| BAD_LINK)?;
            pages.push(page);
            let Some(next) = next else { break };
            url = next;
        }
        if pages.iter().all(|p| p.body.is_empty()) {
            return Err("No published releases in inventory".into());
        }
        serde_json::to_string(&Snapshot { notes, pages })
            .map_err(|_| "Could not encode update snapshot".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pagination_stays_on_the_configured_origin() {
        let base = Url::parse("https://mirror.test/releases?page=1").unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(
            header::LINK,
            "<?page=2>; rel=\"next\", <?page=4>; rel=\"last\""
                .parse()
                .unwrap(),
        );
        assert_eq!(
            next_link(&headers, &base).ok().flatten().as_deref(),
            Some("https://mirror.test/releases?page=2")
        );
        for bad in [
            "<//other.test/list>; rel=next",
            "<http://mirror.test/list>; rel=next",
            "<https://user@mirror.test/>; rel=next",
            "</two>; rel=next, </three>; rel=next",
            "malformed",
        ] {
            headers.insert(header::LINK, bad.parse().unwrap());
            assert!(next_link(&headers, &base).is_err());
        }
    }

    #[test]
    fn rate_limit_uses_the_later_reset() {
        let mut headers = HeaderMap::new();
        let reset = Utc::now().timestamp() + 3600;
        headers.insert(header::RETRY_AFTER, "120".parse().unwrap());
        headers.insert("x-ratelimit-reset", reset.to_string().parse().unwrap());
        assert_eq!(rate_limit(&headers).retry_at.unwrap().timestamp(), reset);
    }
}
