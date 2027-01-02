//! Restricted HTTP v2 entry point for Cache. Never carry credentials, raw
//! headers, exception bodies or request URLs into diagnostics or checkpoints.
use super::{Config, HttpOptions, HttpRequest, MAX_RESPONSE_BYTES, Scope, is_public};
use chrono::{DateTime, Utc};
use reqwest::{Method, Request, header::HeaderMap};
use serde_json::Value;
use std::time::Duration;

pub struct Lookup {
    http: HttpRequest,
    cfg: Config,
}

pub struct LookupResult {
    pub body: Value,
    pub freshness: Result<DateTime<Utc>, &'static str>,
}

impl Lookup {
    pub(crate) fn validate(value: &Value) -> Result<(), String> {
        let url = reqwest::Url::parse(value["url"].as_str().unwrap_or_default())
            .map_err(|_| "Invalid Cache URL")?;
        if !(HttpOptions {
            deny_private_networks: true,
        })
        .allows(&url)
            || url.host_str().is_some_and(|host| {
                let host = host.trim_end_matches('.');
                host == "localhost" || host.ends_with(".localhost")
            })
        {
            return Err("Cache requires a public destination".into());
        }
        for pair in value["query"].as_array().into_iter().flatten() {
            wormation_expr::check_template(pair["value"].as_str().unwrap_or_default())
                .map_err(|_| "Invalid query binding")?;
        }
        Ok(())
    }

    pub fn new(value: &Value) -> Result<Self, String> {
        wormation_engine::cache::request_inputs(value)?;
        Self::validate(value)?;
        let options = HttpOptions {
            deny_private_networks: true,
        };
        let cfg: Config =
            serde_json::from_value(value.clone()).map_err(|_| "Invalid Cache request")?;
        Ok(Self {
            http: HttpRequest::new(&options, None).v2(),
            cfg,
        })
    }

    pub fn prepare(&self, item: &Value) -> Result<Request, String> {
        let scope = Scope::bare("", &Value::Null).item(item, std::slice::from_ref(item), 0);
        self.http
            .build_request(
                &self.cfg,
                Method::GET,
                Duration::from_secs(self.cfg.timeout_secs.unwrap_or(30)),
                &scope,
                true,
            )
            .map_err(|_| "Invalid public Cache request".into())
    }

    /// Origin is static across a batch. Recheck DNS before any hits, and
    /// again with PublicOnlyResolver when the client opens a connection.
    pub async fn authorize(&self) -> Result<(), String> {
        let url = reqwest::Url::parse(&self.cfg.url).map_err(|_| "Invalid Cache URL")?;
        Self::authorize_url(&url).await
    }

    pub(super) async fn authorize_url(url: &reqwest::Url) -> Result<(), String> {
        let host = url
            .host_str()
            .ok_or("Missing Cache host")?
            .trim_matches(['[', ']']);
        let addrs = tokio::net::lookup_host((host, url.port_or_known_default().unwrap_or(443)))
            .await
            .map_err(|_| "Cannot verify Cache destination")?;
        Self::check_addresses(addrs.map(|addr| addr.ip()))
    }

    fn check_addresses(
        addresses: impl IntoIterator<Item = std::net::IpAddr>,
    ) -> Result<(), String> {
        let mut addresses = addresses.into_iter().peekable();
        if addresses.peek().is_none() || !addresses.all(is_public) {
            return Err("Cache requires a public destination".into());
        }
        Ok(())
    }

    pub async fn fetch(&self, request: Request) -> Result<LookupResult, String> {
        let start = Utc::now();
        let response = self
            .http
            .authenticated_client
            .execute(request)
            .await
            .map_err(|_| "Cache lookup failed")?;
        self.read_response(response, start).await
    }

    async fn read_response(
        &self,
        response: reqwest::Response,
        start: DateTime<Utc>,
    ) -> Result<LookupResult, String> {
        if response.status() != reqwest::StatusCode::OK {
            return Err(format!(
                "Cache lookup returned HTTP {}",
                response.status().as_u16()
            ));
        }
        let freshness = deadline(response.headers(), start, Utc::now());
        let mut budget = MAX_RESPONSE_BYTES;
        let parsed =
            HttpRequest::parse_response(&self.cfg, response, None, None, &mut budget, false)
                .await
                .map_err(|_| "Invalid or oversized Cache response")?;
        if !parsed.body.is_object() {
            return Err("Cache requires one JSON object".into());
        }
        Ok(LookupResult {
            body: parsed.body,
            freshness,
        })
    }
}

fn seconds(s: &str) -> Result<i64, &'static str> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err("invalid_freshness");
    }
    s.parse::<u32>()
        .map(i64::from)
        .map_err(|_| "invalid_freshness")
}

fn deadline(
    h: &HeaderMap,
    start: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Result<DateTime<Utc>, &'static str> {
    use chrono::Duration;
    if h.contains_key("vary") || h.contains_key("set-cookie") {
        return Err("vary_or_cookie");
    }
    let mut public = false;
    let mut age = None;
    let mut shared = None;
    for header in h.get_all("cache-control") {
        for part in header.to_str().map_err(|_| "invalid_freshness")?.split(',') {
            let directive = part.trim().to_ascii_lowercase();
            match directive.as_str() {
                "public" if !public => public = true,
                "must-revalidate" | "proxy-revalidate" | "immutable" | "no-transform" => {}
                "private" | "no-store" | "no-cache" => return Err("origin_policy"),
                _ => {
                    let (name, value) = directive.split_once('=').ok_or("invalid_freshness")?;
                    match name {
                        "max-age" if age.is_none() => age = Some(seconds(value)?),
                        "s-maxage" if shared.is_none() => shared = Some(seconds(value)?),
                        _ => return Err("invalid_freshness"),
                    }
                }
            }
        }
    }
    if !public {
        return Err("not_public");
    }
    let lifetime = age.ok_or("no_max_age")?.min(shared.unwrap_or(i64::MAX));
    let single = |name: &str| {
        let mut values = h.get_all(name).iter();
        let first = values
            .next()
            .map(|v| v.to_str().map_err(|_| "invalid_freshness"))
            .transpose()?;
        if values.next().is_some() {
            return Err("invalid_freshness");
        }
        Ok(first)
    };
    let elapsed = seconds(single("age")?.unwrap_or("0"))?;
    let date = single("date")?
        .map(DateTime::parse_from_rfc2822)
        .transpose()
        .map_err(|_| "invalid_freshness")?
        .map(|t| t.with_timezone(&Utc))
        .unwrap_or(start);
    let end = date.min(start - Duration::seconds(elapsed)) + Duration::seconds(lifetime);
    (end > now).then_some(end).ok_or("expired")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Node;

    #[tokio::test]
    async fn preserve_rechecks_only_verifiable_http_destinations() {
        let http = HttpRequest::new(
            &HttpOptions {
                deny_private_networks: true,
            },
            None,
        );
        for (url, allowed) in [
            ("https://1.1.1.1/items/{{ $json.sku }}", true),
            ("https://127.0.0.1/items/{{ $json.sku }}", false),
            ("https://{{ $json.host }}/items", false),
            ("{{ $json.url }}", false),
        ] {
            assert_eq!(
                http.allows_cached_output(&serde_json::json!({"url":url}))
                    .await,
                allowed
            );
        }
    }

    #[test]
    fn a_previous_public_answer_never_authorizes_a_changed_destination() {
        let public = std::net::IpAddr::from([1, 1, 1, 1]);
        let private = std::net::IpAddr::from([10, 0, 0, 1]);
        assert!(Lookup::check_addresses([public]).is_ok());
        assert!(Lookup::check_addresses([public, private]).is_err());
        assert!(Lookup::check_addresses([private]).is_err());
        assert!(Lookup::check_addresses([]).is_err());
    }

    #[tokio::test]
    async fn lookup_encodes_once_and_refuses_private_targets() {
        let mut cfg = serde_json::json!({"url":"https://catalog.example.org/product","responseFormat":"json",
            "query":[{"name":"tag","value":"literal"},{"name":"tag","value":"{{ $json.sku }}"}]});
        let item = serde_json::json!({"sku":"{{ $now }}&id=7"});
        let mut lookup = Lookup::new(&cfg).unwrap();
        let request = lookup.prepare(&item).unwrap();
        assert_eq!(
            request.url().query(),
            Some("tag=literal&tag=%7B%7B+%24now+%7D%7D%26id%3D7")
        );
        for url in [
            "https://127.0.0.1/",
            "https://[::1]/",
            "https://169.254.169.254/",
        ] {
            cfg["url"] = Value::from(url);
            assert!(Lookup::new(&cfg).is_err());
            lookup.cfg.url = url.into();
            assert!(lookup.prepare(&item).is_err());
            assert!(lookup.authorize().await.is_err());
        }
    }

    #[test]
    fn origin_freshness_is_a_ceiling() {
        let mut headers = HeaderMap::new();
        let start = Utc::now();
        for bad in [
            "private",
            "no-store, public, max-age=60",
            "public, max-age=0",
            "max-age=20",
            "public, max-age=60, max-age=20",
            "public, max-age=60, no-cache",
        ] {
            headers.insert("cache-control", bad.parse().unwrap());
            assert!(deadline(&headers, start, start).is_err());
        }
        headers.insert(
            "cache-control",
            "public, max-age=60, s-maxage=30".parse().unwrap(),
        );
        headers.insert("age", "8".parse().unwrap());
        assert_eq!(
            deadline(&headers, start, start),
            Ok(start + chrono::Duration::seconds(22))
        );
        headers.insert("vary", "*".parse().unwrap());
        assert!(deadline(&headers, start, start).is_err());
        headers.remove("vary");
        headers.insert("set-cookie", "s=private".parse().unwrap());
        assert!(deadline(&headers, start, start).is_err());
        headers.remove("set-cookie");
        headers.insert(
            "date",
            (start - chrono::Duration::minutes(1))
                .to_rfc2822()
                .parse()
                .unwrap(),
        );
        assert!(deadline(&headers, start, start).is_err());
        headers.remove("date");
        assert!(deadline(&headers, start, start + chrono::Duration::seconds(22)).is_err());
        headers.append("age", "8".parse().unwrap());
        assert!(deadline(&headers, start, start).is_err());
    }

    #[tokio::test]
    async fn only_objects_are_accepted_and_errors_omit_response_data() {
        let lookup = Lookup::new(&serde_json::json!({
            "url":"https://catalog.example.org/sensitive-path",
            "responseFormat":"json",
        }))
        .unwrap();
        for (status, data) in [
            (200, r#"[{"secret":"private"}]"#),
            (200, "null"),
            (200, "private"),
            (201, r#"{"secret":"private"}"#),
            (302, "private"),
            (500, "private"),
        ] {
            let response = axum::http::Response::builder()
                .status(status)
                .header("cache-control", "public, max-age=60")
                .header("x-secret", "sensitive-header")
                .body(reqwest::Body::from(data))
                .unwrap();
            let error = lookup
                .read_response(response.into(), Utc::now())
                .await
                .err()
                .unwrap();
            assert!(
                !error.contains("private") && !error.contains("sensitive"),
                "{error}"
            );
        }
        let response = axum::http::Response::builder()
            .header("cache-control", "public, max-age=60")
            .body(reqwest::Body::from(r#"{"price":12}"#))
            .unwrap();
        let result = lookup
            .read_response(response.into(), Utc::now())
            .await
            .unwrap();
        assert_eq!(result.body, serde_json::json!({"price":12}));
        assert!(result.freshness.is_ok());
    }
}
