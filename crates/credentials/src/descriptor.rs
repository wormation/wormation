use crate::{
    Error, ExternalFields, SecretFields,
    presets::{TOKEN_AUTH_METHOD_FIELD, TokenAuthMethod},
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Field {
    pub name: &'static str,
    pub label: &'static str,
    pub secret: bool,
    pub required: bool,
}

const fn field(name: &'static str, label: &'static str, secret: bool, required: bool) -> Field {
    Field {
        name,
        label,
        secret,
        required,
    }
}

const ORIGIN: Field = field("origin", "Allowed origin", false, true);
const FORGE_FIELDS: &[Field] = &[
    field("baseUrl", "HTTPS base URL", false, true),
    field("token", "Access token", true, true),
];
const TEST_PATH: Field = field("testPath", "Test endpoint path (optional)", false, false);
const CLIENT_ID: Field = field("clientId", "Client ID", false, true);
const CLIENT_SECRET: Field = field("clientSecret", "Client secret", true, true);
const TOKEN_URL: Field = field("tokenUrl", "Token URL", false, true);
const TOKEN_AUTH_METHOD: Field = field(
    TOKEN_AUTH_METHOD_FIELD,
    "Token auth method (post or basic)",
    false,
    false,
);
const SCOPE: Field = field("scope", "Scopes", false, false);
const API_KEY: Field = field("apiKey", "API key", true, true);
const MODEL: Field = field("model", "Default model", false, false);
const BASE_URL: Field = field("baseUrl", "Base URL", false, false);
const INPUT_RATE: Field = field(
    "inputPricePerMillion",
    "USD per million input tokens",
    false,
    false,
);
const OUTPUT_RATE: Field = field(
    "outputPricePerMillion",
    "USD per million output tokens",
    false,
    false,
);
pub const OPPER_API: &str = "opperApi";
pub const OPENROUTER_API: &str = "openRouterApi";
const HOST: Field = field("host", "Host", false, true);
const PORT: Field = field("port", "Port", false, false);
const TLS: Field = field("tls", "TLS mode", false, false);
const SECURITY: Field = field("tls", "Security", false, false);
const USERNAME: Field = field("username", "Username", false, true);
const PASSWORD: Field = field("password", "Password", true, true);
const SSH_PIN: Field = field(
    "fingerprint",
    "SSH host key SHA256 fingerprint",
    false,
    false,
);

pub const MQTT_PROTOCOL_VERSION: &str = "protocolVersion";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PostgresTls {
    VerifyFull,
    Require,
    Disable,
}

impl PostgresTls {
    pub fn parse(value: Option<&str>) -> Result<Self, Error> {
        match value {
            None | Some("" | "verify-full") => Ok(Self::VerifyFull),
            Some("require") => Ok(Self::Require),
            Some("disable") => Ok(Self::Disable),
            Some(_) => Err(Error::InvalidPostgresTls),
        }
    }
}

/// SQL Server always encrypts. Only the check of the certificate is optional.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MssqlTls {
    VerifyFull,
    Require,
}

impl MssqlTls {
    pub fn parse(value: Option<&str>) -> Result<Self, Error> {
        match value {
            None | Some("" | "verify-full") => Ok(Self::VerifyFull),
            Some("require") => Ok(Self::Require),
            Some(_) => Err(Error::InvalidMssqlTls),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FtpSecurity {
    Explicit,
    Implicit,
    Disable,
}

impl FtpSecurity {
    pub fn parse(value: Option<&str>) -> Result<Self, Error> {
        match value {
            None | Some("" | "explicit") => Ok(Self::Explicit),
            Some("implicit") => Ok(Self::Implicit),
            Some("disable") => Ok(Self::Disable),
            Some(_) => Err(Error::InvalidFtpSecurity),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LdapSecurity {
    Ldaps,
    StartTls,
    Disable,
}

impl LdapSecurity {
    pub fn parse(value: Option<&str>) -> Result<Self, Error> {
        match value {
            None | Some("" | "ldaps") => Ok(Self::Ldaps),
            Some("starttls") => Ok(Self::StartTls),
            Some("disable") => Ok(Self::Disable),
            Some(_) => Err(Error::InvalidLdapSecurity),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MqttVersion {
    V31,
    V311,
    V5,
}

impl MqttVersion {
    pub fn parse(value: Option<&str>) -> Result<Self, Error> {
        match value {
            Some("3.1") => Ok(Self::V31),
            None | Some("3.1.1") => Ok(Self::V311),
            Some("5.0") => Ok(Self::V5),
            Some(_) => Err(Error::InvalidMqttVersion),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::V31 => "3.1",
            Self::V311 => "3.1.1",
            Self::V5 => "5.0",
        }
    }
}

pub struct CredentialType {
    pub id: &'static str,
    pub label: &'static str,
    pub fields: &'static [Field],
}

// Only for reading, rotating and testing credentials saved before plugin migration.
const SAVED_ONLY: &[CredentialType] = &[
    CredentialType {
        id: "telegramBot",
        label: "Telegram Bot (legacy)",
        fields: &[ORIGIN, field("token", "Bot token", true, true)],
    },
    CredentialType {
        id: "webhookUrl",
        label: "Webhook URL (legacy)",
        fields: &[field("url", "Webhook URL", true, true)],
    },
];

pub fn saved_only(id: &str) -> Option<&'static CredentialType> {
    SAVED_ONLY.iter().find(|ty| ty.id == id)
}

pub const TYPES: &[CredentialType] = &[
    CredentialType {
        id: "forgejoActor",
        label: "Forgejo federation actor",
        fields: &[
            field("baseUrl", "Receiving Forgejo HTTPS base URL", false, true),
            field("actor", "Signing user’s HTTPS actor URL", false, true),
            field(
                "privateKey",
                "RSA private key (base64 PKCS#8 DER)",
                true,
                true,
            ),
        ],
    },
    CredentialType {
        id: "forgejoJob",
        label: "Forgejo Actions job (15 minutes)",
        fields: &[
            field("baseUrl", "HTTPS base URL", false, true),
            field("token", "Automatic job token", true, true),
        ],
    },
    CredentialType {
        id: "protectedValue",
        label: "Protected request value",
        fields: &[field("value", "Secret value", true, true)],
    },
    CredentialType {
        id: "webhookBearer",
        label: "Webhook Bearer",
        fields: &[field("token", "Bearer token", true, true)],
    },
    CredentialType {
        id: "webhookBasic",
        label: "Webhook Basic",
        fields: &[USERNAME, PASSWORD],
    },
    CredentialType {
        id: "webhookHeader",
        label: "Webhook Header",
        fields: &[
            field("header", "Header name", false, true),
            field("value", "Header value", true, true),
        ],
    },
    CredentialType {
        id: "githubApi",
        label: "GitHub API",
        fields: FORGE_FIELDS,
    },
    CredentialType {
        id: "gitlabApi",
        label: "GitLab API",
        fields: FORGE_FIELDS,
    },
    CredentialType {
        id: "forgejoApi",
        label: "Forgejo API",
        fields: FORGE_FIELDS,
    },
    CredentialType {
        id: "httpBearer",
        label: "HTTP Bearer",
        fields: &[
            ORIGIN,
            field("token", "Bearer token", true, true),
            TEST_PATH,
        ],
    },
    CredentialType {
        id: "httpBasic",
        label: "HTTP Basic",
        fields: &[ORIGIN, USERNAME, PASSWORD, TEST_PATH],
    },
    CredentialType {
        id: "httpHeader",
        label: "HTTP Header",
        fields: &[
            ORIGIN,
            field("header", "Header name", false, true),
            field("value", "Header value", true, true),
            TEST_PATH,
        ],
    },
    CredentialType {
        id: "httpQueryKey",
        label: "HTTP Query Key",
        fields: &[
            ORIGIN,
            field("parameter", "Parameter name", false, true),
            field("value", "Parameter value", true, true),
            TEST_PATH,
        ],
    },
    CredentialType {
        id: "oauth2ClientCredentials",
        label: "OAuth 2 Client Credentials",
        fields: &[
            ORIGIN,
            CLIENT_ID,
            CLIENT_SECRET,
            TOKEN_URL,
            TOKEN_AUTH_METHOD,
            SCOPE,
            TEST_PATH,
        ],
    },
    CredentialType {
        id: "oauth2AuthorizationCode",
        label: "OAuth 2 Authorization Code",
        fields: &[
            ORIGIN,
            CLIENT_ID,
            CLIENT_SECRET,
            TOKEN_URL,
            TOKEN_AUTH_METHOD,
            SCOPE,
            field("authorizationUrl", "Authorization URL", false, true),
            TEST_PATH,
        ],
    },
    CredentialType {
        id: "anthropicApi",
        label: "Anthropic API",
        fields: &[API_KEY, BASE_URL, MODEL, INPUT_RATE, OUTPUT_RATE],
    },
    CredentialType {
        id: "openAiApi",
        label: "OpenAI-compatible API",
        fields: &[API_KEY, BASE_URL, MODEL, INPUT_RATE, OUTPUT_RATE],
    },
    CredentialType {
        id: OPPER_API,
        label: "Opper AI",
        fields: &[API_KEY, MODEL, INPUT_RATE, OUTPUT_RATE],
    },
    CredentialType {
        id: OPENROUTER_API,
        label: "OpenRouter",
        fields: &[API_KEY, MODEL, INPUT_RATE, OUTPUT_RATE],
    },
    CredentialType {
        id: "ollama",
        label: "Ollama",
        fields: &[
            field("baseUrl", "Base URL", false, true),
            field("apiKey", "API key", true, false),
            MODEL,
            INPUT_RATE,
            OUTPUT_RATE,
        ],
    },
    CredentialType {
        id: "mcpServer",
        label: "MCP Server",
        fields: &[
            field("baseUrl", "Streamable HTTP URL", false, true),
            field("token", "Bearer token", true, false),
        ],
    },
    CredentialType {
        id: "smtp",
        label: "SMTP",
        fields: &[HOST, PORT, USERNAME, PASSWORD, TLS],
    },
    CredentialType {
        id: "postgres",
        label: "PostgreSQL",
        fields: &[
            HOST,
            PORT,
            USERNAME,
            PASSWORD,
            field("database", "Database", false, true),
            TLS,
        ],
    },
    CredentialType {
        id: "mysql",
        label: "MySQL",
        fields: &[
            HOST,
            PORT,
            USERNAME,
            PASSWORD,
            field("database", "Database", false, true),
            TLS,
        ],
    },
    CredentialType {
        id: "oracle",
        label: "Oracle Database",
        fields: &[
            HOST,
            PORT,
            USERNAME,
            PASSWORD,
            field("serviceName", "Service name", false, true),
            TLS,
        ],
    },
    CredentialType {
        id: "mssql",
        label: "Microsoft SQL Server",
        fields: &[
            HOST,
            PORT,
            USERNAME,
            PASSWORD,
            field("database", "Database", false, true),
            TLS,
        ],
    },
    CredentialType {
        id: "redis",
        label: "Redis / Valkey",
        fields: &[
            HOST,
            PORT,
            field("username", "Username", false, false),
            field("password", "Password", true, false),
            field("database", "Database index", false, false),
            TLS,
        ],
    },
    CredentialType {
        id: "s3",
        label: "S3-compatible storage",
        fields: &[
            field("baseUrl", "S3 endpoint URL", false, true),
            field("bucket", "Bucket", false, true),
            field("region", "Region", false, true),
            field("accessKeyId", "Access key ID", true, true),
            field("secretAccessKey", "Secret access key", true, true),
            field("sessionToken", "Session token", true, false),
        ],
    },
    CredentialType {
        id: "sshPassword",
        label: "SSH (Password)",
        fields: &[HOST, PORT, USERNAME, PASSWORD, SSH_PIN],
    },
    CredentialType {
        id: "sshPrivateKey",
        label: "SSH (Private Key)",
        fields: &[
            HOST,
            PORT,
            USERNAME,
            field("privateKey", "Private key", true, true),
            field("passphrase", "Key passphrase", true, false),
            SSH_PIN,
        ],
    },
    CredentialType {
        id: "sftp",
        label: "SFTP",
        fields: &[HOST, PORT, USERNAME, PASSWORD, SSH_PIN],
    },
    CredentialType {
        id: "ftp",
        label: "FTP / FTPS",
        fields: &[HOST, PORT, USERNAME, PASSWORD, SECURITY],
    },
    CredentialType {
        id: "ldap",
        label: "LDAP",
        fields: &[
            HOST,
            PORT,
            SECURITY,
            field("bindDn", "Bind DN", false, false),
            field("password", "Password", true, false),
            field("baseDn", "Base DN", false, false),
        ],
    },
    CredentialType {
        id: "imap",
        label: "IMAP",
        fields: &[HOST, PORT, USERNAME, PASSWORD],
    },
    CredentialType {
        id: "kafka",
        label: "Kafka",
        fields: &[
            HOST,
            PORT,
            field("username", "Username", false, false),
            field("password", "Password", true, false),
            TLS,
        ],
    },
    CredentialType {
        id: "amqp",
        label: "RabbitMQ (AMQP 0.9.1)",
        fields: &[
            HOST,
            PORT,
            USERNAME,
            PASSWORD,
            field("virtualHost", "Virtual host", false, false),
            TLS,
        ],
    },
    CredentialType {
        id: "mqtt",
        label: "MQTT",
        fields: &[
            HOST,
            PORT,
            field(MQTT_PROTOCOL_VERSION, "Protocol version", false, false),
            field("username", "Username", false, false),
            field("password", "Password", true, false),
            TLS,
        ],
    },
];

pub fn by_id(id: &str) -> Option<&'static CredentialType> {
    TYPES.iter().find(|ty| ty.id == id)
}

impl CredentialType {
    pub fn inbound_secret(&self) -> Option<&'static str> {
        match self.id {
            "webhookBearer" => Some("token"),
            "webhookBasic" => Some("password"),
            "webhookHeader" => Some("value"),
            _ => None,
        }
    }

    pub fn allows_external_fields(&self) -> bool {
        self.inbound_secret().is_none()
    }

    pub fn allows_managed_fields(&self) -> bool {
        true
    }

    pub fn testable(&self) -> bool {
        crate::forge::Provider::from_kind(self.id).is_some()
            || self.id.starts_with("http")
            || self.id.starts_with("oauth2")
            || matches!(
                self.id,
                "anthropicApi"
                    | "openAiApi"
                    | OPPER_API
                    | OPENROUTER_API
                    | "ollama"
                    | "mcpServer"
                    | "smtp"
                    | "postgres"
                    | "mysql"
                    | "mssql"
                    | "oracle"
                    | "redis"
                    | "telegramBot"
                    | "s3"
                    | "ftp"
                    | "ldap"
                    | "sftp"
                    | "sshPassword"
                    | "sshPrivateKey"
                    | "imap"
                    | "kafka"
                    | "mqtt"
                    | "amqp"
            )
    }

    /// Validate and separate the public metadata from material to seal. Secret
    /// values are never included in an error or echoed by this boundary.
    pub fn split(
        &self,
        fields: BTreeMap<String, String>,
        creating: bool,
    ) -> Result<(BTreeMap<String, String>, SecretFields), Error> {
        self.split_with_external(fields, creating, &ExternalFields::new())
    }

    pub fn split_with_external(
        &self,
        fields: BTreeMap<String, String>,
        creating: bool,
        external: &ExternalFields,
    ) -> Result<(BTreeMap<String, String>, SecretFields), Error> {
        self.split_with_options(fields, creating, external, false)
    }

    pub fn split_with_options(
        &self,
        fields: BTreeMap<String, String>,
        creating: bool,
        external: &ExternalFields,
        using_oauth_app: bool,
    ) -> Result<(BTreeMap<String, String>, SecretFields), Error> {
        self.split_with_sources(
            fields,
            creating,
            external,
            &BTreeSet::new(),
            using_oauth_app,
        )
    }

    pub fn split_with_sources(
        &self,
        fields: BTreeMap<String, String>,
        creating: bool,
        external: &ExternalFields,
        managed: &BTreeSet<String>,
        using_oauth_app: bool,
    ) -> Result<(BTreeMap<String, String>, SecretFields), Error> {
        if using_oauth_app && self.id != crate::oauth::AUTHORIZATION_CODE {
            return Err(Error::InvalidOAuthApp);
        }
        if !external.is_empty() && !self.allows_external_fields() {
            return Err(Error::InvalidExternalField);
        }
        if !managed.is_empty() && !self.allows_managed_fields() {
            return Err(Error::InvalidManagedField);
        }
        for (name, alias) in external {
            if using_oauth_app && name == "clientSecret" {
                return Err(Error::InvalidOAuthApp);
            }
            if !self
                .fields
                .iter()
                .any(|field| field.secret && field.name == name)
                || !valid_external_alias(alias)
            {
                return Err(Error::InvalidExternalField);
            }
        }
        for name in managed {
            let field = self
                .fields
                .iter()
                .find(|field| field.secret && field.name == name)
                .ok_or(Error::InvalidManagedField)?;
            if self
                .inbound_secret()
                .is_some_and(|inbound| inbound != field.name)
            {
                return Err(Error::InvalidManagedField);
            }
            if using_oauth_app && name == "clientSecret" {
                return Err(Error::InvalidOAuthApp);
            }
            if external.contains_key(name) {
                return Err(Error::DuplicateSecretSource(field.name));
            }
        }
        let mut public = BTreeMap::new();
        let mut secrets = SecretFields::default();
        let fields: Vec<_> = fields
            .into_iter()
            .map(|(name, value)| (name, zeroize::Zeroizing::new(value)))
            .collect();
        for (name, value) in fields {
            let field = self
                .fields
                .iter()
                .find(|field| field.name == name)
                .ok_or(Error::UnknownField)?;
            if using_oauth_app
                && matches!(field.name, "clientId" | "clientSecret")
                && !value.trim().is_empty()
            {
                return Err(Error::InvalidOAuthApp);
            }
            if value.len() > 16 * 1024 {
                return Err(Error::FieldTooLong(field.name));
            }
            if field.secret {
                if !value.is_empty() {
                    if self.id == "webhookUrl" {
                        validate_url("url", &value)?;
                        if !value.starts_with("https://")
                            || value.contains("{{")
                            || value.chars().any(char::is_whitespace)
                        {
                            return Err(Error::InvalidUrl("url"));
                        }
                    }
                    if external.contains_key(field.name) || managed.contains(field.name) {
                        return Err(Error::DuplicateSecretSource(field.name));
                    }
                    secrets.insert(name, value.as_str());
                }
            } else if field.required
                && !(using_oauth_app && field.name == "clientId")
                && value.trim().is_empty()
            {
                return Err(Error::RequiredField(field.name));
            } else {
                let value = value.trim();
                if field.name == "baseUrl"
                    && matches!(self.id, "openAiApi" | "anthropicApi" | "ollama")
                {
                    crate::edit::ai_base(self.id, value)?;
                }
                if self.id == "forgejoActor" && field.name == "actor" {
                    public.insert(
                        name,
                        crate::forge::root(value).ok_or(Error::InvalidUrl("actor"))?,
                    );
                    continue;
                }
                if field.name == "baseUrl"
                    && (matches!(self.id, "forgejoJob" | "forgejoActor")
                        || crate::forge::Provider::from_kind(self.id).is_some())
                {
                    public.insert(
                        name,
                        crate::forge::root(value).ok_or(Error::InvalidUrl("baseUrl"))?,
                    );
                    continue;
                }
                if self.id == "ftp" && field.name == "tls" {
                    FtpSecurity::parse(Some(value))?;
                }
                if self.id == "ldap" && field.name == "tls" {
                    LdapSecurity::parse(Some(value))?;
                }
                if self.id == "postgres" && field.name == "tls" {
                    PostgresTls::parse(Some(value))?;
                }
                if self.id == "mssql" && field.name == "tls" {
                    MssqlTls::parse(Some(value))?;
                }
                if self.id == "oracle" {
                    validate_oracle_field(field.name, value)?;
                }
                if field.name == "port"
                    && !value.is_empty()
                    && value.parse::<std::num::NonZeroU16>().is_err()
                {
                    return Err(Error::InvalidConnectionPort);
                }
                if self.id == "smtp"
                    && field.name == "tls"
                    && !matches!(value, "" | "starttls" | "implicit")
                {
                    return Err(Error::InvalidSmtpTls);
                }
                if matches!(
                    self.id,
                    "mqtt" | "amqp" | "oracle" | "mysql" | "kafka" | "redis"
                ) && field.name == "tls"
                    && !matches!(value, "" | "verify-full" | "disable")
                {
                    return Err(Error::InvalidBrokerTls);
                }
                if field.name == MQTT_PROTOCOL_VERSION {
                    MqttVersion::parse(Some(value))?;
                }
                if field.name == TOKEN_AUTH_METHOD_FIELD {
                    TokenAuthMethod::parse(Some(value))?;
                }
                if !value.is_empty() {
                    match field.name {
                        "origin" | "baseUrl" | "authorizationUrl" | "tokenUrl" => {
                            validate_url(field.name, value)?;
                        }
                        "testPath" => validate_test_path(value)?,
                        _ => {}
                    }
                }
                public.insert(name, value.to_owned());
            }
        }
        if creating {
            for field in self.fields.iter().filter(|field| field.required) {
                if using_oauth_app && matches!(field.name, "clientId" | "clientSecret") {
                    continue;
                }
                if !public.contains_key(field.name)
                    && secrets.get(field.name).is_none()
                    && !external.contains_key(field.name)
                    && !managed.contains(field.name)
                {
                    return Err(Error::RequiredField(field.name));
                }
            }
            // Servers may accept a name without a password as an anonymous sign-in.
            if self.id == "ldap" {
                let named = public.get("bindDn").is_some_and(|name| !name.is_empty());
                let password = secrets.get("password").is_some()
                    || external.contains_key("password")
                    || managed.contains("password");
                if named != password {
                    return Err(Error::RequiredField(if named {
                        "password"
                    } else {
                        "bindDn"
                    }));
                }
            }
        }
        Ok((public, secrets))
    }
}

pub fn valid_external_alias(alias: &str) -> bool {
    !alias.is_empty()
        && alias.len() <= 100
        && alias
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}

/// These fields become part of a full Oracle Net descriptor. Never accept
/// descriptor syntax, aliases or proxy credentials from a saved connection.
pub fn validate_oracle_field(field: &str, value: &str) -> Result<(), Error> {
    let valid = match field {
        "host" => {
            value.parse::<std::net::IpAddr>().is_ok()
                || (value.len() <= 253
                    && value.split('.').all(|label| {
                        !label.is_empty()
                            && label.len() <= 63
                            && !label.starts_with('-')
                            && !label.ends_with('-')
                            && label
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    }))
        }
        "serviceName" => {
            !value.is_empty()
                && value.len() <= 255
                && value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.-$#".contains(&b))
        }
        "username" => !value.contains(['[', ']']) && !value.chars().any(char::is_control),
        "port" => value.is_empty() || value.parse::<u16>().is_ok_and(|n| n > 0),
        _ => true,
    };
    valid.then_some(()).ok_or(Error::InvalidOracleDestination)
}

pub fn validate_test_path(path: &str) -> Result<(), Error> {
    if !path.starts_with('/')
        || path.starts_with("//")
        || path.contains(['\\', '?', '#'])
        || path.chars().any(char::is_control)
    {
        return Err(Error::InvalidTestPath);
    }
    Ok(())
}

fn validate_url(field: &'static str, text: &str) -> Result<(), Error> {
    let url = url::Url::parse(text).map_err(|_| Error::InvalidUrl(field))?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(Error::InvalidUrl(field));
    }
    if field == "origin" && (url.path() != "/" || url.query().is_some() || url.fragment().is_some())
    {
        return Err(Error::InvalidOrigin);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ldap_needs_a_name_and_a_password_or_neither() {
        let kind = by_id("ldap").unwrap();
        let split = |fields: &[(&str, &str)]| {
            let fields = [("host", "directory.example.test")].iter().chain(fields);
            let fields = fields.map(|(name, value)| (name.to_string(), value.to_string()));
            kind.split(fields.collect(), true).map(|_| ())
        };
        split(&[]).unwrap();
        split(&[("bindDn", "cn=a"), ("password", "secret")]).unwrap();
        assert!(matches!(
            split(&[("bindDn", "cn=a"), ("password", "")]),
            Err(Error::RequiredField("password"))
        ));
        assert!(matches!(
            split(&[("password", "secret")]),
            Err(Error::RequiredField("bindDn"))
        ));
        assert!(matches!(
            split(&[("tls", "verify-full")]),
            Err(Error::InvalidLdapSecurity)
        ));
    }

    #[test]
    fn postgres_tls_rejects_unknown_modes_and_defaults_to_verification() {
        let kind = by_id("postgres").unwrap();
        for value in [None, Some("")] {
            assert!(matches!(
                PostgresTls::parse(value),
                Ok(PostgresTls::VerifyFull)
            ));
        }
        assert!(matches!(
            kind.split(BTreeMap::from([("tls".into(), "prefer".into())]), false),
            Err(Error::InvalidPostgresTls)
        ));
    }

    #[test]
    fn mqtt_protocol_version_is_optional_public_metadata_with_closed_values() {
        let kind = by_id("mqtt").unwrap();
        let (public, _) = kind.split(BTreeMap::new(), false).unwrap();
        assert!(
            MqttVersion::parse(public.get(MQTT_PROTOCOL_VERSION).map(String::as_str))
                .is_ok_and(|version| version == MqttVersion::V311)
        );
        for version in ["3.1", "3.1.1", "5.0"] {
            let (public, secrets) = kind
                .split(
                    BTreeMap::from([(MQTT_PROTOCOL_VERSION.into(), version.into())]),
                    false,
                )
                .unwrap();
            assert_eq!(public[MQTT_PROTOCOL_VERSION], version);
            assert!(secrets.get(MQTT_PROTOCOL_VERSION).is_none());
        }
        for version in ["", "3.11", "5", "auto"] {
            assert!(matches!(
                kind.split(
                    BTreeMap::from([(MQTT_PROTOCOL_VERSION.into(), version.into())]),
                    false
                ),
                Err(Error::InvalidMqttVersion)
            ));
        }
    }

    #[test]
    fn incoming_webhooks_accept_managed_secret_fields_but_not_deployment_aliases() {
        for (id, public_field, public_value) in [
            ("webhookBearer", None, ""),
            ("webhookBasic", Some("username"), "fixture"),
            ("webhookHeader", Some("header"), "x-fixture"),
        ] {
            let kind = by_id(id).unwrap();
            let secret = kind.inbound_secret().unwrap();
            let mut fields = BTreeMap::new();
            if let Some(name) = public_field {
                fields.insert(name.into(), public_value.into());
            }
            let managed = BTreeSet::from([secret.to_string()]);
            kind.split_with_sources(
                fields.clone(),
                true,
                &ExternalFields::new(),
                &managed,
                false,
            )
            .unwrap();

            let external = BTreeMap::from([(secret.to_string(), "deployment_alias".into())]);
            assert!(matches!(
                kind.split_with_options(fields.clone(), true, &external, false),
                Err(Error::InvalidExternalField)
            ));
            let wrong = BTreeSet::from(["not_a_secret".to_string()]);
            assert!(matches!(
                kind.split_with_sources(
                    fields.clone(),
                    true,
                    &ExternalFields::new(),
                    &wrong,
                    false
                ),
                Err(Error::InvalidManagedField)
            ));

            fields.insert(secret.into(), "fixture-webhook-secret".into());
            assert!(matches!(
                kind.split_with_sources(fields, true, &ExternalFields::new(), &managed, false),
                Err(Error::DuplicateSecretSource(_))
            ));
        }
    }

    #[test]
    fn http_test_path_must_be_a_path_on_the_credential_origin() {
        let kind = by_id("httpBearer").unwrap();
        for path in [
            "https://other.invalid/me",
            "//other.invalid/me",
            "/\\other.invalid",
            "/me?secret=value",
            "/me#fragment",
        ] {
            assert!(matches!(
                kind.split(BTreeMap::from([("testPath".into(), path.into())]), false),
                Err(Error::InvalidTestPath)
            ));
        }
        let (public, _) = kind
            .split(
                BTreeMap::from([("testPath".into(), "/api/v1/me".into())]),
                false,
            )
            .unwrap();
        assert_eq!(public["testPath"], "/api/v1/me");
    }
}
