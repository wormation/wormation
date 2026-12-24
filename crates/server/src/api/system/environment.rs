use std::ffi::OsString;

use axum::http::uri::Authority;
use url::Url;

use super::pb::{DeploymentEnvironmentVariable, deployment_environment_variable::Configured};

enum Exposure {
    Plain,
    Endpoint,
    HostPort,
    Secret,
}

use Exposure::{Endpoint, HostPort, Plain, Secret};

// Keep this catalog in sync with the runtime options. Every entry explicitly
// declares how its value may be exposed; never enumerate the process environment.
const VARIABLES: &[(&str, &[(&str, Exposure)])] = &[
    (
        "Server and worker",
        &[
            ("DATABASE_URL", Secret),
            ("WORMATION_QUEUE_BACKEND", Plain),
            ("WORMATION_EVENT_BUS", Plain),
            ("WORMATION_EXECUTION_STORE", Plain),
            ("WORMATION_REDIS_URL", Secret),
            ("WORMATION_REDIS_PREFIX", Plain),
            ("WORMATION_KAFKA_BROKERS", Endpoint),
            ("WORMATION_KAFKA_TOPIC_PREFIX", Plain),
            ("WORMATION_KAFKA_SECURITY_PROTOCOL", Plain),
            ("WORMATION_KAFKA_SASL_MECHANISM", Plain),
            ("WORMATION_KAFKA_SASL_USERNAME", Plain),
            ("WORMATION_KAFKA_SASL_PASSWORD", Secret),
            ("WORMATION_KAFKA_CA_FILE", Plain),
            ("WORMATION_KAFKA_PARTITIONS", Plain),
            ("WORMATION_KAFKA_PARTITION_STRATEGY", Plain),
            ("RUST_LOG", Plain),
            ("WORMATION_CODE_COMPONENT", Plain),
            ("WORMATION_ENABLE_SHELL_NODE", Plain),
            ("WORMATION_ENABLE_VECTOR_STORE", Plain),
            ("WORMATION_PLUGIN_CACHE_CONFIG", Plain),
            ("WORMATION_PLUGIN_DIR", Plain),
            ("WORMATION_PLUGIN_HTTP_ALLOW", Plain),
            ("WORMATION_PLUGIN_MAX_MEMORY_MB", Plain),
            ("WORMATION_PLUGIN_MAX_OUTPUT_MB", Plain),
            ("WORMATION_PLUGIN_TIMEOUT_MS", Plain),
            ("WORMATION_SSH_COMMANDS_FILE", Plain),
        ],
    ),
    (
        "Server",
        &[
            ("WORMATION_ALLOW_FIRST_ADMIN_SETUP", Plain),
            ("WORMATION_BOOTSTRAP_ADMIN_EMAIL", Plain),
            ("WORMATION_BOOTSTRAP_ADMIN_PASSWORD", Secret),
            ("WORMATION_CREDENTIALS_PUBLIC_KEY", Plain),
            ("WORMATION_DB_MAX_CONNECTIONS", Plain),
            ("WORMATION_LISTEN", Plain),
            ("WORMATION_QUEUE_OUTBOX_POLL_MS", Plain),
            ("WORMATION_QUEUE_OUTBOX_BATCH_SIZE", Plain),
            ("WORMATION_MCP_ALLOWED_HOSTS", Plain),
            ("WORMATION_OIDC_CLIENT_ID", Plain),
            ("WORMATION_OIDC_CLIENT_SECRET", Secret),
            ("WORMATION_OIDC_GROUP_CLAIM", Plain),
            ("WORMATION_OIDC_GROUP_ROLES", Plain),
            ("WORMATION_OIDC_ISSUER", Endpoint),
            ("WORMATION_OIDC_LABEL", Plain),
            ("WORMATION_OIDC_SCOPES", Plain),
            ("WORMATION_OIDC_TENANT", Plain),
            ("WORMATION_PLUGIN_SIGNING_KEY", Plain), // Trusted Ed25519 public key.
            ("WORMATION_PUBLIC_BASE_URL", Endpoint),
            ("WORMATION_UPDATE_CHECK_URL", Endpoint),
            ("WORMATION_UPDATE_RELEASES_URL", Endpoint),
            ("WORMATION_UPDATE_CHECK_ENABLED", Plain),
            ("WORMATION_UPDATE_CHECK_INTERVAL_SECS", Plain),
            ("WORMATION_PUBLISH_ADMIN_ONLY", Plain),
            ("WORMATION_TRUSTED_PROXIES", Plain),
            ("WORMATION_WEBHOOK_MAX_BODY_BYTES", Plain),
        ],
    ),
    (
        "Worker",
        &[
            ("WORMATION_CREDENTIALS_PRIVATE_KEY", Secret),
            ("WORMATION_CREDENTIALS_PRIVATE_KEY_FILE", Plain),
            ("WORMATION_EVENT_FILE_ROOT", Plain),
            ("WORMATION_GIT_CA_FILE", Plain),
            ("WORMATION_HTTP_ALLOW_PRIVATE_NETWORKS", Plain),
            ("WORMATION_HTTP_DENY_PRIVATE_NETWORKS", Plain),
            ("WORMATION_MAX_NODE_OUTPUT_BYTES", Plain),
            ("WORMATION_MAX_RUN_ATTEMPTS", Plain),
            ("WORMATION_WORKER_CONCURRENCY", Plain),
            ("WORMATION_WORKER_PARALLEL_NODE_SLOTS", Plain),
            ("WORMATION_WORKER_EVENT_STREAMS", Plain),
            ("WORMATION_WORKER_ID", Plain),
            ("WORMATION_REDIS_LEASE_SECS", Plain),
            ("WORMATION_REDIS_EPHEMERAL_TTL_SECS", Plain),
            ("WORMATION_WORKER_METRICS_LISTEN", Plain),
            ("WORMATION_WORKER_POLL_SECS", Plain),
        ],
    ),
    (
        "PostgreSQL client",
        &[
            ("PGAPPNAME", Plain),
            ("PGDATABASE", Plain),
            ("PGHOST", Plain),
            ("PGHOSTADDR", Plain),
            ("PGOPTIONS", Secret),
            ("PGPASSFILE", Plain),
            ("PGPASSWORD", Secret),
            ("PGPORT", Plain),
            ("PGSSLCERT", Plain),
            ("PGSSLKEY", Secret),
            ("PGSSLMODE", Plain),
            ("PGSSLROOTCERT", Plain),
            ("PGUSER", Plain),
        ],
    ),
    (
        "OpenTelemetry",
        &[
            ("OTEL_BSP_MAX_EXPORT_BATCH_SIZE", Plain),
            ("OTEL_BSP_MAX_QUEUE_SIZE", Plain),
            ("OTEL_BSP_SCHEDULE_DELAY", Plain),
            ("OTEL_EXPORTER_OTLP_COMPRESSION", Plain),
            ("OTEL_EXPORTER_OTLP_ENDPOINT", Endpoint),
            ("OTEL_EXPORTER_OTLP_HEADERS", Secret),
            ("OTEL_EXPORTER_OTLP_INSECURE", Plain),
            ("OTEL_EXPORTER_OTLP_PROTOCOL", Plain),
            ("OTEL_EXPORTER_OTLP_TIMEOUT", Plain),
            ("OTEL_EXPORTER_OTLP_TRACES_COMPRESSION", Plain),
            ("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT", Endpoint),
            ("OTEL_EXPORTER_OTLP_TRACES_HEADERS", Secret),
            ("OTEL_EXPORTER_OTLP_TRACES_INSECURE", Plain),
            ("OTEL_EXPORTER_OTLP_TRACES_PROTOCOL", Plain),
            ("OTEL_EXPORTER_OTLP_TRACES_TIMEOUT", Plain),
            ("OTEL_RESOURCE_ATTRIBUTES", Secret),
            ("OTEL_SPAN_ATTRIBUTE_COUNT_LIMIT", Plain),
            ("OTEL_SPAN_EVENT_COUNT_LIMIT", Plain),
            ("OTEL_SPAN_LINK_COUNT_LIMIT", Plain),
            ("OTEL_TRACES_SAMPLER", Plain),
            ("OTEL_TRACES_SAMPLER_ARG", Plain),
        ],
    ),
    (
        "MCP bridge",
        &[
            ("WORMATION_API_TOKEN", Secret),
            ("WORMATION_MCP_URL", Endpoint),
        ],
    ),
    (
        "User management CLI",
        &[("WORMATION_USER_PASSWORD", Secret)],
    ),
    (
        "Admin UI",
        &[
            ("WORMATION_API", Endpoint),
            ("WORMATION_API_UPSTREAM", HostPort),
            ("VITE_API_BASE_URL", Endpoint),
        ],
    ),
    (
        "Docker Compose",
        &[("WORMATION_PLUGIN_HOST_DIRECTORY", Plain)],
    ),
];

pub(super) fn list(
    read_env: impl Fn(&str) -> Option<OsString>,
) -> Vec<DeploymentEnvironmentVariable> {
    let mut variables: Vec<_> = VARIABLES
        .iter()
        .flat_map(|(component, entries)| {
            entries
                .iter()
                .map(|(name, exposure)| DeploymentEnvironmentVariable {
                    name: (*name).into(),
                    component: (*component).into(),
                    configured: read_env(name).map(|value| exposure.configured(value)),
                })
        })
        .collect();
    variables.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    variables
}

impl Exposure {
    fn configured(&self, value: OsString) -> Configured {
        let Ok(value) = value.into_string() else {
            return Configured::Masked(());
        };
        if value.is_empty() {
            return Configured::Value(value);
        }
        let visible = match self {
            Self::Plain => true,
            Self::Secret => false,
            Self::HostPort => value
                .parse::<Authority>()
                .is_ok_and(|host| !host.as_str().contains('@')),
            Self::Endpoint => Url::parse(&value).is_ok_and(|url| {
                matches!(url.scheme(), "http" | "https")
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.query().is_none()
                    && url.fragment().is_none()
            }),
        };
        if visible {
            Configured::Value(value)
        } else {
            Configured::Masked(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_known_settings_and_masks_secrets_before_serialization() {
        let variables = list(|name| {
            let value = match name {
                "DATABASE_URL" => "postgres://user:password@db/wormation",
                "WORMATION_REDIS_URL" => "rediss://user:password@valkey:6379",
                "WORMATION_KAFKA_SASL_PASSWORD" => "broker-password",
                "WORMATION_KAFKA_BROKERS" => "user:password@broker:9092",
                "WORMATION_BOOTSTRAP_ADMIN_PASSWORD" => "bootstrap-password",
                "WORMATION_OIDC_CLIENT_SECRET" => "oauth-secret",
                "WORMATION_CREDENTIALS_PRIVATE_KEY" => "private-key",
                "WORMATION_API_TOKEN" => "api-token",
                "OTEL_EXPORTER_OTLP_HEADERS" => "authorization=trace-token",
                "WORMATION_OIDC_ISSUER" => "https://id.example.test/realms/main",
                "WORMATION_PUBLIC_BASE_URL" => "https://user:password@example.test",
                "WORMATION_UPDATE_CHECK_URL" => "https://mirror.test/file?key=private",
                "WORMATION_UPDATE_RELEASES_URL" => "https://mirror.test/releases?key=private",
                "OTEL_EXPORTER_OTLP_ENDPOINT" => "https://collector.example.test?key=trace-token",
                "WORMATION_API_UPSTREAM" => "user:password@server:8080",
                "WORMATION_WORKER_CONCURRENCY" => "8",
                "WORMATION_SSH_COMMANDS_FILE" => "/etc/wormation/ssh-commands.json",
                "WORMATION_PLUGIN_DIR" => "",
                "UNRELATED_TOKEN" => panic!("read an unrelated environment variable"),
                _ => return None,
            };
            Some(value.into())
        });
        let configured = |name| {
            &variables
                .iter()
                .find(|var| var.name == name)
                .unwrap()
                .configured
        };

        for name in [
            "DATABASE_URL",
            "WORMATION_REDIS_URL",
            "WORMATION_KAFKA_SASL_PASSWORD",
            "WORMATION_KAFKA_BROKERS",
            "WORMATION_BOOTSTRAP_ADMIN_PASSWORD",
            "WORMATION_OIDC_CLIENT_SECRET",
            "WORMATION_CREDENTIALS_PRIVATE_KEY",
            "WORMATION_API_TOKEN",
            "OTEL_EXPORTER_OTLP_HEADERS",
            "WORMATION_PUBLIC_BASE_URL",
            "WORMATION_UPDATE_CHECK_URL",
            "WORMATION_UPDATE_RELEASES_URL",
            "OTEL_EXPORTER_OTLP_ENDPOINT",
            "WORMATION_API_UPSTREAM",
        ] {
            assert_eq!(configured(name), &Some(Configured::Masked(())), "{name}");
        }
        assert_eq!(
            configured("WORMATION_OIDC_ISSUER"),
            &Some(Configured::Value(
                "https://id.example.test/realms/main".into()
            ))
        );
        assert_eq!(
            configured("WORMATION_WORKER_CONCURRENCY"),
            &Some(Configured::Value("8".into()))
        );
        assert_eq!(
            configured("WORMATION_PLUGIN_DIR"),
            &Some(Configured::Value(String::new()))
        );
        assert_eq!(
            configured("WORMATION_SSH_COMMANDS_FILE"),
            &Some(Configured::Value("/etc/wormation/ssh-commands.json".into()))
        );
        assert_eq!(configured("WORMATION_WORKER_ID"), &None);
        assert_eq!(configured("WORMATION_UPDATE_CHECK_ENABLED"), &None);
        assert_eq!(configured("WORMATION_UPDATE_CHECK_INTERVAL_SECS"), &None);
        assert!(variables.windows(2).all(|pair| pair[0].name < pair[1].name));
    }
}
