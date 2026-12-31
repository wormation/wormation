//! Libsodium-compatible sealed boxes: the server seals with a public key;
//! only workers holding the corresponding private key can open the box.

pub mod descriptor;
pub mod edit;
pub mod endpoint;
#[cfg(feature = "external")]
pub mod external;
pub mod forge;
pub mod oauth;
pub mod plugin;
pub mod presets;

use std::collections::BTreeMap;

use crypto_box::{PublicKey, SecretKey, aead::OsRng};
use curve25519_dalek::montgomery::MontgomeryPoint;
use secrecy::{ExposeSecret, SecretString};
use sha2::{Digest, Sha256};
use uuid::Uuid;
use zeroize::Zeroizing;

pub struct SealKey(PublicKey);
pub struct OpenKey(SecretKey);

pub type SealedFields = BTreeMap<String, String>;
pub type PublicMeta = BTreeMap<String, String>;
pub type ExternalFields = BTreeMap<String, String>;

pub struct Reference {
    pub id: Uuid,
    pub allowed_types: Vec<String>,
}

pub struct Resolved {
    pub kind: String,
    pub public: PublicMeta,
    pub secrets: SecretFields,
}

#[derive(Debug, thiserror::Error)]
pub enum ResolveError {
    #[error("credentials are not configured on this worker")]
    Unavailable,
    #[error("credential not found")]
    NotFound,
    #[error("credential could not be loaded")]
    Load,
    #[error(
        "this worker cannot open the credential because its encryption key differs; check the worker key in Admin settings or re-enter the secrets in Credentials"
    )]
    KeyMismatch,
    #[error("credential could not be opened")]
    Invalid,
    #[error("credential changed during authorization; retry the operation")]
    Changed,
    #[error("external credential reference was not found or is not allowed")]
    ExternalDenied,
    #[error("external secret provider is unavailable")]
    ExternalUnavailable,
    #[error("external credential field is missing or invalid")]
    ExternalInvalid,
    #[error("no approved plugin version may use this credential and its token URL")]
    PluginNotGranted,
    #[error(transparent)]
    OAuth(#[from] oauth::Error),
}

#[async_trait::async_trait]
pub trait CredentialResolver: Send + Sync {
    async fn resolve(&self, id: Uuid) -> Result<Resolved, ResolveError>;

    /// Dedicated HTTP bindings are unavailable to ordinary credential resolution.
    async fn protected(&self, _binding: Uuid, _id: Uuid) -> Result<Resolved, ResolveError> {
        Err(ResolveError::Unavailable)
    }

    fn capture_key(&self) -> Option<SealKey> {
        None
    }
}

pub struct NoCredentials;

#[async_trait::async_trait]
impl CredentialResolver for NoCredentials {
    async fn resolve(&self, _id: Uuid) -> Result<Resolved, ResolveError> {
        Err(ResolveError::Unavailable)
    }
}

#[derive(Clone, Copy)]
pub struct Address {
    pub tenant: Uuid,
    pub credential: Uuid,
}

impl Address {
    fn binding(self, field: &str) -> String {
        format!("{}:{}:{field}", self.tenant, self.credential)
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("credential keys must contain exactly 32 hexadecimal bytes")]
    InvalidKey,
    #[error("credential encryption failed")]
    Seal,
    #[error("credential could not be opened")]
    Open,
    #[error("invalid credential payload")]
    InvalidPayload,
    #[error("unknown credential field")]
    UnknownField,
    #[error("invalid plugin authentication header value")]
    InvalidPluginHeader,
    #[error("OAuth 1.0a keys and secrets cannot contain spaces or line breaks")]
    InvalidOAuth1Secret,
    #[error(
        "use an https:// origin with the approved host and port, without path, query or user information"
    )]
    UnapprovedPluginOrigin,
    #[error("a plugin connection field value is not allowed")]
    InvalidPluginField,
    #[error("credential field `{0}` is required")]
    RequiredField(&'static str),
    #[error("credential field `{0}` exceeds the maximum length")]
    FieldTooLong(&'static str),
    #[error("credential field `{0}` must be an HTTP(S) URL without user information")]
    InvalidUrl(&'static str),
    #[error("Enter an HTTP(S) Base URL without user information, a query string or a fragment")]
    InvalidAiBase,
    #[error("credential origin must contain only the scheme, host, and optional port")]
    InvalidOrigin,
    #[error("use a test path starting with `/`, without a host, query, or fragment")]
    InvalidTestPath,
    #[error("choose MQTT protocol version 3.1, 3.1.1, or 5.0")]
    InvalidMqttVersion,
    #[error("choose verify-full or disable for TLS")]
    InvalidBrokerTls,
    #[error("choose STARTTLS or implicit TLS for SMTP")]
    InvalidSmtpTls,
    #[error("enter a port between 1 and 65535")]
    InvalidConnectionPort,
    #[error("choose explicit, implicit or disable for FTP security")]
    InvalidFtpSecurity,
    #[error("choose ldaps, starttls or disable for LDAP security")]
    InvalidLdapSecurity,
    #[error("choose verify-full, require or disable for PostgreSQL TLS")]
    InvalidPostgresTls,
    #[error("choose verify-full or require for SQL Server TLS")]
    InvalidMssqlTls,
    #[error(
        "check Oracle host, port, service name and username; descriptors and proxy users are unsupported"
    )]
    InvalidOracleDestination,
    #[error("choose OAuth token authentication method post or basic")]
    InvalidTokenAuthMethod,
    #[error("select a valid OAuth app for this provider")]
    InvalidOAuthApp,
    #[error("external references must name a supported secret field and use a deployment alias")]
    InvalidExternalField,
    #[error("secret-manager references must name a supported secret field")]
    InvalidManagedField,
    #[error("supply only one stored or external secret source for `{0}`")]
    DuplicateSecretSource(&'static str),
}

impl SealKey {
    pub fn from_hex(encoded: &str) -> Result<Self, Error> {
        let mut bytes = [0; 32];
        hex::decode_to_slice(encoded.trim(), &mut bytes).map_err(|_| Error::InvalidKey)?;
        if !is_contributory(bytes) {
            return Err(Error::InvalidKey);
        }
        Ok(Self(PublicKey::from(bytes)))
    }

    pub fn to_hex(&self) -> String {
        hex::encode(self.0.as_bytes())
    }

    pub fn id(&self) -> String {
        hex::encode(&Sha256::digest(self.0.as_bytes())[..16])
    }

    pub fn seal_fields(
        &self,
        address: Address,
        fields: &SecretFields,
    ) -> Result<SealedFields, Error> {
        fields
            .0
            .iter()
            .map(|(name, secret)| {
                let mut field = SecretFields::default();
                field.insert("binding".into(), &address.binding(name));
                field.insert("value".into(), secret.expose_secret());
                Ok((name.clone(), hex::encode(self.seal(&field)?)))
            })
            .collect()
    }

    fn seal(&self, fields: &SecretFields) -> Result<Vec<u8>, Error> {
        let clear: BTreeMap<_, _> = fields
            .0
            .iter()
            .map(|(name, secret)| (name, secret.expose_secret()))
            .collect();
        let bytes = Zeroizing::new(serde_json::to_vec(&clear).map_err(|_| Error::InvalidPayload)?);
        self.0.seal(&mut OsRng, &bytes).map_err(|_| Error::Seal)
    }
}

impl OpenKey {
    pub fn generate() -> Self {
        Self(SecretKey::generate(&mut OsRng))
    }

    pub fn from_hex(encoded: &str) -> Result<Self, Error> {
        let mut bytes = Zeroizing::new([0; 32]);
        hex::decode_to_slice(encoded.trim(), &mut *bytes).map_err(|_| Error::InvalidKey)?;
        Ok(Self(SecretKey::from(*bytes)))
    }

    pub fn export_hex(&self) -> Zeroizing<String> {
        let bytes = Zeroizing::new(self.0.to_bytes());
        Zeroizing::new(hex::encode(bytes.as_slice()))
    }

    pub fn public(&self) -> SealKey {
        SealKey(self.0.public_key())
    }

    pub fn open_fields(
        &self,
        address: Address,
        sealed: &SealedFields,
    ) -> Result<SecretFields, Error> {
        let mut fields = SecretFields::default();
        for (name, encoded) in sealed {
            let blob = hex::decode(encoded).map_err(|_| Error::InvalidPayload)?;
            let mut entry = self.open(&blob)?;
            if entry.get("binding") != Some(address.binding(name).as_str()) {
                return Err(Error::InvalidPayload);
            }
            fields.0.insert(
                name.clone(),
                entry.0.remove("value").ok_or(Error::InvalidPayload)?,
            );
        }
        Ok(fields)
    }

    fn open(&self, ciphertext: &[u8]) -> Result<SecretFields, Error> {
        let ephemeral = ciphertext.first_chunk().copied().ok_or(Error::Open)?;
        if !is_contributory(ephemeral) {
            return Err(Error::Open);
        }
        let clear = Zeroizing::new(self.0.unseal(ciphertext).map_err(|_| Error::Open)?);
        let fields = serde_json::from_slice(&clear).map_err(|_| Error::InvalidPayload)?;
        Ok(SecretFields::from_strings(fields))
    }
}

// RFC 7748's all-zero shared secret check rejects low-order points; the
// sealed-box API itself does not validate recipient or ephemeral public keys.
fn is_contributory(key: [u8; 32]) -> bool {
    MontgomeryPoint(key).mul_clamped([1; 32]) != MontgomeryPoint([0; 32])
}

/// Intentionally has neither a Debug implementation nor a serialization
/// implementation. Each field is zeroized when released by the worker.
#[derive(Default)]
pub struct SecretFields(BTreeMap<String, SecretString>);

impl SecretFields {
    pub fn from_strings(fields: BTreeMap<String, String>) -> Self {
        Self(
            fields
                .into_iter()
                .map(|(name, value)| (name, SecretString::from(value)))
                .collect(),
        )
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.get(name).map(ExposeSecret::expose_secret)
    }

    pub fn extend(&mut self, other: Self) {
        self.0.extend(other.0);
    }

    pub fn remove(&mut self, name: &str) {
        self.0.remove(name);
    }

    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.0.keys().map(String::as_str)
    }

    fn insert(&mut self, field: String, value: &str) {
        self.0.insert(field, SecretString::from(value));
    }

    /// Replaces literal secrets. Longer values are handled first when fields
    /// contain overlapping credentials.
    pub fn redact(&self, text: &str) -> String {
        self.redactor(&[]).redact(text)
    }

    pub fn redactor<'a>(&'a self, extra: &[&'a str]) -> Redactor<'a> {
        let mut values: Vec<_> = self
            .0
            .values()
            .map(ExposeSecret::expose_secret)
            .chain(extra.iter().copied())
            .filter(|value| !value.is_empty())
            .collect();
        values.sort_by_key(|value| std::cmp::Reverse(value.len()));
        Redactor(values)
    }
}

pub struct Redactor<'a>(Vec<&'a str>);

impl Redactor<'_> {
    pub fn redact(&self, text: &str) -> String {
        if self.0.is_empty() {
            return text.to_owned();
        }
        let mut output = String::new();
        let mut remaining = text;
        while let Some(ch) = remaining.chars().next() {
            if let Some(secret) = self.0.iter().find(|secret| remaining.starts_with(**secret)) {
                output.push_str("[redacted]");
                remaining = &remaining[secret.len()..];
            } else {
                output.push(ch);
                remaining = &remaining[ch.len_utf8()..];
            }
        }
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_key_can_seal_but_only_matching_private_key_opens() {
        let private = OpenKey::generate();
        let public = SealKey::from_hex(&private.public().to_hex()).unwrap();
        let recovered = OpenKey::from_hex(&private.export_hex()).unwrap();
        assert_eq!(public.id(), recovered.public().id());
        let fields =
            SecretFields::from_strings(BTreeMap::from([("token".into(), "fixture-secret".into())]));
        let encrypted = public.seal(&fields).unwrap();
        assert_ne!(encrypted, public.seal(&fields).unwrap());
        assert!(
            !encrypted
                .windows(14)
                .any(|window| window == b"fixture-secret")
        );
        assert_eq!(
            recovered.open(&encrypted).unwrap().get("token"),
            Some("fixture-secret")
        );
        assert!(matches!(
            OpenKey::generate().open(&encrypted),
            Err(Error::Open)
        ));
        let mut tampered = encrypted;
        *tampered.last_mut().unwrap() ^= 1;
        assert!(matches!(recovered.open(&tampered), Err(Error::Open)));
    }

    #[test]
    fn redacts_overlapping_and_repeated_values() {
        let fields = SecretFields::from_strings(BTreeMap::from([
            ("short".into(), "prefix".into()),
            ("long".into(), "prefix-and-rest".into()),
            ("empty".into(), String::new()),
        ]));
        assert_eq!(
            fields.redact("auth prefix-and-rest then prefix"),
            "auth [redacted] then [redacted]"
        );
    }

    #[test]
    fn rejects_non_contributory_public_keys() {
        assert!(matches!(
            SealKey::from_hex(&"00".repeat(32)),
            Err(Error::InvalidKey)
        ));
        assert!(matches!(
            OpenKey::generate().open(&[0; 48]),
            Err(Error::Open)
        ));
    }

    #[test]
    fn sealed_fields_can_be_replaced_without_opening_other_fields() {
        let key = OpenKey::generate();
        let address = Address {
            tenant: Uuid::new_v4(),
            credential: Uuid::new_v4(),
        };
        let fields = SecretFields::from_strings(BTreeMap::from([
            ("password".into(), "fixture-secret".into()),
            ("token".into(), "original-token".into()),
        ]));
        let mut encrypted = key.public().seal_fields(address, &fields).unwrap();
        let update =
            SecretFields::from_strings(BTreeMap::from([("token".into(), "rotated-token".into())]));
        encrypted.extend(key.public().seal_fields(address, &update).unwrap());
        let opened = key.open_fields(address, &encrypted).unwrap();
        assert_eq!(opened.get("password"), Some("fixture-secret"));
        assert_eq!(opened.get("token"), Some("rotated-token"));
        let wrong = Address {
            credential: Uuid::new_v4(),
            ..address
        };
        assert!(matches!(
            key.open_fields(wrong, &encrypted),
            Err(Error::InvalidPayload)
        ));
    }
}
