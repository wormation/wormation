use std::collections::HashMap;
use wormation_db::{Uuid, data_flow_map as store};
use wormation_engine::{FlowDefinition, Node, NodeCatalog};
use wormation_nodes::Registry;
use wormation_plugin_host::tenant::needs_catalog;
use wormation_triggers::callback;

use super::{Contact, Plugin, Query, Result, Step, identity::Connections, label};

pub(super) fn name(node: &Node) -> String {
    label(if node.name.is_empty() {
        &node.id
    } else {
        &node.name
    })
}

pub(super) struct Catalog<'a> {
    registry: &'a Registry,
    plugins: HashMap<String, store::Plugin>,
    connections: Connections,
}

impl<'a> Catalog<'a> {
    pub async fn load(
        tx: &mut sqlx::PgConnection,
        tenant: Uuid,
        registry: &'a Registry,
        def: &FlowDefinition,
        query: &Query,
    ) -> Result<Self> {
        let kinds: Vec<_> = def
            .nodes
            .iter()
            .filter(|n| needs_catalog(&n.kind))
            .map(|n| n.kind.clone())
            .collect();
        let mut plugins = HashMap::new();
        if !kinds.is_empty() {
            for plugin in store::plugins(&mut *tx, tenant, &kinds).await? {
                plugins.insert(plugin.kind.clone(), plugin);
            }
        }
        let connections = Connections::load(
            tx,
            tenant,
            registry,
            def,
            query.include_connections,
            query.table_names,
        )
        .await?;
        Ok(Self {
            registry,
            plugins,
            connections,
        })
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
        let Some(system) = self.connections.system(self.registry, n, step, flow) else {
            return;
        };
        let mut add = |role, operation| {
            result.push(Contact {
                node_id: n.id.clone(),
                node_name: step.name.clone(),
                role,
                operation,
                plugin: plugin.cloned(),
                ..system.clone()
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
        for tool in self.connections.tools(n, flow) {
            result.push(Contact {
                node_id: n.id.clone(),
                node_name: step.name.clone(),
                role: "tool",
                operation: "Optional agent tool",
                ..tool
            });
        }
    }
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
        "core.internal_table" => match op {
            None | Some("list") => ("read", "List rows"),
            Some("get") => ("read", "Get row"),
            Some("exists") => ("read", "Row exists"),
            Some("create") => ("write", "Create row"),
            Some("upsert") => ("write", "Upsert row"),
            Some("update") => ("write", "Update row"),
            Some("delete") => ("write", "Delete row"),
            _ => ("unknown", "Uses"),
        },
        "ai.vectorStore" => match op {
            None | Some("search") => ("read", "Search"),
            Some("upsert") => ("write", "Upsert"),
            Some("replaceDocuments") => ("write", "Replace documents"),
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

#[cfg(test)]
mod tests {
    use super::*;
    use wormation_nodes::{NodeContext, NodeDescriptor, NodeError, NodeResult};

    #[test]
    fn link_and_loop_wires_keep_their_ports_and_disabled_calls_only_bypass() {
        let registry = Registry::with_builtins(&Default::default());
        let catalog = Catalog {
            registry: &registry,
            plugins: HashMap::new(),
            connections: Connections::none(),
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
            plugins: HashMap::from([(kind.into(), plugin)]),
            connections: Connections::none(),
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
            plugins: HashMap::from([(kind.into(), plugin)]),
            connections: Connections::none(),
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
            ("core.internal_table", "list", "read"),
            ("core.internal_table", "upsert", "write"),
            ("ai.vectorStore", "search", "read"),
            ("ai.vectorStore", "replaceDocuments", "write"),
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
