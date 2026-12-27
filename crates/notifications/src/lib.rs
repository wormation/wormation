//! Personal approval notifications.
mod mail;
mod push;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use chrono::Utc;
use sha2::{Digest, Sha256};
use std::{sync::Arc, time::Duration};
use tokio::time::timeout;
use url::Url;
use wormation_db::{
    PgPool, Uuid,
    notifications::{self as db, Member, Outcome},
};

const SEND_TIMEOUT: Duration = Duration::from_secs(20);

fn setting(name: &str) -> Option<String> {
    std::env::var(format!("WORMATION_NOTIFICATION_{name}"))
        .ok()
        .filter(|s| !s.trim().is_empty())
}

#[derive(Default)]
pub struct Channels {
    mail: Option<mail::Mail>,
    push: Option<push::Push>,
}

impl Channels {
    pub fn configured(public: Option<&Url>) -> Self {
        let mail = public.and_then(mail::Mail::configured);
        let push = push::Push::configured();
        if mail.is_none() && setting("SMTP_HOST").is_some() {
            tracing::warn!("Approval email disabled: check SMTP settings and public URL");
        }
        if push.is_none() && setting("VAPID_PRIVATE_KEY").is_some() {
            tracing::warn!("Approval push disabled: check VAPID and subscription key settings");
        }
        Self { mail, push }
    }

    pub fn email_available(&self) -> bool {
        self.mail.is_some()
    }
    pub fn public_key(&self) -> String {
        self.push
            .as_ref()
            .map(push::Push::public_key)
            .unwrap_or_default()
    }

    pub async fn issue(&self, pool: &PgPool, member: Member) -> Result<(), Error> {
        let mail = self.mail.as_ref().ok_or(Error::Disabled)?;
        let code = B64.encode(rand::random::<[u8; 9]>());
        let address = member
            .issue(pool, &Sha256::digest(code.as_bytes()))
            .await?
            .ok_or(Error::Throttled)?;
        let body = format!(
            "Enter this code in My profile to enable approval emails: {code}\n\nIt expires in ten minutes. If you did not request this, ignore this email."
        );
        match timeout(
            SEND_TIMEOUT,
            mail.send(&address, "Wormation: verify approval emails", body),
        )
        .await
        {
            Ok(Outcome::Accepted) => Ok(()),
            _ => Err(Error::Delivery),
        }
    }

    pub async fn verify(&self, pool: &PgPool, member: Member, code: &str) -> Result<(), Error> {
        if !self.email_available() {
            return Err(Error::Disabled);
        }
        if code.len() > 64
            || !member
                .verify(pool, &Sha256::digest(code.trim().as_bytes()))
                .await?
        {
            return Err(Error::Verification);
        }
        Ok(())
    }

    pub async fn subscribe(
        &self,
        pool: &PgPool,
        member: Member,
        device: Uuid,
        json: &str,
    ) -> Result<(), Error> {
        let push = self.push.as_ref().ok_or(Error::Disabled)?;
        let sealed = push.seal(member, device, json).ok_or(Error::Subscription)?;
        if !member.register(pool, device, &sealed).await? {
            return Err(Error::DeviceLimit);
        }
        Ok(())
    }

    pub async fn test(&self, pool: &PgPool, member: Member, device: Uuid) -> Result<(), Error> {
        let push = self.push.as_ref().ok_or(Error::Disabled)?;
        let (id, subscription) = member
            .test_device(pool, device)
            .await?
            .ok_or(Error::Throttled)?;
        let send = push.send(member, device, subscription, r#"{"test":true}"#.into(), 60);
        match timeout(SEND_TIMEOUT, send).await {
            Ok(Outcome::Accepted) => Ok(()),
            Ok(Outcome::Gone) => {
                db::retire(pool, member.tenant, id).await?;
                Err(Error::Subscription)
            }
            _ => Err(Error::Delivery),
        }
    }

    async fn deliver(&self, pool: &PgPool, email: bool) -> wormation_db::Result<bool> {
        let Some(job) = db::claim(pool, email, !email).await? else {
            return Ok(false);
        };
        let Some(message) = job.prepare(pool).await? else {
            return Ok(true);
        };
        let send = async {
            let ttl = (message.expires_at - Utc::now()).num_seconds();
            if ttl <= 0 {
                return Outcome::Skipped;
            }
            match (
                &self.mail,
                &self.push,
                message.device_id,
                message.subscription,
            ) {
                (Some(mail), _, None, None) => {
                    mail.review(
                        &message.email,
                        job.approval_id,
                        message.run_id,
                        message.expires_at,
                        job.reminder,
                    )
                    .await
                }
                (_, Some(push), Some(device), Some(subscription)) => {
                    let body=serde_json::json!({"approval":job.approval_id,"run":message.run_id,"reminder":job.reminder}).to_string();
                    push.send(
                        Member {
                            tenant: job.tenant_id,
                            user: job.user_id,
                        },
                        device,
                        subscription,
                        body,
                        ttl.min(43200) as u64,
                    )
                    .await
                }
                _ => Outcome::Failed,
            }
        };
        let result = timeout(SEND_TIMEOUT, send).await.unwrap_or(Outcome::Retry);
        job.finish(pool, result).await?;
        Ok(true)
    }

    pub async fn run(self: Arc<Self>, pool: PgPool) {
        let dispatch = async |email| {
            loop {
                match self.deliver(&pool, email).await {
                    Ok(true) => continue,
                    Ok(false) => (),
                    Err(_) => tracing::warn!("Approval delivery queue unavailable"),
                }
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
        };
        tokio::join!(
            async {
                if self.mail.is_some() {
                    dispatch(true).await
                }
            },
            async {
                if self.push.is_some() {
                    dispatch(false).await
                }
            }
        );
    }
}

pub enum Error {
    Disabled,
    Throttled,
    Subscription,
    Verification,
    Delivery,
    DeviceLimit,
    Database,
}
impl From<wormation_db::DbError> for Error {
    fn from(_: wormation_db::DbError) -> Self {
        Self::Database
    }
}
