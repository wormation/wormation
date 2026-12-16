use crate::oauth;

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
    pub extra_auth_params: &'static [(&'static str, &'static str)],
    pub token_auth_method: TokenAuthMethod,
}

#[derive(Clone, Copy)]
pub struct ScopeOption {
    pub value: &'static str,
    pub label: &'static str,
    pub description: &'static str,
}

#[derive(Clone, Copy)]
pub struct ServicePreset {
    pub id: &'static str,
    pub display_name: &'static str,
    pub icon: &'static str,
    pub credential_type: &'static str,
    pub provider_id: Option<&'static str>,
    pub node_kinds: &'static [&'static str],
    pub fixed_fields: &'static [(&'static str, &'static str)],
    pub default_fields: &'static [(&'static str, &'static str)],
    pub scope_options: &'static [ScopeOption],
    pub test_path: Option<&'static str>,
    pub test_query: &'static [(&'static str, &'static str)],
    pub test_only_on_origin: Option<&'static str>,
    pub setup_hint: &'static str,
}

pub const OAUTH_PROVIDERS: &[OAuthProvider] = &[
    OAuthProvider {
        id: "google",
        display_name: "Google",
        authorization_url: "https://accounts.google.com/o/oauth2/v2/auth",
        token_url: "https://oauth2.googleapis.com/token",
        extra_auth_params: &[("access_type", "offline"), ("prompt", "consent")],
        token_auth_method: TokenAuthMethod::Post,
    },
    OAuthProvider {
        id: "github",
        display_name: "GitHub",
        authorization_url: "https://github.com/login/oauth/authorize",
        token_url: "https://github.com/login/oauth/access_token",
        extra_auth_params: &[],
        token_auth_method: TokenAuthMethod::Post,
    },
    OAuthProvider {
        id: "slack",
        display_name: "Slack",
        authorization_url: "https://slack.com/oauth/v2/authorize",
        token_url: "https://slack.com/api/oauth.v2.access",
        extra_auth_params: &[],
        token_auth_method: TokenAuthMethod::Post,
    },
    OAuthProvider {
        id: "microsoft",
        display_name: "Microsoft",
        authorization_url: "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
        token_url: "https://login.microsoftonline.com/common/oauth2/v2.0/token",
        extra_auth_params: &[],
        token_auth_method: TokenAuthMethod::Post,
    },
];

pub const PRESETS: &[ServicePreset] = &[
    ServicePreset {
        id: "google-calendar",
        display_name: "Google Calendar",
        icon: "calendar-days",
        credential_type: oauth::AUTHORIZATION_CODE,
        provider_id: Some("google"),
        node_kinds: &["integration.googleCalendar"],
        fixed_fields: &[
            ("origin", "https://www.googleapis.com"),
            (
                "authorizationUrl",
                "https://accounts.google.com/o/oauth2/v2/auth",
            ),
            ("tokenUrl", "https://oauth2.googleapis.com/token"),
        ],
        default_fields: &[(
            "scope",
            "https://www.googleapis.com/auth/calendar.events.readonly",
        )],
        scope_options: &[
            ScopeOption {
                value: "https://www.googleapis.com/auth/calendar.events.readonly",
                label: "Read-only",
                description: "List calendar events without modifying them.",
            },
            ScopeOption {
                value: "https://www.googleapis.com/auth/calendar.events",
                label: "Read & write",
                description: "List, create, and update calendar events.",
            },
        ],
        test_path: Some("/calendar/v3/users/me/calendarList"),
        test_query: &[("maxResults", "1")],
        test_only_on_origin: Some("https://www.googleapis.com"),
        setup_hint: "Enable the Google Calendar API in Google Cloud Console and add Wormation's callback URL to your OAuth 2.0 client.",
    },
    ServicePreset {
        id: "google-drive",
        display_name: "Google Drive",
        icon: "cloud-upload",
        credential_type: oauth::AUTHORIZATION_CODE,
        provider_id: Some("google"),
        node_kinds: &["integration.googleDrive"],
        fixed_fields: &[
            ("origin", "https://www.googleapis.com"),
            (
                "authorizationUrl",
                "https://accounts.google.com/o/oauth2/v2/auth",
            ),
            ("tokenUrl", "https://oauth2.googleapis.com/token"),
        ],
        default_fields: &[("scope", "https://www.googleapis.com/auth/drive.file")],
        scope_options: &[ScopeOption {
            value: "https://www.googleapis.com/auth/drive.file",
            label: "App-created files",
            description: "Upload and manage files opened or created with this app.",
        }],
        test_path: Some("/drive/v3/about"),
        test_query: &[("fields", "user")],
        test_only_on_origin: Some("https://www.googleapis.com"),
        setup_hint: "Enable the Google Drive API in Google Cloud Console and add Wormation's callback URL to your OAuth 2.0 client.",
    },
    ServicePreset {
        id: "youtube",
        display_name: "YouTube",
        icon: "video",
        credential_type: oauth::AUTHORIZATION_CODE,
        provider_id: Some("google"),
        node_kinds: &["integration.youtube"],
        fixed_fields: &[
            ("origin", "https://youtube.googleapis.com"),
            (
                "authorizationUrl",
                "https://accounts.google.com/o/oauth2/v2/auth",
            ),
            ("tokenUrl", "https://oauth2.googleapis.com/token"),
        ],
        default_fields: &[("scope", "https://www.googleapis.com/auth/youtube.readonly")],
        scope_options: &[ScopeOption {
            value: "https://www.googleapis.com/auth/youtube.readonly",
            label: "Read-only",
            description: "Read liked videos and channel metadata.",
        }],
        test_path: Some("/youtube/v3/channels"),
        test_query: &[("part", "id"), ("mine", "true")],
        test_only_on_origin: Some("https://youtube.googleapis.com"),
        setup_hint: "Enable the YouTube Data API v3 in Google Cloud Console and add Wormation's callback URL to your OAuth 2.0 client.",
    },
    ServicePreset {
        id: "gmail",
        display_name: "Gmail",
        icon: "brand:gmail",
        credential_type: oauth::AUTHORIZATION_CODE,
        provider_id: Some("google"),
        node_kinds: &["integration.gmail"],
        fixed_fields: &[
            ("origin", "https://gmail.googleapis.com"),
            (
                "authorizationUrl",
                "https://accounts.google.com/o/oauth2/v2/auth",
            ),
            ("tokenUrl", "https://oauth2.googleapis.com/token"),
        ],
        default_fields: &[("scope", "https://www.googleapis.com/auth/gmail.readonly")],
        scope_options: &[
            ScopeOption {
                value: "https://www.googleapis.com/auth/gmail.readonly",
                label: "Read-only",
                description: "Read Gmail messages and labels.",
            },
            ScopeOption {
                value: "https://www.googleapis.com/auth/gmail.modify",
                label: "Read & modify",
                description: "Read, label, and send Gmail messages.",
            },
        ],
        test_path: Some("/gmail/v1/users/me/profile"),
        test_query: &[],
        test_only_on_origin: Some("https://gmail.googleapis.com"),
        setup_hint: "Enable the Gmail API in Google Cloud Console and add Wormation's callback URL to your OAuth 2.0 client.",
    },
    ServicePreset {
        id: "github-oauth",
        display_name: "GitHub (OAuth)",
        icon: "brand:github",
        credential_type: oauth::AUTHORIZATION_CODE,
        provider_id: Some("github"),
        node_kinds: &["integration.github"],
        fixed_fields: &[
            ("origin", "https://api.github.com"),
            (
                "authorizationUrl",
                "https://github.com/login/oauth/authorize",
            ),
            ("tokenUrl", "https://github.com/login/oauth/access_token"),
        ],
        default_fields: &[("scope", "read:user repo")],
        scope_options: &[
            ScopeOption {
                value: "read:user public_repo",
                label: "Public repositories",
                description: "Read profile details and access public repositories.",
            },
            ScopeOption {
                value: "read:user repo",
                label: "All repositories",
                description: "Access both public and private repositories.",
            },
        ],
        test_path: Some("/user"),
        test_query: &[],
        test_only_on_origin: Some("https://api.github.com"),
        setup_hint: "Register an OAuth App in GitHub Developer Settings with Wormation's callback URL.",
    },
    ServicePreset {
        id: "todoist",
        display_name: "Todoist",
        icon: "list-todo",
        credential_type: "httpBearer",
        provider_id: None,
        node_kinds: &["integration.todoist"],
        fixed_fields: &[("origin", "https://api.todoist.com")],
        default_fields: &[],
        scope_options: &[],
        test_path: Some("/rest/v2/projects"),
        test_query: &[],
        test_only_on_origin: Some("https://api.todoist.com"),
        setup_hint: "Copy your personal API token from Todoist Settings → Integrations → Developer.",
    },
    ServicePreset {
        id: "capacities",
        display_name: "Capacities",
        icon: "notebook-pen",
        credential_type: "httpBearer",
        provider_id: None,
        node_kinds: &["integration.capacities"],
        fixed_fields: &[("origin", "https://api.capacities.io")],
        default_fields: &[],
        scope_options: &[],
        test_path: Some("/spaces"),
        test_query: &[],
        test_only_on_origin: Some("https://api.capacities.io"),
        setup_hint: "Create an API token with api:read and api:write in Capacities Settings → Capacities API.",
    },
    ServicePreset {
        id: "postiz",
        display_name: "Postiz",
        icon: "send",
        credential_type: "httpHeader",
        provider_id: None,
        node_kinds: &["integration.postiz"],
        fixed_fields: &[("header", "Authorization")],
        default_fields: &[("origin", "https://api.postiz.com")],
        scope_options: &[],
        test_path: Some("/public/v1/integrations"),
        test_query: &[],
        test_only_on_origin: Some("https://api.postiz.com"),
        setup_hint: "Enter your raw Postiz API key as the header value. Keep https://api.postiz.com for Postiz Cloud, or change Allowed origin for self-hosted Postiz.",
    },
    ServicePreset {
        id: "nocodb",
        display_name: "NocoDB",
        icon: "table-properties",
        credential_type: "httpHeader",
        provider_id: None,
        node_kinds: &["integration.nocoDb"],
        fixed_fields: &[("header", "xc-token")],
        default_fields: &[("origin", "https://app.nocodb.com")],
        scope_options: &[],
        test_path: None,
        test_query: &[],
        test_only_on_origin: None,
        setup_hint: "Create an API token in NocoDB Account Settings and set Allowed origin to your NocoDB host.",
    },
    ServicePreset {
        id: "home-assistant",
        display_name: "Home Assistant",
        icon: "house-plug",
        credential_type: "httpBearer",
        provider_id: None,
        node_kinds: &["integration.homeAssistant"],
        fixed_fields: &[],
        default_fields: &[],
        scope_options: &[],
        test_path: Some("/api/"),
        test_query: &[],
        test_only_on_origin: None,
        setup_hint: "Create a long-lived access token under Security in your Home Assistant profile and enter the exact origin (including port if non-default).",
    },
    ServicePreset {
        id: "discord-webhook",
        display_name: "Discord Webhook",
        icon: "brand:discord",
        credential_type: "webhookUrl",
        provider_id: None,
        node_kinds: &["integration.discordWebhook"],
        fixed_fields: &[],
        default_fields: &[],
        scope_options: &[],
        test_path: None,
        test_query: &[],
        test_only_on_origin: None,
        setup_hint: "Copy the Webhook URL from Discord channel settings under Integrations → Webhooks. Saving does not send a message.",
    },
    ServicePreset {
        id: "discord-bot",
        display_name: "Discord Bot",
        icon: "brand:discord",
        credential_type: "httpHeader",
        provider_id: None,
        node_kinds: &["integration.discord", "integration.discordApproval"],
        fixed_fields: &[
            ("origin", "https://discord.com"),
            ("header", "Authorization"),
        ],
        default_fields: &[],
        scope_options: &[],
        test_path: Some("/api/v10/users/@me"),
        test_query: &[],
        test_only_on_origin: Some("https://discord.com"),
        setup_hint: "Enter your Discord bot token prefixed with \"Bot \" (for example: Bot MTIz...) as the header value.",
    },
    ServicePreset {
        id: "telegram-bot",
        display_name: "Telegram Bot",
        icon: "brand:telegram",
        credential_type: "telegramBot",
        provider_id: None,
        node_kinds: &["integration.telegram"],
        fixed_fields: &[("origin", "https://api.telegram.org")],
        default_fields: &[],
        scope_options: &[],
        test_path: Some("/getMe"),
        test_query: &[],
        test_only_on_origin: Some("https://api.telegram.org"),
        setup_hint: "Paste the bot token issued by @BotFather.",
    },
];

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

pub fn by_id(id: &str) -> Option<&'static ServicePreset> {
    PRESETS.iter().find(|preset| preset.id == id)
}

pub fn provider_by_id(id: &str) -> Option<&'static OAuthProvider> {
    OAUTH_PROVIDERS.iter().find(|provider| provider.id == id)
}

impl ServicePreset {
    pub fn oauth_provider(&self) -> Option<&'static OAuthProvider> {
        self.provider_id.and_then(provider_by_id)
    }

    pub fn test_endpoint_for_origin(
        &self,
        origin: &str,
    ) -> Option<(&'static str, &'static [(&'static str, &'static str)])> {
        let path = self.test_path?;
        if let Some(required) = self.test_only_on_origin
            && origin.trim_end_matches('/') != required
        {
            return None;
        }
        Some((path, self.test_query))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::descriptor;

    #[test]
    fn webhook_storage_is_generic_but_discord_requires_literal_parts() {
        let kind = crate::descriptor::by_id("webhookUrl").unwrap();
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

    #[test]
    fn every_preset_references_a_valid_credential_type_and_provider() {
        let mut seen = std::collections::HashSet::new();
        for preset in PRESETS {
            assert!(seen.insert(preset.id), "duplicate preset {}", preset.id);
            let ty = descriptor::by_id(preset.credential_type)
                .unwrap_or_else(|| panic!("unknown credential type {}", preset.credential_type));
            if let Some(provider_id) = preset.provider_id {
                assert!(
                    provider_by_id(provider_id).is_some(),
                    "unknown OAuth provider {provider_id}"
                );
            }
            for &(field_name, _) in preset.fixed_fields.iter().chain(preset.default_fields) {
                assert!(
                    ty.fields.iter().any(|f| f.name == field_name && !f.secret),
                    "preset {} references unknown or secret field {field_name}",
                    preset.id
                );
            }
            if let Some(path) = preset.test_path {
                descriptor::validate_test_path(path).unwrap_or_else(|err| {
                    panic!("preset {} has invalid test_path {path}: {err}", preset.id)
                });
            }
        }
    }
}
