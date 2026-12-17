//! Tenant packages are immutable. The editor saves the qualified kind rather
//! than a floating version, so the worker can resolve it from a run snapshot.

use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::sync::{Arc, Mutex};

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
const CACHE_ENTRIES: usize = 16;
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
}

impl Manifest {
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

    pub fn recipes(&self, digest: &Fingerprint) -> plugins::Recipes {
        self.credential_types
            .iter()
            // Keep the entire provider contract in the pin and recipe hash.
            // Only bound types may be offered, approved or linked by consumers.
            .filter(|definition| {
                self.requires_provider.is_none()
                    || self
                        .credential_bindings
                        .iter()
                        .any(|b| b.local_id == definition.id)
            })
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
            if matches!(d.auth, wormation_credentials::plugin::Auth::Approval { .. }) {
                ensure!(
                    self.protocol.is_some()
                        && self
                            .credential_bindings
                            .iter()
                            .filter(|b| b.local_id == d.id)
                            .all(|b| b.required
                                && b.kinds.iter().all(|k| self
                                    .execution
                                    .get(k)
                                    .is_some_and(|p| p.requires.contains("approval")))),
                    "approval credentials require a dedicated approval binding"
                );
            }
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
                                        && !p.requires.contains("approval")
                                ))),
                    "secret URL authentication requires a dedicated protocol 0.3 HTTP binding"
                );
            }
            if d.requires_consent() {
                ensure!(
                    self.credential_provider
                        || (self.requires_provider.is_some() && self.protocol.is_some()),
                    "authorization code requires a standalone provider and protocol 0.3.0 consumers"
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
            if policy.requires.contains("signed-response") {
                let mut bindings = self
                    .credential_bindings
                    .iter()
                    .filter(|b| b.kinds.contains(kind));
                ensure!(bindings.next().is_some_and(|b| b.required && self.credential_types.iter().any(|d|
                    d.id == b.local_id && d.origin.as_deref() == Some("https://discord.com")
                    && matches!(&d.auth, wormation_credentials::plugin::Auth::Header{name,..} if name.eq_ignore_ascii_case("authorization"))))
                    && bindings.next().is_none(), "signed responses require a fixed Discord bot credential");
            }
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
                    self.requires_provider.is_some() && origins.len() == 1,
                    "HTTP alternatives require one fixed provider origin"
                );
            }
            ensure!(
                self.http_credential || !policy.requires.contains("required-http-credential"),
                "required-http-credential needs http_credential"
            );
            if policy.requires.contains("approval") {
                let mut bindings = self
                    .credential_bindings
                    .iter()
                    .filter(|b| b.kinds.contains(kind));
                ensure!(
                    bindings.next().is_some_and(|b| b.required
                        && self.credential_types.iter().any(|d| d.id == b.local_id
                            && matches!(
                                d.auth,
                                wormation_credentials::plugin::Auth::Approval { .. }
                            )))
                        && bindings.next().is_none(),
                    "approval requires exactly one notification-only credential"
                );
            }
        }
        let mut required = std::collections::HashMap::new();
        for b in &self.credential_bindings {
            for kind in &b.kinds {
                if let Some(policy) = self.execution.get(kind) {
                    ensure!(
                        policy.requires.iter().any(|r| matches!(
                            r.as_str(),
                            "http" | "binary-download" | "binary-upload" | "approval"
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

    fn verify(&mut self, digest: Fingerprint) -> Result<Option<String>> {
        let trusted = std::env::var("WORMATION_PLUGIN_SIGNING_KEY")
            .ok()
            .filter(|key| !key.is_empty());
        self.verify_with_key(digest, trusted.clone())?;
        Ok(trusted.map(|key| key.to_ascii_lowercase()))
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
            compiler: Arc::new(tokio::sync::Semaphore::new(1)),
        }
    }
}

#[derive(Default)]
struct Cache {
    runtime: Option<Arc<Runtime>>,
    compiled: VecDeque<(Fingerprint, Arc<Compiled>)>,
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
        ensure!(
            !dev || manifest.provider_pin().is_none(),
            "install provider packages and their consumers as tenant bundles"
        );
        if manifest.credential_provider {
            ensure!(
                bytes.is_empty(),
                "a credential provider must not contain a component"
            );
            let digest = manifest.contract_digest();
            let signer = manifest.verify(digest)?;
            return Ok(Prepared {
                signer,
                manifest,
                digest,
                qualified_kinds: Vec::new(),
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
        ensure!(
            !dev || manifest.protocol.is_none(),
            "protocol 0.3.0 requires an installed package"
        );
        let kinds = &manifest.kinds;
        self.report(format!("Validated {} node export(s).", kinds.len()));
        let qualified_kinds = kinds
            .iter()
            .map(|kind| {
                if dev {
                    format!("devlink.{}.{kind}", manifest.id)
                } else {
                    qualify(&manifest.id, &manifest.version, &digest, kind)
                }
            })
            .collect();
        Ok(Prepared {
            signer,
            manifest,
            digest,
            qualified_kinds,
        })
    }

    fn cached(&self, digest: Fingerprint) -> Result<Option<Loaded>> {
        let mut cache = self
            .cache
            .lock()
            .map_err(|_| anyhow::anyhow!("plugin cache poisoned"))?;
        Ok(touch(&mut cache, digest))
    }

    async fn compile(&self, digest: Fingerprint, bytes: Arc<[u8]>) -> Result<Loaded> {
        if let Some(compiled) = self.cached(digest)? {
            self.report("Reusing the compiled component from memory.");
            return Ok(compiled);
        }
        if self.compiler.available_permits() == 0 {
            self.report("Waiting for the worker’s compiler.");
        }
        let permit = self.compiler.clone().acquire_owned().await?;
        if let Some(compiled) = self.cached(digest)? {
            self.report("Reusing the compiled component from memory.");
            return Ok(compiled);
        }
        let catalog = self.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let runtime = {
                let mut cache = catalog
                    .cache
                    .lock()
                    .map_err(|_| anyhow::anyhow!("plugin cache poisoned"))?;
                match &cache.runtime {
                    Some(runtime) => runtime.clone(),
                    None => {
                        let runtime = Runtime::new(
                            Limits::default(),
                            HttpOptions {
                                deny_private_networks: true,
                            },
                            None,
                        )?;
                        cache.runtime = Some(runtime.clone());
                        runtime
                    }
                }
            };
            catalog.report("Compiling the component with Wasmtime and loading node descriptors.");
            let compiled = Arc::new(runtime.compile(&bytes)?);
            catalog.report("Component loaded.");
            let mut cache = catalog
                .cache
                .lock()
                .map_err(|_| anyhow::anyhow!("plugin cache poisoned"))?;
            if cache.compiled.len() >= CACHE_ENTRIES {
                cache.compiled.pop_front();
            }
            cache.compiled.push_back((digest, compiled.clone()));
            Ok((runtime, compiled))
        })
        .await
        .context("plugin compiler stopped")?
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
        let versions =
            if only.is_some_and(|kinds| kinds.iter().all(|kind| !kind.starts_with("devlink."))) {
                plugins::list(pool, tenant).await?
            } else {
                wormation_db::plugins_dev::runtime_versions(pool, tenant).await?
            };
        for version in versions {
            let dev = version.version == "dev";
            if !version.enabled
                || only.is_some_and(|only| {
                    !version
                        .kinds
                        .iter()
                        .any(|kind| only.contains(kind.as_str()))
                })
            {
                continue;
            }
            let digest: Fingerprint = version
                .digest
                .as_slice()
                .try_into()
                .context("invalid stored plugin digest")?;
            let (runtime, compiled) = match self.cached(digest)? {
                Some(cached) => cached,
                None => {
                    let bytes = if dev {
                        wormation_db::plugins_dev::component(
                            pool,
                            tenant,
                            version.installation,
                            &digest,
                        )
                        .await?
                    } else {
                        plugins::component(
                            pool,
                            tenant,
                            &version.package,
                            &version.version,
                            &digest,
                        )
                        .await?
                    };
                    let Some(bytes) = bytes else {
                        continue;
                    };
                    self.compile(digest, bytes.into()).await?
                }
            };
            let hosts = Arc::new(
                version
                    .approved_hosts
                    .iter()
                    .cloned()
                    .collect::<HashSet<_>>(),
            );
            let nodes = compiled.descriptors.iter().map(|descriptor| {
                let guest_kind = descriptor.kind.to_string();
                let mut descriptor = descriptor.clone();
                descriptor.kind = if dev {
                    descriptor.config_schema["devDigest"] = json!(hex::encode(digest));
                    format!("devlink.{}.{guest_kind}", version.package)
                } else {
                    qualify(&version.package, &version.version, &digest, &guest_kind)
                }.into();
                descriptor.display_name = format!("{} · {}", descriptor.display_name, version.version).into();
                let binding = bind_credential(pool,tenant,&version,&guest_kind,&mut descriptor);
                attach_icon(&version.icons, &mut descriptor);
                if version.allow_credential {
                    let required = compiled.policies.get(&guest_kind).is_some_and(|p|p.requires.contains("required-http-credential"));
                    descriptor.credentials = if let Some(forge) = compiled.policies.get(&guest_kind).and_then(super::extended::Policy::forge).filter(|_| !dev) {
                        forge.fields
                    } else if required {
                        &[CredentialField {field:"credential", types:HTTP_CREDENTIALS, required:true}]
                    } else { CREDENTIAL_FIELDS };
                    if let Some(fields) = descriptor.config_schema["fields"].as_array_mut() {
                        fields.retain(|field| field["name"] != "credential");
                        fields.push(json!({"name":"credential","label":"HTTP credential","type":"credential","required":required}));
                    }
                }
                Arc::new(ComponentNode {
                    policy: compiled.policies.get(&guest_kind).cloned(),
                    claim: self.claim,
                    installation: (!dev).then(|| (pool.clone(),tenant,version.installation)),
                    dev_network: if dev { self.dev_network.clone() } else { None },
                    guest_kind, descriptor, component: compiled.instance.clone(), runtime: runtime.clone(),
                    hosts: hosts.clone(), credential: version.allow_credential, binding,
                }) as Arc<dyn Node>
            }).collect();
            registry.register_all(nodes).map_err(anyhow::Error::msg)?;
        }
        Ok(registry)
    }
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
        pool: pool.clone(),
        tenant,
        types,
        required,
        approved,
    })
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
