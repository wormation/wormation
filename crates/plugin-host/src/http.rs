use std::collections::{BTreeMap, HashSet};

use anyhow::{Result, ensure};
use reqwest::{Client, Method, Url, header};
use wormation_credentials::Resolved;
use wormation_nodes::{HttpOptions, apply_http_credential};

use super::host::{HttpRequest, HttpResponse};

const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;

fn within_base(url: &Url, base: &str) -> bool {
    let Some(rest) = url.path().strip_prefix(base) else {
        return false;
    };
    // Reject ambiguous separators and traversal after proxy decoding.
    let path = rest.to_ascii_lowercase();
    (rest.is_empty() || rest.starts_with('/'))
        && !["%2f", "%5c", "%2e", "%25", "%00", ";", "%3b"]
            .iter()
            .any(|token| path.contains(token))
}

#[derive(Clone)]
pub struct Network {
    options: HttpOptions,
    client: Client,
    ranges: Vec<String>,
    tenant_scoped: bool,
    body_limit: usize,
}

pub(super) struct Prepared {
    client: Client,
    request: reqwest::Request,
    encoded: Option<zeroize::Zeroizing<String>>,
    new_upload: bool,
}

impl Network {
    pub fn new(options: HttpOptions) -> Self {
        let client = options.authenticated_client();
        Self {
            options,
            client,
            ranges: Vec::new(),
            tenant_scoped: false,
            body_limit: MAX_BODY_BYTES,
        }
    }

    pub(super) fn allow_large_bodies(&mut self) {
        self.body_limit = 10 * 1024 * 1024;
    }

    pub fn scoped(ranges: Vec<String>) -> Self {
        let mut network = Self::new(HttpOptions {
            deny_private_networks: true,
        });
        network.ranges = ranges;
        network.tenant_scoped = true;
        network
    }

    #[cfg(test)]
    pub async fn fetch(
        &self,
        hosts: &HashSet<String>,
        request: HttpRequest,
        credential: Option<&Resolved>,
    ) -> Result<HttpResponse, String> {
        self.fetch_limited(hosts, request, credential, None).await
    }

    pub async fn fetch_limited(
        &self,
        hosts: &HashSet<String>,
        request: HttpRequest,
        credential: Option<&Resolved>,
        limit: Option<usize>,
    ) -> Result<HttpResponse, String> {
        let (response, encoded) = self.send(hosts, request, credential, None).await?;
        let limit = limit.unwrap_or(MAX_BODY_BYTES).min(self.body_limit);
        Self::read_response(response, credential, encoded, Some(limit)).await
    }

    pub(super) async fn send(
        &self,
        hosts: &HashSet<String>,
        request: HttpRequest,
        credential: Option<&Resolved>,
        upload: Option<super::transfer::Upload>,
    ) -> Result<(reqwest::Response, Option<zeroize::Zeroizing<String>>), String> {
        Self::dispatch(self.prepare(hosts, request, credential, upload)?).await
    }

    /// Validate the complete request before committing a protected dispatch intent.
    pub(super) fn prepare(
        &self,
        hosts: &HashSet<String>,
        request: HttpRequest,
        credential: Option<&Resolved>,
        upload: Option<super::transfer::Upload>,
    ) -> Result<Prepared, String> {
        let url = Url::parse(&request.url).map_err(|_| "invalid plugin HTTP URL")?;
        let host = url.host_str().ok_or("plugin HTTP URL needs a host")?;
        let approved = if self.tenant_scoped {
            url.scheme() == "https"
                && url.port() != Some(0)
                && hosts.contains(
                    url.origin()
                        .ascii_serialization()
                        .trim_start_matches("https://"),
                )
        } else {
            hosts.contains(host) || hosts.contains("*")
        };
        if !approved || !url.username().is_empty() || url.password().is_some() {
            return Err("plugin HTTP target is not allowed".into());
        }
        if let Some(base) = credential.and_then(|c| {
            c.public
                .get(wormation_credentials::plugin::SERVICE_PATH_FIELD)
        }) && !within_base(&url, base)
        {
            return Err("plugin request outside credential service path".into());
        }
        if request.headers.len() > 64
            || request
                .body
                .as_ref()
                .is_some_and(|body| body.len() > self.body_limit)
        {
            return Err("plugin HTTP request exceeds its size limit".into());
        }
        let method = Method::from_bytes(request.method.as_bytes())
            .map_err(|_| "invalid plugin HTTP method")?;
        if method == Method::CONNECT || method == Method::TRACE {
            return Err("plugin HTTP method is not allowed".into());
        }
        let scoped;
        let client = if self.tenant_scoped && !self.ranges.is_empty() {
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
                    || (c.kind == "gitlabApi" && name == "private-token")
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
        let new_upload = upload.as_ref().is_some_and(|body| body.grant.is_some());
        if let Some(upload) = upload {
            builder = builder
                .header(header::CONTENT_TYPE, upload.content_type)
                .header(header::CONTENT_LENGTH, upload.length)
                .body(upload.body);
        } else if let Some(body) = request.body {
            builder = builder.body(body);
        }
        let mut request = builder.build().map_err(|_| "invalid plugin HTTP request")?;
        let encoded = credential
            .map(|credential| apply_http_credential(&mut request, credential))
            .transpose()?;
        Ok(Prepared {
            client: client.clone(),
            request,
            encoded,
            new_upload,
        })
    }

    pub(super) async fn dispatch(
        Prepared {
            client,
            request,
            encoded,
            new_upload,
        }: Prepared,
    ) -> Result<(reqwest::Response, Option<zeroize::Zeroizing<String>>), String> {
        let client = &client;
        #[cfg(test)]
        let mut request = request;
        // The private pilot uses a short-lived CA, never the system trust
        // store. Keep the production destination and range checks above.
        #[cfg(test)]
        let fixture = super::pilots::tls_client(request.url_mut());
        #[cfg(test)]
        let client = fixture.as_ref().unwrap_or(client);
        #[cfg(test)]
        if matches!(
            request.url().host_str(),
            Some("scoped.example" | "git.example" | "choices.example")
        ) {
            return Ok((super::pilots::scoped_request(request).await?, encoded));
        }
        #[cfg(test)]
        if let Some(response) = super::pilots::intercept(&request) {
            return Ok((response?, encoded));
        }
        let response = wormation_observability::http_client::execute(client, request, true)
            .await
            .map_err(|error| {
                if new_upload {
                    "upload outcome unknown; check destination before retrying".to_owned()
                } else {
                    HttpOptions::plugin_error(error)
                }
            })?;
        Ok((response, encoded))
    }

    pub(super) async fn read_response(
        mut response: reqwest::Response,
        credential: Option<&Resolved>,
        encoded: Option<zeroize::Zeroizing<String>>,
        limit: Option<usize>,
    ) -> Result<HttpResponse, String> {
        let limit = limit.unwrap_or(MAX_BODY_BYTES).min(10 * 1024 * 1024);
        let status = response.status().as_u16();
        if limit == 0 {
            return Ok(HttpResponse {
                status,
                headers: vec![],
                body: vec![],
            });
        }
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
            if body.len() + chunk.len() > limit {
                return Err(if limit == MAX_BODY_BYTES {
                    "plugin HTTP response exceeds 2 MiB"
                } else {
                    "plugin HTTP response exceeds requested limit"
                }
                .into());
            }
            body.extend_from_slice(&chunk);
        }
        if let (Some(credential), Some(encoded)) = (credential, encoded.as_ref()) {
            let redactor = credential
                .secrets
                .redactor(&encoded.split('\n').collect::<Vec<_>>());
            let text = std::str::from_utf8(&body)
                .map_err(|_| "authenticated plugin responses must be UTF-8")?;
            body = redactor.redact(text).into_bytes();
            if body.len() > limit {
                return Err("redacted plugin HTTP response exceeds the byte limit".into());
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

impl Prepared {
    /// Only called after a closed federation profile has reconstructed and
    /// matched the target, actor and body. Never available through WIT.
    pub(super) fn sign_forgejo(&mut self, auth: &Resolved) -> Result<()> {
        use super::protected::DENIED;
        use base64::{Engine, engine::general_purpose::STANDARD};
        use ring::{
            rand::SystemRandom,
            signature::{RSA_PKCS1_SHA256, RsaKeyPair},
        };
        use sha2::{Digest, Sha256};
        use zeroize::Zeroizing;
        let req = &mut self.request;
        let url = req.url();
        ensure!(
            auth.kind == "forgejoActor"
                && url.scheme() == "https"
                && url.query().is_none()
                && url.path().contains("/api/v1/activitypub/")
                && matches!(*req.method(), Method::GET | Method::POST),
            DENIED
        );
        let actor = auth
            .public
            .get("actor")
            .ok_or_else(|| anyhow::anyhow!(DENIED))?;
        let encoded = auth
            .secrets
            .get("privateKey")
            .ok_or_else(|| anyhow::anyhow!(DENIED))?;
        let der = Zeroizing::new(
            STANDARD
                .decode(encoded)
                .map_err(|_| anyhow::anyhow!(DENIED))?,
        );
        let key = RsaKeyPair::from_pkcs8(&der).map_err(|_| anyhow::anyhow!(DENIED))?;
        let host = url
            .origin()
            .ascii_serialization()
            .trim_start_matches("https://")
            .to_owned();
        let date = chrono::Utc::now()
            .format("%a, %d %b %Y %H:%M:%S GMT")
            .to_string();
        let mut message = format!(
            "(request-target): {} {}\ndate: {date}\nhost: {host}",
            req.method().as_str().to_ascii_lowercase(),
            url.path()
        );
        let mut names = "(request-target) date host";
        if req.method() == Method::POST {
            let body = req
                .body()
                .and_then(reqwest::Body::as_bytes)
                .ok_or_else(|| anyhow::anyhow!(DENIED))?;
            let digest = format!("SHA-256={}", STANDARD.encode(Sha256::digest(body)));
            message.push_str(&format!("\ndigest: {digest}"));
            names = "(request-target) date host digest";
            req.headers_mut().insert("digest", digest.parse()?);
        }
        let mut sig = Zeroizing::new(vec![0; key.public().modulus_len()]);
        key.sign(
            &RSA_PKCS1_SHA256,
            &SystemRandom::new(),
            message.as_bytes(),
            &mut sig,
        )
        .map_err(|_| anyhow::anyhow!(DENIED))?;
        let mut signature = Zeroizing::new(format!(
            "keyId=\"{actor}#main-key\",algorithm=\"rsa-sha256\",headers=\"{names}\",signature=\""
        ));
        STANDARD.encode_string(&*sig, &mut signature);
        signature.push('"');
        let mut header = header::HeaderValue::from_str(&signature)?;
        header.set_sensitive(true);
        req.headers_mut().insert("signature", header);
        req.headers_mut().insert(header::DATE, date.parse()?);
        req.headers_mut().insert(header::HOST, host.parse()?);
        Ok(())
    }

    pub(super) fn runner(&mut self, auth: &Resolved) -> Result<()> {
        ensure!(
            auth.kind == "forgejoRunner"
                && self
                    .request
                    .url()
                    .path()
                    .ends_with("/api/actions/runner.v1.RunnerService/Declare"),
            "invalid runner action"
        );
        for (field, header) in [("uuid", "x-runner-uuid"), ("token", "x-runner-token")] {
            let mut value = header::HeaderValue::from_str(
                auth.secrets
                    .get(field)
                    .ok_or_else(|| anyhow::anyhow!("missing runner field"))?,
            )?;
            value.set_sensitive(true);
            self.request.headers_mut().insert(header, value);
        }
        self.request.headers_mut().insert(
            "connect-protocol-version",
            header::HeaderValue::from_static("1"),
        );
        Ok(())
    }
    pub(super) fn introspect(&mut self, auth: &Resolved) -> Result<()> {
        use base64::{Engine, engine::general_purpose::STANDARD};
        use zeroize::Zeroizing;
        ensure!(
            auth.kind == "forgejoOAuthClient"
                && self
                    .request
                    .url()
                    .path()
                    .ends_with("/login/oauth/introspect"),
            "invalid OAuth client action"
        );
        let id = auth
            .secrets
            .get("clientId")
            .ok_or_else(|| anyhow::anyhow!("missing client ID"))?;
        let secret = auth
            .secrets
            .get("clientSecret")
            .ok_or_else(|| anyhow::anyhow!("missing client secret"))?;
        let raw = Zeroizing::new(format!("{id}:{secret}"));
        let mut encoded = Zeroizing::new(String::from("Basic "));
        STANDARD.encode_string(raw.as_bytes(), &mut encoded);
        let mut value = header::HeaderValue::from_str(&encoded)?;
        value.set_sensitive(true);
        self.request
            .headers_mut()
            .insert(header::AUTHORIZATION, value);
        Ok(())
    }

    pub(super) fn enroll(&mut self) -> Result<()> {
        ensure!(
            self.request
                .url()
                .path()
                .ends_with("/api/actions/runner.v1.RunnerService/Register"),
            "invalid runner registration"
        );
        self.request.headers_mut().insert(
            "connect-protocol-version",
            header::HeaderValue::from_static("1"),
        );
        Ok(())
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

    #[test]
    fn service_paths_are_segment_boundaries() {
        let allowed = |path: &str| {
            within_base(
                &Url::parse(&format!("https://example.org{path}")).unwrap(),
                "/shop",
            )
        };
        for path in ["/shop", "/shop/products?q=other", "/shop/a%20b"] {
            assert!(allowed(path), "{path}");
        }
        for path in [
            "/shop2",
            "/shop/../other",
            "/shop/%2e%2E/other",
            "/shop/a%2F..",
            "/shop/%252e%252e",
            "/shop/..;x/private",
        ] {
            assert!(!allowed(path), "{path}");
        }
    }

    #[tokio::test]
    async fn secret_paths_are_fixed_posts_and_never_returned_to_guests() {
        use serde_json::json;
        use wormation_credentials::plugin::{Definition, Destinations};
        let client = reqwest::Client::new();
        let hosts = ["api.example.org".into()];
        for (auth, input, path, expected) in [
            (
                json!({"kind":"secret_path","prefix":"bot","token":"key","path":"/sendMessage"}),
                "SENTINEL_TOKEN",
                "/sendMessage",
                "/botSENTINEL_TOKEN/sendMessage",
            ),
            (
                json!({"kind":"webhook","paths":["/api/webhooks"],"url":"key","query":"wait=true"}),
                "https://api.example.org/api/webhooks/123/SENTINEL_TOKEN",
                "/",
                "/api/webhooks/123/SENTINEL_TOKEN?wait=true",
            ),
        ] {
            let d:Definition=serde_json::from_value(json!({"id":"account","label":"Test",
                "origin":"https://api.example.org","auth":auth,"fields":[{"name":"key","label":"Key","secret":true}]})).unwrap();
            d.validate(&hosts.iter().cloned().collect(), false).unwrap();
            let source = |value: &str| Resolved {
                kind: "plugin:test".into(),
                public: Default::default(),
                secrets: SecretFields::from_strings([("key".into(), value.into())].into()),
            };
            assert!(
                !d.projection(&source(input), "https://api.example.org")
                    .to_string()
                    .contains("SENTINEL")
            );
            let grant = Destinations::hosts(&hosts);
            let credential = d.http(&source(input), grant).unwrap();
            let url = format!("https://api.example.org{path}");
            for builder in [
                client.get(&url),
                client.post(format!("https://other.example{path}")),
                client.post(format!("{url}?override=true")),
                client.post("https://api.example.org/other"),
                client.post(&url).header("X-HTTP-Method-Override", "GET"),
            ] {
                let mut req = builder.build().unwrap();
                let err = apply_http_credential(&mut req, &credential).unwrap_err();
                assert!(!err.contains("SENTINEL") && !req.url().as_str().contains("SENTINEL"));
            }
            let mut req = client.post(url).build().unwrap();
            let encoded = apply_http_credential(&mut req, &credential).unwrap();
            assert_eq!(
                req.url().as_str(),
                format!("https://api.example.org{expected}")
            );
            let response = ::http::Response::builder()
                .header("Location", req.url().as_str())
                .body(format!("{input} SENTINEL_TOKEN"))
                .unwrap();
            let reply =
                Network::read_response(response.into(), Some(&credential), Some(encoded), None)
                    .await
                    .unwrap();
            assert!(!String::from_utf8(reply.body).unwrap().contains("SENTINEL"));
            assert!(reply.headers.iter().all(|(_, v)| !v.contains("SENTINEL")));
            if auth["kind"] == "webhook" {
                for bad in [
                    "https://other.example/api/webhooks/123/abc",
                    "https://api.example.org/api/webhooks/123/../abc",
                    "https://api.example.org/api/webhooks/1/abc?override=true",
                ] {
                    assert!(d.http(&source(bad), grant).is_err());
                }
            }
        }
    }

    #[tokio::test]
    async fn oauth1_signs_only_the_connection_and_hides_reflections() {
        let credential = Resolved {
            kind: wormation_credentials::plugin::OAUTH1.into(),
            public: [
                ("origin", "https://shop.example.org"),
                ("service_path", "/sub"),
                ("consumerKey", "ck"),
                ("signatureMethod", "HMAC-SHA256"),
            ]
            .map(|(k, v)| (k.into(), v.into()))
            .into(),
            secrets: SecretFields::from_strings(
                [
                    ("consumerSecret", "SENTINEL-1"),
                    ("token", "SENTINEL/2"),
                    ("tokenSecret", "SENTINEL-3"),
                ]
                .map(|(k, v)| (k.into(), v.into()))
                .into(),
            ),
        };
        let network = Network::new(HttpOptions::default());
        let hosts = ["shop.example.org".into(), "other.example.org".into()].into();
        let prepare = |url: &str, headers: Vec<(String, String)>| {
            let request = HttpRequest {
                method: "GET".into(),
                url: url.into(),
                headers,
                body: None,
            };
            network.prepare(&hosts, request, Some(&credential), None)
        };
        for url in [
            "https://other.example.org/sub/x",
            "https://shop.example.org/x",
            "https://shop.example.org/subother",
            "https://shop.example.org/sub/x?oauth_nonce=1",
        ] {
            assert!(prepare(url, vec![]).is_err(), "{url}");
        }
        let url = "https://shop.example.org/sub/x";
        assert!(prepare(url, vec![("Authorization".into(), "x".into())]).is_err());
        let ready = prepare(url, vec![]).ok().unwrap();
        let header = ready.request.headers()["authorization"]
            .to_str()
            .unwrap()
            .to_owned();
        let encoded = ready.encoded.unwrap();
        let signature = encoded.split('\n').next().unwrap().to_owned();
        assert!(header.contains("SENTINEL%2F2"));
        let response = ::http::Response::builder()
            .header("X-Echo", &header)
            .body(format!(
                "{header} {signature} SENTINEL-1 SENTINEL/2 SENTINEL-3"
            ))
            .unwrap();
        let reply = Network::read_response(response.into(), Some(&credential), Some(encoded), None)
            .await
            .unwrap();
        let text = format!(
            "{:?} {}",
            reply.headers,
            String::from_utf8(reply.body).unwrap()
        );
        assert!(
            !text.contains("SENTINEL") && !text.contains(&signature),
            "{text}"
        );
        assert!(text.contains("oauth_signature=") && text.contains("[redacted]"));
    }

    #[tokio::test]
    async fn forge_credentials_reject_header_override_and_wrong_api_root() {
        let credential = Resolved {
            kind: "gitlabApi".into(),
            public: [("baseUrl".into(), "https://git.example.org/team".into())].into(),
            secrets: SecretFields::from_strings([("token".into(), "fixture-secret".into())].into()),
        };
        let network = Network::new(HttpOptions::default());
        let hosts = ["git.example.org".into()].into();
        let request = |path: &str, headers| HttpRequest {
            method: "GET".into(),
            url: format!("https://git.example.org/{path}"),
            headers,
            body: None,
        };
        let forged = request(
            "team/api/v4/projects",
            vec![("Private-Token".into(), "other".into())],
        );
        assert_eq!(
            network
                .fetch(&hosts, forged, Some(&credential))
                .await
                .unwrap_err(),
            "plugin cannot override an authentication header"
        );
        let wrong = request("other/api/v4/projects", vec![]);
        assert_eq!(
            network
                .fetch(&hosts, wrong, Some(&credential))
                .await
                .unwrap_err(),
            "use the API base URL configured in this credential"
        );
    }

    #[tokio::test]
    async fn plugin_strategies_map_fields_and_reject_header_conflicts() {
        use serde_json::json;
        for (auth, name, expected) in [
            (
                json!({"kind":"header","name":"Authorization","value":"key"}),
                "Authorization",
                "secret",
            ),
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
                json!({"kind":"header","name":"xc-token","value":"key"}),
                "Xc-Token",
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
    async fn private_port_requires_both_exact_authority_and_network_grant() {
        let make = || HttpRequest {
            method: "GET".into(),
            url: "https://10.2.3.4:8123/api".into(),
            headers: vec![],
            body: None,
        };
        let scoped = Network::scoped(vec!["10.2.3.4/32".into()]);
        for wrong in ["10.2.3.4", "10.2.3.4:8124"] {
            assert_eq!(
                scoped
                    .fetch(&HashSet::from([wrong.into()]), make(), None)
                    .await
                    .unwrap_err(),
                "plugin HTTP target is not allowed"
            );
        }
        let hosts = HashSet::from(["10.2.3.4:8123".into()]);
        let denied = Network::scoped(vec![]);
        assert!(
            denied
                .fetch(&hosts, make(), None)
                .await
                .unwrap_err()
                .starts_with(HttpOptions::PLUGIN_DENIAL)
        );
        // Stop at header validation after the scoped client has accepted the URL.
        let mut allowed = make();
        allowed
            .headers
            .push(("Host".into(), "wrong.example".into()));
        assert_eq!(
            scoped.fetch(&hosts, allowed, None).await.unwrap_err(),
            "plugin HTTP header is not allowed"
        );
    }

    #[tokio::test]
    async fn status_only_and_bounded_response_do_not_retry_writes() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            for _ in 0..3 {
                let (mut client, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    assert!(request.len() < 4096);
                    request.push(client.read_u8().await.unwrap());
                }
                assert!(request.starts_with(b"POST / HTTP/1.1"));
                client.write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 4\r\nConnection: close\r\n\r\ntest").await.unwrap();
            }
        });
        let network = Network::new(HttpOptions::default());
        let hosts = HashSet::from(["127.0.0.1".into()]);
        let make = || HttpRequest {
            method: "POST".into(),
            url: format!("http://127.0.0.1:{port}/"),
            headers: vec![],
            body: None,
        };
        let ack = network
            .fetch_limited(&hosts, make(), None, Some(0))
            .await
            .unwrap();
        assert_eq!(ack.status, 202);
        assert!(ack.headers.is_empty() && ack.body.is_empty());
        let reply = network
            .fetch_limited(&hosts, make(), None, Some(4))
            .await
            .unwrap();
        assert_eq!(reply.body, b"test");
        let error = network
            .fetch_limited(&hosts, make(), None, Some(3))
            .await
            .unwrap_err();
        assert!(error.contains("requested limit"));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn larger_response_budget_requires_host_opt_in() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut client, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    assert!(request.len() < 4096);
                    request.push(client.read_u8().await.unwrap());
                }
                let size = MAX_BODY_BYTES + 1;
                client
                    .write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {size}\r\nConnection: close\r\n\r\n"
                        )
                        .as_bytes(),
                    )
                    .await
                    .unwrap();
                client.write_all(&vec![0; size]).await.unwrap();
            }
        });
        let hosts = HashSet::from(["127.0.0.1".into()]);
        let mut network = Network::new(HttpOptions::default());
        for enabled in [false, true] {
            if enabled {
                network.allow_large_bodies();
            }
            let request = HttpRequest {
                method: "GET".into(),
                url: format!("http://{addr}/"),
                headers: vec![],
                body: None,
            };
            let result = network
                .fetch_limited(&hosts, request, None, Some(usize::MAX))
                .await;
            if enabled {
                assert_eq!(result.unwrap().body.len(), MAX_BODY_BYTES + 1);
            } else {
                assert!(result.unwrap_err().contains("2 MiB"));
            }
        }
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
