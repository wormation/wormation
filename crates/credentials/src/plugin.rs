//! Declarative authentication for tenant packages. No guest code runs here.
use crate::{Error, ExternalFields, PublicMeta, Resolved, SecretFields, descriptor};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub mod reuse;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Field {
    pub name: String,
    pub label: String,
    pub secret: bool,
    /// Connection fields (not used by the auth strategy) may be optional.
    #[serde(default = "required", skip_serializing_if = "is_true")]
    pub required: bool,
    /// Prefilled value for new credentials; one of `options` if both are set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    /// Allowed values, rendered as a select.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<FieldOption>,
    /// Help text shown below the input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Example shown in an empty input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
}

/// Presentation of the host-owned Service URL field of a type without a
/// fixed origin.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceUrl {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    /// Accept a base path after the host, such as a tenant or subdirectory.
    /// Authentication still applies to the origin only.
    #[serde(default, skip_serializing_if = "is_false")]
    pub path: bool,
}

/// Public metadata key holding the base path of a Service URL.
pub const SERVICE_PATH_FIELD: &str = "service_path";

/// Maximum length of a Service URL base path.
pub const MAX_SERVICE_PATH: usize = 200;

/// Maximum length of a help text.
pub const MAX_DESCRIPTION: usize = 300;

fn help(text: &Option<String>, max: usize) -> bool {
    text.as_ref().is_none_or(|t| {
        !t.trim().is_empty() && t.chars().count() <= max && !t.contains(char::is_control)
    })
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FieldOption {
    pub value: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Route {
    pub method: String,
    pub path: String,
}

impl Route {
    fn allows(&self, method: &str, path: &str) -> bool {
        self.method == method
            && (self.path == path
                || path
                    .strip_prefix(&self.path)
                    .is_some_and(|rest| rest.starts_with('/')))
    }
}

/// One publisher-defined choice for the public `access` field.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Permission {
    pub value: String,
    pub scope: String,
    pub routes: Vec<Route>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lookup {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub scope: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub access: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id_url_prefix: Option<String>,
    /// More literal GET paths covered by existing consent. Omit for old pins.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional: Vec<FixedLookup>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FixedLookup {
    pub path: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub access: Vec<String>,
}

impl Lookup {
    fn parent(&self) -> Option<(&str, &str)> {
        let (base, segment) = self.path.rsplit_once('/')?;
        Some((base, segment.strip_prefix('{')?.strip_suffix('}')?))
    }

    fn valid(&self, permissions: &[Permission]) -> bool {
        if !self.additional.is_empty() {
            let mut paths = BTreeSet::new();
            return self.additional.len() < 16
                && self.scope.is_empty()
                && self.id_url_prefix.is_none()
                && self.paths().all(|(path, access)| {
                    path.len() <= 256
                        && path.starts_with('/')
                        && path[1..].split('/').all(valid_segment)
                        && paths.insert(path)
                        && access.is_empty() == permissions.is_empty()
                        && access.len() <= permissions.len()
                        && access.iter().collect::<BTreeSet<_>>().len() == access.len()
                        && access
                            .iter()
                            .all(|a| permissions.iter().any(|p| &p.value == a))
                });
        }
        let base = self.parent().map_or(self.path.as_str(), |(base, _)| base);
        if self.path.len() > 256
            || !base.starts_with('/')
            || !base[1..].split('/').all(valid_segment)
        {
            return false;
        }
        if !self.scope.is_empty() {
            return !permissions.is_empty()
                && self.access.is_empty()
                && self.parent().is_none()
                && self.id_url_prefix.is_none()
                && valid_scope(&self.scope)
                && permissions.iter().all(|p| {
                    valid_scope(&p.scope)
                        && p.scope != self.scope
                        && p.scope.len() + 1 + self.scope.len() <= MAX_PUBLIC_VALUE
                        && !p.routes.iter().any(|r| r.allows("GET", &self.path))
                });
        }
        // Existing consent: explicitly list the eligible access choices.
        self.access.is_empty() == permissions.is_empty()
            && self.access.len() <= permissions.len()
            && self
                .access
                .iter()
                .all(|a| permissions.iter().any(|p| &p.value == a))
            && self.parent().is_none_or(|(_, name)| identifier(name))
            && self.id_url_prefix.as_ref().is_none_or(|prefix| {
                self.parent().is_some()
                    && prefix.len() <= 256
                    && prefix.ends_with('/')
                    && url::Url::parse(prefix).is_ok_and(|url| {
                        url.scheme() == "https"
                            && url.username().is_empty()
                            && url.password().is_none()
                            && url.query().is_none()
                            && url.fragment().is_none()
                            && url.as_str() == prefix
                    })
            })
    }

    pub fn paths(&self) -> impl Iterator<Item = (&str, &[String])> {
        std::iter::once((self.path.as_str(), self.access.as_slice())).chain(
            self.additional
                .iter()
                .map(|l| (l.path.as_str(), l.access.as_slice())),
        )
    }

    pub fn allows_access(&self, path: &str, public: &PublicMeta) -> bool {
        self.paths().any(|(p, access)| {
            p == path
                && (access.is_empty() || public.get("access").is_some_and(|a| access.contains(a)))
        })
    }

    fn resolve(&self, parents: &serde_json::Value) -> Option<String> {
        let Some((base, name)) = self.parent() else {
            return Some(self.path.clone());
        };
        let raw = parents[name].as_str()?.trim();
        let id = self
            .id_url_prefix
            .as_ref()
            .and_then(|prefix| raw.strip_prefix(prefix))
            .map_or(raw, |rest| {
                rest.split(['/', '?', '#']).next().unwrap_or_default()
            });
        (!id.is_empty()
            && id.len() <= 256
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')))
        .then(|| format!("{base}/{id}"))
    }
}

fn valid_scope(scope: &str) -> bool {
    !scope.is_empty()
        && scope.len() <= MAX_PUBLIC_VALUE
        && scope
            .bytes()
            .all(|b| matches!(b,0x21|0x23..=0x5b|0x5d..=0x7e))
}

fn valid_permission(scope: &str, routes: &[Route], test_path: Option<&str>) -> bool {
    (valid_scope(scope)
        || scope.split_once(' ').is_some_and(|(first, second)| {
            first < second
                && valid_scope(first)
                && valid_scope(second)
                && scope.len() <= MAX_PUBLIC_VALUE
        }))
        && (1..=32).contains(&routes.len())
        && routes.iter().all(|r| {
            matches!(
                r.method.as_str(),
                "GET" | "POST" | "PUT" | "PATCH" | "DELETE"
            ) && r.path.len() <= 512
                && r.path.starts_with('/')
                && r.path[1..].split('/').all(valid_segment)
        })
        && test_path.is_none_or(|path| routes.iter().any(|r| r.allows("GET", path)))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum Auth {
    /// Read historical installation metadata so administrators can remove it.
    #[serde(rename = "approval")]
    Retired {
        value: String,
        path: String,
    },
    /// Insert one opaque segment immediately before the exact POST path.
    #[serde(rename = "secret_path")]
    SecretPath {
        token: String,
        prefix: String,
        path: String,
    },
    /// Resolve a stored URL below a signed path prefix, never from config.
    Webhook {
        url: String,
        paths: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query: Option<String>,
    },
    Bearer {
        token: String,
    },
    Header {
        name: String,
        value: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prefix: Option<String>,
    },
    Basic {
        username: String,
        password: String,
    },
    /// The worker signs every request with existing tokens (RFC 5849). Guests
    /// see neither the secrets nor the signature. `signature_method` names a
    /// public selection field.
    #[serde(rename = "oauth1")]
    OAuth1 {
        consumer_key: String,
        consumer_secret: String,
        token: String,
        token_secret: String,
        signature_method: String,
    },
    /// The worker exchanges the client credentials and applies the access
    /// token as a Bearer token. The token endpoint is either the publisher's
    /// fixed `token_url` or `token_path` below each credential's Service URL.
    /// The serialized form is part of the type ID; keep absent keys absent.
    #[serde(rename = "oauth2_client_credentials")]
    OAuth2ClientCredentials {
        client_id: String,
        client_secret: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token_url: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token_path: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<String>,
    },
    #[serde(rename = "oauth2_authorization_code")]
    OAuth2AuthorizationCode {
        client_id: String,
        client_secret: String,
        authorization_url: String,
        token_url: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        scope: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        routes: Vec<Route>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        permissions: Vec<Permission>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lookup: Option<Lookup>,
        #[serde(default, skip_serializing_if = "is_false")]
        offline: bool,
    },
}

impl Auth {
    pub fn lookup(&self) -> Option<&Lookup> {
        match self {
            Self::OAuth2AuthorizationCode { lookup, .. } => lookup.as_ref(),
            _ => None,
        }
    }

    pub fn multiple_lookup_paths(&self) -> bool {
        self.lookup().is_some_and(|l| !l.additional.is_empty())
    }

    fn consent_scope(&self, scope: &str) -> String {
        match self.lookup() {
            Some(lookup) if !lookup.scope.is_empty() => format!("{scope} {}", lookup.scope),
            _ => scope.to_owned(),
        }
    }

    pub fn selectable_access(&self) -> bool {
        matches!(self, Self::OAuth2AuthorizationCode { permissions, .. } if !permissions.is_empty())
    }

    /// Use the same selection for consent, exchange, refresh and HTTP.
    /// Defaults apply only at creation; never guess a missing stored choice.
    fn permission(&self, public: &PublicMeta) -> Option<(&String, &[Route])> {
        let Self::OAuth2AuthorizationCode {
            scope,
            routes,
            permissions,
            ..
        } = self
        else {
            return None;
        };
        if permissions.is_empty() {
            return Some((scope, routes));
        }
        let access = public.get("access")?;
        let choice = permissions.iter().find(|p| &p.value == access)?;
        Some((&choice.scope, &choice.routes))
    }

    pub fn signs_requests(&self) -> bool {
        matches!(self, Self::OAuth1 { .. })
    }

    /// Whether a declared lookup may use this strategy without its own route.
    pub fn supports_choices(&self) -> bool {
        matches!(
            self,
            Self::Bearer { .. }
                | Self::Header { .. }
                | Self::Basic { .. }
                | Self::OAuth1 { .. }
                | Self::OAuth2ClientCredentials { .. }
        )
    }

    /// The (secret, public) field names the strategy reads.
    fn fields(&self) -> (Vec<&str>, Option<&str>) {
        match self {
            Auth::SecretPath { token, .. } => (vec![token], None),
            Auth::Webhook { url, .. } => (vec![url], None),
            Auth::Bearer { token } => (vec![token], None),
            Auth::Retired { value, .. } | Auth::Header { value, .. } => (vec![value], None),
            Auth::Basic { username, password } => (vec![password], Some(username)),
            Auth::OAuth1 {
                consumer_key,
                consumer_secret,
                token,
                token_secret,
                ..
            } => (
                vec![consumer_secret, token, token_secret],
                Some(consumer_key),
            ),
            Auth::OAuth2AuthorizationCode {
                client_id,
                client_secret,
                ..
            }
            | Auth::OAuth2ClientCredentials {
                client_id,
                client_secret,
                ..
            } => (vec![client_secret], Some(client_id)),
        }
    }

    /// The publisher's fixed token endpoint of an OAuth strategy.
    fn token_url(&self) -> Option<&str> {
        match self {
            Auth::OAuth2AuthorizationCode { token_url, .. } => Some(token_url),
            Auth::OAuth2ClientCredentials { token_url, .. } => token_url.as_deref(),
            _ => None,
        }
    }

    /// The token endpoint below the Service URL of each credential.
    pub fn token_path(&self) -> Option<&str> {
        match self {
            Auth::OAuth2ClientCredentials { token_path, .. } => token_path.as_deref(),
            _ => None,
        }
    }

    /// The fixed token endpoint host of an OAuth strategy, for any scheme, so
    /// a stored URL can never bypass the host approval. Validation requires
    /// HTTPS without a port or user information. A token path has no host of
    /// its own: the credential's destination must be approved instead.
    pub fn token_host(&self) -> Option<&str> {
        self.token_url().map(|url| {
            url.split_once("://")
                .map_or(url, |(_, rest)| rest)
                .split(['/', '?', '#', ':', '@'])
                .next()
                .unwrap_or_default()
        })
    }
}

fn is_true(value: &bool) -> bool {
    *value
}

fn is_false(value: &bool) -> bool {
    !value
}

/// OAuth 1.0a signature methods the worker can apply.
pub const SIGNATURE_METHODS: [&str; 2] = ["HMAC-SHA256", "HMAC-SHA1"];
/// Resolved kind of an OAuth 1.0a connection. Only plugin requests use it.
pub const OAUTH1: &str = "pluginOAuth1";

/// Maximum number of connection fields beyond the auth fields.
pub const MAX_CONNECTION_FIELDS: usize = 8;
/// Maximum length of a public connection field value.
pub const MAX_PUBLIC_VALUE: usize = 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Definition {
    pub id: String,
    pub label: String,
    /// Fixed destination. When absent, each credential stores its own
    /// `origin`, which must be on a host approved for the plugin version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    pub fields: Vec<Field>,
    pub auth: Auth,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_path: Option<String>,
    /// Pass the origin and public fields of the selected credential to the
    /// guest as `config.credential`. Secrets are never passed.
    #[serde(default, skip_serializing_if = "is_false")]
    pub expose: bool,
    /// Label and help text for the Service URL of a type without `origin`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_url: Option<ServiceUrl>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub kinds: Vec<String>,
    #[serde(rename = "type")]
    pub local_id: String,
    #[serde(default = "required")]
    pub required: bool,
}

fn required() -> bool {
    true
}

#[test]
fn reject_ambiguous_destinations_and_untrusted_fields() {
    let mut d: Definition = serde_json::from_value(serde_json::json!({
        "id":"key","label":"Service","origin":"https://example.org",
        "fields":[{"name":"key","label":"Key","secret":true}],
        "auth":{"kind":"header","name":"X-Api-Key","value":"key"}
    }))
    .unwrap();
    let allowed = BTreeSet::from(["example.org".into()]);
    d.validate(&allowed, false).unwrap();
    assert!(
        d.split(
            PublicMeta::new(),
            true,
            &ExternalFields::new(),
            Destinations::hosts(&[])
        )
        .is_err()
    );
    assert!(
        d.split(
            PublicMeta::new(),
            false,
            &ExternalFields::new(),
            Destinations::hosts(&[])
        )
        .is_ok()
    );
    assert!(
        d.split(
            PublicMeta::from([("key".into(), "x".into())]),
            true,
            &ExternalFields::from([("key".into(), "alias".into())]),
            Destinations::hosts(&[])
        )
        .is_err()
    );
    for path in [
        "//evil.org",
        "/a/../b",
        "/a%2fb",
        "/a?token",
        "/a#b",
        "/\\evil.org",
    ] {
        d.test_path = Some(path.into());
        assert!(d.validate(&allowed, false).is_err());
    }
    d.test_path = Some("/me".into());
    for origin in [
        "https://example.org:8080",
        "https://evil.org",
        "https://example.org/path",
        "http://example.org",
    ] {
        d.origin = Some(origin.into());
        assert!(d.validate(&allowed, false).is_err());
    }
    d.origin = Some("https://example.org".into());
    d.fields[0].secret = false;
    assert!(d.validate(&allowed, false).is_err());
    d.fields[0].secret = true;
    for (name, valid) in [
        ("Xc-Token", true),
        ("XC-Token-Extra", false),
        ("X-Forwarded-Host", false),
        ("Host", false),
    ] {
        d.auth = Auth::Header {
            name: name.into(),
            value: "key".into(),
            prefix: None,
        };
        assert_eq!(d.validate(&allowed, false).is_ok(), valid, "{name}");
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Recipe {
    pub definition: Definition,
    pub bindings: Vec<Binding>,
}

fn identifier(s: &str) -> bool {
    s.len() <= 32
        && s.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && s.bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
}

fn label(s: &str) -> bool {
    !s.trim().is_empty() && s.chars().count() <= 80 && !s.contains(char::is_control)
}

/// Public metadata key holding a credential-supplied origin.
pub const ORIGIN_FIELD: &str = "origin";

/// Where credentials of a plugin version may point: its approved hosts and,
/// with `hosts_from_credentials`, any public HTTPS origin.
#[derive(Clone, Copy, Debug)]
pub struct Destinations<'a> {
    pub hosts: &'a [String],
    pub from_credentials: bool,
}

impl<'a> Destinations<'a> {
    pub fn hosts(hosts: &'a [String]) -> Self {
        Self {
            hosts,
            from_credentials: false,
        }
    }
}

/// The normalized origin `https://<host>` when `value` is exactly such an
/// origin (no path, query, fragment or userinfo) on an allowed host.
/// A non-default port requires explicit approval of that exact authority.
/// Private networks are rejected again when a request is sent.
pub fn approved_origin(value: &str, destinations: Destinations) -> Option<String> {
    service_url(value, destinations, false).map(|(origin, _)| origin)
}

fn valid_segment(segment: &str) -> bool {
    !matches!(segment, "" | "." | "..")
        && segment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
}

/// Splits a Service URL into its normalized origin and, if `allow_path`, a
/// base path such as `/tenant` (empty when absent). The path may only hold
/// segments of letters, digits and `-._~`; no `.`/`..` segments, query or
/// fragment.
pub fn service_url(
    value: &str,
    destinations: Destinations,
    allow_path: bool,
) -> Option<(String, String)> {
    let value = value.trim().trim_end_matches('/');
    let url = url::Url::parse(value).ok()?;
    let host = &url[url::Position::BeforeHost..url::Position::AfterPort];
    let origin = url.origin().ascii_serialization();
    let path = url.path().trim_end_matches('/').to_owned();
    let path_ok = if allow_path {
        path.len() <= MAX_SERVICE_PATH && path.split('/').skip(1).all(valid_segment)
    } else {
        path.is_empty()
    };
    (url.scheme() == "https"
        && url.port() != Some(0)
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && path_ok
        && value.eq_ignore_ascii_case(&format!("{origin}{path}"))
        && ((destinations.from_credentials && url.port().is_none())
            || destinations.hosts.iter().any(|h| h == host)))
    .then_some((origin, path))
}

impl Definition {
    /// The fixed host, if the publisher declared an origin.
    pub fn host(&self) -> Option<&str> {
        self.origin.as_deref()?.strip_prefix("https://")
    }

    /// Whether each credential supplies its own origin.
    pub fn credential_origin(&self) -> bool {
        self.origin.is_none()
    }

    /// Whether this type can be used with the version's current grant.
    pub fn granted(&self, destinations: Destinations) -> bool {
        let destination = match self.host() {
            Some(host) => destinations.hosts.iter().any(|h| h == host),
            None => destinations.from_credentials || !destinations.hosts.is_empty(),
        };
        destination
            && match &self.auth {
                Auth::Retired { .. } => false,
                Auth::OAuth2AuthorizationCode {
                    authorization_url, ..
                } => url::Url::parse(authorization_url).is_ok_and(|url| {
                    url.host_str()
                        .is_some_and(|host| destinations.hosts.iter().any(|h| h == host))
                }),
                _ => true,
            }
            && self
                .auth
                .token_host()
                .is_none_or(|host| destinations.hosts.iter().any(|h| h == host))
    }

    /// Whether the worker must obtain an access token before use.
    pub fn oauth(&self) -> bool {
        matches!(
            self.auth,
            Auth::OAuth2AuthorizationCode { .. } | Auth::OAuth2ClientCredentials { .. }
        )
    }

    pub fn requires_consent(&self) -> bool {
        matches!(self.auth, Auth::OAuth2AuthorizationCode { .. })
    }

    /// Only known Google endpoints may receive a tenant Google app's secret or token.
    pub fn oauth_app_provider(&self) -> Option<&'static str> {
        let Auth::OAuth2AuthorizationCode {
            client_id,
            client_secret,
            authorization_url,
            token_url,
            ..
        } = &self.auth
        else {
            return None;
        };
        let google = crate::presets::provider_by_id("google")?;
        (client_id == "client_id"
            && client_secret == "client_secret"
            && authorization_url == google.authorization_url
            && token_url == google.token_url
            && matches!(
                self.origin.as_deref(),
                Some(
                    "https://www.googleapis.com"
                        | "https://gmail.googleapis.com"
                        | "https://sheets.googleapis.com"
                        | "https://youtube.googleapis.com"
                )
            ))
        .then_some(google.id)
    }

    /// Only immutable package data can select consent endpoints and scopes.
    pub fn consent(&self, public: &PublicMeta) -> Option<PublicMeta> {
        let Auth::OAuth2AuthorizationCode {
            client_id,
            authorization_url,
            offline,
            ..
        } = &self.auth
        else {
            return None;
        };
        let (scope, _) = self.auth.permission(public)?;
        let mut endpoint = url::Url::parse(authorization_url).ok()?;
        if *offline {
            endpoint
                .query_pairs_mut()
                .extend_pairs([("access_type", "offline"), ("prompt", "consent")]);
        }
        let mut consent = PublicMeta::from([
            ("authorizationUrl".into(), endpoint.into()),
            ("scope".into(), self.auth.consent_scope(scope)),
        ]);
        if let Some(id) = public.get(client_id) {
            consent.insert("clientId".into(), id.clone());
        } else {
            self.oauth_app_provider()?;
        }
        Some(consent)
    }

    /// The generic OAuth 2 client credentials form of a stored plugin
    /// credential, for the worker's token exchange. Never passed to guests.
    /// `destinations` is the current grant. A token path is resolved only for
    /// a credential whose own destination that grant still approves.
    pub fn token_request(&self, source: &Resolved, destinations: Destinations) -> Option<Resolved> {
        let (client_id, client_secret, scope) = match &self.auth {
            Auth::OAuth2ClientCredentials {
                client_id,
                client_secret,
                scope,
                ..
            } => (client_id, client_secret, scope.as_ref()),
            Auth::OAuth2AuthorizationCode {
                client_id,
                client_secret,
                ..
            } => (
                client_id,
                client_secret,
                Some(self.auth.permission(&source.public)?.0),
            ),
            _ => return None,
        };
        let token_url = match self.auth.token_path() {
            Some(path) => {
                let origin = self.destination(source, destinations).ok()?;
                let base = self.service_path(source).ok()?;
                format!("{origin}{base}{path}")
            }
            None => self.auth.token_url()?.to_owned(),
        };
        let (client_id, client_secret) =
            if self.oauth_app_provider().is_some() && source.public.contains_key("clientId") {
                ("clientId", "clientSecret")
            } else {
                (client_id.as_str(), client_secret.as_str())
            };
        let mut public = PublicMeta::from([
            ("tokenUrl".into(), token_url),
            ("clientId".into(), source.public.get(client_id)?.clone()),
        ]);
        if let Some(scope) = scope {
            public.insert("scope".into(), scope.clone());
        }
        let mut secrets = SecretFields::default();
        secrets.insert("clientSecret".into(), source.secrets.get(client_secret)?);
        if self.requires_consent() {
            let base = scope?;
            let requested = self.auth.consent_scope(base);
            public.insert("scope".into(), requested.clone());
            public.insert("requiredScope".into(), requested);
            if let Some(value) = source.secrets.get("grantedScope") {
                // A development account may predate the optional picker.
                // Never expand its grant on refresh or downgrade new consent.
                if self.auth.lookup().is_some()
                    && source.kind.starts_with("plugin:devlink.")
                    && value == base
                {
                    public.insert("refreshScope".into(), base.clone());
                }
                secrets.insert("grantedScope".into(), value);
            }
        }
        Some(Resolved {
            kind: if self.requires_consent() {
                crate::oauth::AUTHORIZATION_CODE
            } else {
                crate::oauth::CLIENT_CREDENTIALS
            }
            .into(),
            public,
            secrets,
        })
    }

    /// The public connection data of a stored credential for the guest:
    /// the local type ID, its effective origin and every non-secret field.
    pub fn projection(&self, source: &Resolved, origin: &str) -> serde_json::Value {
        let fields: serde_json::Map<String, serde_json::Value> = self
            .fields
            .iter()
            .filter(|f| !f.secret)
            .filter_map(|f| {
                source
                    .public
                    .get(&f.name)
                    .map(|v| (f.name.clone(), serde_json::Value::String(v.clone())))
            })
            .collect();
        // `type` is the publisher's local type ID, so a node bound to several
        // connection types knows which one is selected.
        let path = source
            .public
            .get(SERVICE_PATH_FIELD)
            .filter(|_| self.service_url.as_ref().is_some_and(|u| u.path))
            .map_or("", String::as_str);
        serde_json::json!({
            "type": self.id, "origin": origin, "url": format!("{origin}{path}"), "fields": fields
        })
    }

    /// The destination of a stored credential under the current grant.
    pub fn destination(
        &self,
        source: &Resolved,
        destinations: Destinations,
    ) -> Result<String, String> {
        match &self.origin {
            Some(origin) if self.granted(destinations) => Ok(origin.clone()),
            Some(_) => Err("plugin credential host is not approved".into()),
            None => source
                .public
                .get(ORIGIN_FIELD)
                .and_then(|origin| approved_origin(origin, destinations))
                .ok_or_else(|| "plugin credential origin is not an approved host".into()),
        }
    }

    /// `hosts` are the requested hosts; `open` is set when the administrator
    /// approves hosts (`tenant_hosts`) or credentials supply them
    /// (`hosts_from_credentials`).
    pub fn validate(&self, hosts: &BTreeSet<String>, open: bool) -> Result<(), &'static str> {
        if !identifier(&self.id) || !label(&self.label) {
            return Err("use a valid credential id, label and exact requested HTTPS origin");
        }
        let url = match &self.origin {
            Some(origin) => {
                let url = url::Url::parse(origin).map_err(|_| "invalid credential origin")?;
                let host = self.host().unwrap_or_default();
                if !hosts.contains(host)
                    || url.port() == Some(0)
                    || &url[url::Position::BeforeHost..url::Position::AfterPort] != host
                    || url.origin().ascii_serialization() != *origin
                {
                    return Err(
                        "use a valid credential id, label and exact requested HTTPS origin",
                    );
                }
                url
            }
            None => {
                if hosts.is_empty() && !open {
                    return Err(
                        "a credential type without origin needs hosts, tenant_hosts or hosts_from_credentials",
                    );
                }
                url::Url::parse("https://destination.invalid").expect("static URL")
            }
        };
        if let Some(path) = &self.test_path
            && (!path.starts_with('/')
                || path.starts_with("//")
                || path.contains(['\\', '?', '#', '%'])
                || path.contains(char::is_control)
                || !url
                    .join(path)
                    .is_ok_and(|u| u.origin() == url.origin() && u.path() == path))
        {
            return Err("invalid plugin credential test path");
        }
        let valid_path =
            |s: &str| s.len() <= 256 && s.starts_with('/') && s[1..].split('/').all(valid_segment);
        match &self.auth {
            Auth::SecretPath { prefix, path, .. }
                if !valid_path(path)
                    || !valid_segment(prefix)
                    || prefix.len() > 32
                    || self.origin.is_none()
                    || self.test_path.is_some() =>
            {
                return Err(
                    "secret paths require a fixed origin, segment prefix and exact POST path",
                );
            }
            Auth::Webhook { paths, query, .. }
                if self.origin.is_none()
                    || self.test_path.is_some()
                    || !(1..=4).contains(&paths.len())
                    || paths.iter().any(|p| !valid_path(p))
                    || query.as_ref().is_some_and(|q| {
                        q.len() > 128
                            || !q
                                .split_once('=')
                                .is_some_and(|(k, v)| valid_segment(k) && valid_segment(v))
                    }) =>
            {
                return Err("webhooks require a fixed origin and approved paths");
            }
            _ => {}
        }
        if matches!(self.auth, Auth::Retired { .. }) {
            return Err("retired credential type; install a newer plugin version");
        }
        if let Auth::Header { name, prefix, .. } = &self.auth {
            if let Some(prefix) = prefix {
                header_scheme(prefix)?;
            }
            let key = name.to_ascii_lowercase();
            if key.len() > 80
                || !(key.starts_with("x-") || matches!(key.as_str(), "authorization" | "xc-token"))
                || key.len() == 2
                || !key.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
                || [
                    "x-forward",
                    "x-real-",
                    "x-original",
                    "x-rewrite",
                    "x-http-",
                    "x-method-",
                    "x-proxy",
                    "x-host",
                    "x-envoy",
                    "x-accel",
                    "x-client-ip",
                ]
                .iter()
                .any(|prefix| key.starts_with(prefix))
            {
                return Err("invalid plugin authentication header");
            }
        }
        if let Auth::OAuth2AuthorizationCode {
            authorization_url,
            token_url,
            scope,
            routes,
            permissions,
            lookup,
            ..
        } = &self.auth
        {
            let endpoint = url::Url::parse(authorization_url).map_err(|_| "invalid consent URL")?;
            if self.origin.is_none()
                || endpoint.scheme() != "https"
                || !endpoint.username().is_empty()
                || endpoint.password().is_some()
                || endpoint.port().is_some()
                || endpoint.query().is_some()
                || endpoint.fragment().is_some()
                || endpoint.host_str().is_none_or(|h| !hosts.contains(h))
                || token_url.contains('?')
                || (permissions.is_empty()
                    && (!valid_scope(scope)
                        || !valid_permission(scope, routes, self.test_path.as_deref())))
            {
                return Err("authorization code requires fixed HTTPS endpoints and scoped routes");
            }
            if let Some(lookup) = lookup
                && !lookup.valid(permissions)
            {
                return Err("invalid OAuth lookup path, scope or access choices");
            }
            if !permissions.is_empty() {
                let mut values = BTreeSet::new();
                let mut scopes = BTreeSet::new();
                if !scope.is_empty()
                    || !routes.is_empty()
                    || !(2..=32).contains(&permissions.len())
                    || permissions.iter().any(|p| {
                        !identifier(&p.value)
                            || !values.insert(&p.value)
                            || !scopes.insert(&p.scope)
                            || !valid_permission(&p.scope, &p.routes, self.test_path.as_deref())
                    })
                    || !self.fields.iter().any(|f| {
                        f.name == "access"
                            && f.required
                            && !f.secret
                            && f.options.len() == permissions.len()
                            && f.options.iter().map(|o| &o.value).collect::<BTreeSet<_>>() == values
                    })
                {
                    return Err(
                        "OAuth permissions require a matching access selector and distinct scoped routes",
                    );
                }
            }
        }
        if let Auth::OAuth2ClientCredentials {
            token_url,
            token_path,
            scope,
            ..
        } = &self.auth
        {
            if token_url.is_some() == token_path.is_some() {
                return Err("OAuth client credentials need either token_url or token_path");
            }
            if let Some(path) = token_path
                && (self.origin.is_some() || !valid_path(path))
            {
                return Err(
                    "token_path needs a type without origin and a plain path such as /oauth/token",
                );
            }
            if scope
                .as_ref()
                .is_some_and(|s| s.len() > MAX_PUBLIC_VALUE || s.contains(char::is_control))
            {
                return Err("invalid OAuth scope");
            }
        }
        if let Auth::OAuth1 {
            signature_method, ..
        } = &self.auth
            && !self.fields.iter().any(|f| {
                f.name == *signature_method
                    && f.required
                    && !f.secret
                    && f.default.is_some()
                    && !f.options.is_empty()
                    && f.options
                        .iter()
                        .all(|o| SIGNATURE_METHODS.contains(&o.value.as_str()))
            })
        {
            return Err(
                "oauth1 needs a required public signature method field with a default and only HMAC-SHA256 or HMAC-SHA1 as options",
            );
        }
        if let Some(token_url) = self.auth.token_url() {
            let url = url::Url::parse(token_url).map_err(|_| "invalid OAuth token URL")?;
            let host = self.auth.token_host().unwrap_or_default();
            if url.scheme() != "https"
                || url.port().is_some()
                || !url.username().is_empty()
                || url.password().is_some()
                || url.fragment().is_some()
                || url.host_str() != Some(host)
                || !hosts.contains(host)
            {
                return Err("the OAuth token URL must be HTTPS on a requested host");
            }
        }
        if let Some(url) = &self.service_url
            && (self.origin.is_some()
                || !help(&url.label, 80)
                || !help(&url.description, MAX_DESCRIPTION)
                || !help(&url.placeholder, 200))
        {
            return Err("service_url applies to types without origin and needs short plain texts");
        }
        if self
            .fields
            .iter()
            .any(|f| !help(&f.description, MAX_DESCRIPTION) || !help(&f.placeholder, 200))
        {
            return Err("field descriptions and placeholders must be short plain texts");
        }
        let (secrets, public) = self.auth.fields();
        let mut names = BTreeSet::new();
        let mut connection = 0;
        for f in &self.fields {
            let secret = secrets.contains(&f.name.as_str());
            let auth = secret || public == Some(f.name.as_str());
            if !identifier(&f.name)
                || !label(&f.label)
                || !names.insert(f.name.as_str())
                || matches!(
                    f.name.as_str(),
                    "constructor"
                        | "prototype"
                        | "fingerprint"
                        | "origin"
                        | "header"
                        | "tls"
                        | "scope"
                        | "model"
                        | "host"
                        | "port"
                        | "database"
                        | "bucket"
                        | "accesstoken"
                        | "expiresat"
                        | "service_path"
                )
                || f.secret != secret
                || (auth && (!f.required || f.default.is_some() || !f.options.is_empty()))
            {
                return Err("credential fields must match authentication names and secrecy");
            }
            if !auth {
                connection += 1;
                if f.options.len() > 32
                    || f.options.iter().any(|o| {
                        o.value.is_empty()
                            || o.value.len() > 100
                            || o.value.contains(char::is_control)
                            || !label(&o.label)
                    })
                    || f.default.as_ref().is_some_and(|d| {
                        d.len() > MAX_PUBLIC_VALUE
                            || d.contains(char::is_control)
                            || !f.options.is_empty() && !f.options.iter().any(|o| &o.value == d)
                    })
                {
                    return Err("invalid connection field options or default");
                }
            }
        }
        if connection > MAX_CONNECTION_FIELDS
            || secrets.iter().any(|s| !names.contains(s))
            || secrets.iter().collect::<BTreeSet<_>>().len() != secrets.len()
            || public.is_some_and(|p| !names.contains(p) || secrets.contains(&p))
        {
            return Err("credential fields must match authentication names and secrecy");
        }
        Ok(())
    }

    /// Splits editor input. `destinations` are the version's current host
    /// grant, used for a credential-supplied origin.
    pub fn split(
        &self,
        fields: PublicMeta,
        creating: bool,
        external: &ExternalFields,
        destinations: Destinations,
    ) -> Result<(PublicMeta, SecretFields), Error> {
        self.split_with_app(fields, creating, external, destinations, false)
    }

    pub fn split_with_app(
        &self,
        mut fields: PublicMeta,
        creating: bool,
        external: &ExternalFields,
        destinations: Destinations,
        app: bool,
    ) -> Result<(PublicMeta, SecretFields), Error> {
        if app
            && (self.oauth_app_provider().is_none()
                || fields.contains_key("client_id")
                || fields.contains_key("client_secret")
                || external.contains_key("client_secret"))
        {
            return Err(Error::InvalidOAuthApp);
        }
        let allow_path = self.service_url.as_ref().is_some_and(|u| u.path);
        let origin = if self.credential_origin() {
            match fields.remove(ORIGIN_FIELD) {
                Some(value) => Some(
                    service_url(&value, destinations, allow_path)
                        .ok_or(Error::UnapprovedPluginOrigin)?,
                ),
                None if creating => return Err(Error::RequiredField("origin")),
                None => None,
            }
        } else {
            None
        };
        if fields
            .keys()
            .any(|k| !self.fields.iter().any(|f| f.name == *k))
        {
            return Err(Error::UnknownField);
        }
        for (key, alias) in external {
            if !self.fields.iter().any(|f| f.secret && f.name == *key)
                || !descriptor::valid_external_alias(alias)
            {
                return Err(Error::InvalidExternalField);
            }
        }
        let fields: std::collections::BTreeMap<_, _> = fields
            .into_iter()
            .map(|(name, value)| (name, zeroize::Zeroizing::new(value)))
            .collect();
        let mut public = PublicMeta::new();
        if let Some((origin, path)) = origin {
            public.insert(ORIGIN_FIELD.into(), origin);
            if allow_path {
                // Stored even when empty so an update can clear the path.
                public.insert(SERVICE_PATH_FIELD.into(), path);
            }
        }
        let mut secrets = SecretFields::default();
        for field in &self.fields {
            if app && matches!(field.name.as_str(), "client_id" | "client_secret") {
                continue;
            }
            let value = fields
                .get(&field.name)
                .map(|v| v.as_str())
                .unwrap_or_default();
            if value.len() > 16384 {
                return Err(Error::FieldTooLong("plugin field"));
            }
            let (_, auth_public) = self.auth.fields();
            let connection = !field.secret && auth_public != Some(field.name.as_str());
            if connection {
                let value = match (value.trim(), &field.default) {
                    ("", Some(default)) if creating && !fields.contains_key(&field.name) => {
                        default.as_str()
                    }
                    (value, _) => value,
                };
                if value.is_empty() {
                    if field.required && (creating || fields.contains_key(&field.name)) {
                        return Err(Error::RequiredField("plugin field"));
                    }
                    if fields.contains_key(&field.name) {
                        public.insert(field.name.clone(), String::new());
                    }
                    continue;
                }
                if value.len() > MAX_PUBLIC_VALUE
                    || value.contains(char::is_control)
                    || !field.options.is_empty() && !field.options.iter().any(|o| o.value == value)
                {
                    return Err(Error::InvalidPluginField);
                }
                public.insert(field.name.clone(), value.to_owned());
                continue;
            }
            if value.is_empty() {
                if creating && !external.contains_key(&field.name)
                    || !field.secret && fields.contains_key(&field.name)
                {
                    return Err(Error::RequiredField("plugin field"));
                }
            } else if field.secret {
                if external.contains_key(&field.name) {
                    return Err(Error::DuplicateSecretSource("plugin secret"));
                }
                if matches!(self.auth, Auth::Bearer { .. } | Auth::Header { .. })
                    && (value.trim().is_empty()
                        || reqwest::header::HeaderValue::from_str(value).is_err())
                {
                    return Err(Error::InvalidPluginHeader);
                }
                // A pasted space or line break would only fail as a rejected signature.
                if matches!(self.auth, Auth::OAuth1 { .. })
                    && value.contains(|c: char| c.is_whitespace() || c.is_control())
                {
                    return Err(Error::InvalidOAuth1Secret);
                }
                secrets.insert(field.name.clone(), value);
            } else {
                if value.trim().is_empty()
                    || matches!(self.auth, Auth::Basic { .. }) && value.contains(':')
                    || value.contains(char::is_control)
                    || value.len() > MAX_PUBLIC_VALUE
                {
                    return Err(Error::RequiredField("plugin username or client ID"));
                }
                public.insert(field.name.clone(), value.trim().to_owned());
            }
        }
        Ok((public, secrets))
    }

    /// Only a path-enabled credential may contribute a base path.
    pub fn service_path<'a>(&self, source: &'a Resolved) -> Result<&'a str, String> {
        let path = source
            .public
            .get(SERVICE_PATH_FIELD)
            .filter(|_| self.service_url.as_ref().is_some_and(|url| url.path))
            .map(String::as_str)
            .unwrap_or_default();
        if !path.is_empty()
            && (!path.starts_with('/')
                || path.len() > MAX_SERVICE_PATH
                || !path[1..].split('/').all(valid_segment))
        {
            return Err("invalid plugin service path".into());
        }
        Ok(path)
    }

    /// Only a separately authorized picker may use this fixed path. Never
    /// add it to the routes available to guest requests.
    pub fn lookup_http(
        &self,
        source: &Resolved,
        destinations: Destinations,
        path: &str,
        parents: &serde_json::Value,
    ) -> Result<Resolved, String> {
        let lookup = self
            .auth
            .lookup()
            .filter(|l| l.allows_access(path, &source.public))
            .ok_or("lookup route unavailable")?;
        let resolved = if path == lookup.path {
            lookup.resolve(parents).ok_or("invalid lookup ID")?
        } else {
            path.to_owned()
        };
        let (scope, _) = self
            .auth
            .permission(&source.public)
            .ok_or("invalid OAuth access selection")?;
        if source.secrets.get("grantedScope") != Some(self.auth.consent_scope(scope).as_str()) {
            return Err("reconnect to authorize lookup access".into());
        }
        let mut credential = self.http(source, destinations)?;
        credential
            .public
            .insert("pluginLookupPath".into(), resolved);
        Ok(credential)
    }

    /// Convert only after the caller has checked the exact granted type.
    /// `destinations` is the version's current grant.
    pub fn http(&self, source: &Resolved, destinations: Destinations) -> Result<Resolved, String> {
        let origin = self.destination(source, destinations)?;
        let mut public = PublicMeta::from([("origin".into(), origin)]);
        if self.requires_consent() {
            let (scope, routes) = self
                .auth
                .permission(&source.public)
                .ok_or("invalid OAuth access selection")?;
            let granted = source.secrets.get("grantedScope");
            let legacy_dev =
                source.kind.starts_with("plugin:devlink.") && granted == Some(scope.as_str());
            if !legacy_dev && granted != Some(self.auth.consent_scope(scope).as_str()) {
                return Err("authorize the exact scope requested by this credential".into());
            }
            public.insert(
                "pluginRoutes".into(),
                serde_json::to_string(routes).map_err(|_| "invalid plugin routes")?,
            );
        }
        let (kind, key, source_key) = match &self.auth {
            Auth::OAuth1 {
                consumer_key,
                consumer_secret,
                token,
                token_secret,
                signature_method,
            } => {
                for (key, name) in [
                    ("consumerKey", consumer_key),
                    ("signatureMethod", signature_method),
                ] {
                    let value = source
                        .public
                        .get(name)
                        .filter(|v| !v.is_empty())
                        .ok_or("missing OAuth 1.0a connection field")?;
                    public.insert(key.into(), value.clone());
                }
                let mut secrets = SecretFields::default();
                for (key, name) in [
                    ("consumerSecret", consumer_secret),
                    ("token", token),
                    ("tokenSecret", token_secret),
                ] {
                    let value = source
                        .secrets
                        .get(name)
                        .filter(|v| !v.is_empty())
                        .ok_or("missing plugin secret")?;
                    secrets.insert(key.into(), value);
                }
                return Ok(Resolved {
                    kind: OAUTH1.into(),
                    public,
                    secrets,
                });
            }
            Auth::SecretPath {
                token,
                prefix,
                path,
            } => {
                public.insert("prefix".into(), prefix.clone());
                public.insert("path".into(), path.clone());
                ("pluginSecretPath", "token", token)
            }
            Auth::Webhook { url, paths, query } => {
                let raw = source.secrets.get(url).ok_or("missing webhook")?;
                let tail = raw
                    .strip_prefix(&public["origin"])
                    .and_then(|path| {
                        paths
                            .iter()
                            .find_map(|p| path.strip_prefix(p)?.strip_prefix('/'))
                    })
                    .ok_or("invalid webhook URL")?;
                let (id, token) = tail.split_once('/').ok_or("invalid webhook URL")?;
                if !valid_segment(id) || !valid_segment(token) || raw.len() > 2048 {
                    return Err("invalid webhook URL".into());
                }
                if let Some(query) = query {
                    public.insert("query".into(), query.clone());
                }
                ("pluginWebhook", "url", url)
            }
            Auth::Bearer { token } => ("httpBearer", "token", token),
            Auth::Retired { .. } => return Err("retired credential type".into()),
            Auth::Header { name, value, .. } => {
                public.insert("header".into(), name.clone());
                ("httpHeader", "value", value)
            }
            Auth::Basic { username, password } => {
                public.insert(
                    "username".into(),
                    source
                        .public
                        .get(username)
                        .ok_or("missing Basic username")?
                        .clone(),
                );
                ("httpBasic", "password", password)
            }
            Auth::OAuth2AuthorizationCode { .. } | Auth::OAuth2ClientCredentials { .. } => {
                ("httpBearer", "token", &"accessToken".into())
            }
        };
        let mut secrets = SecretFields::default();
        let value = source
            .secrets
            .get(source_key)
            .filter(|v| !v.is_empty())
            .ok_or("missing plugin secret")?;
        if let Auth::Header {
            prefix: Some(prefix),
            ..
        } = &self.auth
        {
            header_scheme(prefix)?;
            if value.contains(char::is_whitespace) {
                return Err("enter the raw token without its authentication scheme".into());
            }
            let header = zeroize::Zeroizing::new(format!("{prefix}{value}"));
            secrets.insert(key.into(), &header);
            // A service may echo the token without the scheme.
            secrets.insert("rawToken".into(), value);
        } else {
            secrets.insert(key.into(), value);
        }
        if kind == "pluginWebhook" {
            // Providers may echo just the trailing token, not the whole URL.
            secrets.insert("token".into(), value.rsplit('/').next().unwrap_or_default());
        }
        Ok(Resolved {
            kind: kind.into(),
            public,
            secrets,
        })
    }
}

fn header_scheme(prefix: &str) -> Result<(), &'static str> {
    let scheme = prefix.strip_suffix(' ').unwrap_or_default();
    if scheme.len() > 32
        || !scheme
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphabetic)
        || !scheme
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-')
    {
        return Err("expected a short authentication scheme followed by one space");
    }
    Ok(())
}

#[test]
fn header_prefix_is_bound_validated_and_redacted() {
    let mut definition: Definition = serde_json::from_value(serde_json::json!({
        "id":"api","label":"API","origin":"https://example.org",
        "fields":[{"name":"key","label":"Key","secret":true}],
        "auth":{"kind":"header","name":"Authorization","value":"key"}
    }))
    .unwrap();
    let hosts = ["example.org".to_owned()];
    let allowed = hosts.iter().cloned().collect();
    let source = Resolved {
        kind: "plugin:api".into(),
        public: PublicMeta::new(),
        secrets: SecretFields::from_strings([("key".into(), "fixture-secret".into())].into()),
    };
    let resolve = |d: &Definition| d.http(&source, Destinations::hosts(&hosts)).unwrap();
    let legacy = serde_json::to_value(&definition.auth).unwrap();
    assert!(legacy.get("prefix").is_none());
    assert_eq!(
        resolve(&definition).secrets.get("value"),
        Some("fixture-secret")
    );
    for scheme in [
        "",
        "Token",
        " Token ",
        "Token  ",
        "bad\r\nX: ",
        "1 ",
        "abcdefghijklmnopqrstuvwxyz1234567 ",
        "Token ",
    ] {
        let Auth::Header { prefix, .. } = &mut definition.auth else {
            unreachable!()
        };
        *prefix = Some(scheme.into());
        assert_eq!(
            definition.validate(&allowed, false).is_ok(),
            scheme == "Token "
        );
    }
    assert_ne!(serde_json::to_value(&definition.auth).unwrap(), legacy);
    let http = resolve(&definition);
    assert_eq!(http.secrets.get("value"), Some("Token fixture-secret"));
    assert!(
        !http
            .secrets
            .redact("Token fixture-secret / fixture-secret")
            .contains("fixture-secret")
    );
    let mut prefixed = source;
    prefixed
        .secrets
        .insert("key".into(), "Token fixture-secret");
    assert!(
        definition
            .http(&prefixed, Destinations::hosts(&hosts))
            .is_err()
    );
}

/// Called only after checking the public origin and before transport.
pub fn apply_secret_path(
    credential: &Resolved,
    request: &mut reqwest::Request,
) -> Result<(), String> {
    let url = request.url();
    if request.method() != reqwest::Method::POST
        || url.scheme() != "https"
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || credential.public.get("origin") != Some(&url.origin().ascii_serialization())
        || request
            .headers()
            .keys()
            .any(|h| !matches!(h.as_str(), "content-type" | "accept"))
    {
        return Err("request outside approved secret path".into());
    }
    let token = credential
        .secrets
        .get("token")
        .ok_or("missing secret path token")?;
    match credential.kind.as_str() {
        "pluginSecretPath"
            if credential
                .public
                .get("path")
                .is_some_and(|path| path == url.path())
                && (1..=200).contains(&token.len())
                && token
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b":_-".contains(&b)) =>
        {
            let prefix = credential
                .public
                .get("prefix")
                .ok_or("missing path prefix")?;
            let path = zeroize::Zeroizing::new(format!("/{prefix}{token}{}", url.path()));
            request.url_mut().set_path(&path);
        }
        "pluginWebhook" if url.path() == "/" => {
            let mut target =
                url::Url::parse(credential.secrets.get("url").ok_or("missing webhook")?)
                    .map_err(|_| "invalid webhook URL")?;
            if target.origin() != url.origin()
                || !target.username().is_empty()
                || target.password().is_some()
                || target.query().is_some()
                || target.fragment().is_some()
            {
                return Err("invalid webhook URL".into());
            }
            target.set_query(credential.public.get("query").map(String::as_str));
            *request.url_mut() = target;
        }
        _ => return Err("request outside approved secret path".into()),
    }
    Ok(())
}

pub fn permits_request(credential: &Resolved, request: &reqwest::Request) -> bool {
    let Some(routes) = credential.public.get("pluginRoutes") else {
        return true;
    };
    let path = request.url().path();
    let lower = path.to_ascii_lowercase();
    !["%2e", "%2f", "%5c", "%25", "%00", ";", "%3b", "//"]
        .iter()
        .any(|s| lower.contains(s))
        && !request.url().query_pairs().any(|(key, _)| {
            matches!(
                key.to_ascii_lowercase().as_str(),
                "_method" | "method" | "access_token" | "oauth_token"
            )
        })
        && request.headers().keys().all(|h| {
            matches!(
                h.as_str(),
                "accept"
                    | "content-type"
                    | "content-length"
                    | "if-match"
                    | "if-none-match"
                    | "user-agent"
            )
        })
        && if let Some(exact) = credential.public.get("pluginLookupPath") {
            request.method() == reqwest::Method::GET && exact == path
        } else {
            serde_json::from_str::<Vec<Route>>(routes).is_ok_and(|rules| {
                rules
                    .iter()
                    .any(|r| r.allows(request.method().as_str(), path))
            })
        }
}

#[test]
fn shared_google_app_requires_known_endpoints_and_origin() {
    let data = serde_json::json!({
        "id":"videos","label":"Videos","origin":"https://youtube.googleapis.com",
        "fields":[{"name":"client_id","label":"Client ID","secret":false},
                  {"name":"client_secret","label":"Client secret","secret":true}],
        "auth":{"kind":"oauth2_authorization_code","client_id":"client_id","client_secret":"client_secret",
            "authorization_url":"https://accounts.google.com/o/oauth2/v2/auth",
            "token_url":"https://oauth2.googleapis.com/token",
            "scope":"read","routes":[{"method":"GET","path":"/videos"}]}
    });
    let definition: Definition = serde_json::from_value(data.clone()).unwrap();
    assert_eq!(definition.oauth_app_provider(), Some("google"));
    for path in ["/origin", "/auth/authorization_url", "/auth/token_url"] {
        let mut changed = data.clone();
        *changed.pointer_mut(path).unwrap() = serde_json::json!("https://other.example");
        let other: Definition = serde_json::from_value(changed).unwrap();
        assert_eq!(other.oauth_app_provider(), None);
    }
}

#[test]
fn fixed_picker_paths_share_consent_and_are_bounded() {
    let mut lookup: Lookup = serde_json::from_value(serde_json::json!({
        "path":"/first",
        "additional":(1..16).map(|i| serde_json::json!({"path":format!("/items/{i}")})).collect::<Vec<_>>()
    }))
    .unwrap();
    assert!(lookup.valid(&[]));
    assert!(lookup.allows_access("/items/15", &PublicMeta::new()));
    assert!(!lookup.allows_access("/items", &PublicMeta::new()));
    lookup.additional.push(FixedLookup {
        path: "/extra".into(),
        access: vec![],
    });
    assert!(!lookup.valid(&[]));
    lookup.additional.pop();
    lookup.scope = "more.read".into();
    assert!(!lookup.valid(&[]));
    lookup.scope.clear();
    lookup.id_url_prefix = Some("https://example.org/items/".into());
    assert!(!lookup.valid(&[]));
}

#[test]
fn oauth_access_selects_one_immutable_scope_and_its_routes() {
    let data = serde_json::json!({
        "id":"events","label":"Events","origin":"https://shared.example",
        "fields":[{"name":"client_id","label":"Client ID","secret":false},
            {"name":"client_secret","label":"Client secret","secret":true},
            {"name":"access","label":"Access","secret":false,"default":"read",
             "options":[{"value":"read","label":"Read"},{"value":"edit","label":"Edit"}]}],
        "auth":{"kind":"oauth2_authorization_code","authorization_url":"https://auth.example/authorize",
            "token_url":"https://auth.example/token","client_id":"client_id","client_secret":"client_secret",
            "permissions":[
                {"value":"read","scope":"events.read","routes":[{"method":"GET","path":"/events"}]},
                {"value":"edit","scope":"events","routes":[{"method":"GET","path":"/events"},{"method":"POST","path":"/events"}]}
            ]}
    });
    let definition: Definition = serde_json::from_value(data.clone()).unwrap();
    let hosts = ["shared.example".to_owned(), "auth.example".to_owned()];
    let requested = hosts.iter().cloned().collect();
    let destinations = Destinations::hosts(&hosts);
    definition.validate(&requested, false).unwrap();
    assert!(matches!(
        crate::edit::plugin(&definition.auth, "access", false),
        crate::edit::Policy::Locked(_)
    ));
    let (public, secrets) = definition
        .split(
            [
                ("client_id".into(), "fixture".into()),
                ("client_secret".into(), "test".into()),
            ]
            .into(),
            true,
            &ExternalFields::new(),
            destinations,
        )
        .unwrap();
    assert_eq!(public["access"], "read");
    let mut source = Resolved {
        kind: "plugin:events".into(),
        public,
        secrets,
    };
    source.secrets.insert("accessToken".into(), "fixture");
    let client = reqwest::Client::new();
    for (access, scope) in [("read", "events.read"), ("edit", "events")] {
        source.public.insert("access".into(), access.into());
        assert_eq!(definition.consent(&source.public).unwrap()["scope"], scope);
        let token = definition.token_request(&source, destinations).unwrap();
        assert_eq!(token.public["requiredScope"], scope);
        assert_eq!(token.public["scope"], scope);
        assert!(definition.http(&source, destinations).is_err());
        source.secrets.insert("grantedScope".into(), scope);
        let http = definition.http(&source, destinations).unwrap();
        let url = "https://shared.example/events/primary";
        assert!(permits_request(&http, &client.get(url).build().unwrap()));
        assert_eq!(
            permits_request(&http, &client.post(url).build().unwrap()),
            access == "edit"
        );
    }
    let mut picker_data = data.clone();
    picker_data["auth"]["lookup"] = serde_json::json!({"scope":"list.read","path":"/list"});
    let picker: Definition = serde_json::from_value(picker_data.clone()).unwrap();
    picker.validate(&requested, false).unwrap();
    assert_eq!(
        picker.consent(&source.public).unwrap()["scope"],
        "events list.read"
    );
    assert!(picker.http(&source, destinations).is_err());
    source.kind = "plugin:devlink.provider.events:test".into();
    assert!(picker.http(&source, destinations).is_ok());
    assert!(
        picker
            .lookup_http(&source, destinations, "/list", &serde_json::Value::Null)
            .is_err()
    );
    let token = picker.token_request(&source, destinations).unwrap();
    assert_eq!(token.public["refreshScope"], "events");
    assert_eq!(token.public["requiredScope"], "events list.read");
    source
        .secrets
        .insert("grantedScope".into(), "events list.read");
    let lookup = picker
        .lookup_http(&source, destinations, "/list", &serde_json::Value::Null)
        .unwrap();
    let guest = picker.http(&source, destinations).unwrap();
    let url = "https://shared.example/list";
    let get = client.get(url).build().unwrap();
    assert!(!permits_request(&guest, &get));
    assert!(permits_request(&lookup, &get));
    assert!(!permits_request(
        &lookup,
        &client.post(url).build().unwrap()
    ));
    assert!(!permits_request(
        &lookup,
        &client.get(format!("{url}/other")).build().unwrap()
    ));
    assert!(
        picker
            .lookup_http(&source, destinations, "/other", &serde_json::Value::Null)
            .is_err()
    );
    for (scope, path) in [
        ("events", "/list"),
        ("list.read", "/events/extra"),
        ("a b", "/list"),
    ] {
        picker_data["auth"]["lookup"] = serde_json::json!({"scope":scope,"path":path});
        let invalid: Definition = serde_json::from_value(picker_data.clone()).unwrap();
        assert!(invalid.validate(&requested, false).is_err());
    }
    let path = "/books/{book}";
    picker_data["auth"]["lookup"] = serde_json::json!({
        "path":path, "access":["edit"], "id_url_prefix":"https://docs.example/books/"
    });
    let bound: Definition = serde_json::from_value(picker_data.clone()).unwrap();
    bound.validate(&requested, false).unwrap();
    source.secrets.insert("grantedScope".into(), "events");
    assert_eq!(bound.consent(&source.public).unwrap()["scope"], "events");
    let parents = serde_json::json!({"book":"https://docs.example/books/a-B_1/edit?gid=7"});
    let resolved = bound
        .lookup_http(&source, destinations, path, &parents)
        .unwrap();
    let exact = "https://shared.example/books/a-B_1";
    let get = client.get(exact).build().unwrap();
    assert!(permits_request(&resolved, &get));
    assert!(!permits_request(
        &bound.http(&source, destinations).unwrap(),
        &get
    ));
    assert!(!permits_request(
        &resolved,
        &client.post(exact).build().unwrap()
    ));
    assert!(!permits_request(
        &resolved,
        &client.get(format!("{exact}/other")).build().unwrap()
    ));
    for bad in [
        "..",
        "a/b",
        "a%2fb",
        "https://other.example/books/id",
        "{{ $json.id }}",
    ] {
        assert!(
            bound
                .lookup_http(
                    &source,
                    destinations,
                    path,
                    &serde_json::json!({"book":bad})
                )
                .is_err()
        );
    }
    source.public.insert("access".into(), "read".into());
    source.secrets.insert("grantedScope".into(), "events.read");
    let multiple = serde_json::json!({
        "path":"/labels", "access":["edit"],
        "additional":[{"path":"/drafts","access":["read","edit"]}]
    });
    picker_data["auth"]["lookup"] = multiple.clone();
    let multi: Definition = serde_json::from_value(picker_data.clone()).unwrap();
    multi.validate(&requested, false).unwrap();
    let allowed = multi
        .lookup_http(&source, destinations, "/drafts", &parents)
        .unwrap();
    let url = "https://shared.example/drafts";
    assert!(permits_request(&allowed, &client.get(url).build().unwrap()));
    assert!(!permits_request(
        &allowed,
        &client.post(url).build().unwrap()
    ));
    assert!(!permits_request(
        &multi.http(&source, destinations).unwrap(),
        &client.get(url).build().unwrap()
    ));
    for path in ["/labels", "/drafts/1", "/other"] {
        assert!(
            multi
                .lookup_http(&source, destinations, path, &parents)
                .is_err()
        );
    }
    for (pointer, value) in [
        ("/path", serde_json::json!("/books/{book}")),
        ("/additional/0/path", serde_json::json!("/labels")),
        ("/additional/0/path", serde_json::json!("/drafts?extra")),
        ("/additional/0/access", serde_json::json!([])),
        ("/additional/0/access", serde_json::json!(["unknown"])),
        ("/additional/0/access", serde_json::json!(["read", "read"])),
    ] {
        let mut bad = multiple.clone();
        *bad.pointer_mut(pointer).unwrap() = value;
        assert!(
            !serde_json::from_value::<Lookup>(bad)
                .unwrap()
                .valid(match &multi.auth {
                    Auth::OAuth2AuthorizationCode { permissions, .. } => permissions,
                    _ => unreachable!(),
                })
        );
    }
    assert!(
        bound
            .lookup_http(&source, destinations, path, &parents)
            .is_err()
    );
    for invalid in [None, Some("admin")] {
        source.public.remove("access");
        if let Some(value) = invalid {
            source.public.insert("access".into(), value.into());
        }
        assert!(definition.consent(&source.public).is_none());
        assert!(definition.token_request(&source, destinations).is_none());
        assert!(definition.http(&source, destinations).is_err());
    }
    for (pointer, value) in [
        ("/fields/2/required", serde_json::json!(false)),
        ("/fields/2/options/0/value", serde_json::json!("edit")),
        ("/auth/permissions/0/scope", serde_json::json!("events")),
        (
            "/auth/permissions/1/scope",
            serde_json::json!("events events"),
        ),
        (
            "/auth/permissions/1/routes/0/path",
            serde_json::json!("/../mail"),
        ),
    ] {
        let mut bad = data.clone();
        if pointer == "/fields/2/required" {
            bad["fields"][2]["required"] = value;
        } else {
            *bad.pointer_mut(pointer).unwrap() = value;
        }
        assert!(
            serde_json::from_value::<Definition>(bad)
                .unwrap()
                .validate(&requested, false)
                .is_err(),
            "{pointer}"
        );
    }
}

#[test]
fn consent_scopes_and_routes_are_not_interchangeable() {
    let mut definition:Definition=serde_json::from_value(serde_json::json!({
        "id":"files","label":"Files","origin":"https://shared.example",
        "fields":[{"name":"client_id","label":"Client ID","secret":false},{"name":"client_secret","label":"Client secret","secret":true}],
        "auth":{"kind":"oauth2_authorization_code","authorization_url":"https://auth.example/authorize",
            "token_url":"https://token.example/token","client_id":"client_id","client_secret":"client_secret","scope":"files.read",
            "offline":true,"routes":[{"method":"GET","path":"/files/v1"}]}
    })).unwrap();
    let hosts = [
        "shared.example".to_owned(),
        "token.example".into(),
        "auth.example".into(),
    ];
    let requested = hosts.iter().cloned().collect();
    definition.validate(&requested, false).unwrap();
    assert!(!definition.granted(Destinations::hosts(&hosts[..2])));
    let mut source = Resolved {
        kind: "plugin:files".into(),
        public: [("client_id".into(), "public".into())].into(),
        secrets: SecretFields::from_strings(
            [
                ("accessToken".into(), "sentinel".into()),
                ("grantedScope".into(), "files.read files.write".into()),
            ]
            .into(),
        ),
    };
    let consent = definition.consent(&source.public).unwrap();
    assert_eq!(consent["scope"], "files.read");
    assert_eq!(
        consent["authorizationUrl"],
        "https://auth.example/authorize?access_type=offline&prompt=consent"
    );
    let destinations = Destinations::hosts(&hosts);
    assert!(definition.http(&source, destinations).is_err());
    source.secrets.insert("grantedScope".into(), "files.read");
    let credential = definition.http(&source, destinations).unwrap();
    let client = reqwest::Client::new();
    let allowed =
        |request: reqwest::RequestBuilder| permits_request(&credential, &request.build().unwrap());
    assert!(allowed(client.get("https://shared.example/files/v1/a")));
    assert!(!allowed(client.post("https://shared.example/files/v1/a")));
    assert!(!allowed(client.get("https://shared.example/mail/v1")));
    assert!(!allowed(client.get("https://shared.example/files/v10")));
    assert!(!allowed(
        client
            .get("https://shared.example/files/v1/a")
            .header("X-HTTP-Method-Override", "POST")
    ));
    if let Auth::OAuth2AuthorizationCode { scope, .. } = &mut definition.auth {
        *scope = "files.read mail.write".into();
    }
    assert!(definition.validate(&requested, false).is_err());
}

#[test]
fn credential_supplied_origins_follow_the_host_grant() {
    let ports = ["ha.example:8123".to_owned()];
    let allowed = Destinations::hosts(&ports);
    assert_eq!(
        approved_origin("https://ha.example:8123", allowed).as_deref(),
        Some("https://ha.example:8123")
    );
    assert!(approved_origin("https://ha.example", allowed).is_none());
    assert!(approved_origin("https://ha.example:8124", allowed).is_none());
    assert!(
        approved_origin(
            "https://ha.example:8123",
            Destinations::hosts(&["ha.example".into()])
        )
        .is_none()
    );
    let d: Definition = serde_json::from_value(serde_json::json!({
        "id":"token","label":"Shop token",
        "fields":[{"name":"token","label":"Token","secret":true}],
        "auth":{"kind":"bearer","token":"token"},
        "test_path":"/rest/V1/store/storeViews"
    }))
    .unwrap();
    assert!(d.credential_origin());
    assert!(!serde_json::to_string(&d).unwrap().contains("origin"));
    assert!(d.validate(&BTreeSet::new(), false).is_err());
    d.validate(&BTreeSet::new(), true).unwrap();
    d.validate(&BTreeSet::from(["shop.example".into()]), false)
        .unwrap();

    let hosts = ["shop.example".to_owned(), "b.example".to_owned()];
    let input = |origin: &str| {
        PublicMeta::from([
            ("origin".into(), origin.into()),
            ("token".into(), "secret".into()),
        ])
    };
    let (public, secrets) = d
        .split(
            input("https://Shop.Example/"),
            true,
            &ExternalFields::new(),
            Destinations::hosts(&hosts),
        )
        .unwrap();
    assert_eq!(
        public.get("origin").map(String::as_str),
        Some("https://shop.example")
    );
    for bad in [
        "http://shop.example",
        "https://shop.example:8443",
        "https://shop.example/rest",
        "https://u@shop.example",
        "https://shop.example?x=1",
        "https://other.example",
        "shop.example",
    ] {
        assert_eq!(
            d.split(
                input(bad),
                true,
                &ExternalFields::new(),
                Destinations::hosts(&hosts)
            )
            .err(),
            Some(Error::UnapprovedPluginOrigin),
            "{bad}"
        );
    }
    let only_token = PublicMeta::from([("token".into(), "secret".into())]);
    assert_eq!(
        d.split(
            only_token.clone(),
            true,
            &ExternalFields::new(),
            Destinations::hosts(&hosts)
        )
        .err(),
        Some(Error::RequiredField("origin"))
    );
    assert!(
        d.split(
            only_token,
            false,
            &ExternalFields::new(),
            Destinations::hosts(&hosts)
        )
        .is_ok()
    );

    let resolved = Resolved {
        kind: "plugin:x".into(),
        public,
        secrets,
    };
    let http = d.http(&resolved, Destinations::hosts(&hosts)).unwrap();
    assert_eq!(
        http.public.get("origin").map(String::as_str),
        Some("https://shop.example")
    );
    assert!(
        d.http(&resolved, Destinations::hosts(&["b.example".into()]))
            .is_err(),
        "revoked host"
    );
    assert!(!d.granted(Destinations::hosts(&[])));

    let mut fixed = d.clone();
    fixed.origin = Some("https://shop.example".into());
    assert!(
        fixed.validate(&BTreeSet::new(), true).is_err(),
        "fixed origins must be requested"
    );
    assert!(
        fixed
            .split(
                input("https://shop.example"),
                true,
                &ExternalFields::new(),
                Destinations::hosts(&hosts)
            )
            .is_err()
    );
    assert!(
        fixed.granted(Destinations::hosts(&hosts))
            && !fixed.granted(Destinations::hosts(&["b.example".into()]))
    );

    // hosts_from_credentials: any public https origin, still exact and normalized.
    let open = Destinations {
        hosts: &[],
        from_credentials: true,
    };
    assert!(d.granted(open));
    let (public, secrets) = d
        .split(
            input("https://Any-Shop.example.net/"),
            true,
            &ExternalFields::new(),
            open,
        )
        .unwrap();
    assert_eq!(
        public.get("origin").map(String::as_str),
        Some("https://any-shop.example.net")
    );
    for bad in [
        "http://any.example",
        "https://any.example:8443",
        "https://any.example/x",
        "https://u@any.example",
    ] {
        assert!(
            d.split(input(bad), true, &ExternalFields::new(), open)
                .is_err(),
            "{bad}"
        );
    }
    let resolved = Resolved {
        kind: "plugin:x".into(),
        public,
        secrets,
    };
    assert_eq!(
        d.http(&resolved, open)
            .unwrap()
            .public
            .get("origin")
            .map(String::as_str),
        Some("https://any-shop.example.net")
    );
    assert!(
        d.http(&resolved, Destinations::hosts(&[])).is_err(),
        "grant withdrawn"
    );
    assert!(!fixed.granted(open), "fixed origins still need their host");
}

#[test]
fn connection_fields_and_oauth_client_credentials() {
    let connection = |auth: serde_json::Value, fields: serde_json::Value| -> Definition {
        serde_json::from_value(serde_json::json!({
            "id":"connection","label":"Shop connection","auth":auth,"fields":fields,"expose":true
        }))
        .unwrap()
    };
    let oauth = serde_json::json!({"kind":"oauth2_client_credentials","client_id":"client_id",
        "client_secret":"client_secret","token_url":"https://ims.example/ims/token/v3","scope":"openid,commerce"});
    let fields = serde_json::json!([
        {"name":"client_id","label":"Client ID","secret":false},
        {"name":"client_secret","label":"Client secret","secret":true},
        {"name":"platform","label":"Platform","secret":false,"default":"paas",
         "options":[{"value":"paas","label":"PaaS"},{"value":"saas","label":"SaaS"}]},
        {"name":"store_code","label":"Store code","secret":false,"required":false}
    ]);
    let d = connection(oauth.clone(), fields.clone());
    let hosts = BTreeSet::from(["ims.example".to_owned()]);
    d.validate(&hosts, true).unwrap();
    assert!(
        d.validate(&BTreeSet::new(), true).is_err(),
        "token host must be requested"
    );
    assert!(d.oauth() && d.expose);
    assert_eq!(d.auth.token_host(), Some("ims.example"));

    // Existing definitions serialize unchanged.
    let plain: Definition = serde_json::from_value(serde_json::json!({
        "id":"t","label":"T","fields":[{"name":"token","label":"Token","secret":true}],
        "auth":{"kind":"bearer","token":"token"}}))
    .unwrap();
    assert_eq!(
        serde_json::to_string(&plain).unwrap(),
        r#"{"id":"t","label":"T","fields":[{"name":"token","label":"Token","secret":true}],"auth":{"kind":"bearer","token":"token"}}"#
    );

    for bad in [
        // a secret connection field
        serde_json::json!([{"name":"client_id","label":"C","secret":false},{"name":"client_secret","label":"S","secret":true},{"name":"pin","label":"P","secret":true}]),
        // optional auth field
        serde_json::json!([{"name":"client_id","label":"C","secret":false,"required":false},{"name":"client_secret","label":"S","secret":true}]),
        // default outside options
        serde_json::json!([{"name":"client_id","label":"C","secret":false},{"name":"client_secret","label":"S","secret":true},
            {"name":"platform","label":"P","secret":false,"default":"x","options":[{"value":"paas","label":"PaaS"}]}]),
        // duplicate name
        serde_json::json!([{"name":"client_id","label":"C","secret":false},{"name":"client_secret","label":"S","secret":true},{"name":"client_id","label":"D","secret":false}]),
    ] {
        assert!(
            connection(oauth.clone(), bad.clone())
                .validate(&hosts, true)
                .is_err(),
            "{bad}"
        );
    }
    let mut http_token = oauth.clone();
    http_token["token_url"] = "http://ims.example/token".into();
    assert!(
        connection(http_token, fields.clone())
            .validate(&hosts, true)
            .is_err()
    );

    let open = Destinations {
        hosts: &["ims.example".to_owned()],
        from_credentials: true,
    };
    let input = PublicMeta::from([
        ("origin".into(), "https://shop.example".into()),
        ("client_id".into(), "abc".into()),
        ("client_secret".into(), "s3cret".into()),
        ("store_code".into(), "default".into()),
    ]);
    let (public, secrets) = d
        .split(input.clone(), true, &ExternalFields::new(), open)
        .unwrap();
    assert_eq!(
        public.get("platform").map(String::as_str),
        Some("paas"),
        "default applied"
    );
    assert_eq!(public.get("client_id").map(String::as_str), Some("abc"));
    assert!(secrets.get("client_secret").is_some() && !public.contains_key("client_secret"));
    let mut wrong = input.clone();
    wrong.insert("platform".into(), "cloud".into());
    assert_eq!(
        d.split(wrong, true, &ExternalFields::new(), open).err(),
        Some(Error::InvalidPluginField)
    );
    let mut cleared = PublicMeta::from([("store_code".into(), String::new())]);
    let (public_update, _) = d
        .split(
            std::mem::take(&mut cleared),
            false,
            &ExternalFields::new(),
            open,
        )
        .unwrap();
    assert_eq!(
        public_update.get("store_code").map(String::as_str),
        Some(""),
        "optional field cleared"
    );

    let mut resolved = Resolved {
        kind: "plugin:x".into(),
        public,
        secrets,
    };
    let token = d.token_request(&resolved, open).unwrap();
    assert_eq!(token.kind, crate::oauth::CLIENT_CREDENTIALS);
    assert_eq!(
        token.public.get("tokenUrl").map(String::as_str),
        Some("https://ims.example/ims/token/v3")
    );
    assert_eq!(
        token.public.get("clientId").map(String::as_str),
        Some("abc")
    );
    assert_eq!(
        token.public.get("scope").map(String::as_str),
        Some("openid,commerce")
    );
    assert_eq!(token.secrets.get("clientSecret"), Some("s3cret"));

    assert!(d.http(&resolved, open).is_err(), "no access token yet");
    resolved.secrets.insert("accessToken".into(), "tok");
    assert_eq!(d.service_path(&resolved).unwrap(), "");
    let http = d.http(&resolved, open).unwrap();
    assert_eq!(http.kind, "httpBearer");
    assert_eq!(http.secrets.get("token"), Some("tok"));
    assert!(
        !d.granted(Destinations {
            hosts: &[],
            from_credentials: true
        }),
        "token host not approved"
    );

    let projection = d.projection(&resolved, "https://shop.example");
    assert_eq!(
        projection,
        serde_json::json!({"type":"connection","origin":"https://shop.example","url":"https://shop.example","fields":{"client_id":"abc","platform":"paas","store_code":"default"}})
    );
    assert!(
        !projection.to_string().contains("s3cret") && !projection.to_string().contains("tok\"")
    );
}

#[test]
fn service_url_and_field_texts_are_validated() {
    let mut d: Definition = serde_json::from_value(serde_json::json!({
        "id":"saas","label":"SaaS",
        "service_url":{"label":"REST endpoint host","description":"Copy the REST endpoint up to .com.","placeholder":"https://na1.api.commerce.adobe.com"},
        "fields":[{"name":"token","label":"Token","secret":true},
                  {"name":"instance_id","label":"Instance ID","secret":false,"description":"Shown in Cloud Manager.","placeholder":"AbCd…"}],
        "auth":{"kind":"bearer","token":"token"}
    }))
    .unwrap();
    d.validate(&BTreeSet::new(), true).unwrap();
    d.fields[1].description = Some("x".repeat(MAX_DESCRIPTION + 1));
    assert!(d.validate(&BTreeSet::new(), true).is_err());
    d.fields[1].description = None;
    d.origin = Some("https://shop.example".into());
    assert!(
        d.validate(&BTreeSet::from(["shop.example".into()]), false)
            .is_err(),
        "service_url needs a credential-supplied origin"
    );
}

#[test]
fn service_urls_may_carry_a_base_path_when_allowed() {
    let open = Destinations {
        hosts: &[],
        from_credentials: true,
    };
    let endpoint = "https://na1-sandbox.api.commerce.adobe.com/AbCdEf0123456789XyZ";
    assert_eq!(
        service_url(endpoint, open, true),
        Some((
            "https://na1-sandbox.api.commerce.adobe.com".into(),
            "/AbCdEf0123456789XyZ".into()
        ))
    );
    assert_eq!(
        service_url(&format!("{endpoint}/"), open, true).unwrap().1,
        "/AbCdEf0123456789XyZ"
    );
    assert_eq!(
        service_url("https://shop.example", open, true).unwrap().1,
        ""
    );
    assert!(
        service_url(endpoint, open, false).is_none(),
        "paths need service_url.path"
    );
    for bad in [
        "https://shop.example/a/../b",
        "https://shop.example/a//b",
        "https://shop.example/a%2fb",
        "https://shop.example/a?x=1",
        "https://shop.example/a#x",
        "http://shop.example/a",
        "https://shop.example:8443/a",
    ] {
        assert!(service_url(bad, open, true).is_none(), "{bad}");
    }

    let d: Definition = serde_json::from_value(serde_json::json!({
        "id":"saas","label":"SaaS","expose":true,"service_url":{"label":"REST endpoint","path":true},
        "fields":[{"name":"token","label":"Token","secret":true}],
        "auth":{"kind":"bearer","token":"token"}
    }))
    .unwrap();
    d.validate(&BTreeSet::new(), true).unwrap();
    let input = PublicMeta::from([
        ("origin".into(), endpoint.into()),
        ("token".into(), "t".into()),
    ]);
    let (public, secrets) = d.split(input, true, &ExternalFields::new(), open).unwrap();
    assert_eq!(
        public.get("origin").map(String::as_str),
        Some("https://na1-sandbox.api.commerce.adobe.com")
    );
    assert_eq!(
        public.get("service_path").map(String::as_str),
        Some("/AbCdEf0123456789XyZ")
    );
    let resolved = Resolved {
        kind: "plugin:x".into(),
        public,
        secrets,
    };
    assert_eq!(d.service_path(&resolved).unwrap(), "/AbCdEf0123456789XyZ");
    let http = d.http(&resolved, open).unwrap();
    assert_eq!(
        http.public.get("origin").map(String::as_str),
        Some("https://na1-sandbox.api.commerce.adobe.com"),
        "auth on the origin"
    );
    assert_eq!(
        d.projection(&resolved, "https://na1-sandbox.api.commerce.adobe.com")["url"],
        endpoint
    );
}

#[test]
fn token_paths_follow_the_service_url() {
    let definition = |auth: serde_json::Value| -> Result<Definition, serde_json::Error> {
        serde_json::from_value(serde_json::json!({
            "id":"integration","label":"Shop","auth":auth,
            "service_url":{"label":"API base URL","path":true},
            "fields":[{"name":"client_id","label":"Client ID","secret":false},
                      {"name":"client_secret","label":"Client secret","secret":true}]
        }))
    };
    let auth = |extra: serde_json::Value| {
        let mut auth = serde_json::json!({"kind":"oauth2_client_credentials",
            "client_id":"client_id","client_secret":"client_secret"});
        auth.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        auth
    };
    let hosts = BTreeSet::from(["auth.example".to_owned()]);
    let d = definition(auth(serde_json::json!({"token_path":"/oauth/token"}))).unwrap();
    d.validate(&BTreeSet::new(), true).unwrap();
    assert!(d.oauth() && !d.requires_consent());
    assert_eq!(d.auth.token_host(), None, "no second host to approve");

    for bad in [
        serde_json::json!({}),
        serde_json::json!({"token_path":"/oauth/token","token_url":"https://auth.example/token"}),
        serde_json::json!({"token_path":""}),
        serde_json::json!({"token_path":"/"}),
        serde_json::json!({"token_path":"oauth/token"}),
        serde_json::json!({"token_path":"//evil.example/token"}),
        serde_json::json!({"token_path":"/oauth/../token"}),
        serde_json::json!({"token_path":"/oauth/token/"}),
        serde_json::json!({"token_path":"/oauth%2ftoken"}),
        serde_json::json!({"token_path":"/oauth/token?x=1"}),
        serde_json::json!({"token_path":"/oauth/token#x"}),
        serde_json::json!({"token_path":"/@evil.example"}),
        serde_json::json!({"token_path":format!("/{}", "a".repeat(256))}),
    ] {
        let d = definition(auth(bad.clone())).unwrap();
        assert!(d.validate(&hosts, true).is_err(), "{bad}");
    }
    let mut fixed = d.clone();
    fixed.origin = Some("https://auth.example".into());
    fixed.service_url = None;
    assert!(fixed.validate(&hosts, true).is_err(), "fixed origin");
    assert!(
        definition(serde_json::json!({"kind":"oauth2_authorization_code",
            "client_id":"client_id","client_secret":"client_secret","scope":"a",
            "authorization_url":"https://auth.example/a","token_path":"/token","routes":[]}))
        .is_err(),
        "consent keeps fixed endpoints"
    );

    // Type IDs and link fingerprints hash this form.
    let url = definition(auth(
        serde_json::json!({"token_url":"https://auth.example/token","scope":"read"}),
    ))
    .unwrap();
    assert_eq!(
        serde_json::to_string(&url.auth).unwrap(),
        r#"{"kind":"oauth2_client_credentials","client_id":"client_id","client_secret":"client_secret","token_url":"https://auth.example/token","scope":"read"}"#
    );

    let open = Destinations {
        hosts: &[],
        from_credentials: true,
    };
    let account = |url: &str| {
        let input = PublicMeta::from([
            ("origin".into(), url.into()),
            ("client_id".into(), "abc".into()),
            ("client_secret".into(), "s3cret".into()),
        ]);
        let (public, secrets) = d.split(input, true, &ExternalFields::new(), open).unwrap();
        Resolved {
            kind: "plugin:x".into(),
            public,
            secrets,
        }
    };
    for (url, token) in [
        ("https://one.example", "https://one.example/oauth/token"),
        (
            "https://two.example/sub/api/",
            "https://two.example/sub/api/oauth/token",
        ),
    ] {
        let request = d.token_request(&account(url), open).unwrap();
        assert_eq!(request.kind, crate::oauth::CLIENT_CREDENTIALS);
        assert_eq!(
            request.public.get("tokenUrl").map(String::as_str),
            Some(token)
        );
        assert_eq!(request.secrets.get("clientSecret"), Some("s3cret"));
    }
    let source = account("https://one.example/api");
    let approved = ["one.example".to_owned()];
    assert!(
        d.token_request(&source, Destinations::hosts(&approved))
            .is_some()
    );
    let other = ["two.example".to_owned()];
    assert!(
        d.token_request(&source, Destinations::hosts(&other))
            .is_none(),
        "destination no longer approved"
    );
    let mut broken = account("https://one.example/api");
    broken.public.insert("service_path".into(), "/../x".into());
    assert!(d.token_request(&broken, open).is_none());
}

#[test]
fn oauth1_needs_three_secrets_and_a_listed_signature_method() {
    use serde_json::json;
    let data = json!({"id":"oauth1","label":"Shop","expose":true,"service_url":{"path":true},
        "fields":[
            {"name":"consumer_key","label":"Key","secret":false},
            {"name":"consumer_secret","label":"Secret","secret":true},
            {"name":"access_token","label":"Token","secret":true},
            {"name":"token_secret","label":"Token secret","secret":true},
            {"name":"method","label":"Method","secret":false,"default":"HMAC-SHA256","options":[
                {"value":"HMAC-SHA256","label":"SHA-256"},{"value":"HMAC-SHA1","label":"SHA-1"}]}],
        "auth":{"kind":"oauth1","consumer_key":"consumer_key","consumer_secret":"consumer_secret",
            "token":"access_token","token_secret":"token_secret","signature_method":"method"}});
    let check = |change: &dyn Fn(&mut serde_json::Value)| {
        let mut data = data.clone();
        change(&mut data);
        serde_json::from_value::<Definition>(data)
            .is_ok_and(|d| d.validate(&BTreeSet::new(), true).is_ok())
    };
    assert!(check(&|_| {}));
    let one = json!([{"value":"HMAC-SHA1","label":"SHA-1"}]);
    assert!(check(&|d| {
        d["fields"][4]["options"] = one.clone();
        d["fields"][4]["default"] = json!("HMAC-SHA1");
    }));
    assert!(
        !check(&|d| d["fields"][4]["options"] = one.clone()),
        "default not offered"
    );
    for (field, key, value) in [
        (0, "secret", json!(true)),
        (1, "secret", json!(false)),
        (2, "secret", json!(false)),
        (3, "required", json!(false)),
        (3, "name", json!("other")),
        (4, "secret", json!(true)),
        (4, "required", json!(false)),
        (4, "default", json!(null)),
        (4, "options", json!([])),
        (
            4,
            "options",
            json!([{"value":"HMAC-SHA256","label":"A"},{"value":"PLAINTEXT","label":"B"}]),
        ),
    ] {
        assert!(
            !check(&|d| d["fields"][field][key] = value.clone()),
            "{field} {key} {value}"
        );
    }
    for (key, value) in [
        ("token", "token_secret"),
        ("token", "consumer_key"),
        ("consumer_key", "method"),
        ("signature_method", "consumer_key"),
        ("signature_method", "missing"),
        ("extra", "x"),
    ] {
        assert!(!check(&|d| d["auth"][key] = json!(value)), "{key}={value}");
    }
    assert!(!check(&|d| {
        d["auth"].as_object_mut().unwrap().remove("token_secret");
    }));

    let d: Definition = serde_json::from_value(data.clone()).unwrap();
    let open = Destinations {
        hosts: &[],
        from_credentials: true,
    };
    let input = |token: &str| {
        PublicMeta::from(
            [
                ("origin", "https://shop.example/sub"),
                ("consumer_key", "ck"),
                ("consumer_secret", "SENTINEL-1"),
                ("access_token", token),
                ("token_secret", "SENTINEL-3"),
            ]
            .map(|(k, v)| (k.into(), v.into())),
        )
    };
    for bad in ["", "SENTINEL 2", "SENTINEL-2\n"] {
        let error = d
            .split(input(bad), true, &ExternalFields::new(), open)
            .err()
            .unwrap();
        assert!(!error.to_string().contains("SENTINEL"));
    }
    let (public, secrets) = d
        .split(input("SENTINEL-2"), true, &ExternalFields::new(), open)
        .unwrap();
    let mut source = Resolved {
        kind: "plugin:x".into(),
        public,
        secrets,
    };
    assert!(
        !d.projection(&source, "https://shop.example")
            .to_string()
            .contains("SENTINEL")
    );
    let http = d.http(&source, open).unwrap();
    assert_eq!(http.kind, OAUTH1);
    assert_eq!(http.public["signatureMethod"], "HMAC-SHA256");
    assert_eq!(http.secrets.get("token"), Some("SENTINEL-2"));
    assert!(!format!("{:?}", http.public).contains("SENTINEL"));
    source.public.remove("method");
    assert!(d.http(&source, open).is_err(), "never guess the method");
}
