use std::collections::HashMap;
use url::Url;
use wormation_db::{Uuid, data_flow_map as store};
use wormation_engine::{FlowDefinition, Node, NodeCatalog};
use wormation_nodes::Registry;
use wormation_plugin_host::tenant::needs_catalog;
use wormation_triggers::callback;

use super::{Contact, Plugin, Result, Step, key, label};

pub(super) fn name(node: &Node) -> String {
    label(if node.name.is_empty() {
        &node.id
    } else {
        &node.name
    })
}

pub(super) struct Catalog<'a> {
    registry: &'a Registry,
    tenant: Uuid,
    plugins: HashMap<String, store::Plugin>,
    connections: HashMap<String, Uuid>,
    names: HashMap<Uuid, String>,
}

impl<'a> Catalog<'a> {
    pub async fn load(
        tx: &mut sqlx::PgConnection,
        tenant: Uuid,
        registry: &'a Registry,
        def: &FlowDefinition,
        include_connections: bool,
    ) -> Result<Self> {
        let kinds: Vec<_> = def
            .nodes
            .iter()
            .filter(|n| needs_catalog(&n.kind))
            .map(|n| n.kind.clone())
            .collect();
        let mut map = Self {
            registry,
            tenant,
            plugins: HashMap::new(),
            connections: HashMap::new(),
            names: HashMap::new(),
        };
        if !kinds.is_empty() {
            for plugin in store::plugins(&mut *tx, tenant, &kinds).await? {
                map.plugins.insert(plugin.kind.clone(), plugin);
            }
        }
        if include_connections {
            let mut plugin_uses = Vec::new();
            for n in def.nodes.iter().filter(|n| !n.disabled) {
                if !n.config["$expressions"]["credential"].is_null() {
                    continue;
                }
                if needs_catalog(&n.kind) {
                    if let Some((_, export)) = callback::identity(&n.kind)
                        && let Some(credential) =
                            n.config["credential"].as_str().and_then(|v| v.parse().ok())
                    {
                        plugin_uses.push(store::PluginUse {
                            node: &n.id,
                            kind: &n.kind,
                            export,
                            credential,
                        });
                    }
                    continue;
                }
                let id = if connection_service(&n.kind).is_some() && registry.resolve(n).is_some() {
                    registry
                        .node_credentials(n)
                        .ok()
                        .and_then(|refs| match refs.as_slice() {
                            [only] => Some(only.id),
                            _ => None,
                        })
                } else {
                    None
                };
                if let Some(id) = id {
                    map.connections.insert(n.id.clone(), id);
                }
            }
            if !plugin_uses.is_empty() {
                map.connections
                    .extend(store::plugin_connections(&mut *tx, tenant, &plugin_uses).await?);
            }
            let ids: Vec<_> = map.connections.values().copied().collect();
            if !ids.is_empty() {
                map.names = store::names(tx, tenant, &ids).await?.into_iter().collect();
            }
        }
        Ok(map)
    }

    pub fn plugin(&self, n: &Node) -> Option<Plugin> {
        if needs_catalog(&n.kind) {
            let installed = self.plugins.get(&n.kind);
            let linked = callback::linked(&n.kind);
            let (package, export) = callback::identity(&n.kind).unwrap_or(("", "Unknown export"));
            let version = n
                .kind
                .split_once('@')
                .and_then(|(_, pin)| pin.split_once(':'))
                .and_then(|(v, _)| semver::Version::parse(v).ok())
                .map(|v| v.to_string())
                .unwrap_or_default();
            return Some(Plugin {
                source: if linked { "development" } else { "installed" },
                package: label(installed.map_or(package, |p| &p.package)),
                export_name: label(export),
                version,
                status: match installed {
                    None => "missing",
                    Some(p) if !p.enabled => "disabled",
                    Some(_) => "available",
                },
            });
        }
        // Directory components use unqualified export names. The built-in
        // Code runtime also uses WASM but is an internal transformation.
        (n.kind != "core.code" && self.registry.resolve(n)?.runtime_kind() == "wasm").then(|| {
            Plugin {
                source: "directory",
                package: String::new(),
                version: String::new(),
                export_name: label(&n.kind),
                status: "available",
            }
        })
    }

    pub fn bypass(&self, n: &Node) -> Option<String> {
        let implementation = self.registry.resolve(n)?;
        if implementation.runtime_kind() != "wasm" {
            return self.registry.bypass_output(n);
        }
        // WASM output_ports can instantiate a guest. Use static metadata only.
        let descriptor = implementation.descriptor();
        if descriptor.dynamic_outputs {
            return None;
        }
        let ports = descriptor.outputs;
        ports
            .iter()
            .find(|p| *p == "main")
            .or_else(|| ports.iter().find(|p| *p != "error"))
            .cloned()
    }

    pub fn describe(&self, n: &Node) -> (bool, String) {
        if let Some(plugin) = self.plugins.get(&n.kind) {
            return (
                plugin.callback,
                if !plugin.enabled {
                    "Plugin disabled"
                } else {
                    ""
                }
                .into(),
            );
        }
        if needs_catalog(&n.kind) {
            return (false, "Plugin unavailable".into());
        }
        match self.registry.resolve(n) {
            Some(implementation) => (implementation.descriptor().trigger, String::new()),
            None => (
                n.kind.starts_with("trigger."),
                "Node version unavailable".into(),
            ),
        }
    }

    pub fn contacts(&self, n: &Node, step: &Step, flow: &str, result: &mut Vec<Contact>) {
        let kind = n.kind.as_str();
        let plugin = step.plugin.as_ref();
        let mut status = step.warning.clone();
        let mut system_key = key((self.tenant, "node", flow, &n.id));
        let system_name = if kind == "core.http" && plugin.is_none() {
            if n.config["$expressions"]["url"].is_null()
                && let Some(origin) = n.config["url"].as_str().and_then(origin)
            {
                system_key = key((self.tenant, "http", &origin));
                origin
            } else {
                status = "Dynamic or unavailable destination".into();
                "HTTP".into()
            }
        } else if kind == "trigger.webhook" && plugin.is_none() {
            "Webhook caller unknown".into()
        } else {
            let service = if let Some(plugin) = plugin {
                let service = if plugin.package.is_empty() {
                    &plugin.export_name
                } else {
                    &plugin.package
                };
                format!("Plugin · {service}")
            } else if let Some(service) = connection_service(kind) {
                service.to_owned()
            } else if kind.starts_with("integration.")
                || matches!(
                    kind,
                    "trigger.file"
                        | "trigger.sse"
                        | "trigger.githubIssues"
                        | "trigger.rss"
                        | "core.network"
                        | "ai.callExternalAgent"
                )
                || self.registry.resolve(n).is_none()
            {
                self.registry.resolve(n).map_or_else(
                    || "Unknown node".into(),
                    |r| label(&r.descriptor().display_name),
                )
            } else {
                return;
            };
            if let Some(id) = self.connections.get(&n.id) {
                if let Some(connection) = self.names.get(id) {
                    system_key = key((self.tenant, "connection", &service, id));
                    format!("{service} · {} · {}", label(connection), &system_key[..6])
                } else {
                    status = "Missing connection".into();
                    service
                }
            } else {
                if status.is_empty() {
                    status = "Endpoint unspecified or hidden".into();
                }
                service
            }
        };
        let mut add = |role, operation| {
            result.push(Contact {
                node_id: n.id.clone(),
                node_name: step.name.clone(),
                system_key: system_key.clone(),
                system_name: system_name.clone(),
                role,
                operation,
                status: status.clone(),
                plugin: plugin.cloned(),
                ..Default::default()
            })
        };
        if step.trigger {
            add("event", "Event");
        } else if plugin.is_some() {
            add("unknown", "Uses");
        } else if kind == "core.http" && step.warning.is_empty() {
            add("request", "Request");
            add("response", "Possible response");
        } else if !step.warning.is_empty() || !n.config["$expressions"]["operation"].is_null() {
            add("unknown", "Uses");
        } else {
            let (role, operation) = operation(kind, n.config["operation"].as_str());
            add(role, operation);
        }
    }
}

// Only connections that identify a destination, never generic authentication.
fn connection_service(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "integration.postgres" => "PostgreSQL",
        "integration.mysql" => "MySQL",
        "integration.mariadb" => "MariaDB",
        "integration.mssql" => "SQL Server",
        "integration.oracle" => "Oracle",
        "integration.sftp" => "SFTP",
        "integration.ftp" => "FTP",
        "integration.s3" => "S3",
        "integration.smtp" => "SMTP",
        "integration.imap" | "trigger.imap" => "IMAP",
        "integration.mqtt" | "trigger.mqtt" => "MQTT",
        "integration.kafka" | "trigger.kafka" => "Kafka",
        "integration.rabbitmq" | "trigger.rabbitmq" => "RabbitMQ",
        "integration.redis" => "Redis",
        "integration.ldap" => "LDAP",
        "integration.ssh" | "integration.sshCommand" => "SSH",
        "ai.chat" | "ai.agent" | "ai.classify" | "ai.extract" | "ai.embed" | "ai.yesNo"
        | "ai.decide" => "AI provider",
        _ => return None,
    })
}

// Never echo an arbitrary operation string, SQL or a rendered template.
fn operation(kind: &str, op: Option<&str>) -> (&'static str, &'static str) {
    match kind {
        "integration.postgres"
        | "integration.mysql"
        | "integration.mariadb"
        | "integration.mssql"
        | "integration.oracle" => match op {
            Some("select") => ("read", "Select"),
            Some("count") => ("read", "Count"),
            Some("exists") => ("read", "Exists"),
            Some("insert") => ("write", "Insert"),
            Some("upsert") => ("write", "Upsert"),
            Some("update") => ("write", "Update"),
            Some("delete") => ("write", "Delete"),
            _ => ("unknown", "Uses"),
        },
        "integration.sftp" | "integration.ftp" | "integration.s3" => match op {
            None | Some("download") => ("read", "Download"),
            Some("list") if kind != "integration.sftp" => ("read", "List"),
            Some("upload") => ("write", "Upload"),
            Some("delete") => ("write", "Delete"),
            Some("rename") if kind == "integration.ftp" => ("write", "Rename"),
            Some("createFolder") if kind == "integration.s3" => ("write", "Create folder"),
            _ => ("unknown", "Uses"),
        },
        "integration.redis" => match op {
            None | Some("get") => ("read", "Get"),
            Some("set") => ("write", "Set"),
            Some("delete") => ("write", "Delete"),
            _ => ("unknown", "Uses"),
        },
        "integration.imap" => match op {
            None | Some("fetch") => ("read", "Fetch"),
            Some("move") => ("write", "Move"),
            Some("draft") => ("write", "Save draft"),
            _ => ("unknown", "Uses"),
        },
        "integration.mqtt" | "integration.kafka" | "integration.rabbitmq" => ("write", "Publish"),
        "integration.smtp" => ("write", "Send"),
        "integration.rss" | "integration.ldap" => ("read", "Read"),
        _ => ("unknown", "Uses"),
    }
}

fn origin(input: &str) -> Option<String> {
    let (scheme, rest) = input.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("https") && !scheme.eq_ignore_ascii_case("http") {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.is_empty()
        || input.chars().any(char::is_control)
        || !authority
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".-:[]".contains(&c))
    {
        return None;
    }
    let url = Url::parse(input).ok()?;
    (matches!(url.scheme(), "http" | "https")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none())
    .then(|| url.origin().ascii_serialization())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wormation_nodes::{NodeContext, NodeDescriptor, NodeError, NodeResult};

    #[test]
    fn link_and_loop_wires_keep_their_ports_and_disabled_calls_only_bypass() {
        let registry = Registry::with_builtins(&Default::default());
        let catalog = Catalog {
            registry: &registry,
            tenant: Uuid::nil(),
            plugins: HashMap::new(),
            connections: HashMap::new(),
            names: HashMap::new(),
        };
        let def = serde_json::from_value(serde_json::json!({
            "nodes":[
                {"id":"start","type":"trigger.start"}, {"id":"out","type":"core.linkOut"},
                {"id":"in","type":"core.linkIn"}, {"id":"loop","type":"core.loop"},
                {"id":"off","type":"core.http","disabled":true,"config":{"url":"https://off.test"}},
                {"id":"send","type":"core.http","config":{"url":"https://send.test"}},
                {"id":"error","type":"core.http","config":{"url":"https://error.test"}},
                {"id":"bad","type":"core.http","config":{"url":"https://bad.test"}}
            ],
            "edges":[{"from":"start","to":"out"},{"from":"out","to":"in"},{"from":"in","to":"loop"},
                {"from":"loop","from_port":"body","to":"off"},{"from":"off","to":"send"},
                {"from":"send","from_port":"error","to":"error"},{"from":"off","from_port":"error","to":"bad"}]
        })).unwrap();
        let mut graph = super::super::Graph::default();
        graph.project(&def, &catalog, true);
        assert_eq!(graph.wires.len(), 6);
        assert_eq!(graph.wires[3].from_port, "body");
        assert_eq!(graph.wires[5].from_port, "error");
        assert_eq!(
            graph
                .contacts
                .iter()
                .filter(|c| c.role == "request")
                .map(|c| c.node_id.as_str())
                .collect::<Vec<_>>(),
            ["send", "error"]
        );
    }

    struct DirectoryPlugin(&'static str);

    #[async_trait::async_trait]
    impl wormation_nodes::Node for DirectoryPlugin {
        fn runtime_kind(&self) -> &'static str {
            "wasm"
        }
        fn descriptor(&self) -> NodeDescriptor {
            NodeDescriptor {
                kind: self.0.into(),
                dynamic_outputs: true,
                ..Registry::with_builtins(&Default::default())
                    .get("core.noop")
                    .unwrap()
                    .descriptor()
            }
        }
        fn output_ports(&self, _: &serde_json::Value) -> Vec<String> {
            panic!("a map must never invoke guest metadata functions")
        }
        async fn execute(&self, _: NodeContext<'_>) -> std::result::Result<NodeResult, NodeError> {
            panic!("a map must never execute a plugin")
        }
    }

    #[test]
    fn directory_and_development_plugins_are_detected_without_calling_guests() {
        let mut registry = Registry::with_builtins(&Default::default());
        registry
            .register_all(vec![
                std::sync::Arc::new(DirectoryPlugin("partner.sync")),
                std::sync::Arc::new(DirectoryPlugin("core.code")),
            ])
            .unwrap();
        let kind = "devlink.store.orders.get";
        let plugin = store::Plugin {
            kind: kind.into(),
            package: "store".into(),
            callback: false,
            enabled: false,
        };
        let catalog = Catalog {
            registry: &registry,
            tenant: Uuid::nil(),
            plugins: HashMap::from([(kind.into(), plugin)]),
            connections: HashMap::new(),
            names: HashMap::new(),
        };
        let def = serde_json::from_value(serde_json::json!({
            "nodes":[{"id":"start","type":"trigger.start"},{"id":"code","type":"core.code"},
                {"id":"sync","type":"partner.sync"},{"id":"dev","type":kind},
                {"id":"disabled","type":"partner.sync","disabled":true}],
            "edges":[{"from":"start","to":"code"},{"from":"code","to":"sync"},
                {"from":"sync","to":"dev"},{"from":"dev","to":"disabled"}]
        }))
        .unwrap();
        let mut graph = super::super::Graph::default();
        graph.project(&def, &catalog, true);
        assert_eq!(graph.contacts.len(), 2);
        assert!(graph.steps[1].plugin.is_none());
        let directory = graph.contacts[0].plugin.as_ref().unwrap();
        assert_eq!(directory.source, "directory");
        assert_eq!(directory.export_name, "partner.sync");
        let dev = graph.contacts[1].plugin.as_ref().unwrap();
        assert_eq!(dev.source, "development");
        assert_eq!(dev.status, "disabled");
        assert_eq!(dev.export_name, "orders.get");
        assert!(graph.steps[4].plugin.is_some());
        assert_eq!(graph.steps[4].warning, "Unknown bypass port");
    }

    #[test]
    fn plugin_metadata_needs_no_guest_and_missing_pins_keep_their_wires() {
        let registry = Registry::with_builtins(&Default::default());
        let kind = "tenantpkg.shop.events@1.0:test";
        let plugin = store::Plugin {
            kind: kind.into(),
            package: "shop".into(),
            callback: true,
            enabled: true,
        };
        let catalog = Catalog {
            registry: &registry,
            tenant: Uuid::nil(),
            plugins: HashMap::from([(kind.into(), plugin)]),
            connections: HashMap::new(),
            names: HashMap::new(),
        };
        let def = serde_json::from_value(serde_json::json!({
            "nodes":[{"id":"event","type":kind},{"id":"missing","type":"tenantpkg.shop.action@1.0:missing"}],
            "edges":[{"from":"event","to":"missing"}]
        })).unwrap();
        let mut graph = super::super::Graph::default();
        graph.project(&def, &catalog, true);
        assert_eq!(graph.wires.len(), 1);
        assert_eq!(graph.contacts[0].role, "event");
        assert_eq!(graph.contacts[1].role, "unknown");
        assert_eq!(graph.contacts[1].plugin.as_ref().unwrap().status, "missing");
        assert!(!graph.steps[1].warning.is_empty());
    }

    #[test]
    fn only_a_literal_origin_is_public() {
        assert_eq!(
            origin("https://SHOP.test:443/{{id}}?token=x#secret").as_deref(),
            Some("https://shop.test")
        );
        for value in [
            "https://{{host}}/x",
            "https://a@b",
            "https://a\\@b",
            "https:///secret",
            "ftp://shop.test",
            "https://a%40b",
            "https://a\nb",
            "https:private.test/path://other.test",
        ] {
            assert_eq!(origin(value), None);
        }
    }

    #[test]
    fn roles_are_specific_to_the_connector() {
        for op in ["select", "count", "exists"] {
            assert_eq!(operation("integration.postgres", Some(op)).0, "read");
        }
        for op in ["insert", "update", "upsert", "delete"] {
            assert_eq!(operation("integration.mysql", Some(op)).0, "write");
        }
        for op in ["upload", "rename", "delete"] {
            assert_eq!(operation("integration.ftp", Some(op)).0, "write");
        }
        for (kind, op, role) in [
            ("integration.s3", "createFolder", "write"),
            ("integration.redis", "get", "read"),
            ("integration.redis", "set", "write"),
            ("integration.redis", "delete", "write"),
            ("integration.imap", "fetch", "read"),
            ("integration.imap", "move", "write"),
            ("integration.imap", "draft", "write"),
            ("integration.sftp", "list", "unknown"),
            ("integration.rss", "", "read"),
            ("integration.ldap", "", "read"),
        ] {
            assert_eq!(operation(kind, Some(op)).0, role);
        }
        for op in ["download", "list"] {
            assert_eq!(operation("integration.s3", Some(op)).0, "read");
        }
        for kind in [
            "integration.mqtt",
            "integration.rabbitmq",
            "integration.kafka",
            "integration.smtp",
        ] {
            assert_eq!(operation(kind, None).0, "write");
        }
        assert_eq!(
            operation("integration.postgres", Some("query")).0,
            "unknown"
        );
        assert_eq!(operation("tenantpkg.shop", Some("insert")).0, "unknown");
    }
}
