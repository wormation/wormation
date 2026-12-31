//! Which system a node contacts, and which part of it. Reads saved literals and
//! public connection fields only: no secrets, expressions, guest code or network.
use std::collections::{HashMap, HashSet};
use url::Url;
use wormation_credentials::endpoint::{Destination, destination};
use wormation_db::{Uuid, data_flow_map as store};
use wormation_engine::{FlowDefinition, Node, internal_table};
use wormation_nodes::Registry;
use wormation_plugin_host::tenant::needs_catalog;
use wormation_triggers::callback;

use super::{Contact, Result, Step, key, label};

const AGENT: &str = "ai.agent";
const VECTORS: &str = "ai.vectorStore";
const UNSPECIFIED: &str = "Endpoint unspecified or hidden";
const DYNAMIC: &str = "Dynamic or unavailable destination";

struct Use {
    credential: Uuid,
    /// Set by a plugin recipe that always calls the same service.
    fixed_origin: Option<String>,
}

pub(super) struct Connections {
    tenant: Uuid,
    include: bool,
    table_names: Option<HashMap<Uuid, String>>,
    uses: HashMap<String, Use>,
    saved: HashMap<Uuid, store::Connection>,
}

enum Tool {
    Http(Option<String>, Option<Uuid>),
    Mcp(Option<Uuid>),
}

impl Connections {
    #[cfg(test)]
    pub fn none() -> Self {
        Self {
            tenant: Uuid::nil(),
            include: false,
            table_names: None,
            uses: HashMap::new(),
            saved: HashMap::new(),
        }
    }

    pub async fn load(
        tx: &mut sqlx::PgConnection,
        tenant: Uuid,
        registry: &Registry,
        def: &FlowDefinition,
        include: bool,
        table_names: bool,
    ) -> Result<Self> {
        let mut map = Self {
            tenant,
            include,
            table_names: None,
            uses: HashMap::new(),
            saved: HashMap::new(),
        };
        let enabled = || def.nodes.iter().filter(|n| !n.disabled);
        if table_names {
            let ids: Vec<_> = enabled().filter_map(table_id).collect();
            map.table_names = Some(if ids.is_empty() {
                HashMap::new()
            } else {
                store::tables(&mut *tx, tenant, &ids)
                    .await?
                    .into_iter()
                    .collect()
            });
        }
        if !include {
            return Ok(map);
        }
        let mut plugin_uses = Vec::new();
        let mut ids = HashSet::new();
        for n in enabled() {
            for tool in tools(n) {
                let (Tool::Http(_, id) | Tool::Mcp(id)) = tool;
                ids.extend(id);
            }
            if needs_catalog(&n.kind) {
                if let Some((_, export)) = callback::identity(&n.kind)
                    && let Some(credential) = literal(n, "credential").and_then(|v| v.parse().ok())
                {
                    plugin_uses.push(store::PluginUse {
                        node: &n.id,
                        kind: &n.kind,
                        export,
                        credential,
                    });
                }
            } else if let Some(implementation) = registry.resolve(n)
                && let Some(credential) = implementation
                    .credential_fields(&n.config)
                    .iter()
                    .find_map(|f| literal(n, f.field)?.parse().ok())
            {
                map.uses.insert(
                    n.id.clone(),
                    Use {
                        credential,
                        fixed_origin: None,
                    },
                );
            }
        }
        if !plugin_uses.is_empty() {
            for (node, credential, fixed_origin) in
                store::plugin_connections(&mut *tx, tenant, &plugin_uses).await?
            {
                map.uses.insert(
                    node,
                    Use {
                        credential,
                        fixed_origin,
                    },
                );
            }
        }
        ids.extend(map.uses.values().map(|u| u.credential));
        if !ids.is_empty() {
            let ids: Vec<_> = ids.into_iter().collect();
            map.saved = store::connections(tx, tenant, &ids)
                .await?
                .into_iter()
                .map(|c| (c.id, c))
                .collect();
        }
        Ok(map)
    }

    /// The system behind a node, or None for an internal step.
    pub fn system(
        &self,
        registry: &Registry,
        n: &Node,
        step: &Step,
        flow: &str,
    ) -> Option<Contact> {
        let kind = n.kind.as_str();
        let connection = self.uses.get(&n.id);
        let mut c = Contact {
            system_key: key((self.tenant, "node", flow, &n.id)),
            status: step.warning.clone(),
            basis: "unresolved",
            category: category(kind),
            ..Default::default()
        };
        if let Some(plugin) = &step.plugin {
            c.category = "plugin";
            let service = if plugin.package.is_empty() {
                &plugin.export_name
            } else {
                &plugin.package
            };
            c.system_name = format!("Plugin · {service}");
            if let Some(link) = connection {
                self.connect(&mut c, link.credential);
                // The recipe pins the service, so the login stands for the account.
                if let (Some(origin), false) = (&link.fixed_origin, c.connection_key.is_empty()) {
                    c.system_key = key((self.tenant, "account", service, origin, link.credential));
                    c.basis = "account";
                    c.endpoint = origin.clone();
                }
                title(&mut c);
            } else if c.status.is_empty() {
                c.status = UNSPECIFIED.into();
            }
            return Some(c);
        }
        if kind == internal_table::KIND {
            c.system_name = "Internal Table".into();
            match table_id(n) {
                Some(id) => {
                    c.system_key = key((self.tenant, "table", id));
                    c.basis = "internal";
                    if let Some(names) = &self.table_names {
                        match names.get(&id) {
                            Some(name) => {
                                c.system_name = format!("Internal Table · {}", label(name))
                            }
                            None => c.status = "Missing table".into(),
                        }
                    }
                }
                None => c.status = UNSPECIFIED.into(),
            }
            return Some(c);
        }
        if kind == VECTORS {
            c.system_name = "Vector Store".into();
            match literal(n, "collection") {
                Some(name) => {
                    c.system_key = key((self.tenant, "vectors", name));
                    c.basis = "internal";
                    if self.include {
                        c.system_name = format!("Vector Store · {}", label(name));
                    }
                }
                None => c.status = UNSPECIFIED.into(),
            }
            return Some(c);
        }
        if kind == "trigger.webhook" {
            c.system_name = "Webhook caller unknown".into();
            return Some(c);
        }
        let display = || {
            registry.resolve(n).map_or_else(
                || "Unknown node".into(),
                |r| label(&r.descriptor().display_name),
            )
        };
        if let Some(field) = url_field(kind) {
            c.system_name = if kind == "core.http" {
                "HTTP".into()
            } else {
                display()
            };
            let url = literal(n, field).and_then(origin);
            self.request(&mut c, url, connection.map(|u| u.credential));
            return Some(c);
        }
        if let Some(service) = connection_service(kind) {
            c.system_name = service.into();
            if let Some(link) = connection {
                self.connect(&mut c, link.credential);
                title(&mut c);
            } else if c.status.is_empty() {
                c.status = UNSPECIFIED.into();
            }
            self.resource(n, &mut c);
            return Some(c);
        }
        if kind.starts_with("integration.")
            || matches!(
                kind,
                "trigger.file" | "trigger.githubIssues" | "core.network"
            )
            || registry.resolve(n).is_none()
        {
            c.system_name = display();
            if c.status.is_empty() {
                c.status = UNSPECIFIED.into();
            }
            return Some(c);
        }
        None
    }

    /// Services an agent can call through its tools, once each.
    pub fn tools(&self, n: &Node, flow: &str) -> Vec<Contact> {
        let mut seen = HashSet::new();
        tools(n)
            .into_iter()
            .enumerate()
            .map(|(index, tool)| {
                let mut c = Contact {
                    system_key: key((self.tenant, "tool", flow, &n.id, index)),
                    basis: "unresolved",
                    category: "api",
                    ..Default::default()
                };
                match tool {
                    Tool::Http(url, id) => {
                        c.system_name = "HTTP".into();
                        self.request(&mut c, url.as_deref().and_then(origin), id);
                    }
                    Tool::Mcp(id) => {
                        c.system_name = "MCP server".into();
                        match id.filter(|_| self.include) {
                            Some(id) => self.connect(&mut c, id),
                            None => c.status = UNSPECIFIED.into(),
                        }
                        title(&mut c);
                    }
                }
                c
            })
            .filter(|c| seen.insert(c.system_key.clone()))
            .collect()
    }

    /// A literal URL decides where a request goes. Otherwise the credential
    /// does, because authenticated requests cannot leave its origin.
    fn request(&self, c: &mut Contact, url: Option<String>, credential: Option<Uuid>) {
        let mut bound = Contact::default();
        if let Some(id) = credential.filter(|_| self.include) {
            self.connect(&mut bound, id);
        }
        let allowed = (bound.basis == "endpoint").then_some(bound.endpoint);
        c.connection_key = bound.connection_key;
        c.connection_name = bound.connection_name;
        if let (Some(url), Some(allowed)) = (&url, &allowed)
            && url != allowed
            && c.status.is_empty()
        {
            c.status = "Credential does not allow this origin".into();
        }
        match url.or(allowed) {
            Some(origin) => {
                c.system_key = key((self.tenant, "http", &origin));
                c.basis = "endpoint";
                c.system_name.clone_from(&origin);
                c.endpoint = origin;
            }
            None => c.status = DYNAMIC.into(),
        }
    }

    fn connect(&self, c: &mut Contact, id: Uuid) {
        let Some(saved) = self.saved.get(&id) else {
            c.status = "Missing connection".into();
            return;
        };
        c.connection_key = key((self.tenant, "credential", id));
        c.connection_name = label(&saved.name);
        match destination(&saved.kind, &saved.public_meta.0) {
            Some(Destination::Service {
                family,
                parts,
                label: endpoint,
            }) => {
                c.system_key = key((self.tenant, "service", family, parts));
                c.basis = "endpoint";
                c.endpoint = label(&endpoint);
            }
            Some(Destination::Origin(origin)) => {
                c.system_key = key((self.tenant, "http", &origin));
                c.basis = "endpoint";
                c.endpoint = origin;
            }
            Some(Destination::Connection) | None => {
                c.system_key = key((self.tenant, "connection", id));
                c.basis = "connection";
            }
        }
    }

    fn resource(&self, n: &Node, c: &mut Contact) {
        if !self.include || c.basis == "unresolved" {
            return;
        }
        let Some((kind, found)) = resource(n) else {
            return;
        };
        c.resource_kind = kind;
        match found {
            Found::Name(parts, name) => {
                c.resource_key = key((&c.system_key, kind, parts));
                c.resource_name = label(&name);
            }
            Found::Unknown(note) => c.resource_name = note.into(),
        }
    }
}

/// Names stay distinguishable even if two connections share one.
fn title(c: &mut Contact) {
    if !c.connection_name.is_empty() {
        c.system_name = format!(
            "{} · {} · {}",
            c.system_name,
            c.connection_name,
            &c.system_key[..6]
        );
    }
}

/// A saved value that no expression replaces at run time.
fn literal<'a>(n: &'a Node, field: &str) -> Option<&'a str> {
    if !n.config["$expressions"][field].is_null() {
        return None;
    }
    let value = n.config[field].as_str()?.trim();
    (!value.is_empty() && (is_url(field) || !value.contains("{{"))).then_some(value)
}

// A template in the path does not change where a request goes. `origin`
// rejects one in the host.
fn is_url(field: &str) -> bool {
    matches!(field, "url" | "endpoint")
}

fn table_id(n: &Node) -> Option<Uuid> {
    (n.kind == internal_table::KIND)
        .then(|| literal(n, "tableId")?.parse().ok())
        .flatten()
}

fn tools(n: &Node) -> Vec<Tool> {
    if n.kind != AGENT || !n.config["$expressions"]["tools"].is_null() {
        return Vec::new();
    }
    let parsed;
    let list = match &n.config["tools"] {
        serde_json::Value::String(text) => {
            parsed = serde_json::from_str(text).unwrap_or_default();
            &parsed
        }
        value => value,
    };
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|tool| {
            let id = tool["credential"].as_str().and_then(|v| v.parse().ok());
            match tool["kind"].as_str()? {
                "http" => Some(Tool::Http(tool["url"].as_str().map(str::to_owned), id)),
                "mcp" => Some(Tool::Mcp(id)),
                _ => None,
            }
        })
        .collect()
}

fn url_field(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "core.http" | "integration.graphql" | "integration.rss" | "trigger.rss" | "trigger.sse" => {
            "url"
        }
        "integration.soap" | "integration.grpc" | "ai.callExternalAgent" => "endpoint",
        _ => return None,
    })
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
        "integration.mcpTool" => "MCP server",
        "ai.chat" | "ai.agent" | "ai.classify" | "ai.extract" | "ai.embed" | "ai.yesNo"
        | "ai.decide" => "AI provider",
        _ => return None,
    })
}

fn category(kind: &str) -> &'static str {
    match kind {
        internal_table::KIND | VECTORS => "internal",
        "integration.postgres"
        | "integration.mysql"
        | "integration.mariadb"
        | "integration.mssql"
        | "integration.oracle"
        | "integration.redis" => "database",
        "integration.sftp" | "integration.ftp" | "integration.s3" | "trigger.file" => "files",
        "integration.smtp" | "integration.imap" | "trigger.imap" => "mail",
        "integration.mqtt"
        | "trigger.mqtt"
        | "integration.kafka"
        | "trigger.kafka"
        | "integration.rabbitmq"
        | "trigger.rabbitmq" => "broker",
        "integration.ssh" | "integration.sshCommand" | "integration.ldap" | "core.network" => {
            "server"
        }
        "ai.callExternalAgent"
        | "core.http"
        | "integration.graphql"
        | "integration.soap"
        | "integration.grpc"
        | "integration.rss"
        | "integration.mcpTool"
        | "trigger.rss"
        | "trigger.sse"
        | "trigger.webhook"
        | "trigger.githubIssues" => "api",
        _ if kind.starts_with("ai.") => "ai",
        _ => "system",
    }
}

enum Found {
    /// Exact identity within the system, and its name.
    Name(Vec<String>, String),
    Unknown(&'static str),
}

const RUNTIME: Found = Found::Unknown("Set at run time");

/// Only these settings leave the definition. SQL, message text and full paths never do.
fn resource(n: &Node) -> Option<(&'static str, Found)> {
    let exact =
        |field: &str| literal(n, field).map_or(RUNTIME, |v| Found::Name(vec![v.into()], v.into()));
    // An expression can turn an upload into a query.
    if !n.config["$expressions"]["operation"].is_null() {
        return None;
    }
    let operation = n.config["operation"].as_str();
    Some(match n.kind.as_str() {
        "integration.postgres"
        | "integration.mysql"
        | "integration.mariadb"
        | "integration.mssql"
        | "integration.oracle" => (
            "table",
            match operation {
                None | Some("query" | "execute") => Found::Unknown("SQL query · table not known"),
                _ => table(n),
            },
        ),
        "integration.kafka" | "trigger.kafka" | "integration.mqtt" | "trigger.mqtt" => {
            ("topic", exact("topic"))
        }
        "trigger.rabbitmq" => ("queue", exact("queue")),
        "integration.rabbitmq" => {
            let dynamic = !n.config["$expressions"]["exchange"].is_null()
                || n.config["exchange"]
                    .as_str()
                    .is_some_and(|v| v.contains("{{"));
            match literal(n, "exchange") {
                _ if dynamic => ("exchange", RUNTIME),
                // The default exchange delivers to the queue named by the routing key.
                None => ("queue", exact("routingKey")),
                Some(exchange) => (
                    "exchange",
                    match exact("routingKey") {
                        Found::Name(_, route) => Found::Name(
                            vec![exchange.into(), route.clone()],
                            format!("{exchange} · {route}"),
                        ),
                        Found::Unknown(_)
                            if n.config["routingKey"].as_str().unwrap_or("").is_empty() =>
                        {
                            Found::Name(vec![exchange.into()], exchange.into())
                        }
                        unknown => unknown,
                    },
                ),
            }
        }
        "integration.s3" if operation == Some("list") => ("folder", folder(n, "prefix", false)),
        "integration.s3" => ("folder", folder(n, "key", true)),
        "integration.sftp" | "integration.ftp" => {
            ("folder", folder(n, "path", operation != Some("list")))
        }
        "integration.imap" if operation == Some("draft") => ("mailbox", exact("draftsMailbox")),
        "integration.imap" | "trigger.imap" => ("mailbox", exact("mailbox")),
        _ => return None,
    })
}

fn table(n: &Node) -> Found {
    let set = |field: &str| !n.config[field].as_str().unwrap_or("").is_empty();
    let dynamic = |field: &str| {
        !n.config["$expressions"][field].is_null() || (set(field) && literal(n, field).is_none())
    };
    if ["namespace", "relation", "table"].into_iter().any(dynamic) {
        return RUNTIME;
    }
    let parts: Vec<String> = match (literal(n, "relation"), literal(n, "table")) {
        (Some(relation), _) => literal(n, "namespace")
            .into_iter()
            .chain([relation])
            .map(str::to_owned)
            .collect(),
        (None, Some(table)) => table.split('.').map(str::to_owned).collect(),
        (None, None) => return RUNTIME,
    };
    let name = parts.join(".");
    Found::Name(parts, name)
}

/// The folder of a file. A template in the file name leaves the folder known.
fn folder(n: &Node, field: &str, file: bool) -> Found {
    if !n.config["$expressions"][field].is_null() {
        return RUNTIME;
    }
    let path = n.config[field].as_str().unwrap_or("").trim();
    let (path, rest) = path.split_at(path.find("{{").unwrap_or(path.len()));
    if (path.is_empty() && (file || !rest.is_empty()))
        || rest.contains('/')
        || (!rest.is_empty() && !file)
    {
        return RUNTIME;
    }
    let folder = if file {
        path.rfind('/').map_or("", |end| &path[..=end])
    } else {
        path
    };
    let short = folder.trim_end_matches('/');
    let name = if !short.is_empty() {
        short
    } else if folder.starts_with('/') {
        "/"
    } else {
        "Top level"
    };
    Found::Name(
        vec![short.into(), folder.starts_with('/').to_string()],
        name.into(),
    )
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
    use serde_json::{Value, json};

    fn node(kind: &str, config: Value) -> Node {
        serde_json::from_value(json!({"id":"n","type":kind,"config":config})).unwrap()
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
    fn resources_come_from_literals_only() {
        let name = |kind, config| match resource(&node(kind, config)) {
            Some((kind, Found::Name(_, name))) => format!("{kind}:{name}"),
            Some((_, Found::Unknown(note))) => note.into(),
            None => "none".into(),
        };
        let sql = "SQL query · table not known";
        let runtime = "Set at run time";
        for (kind, config, expected) in [
            (
                "integration.postgres",
                json!({"operation":"select","namespace":"public","relation":"orders"}),
                "table:public.orders",
            ),
            (
                "integration.postgres",
                json!({"operation":"insert","table":"public.orders"}),
                "table:public.orders",
            ),
            (
                "integration.postgres",
                json!({"operation":"insert","relation":"orders"}),
                "table:orders",
            ),
            (
                "integration.mysql",
                json!({"operation":"insert","relation":"{{ $json.SECRET }}"}),
                runtime,
            ),
            (
                "integration.mysql",
                json!({"operation":"insert","relation":"orders","$expressions":{"relation":"x"}}),
                runtime,
            ),
            (
                "integration.mysql",
                json!({"operation":"insert","relation":"orders","$expressions":{"namespace":"x"}}),
                runtime,
            ),
            (
                "integration.mssql",
                json!({"operation":"query","sql":"SELECT SECRET","relation":"stale"}),
                sql,
            ),
            ("integration.mssql", json!({"sql":"SELECT SECRET"}), sql),
            (
                "integration.mqtt",
                json!({"topic":"orders/new"}),
                "topic:orders/new",
            ),
            (
                "trigger.rabbitmq",
                json!({"queue":"orders"}),
                "queue:orders",
            ),
            (
                "integration.rabbitmq",
                json!({"routingKey":"orders"}),
                "queue:orders",
            ),
            (
                "integration.rabbitmq",
                json!({"exchange":"shop","routingKey":"new"}),
                "exchange:shop · new",
            ),
            (
                "integration.rabbitmq",
                json!({"exchange":"shop"}),
                "exchange:shop",
            ),
            (
                "integration.rabbitmq",
                json!({"exchange":"{{ x }}","routingKey":"new"}),
                runtime,
            ),
            (
                "integration.sftp",
                json!({"path":"/in/orders/{{ $json.id }}.csv"}),
                "folder:/in/orders",
            ),
            (
                "integration.sftp",
                json!({"path":"/in/{{ $json.day }}/orders.csv"}),
                runtime,
            ),
            ("integration.sftp", json!({"path":"/orders"}), "folder:/"),
            (
                "integration.ftp",
                json!({"operation":"list","path":"in/"}),
                "folder:in",
            ),
            (
                "integration.s3",
                json!({"key":"orders.csv"}),
                "folder:Top level",
            ),
            (
                "integration.s3",
                json!({"operation":"list"}),
                "folder:Top level",
            ),
            (
                "integration.s3",
                json!({"operation":"list","prefix":"in/{{ x }}"}),
                runtime,
            ),
            ("trigger.imap", json!({"mailbox":"INBOX"}), "mailbox:INBOX"),
            (
                "integration.imap",
                json!({"mailbox":"{{ $json.mailbox }}"}),
                runtime,
            ),
            ("integration.smtp", json!({"to":"SECRET"}), "none"),
        ] {
            assert_eq!(name(kind, config.clone()), expected, "{kind} {config}");
        }
    }

    #[test]
    fn older_and_current_table_settings_are_one_table() {
        let id = |config| match table(&node("integration.postgres", config)) {
            Found::Name(parts, _) => parts,
            Found::Unknown(_) => panic!("unknown"),
        };
        assert_eq!(
            id(json!({"table":"public.orders"})),
            id(json!({"namespace":"public","relation":"orders"}))
        );
        assert_ne!(
            id(json!({"relation":"orders"})),
            id(json!({"namespace":"public","relation":"orders"}))
        );
    }

    #[test]
    fn agent_tools_are_read_from_text_and_lists() {
        let list = json!([{"kind":"http","name":"a","url":"https://shop.test/x"},
            {"kind":"mcp","name":"b","credential":Uuid::nil()}, {"kind":"flow","name":"c"}]);
        for value in [list.clone(), json!(list.to_string())] {
            assert_eq!(tools(&node(AGENT, json!({"tools":value}))).len(), 2);
        }
        let replaced = json!({"tools":list,"$expressions":{"tools":"{{ $json }}"}});
        assert!(tools(&node(AGENT, replaced)).is_empty());
        assert!(tools(&node(AGENT, json!({"tools":"{{ broken"}))).is_empty());
    }
}
