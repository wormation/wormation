use crate::credential_resolver::Resolver;
use reqwest::{Client, StatusCode, header::HeaderValue};
use std::collections::BTreeMap;
use wormation_credentials::{Address, ResolveError, SecretFields, external::vault_path};
use wormation_db::secret_managers::{self, Approved, Binding, Bindings, ConnectLocator, Probe};
use wormation_nodes::HttpOptions;
use zeroize::Zeroizing;

pub fn approved(ids: Approved) -> Bindings {
    ids.into_iter()
        .map(|(field, id)| (field, Binding::Approved(id)))
        .collect()
}
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Item {
    Kv(String),
    Connect(String, String),
}

fn locator(
    path: String,
    key: String,
    connect: Option<ConnectLocator>,
) -> Result<(Item, String), ResolveError> {
    match connect {
        Some(c) if c.valid() && path.is_empty() && key.is_empty() => {
            Ok((Item::Connect(c.vault_id, c.item_id), c.field_id))
        }
        None if wormation_app::secret_managers::validate_path(&path, &key).is_ok() => {
            Ok((Item::Kv(path), key))
        }
        _ => Err(ResolveError::ExternalInvalid),
    }
}

impl Resolver<'_> {
    pub async fn managed(&self, fields: Bindings) -> Result<SecretFields, ResolveError> {
        let mut grouped = BTreeMap::<_, BTreeMap<Item, Vec<(String, String)>>>::new();
        for (field, binding) in fields {
            let (id, path, key, connect) = match binding {
                Binding::Approved(id) => {
                    let r = secret_managers::lookup(self.pool, self.tenant, id)
                        .await
                        .map_err(|_| ResolveError::ExternalDenied)?;
                    (
                        r.manager_id,
                        r.path.unwrap_or_default(),
                        r.field_key.unwrap_or_default(),
                        r.connect_locator.map(|v| v.0),
                    )
                }
                Binding::Connect {
                    manager_id,
                    connect,
                    ..
                } => (manager_id, String::new(), String::new(), Some(connect)),
                Binding::Draft {
                    manager_id,
                    path,
                    key,
                    ..
                } => (manager_id, path, key, None),
            };
            let (path, key) = locator(path, key, connect)?;
            grouped
                .entry(id)
                .or_default()
                .entry(path)
                .or_default()
                .push((field, key));
        }
        let mut pending = Vec::new();
        for (id, paths) in grouped {
            let c = secret_managers::get(self.pool, self.tenant, id)
                .await
                .map_err(|_| ResolveError::Load)?
                .ok_or(ResolveError::ExternalDenied)?;
            let key = self.key.ok_or(ResolveError::Unavailable)?;
            if key.public().id() != c.key_id {
                return Err(ResolveError::KeyMismatch);
            }
            let auth = key
                .open_fields(
                    Address {
                        tenant: self.tenant,
                        credential: id,
                    },
                    &c.sealed_fields.0,
                )
                .map_err(|_| ResolveError::Invalid)?;
            let m = c.config;
            let provider = Provider::new(&m.provider, &m.origin, &m.mount, &m.auth_mount, &auth)
                .map_err(|_| ResolveError::ExternalDenied)?;
            if !paths.keys().all(|item| provider.accepts(item)) {
                return Err(ResolveError::ExternalInvalid);
            }
            pending.push((provider, auth, paths));
        }
        let mut values = BTreeMap::new();
        for (provider, auth, paths) in pending {
            let token = provider
                .login(&auth)
                .await
                .map_err(|_| ResolveError::ExternalUnavailable)?;
            for (path, keys) in paths {
                let data = provider
                    .read(&token, &path)
                    .await
                    .map_err(|_| ResolveError::ExternalUnavailable)?;
                for (field, key) in keys {
                    values.insert(
                        field,
                        provider
                            .value(&data, &key)
                            .map_err(|_| ResolveError::ExternalInvalid)?
                            .to_owned(),
                    );
                }
            }
        }
        Ok(SecretFields::from_strings(values))
    }
}

enum Provider {
    Kv(Vault),
    Connect {
        client: Client,
        origin: String,
        bearer: HeaderValue,
    },
}

impl Provider {
    fn new(
        provider: &str,
        origin: &str,
        mount: &str,
        auth_mount: &str,
        auth: &SecretFields,
    ) -> Result<Self, &'static str> {
        let secret = auth
            .get("secret")
            .filter(|v| !v.trim().is_empty())
            .ok_or("Missing login")?;
        match provider {
            "openbao" | "vault" => {
                if auth_mount.is_empty() {
                    HeaderValue::from_str(secret).map_err(|_| "Invalid token")?;
                } else if auth.get("role").is_none_or(|v| v.trim().is_empty()) {
                    return Err("Missing Role ID");
                }
                Vault::new(origin, mount, auth_mount).map(Self::Kv)
            }
            "onepassword" if mount.is_empty() && auth_mount.is_empty() => {
                let mut bearer = HeaderValue::from_str(&format!("Bearer {secret}"))
                    .map_err(|_| "Invalid token")?;
                bearer.set_sensitive(true);
                Ok(Self::Connect {
                    client: client(origin)?,
                    origin: origin.into(),
                    bearer,
                })
            }
            _ => Err("Invalid secret manager provider or authentication"),
        }
    }

    fn accepts(&self, item: &Item) -> bool {
        matches!(
            (self, item),
            (Self::Kv(_), Item::Kv(_)) | (Self::Connect { .. }, Item::Connect(..))
        )
    }

    async fn login(&self, auth: &SecretFields) -> Result<HeaderValue, &'static str> {
        match self {
            Self::Kv(vault) => vault.login(auth).await,
            Self::Connect { bearer, .. } => Ok(bearer.clone()),
        }
    }

    async fn read(
        &self,
        token: &HeaderValue,
        item: &Item,
    ) -> Result<serde_json::Value, &'static str> {
        match (self, item) {
            (Self::Kv(vault), Item::Kv(path)) => vault.read(token, path).await,
            (Self::Connect { client, origin, .. }, Item::Connect(vault, item)) => {
                response(
                    client
                        .get(format!("{origin}/v1/vaults/{vault}/items/{item}"))
                        .header(reqwest::header::AUTHORIZATION, token),
                    "Access denied. Check the Connect token and vault grants.",
                    "Vault or item not found. Check the IDs and Connect sync.",
                )
                .await
            }
            _ => Err("Invalid secret selector"),
        }
    }

    fn value<'a>(&self, data: &'a serde_json::Value, key: &str) -> Result<&'a str, &'static str> {
        match self {
            Self::Kv(_) => field_value(data, key),
            Self::Connect { .. } => connect_value(data, key),
        }
    }
}

fn connect_value<'a>(data: &'a serde_json::Value, key: &str) -> Result<&'a str, &'static str> {
    let fields = data["fields"].as_array().ok_or("Invalid Connect item")?;
    let mut found = fields
        .iter()
        .filter(|field| field["id"].as_str() == Some(key));
    let field = found.next().ok_or("Field not found. Check the field ID.")?;
    if found.next().is_some() {
        return Err("Ambiguous field ID");
    }
    field["value"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 16 * 1024)
        .ok_or("Field empty, too large or not a string")
}

pub async fn check(probe: &Probe, auth: &SecretFields) -> Result<(), &'static str> {
    // Pre-219 jobs omitted the provider and could only describe KV v2.
    let provider = Provider::new(
        probe.provider.as_deref().unwrap_or("vault"),
        &probe.origin,
        &probe.mount,
        &probe.auth_mount,
        auth,
    )?;
    if probe.connect.is_some() || !probe.path.is_empty() || !probe.key.is_empty() {
        let (item, key) = locator(probe.path.clone(), probe.key.clone(), probe.connect.clone())
            .map_err(|_| "Invalid secret selector")?;
        if !provider.accepts(&item) {
            return Err("Invalid secret selector");
        }
        let token = provider.login(auth).await?;
        let data = provider.read(&token, &item).await?;
        provider.value(&data, &key)?;
    } else if let Provider::Kv(vault) = provider {
        let token = vault.login(auth).await?;
        if !probe.auth_mount.is_empty() {
            return Ok(());
        }
        let req = vault
            .client
            .get(format!("{}/v1/auth/token/lookup-self", probe.origin))
            .header("x-vault-token", token);
        let result = response(
            req,
            "Token lookup denied. Check a known secret or verify your token.",
            "Token lookup unavailable. Check a known secret.",
        )
        .await?;
        if !result["data"].is_object() {
            return Err("Unexpected token lookup response");
        }
    } else {
        return Err("Check a known Connect field");
    }
    Ok(())
}
fn field_value<'a>(data: &'a serde_json::Value, key: &str) -> Result<&'a str, &'static str> {
    data["data"]["data"][key]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 16 * 1024)
        .ok_or("Key missing, empty, too large or not a string")
}
struct Vault {
    client: Client,
    origin: String,
    mount: String,
    auth_mount: String,
}
fn client(origin: &str) -> Result<Client, &'static str> {
    let url = reqwest::Url::parse(origin).map_err(|_| "Invalid server URL")?;
    let allowed = std::env::var("WORMATION_SECRET_MANAGER_PRIVATE_ORIGINS").unwrap_or_default();
    let policy = HttpOptions {
        deny_private_networks: !allowed
            .split(',')
            .any(|entry| entry.trim().trim_end_matches('/') == origin),
    };
    if url.scheme() != "https"
        || url.origin().ascii_serialization() != origin
        || !policy.allows(&url)
    {
        return Err("Secret manager destination blocked");
    }
    Ok(policy.authenticated_client())
}
impl Vault {
    fn new(origin: &str, mount: &str, auth_mount: &str) -> Result<Self, &'static str> {
        if !vault_path(mount) || (!auth_mount.is_empty() && !vault_path(auth_mount)) {
            return Err("Invalid secret manager mount");
        }
        Ok(Self {
            client: client(origin)?,
            origin: origin.into(),
            mount: mount.into(),
            auth_mount: auth_mount.into(),
        })
    }
    async fn login(&self, auth: &SecretFields) -> Result<HeaderValue, &'static str> {
        let secret = auth.get("secret").ok_or("Missing login")?;
        let login;
        let token = if self.auth_mount.is_empty() {
            secret
        } else {
            let req = self
                .client
                .post(format!("{}/v1/auth/{}/login", self.origin, self.auth_mount))
                .json(
                    &[
                        ("role_id", auth.get("role").ok_or("Missing Role ID")?),
                        ("secret_id", secret),
                    ]
                    .into_iter()
                    .collect::<BTreeMap<_, _>>(),
                );
            login = response(
                req,
                "AppRole login denied. Check Role ID and Secret ID.",
                "AppRole mount not found",
            )
            .await?;
            login["auth"]["client_token"]
                .as_str()
                .filter(|t| !t.is_empty())
                .ok_or("Missing login token")?
        };
        let mut value = HeaderValue::from_str(token).map_err(|_| "Invalid token")?;
        value.set_sensitive(true);
        Ok(value)
    }
    async fn read(
        &self,
        token: &HeaderValue,
        path: &str,
    ) -> Result<serde_json::Value, &'static str> {
        if !vault_path(path) {
            return Err("Invalid path");
        }
        response(
            self.client
                .get(format!("{}/v1/{}/data/{path}", self.origin, self.mount))
                .header("x-vault-token", token),
            "Read denied. Check the token and path permissions.",
            "Path not found. Check the mount and path.",
        )
        .await
    }
}
async fn response(
    request: reqwest::RequestBuilder,
    denied: &'static str,
    missing: &'static str,
) -> Result<serde_json::Value, &'static str> {
    let mut r = request
        .timeout(std::time::Duration::from_secs(8))
        .send()
        .await
        .map_err(|e| {
            if e.is_timeout() {
                "Secret manager timed out"
            } else {
                "Connection failed. Check the worker network policy, DNS and TLS certificate."
            }
        })?;
    match r.status() {
        StatusCode::OK => {}
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            return Err(denied);
        }
        StatusCode::NOT_FOUND => return Err(missing),
        StatusCode::TOO_MANY_REQUESTS => {
            return Err("Secret manager throttled the request. Retry later.");
        }
        _ => return Err("Unexpected secret manager status"),
    }
    let mut bytes = Zeroizing::new(Vec::new());
    while let Some(chunk) = r.chunk().await.map_err(|_| "Incomplete response")? {
        if bytes.len() + chunk.len() > 256 * 1024 {
            return Err("Secret manager response too large");
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| "Invalid secret manager response")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn selector() -> ConnectLocator {
        ConnectLocator {
            vault_id: "a".repeat(26),
            item_id: "b".repeat(26),
            field_id: "password".into(),
        }
    }

    #[test]
    fn connect_requires_stable_ids_and_one_bounded_string() {
        let valid = selector();
        assert!(valid.valid());
        for id in ["", "one/two", "../", "Vault title", "a?b", "abc%20", "#"] {
            assert!(
                !ConnectLocator {
                    vault_id: id.into(),
                    ..selector()
                }
                .valid()
            );
            assert!(
                !ConnectLocator {
                    item_id: id.into(),
                    ..selector()
                }
                .valid()
            );
            assert!(
                !ConnectLocator {
                    field_id: id.into(),
                    ..selector()
                }
                .valid()
            );
        }
        assert!(locator("kv".into(), "x".into(), Some(valid)).is_err());
        let data = serde_json::json!({"fields":[
            {"id":"password","value":"selected"},
            {"id":"other","value":"sibling"},
            {"id":"duplicate","value":"first"},{"id":"duplicate","value":"second"},
            {"id":"empty","value":""},{"id":"number","value":7},
            {"id":"huge","value":"x".repeat(16385)}]});
        assert_eq!(connect_value(&data, "password"), Ok("selected"));
        for key in ["duplicate", "missing", "empty", "number", "huge"] {
            assert!(connect_value(&data, key).is_err());
        }
        let auth = SecretFields::from_strings(BTreeMap::from([("secret".into(), "test".into())]));
        assert!(Provider::new("other", "https://example.test", "secret", "", &auth).is_err());
        assert!(Provider::new("onepassword", "http://example.test", "", "", &auth).is_err());
        assert!(Provider::new("onepassword", "https://127.0.0.1:19452", "", "", &auth).is_err());
    }

    #[tokio::test]
    async fn connect_reads_exact_item_and_sanitizes_failures() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", server.local_addr().unwrap());
        let target = origin.clone();
        let task = tokio::spawn(async move {
            for (index, status) in [
                "401 Unauthorized",
                "403 Forbidden",
                "404 Not Found",
                "429 Too Many Requests",
                "302 Found",
                "200 OK",
                "200 OK",
                "200 OK",
            ]
            .into_iter()
            .enumerate()
            {
                let (mut socket, _) = server.accept().await.unwrap();
                let mut buf = [0; 4096];
                let n = socket.read(&mut buf).await.unwrap();
                let request = String::from_utf8_lossy(&buf[..n]);
                assert!(request.starts_with(&format!(
                    "GET /v1/vaults/{}/items/{} ",
                    "a".repeat(26),
                    "b".repeat(26)
                )));
                assert!(request.contains("authorization: Bearer fixture-only\r\n"));
                let body = if index == 5 {
                    "x".repeat(256 * 1024 + 1)
                } else if status == "200 OK" {
                    serde_json::json!({"fields":[{"id":"password","value":if index==6 {"initial"} else {"rotated"}},{"id":"other","value":"sibling"}]}).to_string()
                } else {
                    "sentinel".into()
                };
                socket.write_all(format!("HTTP/1.1 {status}\r\nConnection: close\r\nLocation: {target}/redirect\r\nContent-Length: {}\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
            }
        });
        let token = HeaderValue::from_static("Bearer fixture-only");
        let provider = Provider::Connect {
            client: HttpOptions::default().authenticated_client(),
            origin,
            bearer: token.clone(),
        };
        let (item, field) = locator(String::new(), String::new(), Some(selector())).unwrap();
        for message in [
            "denied",
            "denied",
            "not found",
            "throttled",
            "Unexpected",
            "too large",
        ] {
            let err = provider.read(&token, &item).await.unwrap_err();
            assert!(err.contains(message) && !err.contains("sentinel"));
        }
        for value in ["initial", "rotated"] {
            let data = provider.read(&token, &item).await.unwrap();
            assert_eq!(provider.value(&data, &field), Ok(value));
        }
        task.await.unwrap();
        assert!(provider.read(&token, &item).await.is_err());
    }

    #[test]
    fn accepts_only_bounded_nonempty_kv2_strings() {
        let data = serde_json::json!({"data":{"data":{"token":"ok","empty":"","nested":{"token":"other"},"huge":"x".repeat(16385)}}});
        assert_eq!(field_value(&data, "token"), Ok("ok"));
        for key in ["empty", "nested", "huge", "missing"] {
            assert!(field_value(&data, key).is_err());
        }
    }

    #[tokio::test]
    async fn rejects_redirects_and_never_returns_error_bodies() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", server.local_addr().unwrap());
        assert!(Vault::new(&origin, "secret", "").is_err());
        let target = origin.clone();
        tokio::spawn(async move {
            for status in ["302 Found", "403 Forbidden", "200 OK"] {
                let (mut socket, _) = server.accept().await.unwrap();
                let mut buf = [0; 4096];
                let n = socket.read(&mut buf).await.unwrap();
                assert!(
                    String::from_utf8_lossy(&buf[..n])
                        .starts_with("GET /v1/secret/data/orders/api ")
                );
                let body = r#"{"data":{"data":{"token":"sentinel"}}}"#;
                let reply = format!(
                    "HTTP/1.1 {status}\r\nConnection: close\r\nLocation: {target}/redirect\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(reply.as_bytes()).await.unwrap();
            }
        });
        let vault = Vault {
            client: HttpOptions::default().authenticated_client(),
            origin,
            mount: "secret".into(),
            auth_mount: String::new(),
        };
        let token = HeaderValue::from_static("test-only");
        for _ in 0..2 {
            assert!(
                !vault
                    .read(&token, "orders/api")
                    .await
                    .unwrap_err()
                    .contains("sentinel")
            );
        }
        let data = vault.read(&token, "orders/api").await.unwrap();
        assert_eq!(field_value(&data, "token"), Ok("sentinel"));
    }

    /// Live drill against a disposable local OpenBao dev server behind a trusted
    /// TLS reverse proxy. The regular Postgres gate does not need a vault.
    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres and E2E_BAO_TEST_TOKEN"]
    async fn two_workers_follow_rotation(pool: wormation_db::PgPool) {
        use crate::credential_resolver::Services;
        use wormation_credentials::{CredentialResolver, OpenKey};
        use wormation_db::{DEFAULT_TENANT_ID, Uuid, credentials, users};
        let Ok(login) = std::env::var("E2E_BAO_TEST_TOKEN") else {
            return;
        };
        let tenant = DEFAULT_TENANT_ID;
        let user = users::create(&pool, tenant, "vault@example.invalid", "test", "unused")
            .await
            .unwrap();
        let origin = "https://127.0.0.1:19451";
        let id = Uuid::new_v4();
        let auth = SecretFields::from_strings(BTreeMap::from([("secret".into(), login.clone())]));
        let key = OpenKey::generate();
        let c = secret_managers::Connection {
            config: secret_managers::Manager {
                id,
                name: "Production".into(),
                provider: "openbao".into(),
                origin: origin.into(),
                mount: "secret".into(),
                auth_mount: String::new(),
                revision: 0,
                checked_at: None,
                result: None,
            },
            key_id: key.public().id(),
            sealed_fields: sqlx::types::Json(
                key.public()
                    .seal_fields(
                        Address {
                            tenant,
                            credential: id,
                        },
                        &auth,
                    )
                    .unwrap(),
            ),
        };
        secret_managers::save(&pool, tenant, &c)
            .await
            .unwrap()
            .unwrap();
        let address = Address {
            tenant,
            credential: Uuid::new_v4(),
        };
        let fields = Bindings::from([(
            "token".into(),
            Binding::Draft {
                manager_id: id,
                path: "drill/rotation".into(),
                key: "token".into(),
                label: "Rotation".into(),
            },
        )]);
        credentials::create_with_sources_and_app(
            &pool,
            credentials::Create {
                address,
                owner: user.id,
                name: "test",
                kind: "httpBearer",
                key_id: &key.public().id(),
                sealed_fields: &Default::default(),
                public_meta: &Default::default(),
                inbound_verifier: None,
            },
            &Default::default(),
            &fields,
            None,
        )
        .await
        .unwrap();
        let workers = [
            Services::new(Default::default(), Default::default()),
            Services::new(Default::default(), Default::default()),
        ];
        let next = OpenKey::generate();
        for (i, value) in ["initial", "rotated", "rekeyed"].iter().enumerate() {
            if i == 2 {
                credentials::rotate(&pool, &key, &next).await.unwrap();
            }
            HttpOptions::default()
                .authenticated_client()
                .post(format!("{origin}/v1/secret/data/drill/rotation"))
                .header("x-vault-token", &login)
                .json(&serde_json::json!({"data":{"token":value}}))
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap();
            for services in &workers {
                let resolver = Resolver {
                    pool: &pool,
                    tenant,
                    key: Some(if i == 2 { &next } else { &key }),
                    services,
                };
                let resolved = resolver.resolve(address.credential).await.unwrap();
                assert_eq!(resolved.secrets.get("token"), Some(*value));
            }
        }
    }
}
