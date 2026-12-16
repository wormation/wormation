use std::collections::{BTreeMap, HashSet};

use anyhow::{Result, ensure};
use reqwest::{Client, Method, Url, header};
use wormation_credentials::Resolved;
use wormation_nodes::{HttpOptions, apply_http_credential};

use super::host::{HttpRequest, HttpResponse};

const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone)]
pub struct Network {
    options: HttpOptions,
    client: Client,
    ranges: Vec<String>,
}

impl Network {
    pub fn new(options: HttpOptions) -> Self {
        let client = options.authenticated_client();
        Self {
            options,
            client,
            ranges: Vec::new(),
        }
    }

    pub fn scoped(ranges: Vec<String>) -> Self {
        let mut network = Self::new(HttpOptions {
            deny_private_networks: true,
        });
        network.ranges = ranges;
        network
    }

    pub async fn fetch(
        &self,
        hosts: &HashSet<String>,
        request: HttpRequest,
        credential: Option<&Resolved>,
    ) -> Result<HttpResponse, String> {
        let url = Url::parse(&request.url).map_err(|_| "invalid plugin HTTP URL")?;
        let host = url.host_str().ok_or("plugin HTTP URL needs a host")?;
        if !(hosts.contains(host) || hosts.contains("*"))
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err("plugin HTTP target is not allowed".into());
        }
        if request.headers.len() > 64
            || request
                .body
                .as_ref()
                .is_some_and(|body| body.len() > MAX_BODY_BYTES)
        {
            return Err("plugin HTTP request exceeds its size limit".into());
        }
        let method = Method::from_bytes(request.method.as_bytes())
            .map_err(|_| "invalid plugin HTTP method")?;
        if method == Method::CONNECT || method == Method::TRACE {
            return Err("plugin HTTP method is not allowed".into());
        }
        let scoped;
        let client = if !self.ranges.is_empty() && url.scheme() == "https" && url.port().is_none() {
            scoped = HttpOptions::plugin_client(&url, &self.ranges)?;
            &scoped
        } else if self.options.allows(&url) {
            &self.client
        } else if url.scheme() == "https" {
            return Err(HttpOptions::plugin_blocked(Some(&url)));
        } else {
            return Err("plugin HTTP target is not allowed".into());
        };
        let mut builder = client.request(method, url);
        for (key, value) in request.headers {
            let name = header::HeaderName::from_bytes(key.as_bytes())
                .map_err(|_| "invalid plugin HTTP header")?;
            if matches!(name.as_str(), "traceparent" | "tracestate" | "baggage") {
                continue;
            }
            if credential.is_some_and(|c| {
                name == header::AUTHORIZATION
                    || c.public
                        .get("header")
                        .is_some_and(|h| h.eq_ignore_ascii_case(name.as_str()))
            }) {
                return Err("plugin cannot override an authentication header".into());
            }
            if matches!(
                name.as_str(),
                "host"
                    | "proxy-authorization"
                    | "connection"
                    | "upgrade"
                    | "content-length"
                    | "transfer-encoding"
            ) {
                return Err("plugin HTTP header is not allowed".into());
            }
            builder = builder.header(name, value);
        }
        if let Some(body) = request.body {
            builder = builder.body(body);
        }
        let mut request = builder.build().map_err(|_| "invalid plugin HTTP request")?;
        let encoded = credential
            .map(|credential| apply_http_credential(&mut request, credential))
            .transpose()?;
        let mut response = wormation_observability::http_client::execute(client, request, true)
            .await
            .map_err(HttpOptions::plugin_error)?;
        let status = response.status().as_u16();
        let mut headers: Vec<_> = response
            .headers()
            .iter()
            .filter_map(|(name, value)| {
                Some((name.as_str().to_owned(), value.to_str().ok()?.to_owned()))
            })
            .collect();
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "could not read plugin HTTP response")?
        {
            if body.len() + chunk.len() > MAX_BODY_BYTES {
                return Err("plugin HTTP response exceeds 2 MiB".into());
            }
            body.extend_from_slice(&chunk);
        }
        if let (Some(credential), Some(encoded)) = (credential, encoded.as_ref()) {
            let redactor = credential.secrets.redactor(&[encoded.as_str()]);
            let text = std::str::from_utf8(&body)
                .map_err(|_| "authenticated plugin responses must be UTF-8")?;
            body = redactor.redact(text).into_bytes();
            if body.len() > MAX_BODY_BYTES {
                return Err("redacted plugin HTTP response exceeds 2 MiB".into());
            }
            for (name, value) in &mut headers {
                *name = redactor.redact(name);
                *value = redactor.redact(value);
            }
        }
        Ok(HttpResponse {
            status,
            headers,
            body,
        })
    }
}

pub fn parse_allowlist(value: &str) -> Result<BTreeMap<String, HashSet<String>>> {
    let mut config = BTreeMap::<String, HashSet<String>>::new();
    for entry in value
        .split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
    {
        let (kind, host) = entry
            .split_once('=')
            .ok_or_else(|| anyhow::anyhow!("expected kind=host in WORMATION_PLUGIN_HTTP_ALLOW"))?;
        let (kind, host) = (kind.trim(), host.trim().to_ascii_lowercase());
        ensure!(
            !kind.is_empty() && !host.is_empty() && !host.contains(['/', '@']),
            "invalid plugin HTTP allowlist entry"
        );
        config.entry(kind.to_owned()).or_default().insert(host);
    }
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use wormation_credentials::SecretFields;

    #[tokio::test]
    async fn plugin_strategies_map_fields_and_reject_header_conflicts() {
        use serde_json::json;
        for (auth, name, expected) in [
            (
                json!({"kind":"bearer","token":"key"}),
                "Authorization",
                "Bearer secret",
            ),
            (
                json!({"kind":"header","name":"X-Api-Key","value":"key"}),
                "X-Api-Key",
                "secret",
            ),
            (
                json!({"kind":"basic","username":"user","password":"key"}),
                "Authorization",
                "Basic YWxpY2U6c2VjcmV0",
            ),
        ] {
            let mut fields = vec![json!({"name":"key","label":"Access key","secret":true})];
            let mut input = BTreeMap::from([("key".into(), "secret".into())]);
            if auth["kind"] == "basic" {
                fields.push(json!({"name":"user","label":"User","secret":false}));
                input.insert("user".into(), "alice".into());
            }
            let d:wormation_credentials::plugin::Definition=serde_json::from_value(json!({
                "id":"account","label":"Acme","origin":"https://api.example.org","auth":auth,"fields":fields
            })).unwrap();
            d.validate(&["api.example.org".into()].into(), false)
                .unwrap();
            let hosts = ["api.example.org".to_owned()];
            let origin = d.origin.clone().unwrap();
            let (public, secrets) = d
                .split(
                    input,
                    true,
                    &Default::default(),
                    wormation_credentials::plugin::Destinations::hosts(&hosts),
                )
                .unwrap();
            assert!(!public.contains_key("key"));
            let c = d
                .http(
                    &Resolved {
                        kind: "plugin:example".into(),
                        public,
                        secrets,
                    },
                    wormation_credentials::plugin::Destinations::hosts(&hosts),
                )
                .unwrap();
            let mut req = Client::new().get(&origin).build().unwrap();
            let encoded = apply_http_credential(&mut req, &c).unwrap();
            assert_eq!(req.headers()[name], expected);
            assert!(
                !c.secrets
                    .redactor(&[&encoded])
                    .redact(expected)
                    .contains(expected)
            );
            let result = Network::new(HttpOptions::default())
                .fetch(
                    &["api.example.org".into()].into(),
                    HttpRequest {
                        method: "GET".into(),
                        url: origin,
                        headers: vec![(name.to_lowercase(), "replace".into())],
                        body: None,
                    },
                    Some(&c),
                )
                .await;
            assert_eq!(
                result.err().as_deref(),
                Some("plugin cannot override an authentication header")
            );
        }
    }

    #[tokio::test]
    async fn applies_credentials_only_at_their_origin_and_redacts_reflections() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut client, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                assert!(request.len() < 4096);
                request.push(client.read_u8().await.unwrap());
            }
            assert!(
                String::from_utf8(request)
                    .unwrap()
                    .contains("authorization: Bearer fixture-secret")
            );
            client.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 14\r\nX-Reflected: fixture-secret\r\nConnection: close\r\n\r\nfixture-secret",
            ).await.unwrap();
        });
        let credential = Resolved {
            kind: "httpBearer".into(),
            public: BTreeMap::from([("origin".into(), origin.clone())]),
            secrets: SecretFields::from_strings(BTreeMap::from([(
                "token".into(),
                "fixture-secret".into(),
            )])),
        };
        let make = |url: String| HttpRequest {
            method: "GET".into(),
            url,
            headers: vec![],
            body: None,
        };
        let hosts = HashSet::from(["127.0.0.1".into()]);
        let network = Network::new(HttpOptions::default());
        let response = network
            .fetch(&hosts, make(format!("{origin}/")), Some(&credential))
            .await
            .unwrap();
        assert!(
            !String::from_utf8(response.body)
                .unwrap()
                .contains("fixture-secret")
        );
        assert!(
            response
                .headers
                .iter()
                .all(|(_, value)| !value.contains("fixture-secret"))
        );
        assert_eq!(
            network
                .fetch(
                    &hosts,
                    make("http://127.0.0.1:1/".into()),
                    Some(&credential)
                )
                .await
                .err()
                .unwrap(),
            "authenticated requests must use the credential's exact origin",
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn other_approved_hosts_receive_only_unauthenticated_requests() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (mut client, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                assert!(request.len() < 4096);
                request.push(client.read_u8().await.unwrap());
            }
            let request = String::from_utf8(request).unwrap().to_ascii_lowercase();
            assert!(request.starts_with("get / http/1.1\r\n"));
            assert!(!request.contains("authorization"));
            client
                .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
        });
        // Both hosts are approved; the credential belongs to the first only.
        let hosts = HashSet::from(["shop.example".into(), "127.0.0.1".into()]);
        let credential = Resolved {
            kind: "plugin:shop".into(),
            public: BTreeMap::from([("origin".into(), "https://shop.example".into())]),
            secrets: SecretFields::from_strings(BTreeMap::from([(
                "token".into(),
                "fixture-secret".into(),
            )])),
        };
        let make = || HttpRequest {
            method: "GET".into(),
            url: format!("http://127.0.0.1:{port}/"),
            headers: vec![],
            body: None,
        };
        let network = Network::new(HttpOptions::default());
        assert_eq!(
            network
                .fetch(&hosts, make(), Some(&credential))
                .await
                .err()
                .unwrap(),
            "authenticated requests must use the credential's exact origin",
        );
        let restricted = Network::new(HttpOptions {
            deny_private_networks: true,
        });
        assert_eq!(
            restricted.fetch(&hosts, make(), None).await.err().unwrap(),
            "plugin HTTP target is not allowed"
        );
        assert_eq!(
            network
                .fetch(&HashSet::new(), make(), None)
                .await
                .err()
                .unwrap(),
            "plugin HTTP target is not allowed"
        );
        let response = network.fetch(&hosts, make(), None).await.unwrap();
        assert_eq!(response.status, 204);
        server.await.unwrap();
    }
}
