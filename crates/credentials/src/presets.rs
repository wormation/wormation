//! Shared OAuth app settings and compatibility for already saved credentials.
//! New service credentials are described by installed packages.

pub const PRESET_ID_FIELD: &str = "presetId";
pub const TOKEN_AUTH_METHOD_FIELD: &str = "tokenAuthMethod";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TokenAuthMethod {
    Post,
    Basic,
}

impl TokenAuthMethod {
    pub fn parse(value: Option<&str>) -> Result<Self, crate::Error> {
        match value {
            None | Some("" | "post") => Ok(Self::Post),
            Some("basic") => Ok(Self::Basic),
            Some(_) => Err(crate::Error::InvalidTokenAuthMethod),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Post => "post",
            Self::Basic => "basic",
        }
    }
}

#[derive(Clone, Copy)]
pub struct OAuthProvider {
    pub id: &'static str,
    pub display_name: &'static str,
    pub authorization_url: &'static str,
    pub token_url: &'static str,
}

pub const OAUTH_PROVIDERS: &[OAuthProvider] = &[
    OAuthProvider {
        id: "google",
        display_name: "Google",
        authorization_url: "https://accounts.google.com/o/oauth2/v2/auth",
        token_url: "https://oauth2.googleapis.com/token",
    },
    OAuthProvider {
        id: "github",
        display_name: "GitHub",
        authorization_url: "https://github.com/login/oauth/authorize",
        token_url: "https://github.com/login/oauth/access_token",
    },
    OAuthProvider {
        id: "slack",
        display_name: "Slack",
        authorization_url: "https://slack.com/oauth/v2/authorize",
        token_url: "https://slack.com/api/oauth.v2.access",
    },
    OAuthProvider {
        id: "microsoft",
        display_name: "Microsoft",
        authorization_url: "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
        token_url: "https://login.microsoftonline.com/common/oauth2/v2.0/token",
    },
];

pub fn provider_by_id(id: &str) -> Option<&'static OAuthProvider> {
    OAUTH_PROVIDERS.iter().find(|provider| provider.id == id)
}

pub fn legacy_google_consent(saved: &crate::PublicMeta) -> bool {
    matches!(
        saved.get(PRESET_ID_FIELD).map(String::as_str),
        Some("google-calendar" | "google-drive" | "youtube" | "gmail")
    )
}

/// Match the literal input before any URL parser can normalize escapes or traversal.
pub fn discord_webhook(value: &str) -> Option<(&str, &str)> {
    let tail = value.strip_prefix("https://discord.com/api/")?;
    let (id, token) = tail
        .strip_prefix("v10/")
        .unwrap_or(tail)
        .strip_prefix("webhooks/")?
        .split_once('/')?;
    (!id.starts_with('0')
        && id.bytes().all(|b| b.is_ascii_digit())
        && id.parse::<u64>().is_ok()
        && !matches!(token, "" | "." | "..")
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~')))
    .then_some((id, token))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webhook_storage_is_generic_but_discord_requires_literal_parts() {
        let kind = crate::descriptor::saved_only("webhookUrl").unwrap();
        assert!(!kind.testable());
        let other = "https://hooks.example.test/service/secret";
        let (meta, secrets) = kind
            .split([("url".into(), other.into())].into(), true)
            .unwrap();
        assert!(meta.is_empty());
        assert_eq!(secrets.get("url"), Some(other));
        assert!(discord_webhook(other).is_none());
        assert!(kind.split(Default::default(), true).is_err());
        for prefix in ["api", "api/v10"] {
            assert_eq!(
                discord_webhook(&format!(
                    "https://discord.com/{prefix}/webhooks/123/ab-CD_1"
                )),
                Some(("123", "ab-CD_1"))
            );
        }
        for part in [
            "discord.com:443/api/webhooks/1/a",
            "u@discord.com/api/webhooks/1/a",
            "discord.com/api/../api/webhooks/1/a",
            "discord.com/api/v9/webhooks/1/a",
            "discord.com/api/webhooks/0/a",
            "discord.com/api/webhooks/+1/a",
            "discord.com/api/webhooks/18446744073709551616/a",
            "discord.com/api/webhooks/1/",
            "discord.com/api/webhooks/1/%61",
            "discord.com/api/webhooks/1/..",
            "discord.com/api/webhooks/1/a/",
            "discord.com/api/webhooks/1/a?wait=true",
            "discord.com/api/webhooks/1/a#x",
            "discord.com/api/webhooks/1/a\\b",
        ] {
            assert!(discord_webhook(&format!("https://{part}")).is_none());
        }
    }
}
