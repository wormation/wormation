//! Host-owned policy for saved credentials. A public field can still determine
//! where a worker sends a secret. Unclassified fields stay locked.
use crate::{Error, PublicMeta, descriptor, plugin::Auth, presets};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Policy {
    Public,
    Destination,
    Secret,
    Locked(&'static str),
}

impl Policy {
    pub fn wire(self) -> (&'static str, &'static str) {
        match self {
            Self::Public => ("public", ""),
            Self::Destination => ("destination", ""),
            Self::Secret => ("secret", ""),
            Self::Locked(reason) => ("locked", reason),
        }
    }
}

const UNKNOWN: Policy = Policy::Locked("Create a separate credential for this setting.");

pub fn builtin(kind: &str, name: &str) -> Policy {
    let Some(field) = descriptor::by_id(kind)
        .or_else(|| descriptor::saved_only(kind))
        .and_then(|d| d.fields.iter().find(|f| f.name == name))
    else {
        return UNKNOWN;
    };
    if field.secret {
        return Policy::Secret;
    }
    match (kind, name) {
        ("forgejoActor" | "forgejoJob", _) => Policy::Locked(
            "This approval is bound to the original target. Create a separate credential.",
        ),
        (_, "fingerprint") => Policy::Locked("Use Test connection to verify the server key."),
        ("webhookHeader", "header") => Policy::Public,
        (
            _,
            "model"
            | "inputPricePerMillion"
            | "outputPricePerMillion"
            | "username"
            | "testPath"
            | "protocolVersion"
            | "bindDn"
            | "baseDn",
        ) => Policy::Public,
        (
            _,
            "origin" | "baseUrl" | "authorizationUrl" | "tokenUrl" | "tokenAuthMethod" | "clientId"
            | "scope" | "host" | "port" | "database" | "serviceName" | "tls" | "bucket" | "region"
            | "virtualHost" | "header" | "parameter",
        ) => Policy::Destination,
        _ => UNKNOWN,
    }
}

pub fn plugin(auth: &Auth, name: &str, secret: bool) -> Policy {
    if secret {
        return Policy::Secret;
    }
    if matches!(name, "origin" | "service_path") {
        return Policy::Destination;
    }
    match auth {
        Auth::OAuth2AuthorizationCode { permissions, .. }
            if name == "access" && !permissions.is_empty() =>
        {
            Policy::Locked("To change access, create and authorize a new credential.")
        }
        Auth::OAuth2AuthorizationCode { client_id, .. }
        | Auth::OAuth2ClientCredentials { client_id, .. }
            if name == client_id =>
        {
            Policy::Destination
        }
        Auth::OAuth1 { consumer_key, .. } if name == consumer_key => Policy::Destination,
        Auth::OAuth2AuthorizationCode { .. }
        | Auth::OAuth2ClientCredentials { .. }
        | Auth::OAuth1 { .. }
        | Auth::Retired { .. }
        | Auth::Webhook { .. }
        | Auth::SecretPath { .. }
        | Auth::Bearer { .. }
        | Auth::Basic { .. }
        | Auth::Header { .. } => Policy::Public,
    }
}

pub fn fixed(saved: &PublicMeta, name: &str) -> bool {
    match saved.get(presets::PRESET_ID_FIELD).map(String::as_str) {
        Some("google-calendar" | "google-drive" | "youtube" | "gmail" | "github-oauth") => {
            matches!(name, "origin" | "authorizationUrl" | "tokenUrl")
        }
        Some("todoist" | "capacities" | "telegram-bot") => name == "origin",
        Some("postiz" | "nocodb") => name == "header",
        Some(_) if saved.contains_key("header") => matches!(name, "origin" | "header"),
        _ => false,
    }
}

pub fn ai_base(kind: &str, value: &str) -> Result<url::Url, Error> {
    let default = match kind {
        "openAiApi" => "https://api.openai.com/v1/",
        "anthropicApi" => "https://api.anthropic.com/v1/",
        "ollama" => "http://127.0.0.1:11434/v1/",
        _ => return Err(Error::UnknownField),
    };
    let invalid = || Error::InvalidAiBase;
    let mut url =
        url::Url::parse(if value.is_empty() { default } else { value }).map_err(|_| invalid())?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid());
    }
    if kind == "ollama" && url.path() == "/" {
        url.set_path("/v1/");
    }
    if !url.path().ends_with('/') {
        url.path_segments_mut().map_err(|_| invalid())?.push("");
    }
    Ok(url)
}

pub fn changed(kind: &str, name: &str, old: &str, new: &str) -> Result<bool, Error> {
    if name == "baseUrl" && matches!(kind, "openAiApi" | "anthropicApi" | "ollama") {
        return Ok(ai_base(kind, old).ok() != Some(ai_base(kind, new)?));
    }
    let default = match (kind, name) {
        ("smtp", "tls") => "starttls",
        ("ftp", "tls") => "explicit",
        ("ldap", "tls") => "ldaps",
        (_, "tls") => "verify-full",
        (_, "tokenAuthMethod") => "post",
        _ => "",
    };
    let old = if old.is_empty() { default } else { old };
    let new = if new.is_empty() { default } else { new };
    Ok(old != new)
}

pub fn fresh(value: Option<&str>) -> bool {
    value.is_some_and(|v| {
        !v.trim().is_empty() && !v.trim().chars().all(|c| matches!(c, '*' | '•' | '●'))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_complete_catalog() {
        for kind in descriptor::TYPES {
            for f in kind.fields {
                let policy = builtin(kind.id, f.name);
                assert_ne!(policy, UNKNOWN, "{}.{}", kind.id, f.name);
                assert_eq!(policy == Policy::Secret, f.secret);
            }
        }
        for id in ["telegramBot", "webhookUrl"] {
            assert!(descriptor::by_id(id).is_none());
            for field in descriptor::saved_only(id).unwrap().fields {
                assert_ne!(builtin(id, field.name), UNKNOWN);
            }
        }
        let saved = |id: &str| [(presets::PRESET_ID_FIELD.into(), id.into())].into();
        assert!(fixed(&saved("google-calendar"), "tokenUrl"));
        assert!(fixed(&saved("telegram-bot"), "origin"));
        assert!(fixed(&saved("nocodb"), "header"));
        assert!(!fixed(&saved("nocodb"), "origin"));
        let mut retired: PublicMeta = saved("retired");
        retired.insert("header".into(), "Authorization".into());
        assert!(fixed(&retired, "header"));
        assert!(fixed(&retired, "origin"));
        assert_eq!(builtin("openAiApi", "futureTarget"), UNKNOWN);
    }

    #[test]
    fn classify_plugin_strategies() {
        for auth in [
            Auth::Retired {
                value: "secret".into(),
                path: "/".into(),
            },
            Auth::SecretPath {
                token: "secret".into(),
                prefix: "".into(),
                path: "/".into(),
            },
            Auth::Webhook {
                url: "secret".into(),
                paths: vec![],
                query: None,
            },
            Auth::Bearer {
                token: "secret".into(),
            },
            Auth::Header {
                name: "key".into(),
                value: "secret".into(),
                prefix: None,
            },
            Auth::Basic {
                username: "user".into(),
                password: "secret".into(),
            },
            Auth::OAuth1 {
                consumer_key: "client".into(),
                consumer_secret: "secret".into(),
                token: "token".into(),
                token_secret: "token_secret".into(),
                signature_method: "method".into(),
            },
            Auth::OAuth2ClientCredentials {
                client_id: "client".into(),
                client_secret: "secret".into(),
                token_url: None,
                token_path: Some("/token".into()),
                scope: None,
            },
            Auth::OAuth2AuthorizationCode {
                client_id: "client".into(),
                client_secret: "secret".into(),
                token_url: "".into(),
                authorization_url: "".into(),
                scope: "".into(),
                routes: vec![],
                permissions: vec![],
                lookup: None,
                offline: false,
            },
        ] {
            assert_eq!(plugin(&auth, "secret", true), Policy::Secret);
            assert_eq!(plugin(&auth, "origin", false), Policy::Destination);
            assert_eq!(plugin(&auth, "service_path", false), Policy::Destination);
            assert_eq!(
                plugin(&auth, "client", false),
                if matches!(
                    auth,
                    Auth::OAuth1 { .. }
                        | Auth::OAuth2ClientCredentials { .. }
                        | Auth::OAuth2AuthorizationCode { .. }
                ) {
                    Policy::Destination
                } else {
                    Policy::Public
                }
            );
        }
    }

    #[test]
    fn compare_effective_ai_urls() {
        for (old, new, different) in [
            ("", "https://api.openai.com/v1", false),
            ("https://A.example/v1", "https://a.example:443/v1/", false),
            ("https://a.example/v1", "https://a.example/v2", true),
            ("https://a.example/v1", "", true),
        ] {
            assert_eq!(
                changed("openAiApi", "baseUrl", old, new).unwrap(),
                different
            );
        }
        for bad in [
            "https://a/?key=x",
            "https://user@a",
            "https://a/#x",
            "ftp://a",
        ] {
            assert!(ai_base("openAiApi", bad).is_err());
        }
        for mask in [None, Some(" "), Some("********"), Some("••••")] {
            assert!(!fresh(mask));
        }
    }
}
