use crate::{B64, Member, Outcome, Uuid, setting};
use base64::Engine;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use std::time::Duration;
use url::Url;
use web_push_native::{
    WebPushBuilder,
    jwt_simple::algorithms::{ECDSAP256PublicKeyLike, ES256KeyPair},
    p256::PublicKey,
};

pub(super) struct Push {
    vapid: ES256KeyPair,
    contact: String,
    storage: LessSafeKey,
}

fn subscription(json: &[u8]) -> Option<(Url, WebPushBuilder)> {
    if json.len() > 8192 {
        return None;
    }
    let value: serde_json::Value = serde_json::from_slice(json).ok()?;
    let url = Url::parse(value["endpoint"].as_str()?).ok()?;
    let host = url.domain()?;
    if url.scheme() != "https"
        || url.port().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() == "/"
        || !(matches!(
            host,
            "fcm.googleapis.com" | "updates.push.services.mozilla.com" | "web.push.apple.com"
        ) || host.ends_with(".push.apple.com")
            || host.ends_with(".notify.windows.com"))
    {
        return None;
    }
    let key = B64.decode(value["keys"]["p256dh"].as_str()?).ok()?;
    let auth = B64.decode(value["keys"]["auth"].as_str()?).ok()?;
    let builder = WebPushBuilder::new(
        url.as_str().parse().ok()?,
        PublicKey::from_sec1_bytes(&key).ok()?,
        auth.try_into().ok()?,
    );
    Some((url, builder))
}

fn context(member: Member, device: Uuid) -> Aad<String> {
    Aad::from(format!("{}:{}:{}", member.tenant, member.user, device))
}

impl Push {
    pub fn configured() -> Option<Self> {
        let contact = setting("VAPID_CONTACT")?;
        if !matches!(Url::parse(&contact).ok()?.scheme(), "mailto" | "https") {
            return None;
        }
        let key = B64.decode(setting("VAPID_PRIVATE_KEY")?).ok()?;
        let storage = B64.decode(setting("SUBSCRIPTION_KEY")?).ok()?;
        if key.len() != 32 || key == storage {
            return None;
        }
        Some(Self {
            vapid: ES256KeyPair::from_bytes(&key).ok()?,
            contact,
            storage: LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &storage).ok()?),
        })
    }
    pub fn public_key(&self) -> String {
        B64.encode(self.vapid.public_key().public_key().to_bytes_uncompressed())
    }
    pub fn seal(&self, member: Member, device: Uuid, json: &str) -> Option<Vec<u8>> {
        subscription(json.as_bytes())?;
        let nonce = rand::random::<[u8; 12]>();
        let mut payload = json.as_bytes().to_vec();
        self.storage
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                context(member, device),
                &mut payload,
            )
            .ok()?;
        payload.extend(nonce);
        Some(payload)
    }
    fn open(
        &self,
        member: Member,
        device: Uuid,
        payload: &mut [u8],
    ) -> Option<(Url, WebPushBuilder)> {
        let (body, nonce) = payload.split_at_mut(payload.len().checked_sub(12)?);
        let plain = self
            .storage
            .open_in_place(
                Nonce::try_assume_unique_for_key(nonce).ok()?,
                context(member, device),
                body,
            )
            .ok()?;
        subscription(plain)
    }
    pub async fn send(
        &self,
        member: Member,
        device: Uuid,
        mut payload: Vec<u8>,
        body: String,
        ttl: u64,
    ) -> Outcome {
        let Some((url, builder)) = self.open(member, device, &mut payload) else {
            return Outcome::Failed;
        };
        let Ok(request) = builder
            .with_valid_duration(Duration::from_secs(ttl))
            .with_vapid(&self.vapid, &self.contact)
            .build(body)
        else {
            return Outcome::Failed;
        };
        // The public client pins an allowed DNS result and follows no redirects.
        let Ok(client) = wormation_app::marketplace::client(&url, false).await else {
            return Outcome::Retry;
        };
        let (parts, encrypted) = request.into_parts();
        match client
            .post(url)
            .headers(parts.headers)
            .body(encrypted)
            .send()
            .await
        {
            Ok(response) => provider_result(response.status().as_u16()),
            Err(_) => Outcome::Retry,
        }
    }
}

fn provider_result(status: u16) -> Outcome {
    match status {
        200..=299 => Outcome::Accepted,
        404 | 410 => Outcome::Gone,
        408 | 429 | 500..=599 => Outcome::Retry,
        _ => Outcome::Failed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use web_push_native::p256::{
        SecretKey,
        elliptic_curve::{Generate, sec1::ToSec1Point},
    };

    #[test]
    fn provider_outcomes() {
        assert!(provider_result(201) == Outcome::Accepted);
        for status in [404, 410] {
            assert!(provider_result(status) == Outcome::Gone);
        }
        for status in [408, 429, 503] {
            assert!(provider_result(status) == Outcome::Retry);
        }
        for status in [307, 400, 403, 413] {
            assert!(provider_result(status) == Outcome::Failed);
        }
    }

    #[test]
    fn encrypted_subscription_and_web_push_are_bound_to_the_device() {
        let push = Push {
            vapid: ES256KeyPair::generate(),
            storage: LessSafeKey::new(
                UnboundKey::new(&AES_256_GCM, &rand::random::<[u8; 32]>()).unwrap(),
            ),
            contact: "mailto:admin@example.test".into(),
        };
        let private = SecretKey::generate();
        let public = private.public_key().to_sec1_point(false);
        let auth = rand::random::<[u8; 16]>();
        let endpoint = "https://updates.push.services.mozilla.com/wpush/v2/example";
        let json = serde_json::json!({"endpoint":endpoint,"keys":{
            "p256dh":B64.encode(public.as_bytes()),"auth":B64.encode(auth)
        }})
        .to_string();
        let member = Member {
            tenant: Uuid::new_v4(),
            user: Uuid::new_v4(),
        };
        let device = Uuid::new_v4();
        let mut encrypted = push.seal(member, device, &json).unwrap();
        assert!(!String::from_utf8_lossy(&encrypted).contains(endpoint));
        assert!(
            push.open(member, Uuid::new_v4(), &mut encrypted.clone())
                .is_none()
        );
        assert!(
            push.open(
                Member {
                    tenant: Uuid::new_v4(),
                    ..member
                },
                device,
                &mut encrypted.clone()
            )
            .is_none()
        );
        let (url, builder) = push.open(member, device, &mut encrypted).unwrap();
        let request = builder
            .with_valid_duration(Duration::from_secs(60))
            .with_vapid(&push.vapid, &push.contact)
            .build("test message")
            .unwrap();
        assert_eq!(url.as_str(), endpoint);
        assert_eq!(request.headers()["content-encoding"], "aes128gcm");
        assert_eq!(request.headers()["ttl"], "60");
        assert!(
            request.headers()["authorization"]
                .to_str()
                .unwrap()
                .ends_with(&push.public_key())
        );
        assert!(!String::from_utf8_lossy(request.body()).contains("test message"));
        assert_eq!(
            web_push_native::decrypt(request.into_body(), &private, &auth).unwrap(),
            b"test message"
        );
        for invalid in [
            "http://fcm.googleapis.com/push",
            "https://127.0.0.1/push",
            "https://fcm.googleapis.com.example.test/push",
            "https://fcm.googleapis.com:444/push",
            "https://user@web.push.apple.com/push",
        ] {
            assert!(subscription(json.replace(endpoint, invalid).as_bytes()).is_none());
        }
    }
}
