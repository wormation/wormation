use crate::{Outcome, Uuid, setting};
use chrono::{DateTime, Utc};
use lettre::{
    AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor, message::Mailbox,
    transport::smtp::authentication::Credentials,
};
use url::Url;

pub(super) struct Mail {
    transport: AsyncSmtpTransport<Tokio1Executor>,
    from: Mailbox,
    base: Url,
}

impl Mail {
    pub fn configured(base: &Url) -> Option<Self> {
        let host = setting("SMTP_HOST")?;
        let capture = cfg!(debug_assertions)
            && host == "127.0.0.1"
            && setting("SMTP_CAPTURE").as_deref() == Some("true");
        if !base.username().is_empty()
            || base.password().is_some()
            || base.host().is_none()
            || (base.scheme() != "https"
                && !(capture
                    && base.scheme() == "http"
                    && matches!(base.host_str(), Some("localhost" | "127.0.0.1"))))
        {
            return None;
        }
        let mut transport = if capture {
            AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(host)
        } else {
            AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&host).ok()?
        };
        if let Some(port) = setting("SMTP_PORT") {
            transport = transport.port(port.parse().ok()?)
        }
        match (setting("SMTP_USER"), setting("SMTP_PASSWORD")) {
            (Some(user), Some(password)) if !capture => {
                transport = transport.credentials(Credentials::new(user, password))
            }
            (None, None) => (),
            _ => return None,
        }
        Some(Self {
            transport: transport.build(),
            from: setting("SMTP_FROM")?.parse().ok()?,
            base: base.clone(),
        })
    }

    pub async fn send(&self, address: &str, subject: &str, body: String) -> Outcome {
        let Ok(to) = address.parse::<lettre::Address>() else {
            return Outcome::Failed;
        };
        let Ok(message) = Message::builder()
            .from(self.from.clone())
            .to(to.into())
            .subject(subject)
            .body(body)
        else {
            return Outcome::Failed;
        };
        match self.transport.send(message).await {
            Ok(_) => Outcome::Accepted,
            Err(error) if error.is_permanent() => Outcome::Failed,
            Err(_) => Outcome::Retry,
        }
    }

    pub async fn review(
        &self,
        address: &str,
        approval: Uuid,
        run: Uuid,
        expiry: DateTime<Utc>,
        reminder: bool,
    ) -> Outcome {
        let Ok(review) = self
            .base
            .join(&format!("/approvals?run={run}&request={approval}"))
        else {
            return Outcome::Failed;
        };
        let Ok(profile) = self.base.join("/profile#notifications") else {
            return Outcome::Failed;
        };
        let subject = if reminder {
            "Wormation: approval deadline approaching"
        } else {
            "Wormation: an approval needs your review"
        };
        let deadline = expiry.format("%Y-%m-%d %H:%M UTC");
        let body = format!(
            "A request is waiting for your decision. Review it by {deadline}.\n\n\
             Review in Wormation: {review}\n\nManage notification preferences: {profile}"
        );
        self.send(address, subject, body).await
    }
}
