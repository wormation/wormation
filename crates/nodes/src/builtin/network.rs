use super::{descriptor, is_public};
use crate::{
    BuiltinOptions, MAIN, Node, NodeContext, NodeDescriptor, NodeError, NodeResult, PortItems,
};
use async_trait::async_trait;
use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use tokio::{
    net::{TcpStream, lookup_host},
    sync::Semaphore,
    time::{Instant, timeout},
};
use url::Url;
use wormation_expr::{is_template, render};

mod dns;
mod ping;
mod registration;
#[cfg(test)]
mod tests;
mod tls;

const MAX: usize = 65536;
const DENIED: &str = "network destination denied by worker policy";
const LIMIT: &str = "network reply exceeds 64 KiB";
const PROVIDER: &str = "network provider failed";
static CHECKS: Semaphore = Semaphore::const_new(8);
type Observation = Result<(&'static str, Value), &'static str>;

#[derive(Debug, Clone, Copy, PartialEq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Public,
    #[default]
    Allowlist,
    Disabled,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkPolicy {
    #[serde(default)]
    mode: Mode,
    resolver: Option<SocketAddr>,
    #[serde(default)]
    targets: Vec<Grant>,
}

// Only an unset policy defaults to public. Legacy JSON is an allowlist.
impl Default for NetworkPolicy {
    fn default() -> Self {
        Self {
            mode: Mode::Public,
            resolver: None,
            targets: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    #[serde(skip)]
    implicit: bool,
    host: String,
    operation: Operation,
    port: Option<u16>,
    #[serde(default)]
    addresses: Vec<IpAddr>,
    rdap: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Operation {
    Ping,
    Dns,
    Rdap,
    Tls,
    Tcp,
}

impl NetworkPolicy {
    pub fn from_env() -> Result<Self, &'static str> {
        let value = match std::env::var("WORMATION_NETWORK_POLICY") {
            Ok(value) => value,
            Err(std::env::VarError::NotPresent) => return Ok(Self::default()),
            Err(_) => return Err("invalid WORMATION_NETWORK_POLICY"),
        };
        Self::parse(&value)
    }

    fn parse(value: &str) -> Result<Self, &'static str> {
        if value.trim().is_empty() {
            return Ok(Self::default());
        }
        let policy: Self =
            serde_json::from_str(value).map_err(|_| "invalid WORMATION_NETWORK_POLICY")?;
        for g in &policy.targets {
            validate(&g.host, g.operation)?;
            if matches!(g.operation, Operation::Tls | Operation::Tcp) != g.port.is_some()
                || g.port == Some(0)
            {
                return Err("invalid approved service port");
            }
            if g.operation == Operation::Rdap {
                rdap_url(g)?;
            }
        }
        Ok(policy)
    }

    fn grant(&self, host: String, c: &Check<'_>) -> Result<Grant, &'static str> {
        if self.mode == Mode::Disabled {
            return Err("network diagnostics disabled on worker");
        }
        if let Some(g) = self
            .targets
            .iter()
            .find(|g| g.operation == c.op && g.port == c.port && g.host.eq_ignore_ascii_case(&host))
        {
            return Ok(g.clone());
        }
        if self.mode != Mode::Public {
            return Err(
                "network destination denied by worker policy: no matching host, operation and port",
            );
        }
        if let Ok(ip) = host.parse() {
            if !public_address(ip) {
                return Err(DENIED);
            }
        } else {
            let (_, suffix) = host.rsplit_once('.').ok_or(DENIED)?;
            if matches!(
                suffix.to_ascii_lowercase().as_str(),
                "local"
                    | "localhost"
                    | "internal"
                    | "lan"
                    | "home"
                    | "arpa"
                    | "test"
                    | "invalid"
                    | "onion"
            ) {
                return Err(DENIED);
            }
        }
        Ok(Grant {
            implicit: true,
            host,
            operation: c.op,
            port: c.port,
            addresses: vec![],
            rdap: None,
        })
    }
}

fn public_address(ip: IpAddr) -> bool {
    let ip = ip.to_canonical();
    is_public(ip)
        && match ip {
            IpAddr::V4(v) => !matches!(
                v.octets(),
                [240..=255, ..] | [192, 0, 0, _] | [192, 88, 99, _]
            ),
            IpAddr::V6(v) => {
                matches!(v.segments()[0], 0x2000..=0x3fff)
                    && !matches!(
                        v.segments(),
                        [0x2001, 0..=0x1ff | 0xdb8, ..] | [0x2002, ..] | [0x3fff, 0..=0xfff, ..]
                    )
            }
        }
}

fn rdap_url(g: &Grant) -> Result<Url, &'static str> {
    let mut url = Url::parse(g.rdap.as_deref().ok_or(DENIED)?).map_err(|_| DENIED)?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(DENIED);
    }
    url.path_segments_mut()
        .map_err(|_| DENIED)?
        .pop_if_empty()
        .extend(["domain", &g.host]);
    Ok(url)
}

fn validate(host: &str, op: Operation) -> Result<(), &'static str> {
    if host.parse::<IpAddr>().is_ok() {
        return if matches!(op, Operation::Ping | Operation::Tcp) {
            Ok(())
        } else {
            Err("enter a hostname, not an IP address")
        };
    }
    if host.len() > 253
        || host.split('.').any(|s| {
            s.is_empty()
                || s.len() > 63
                || s.starts_with('-')
                || s.ends_with('-')
                || !s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
        || !host
            .rsplit('.')
            .next()
            .is_some_and(|s| s.bytes().any(|b| b.is_ascii_alphabetic()))
        || !matches!(url::Host::parse(host), Ok(url::Host::Domain(_)))
        || (op == Operation::Rdap && !host.contains('.'))
    {
        return Err("enter a single hostname or domain without URL or port");
    }
    Ok(())
}

struct Check<'a> {
    op: Operation,
    target: &'a str,
    port: Option<u16>,
    seconds: u64,
    warning: i64,
    record: &'a str,
}

impl<'a> Check<'a> {
    fn parse(cfg: &'a Value) -> Result<Self, &'static str> {
        let op = serde_json::from_value(cfg.get("operation").cloned().unwrap_or(json!("dns")))
            .map_err(|_| "invalid network operation")?;
        let number = |key: &str, default: u64, min: u64, max: u64| {
            cfg.get(key)
                .map_or(Some(default), Value::as_u64)
                .filter(|n| (min..=max).contains(n))
                .ok_or("invalid network port, timeout or warning days")
        };
        let target = cfg["target"].as_str().ok_or("enter a network target")?;
        if !is_template(target) {
            validate(target, op)?
        }
        let port = match op {
            Operation::Tls => Some(number("port", 443, 1, 65535)? as u16),
            Operation::Tcp => Some(number("port", 0, 1, 65535)? as u16),
            _ => None,
        };
        let record = cfg
            .get("recordType")
            .map_or("A", |v| v.as_str().unwrap_or(""));
        if op == Operation::Dns {
            dns::kind(record)?;
        }
        Ok(Self {
            op,
            target,
            port,
            seconds: number("timeout", 5, 1, 15)?,
            warning: if op == Operation::Tls {
                number("warningDays", 30, 0, 365)? as i64
            } else {
                0
            },
            record,
        })
    }
    fn negative(&self, status: &'static str) -> Observation {
        let details = match self.op {
            Operation::Tcp => json!({"open":if status=="refused"{Some(false)}else{None}}),
            Operation::Ping => json!({"reachable":false,"rttMs":null}),
            Operation::Tls => {
                json!({"valid":if status=="invalid_certificate"{Some(false)}else{None},"issuer":null,"notBefore":null,"notAfter":null,"daysRemaining":null,"expiresSoon":null})
            }
            Operation::Dns => json!({"recordType":self.record,"records":[]}),
            Operation::Rdap => Value::Null,
        };
        Ok((status, details))
    }
}

#[cfg(test)]
type TestConnect =
    fn(SocketAddr) -> futures_util::future::BoxFuture<'static, std::io::Result<TcpStream>>;

pub(super) struct Diagnostics {
    #[cfg(test)]
    connect_override: Option<TestConnect>,
    policy: NetworkPolicy,
    restrict: bool,
    roots: tokio::sync::OnceCell<Arc<rustls::ClientConfig>>,
}

impl Diagnostics {
    async fn trust(&self) -> Result<Arc<rustls::ClientConfig>, &'static str> {
        self.roots
            .get_or_try_init(|| async {
                tokio::task::spawn_blocking(tls::config)
                    .await
                    .map_err(|_| PROVIDER)
            })
            .await
            .cloned()
    }
    pub(super) fn new(options: &BuiltinOptions) -> Self {
        Self {
            #[cfg(test)]
            connect_override: None,
            policy: options.network.clone(),
            restrict: options.http.deny_private_networks,
            roots: Default::default(),
        }
    }
    fn endpoint(
        &self,
        g: &Grant,
        addresses: impl Iterator<Item = SocketAddr>,
    ) -> Result<Option<SocketAddr>, &'static str> {
        let mut first = None;
        for addr in addresses {
            if ((self.restrict || g.implicit) && !public_address(addr.ip()))
                || (!g.addresses.is_empty() && !g.addresses.contains(&addr.ip()))
            {
                return Err(DENIED);
            }
            first.get_or_insert(addr);
        }
        Ok(first)
    }
    async fn connect(&self, addr: SocketAddr) -> std::io::Result<TcpStream> {
        #[cfg(test)]
        if let Some(connect) = self.connect_override {
            return connect(addr).await;
        }
        TcpStream::connect(addr).await
    }

    async fn observe(&self, c: &Check<'_>, g: &Grant) -> Observation {
        if c.op == Operation::Dns {
            return dns::lookup(
                c,
                g,
                self.policy
                    .resolver
                    .or_else(|| {
                        (self.policy.mode == Mode::Public)
                            .then(|| SocketAddr::from(([1, 1, 1, 1], 53)))
                    })
                    .ok_or("configure a DNS resolver on the worker")?,
            )
            .await;
        }
        if c.op == Operation::Rdap {
            return registration::lookup(self, g).await;
        }
        // Avoid appending the worker's DNS search domains to public names.
        let name = if g.implicit && g.host.parse::<IpAddr>().is_err() {
            format!("{}.", g.host)
        } else {
            g.host.clone()
        };
        let Ok(resolved) = lookup_host((name.as_str(), c.port.unwrap_or(0))).await else {
            return c.negative("unreachable");
        };
        let Some(addr) = self.endpoint(g, resolved)? else {
            return c.negative("unreachable");
        };
        if c.op == Operation::Ping {
            return ping::echo(c, addr).await;
        }
        let stream = match self.connect(addr).await {
            Ok(stream) => stream,
            Err(error) => {
                return c.negative(match error.kind() {
                    std::io::ErrorKind::ConnectionRefused => "refused",
                    std::io::ErrorKind::TimedOut => "timeout",
                    _ => "unreachable",
                });
            }
        };
        if c.op == Operation::Tcp {
            return Ok(("success", json!({"open":true})));
        }
        tls::check(c, &g.host, stream, self.trust().await?).await
    }
    async fn run(&self, c: &Check<'_>, g: &Grant) -> Observation {
        let _slot = CHECKS.acquire().await.map_err(|_| PROVIDER)?;
        match timeout(Duration::from_secs(c.seconds), self.observe(c, g)).await {
            Ok(result) => result,
            Err(_) => c.negative("timeout"),
        }
    }
}

#[async_trait]
impl Node for Diagnostics {
    fn descriptor(&self) -> NodeDescriptor {
        let records =
            ["A", "AAAA", "CNAME", "MX", "NS", "TXT"].map(|v| json!({"value":v,"label":v}));
        let operations = [
            ("dns", "DNS lookup"),
            ("ping", "Ping"),
            ("rdap", "WHOIS / domain registration"),
            ("tls", "SSL/TLS check"),
            ("tcp", "Is port open?"),
        ]
        .map(|(value, label)| json!({"value":value,"label":label}));
        descriptor(
            "core.network",
            "Network Diagnostics",
            "Network",
            "Check one approved domain or service from the worker.",
            "network",
            json!({"fields":[
                {"name":"operation","label":"Operation","type":"select","options":operations,"default":"dns","runtimeExpression":false},
                {"name":"target","label":"Target","type":"string","expression":true,"runtimeExpression":false,"required":true},
                {"name":"recordType","label":"Record type","type":"select","options":records,"default":"A","showIf":{"operation":["dns"]},"runtimeExpression":false},
                {"name":"port","label":"Port","type":"number","required":true,"showIf":{"operation":["tls","tcp"]},"runtimeExpression":false},
                {"name":"warningDays","label":"Expiry warning days","type":"number","default":30,"showIf":{"operation":["tls"]},"runtimeExpression":false},
                {"name":"timeout","label":"Timeout (seconds)","type":"number","default":5,"runtimeExpression":false}
            ]}),
        )
    }
    fn allows_automatic_retry(&self) -> bool {
        false
    }
    fn check_config(&self, cfg: &Value) -> Result<(), String> {
        Check::parse(cfg).map(|_| ()).map_err(str::to_owned)
    }
    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let mut items = ctx.take_main();
        if items.len() > 10 {
            return Err(NodeError::Execution(
                "network checks accept at most 10 inputs".into(),
            ));
        }
        let c = Check::parse(ctx.config).map_err(|s| NodeError::Config(s.into()))?;
        let scope = ctx.scope();
        let error = |s: &str| NodeError::Execution(s.into());
        // Validate the entire batch before performing the first lookup.
        let mut grants = Vec::new();
        for (i, item) in items.iter().enumerate() {
            let Value::String(host) = render(c.target, &scope.item(item, &items, i))
                .map_err(|_| error("invalid network target expression"))?
            else {
                return Err(error("network target must be text"));
            };
            validate(&host, c.op).map_err(error)?;
            grants.push(self.policy.grant(host, &c).map_err(error)?);
        }
        let mut sources = ctx.output_sources();
        for (i, (item, g)) in items.iter_mut().zip(grants).enumerate() {
            let start = Instant::now();
            let at = Utc::now();
            let (status, details) = tokio::select! {
                biased;
                _=ctx.cancellation.cancelled()=>return Err(error("network check cancelled")),
                result=self.run(&c,&g)=>result.map_err(error)?,
            };
            item["operation"] = ctx.config.get("operation").cloned().unwrap_or(json!("dns"));
            item["target"] = json!(g.host);
            item["ok"] = json!(status == "success");
            item["status"] = json!(status);
            item["checkedAt"] = json!(at);
            item["durationMs"] = json!(start.elapsed().as_millis() as u64);
            item["details"] = details;
            sources.record(MAIN, (0, i), None);
        }
        ctx.record_sources(sources);
        Ok(NodeResult::Output(PortItems::from([(MAIN.into(), items)])))
    }
}
