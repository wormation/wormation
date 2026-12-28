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

#[cfg(test)]
mod tests {
    #[test]
    fn saved_webhook_url_stays_secret() {
        let kind = crate::descriptor::saved_only("webhookUrl").unwrap();
        assert!(!kind.testable());
        let other = "https://hooks.example.test/service/secret";
        let (meta, secrets) = kind
            .split([("url".into(), other.into())].into(), true)
            .unwrap();
        assert!(meta.is_empty());
        assert_eq!(secrets.get("url"), Some(other));
        assert!(kind.split(Default::default(), true).is_err());
    }
}
