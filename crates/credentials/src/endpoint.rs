//! Which service a saved connection leads to, from public fields only.
//! Never resolves a name, opens a secret or contacts a host.
use crate::{PublicMeta, edit};
use url::Url;

#[derive(Debug, PartialEq, Eq)]
pub enum Destination {
    /// Equal family and parts mean the same service. Parts can contain a
    /// username or path, so only show `label`.
    Service {
        family: &'static str,
        parts: Vec<String>,
        label: String,
    },
    /// Any HTTP client that reaches this origin talks to the same service.
    Origin(String),
    /// Leads to a service that its public fields do not identify.
    Connection,
}

/// The port a driver uses if the credential leaves it empty.
pub fn default_port(kind: &str, public: &PublicMeta) -> Option<u16> {
    let tls = public.get("tls").map_or("", String::as_str);
    let encrypted = tls != "disable";
    Some(match kind {
        "postgres" => 5432,
        "mysql" => 3306,
        "mssql" => 1433,
        "oracle" if encrypted => 2484,
        "oracle" => 1521,
        "redis" => 6379,
        "sftp" | "sshPassword" | "sshPrivateKey" => 22,
        "ftp" if tls == "implicit" => 990,
        "ftp" => 21,
        "smtp" if tls == "implicit" => 465,
        "smtp" => 587,
        "imap" => 993,
        "ldap" if matches!(tls, "" | "ldaps") => 636,
        "ldap" => 389,
        "kafka" => 9092,
        "amqp" if encrypted => 5671,
        "amqp" => 5672,
        "mqtt" if encrypted => 8883,
        "mqtt" => 1883,
        _ => return None,
    })
}

/// None for values that authenticate callers or requests without a destination.
pub fn destination(kind: &str, public: &PublicMeta) -> Option<Destination> {
    let value = |name: &str| public.get(name).map_or("", |v| v.trim());
    let service = |family, extra: &[&str], shown: &str| {
        let host = value("host").trim_end_matches('.').to_ascii_lowercase();
        let port = match value("port") {
            "" => default_port(kind, public),
            port => port.parse().ok(),
        };
        let (false, Some(port)) = (host.is_empty(), port) else {
            return Destination::Connection;
        };
        let bare = host.trim_start_matches('[').trim_end_matches(']');
        let address = if bare.contains(':') {
            format!("[{bare}]:{port}")
        } else {
            format!("{bare}:{port}")
        };
        let mut parts = vec![address.clone()];
        parts.extend(extra.iter().map(|&part| part.to_owned()));
        Destination::Service {
            family,
            parts,
            label: if shown.is_empty() {
                address
            } else {
                format!("{address}/{shown}")
            },
        }
    };
    let named = |family, name: &str| match value(name) {
        "" => Destination::Connection,
        name => service(family, &[name], name),
    };
    let or = |value: &'static str, name: &str| -> String {
        match public.get(name).map(|v| v.trim()) {
            None | Some("") => value.into(),
            Some(v) => v.into(),
        }
    };
    let web = |family, url: Option<Url>, extra: &[&str]| match url {
        Some(url) if url.has_host() => {
            let mut parts = vec![url.to_string()];
            parts.extend(extra.iter().map(|&part| part.to_owned()));
            Destination::Service {
                family,
                parts,
                label: url.origin().ascii_serialization(),
            }
        }
        _ => Destination::Connection,
    };
    Some(match kind {
        "postgres" | "mssql" => named(
            if kind == "mssql" { "mssql" } else { "postgres" },
            "database",
        ),
        "mysql" => named("mysql", "database"),
        "oracle" => named("oracle", "serviceName"),
        "redis" => {
            let index = or("0", "database");
            service("redis", &[&index], &index)
        }
        "amqp" => {
            let host = or("/", "virtualHost");
            service("amqp", &[&host], host.trim_start_matches('/'))
        }
        "kafka" => service("kafka", &[], ""),
        "mqtt" => service("mqtt", &[], ""),
        "ldap" => service("ldap", &[], ""),
        "smtp" => service("smtp", &[], ""),
        // Another account usually has other files or another mailbox.
        "sftp" | "sshPassword" | "sshPrivateKey" => service("ssh", &[value("username")], ""),
        "ftp" => service("ftp", &[value("username")], ""),
        "imap" => service("imap", &[value("username")], ""),
        "s3" => {
            let url = Url::parse(value("baseUrl")).ok();
            match (web("s3", url, &[value("bucket")]), value("bucket")) {
                (_, "") => Destination::Connection,
                (
                    Destination::Service {
                        family,
                        parts,
                        label,
                    },
                    bucket,
                ) => Destination::Service {
                    family,
                    parts,
                    label: format!("{label}/{bucket}"),
                },
                (other, _) => other,
            }
        }
        "mcpServer" => web("mcp", Url::parse(value("baseUrl")).ok(), &[]),
        "openAiApi" | "anthropicApi" | "ollama" => {
            web("ai", edit::ai_base(kind, value("baseUrl")).ok(), &[])
        }
        "opperApi" | "openRouterApi" => Destination::Connection,
        "httpBearer"
        | "httpBasic"
        | "httpHeader"
        | "httpQueryKey"
        | "oauth2ClientCredentials"
        | "oauth2AuthorizationCode"
        | "telegramBot" => origin(value("origin")),
        "githubApi" | "gitlabApi" | "forgejoApi" | "forgejoJob" | "forgejoActor" => {
            origin(value("baseUrl"))
        }
        _ if kind.starts_with("plugin:") => origin(value("origin")),
        _ => return None,
    })
}

fn origin(value: &str) -> Destination {
    match Url::parse(value) {
        Ok(url) if matches!(url.scheme(), "http" | "https") && url.has_host() => {
            Destination::Origin(url.origin().ascii_serialization())
        }
        _ => Destination::Connection,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::descriptor::TYPES;

    fn at(kind: &str, fields: &[(&str, &str)]) -> Destination {
        let public = fields
            .iter()
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect();
        destination(kind, &public).unwrap()
    }

    #[test]
    fn every_credential_type_is_classified() {
        for ty in TYPES {
            let login = ty.inbound_secret().is_some() || ty.id == "protectedValue";
            let known = destination(ty.id, &PublicMeta::new());
            assert_eq!(known.is_none(), login, "classify `{}`", ty.id);
            assert_eq!(
                ty.fields.iter().any(|f| f.name == "port"),
                default_port(ty.id, &PublicMeta::new()).is_some(),
                "default port of `{}`",
                ty.id
            );
            if ty.fields.iter().any(|f| f.name == "host") {
                let fields: Vec<_> = ty
                    .fields
                    .iter()
                    .filter(|f| !f.secret && f.required)
                    .map(|f| (f.name, "example"))
                    .collect();
                assert_ne!(at(ty.id, &fields), Destination::Connection, "{}", ty.id);
            }
        }
    }

    #[test]
    fn spelling_defaults_and_logins_do_not_split_a_database() {
        let base = [("host", "db.test"), ("database", "orders")];
        let same = [
            ("host", "DB.Test."),
            ("port", "5432"),
            ("database", "orders"),
            ("username", "other"),
        ];
        assert_eq!(at("postgres", &base), at("postgres", &same));
        assert_ne!(
            at("postgres", &base),
            at("postgres", &[("host", "db.test"), ("database", "Orders")])
        );
        assert_ne!(at("postgres", &base), at("mysql", &base));
        assert_eq!(at("postgres", &base[..1]), Destination::Connection);
    }

    #[test]
    fn labels_hide_usernames_and_paths() {
        for (kind, fields) in [
            ("imap", vec![("host", "mail.test"), ("username", "SECRET")]),
            ("sftp", vec![("host", "files.test"), ("username", "SECRET")]),
            ("mcpServer", vec![("baseUrl", "https://mcp.test/SECRET")]),
            ("openAiApi", vec![("baseUrl", "https://ai.test/SECRET")]),
            (
                "s3",
                vec![("baseUrl", "https://s3.test/SECRET"), ("bucket", "orders")],
            ),
        ] {
            let Destination::Service { label, parts, .. } = at(kind, &fields) else {
                panic!("{kind}");
            };
            assert!(!label.contains("SECRET"), "{label}");
            assert!(parts.iter().any(|p| p.contains("SECRET")));
        }
    }

    #[test]
    fn default_ports_follow_the_tls_mode() {
        for (kind, tls, port) in [
            ("smtp", "", 587),
            ("smtp", "implicit", 465),
            ("mqtt", "", 8883),
            ("mqtt", "disable", 1883),
            ("ldap", "starttls", 389),
            ("ftp", "implicit", 990),
            ("oracle", "disable", 1521),
        ] {
            assert_eq!(
                default_port(kind, &[("tls".into(), tls.into())].into()),
                Some(port)
            );
        }
    }
}
