//! Discoverable WebAuthn credentials. Only the PostgreSQL attempt store sees
//! serialized ceremony state; the browser receives public options alone.
use std::time::Duration;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use url::Url;
use webauthn_rs::prelude::*;
use wormation_db::{
    PgPool,
    passkeys::{self as db, Attempt, Browser, Change, Outcome},
};

use crate::{LoginSession, local_browser};

pub struct RelyingParty {
    webauthn: Webauthn,
    origin: String,
    rp: String,
}

pub struct Options {
    pub id: Uuid,
    pub json: String,
}

#[derive(Debug)]
pub enum Error {
    Rejected,
    Full,
    Unavailable,
}
type Result<T> = std::result::Result<T, Error>;

impl From<wormation_db::DbError> for Error {
    fn from(_: wormation_db::DbError) -> Self {
        Self::Unavailable
    }
}
impl From<WebauthnError> for Error {
    fn from(_: WebauthnError) -> Self {
        Self::Rejected
    }
}
impl From<serde_json::Error> for Error {
    fn from(_: serde_json::Error) -> Self {
        Self::Rejected
    }
}

// The library may trace credential data at debug/trace levels.
fn private<T>(f: impl FnOnce() -> T) -> T {
    tracing::subscriber::with_default(tracing::subscriber::NoSubscriber::default(), f)
}

fn validate_response(origin: &str, data: &[u8], kind: &str, id: &str, raw: &[u8]) -> Result<()> {
    let client: Value = serde_json::from_slice(data)?;
    if kind != "public-key"
        || !(1..=1023).contains(&raw.len())
        || id != URL_SAFE_NO_PAD.encode(raw)
        || client["origin"] != origin
        || client.get("crossOrigin").is_some_and(|flag| flag != false)
        || client.get("topOrigin").is_some()
    {
        return Err(Error::Rejected);
    }
    Ok(())
}

impl RelyingParty {
    pub fn new(base: Option<&Url>) -> std::result::Result<Self, &'static str> {
        let base = base.ok_or("configure WORMATION_PUBLIC_BASE_URL")?;
        let rp = base.domain().ok_or("a DNS hostname is required")?;
        if !(base.scheme() == "https" || (base.scheme() == "http" && rp == "localhost"))
            || !base.username().is_empty()
            || base.password().is_some()
            || base.query().is_some()
            || base.fragment().is_some()
        {
            return Err("use a public HTTPS URL without credentials, query or fragment");
        }
        if rp.len() > 253
            || rp.split('.').any(|label| {
                label.is_empty()
                    || label.len() > 63
                    || label.starts_with('-')
                    || label.ends_with('-')
                    || !label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
            || (rp != "localhost" && psl::domain_str(rp).is_none())
        {
            return Err("use a specific DNS hostname below a public suffix");
        }
        let origin = base.origin().ascii_serialization();
        let url = Url::parse(&origin).map_err(|_| "invalid origin")?;
        let webauthn = WebauthnBuilder::new(rp, &url)
            .and_then(|b| {
                b.rp_name("Wormation")
                    .timeout(Duration::from_secs(300))
                    .build()
            })
            .map_err(|_| "invalid WebAuthn relying party")?;
        Ok(Self {
            webauthn,
            origin,
            rp: rp.to_owned(),
        })
    }

    pub fn origin(&self) -> &str {
        &self.origin
    }

    fn registration<'a>(&'a self, browser: &'a Browser) -> Attempt<'a> {
        Attempt {
            origin: &self.origin,
            binding: &browser.session_hash,
            owner: Some((browser.user, browser.tenant)),
        }
    }

    pub async fn begin_registration(
        &self,
        pool: &PgPool,
        browser: &Browser,
        email: &str,
        name: &str,
    ) -> Result<Options> {
        let entries = browser.list(pool).await?;
        if entries.len() >= 10 {
            return Err(Error::Full);
        }
        let exclude = entries
            .into_iter()
            .filter(|e| e.rp_id == self.rp)
            .map(|e| e.credential_id)
            .collect();
        let (options, state) = private(|| {
            self.webauthn
                .start_passkey_registration(browser.user, email, email, Some(exclude))
        })?;
        // The general passkey API also supports non-discoverable credentials.
        // Narrow its browser options for username-free sign-in.
        let mut public = serde_json::to_value(options)?["publicKey"].take();
        public["authenticatorSelection"]["residentKey"] = json!("required");
        public["authenticatorSelection"]["requireResidentKey"] = json!(true);
        let id = self
            .registration(browser)
            .start(pool, Some(name), &serde_json::to_value(state)?)
            .await?
            .ok_or(Error::Full)?;
        Ok(Options {
            id,
            json: public.to_string(),
        })
    }

    pub async fn finish_registration(
        &self,
        pool: &PgPool,
        browser: &Browser,
        id: Uuid,
        input: &str,
    ) -> Result<()> {
        let (state, Some(name)) = self
            .registration(browser)
            .consume(pool, id)
            .await?
            .ok_or(Error::Rejected)?
        else {
            return Err(Error::Rejected);
        };
        let response: RegisterPublicKeyCredential = serde_json::from_str(input)?;
        validate_response(
            &self.origin,
            &response.response.client_data_json,
            &response.type_,
            &response.id,
            &response.raw_id,
        )?;
        if response.extensions.cred_props.as_ref().and_then(|p| p.rk) == Some(false) {
            return Err(Error::Rejected);
        }
        let state = serde_json::from_value(state)?;
        let key = private(|| self.webauthn.finish_passkey_registration(&response, &state))?;
        if *key.cred_id() != response.raw_id {
            return Err(Error::Rejected);
        }
        let verifier = serde_json::to_value(&key)?;
        let change = Change::Register {
            rp: &self.rp,
            credential: key.cred_id(),
            verifier: &verifier,
            name: &name,
        };
        match browser.change(pool, change).await? {
            Outcome::Saved => Ok(()),
            _ => Err(Error::Rejected),
        }
    }

    fn login<'a>(&'a self, binding: &'a [u8]) -> Attempt<'a> {
        Attempt {
            origin: &self.origin,
            binding,
            owner: None,
        }
    }

    pub async fn begin_login(&self, pool: &PgPool, binding: &[u8]) -> Result<Options> {
        let (options, state) = private(|| self.webauthn.start_discoverable_authentication())?;
        // Explicit button, no conditional mediation or account-specific allow list.
        let mut public = serde_json::to_value(options)?["publicKey"].take();
        public
            .as_object_mut()
            .ok_or(Error::Unavailable)?
            .remove("allowCredentials");
        let id = self
            .login(binding)
            .start(pool, None, &serde_json::to_value(state)?)
            .await?
            .ok_or(Error::Full)?;
        Ok(Options {
            id,
            json: public.to_string(),
        })
    }

    pub async fn finish_login(
        &self,
        pool: &PgPool,
        binding: &[u8],
        id: Uuid,
        input: &str,
    ) -> Result<LoginSession> {
        let (state, _) = self
            .login(binding)
            .consume(pool, id)
            .await?
            .ok_or(Error::Rejected)?;
        let response: PublicKeyCredential = serde_json::from_str(input)?;
        validate_response(
            &self.origin,
            &response.response.client_data_json,
            &response.type_,
            &response.id,
            &response.raw_id,
        )?;
        let (user, credential) = private(|| {
            self.webauthn
                .identify_discoverable_authentication(&response)
        })?;
        let mut stored = db::lookup(pool, user, &self.rp, credential)
            .await?
            .ok_or(Error::Rejected)?;
        let mut key: Passkey = serde_json::from_value(stored.verifier)?;
        let state = serde_json::from_value(state)?;
        let result = private(|| {
            self.webauthn
                .finish_discoverable_authentication_v2(&response, state, &key)
        })?;
        if !result.user_verified() || key.update_credential(&result).is_none() {
            return Err(Error::Rejected);
        }
        stored.verifier = serde_json::to_value(key)?;
        local_browser(pool, user, Some(stored))
            .await
            .map_err(|_| Error::Unavailable)?
            .ok_or(Error::Rejected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_data_must_be_same_origin() {
        let origin = "https://login.example.test";
        for data in [
            json!({"origin":origin, "crossOrigin":true}),
            json!({"origin":"https://other.example.test"}),
            json!({"origin":origin, "topOrigin":"https://example.test"}),
        ] {
            assert!(
                validate_response(
                    origin,
                    data.to_string().as_bytes(),
                    "public-key",
                    "AQ",
                    &[1]
                )
                .is_err()
            );
        }
        let data = serde_json::to_vec(&json!({"origin":origin,"crossOrigin":false})).unwrap();
        assert!(validate_response(origin, &data, "public-key", "AQ", &[1]).is_ok());
        assert!(validate_response(origin, &data, "public-key", "Ag", &[1]).is_err());
    }

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn rejected_assertion_consumes_its_state(pool: PgPool) {
        let rp =
            RelyingParty::new(Some(&Url::parse("https://login.example.test").unwrap())).unwrap();
        let binding = &[1; 32];
        let options = rp.begin_login(&pool, binding).await.unwrap();
        let public: Value = serde_json::from_str(&options.json).unwrap();
        assert!(public.get("allowCredentials").is_none());
        assert_eq!(public["userVerification"], "required");
        assert!(matches!(
            rp.finish_login(&pool, binding, options.id, "{}").await,
            Err(Error::Rejected)
        ));
        assert!(
            rp.login(binding)
                .consume(&pool, options.id)
                .await
                .unwrap()
                .is_none()
        );
        pool.close().await;
        assert!(matches!(
            rp.begin_login(&pool, binding).await,
            Err(Error::Unavailable)
        ));
    }

    #[test]
    fn configured_origin_is_exact() {
        for invalid in [
            "https://127.0.0.1",
            "https://[::1]",
            "http://example.com",
            "https://com",
            "https://co.uk",
            "https://github.io",
            "https://*.example.com",
            "https://user@example.com",
            "https://example.com/?p",
            "https://example.com/#x",
        ] {
            assert!(
                RelyingParty::new(Some(&Url::parse(invalid).unwrap())).is_err(),
                "{invalid}"
            );
        }
        for valid in ["http://localhost:5173", "https://auth.example.com:8443"] {
            assert_eq!(
                RelyingParty::new(Some(&Url::parse(valid).unwrap()))
                    .unwrap()
                    .origin(),
                valid
            );
        }
    }
}
