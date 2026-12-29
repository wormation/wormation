//! Tenant packages are immutable. The editor saves the qualified kind rather
//! than a floating version, so the worker can resolve it from a run snapshot.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use wormation_credentials::plugin::{Binding, Definition, Recipe};
use wormation_db::{PgPool, Uuid, plugins};
use wormation_nodes::{CredentialField, HTTP_CREDENTIALS, HttpOptions, Node, Registry};

use super::{Compiled, ComponentNode, Limits, Runtime, icon, valid_identifier};

const PREFIX: &str = "tenantpkg.";
const MAX_UPLOAD_BYTES: usize = 24 * 1024 * 1024;
/// Compiled plugins kept by default. A larger catalog raises the limit, up to
/// `MAX_CACHE_ENTRIES`, so that loading it cannot evict its own components.
const CACHE_ENTRIES: usize = 16;
const MAX_CACHE_ENTRIES: usize = 128;
const FAILED_COOLDOWN: Duration = Duration::from_secs(30);
const COMPILE_MSG_WAITING: &str = "Waiting for the worker’s compiler.";
const COMPILE_MSG_COMPILING: &str =
    "Compiling the component with Wasmtime and loading node descriptors.";
const COMPILE_MSG_LOADED: &str = "Component loaded.";
const CREDENTIAL_FIELDS: &[CredentialField] = &[CredentialField {
    field: "credential",
    types: HTTP_CREDENTIALS,
    required: false,
}];

type Fingerprint = [u8; 32];
type Loaded = (Arc<Runtime>, Arc<Compiled>);

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub id: String,
    pub version: String,
    pub kinds: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub execution: BTreeMap<String, super::extended::Policy>,
    /// A data-only credential contract, never executable.
    #[serde(default, skip_serializing_if = "is_false")]
    pub credential_provider: bool,
    /// Exact provider ID, SemVer and contract SHA-256. The resolved snapshot
    /// is signed with the consumer and rehashed during installation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requires_provider: Option<String>,
    /// Optional restriction on a provider's fixed hosts, signed by the consumer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consumer_hosts: Option<BTreeSet<String>>,
    #[serde(default)]
    pub hosts: BTreeSet<String>,
    #[serde(default)]
    pub http_credential: bool,
    /// Administrators may approve hosts beyond `hosts`. Omitted from the
    /// signed bytes when false so existing signatures stay valid.
    #[serde(default, skip_serializing_if = "is_false")]
    pub tenant_hosts: bool,
    /// Credentials of origin-less types may point to any public HTTPS
    /// origin, and the plugin may call the origin of the selected credential.
    #[serde(default, skip_serializing_if = "is_false")]
    pub hosts_from_credentials: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub credential_types: Vec<Definition>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub credential_bindings: Vec<Binding>,
    /// Package icon: a built-in icon name or `plugin:<name>` of `icons`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// SVG icons by name. `plugin pack` replaces file paths with markup, so
    /// bundles always carry markup.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub icons: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}

/// Largest manifest, including inline icons, in a bundle or upload.
pub const MAX_MANIFEST: usize = 96 * 1024;
pub(crate) const MAX_ICONS: usize = 8;

fn is_false(value: &bool) -> bool {
    !value
}

/// Maximum number of approved hosts per plugin version.
pub const MAX_HOSTS: usize = 32;

/// An exact HTTPS authority, optionally including a non-default port.
pub fn valid_host(host: &str) -> bool {
    !host.contains('*')
        && host.len() <= 253
        && reqwest::Url::parse(&format!("https://{host}")).is_ok_and(|url| {
            url.port() != Some(0) && url.origin().ascii_serialization() == format!("https://{host}")
        })
}

pub struct Prepared {
    pub signer: Option<String>,
    pub manifest: Manifest,
    pub digest: Fingerprint,
    pub qualified_kinds: Vec<String>,
    /// Callback triggers by qualified kind.
    pub callback_triggers: BTreeMap<String, wormation_triggers::callback::Declaration>,
    pub lookups: serde_json::Value,
}

impl Manifest {
    pub(crate) fn requested_hosts(&self) -> &BTreeSet<String> {
        self.consumer_hosts.as_ref().unwrap_or(&self.hosts)
    }

    pub(crate) fn contract_digest(&self) -> Fingerprint {
        let bytes = serde_json::to_vec(&(
            "wormation-provider-v1",
            &self.credential_types,
            &self.hosts,
            self.tenant_hosts,
            self.hosts_from_credentials,
        ))
        .expect("serializable credential contract");
        Sha256::digest(bytes).into()
    }

    /// Apply only at admission. Installed versions still validate and execute.
    pub(crate) fn check_new_install(&self) -> Result<()> {
        ensure!(
            !(self.credential_provider && self.id == "google")
                && !plugins::legacy_google_pin(self.requires_provider.as_deref()),
            plugins::GOOGLE_PROVIDER_RETIRED
        );
        Ok(())
    }

    pub fn provider_pin(&self) -> Option<String> {
        if self.credential_provider {
            Some(format!(
                "{}@{}#{}",
                self.id,
                self.version,
                hex::encode(self.contract_digest())
            ))
        } else {
            self.requires_provider.clone()
        }
    }

    pub(crate) fn resolve_provider(&mut self, provider: Manifest) -> Result<()> {
        provider.validate()?;
        ensure!(
            provider.credential_provider,
            "expected a data-only credential provider"
        );
        let pin = provider.provider_pin().expect("provider has a pin");
        let reference = self
            .requires_provider
            .as_deref()
            .context("declare requires_provider in the consumer")?;
        ensure!(
            reference == pin || reference == format!("{}@{}", provider.id, provider.version),
            "provider does not match the declared dependency"
        );
        ensure!(
            self.credential_types.is_empty()
                && self.hosts.is_empty()
                && !self.tenant_hosts
                && !self.hosts_from_credentials,
            "provider owns credential types and destination policy"
        );
        self.credential_types = provider.credential_types;
        self.hosts = provider.hosts;
        self.tenant_hosts = provider.tenant_hosts;
        self.hosts_from_credentials = provider.hosts_from_credentials;
        self.requires_provider = Some(pin);
        Ok(())
    }

    /// Only bound provider types belong in a consumer's permissions or preview.
    /// The full contract remains part of the verified pin and recipe hash.
    pub(crate) fn requested_types(&self) -> impl Iterator<Item = &Definition> {
        self.credential_types.iter().filter(|definition| {
            self.requires_provider.is_none()
                || self
                    .credential_bindings
                    .iter()
                    .any(|b| b.local_id == definition.id)
        })
    }

    pub fn recipes(&self, digest: &Fingerprint) -> plugins::Recipes {
        self.requested_types()
            .map(|definition| {
                let bytes = serde_json::to_vec(&(
                    &self.id,
                    &self.version,
                    digest,
                    &self.credential_types,
                    &self.credential_bindings,
                    &definition.id,
                ))
                .expect("serializable credential contract");
                let mut hash = Sha256::new();
                hash.update(bytes);
                if let Some(pin) = self.provider_pin() {
                    hash.update(pin);
                }
                let id = format!("plugin:{}", hex::encode(hash.finalize()));
                let bindings = self
                    .credential_bindings
                    .iter()
                    .filter(|b| b.local_id == definition.id)
                    .cloned()
                    .collect();
                (
                    id,
                    Recipe {
                        definition: definition.clone(),
                        bindings,
                    },
                )
            })
            .collect()
    }

    pub(super) fn validate_component(&self, compiled: &Compiled) -> Result<()> {
        self.validate_exports(&compiled.descriptors)?;
        ensure!(
            self.execution == compiled.policies,
            "execution policies must match the component descriptors"
        );
        Ok(())
    }

    pub(crate) fn validate_exports(
        &self,
        descriptors: &[wormation_nodes::NodeDescriptor],
    ) -> Result<()> {
        super::validate_forms(descriptors)?;
        let kinds = descriptors
            .iter()
            .map(|d| d.kind.as_ref())
            .collect::<BTreeSet<_>>();
        ensure!(
            kinds == self.kinds.iter().map(String::as_str).collect(),
            "manifest kinds do not match the component exports"
        );
        for d in descriptors {
            for route in d.config_schema["lookups"]
                .as_object()
                .into_iter()
                .flat_map(|r| r.values())
            {
                if self.requires_provider.is_some()
                    || self.credential_bindings.iter().any(|b| {
                        b.kinds.iter().any(|k| k == &*d.kind)
                            && self
                                .credential_types
                                .iter()
                                .any(|t| t.id == b.local_id && t.requires_consent())
                    })
                {
                    let mut bindings = self
                        .credential_bindings
                        .iter()
                        .filter(|b| b.kinds.iter().any(|k| k == &*d.kind));
                    let lookup = bindings
                        .next()
                        .filter(|b| b.required)
                        .and_then(|b| self.credential_types.iter().find(|t| t.id == b.local_id))
                        .and_then(|t| t.auth.lookup())
                        .context("provider lookup needs a required OAuth lookup binding")?;
                    ensure!(
                        bindings.next().is_none()
                            && route.get("publicHost").is_none()
                            && route.get("connection").is_none()
                            && route["path"] == lookup.path,
                        "provider lookup must match the single bound OAuth lookup path"
                    );
                    continue;
                }
                if let Some(host) = route["publicHost"].as_str() {
                    ensure!(
                        self.hosts.contains(host)
                            && !self.tenant_hosts
                            && !self.hosts_from_credentials
                            && !self.http_credential
                            && self.requires_provider.is_none()
                            && !self
                                .credential_bindings
                                .iter()
                                .any(|b| b.kinds.iter().any(|k| k == &*d.kind)),
                        "public lookups require a fixed host and an unbound kind"
                    );
                    continue;
                }
                let Some(id) = route["connection"].as_str() else {
                    ensure!(
                        self.http_credential
                            || self
                                .credential_bindings
                                .iter()
                                .any(|b| b.kinds.iter().any(|k| k == &*d.kind)),
                        "declared lookups require a bound HTTP connection"
                    );
                    continue;
                };
                use wormation_credentials::plugin::Auth;
                let definition = self
                    .credential_types
                    .iter()
                    .find(|t| t.id == id)
                    .context("lookup connection type is missing")?;
                ensure!(
                    matches!(
                        definition.auth,
                        Auth::Bearer { .. }
                            | Auth::Header { .. }
                            | Auth::Basic { .. }
                            | Auth::OAuth2ClientCredentials { .. }
                    ) && self
                        .credential_bindings
                        .iter()
                        .any(|b| b.local_id == id && b.kinds.iter().any(|k| k == &*d.kind)),
                    "lookup connection must be bound to this kind"
                );
                if let Some(name) = route["inherit"].as_str() {
                    ensure!(
                        definition
                            .fields
                            .iter()
                            .any(|f| f.name == name && !f.secret),
                        "lookup scope requires a public connection field"
                    );
                }
            }
            if d.config_schema.get("protectedHttp").is_some() {
                ensure!(
                    self.http_credential && self.credential_bindings.is_empty(),
                    "protected HTTP needs a dedicated connection"
                );
            }
            self.check_icon_reference(&d.icon)
                .with_context(|| format!("icon of {}", d.kind))?;
            if self
                .credential_bindings
                .iter()
                .any(|b| b.kinds.iter().any(|k| k == &*d.kind))
            {
                ensure!(
                    !d.config_schema["fields"]
                        .as_array()
                        .is_some_and(|fields| fields.iter().any(|f| f["name"] == "credential")),
                    "credential is a host-owned field"
                );
            }
        }
        Ok(())
    }

    pub(crate) fn validate(&self) -> Result<()> {
        match self.protocol.as_deref() {
            None => ensure!(
                self.execution.is_empty(),
                "execution requires protocol 0.3.0"
            ),
            Some("0.3.0") => ensure!(
                !self.credential_provider && self.execution.keys().eq(self.kinds.iter()),
                "protocol 0.3.0 requires one execution policy per kind"
            ),
            Some(_) => anyhow::bail!("unsupported plugin protocol; upgrade the host"),
        }
        ensure!(
            self.id.len() <= 64 && valid_identifier(&self.id),
            "invalid plugin package id"
        );
        self.glyphs()?;
        if let Some(icon) = &self.icon {
            self.check_icon_reference(icon).context("package icon")?;
        }
        ensure!(self.version.len() <= 64, "plugin version is too long");
        semver::Version::parse(&self.version).context("use a semantic version such as 1.0.0")?;
        if self.credential_provider {
            ensure!(
                self.kinds.is_empty()
                    && self.credential_bindings.is_empty()
                    && !self.credential_types.is_empty()
                    && self.requires_provider.is_none(),
                "providers declare credential types without nodes, bindings or dependencies"
            );
        } else {
            ensure!(
                (1..=64).contains(&self.kinds.len())
                    && self.kinds.iter().all(|kind| kind.len() <= 100),
                "declare 1 to 64 plugin node kinds"
            );
        }
        if let Some(pin) = &self.requires_provider {
            let (identity, digest) = pin
                .split_once('#')
                .context("pack with --provider-manifest to pin the credential contract")?;
            let (id, version) = identity
                .split_once('@')
                .context("expected provider@version#sha256")?;
            ensure!(
                valid_identifier(id)
                    && id.len() <= 64
                    && id != self.id
                    && version.len() <= 64
                    && semver::Version::parse(version).is_ok()
                    && !self.credential_types.is_empty()
                    && !self.credential_bindings.is_empty()
                    && digest == hex::encode(self.contract_digest()),
                "invalid provider identity or credential contract digest"
            );
        }
        if let Some(subset) = &self.consumer_hosts {
            let hosts = subset.iter().cloned().collect::<Vec<_>>();
            ensure!(
                self.requires_provider.is_some()
                    && !self.tenant_hosts
                    && !self.hosts_from_credentials
                    && !subset.is_empty()
                    && subset.is_subset(&self.hosts)
                    && self
                        .credential_types
                        .iter()
                        .filter(|d| { self.credential_bindings.iter().any(|b| b.local_id == d.id) })
                        .all(|d| d
                            .granted(wormation_credentials::plugin::Destinations::hosts(&hosts))),
                "consumer_hosts must be a fixed provider subset covering all bound credentials"
            );
        }
        ensure!(
            self.hosts.len() <= MAX_HOSTS,
            "plugin may request up to 32 HTTP hosts"
        );
        for host in &self.hosts {
            ensure!(
                valid_host(host),
                "use an exact HTTPS host with optional non-default port, no path or wildcard"
            );
        }
        ensure!(
            !self.http_credential || !self.hosts.is_empty() || self.tenant_hosts,
            "HTTP credentials require at least one requested host or tenant_hosts"
        );
        ensure!(
            self.credential_types.len() <= 16
                && (self.credential_types.is_empty() || !self.http_credential),
            "request up to 16 credential types without http_credential"
        );
        let mut ids = HashSet::new();
        for d in &self.credential_types {
            if matches!(
                d.auth,
                wormation_credentials::plugin::Auth::SecretPath { .. }
                    | wormation_credentials::plugin::Auth::Webhook { .. }
            ) {
                ensure!(
                    self.protocol.is_some()
                        && self
                            .credential_bindings
                            .iter()
                            .filter(|b| b.local_id == d.id)
                            .all(|b| b.required
                                && b.kinds.iter().all(|k| self.execution.get(k).is_some_and(
                                    |p| p.requires.contains("http")
                                        && !p.requires.contains("binary-upload")
                                        && !p.requires.contains("binary-download")
                                ))),
                    "secret URL authentication requires a dedicated protocol 0.3 HTTP binding"
                );
            }
            if d.requires_consent() {
                ensure!(
                    self.credential_provider
                        || (self.protocol.is_some()
                            && !self.tenant_hosts
                            && !self.hosts_from_credentials),
                    "authorization code requires a provider or a fixed-host protocol 0.3.0 plugin"
                );
            }
            d.validate(
                &self.hosts,
                self.tenant_hosts || self.hosts_from_credentials,
            )
            .map_err(anyhow::Error::msg)?;
            ensure!(
                ids.insert(&d.id)
                    && (self.credential_provider
                        || self.requires_provider.is_some()
                        || self.credential_bindings.iter().any(|b| b.local_id == d.id)),
                "duplicate or unbound credential type"
            );
        }
        ensure!(
            !self.hosts_from_credentials
                || self
                    .credential_types
                    .iter()
                    .any(Definition::credential_origin),
            "hosts_from_credentials needs a credential type without origin"
        );
        // A kind may accept several types (one binding per type), so a node
        // can offer different connections, such as a token and an OAuth type.
        // `required` must agree for all bindings of a kind.
        let mut bound = HashSet::new();
        for (kind, policy) in &self.execution {
            if policy.requires.iter().any(|op| op.starts_with("choices:")) {
                use wormation_credentials::plugin::Auth;
                let eligible = self.credential_types.iter().any(|d| {
                    let supported = if self.requires_provider.is_some() || d.requires_consent() {
                        d.auth.lookup().is_some()
                    } else {
                        matches!(
                            d.auth,
                            Auth::Bearer { .. }
                                | Auth::Header { .. }
                                | Auth::Basic { .. }
                                | Auth::OAuth2ClientCredentials { .. }
                        )
                    };
                    supported
                        && self
                            .credential_bindings
                            .iter()
                            .any(|b| b.local_id == d.id && b.kinds.contains(kind))
                });
                // validate_exports verifies the source of each route against the component.
                let public = !self.http_credential
                    && !self.tenant_hosts
                    && !self.hosts_from_credentials
                    && !self.hosts.is_empty()
                    && !self
                        .credential_bindings
                        .iter()
                        .any(|b| b.kinds.contains(kind));
                ensure!(
                    policy.forge().is_none()
                        && (self.requires_provider.is_none() || eligible)
                        && (public
                            || policy.requires.contains("binary-upload") && eligible
                            || policy.requires.contains("http")
                                && (self.http_credential || eligible)),
                    "declared lookups require a bound HTTP connection or fixed public host"
                );
            }
            if policy.requires.iter().any(|op| op.starts_with("lookup:")) {
                ensure!(
                    self.http_credential
                        && !self
                            .credential_bindings
                            .iter()
                            .any(|b| b.kinds.contains(kind)),
                    "choice lookups require a native HTTP connection"
                );
            }
            ensure!(
                !policy
                    .requires
                    .contains(wormation_triggers::callback::REQUIREMENT)
                    || (policy.requires.len() == 1
                        && !self
                            .credential_bindings
                            .iter()
                            .any(|b| b.kinds.contains(kind))),
                "a callback trigger cannot use credentials or other operations"
            );
            ensure!(
                !policy
                    .requires
                    .iter()
                    .any(|op| plugins::retired_operation(op)),
                "plugin requires a retired operation; install a newer version"
            );
            if policy.requires.contains("http-alternative") {
                let mut origins = BTreeSet::new();
                for b in self
                    .credential_bindings
                    .iter()
                    .filter(|b| b.kinds.contains(kind))
                {
                    let def = self
                        .credential_types
                        .iter()
                        .find(|d| d.id == b.local_id)
                        .context("missing provider credential type")?;
                    ensure!(
                        b.required && def.requires_consent(),
                        "HTTP alternatives require mandatory consent bindings"
                    );
                    origins.insert(
                        def.origin
                            .as_deref()
                            .context("missing fixed provider origin")?,
                    );
                }
                ensure!(
                    origins.len() == 1,
                    "HTTP alternatives require one fixed OAuth origin"
                );
            }
            ensure!(
                self.http_credential || !policy.requires.contains("required-http-credential"),
                "required-http-credential needs http_credential"
            );
        }
        let mut required = std::collections::HashMap::new();
        for b in &self.credential_bindings {
            for kind in &b.kinds {
                if let Some(policy) = self.execution.get(kind) {
                    ensure!(
                        policy.requires.iter().any(|r| matches!(
                            r.as_str(),
                            "http" | "binary-download" | "binary-upload"
                        )),
                        "credential binding requires a network operation for {kind}"
                    );
                }
            }
            ensure!(
                ids.contains(&b.local_id)
                    && !b.kinds.is_empty()
                    && b.kinds.iter().all(|k| {
                        self.kinds.contains(k)
                            && bound.insert((k, &b.local_id))
                            && *required.entry(k).or_insert(b.required) == b.required
                    }),
                "unknown or duplicate credential binding, or conflicting required flags"
            );
        }
        Ok(())
    }

    /// Public signing identity required by this host, also used to flag stale previews.
    pub fn trusted_signer() -> Option<String> {
        std::env::var("WORMATION_PLUGIN_SIGNING_KEY")
            .ok()
            .filter(|key| !key.is_empty())
            .map(|key| key.to_ascii_lowercase())
    }

    fn verify(&mut self, digest: Fingerprint) -> Result<Option<String>> {
        let trusted = Self::trusted_signer();
        self.verify_with_key(digest, trusted.clone())?;
        Ok(trusted)
    }

    fn verify_with_key(&mut self, digest: Fingerprint, trusted: Option<String>) -> Result<()> {
        let signature = self.signature.take();
        match (trusted, signature) {
            (Some(trusted), Some(signature)) => {
                let trusted: [u8; 32] = hex::decode(trusted)?
                    .try_into()
                    .map_err(|_| anyhow::anyhow!("expected a 32-byte Ed25519 public key"))?;
                let signature = Signature::from_slice(&hex::decode(signature)?)?;
                VerifyingKey::from_bytes(&trusted)?
                    .verify_strict(&self.signing_message(digest)?, &signature)
                    .context("plugin signature is invalid")
            }
            (Some(_), None) => anyhow::bail!("this installation requires a signed plugin"),
            (None, Some(_)) => anyhow::bail!("no plugin signing key is trusted"),
            (None, None) => Ok(()),
        }
    }

    /// Validated icons by name.
    pub fn glyphs(&self) -> Result<BTreeMap<String, icon::Glyph>> {
        ensure!(
            self.icons.len() <= MAX_ICONS,
            "a plugin may ship up to {MAX_ICONS} icons"
        );
        self.icons
            .iter()
            .map(|(name, markup)| {
                ensure!(
                    icon::valid_name(name),
                    "icon name {name:?} must be kebab-case with at most 32 characters"
                );
                ensure!(
                    markup.trim_start().starts_with('<'),
                    "icon {name} must be SVG markup; `plugin pack` inlines icon files"
                );
                let glyph = icon::parse(markup).with_context(|| format!("icon {name}"))?;
                Ok((name.clone(), glyph))
            })
            .collect()
    }

    /// A descriptor or package icon: `plugin:<name>` must name one of
    /// `icons`. Other values are built-in names that the Admin UI resolves
    /// (unknown ones show a generic icon), as before.
    fn check_icon_reference(&self, value: &str) -> Result<()> {
        ensure!(value.len() <= 64, "icon names are limited to 64 characters");
        if let Some(name) = value.strip_prefix(icon::PREFIX) {
            ensure!(
                self.icons.contains_key(name),
                "unknown plugin icon {name:?}; declare it under [icons]"
            );
        }
        Ok(())
    }

    /// Replaces icon file paths, relative to `base`, with validated canonical
    /// markup. Inline markup is canonicalized as well.
    pub fn inline_icons(&mut self, base: &std::path::Path) -> Result<()> {
        for (name, value) in &mut self.icons {
            let markup = if value.trim_start().starts_with('<') {
                value.clone()
            } else {
                let path = base.join(&*value);
                let metadata = std::fs::metadata(&path)
                    .with_context(|| format!("read icon {name} from {}", path.display()))?;
                ensure!(
                    metadata.len() <= icon::MAX_MARKUP as u64,
                    "icon {name} exceeds {} KiB",
                    icon::MAX_MARKUP / 1024
                );
                std::fs::read_to_string(&path)
                    .with_context(|| format!("read icon {name} from {}", path.display()))?
            };
            *value = icon::parse(&markup)
                .with_context(|| format!("icon {name}"))?
                .to_svg();
        }
        Ok(())
    }

    pub(crate) fn signing_message(&self, digest: Fingerprint) -> Result<Vec<u8>> {
        let mut signed = b"rustmation-plugin-v1\0".to_vec();
        signed.extend_from_slice(&serde_json::to_vec(self)?);
        signed.extend_from_slice(&digest);
        Ok(signed)
    }
}

#[test]
fn consumer_host_subset_keeps_the_full_pin() {
    let provider: Manifest = toml::from_str(
        r#"
        id = "shared"
        version = "1.0.0"
        credential_provider = true
        kinds = []
        hosts = ["api.example", "other.example"]
        [[credential_types]]
        id = "account"
        label = "Account"
        origin = "https://api.example"
        fields = [{ name = "token", label = "Token", secret = true }]
        auth = { kind = "bearer", token = "token" }
    "#,
    )
    .unwrap();
    let mut consumer: Manifest = toml::from_str(
        r#"
        id = "reader"
        version = "1.0.0"
        kinds = ["reader.list"]
        requires_provider = "shared@1.0.0"
        consumer_hosts = ["api.example"]
        [[credential_bindings]]
        type = "account"
        kinds = ["reader.list"]
    "#,
    )
    .unwrap();
    let pin = provider.provider_pin();
    consumer.resolve_provider(provider).unwrap();
    consumer.validate().unwrap();
    assert_eq!(consumer.provider_pin(), pin);
    assert_eq!(consumer.requested_hosts().len(), 1);
    for host in ["other.example", "foreign.example"] {
        consumer.consumer_hosts = Some([host.to_owned()].into());
        assert!(consumer.validate().is_err());
    }
    consumer.consumer_hosts = None;
    consumer.validate().unwrap();
    assert_eq!(consumer.requested_hosts().len(), 2);
}

#[test]
fn provider_pin_covers_types_and_destinations_but_not_consumer_bindings() {
    let provider = || {
        toml::from_str::<Manifest>(
            r#"
        id = "shared-shop"
        version = "1.0.0"
        credential_provider = true
        kinds = []
        hosts_from_credentials = true
        [[credential_types]]
        id = "account"
        label = "Shop"
        fields = [{ name = "token", label = "Token", secret = true }]
        auth = { kind = "bearer", token = "token" }
        [[credential_types]]
        id = "unrelated"
        label = "Unrelated"
        fields = [{ name = "key", label = "Key", secret = true }]
        auth = { kind = "bearer", token = "key" }
    "#,
        )
        .unwrap()
    };
    let consumer = |name: &str| {
        let mut m: Manifest = toml::from_str(&format!(
            r#"
            id = "{name}"
            version = "1.0.0"
            kinds = ["{name}.list"]
            requires_provider = "shared-shop@1.0.0"
            [[credential_bindings]]
            type = "account"
            kinds = ["{name}.list"]
            required = true
        "#
        ))
        .unwrap();
        assert!(m.validate().is_err(), "unresolved dependency");
        m.resolve_provider(provider()).unwrap();
        m.validate().unwrap();
        m
    };
    let mut orders = consumer("orders");
    let mut invalid_alternative = consumer("mixed");
    invalid_alternative.protocol = Some("0.3.0".into());
    invalid_alternative.execution.insert(
        "mixed.list".into(),
        super::extended::Policy {
            automatic_retry: false,
            requires: ["http".to_owned(), "http-alternative".to_owned()].into(),
        },
    );
    assert!(
        invalid_alternative
            .validate()
            .unwrap_err()
            .to_string()
            .contains("mandatory consent")
    );
    let mut products = consumer("products");
    assert_eq!(provider().recipes(&[1; 32]).len(), 2);
    let recipes = orders.recipes(&[1; 32]);
    assert_eq!(recipes.len(), 1);
    assert_eq!(recipes.values().next().unwrap().definition.id, "account");
    let mut unbound = consumer("empty");
    unbound.credential_bindings.clear();
    assert!(unbound.validate().is_err());
    unbound = consumer("changed");
    unbound.credential_types[1].label.push('!');
    assert!(unbound.validate().is_err());
    assert_eq!(orders.provider_pin(), provider().provider_pin());
    assert_eq!(products.provider_pin(), orders.provider_pin());
    assert_ne!(
        orders.recipes(&[1; 32]).keys().next(),
        products.recipes(&[1; 32]).keys().next()
    );
    orders.credential_types[0].expose = true;
    assert!(orders.validate().is_err(), "mutated definition");
    products.hosts.insert("other.example".into());
    assert!(products.validate().is_err(), "mutated destination policy");
    let mut invalid = provider();
    invalid.kinds.insert("orders.list".into());
    assert!(invalid.validate().is_err(), "provider cannot export nodes");
    invalid.kinds.clear();
    invalid.requires_provider = orders.provider_pin();
    assert!(
        invalid.validate().is_err(),
        "provider cannot depend on another provider"
    );
}

#[test]
fn credential_contract_is_bound_to_the_manifest_and_artifact() {
    let mut m: Manifest = toml::from_str(include_str!(
        "../../../examples/plugins/hello/manifest-credential.toml"
    ))
    .unwrap();
    m.validate().unwrap();
    let id = |m: &Manifest, digest| m.recipes(&digest).into_keys().next().unwrap();
    let original = id(&m, [1; 32]);
    let signed = m.signing_message([1; 32]).unwrap();
    assert_ne!(original, id(&m, [2; 32]));
    m.credential_bindings[0].required = false;
    assert_ne!(original, id(&m, [1; 32]));
    assert_ne!(signed, m.signing_message([1; 32]).unwrap());
    m.credential_bindings[0].required = true;
    m.version = "1.1.0".into();
    assert_ne!(original, id(&m, [1; 32]));
    m.http_credential = true;
    assert!(m.validate().is_err());
    m.http_credential = false;
    m.credential_bindings.push(m.credential_bindings[0].clone());
    assert!(m.validate().is_err());
    m.credential_bindings.clear();
    assert!(m.validate().is_err());
}

#[cfg(test)]
const ICON: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor"><polyline points="4 6 10 17.5 16 6"/></svg>"#;

#[test]
fn icons_are_validated_referenced_and_signed() {
    let base = r#"
id = "vash"
version = "1.0.0"
kinds = ["vash.app"]
"#;
    let mut m: Manifest = toml::from_str(base).unwrap();
    m.validate().unwrap();
    let without = m.signing_message([1; 32]).unwrap();
    assert!(!String::from_utf8_lossy(&without).contains("icon"));

    m.icon = Some("server-cog".into());
    m.validate().unwrap();
    m.icon = Some("plugin:vash".into());
    assert!(format!("{:#}", m.validate().unwrap_err()).contains("unknown plugin icon"));
    m.icons.insert("vash".into(), ICON.into());
    m.validate().unwrap();
    assert_ne!(without, m.signing_message([1; 32]).unwrap());
    assert_eq!(m.glyphs().unwrap()["vash"].view_box, "0 0 24 24");

    m.icons.insert("logo".into(), "assets/logo.svg".into());
    assert!(format!("{:#}", m.validate().unwrap_err()).contains("must be SVG markup"));
    m.icons.remove("logo");
    m.icons.insert("Bad_Name".into(), ICON.into());
    assert!(m.validate().is_err());
    m.icons.remove("Bad_Name");
    m.icons.insert(
        "bad".into(),
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1 1"><script/></svg>"#.into(),
    );
    assert!(format!("{:#}", m.validate().unwrap_err()).contains("<script>"));
    m.icons.remove("bad");
    for i in 0..MAX_ICONS {
        m.icons.insert(format!("i{i}"), ICON.into());
    }
    assert!(m.validate().is_err(), "more than {MAX_ICONS} icons");
}

#[test]
fn descriptor_icons_must_name_package_icons() {
    let mut m: Manifest =
        toml::from_str("id = \"vash\"\nversion = \"1.0.0\"\nkinds = [\"vash.app\"]").unwrap();
    let descriptor = |icon: &'static str| wormation_nodes::NodeDescriptor {
        kind: "vash.app".into(),
        display_name: "App".into(),
        category: "vash".into(),
        description: String::new().into(),
        icon: icon.into(),
        inputs: vec!["main".into()],
        outputs: vec!["main".into()],
        dynamic_outputs: false,
        trigger: false,
        config_schema: json!({"fields": []}),
        credentials: &[],
    };
    m.validate_exports(&[descriptor("globe")]).unwrap();
    m.validate_exports(&[descriptor("brand:github")]).unwrap();
    let error = format!(
        "{:#}",
        m.validate_exports(&[descriptor("plugin:vash")])
            .unwrap_err()
    );
    assert!(
        error.contains("icon of vash.app") && error.contains("unknown plugin icon"),
        "{error}"
    );
    m.icons.insert("vash".into(), ICON.into());
    m.validate_exports(&[descriptor("plugin:vash")]).unwrap();

    let icons = serde_json::to_value(m.glyphs().unwrap()).unwrap();
    let mut node = descriptor("plugin:vash");
    attach_icon(&icons, &mut node);
    assert_eq!(node.icon, "package");
    assert_eq!(node.config_schema[ICON_SCHEMA_KEY]["viewBox"], "0 0 24 24");
    let mut builtin = descriptor("globe");
    attach_icon(&icons, &mut builtin);
    assert_eq!(builtin.icon, "globe");
    assert!(builtin.config_schema.get(ICON_SCHEMA_KEY).is_none());
}

#[test]
fn pack_inlines_icon_files_relative_to_the_manifest() {
    let dir = std::env::temp_dir().join(format!("wormation-icons-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("assets")).unwrap();
    std::fs::write(
        dir.join("assets/vash.svg"),
        format!("<?xml version=\"1.0\"?>\n<!-- logo -->\n{ICON}\n"),
    )
    .unwrap();
    let mut m: Manifest = toml::from_str(
        "id = \"vash\"\nversion = \"1.0.0\"\nkinds = [\"vash.app\"]\nicon = \"plugin:vash\"\n[icons]\nvash = \"assets/vash.svg\"\n",
    )
    .unwrap();
    m.inline_icons(&dir).unwrap();
    assert!(m.icons["vash"].starts_with("<svg xmlns="));
    m.validate().unwrap();
    m.icons
        .insert("missing".into(), "assets/missing.svg".into());
    assert!(m.inline_icons(&dir).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn tenant_hosts_and_credential_supplied_origins() {
    let mut m: Manifest = toml::from_str(
        r#"
id = "shop"
version = "1.0.0"
kinds = ["shop.api"]
tenant_hosts = true

[[credential_types]]
id = "token"
label = "Shop token"
fields = [{ name = "token", label = "Token", secret = true }]
auth = { kind = "bearer", token = "token" }
test_path = "/rest/V1/store/storeViews"

[[credential_bindings]]
type = "token"
kinds = ["shop.api"]
"#,
    )
    .unwrap();
    m.validate().unwrap();
    let json = serde_json::to_string(&m).unwrap();
    assert!(json.contains(r#""tenant_hosts":true"#) && !json.contains("origin"));
    let signed = m.signing_message([1; 32]).unwrap();
    let id = m.recipes(&[1; 32]).into_keys().next().unwrap();
    m.tenant_hosts = false;
    assert!(m.validate().is_err(), "no destination at all");
    m.hosts.insert("shop.example".into());
    m.validate().unwrap();
    assert_ne!(signed, m.signing_message([1; 32]).unwrap());
    m.credential_types[0].origin = Some("https://shop.example".into());
    assert_ne!(id, m.recipes(&[1; 32]).into_keys().next().unwrap());
    m.hosts.clear();
    m.tenant_hosts = true;
    assert!(m.validate().is_err(), "fixed origins must be requested");

    let generic: Manifest = serde_json::from_value(json!({
        "id":"g","version":"1.0.0","kinds":["g.api"],"http_credential":true,"tenant_hosts":true
    }))
    .unwrap();
    generic.validate().unwrap();

    let mut open = m;
    open.credential_types[0].origin = None;
    open.tenant_hosts = false;
    open.hosts_from_credentials = true;
    open.validate().unwrap();
    assert!(
        serde_json::to_string(&open)
            .unwrap()
            .contains(r#""hosts_from_credentials":true"#)
    );
    open.credential_types[0].origin = Some("https://shop.example".into());
    open.hosts.insert("shop.example".into());
    assert!(open.validate().is_err(), "needs an origin-less type");

    for host in [
        "shop.example",
        "10.0.0.1",
        "xn--bcher-kva.example",
        "ha.example:8123",
    ] {
        assert!(valid_host(host), "{host}");
    }
    for host in [
        "Shop.example",
        "*.example",
        "shop.example:443",
        "shop.example:0",
        "shop.example:65536",
        "https://shop.example",
        "a/b",
        "",
        "u@h",
    ] {
        assert!(!valid_host(host), "{host}");
    }
}

#[test]
fn connection_credentials_validate_token_hosts_and_keep_old_ids() {
    let mut m: Manifest = toml::from_str(
        r#"
id = "shop"
version = "1.0.0"
kinds = ["shop.api"]
hosts = ["ims.example"]
hosts_from_credentials = true

[[credential_types]]
id = "connection"
label = "Shop connection"
expose = true
fields = [
  { name = "client_id", label = "Client ID", secret = false },
  { name = "client_secret", label = "Client secret", secret = true },
  { name = "platform", label = "Platform", secret = false, default = "paas", options = [
      { value = "paas", label = "PaaS" }, { value = "saas", label = "SaaS" } ] },
]
auth = { kind = "oauth2_client_credentials", client_id = "client_id", client_secret = "client_secret", token_url = "https://ims.example/ims/token/v3", scope = "commerce" }

[[credential_bindings]]
type = "connection"
kinds = ["shop.api"]
"#,
    )
    .unwrap();
    m.validate().unwrap();
    m.hosts.clear();
    assert!(m.validate().is_err(), "the token host must be requested");

    // A manifest without the new keys keeps its recipe ID and signed bytes.
    let legacy: Manifest = toml::from_str(include_str!(
        "../../../examples/plugins/hello/manifest-credential.toml"
    ))
    .unwrap();
    let json = serde_json::to_string(&legacy.credential_types).unwrap();
    assert!(!json.contains("expose") && !json.contains("options") && !json.contains("required"));
    assert!(!json.contains("default"), "{json}");
}

#[test]
fn a_kind_may_accept_several_connection_types() {
    let manifest = |second_required: bool| {
        toml::from_str::<Manifest>(&format!(
            r#"
id = "shop"
version = "1.0.0"
kinds = ["shop.api"]
hosts = ["ims.example"]
hosts_from_credentials = true

[[credential_types]]
id = "token"
label = "Token connection"
fields = [{{ name = "token", label = "Token", secret = true }}]
auth = {{ kind = "bearer", token = "token" }}

[[credential_types]]
id = "oauth"
label = "OAuth connection"
fields = [
  {{ name = "client_id", label = "Client ID", secret = false }},
  {{ name = "client_secret", label = "Client secret", secret = true }},
]
auth = {{ kind = "oauth2_client_credentials", client_id = "client_id", client_secret = "client_secret", token_url = "https://ims.example/token" }}

[[credential_bindings]]
type = "token"
kinds = ["shop.api"]

[[credential_bindings]]
type = "oauth"
kinds = ["shop.api"]
required = {second_required}
"#
        ))
        .unwrap()
    };
    manifest(true).validate().unwrap();
    assert!(
        manifest(false).validate().is_err(),
        "required flags must agree"
    );
    let mut duplicate = manifest(true);
    duplicate.credential_bindings[1].local_id = "token".into();
    assert!(
        duplicate.validate().is_err(),
        "a type is bound to a kind once"
    );
}

#[test]
fn signing_policy_binds_the_manifest_and_component_digest() {
    use ed25519_dalek::{Signer, SigningKey};

    let key = SigningKey::from_bytes(&[7; 32]);
    let trusted = Some(hex::encode(key.verifying_key().as_bytes()));
    let mut manifest: Manifest = serde_json::from_value(json!({
        "id":"demo", "version":"1.0.0", "kinds":["example.demo"]
    }))
    .unwrap();
    let digest = [1; 32];
    assert_eq!(
        serde_json::to_string(&manifest).unwrap(),
        r#"{"id":"demo","version":"1.0.0","kinds":["example.demo"],"hosts":[],"http_credential":false}"#
    );
    assert!(manifest.verify_with_key(digest, trusted.clone()).is_err());
    let signature = hex::encode(
        key.sign(&manifest.signing_message(digest).unwrap())
            .to_bytes(),
    );
    manifest.signature = Some(signature.clone());
    manifest.verify_with_key(digest, trusted.clone()).unwrap();
    manifest.signature = Some(signature.clone());
    assert!(manifest.verify_with_key([2; 32], trusted.clone()).is_err());
    manifest.signature = Some(signature);
    manifest.version = "2.0.0".into();
    assert!(manifest.verify_with_key(digest, trusted).is_err());
}

pub fn is_qualified(kind: &str) -> bool {
    kind.starts_with(PREFIX)
}

pub fn needs_catalog(kind: &str) -> bool {
    is_qualified(kind) || kind.starts_with("devlink.")
}

fn qualify(package: &str, version: &str, digest: &[u8], kind: &str) -> String {
    format!("{PREFIX}{package}.{kind}@{version}:{}", hex::encode(digest))
}

fn compiler_permits() -> usize {
    std::thread::available_parallelism()
        .map(|n| (n.get() / 2).clamp(1, 4))
        .unwrap_or(2)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CompileState {
    Idle,
    Compiling { message: String },
    Ready,
    Failed { message: String },
}

/// Compiled plugins held by this process, across all tenants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CacheUsage {
    pub loaded: usize,
    pub limit: usize,
    pub compiled_bytes: u64,
}

pub enum RunRegistry {
    Ready(Registry),
    Compiling {
        kinds: BTreeSet<String>,
        packages: BTreeSet<String>,
        message: String,
    },
}

#[derive(Clone)]
struct CompileSlot {
    message: String,
    done: tokio::sync::watch::Receiver<Option<Result<Loaded, String>>>,
}

struct CompileGuard {
    cache: Arc<Mutex<Cache>>,
    digest: Fingerprint,
    sender: Option<tokio::sync::watch::Sender<Option<Result<Loaded, String>>>>,
}

impl CompileGuard {
    fn finish(mut self, result: Result<Loaded, String>) {
        if let Some(sender) = self.sender.take() {
            if let Ok(mut cache) = self.cache.lock() {
                if cache
                    .compiling
                    .get(&self.digest)
                    .is_some_and(|slot| slot.done.same_channel(&sender.subscribe()))
                {
                    cache.compiling.remove(&self.digest);
                }
                match &result {
                    Ok((_, compiled)) => {
                        cache.failed.retain(|(d, _, _)| *d != self.digest);
                        let capacity = cache.capacity();
                        store(&mut cache.compiled, capacity, self.digest, compiled.clone());
                    }
                    Err(message) => {
                        cache.failed.retain(|(d, _, _)| *d != self.digest);
                        if cache.failed.len() >= CACHE_ENTRIES {
                            cache.failed.pop_front();
                        }
                        cache
                            .failed
                            .push_back((self.digest, message.clone(), Instant::now()));
                    }
                }
            }
            let _ = sender.send(Some(result));
        }
    }
}

impl Drop for CompileGuard {
    fn drop(&mut self) {
        if let Some(sender) = self.sender.take() {
            if let Ok(mut cache) = self.cache.lock()
                && cache
                    .compiling
                    .get(&self.digest)
                    .is_some_and(|slot| slot.done.same_channel(&sender.subscribe()))
            {
                cache.compiling.remove(&self.digest);
            }
            let _ = sender.send(Some(Err("plugin compiler stopped".into())));
        }
    }
}

#[derive(Clone)]
pub struct Catalog {
    claim: Option<wormation_db::queue::Claim>,
    dev_network: Option<super::http::Network>,
    progress: Option<Arc<dyn Fn(String) + Send + Sync>>,
    cache: Arc<Mutex<Cache>>,
    compiler: Arc<tokio::sync::Semaphore>,
}

impl Default for Catalog {
    fn default() -> Self {
        Self {
            claim: None,
            dev_network: None,
            progress: None,
            cache: Arc::new(Mutex::new(Cache::default())),
            compiler: Arc::new(tokio::sync::Semaphore::new(compiler_permits())),
        }
    }
}

#[derive(Default)]
struct Cache {
    runtime: Option<Arc<Runtime>>,
    compiled: VecDeque<(Fingerprint, Arc<Compiled>)>,
    compiling: HashMap<Fingerprint, CompileSlot>,
    failed: VecDeque<(Fingerprint, String, Instant)>,
    /// Components of the largest catalog loaded so far.
    reserved: usize,
}

impl Cache {
    fn capacity(&self) -> usize {
        self.reserved.clamp(CACHE_ENTRIES, MAX_CACHE_ENTRIES)
    }
}

impl Catalog {
    /// Only worker registries receive a claim. Never put it in the shared cache.
    pub fn for_claim(&self, claim: wormation_db::queue::Claim) -> Self {
        Self {
            claim: Some(claim),
            ..self.clone()
        }
    }

    pub fn with_dev_network(mut self, options: HttpOptions) -> Self {
        self.dev_network = Some(super::http::Network::new(options));
        self
    }

    pub async fn reload_dev(&self, pool: &PgPool, tenant: Uuid, package: &str) -> Result<String> {
        #[cfg(all(feature = "plugin-dev-links", debug_assertions))]
        return crate::dev::reload(self, pool, tenant, package).await;
        #[cfg(not(all(feature = "plugin-dev-links", debug_assertions)))]
        {
            let _ = (pool, tenant, package);
            anyhow::bail!("development plugin links disabled")
        }
    }

    /// Show the access of a project without storing it.
    pub async fn preview_dev(
        &self,
        pool: &PgPool,
        tenant: Uuid,
        path: String,
        component: String,
        hosts: Vec<String>,
    ) -> Result<super::dev_policy::Preview> {
        #[cfg(all(feature = "plugin-dev-links", debug_assertions))]
        return crate::dev::preview(
            self,
            pool,
            tenant,
            crate::dev::Source {
                path,
                component,
                hosts,
                actor: None,
            },
        )
        .await;
        #[cfg(not(all(feature = "plugin-dev-links", debug_assertions)))]
        {
            let _ = (pool, tenant, path, component, hosts);
            anyhow::bail!("development plugin links disabled")
        }
    }

    /// Link a project with the access that its manifest declares.
    pub async fn link_dev(
        &self,
        pool: &PgPool,
        tenant: Uuid,
        actor: Uuid,
        (path, component, hosts): (String, String, Vec<String>),
    ) -> Result<String> {
        #[cfg(all(feature = "plugin-dev-links", debug_assertions))]
        return crate::dev::link(
            self,
            pool,
            tenant,
            crate::dev::Source {
                path,
                component,
                hosts,
                actor: Some(actor),
            },
        )
        .await;
        #[cfg(not(all(feature = "plugin-dev-links", debug_assertions)))]
        {
            let _ = (pool, tenant, actor, path, component, hosts);
            anyhow::bail!("development plugin links disabled")
        }
    }

    /// Share the compiler and cache, but scope reporting to one preview.
    pub fn with_progress(&self, report: impl Fn(String) + Send + Sync + 'static) -> Self {
        Self {
            progress: Some(Arc::new(report)),
            ..self.clone()
        }
    }

    fn report(&self, message: impl Into<String>) {
        if let Some(report) = &self.progress {
            report(message.into());
        }
    }

    /// Validates syntax, signature and exported kind names before a package is stored.
    pub async fn prepare(&self, manifest: Manifest, bytes: Arc<[u8]>) -> Result<Prepared> {
        self.prepare_build(manifest, bytes, false).await
    }

    pub(crate) async fn prepare_build(
        &self,
        mut manifest: Manifest,
        bytes: Arc<[u8]>,
        dev: bool,
    ) -> Result<Prepared> {
        manifest.validate()?;
        if manifest.credential_provider {
            ensure!(
                bytes.is_empty(),
                "a credential provider must not contain a component"
            );
            let digest = manifest.contract_digest();
            let signer = if dev { None } else { manifest.verify(digest)? };
            return Ok(Prepared {
                signer,
                manifest,
                digest,
                qualified_kinds: Vec::new(),
                callback_triggers: BTreeMap::new(),
                lookups: json!({}),
            });
        }
        ensure!(
            !bytes.is_empty() && bytes.len() <= MAX_UPLOAD_BYTES,
            "component upload must be 1 byte to 24 MiB"
        );
        self.report(format!(
            "Decoded {} bytes of WebAssembly. Checking SHA-256 and signature policy.",
            bytes.len()
        ));
        let digest = Sha256::digest(&bytes).into();
        let signer = if dev { None } else { manifest.verify(digest)? };
        self.report("Manifest and signature policy checks passed.");
        let (_, compiled) = self.compile(digest, bytes).await?;
        self.report("Checking node forms and exported kinds against the manifest.");
        manifest.validate_component(&compiled)?;
        let kinds = &manifest.kinds;
        self.report(format!("Validated {} node export(s).", kinds.len()));
        let qualified = |kind: &str| {
            if dev {
                format!("devlink.{}.{kind}", manifest.id)
            } else {
                qualify(&manifest.id, &manifest.version, &digest, kind)
            }
        };
        let qualified_kinds = kinds.iter().map(|kind| qualified(kind)).collect();
        let mut lookups = json!({});
        for descriptor in &compiled.descriptors {
            let schema = &descriptor.config_schema;
            if let Some(routes) = schema["lookups"].as_object() {
                let mut labels = json!({});
                for field in schema["fields"].as_array().into_iter().flatten() {
                    if let Some(name) = field["name"].as_str() {
                        labels[name] = field["label"].clone();
                    }
                }
                lookups[qualified(&descriptor.kind)] = json!({
                    "kind": descriptor.kind, "labels": labels, "routes": routes
                });
            }
        }
        let callback_triggers = compiled
            .descriptors
            .iter()
            .filter_map(|d| Some((qualified(&d.kind), d.callback_trigger()?)))
            .collect();
        Ok(Prepared {
            signer,
            manifest,
            digest,
            qualified_kinds,
            callback_triggers,
            lookups,
        })
    }

    fn cached(&self, digest: Fingerprint) -> Result<Option<Loaded>> {
        let mut cache = self
            .cache
            .lock()
            .map_err(|_| anyhow::anyhow!("plugin cache poisoned"))?;
        Ok(touch(&mut cache, digest))
    }

    pub fn compile_state(&self, digest: Fingerprint) -> CompileState {
        let Ok(cache) = self.cache.lock() else {
            return CompileState::Failed {
                message: "plugin cache poisoned".into(),
            };
        };
        if cache.runtime.is_some() && cache.compiled.iter().any(|(d, _)| *d == digest) {
            return CompileState::Ready;
        }
        if let Some(slot) = cache.compiling.get(&digest) {
            return CompileState::Compiling {
                message: slot.message.clone(),
            };
        }
        if let Some((_, message, at)) = cache.failed.iter().find(|(d, _, _)| *d == digest)
            && at.elapsed() < FAILED_COOLDOWN
        {
            return CompileState::Failed {
                message: message.clone(),
            };
        }
        CompileState::Idle
    }

    /// Size of a loaded component. Does not compile it or mark it as used.
    pub fn compiled_size(&self, digest: &[u8]) -> Option<u64> {
        let cache = self.cache.lock().ok()?;
        cache
            .compiled
            .iter()
            .find(|(existing, _)| existing.as_slice() == digest)
            .map(|(_, compiled)| compiled.size)
    }

    pub fn cache_usage(&self) -> Option<CacheUsage> {
        let cache = self.cache.lock().ok()?;
        Some(CacheUsage {
            loaded: cache.compiled.len(),
            limit: cache.capacity(),
            compiled_bytes: cache.compiled.iter().map(|(_, c)| c.size).sum(),
        })
    }

    pub fn is_compiling(&self) -> bool {
        self.cache
            .lock()
            .is_ok_and(|cache| !cache.compiling.is_empty())
    }

    fn set_slot_message(
        cache: &Mutex<Cache>,
        digest: Fingerprint,
        done: &tokio::sync::watch::Receiver<Option<Result<Loaded, String>>>,
        message: &str,
    ) {
        if let Ok(mut cache) = cache.lock()
            && let Some(slot) = cache.compiling.get_mut(&digest)
            && slot.done.same_channel(done)
        {
            slot.message = message.to_owned();
        }
    }

    /// Ensures a single background compile task is running for `digest`.
    fn ensure_compiling(
        &self,
        digest: Fingerprint,
        bytes: Arc<[u8]>,
        clear_failed: bool,
    ) -> Result<StartCompile> {
        let (sender, receiver) = {
            let mut cache = self
                .cache
                .lock()
                .map_err(|_| anyhow::anyhow!("plugin cache poisoned"))?;
            if let Some(loaded) = touch(&mut cache, digest) {
                return Ok(StartCompile::Ready(loaded));
            }
            if let Some(slot) = cache.compiling.get(&digest) {
                return Ok(StartCompile::InFlight(slot.clone()));
            }
            if clear_failed {
                cache.failed.retain(|(d, _, _)| *d != digest);
            } else if let Some((_, message, at)) =
                cache.failed.iter().find(|(d, _, _)| *d == digest)
                && at.elapsed() < FAILED_COOLDOWN
            {
                return Ok(StartCompile::Failed(message.clone()));
            } else {
                cache.failed.retain(|(d, _, _)| *d != digest);
            }
            let message = if self.compiler.available_permits() == 0 {
                COMPILE_MSG_WAITING
            } else {
                COMPILE_MSG_COMPILING
            };
            let (sender, receiver) = tokio::sync::watch::channel(None);
            let slot = CompileSlot {
                message: message.to_owned(),
                done: receiver.clone(),
            };
            cache.compiling.insert(digest, slot);
            (sender, receiver)
        };
        let initial_message = if self.compiler.available_permits() == 0 {
            COMPILE_MSG_WAITING
        } else {
            COMPILE_MSG_COMPILING
        };
        let cache = self.cache.clone();
        let compiler = self.compiler.clone();
        let progress = self.progress.clone();
        let done_check = receiver.clone();
        let guard = CompileGuard {
            cache: cache.clone(),
            digest,
            sender: Some(sender),
        };
        tokio::spawn(async move {
            let report = |msg: &str| {
                Self::set_slot_message(&cache, digest, &done_check, msg);
                if let Some(report) = &progress {
                    report(msg.to_owned());
                }
            };
            if compiler.available_permits() == 0 {
                report(COMPILE_MSG_WAITING);
            }
            let permit = match compiler.acquire_owned().await {
                Ok(permit) => permit,
                Err(_) => {
                    guard.finish(Err("plugin compiler closed".into()));
                    return;
                }
            };
            report(COMPILE_MSG_COMPILING);
            let cache_for_task = cache.clone();
            let progress_for_task = progress.clone();
            let done_for_task = done_check.clone();
            let result = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                let runtime = {
                    let mut cache = cache_for_task
                        .lock()
                        .map_err(|_| "plugin cache poisoned".to_owned())?;
                    match &cache.runtime {
                        Some(runtime) => runtime.clone(),
                        None => {
                            let runtime = Runtime::new(
                                Limits::default(),
                                HttpOptions {
                                    deny_private_networks: true,
                                },
                                None,
                            )
                            .map_err(|e| format!("{e:#}"))?;
                            cache.runtime = Some(runtime.clone());
                            runtime
                        }
                    }
                };
                let compiled = Arc::new(runtime.compile(&bytes).map_err(|e| format!("{e:#}"))?);
                Self::set_slot_message(&cache_for_task, digest, &done_for_task, COMPILE_MSG_LOADED);
                if let Some(report) = &progress_for_task {
                    report(COMPILE_MSG_LOADED.to_owned());
                }
                Ok::<_, String>((runtime, compiled))
            })
            .await;
            match result {
                Ok(res) => guard.finish(res),
                Err(_) => guard.finish(Err("plugin compiler stopped".into())),
            }
        });
        Ok(StartCompile::InFlight(CompileSlot {
            message: initial_message.to_owned(),
            done: receiver,
        }))
    }

    async fn compile(&self, digest: Fingerprint, bytes: Arc<[u8]>) -> Result<Loaded> {
        match self.ensure_compiling(digest, bytes, true)? {
            StartCompile::Ready(loaded) => {
                self.report("Reusing the compiled component from memory.");
                Ok(loaded)
            }
            StartCompile::InFlight(mut slot) => {
                self.report(slot.message);
                let result = slot
                    .done
                    .wait_for(Option::is_some)
                    .await
                    .context("plugin compiler stopped")?
                    .clone()
                    .unwrap_or_else(|| Err("plugin compiler stopped".into()));
                result.map_err(anyhow::Error::msg)
            }
            StartCompile::Failed(message) => Err(anyhow::Error::msg(message)),
        }
    }

    /// Enabled versions with a component for the requested kinds. Reserves
    /// cache room for all of them before the caller compiles any.
    async fn load_versions(
        &self,
        pool: &PgPool,
        tenant: Uuid,
        only: Option<&HashSet<&str>>,
    ) -> Result<Vec<plugins::Version>> {
        let mut versions =
            if only.is_some_and(|kinds| kinds.iter().all(|kind| !kind.starts_with("devlink."))) {
                plugins::list(pool, tenant).await?
            } else {
                wormation_db::plugins_dev::runtime_versions(pool, tenant).await?
            };
        versions.retain(|version| {
            // Linked providers have no component to load.
            version.enabled
                && !version.requires_retired_operation()
                && !version.kinds.is_empty()
                && only.is_none_or(|only| {
                    version
                        .kinds
                        .iter()
                        .any(|kind| only.contains(kind.as_str()))
                })
        });
        let digests: HashSet<_> = versions.iter().map(|version| &version.digest).collect();
        self.reserve(digests.len())?;
        Ok(versions)
    }

    fn reserve(&self, components: usize) -> Result<()> {
        let mut cache = self
            .cache
            .lock()
            .map_err(|_| anyhow::anyhow!("plugin cache poisoned"))?;
        cache.reserved = cache.reserved.max(components);
        Ok(())
    }

    async fn fetch_component(
        pool: &PgPool,
        tenant: Uuid,
        version: &plugins::Version,
        digest: Fingerprint,
    ) -> Result<Option<Vec<u8>>> {
        if version.version == "dev" {
            Ok(
                wormation_db::plugins_dev::component(pool, tenant, version.installation, &digest)
                    .await?,
            )
        } else {
            Ok(
                plugins::component(pool, tenant, &version.package, &version.version, &digest)
                    .await?,
            )
        }
    }

    async fn register_version(
        &self,
        registry: &mut Registry,
        pool: &PgPool,
        tenant: Uuid,
        version: &plugins::Version,
        digest: Fingerprint,
        (runtime, compiled): Loaded,
    ) -> Result<()> {
        let dev = version.version == "dev";
        let approvals = if version.allow_credential
            && compiled
                .policies
                .values()
                .any(super::extended::Policy::protected)
        {
            wormation_db::protected_http::list(pool, tenant, version.installation).await?
        } else {
            Vec::new()
        };
        let hosts = Arc::new(
            version
                .approved_hosts
                .iter()
                .cloned()
                .collect::<HashSet<_>>(),
        );
        let nodes = compiled
            .descriptors
            .iter()
            .map(|descriptor| {
                let guest_kind = descriptor.kind.to_string();
                let mut descriptor = descriptor.clone();
                super::lookups::describe(&mut descriptor.config_schema);
                descriptor.kind = if dev {
                    descriptor.config_schema["devDigest"] = json!(hex::encode(digest));
                    format!("devlink.{}.{guest_kind}", version.package)
                } else {
                    qualify(&version.package, &version.version, &digest, &guest_kind)
                }
                .into();
                descriptor.display_name =
                    format!("{} · {}", descriptor.display_name, version.version).into();
                let binding = bind_credential(pool, tenant, version, &guest_kind, &mut descriptor);
                attach_icon(&version.icons, &mut descriptor);
                if version.allow_credential {
                    let required = compiled
                        .policies
                        .get(&guest_kind)
                        .is_some_and(|p| p.requires.contains("required-http-credential"));
                    descriptor.credentials = if let Some(forge) = compiled
                        .policies
                        .get(&guest_kind)
                        .and_then(super::extended::Policy::forge)
                    {
                        forge.fields
                    } else if required {
                        &[CredentialField {
                            field: "credential",
                            types: HTTP_CREDENTIALS,
                            required: true,
                        }]
                    } else {
                        CREDENTIAL_FIELDS
                    };
                    if let Some(fields) = descriptor.config_schema["fields"].as_array_mut() {
                        fields.retain(|field| field["name"] != "credential");
                        fields.push(json!({"name":"credential","label":"HTTP credential","type":"credential","required":required}));
                    }
                }
                let mut protected=Vec::new();
                if let Some(action)=descriptor.config_schema.get("protectedHttp"){
                    let policy=&compiled.policies[&guest_kind];
                    let grants=version.operation_grants.get(descriptor.kind.as_ref());
                    if policy.operations().all(|op|grants.is_some_and(|g|g.contains(op))) {
                        protected=approvals.iter().filter(|b|b.kind==descriptor.kind.as_ref() && super::protected::allows(action,&b.action) && b.state=="ready").cloned().collect();
                    }
                    descriptor.credentials=super::protected::profile(action).expect("validated profile").fields();
                    super::protected::attach(&mut descriptor.config_schema,&protected);
                }
                let reviewed = version.dev_revision.filter(|_| dev).map(|revision| {
                    let policy = compiled.policies.get(&guest_kind);
                    let approved = version
                        .dev_policy
                        .as_ref()
                        .map(|p| &p["kinds"][guest_kind.as_str()]);
                    let mismatch = (policy.and_then(|p| serde_json::to_value(p).ok()).as_ref()
 != approved)
                    .then(|| "Development build does not match its manifest".to_owned());
                    super::DevAuthority {
                        pool: pool.clone(),
                        tenant,
                        installation: version.installation,
                        revision,
                        digest,
                        mismatch,
                    }
                });
                Arc::new(ComponentNode {
                    protected,
                    policy: compiled.policies.get(&guest_kind).cloned(),
                    claim: self.claim,
                    installation: (!dev).then(|| (pool.clone(), tenant, version.installation)),
                    // Reviewed 0.3 builds use the tenant-scoped network per request.
                    dev_network: if dev && reviewed.is_none() {
                        self.dev_network.clone()
                    } else {
                        None
                    },
                    dev: reviewed,
                    guest_kind,
                    descriptor,
                    component: compiled.instance.clone(),
                    runtime: runtime.clone(),
                    hosts: hosts.clone(),
                    credential: version.allow_credential,
                    binding,
                }) as Arc<dyn Node>
            })
            .collect();
        registry.register_all(nodes).map_err(anyhow::Error::msg)
    }

    /// Snapshot of enabled plugins scoped to this tenant. Grant checks always
    /// read the current database rows, even when code is in the compiler cache.
    pub async fn registry(
        &self,
        pool: &PgPool,
        tenant: Uuid,
        base: &Registry,
        only: Option<&HashSet<&str>>,
    ) -> Result<Registry> {
        let mut registry = base.clone();
        if only.is_some_and(|kinds| !kinds.iter().any(|kind| needs_catalog(kind))) {
            return Ok(registry);
        }
        for version in self.load_versions(pool, tenant, only).await? {
            let digest: Fingerprint = version
                .digest
                .as_slice()
                .try_into()
                .context("invalid stored plugin digest")?;
            let loaded = match self.cached(digest)? {
                Some(cached) => cached,
                None => {
                    let Some(bytes) = Self::fetch_component(pool, tenant, &version, digest).await?
                    else {
                        continue;
                    };
                    self.compile(digest, bytes.into()).await?
                }
            };
            self.register_version(&mut registry, pool, tenant, &version, digest, loaded)
                .await?;
        }
        Ok(registry)
    }

    /// Non-blocking snapshot for read paths such as `ListNodeTypes`. Uncompiled
    /// components are scheduled for background compilation and omitted until ready.
    pub async fn registry_nonblocking(
        &self,
        pool: &PgPool,
        tenant: Uuid,
        base: &Registry,
        only: Option<&HashSet<&str>>,
    ) -> Result<Registry> {
        let mut registry = base.clone();
        if only.is_some_and(|kinds| !kinds.iter().any(|kind| needs_catalog(kind))) {
            return Ok(registry);
        }
        for version in self.load_versions(pool, tenant, only).await? {
            let digest: Fingerprint = version
                .digest
                .as_slice()
                .try_into()
                .context("invalid stored plugin digest")?;
            let loaded = match self.cached(digest)? {
                Some(cached) => cached,
                None => match self.compile_state(digest) {
                    CompileState::Compiling { .. } | CompileState::Failed { .. } => continue,
                    CompileState::Ready => continue,
                    CompileState::Idle => {
                        let Some(bytes) =
                            Self::fetch_component(pool, tenant, &version, digest).await?
                        else {
                            continue;
                        };
                        match self.ensure_compiling(digest, bytes.into(), false)? {
                            StartCompile::Ready(cached) => cached,
                            StartCompile::InFlight(_) | StartCompile::Failed(_) => continue,
                        }
                    }
                },
            };
            self.register_version(&mut registry, pool, tenant, &version, digest, loaded)
                .await?;
        }
        Ok(registry)
    }

    /// Non-blocking snapshot for worker runs. Schedules background compilation
    /// for all uncompiled components required by the run and reports them so
    /// the worker can suspend with a visible waiting status.
    pub async fn registry_for_run(
        &self,
        pool: &PgPool,
        tenant: Uuid,
        base: &Registry,
        only: Option<&HashSet<&str>>,
    ) -> Result<RunRegistry> {
        let mut registry = base.clone();
        if only.is_some_and(|kinds| !kinds.iter().any(|kind| needs_catalog(kind))) {
            return Ok(RunRegistry::Ready(registry));
        }
        let mut pending_kinds = BTreeSet::new();
        let mut pending_packages = BTreeSet::new();
        let mut pending_message = String::new();
        for version in self.load_versions(pool, tenant, only).await? {
            let digest: Fingerprint = version
                .digest
                .as_slice()
                .try_into()
                .context("invalid stored plugin digest")?;
            let loaded = match self.cached(digest)? {
                Some(cached) => cached,
                None => match self.compile_state(digest) {
                    CompileState::Compiling { message } => {
                        pending_packages.insert(version.package.clone());
                        if pending_message.is_empty() {
                            pending_message = message;
                        }
                        for kind in &version.kinds {
                            if only.is_none_or(|only| only.contains(kind.as_str())) {
                                pending_kinds.insert(kind.clone());
                            }
                        }
                        continue;
                    }
                    CompileState::Failed { message } => {
                        anyhow::bail!("failed to compile plugin {}: {message}", version.package);
                    }
                    CompileState::Ready | CompileState::Idle => {
                        let Some(bytes) =
                            Self::fetch_component(pool, tenant, &version, digest).await?
                        else {
                            continue;
                        };
                        match self.ensure_compiling(digest, bytes.into(), false)? {
                            StartCompile::Ready(cached) => cached,
                            StartCompile::InFlight(slot) => {
                                pending_packages.insert(version.package.clone());
                                if pending_message.is_empty() {
                                    pending_message = slot.message;
                                }
                                for kind in &version.kinds {
                                    if only.is_none_or(|only| only.contains(kind.as_str())) {
                                        pending_kinds.insert(kind.clone());
                                    }
                                }
                                continue;
                            }
                            StartCompile::Failed(message) => {
                                anyhow::bail!(
                                    "failed to compile plugin {}: {message}",
                                    version.package
                                );
                            }
                        }
                    }
                },
            };
            if pending_packages.is_empty() {
                self.register_version(&mut registry, pool, tenant, &version, digest, loaded)
                    .await?;
            }
        }
        if !pending_packages.is_empty() {
            return Ok(RunRegistry::Compiling {
                kinds: pending_kinds,
                packages: pending_packages,
                message: pending_message,
            });
        }
        Ok(RunRegistry::Ready(registry))
    }
}

enum StartCompile {
    Ready(Loaded),
    InFlight(CompileSlot),
    Failed(String),
}

/// Key in a plugin descriptor's config schema that carries the glyph of a
/// `plugin:<name>` node icon to the API, which moves it to `NodeType`.
pub const ICON_SCHEMA_KEY: &str = "pluginIcon";

/// Resolves a `plugin:<name>` descriptor icon against the package's stored
/// glyphs. Clients without glyph support see the generic `package` icon.
fn attach_icon(icons: &serde_json::Value, descriptor: &mut wormation_nodes::NodeDescriptor) {
    let Some(name) = descriptor.icon.strip_prefix(icon::PREFIX) else {
        return;
    };
    if let Some(glyph) = icons.get(name) {
        descriptor.config_schema[ICON_SCHEMA_KEY] = glyph.clone();
    }
    descriptor.icon = "package".into();
}

fn bind_credential(
    pool: &PgPool,
    tenant: Uuid,
    version: &plugins::Version,
    guest_kind: &str,
    descriptor: &mut wormation_nodes::NodeDescriptor,
) -> Option<super::GrantedBinding> {
    // Every credential type bound to this kind, in recipe order.
    let bound: Vec<_> = version
        .credential_recipes
        .iter()
        .filter_map(|(id, recipe)| {
            let binding = recipe
                .bindings
                .iter()
                .find(|b| b.kinds.iter().any(|k| k == guest_kind))?;
            Some((id, &recipe.definition, binding.required))
        })
        .collect();
    let (first_id, first, required) = *bound.first()?;
    let destinations = wormation_credentials::plugin::Destinations {
        hosts: &version.approved_hosts,
        from_credentials: version.hosts_from_credentials,
    };
    let types: Vec<(String, bool)> = bound
        .iter()
        .map(|(id, definition, _)| {
            (
                (*id).clone(),
                version.approved_types.contains(id) && definition.granted(destinations),
            )
        })
        .collect();
    let dev = version.version == "dev";
    let alternative = version
        .operation_grants
        .get::<str>(descriptor.kind.as_ref())
        .is_some_and(|grants| grants.contains("http-alternative"));
    let approved = alternative || types.iter().any(|(_, approved)| *approved);
    descriptor.credentials = if required {
        &[CredentialField {
            field: "credential",
            types: &[],
            required: true,
        }]
    } else {
        &[CredentialField {
            field: "credential",
            types: &[],
            required: false,
        }]
    };
    let credential_origin = bound.iter().any(|(_, d, _)| d.credential_origin());
    descriptor.config_schema["pluginCredential"] = json!({
        "type": first_id,
        "types": types.iter().map(|(id, _)| id.as_str())
            .chain(HTTP_CREDENTIALS.iter().copied().filter(|_| alternative)).collect::<Vec<_>>(),
        "package": version.package, "version": version.version,
        "origin": first.origin.clone().unwrap_or_default(),
        "hosts": if credential_origin { version.approved_hosts.clone() } else { Vec::new() },
        "anyHost": credential_origin && version.hosts_from_credentials,
        "approved": approved, "required": required
    });
    let label = if bound.len() == 1 {
        first.label.clone()
    } else {
        "Connection".to_owned()
    };
    if let Some(fields) = descriptor.config_schema["fields"].as_array_mut() {
        fields.push(json!({
            "name":"credential", "label": label, "type":"credential", "required":required
        }));
    }
    Some(super::GrantedBinding {
        http_origin: first.origin.clone().filter(|_| alternative),
        dev: dev.then_some(version.installation),
        pool: pool.clone(),
        tenant,
        types,
        required,
        approved,
    })
}

/// Adds the most recently used entry and evicts the least recently used ones.
fn store<T>(
    entries: &mut VecDeque<(Fingerprint, T)>,
    capacity: usize,
    digest: Fingerprint,
    value: T,
) {
    entries.retain(|(existing, _)| *existing != digest);
    while entries.len() >= capacity {
        entries.pop_front();
    }
    entries.push_back((digest, value));
}

fn touch(cache: &mut Cache, digest: Fingerprint) -> Option<Loaded> {
    let runtime = cache.runtime.as_ref()?.clone();
    let index = cache
        .compiled
        .iter()
        .position(|(existing, _)| *existing == digest)?;
    let entry = cache.compiled.remove(index)?;
    let compiled = entry.1.clone();
    cache.compiled.push_back(entry);
    Some((runtime, compiled))
}

#[cfg(test)]
mod async_compile_tests {
    use super::*;

    #[test]
    fn cache_keeps_every_component_of_a_catalog_above_the_default_limit() {
        let fill = |catalog: &Catalog, count: usize| {
            let capacity = catalog.cache.lock().unwrap().capacity();
            let mut entries = VecDeque::new();
            for index in 0..count {
                store(&mut entries, capacity, [index as u8; 32], index);
            }
            entries
        };
        let catalog = Catalog::default();
        assert_eq!(fill(&catalog, CACHE_ENTRIES + 1).len(), CACHE_ENTRIES);

        catalog.reserve(CACHE_ENTRIES + 1).unwrap();
        // A smaller run must not shrink the room for the whole catalog.
        catalog.reserve(1).unwrap();
        let entries = fill(&catalog, CACHE_ENTRIES + 1);
        assert_eq!(entries.len(), CACHE_ENTRIES + 1);
        assert_eq!(entries.front(), Some(&([0; 32], 0)));

        catalog.reserve(MAX_CACHE_ENTRIES + 1).unwrap();
        assert_eq!(
            fill(&catalog, MAX_CACHE_ENTRIES + 1).len(),
            MAX_CACHE_ENTRIES
        );
    }

    #[tokio::test]
    async fn invalid_component_records_failed_state_without_wedging_catalog() {
        let catalog = Catalog::default();
        let bytes: Arc<[u8]> = b"not valid wasm".as_slice().into();
        let digest: Fingerprint = Sha256::digest(&bytes).into();

        assert_eq!(catalog.compile_state(digest), CompileState::Idle);
        assert!(!catalog.is_compiling());

        let first = catalog
            .ensure_compiling(digest, bytes.clone(), false)
            .unwrap();
        assert!(matches!(first, StartCompile::InFlight(_)));

        // Wait for the background compile to fail.
        let mut rx = match first {
            StartCompile::InFlight(slot) => slot.done,
            _ => unreachable!(),
        };
        let outcome = rx.wait_for(Option::is_some).await.unwrap().clone().unwrap();
        assert!(outcome.is_err());

        // Catalog is not wedged, and repeated non-blocking checks hit cooldown.
        assert!(!catalog.is_compiling());
        assert!(matches!(
            catalog.compile_state(digest),
            CompileState::Failed { .. }
        ));
        assert!(matches!(
            catalog
                .ensure_compiling(digest, bytes.clone(), false)
                .unwrap(),
            StartCompile::Failed(_)
        ));
        assert_eq!(catalog.compiler.available_permits(), compiler_permits());

        // Explicit compile clears the failed cooldown and re-attempts.
        let retry = catalog.compile(digest, bytes).await;
        assert!(retry.is_err());
        assert!(!catalog.is_compiling());
        assert_eq!(catalog.compiler.available_permits(), compiler_permits());
    }

    #[tokio::test]
    async fn compile_guard_drop_clears_inflight_slot() {
        let cache = Arc::new(Mutex::new(Cache::default()));
        let digest = [9u8; 32];
        let (sender, receiver) = tokio::sync::watch::channel(None);
        {
            let mut locked = cache.lock().unwrap();
            locked.compiling.insert(
                digest,
                CompileSlot {
                    message: COMPILE_MSG_COMPILING.into(),
                    done: receiver.clone(),
                },
            );
        }
        let guard = CompileGuard {
            cache: cache.clone(),
            digest,
            sender: Some(sender),
        };
        drop(guard);

        assert!(!cache.lock().unwrap().compiling.contains_key(&digest));
        let mut rx = receiver;
        let result = rx.wait_for(Option::is_some).await.unwrap().clone().unwrap();
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn hello_javascript_compiles_in_background_with_single_flight() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../_plugins/plugin-hello-javascript/plugin.wasm");
        let Ok(raw) = std::fs::read(&path) else {
            eprintln!("skipping fixture test: {} not found", path.display());
            return;
        };
        let raw_len = raw.len() as u64;
        let bytes: Arc<[u8]> = raw.into();
        let digest: Fingerprint = Sha256::digest(&bytes).into();
        let catalog = Catalog::default();

        let t0 = Instant::now();
        let first = catalog
            .ensure_compiling(digest, bytes.clone(), false)
            .unwrap();
        let start_elapsed = t0.elapsed();
        assert!(
            start_elapsed < Duration::from_secs(1),
            "background schedule took {start_elapsed:?}"
        );
        let mut rx = match first {
            StartCompile::InFlight(slot) => slot.done,
            StartCompile::Ready(_) => return,
            StartCompile::Failed(err) => panic!("unexpected immediate failure: {err}"),
        };
        assert!(catalog.is_compiling());
        assert!(matches!(
            catalog.compile_state(digest),
            CompileState::Compiling { .. }
        ));

        // Second request shares the exact same in-flight channel (single-flight).
        let second = catalog
            .ensure_compiling(digest, bytes.clone(), false)
            .unwrap();
        match second {
            StartCompile::InFlight(slot) => assert!(slot.done.same_channel(&rx)),
            StartCompile::Ready(_) => {}
            StartCompile::Failed(err) => panic!("unexpected failure: {err}"),
        }

        let outcome = rx.wait_for(Option::is_some).await.unwrap().clone().unwrap();
        let compile_elapsed = t0.elapsed();
        let (_, compiled) = outcome.expect("hello-javascript should compile");
        assert!(!compiled.descriptors.is_empty());
        assert!(!catalog.is_compiling());
        assert_eq!(catalog.compile_state(digest), CompileState::Ready);

        // Reading sizes must not compile anything or change the eviction order.
        {
            let mut cache = catalog.cache.lock().unwrap();
            cache.compiled.push_back(([7; 32], compiled.clone()));
        }
        let size = catalog.compiled_size(&digest).unwrap();
        assert!(size > raw_len, "{size} bytes for {raw_len} bytes of WASM");
        assert_eq!(catalog.compiled_size(&[8; 32]), None);
        assert!(!catalog.is_compiling());
        assert_eq!(
            catalog.cache_usage(),
            Some(CacheUsage {
                loaded: 2,
                limit: CACHE_ENTRIES,
                compiled_bytes: 2 * size
            })
        );
        assert_eq!(
            catalog.cache.lock().unwrap().compiled.front().unwrap().0,
            digest
        );

        let warm_t0 = Instant::now();
        assert!(catalog.cached(digest).unwrap().is_some());
        let warm_elapsed = warm_t0.elapsed();
        eprintln!(
            "MEASURED plugin-hello-javascript: schedule={start_elapsed:?}, background_compile={compile_elapsed:?}, warm_cache={warm_elapsed:?}"
        );
    }
}
