//! HTTP Request: single requests and opt-in pagination.

use std::io::{self, Write};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::{StreamExt, stream};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use wormation_credentials::Resolved;
use wormation_expr::{Scope, render_string};
use zeroize::Zeroizing;

use super::{descriptor, http_auth};
use crate::util::{KeyValue, config, schema};
use crate::{
    CredentialField, MAIN, Node, NodeContext, NodeDescriptor, NodeError, NodeResult, PortItems,
    binary::BinaryStore,
};

pub(crate) mod cache;
mod file;
mod pagination;

/// Responses above this size fail the item instead of exhausting memory.
const MAX_RESPONSE_BYTES: usize = 10 * 1024 * 1024;
const MAX_ITEMS: usize = 100_000;

/// Count serialized output without a second copy, including escaping and redaction.
struct OutputBudget {
    remaining: usize,
    message: &'static str,
}

impl OutputBudget {
    fn charge(&mut self, value: &Value, comma: bool) -> Result<(), String> {
        if comma {
            self.write_all(b",").map_err(|error| error.to_string())?;
        }
        serde_json::to_writer(self, value).map_err(|error| error.to_string())
    }
}

impl Write for OutputBudget {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.remaining = self
            .remaining
            .checked_sub(bytes.len())
            .ok_or_else(|| io::Error::other(self.message))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// How much of an error body is quoted in the error message.
const ERROR_BODY_PREVIEW: usize = 500;
const CREDENTIAL_FIELD: CredentialField = CredentialField {
    field: "credential",
    types: http_auth::HTTP_CREDENTIALS,
    required: false,
};

#[derive(Debug, Clone, Default)]
pub struct HttpOptions {
    /// Refuse to connect to loopback, private, link-local and similar
    /// addresses (SSRF protection).
    pub deny_private_networks: bool,
}

impl HttpOptions {
    fn client_builder(&self) -> reqwest::ClientBuilder {
        let builder =
            reqwest::Client::builder().user_agent(concat!("wormation/", env!("CARGO_PKG_VERSION")));
        if self.deny_private_networks {
            builder.dns_resolver(Arc::new(PublicOnlyResolver(Vec::new())))
        } else {
            builder
        }
    }

    pub fn authenticated_client(&self) -> reqwest::Client {
        self.client_builder()
            .no_proxy()
            .retry(reqwest::retry::never())
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("static authenticated HTTP client config")
    }

    /// For responses that stay open. TCP keepalive notices a peer that is gone.
    pub fn streaming_client(&self) -> reqwest::Client {
        self.client_builder()
            .no_proxy()
            .no_gzip()
            .http1_only()
            .pool_max_idle_per_host(0)
            .connect_timeout(Duration::from_secs(15))
            .tcp_keepalive(Duration::from_secs(30))
            .tcp_keepalive_interval(Duration::from_secs(10))
            .tcp_keepalive_retries(3)
            .retry(reqwest::retry::never())
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("static streaming HTTP client config")
    }

    pub fn allows(&self, url: &reqwest::Url) -> bool {
        if !matches!(url.scheme(), "http" | "https") {
            return false;
        }
        let address = url
            .host_str()
            .and_then(|host| host.trim_matches(['[', ']']).parse::<IpAddr>().ok());
        !self.deny_private_networks || address.is_none_or(is_public)
    }
}

#[derive(Clone)]
pub struct HttpRequest {
    body_by_default: bool,
    client: reqwest::Client,
    authenticated_client: reqwest::Client,
    options: HttpOptions,
    binary: Option<Arc<dyn BinaryStore>>,
}

impl HttpRequest {
    pub fn new(options: &HttpOptions, binary: Option<Arc<dyn BinaryStore>>) -> Self {
        Self {
            body_by_default: false,
            client: options
                .client_builder()
                .redirect(reqwest::redirect::Policy::limited(5))
                .build()
                .expect("static HTTP client config"),
            authenticated_client: options.authenticated_client(),
            options: options.clone(),
            binary,
        }
    }

    pub(super) fn v2(mut self) -> Self {
        self.body_by_default = true;
        self
    }

    fn body_only(&self, config: &Value) -> Result<bool, String> {
        if !self.body_by_default {
            return Ok(false);
        }
        match config.get("useRawData") {
            None => Ok(true),
            Some(Value::Bool(raw)) => Ok(!raw),
            _ => Err("Raw data (full response) must be a boolean".into()),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Config {
    #[serde(skip)]
    body_only: bool,
    #[serde(default)]
    batching: Batching,
    batch_size: Option<usize>,
    batch_pause_ms: Option<u64>,
    batch_concurrency: Option<usize>,
    #[serde(default)]
    auth_mode: AuthMode,
    #[serde(default)]
    credential: String,
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    url: String,
    /// Optional segments appended after evaluating and escaping each separately.
    #[serde(default)]
    path_segments: Vec<String>,
    /// Optional slash-separated tail for connectors exposing nested file paths.
    path_tail: Option<String>,
    #[serde(default)]
    query: Vec<KeyValue>,
    #[serde(default)]
    headers: Vec<KeyValue>,
    #[serde(default)]
    body_type: BodyType,
    #[serde(default)]
    body: String,
    #[serde(default)]
    binary_id: Option<String>,
    #[serde(default)]
    body_fields: Vec<KeyValue>,
    #[serde(default)]
    content_type: String,
    #[serde(default)]
    timeout_secs: Option<u64>,
    #[serde(default)]
    response_format: ResponseFormat,
    /// Fail on non-2xx responses (default) instead of returning them.
    #[serde(default)]
    fail_on_error: Option<bool>,
    #[serde(flatten)]
    pagination: pagination::Config,
}

#[derive(Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
enum AuthMode {
    #[default]
    None,
    Credential,
}

#[derive(Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Batching {
    #[default]
    Off,
    Sequential,
    Parallel,
}

struct Schedule {
    size: usize,
    pause: Duration,
    concurrency: usize,
}

impl Schedule {
    async fn before_batch(&self, batch: usize, ctx: &NodeContext<'_>) -> Result<(), NodeError> {
        if batch > 0 && !self.pause.is_zero() {
            tokio::select! {
                biased;
                _ = ctx.cancellation.cancelled() => return Err(NodeError::Execution("HTTP batching cancelled".into())),
                _ = tokio::time::sleep(self.pause) => {}
            }
        }
        Ok(())
    }
}

impl Config {
    fn schedule(&self, count: usize) -> Result<Schedule, NodeError> {
        if self.batching == Batching::Off {
            return Ok(Schedule {
                size: count.max(1),
                pause: Duration::ZERO,
                concurrency: 1,
            });
        }
        let size = self.batch_size.unwrap_or(1);
        let pause = self.batch_pause_ms.unwrap_or(1000);
        if !(1..=1000).contains(&size) || pause > 5000 {
            return Err(NodeError::Config(
                "Use 1–1,000 items per batch and a pause of 0–5,000 ms.".into(),
            ));
        }
        if pause.saturating_mul((count.saturating_sub(1) / size) as u64) > 30_000 {
            return Err(NodeError::Config(
                "Total batch pauses exceed 30 seconds. Use Execute Flow with a Wait step.".into(),
            ));
        }
        let concurrency = if self.batching == Batching::Parallel {
            if self.pagination.paginate || self.uses_binary() {
                return Err(NodeError::Config(
                    "Use sequential batching for pagination or binary transfers.".into(),
                ));
            }
            let limit = self.batch_concurrency.unwrap_or(5);
            if !(1..=16).contains(&limit) {
                return Err(NodeError::Config("Use 1–16 parallel requests.".into()));
            }
            limit.min(size)
        } else {
            1
        };
        Ok(Schedule {
            size,
            pause: Duration::from_millis(pause),
            concurrency,
        })
    }
}

#[derive(Debug, Default, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
enum BodyType {
    #[default]
    None,
    Json,
    Form,
    Raw,
    Binary,
}

#[derive(Debug, Default, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
enum ResponseFormat {
    #[default]
    Auto,
    Json,
    Text,
    Binary,
}

impl Config {
    fn uses_binary(&self) -> bool {
        matches!(self.body_type, BodyType::Binary)
            || matches!(self.response_format, ResponseFormat::Binary)
    }
}

#[async_trait]
impl Node for HttpRequest {
    async fn allows_cached_output(&self, config: &Value) -> bool {
        let Some(raw) = config["url"].as_str() else {
            return false;
        };
        // A runtime binding could replace the authority completely. Inline
        // path/query templates are safe after a fixed authority delimiter.
        if crate::has_parameter_expressions(config)
            || raw.split_once("{{").is_some_and(|(prefix, _)| {
                !prefix.split_once("://").is_some_and(|(_, rest)| {
                    !rest.starts_with(['/', '\\']) && rest.contains(['/', '?', '#'])
                })
            })
            || config["responseFormat"] == "binary"
            || config["bodyType"] == "binary"
        {
            return false;
        }
        let Ok(url) = reqwest::Url::parse(raw) else {
            return false;
        };
        self.options.allows(&url)
            && (!self.options.deny_private_networks
                || cache::Lookup::authorize_url(&url).await.is_ok())
    }

    fn descriptor(&self) -> NodeDescriptor {
        let body = &["json", "raw"];
        let mut fields = vec![
            schema::select(
                "method",
                "Method",
                &[
                    ("GET", "GET"),
                    ("POST", "POST"),
                    ("PUT", "PUT"),
                    ("PATCH", "PATCH"),
                    ("DELETE", "DELETE"),
                    ("HEAD", "HEAD"),
                ],
                "GET",
            ),
            schema::with(
                schema::with(
                    schema::field("url", "URL", "string"),
                    "expression",
                    json!(true),
                ),
                "placeholder",
                json!("https://api.example.com/items/{{ $json.id }}"),
            ),
            schema::select(
                "authMode",
                "Authentication",
                &[("none", "None"), ("credential", "Credential")],
                "none",
            ),
            schema::show_if(
                schema::field("credential", "Credential", "credential"),
                "authMode",
                &["credential"],
            ),
            schema::with(
                schema::field("query", "Query parameters", "keyValue"),
                "templateKeyValues",
                json!(true),
            ),
            schema::with(
                schema::field("headers", "Headers", "keyValue"),
                "templateKeyValues",
                json!(true),
            ),
            schema::select(
                "bodyType",
                "Body",
                &[
                    ("none", "None"),
                    ("json", "JSON"),
                    ("form", "Form (urlencoded)"),
                    ("raw", "Raw"),
                    ("binary", "Binary reference"),
                ],
                "none",
            ),
            schema::show_if(
                schema::with(
                    schema::with(
                        schema::field("binaryId", "Binary object ID", "string"),
                        "expression",
                        json!(true),
                    ),
                    "default",
                    json!(file::DEFAULT_REFERENCE),
                ),
                "bodyType",
                &["binary"],
            ),
            schema::show_if(
                schema::with(
                    schema::field("body", "Body content", "code"),
                    "expression",
                    json!(true),
                ),
                "bodyType",
                body,
            ),
            schema::show_if(
                schema::field("bodyFields", "Form fields", "keyValue"),
                "bodyType",
                &["form"],
            ),
            schema::show_if(
                schema::with(
                    schema::field("contentType", "Content type", "string"),
                    "placeholder",
                    json!("text/plain"),
                ),
                "bodyType",
                &["raw", "binary"],
            ),
            schema::show_if(
                schema::select(
                    "responseFormat",
                    "Response format",
                    &[
                        ("auto", "Auto-detect"),
                        ("json", "JSON"),
                        ("text", "Text"),
                        ("binary", "Binary reference"),
                    ],
                    "auto",
                ),
                "paginate",
                &["false"],
            ),
            schema::with(
                schema::field("timeoutSecs", "Timeout (seconds)", "number"),
                "default",
                json!(30),
            ),
            schema::show_if(
                schema::with(
                    schema::field("failOnError", "Fail on non-2xx status", "boolean"),
                    "default",
                    json!(true),
                ),
                "paginate",
                &["false"],
            ),
        ];
        if self.body_by_default {
            fields.push(json!({
                "name":"useRawData", "label":"Raw data (full response)", "type":"boolean",
                "widget":"checkbox", "default":false, "runtimeExpression":false,
                "description":"Include status, headers and body in one item per request. Leave unchecked to return the parsed body and split top-level arrays into items. Binary downloads always include metadata."
            }));
        }
        fields.extend(pagination::fields());
        fields.push(schema::select(
            "batching",
            "Batching",
            &[
                ("off", "Off"),
                ("sequential", "Sequential"),
                ("parallel", "Parallel"),
            ],
            "off",
        ));
        for (name, label, default, modes) in [
            (
                "batchSize",
                "Items per batch (1–1,000)",
                1,
                &["sequential", "parallel"][..],
            ),
            (
                "batchConcurrency",
                "Max parallel requests (1–16)",
                5,
                &["parallel"][..],
            ),
            (
                "batchPauseMs",
                "Pause between batches (0–5,000 ms)",
                1000,
                &["sequential", "parallel"][..],
            ),
        ] {
            fields.push(schema::show_if(
                schema::with(
                    schema::field(name, label, "number"),
                    "default",
                    json!(default),
                ),
                "batching",
                modes,
            ));
        }
        let mut node = descriptor(
            "core.http",
            "HTTP Request",
            "Network",
            "Sends HTTP requests sequentially or in bounded parallel batches, with optional pauses. Pagination and binary transfers require sequential execution.",
            "globe",
            schema::form(fields),
        );
        node.credentials = &[CREDENTIAL_FIELD];
        node
    }

    fn check_config(&self, value: &Value) -> Result<(), String> {
        self.body_only(value)?;
        if value.get("batching").is_some() {
            config::<Config>(value)
                .and_then(|cfg| cfg.schedule(0))
                .map_err(|error| error.to_string())?;
        }
        if value["paginate"] == true {
            let cfg: Config = config(value).map_err(|error| error.to_string())?;
            cfg.pagination
                .validate(&cfg)
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    fn check_editor_config(&self, config: &Value) -> Result<(), String> {
        if !config["$expressions"]["url"].is_null() {
            return Ok(());
        }
        let url = config["url"].as_str().unwrap_or_default().trim();
        if url.contains("{{") {
            let mut syntax = Ok(());
            wormation_expr::map_templates(url, |body| {
                if syntax.is_ok() {
                    syntax = wormation_expr::check_syntax(body);
                }
                String::new()
            })
            .map_err(|error| error.to_string())?;
            return syntax.map_err(|error| format!("URL: {error}"));
        }
        if !reqwest::Url::parse(url).is_ok_and(|url| matches!(url.scheme(), "http" | "https")) {
            return Err("Enter a valid HTTP or HTTPS URL.".into());
        }
        Ok(())
    }

    fn credential_fields(&self, config: &Value) -> &'static [CredentialField] {
        if config.get("authMode").and_then(Value::as_str) == Some("credential") {
            &[CredentialField {
                required: true,
                ..CREDENTIAL_FIELD
            }]
        } else {
            &[]
        }
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let mut cfg: Config = config(ctx.config)?;
        cfg.body_only = self.body_only(ctx.config).map_err(NodeError::Config)?;
        cfg.pagination.validate(&cfg)?;
        let method: reqwest::Method = cfg
            .method
            .as_deref()
            .unwrap_or("GET")
            .to_ascii_uppercase()
            .parse()
            .map_err(|_| NodeError::Config("invalid method".into()))?;
        if cfg.url.trim().is_empty() {
            return Err(NodeError::Config("url is required".into()));
        }
        let file = if cfg.uses_binary() && !cfg.pagination.paginate {
            Some(file::Transfer::new(self, &ctx.run, &cfg)?)
        } else {
            None
        };
        let timeout = Duration::from_secs(cfg.timeout_secs.unwrap_or(30).clamp(1, 600));
        let credential = if cfg.auth_mode == AuthMode::Credential {
            let id = cfg
                .credential
                .parse()
                .map_err(|_| NodeError::Config("select a valid HTTP credential".into()))?;
            Some(
                ctx.credentials
                    .resolve(id)
                    .await
                    .map_err(|err| NodeError::Execution(err.to_string()))?,
            )
        } else {
            None
        };
        let items = ctx.take_main();
        let scope = ctx.scope();
        let schedule = cfg.schedule(items.len())?;
        let mut sources = ctx.output_sources();
        let budget = tokio::sync::Mutex::new(pagination::Budget::new(&cfg.pagination));
        let mut out = Vec::with_capacity(items.len());
        let mut output_budget = OutputBudget {
            remaining: 16 * 1024 * 1024 - 2, // array delimiters
            message: "HTTP Request body output exceeds 16 MiB",
        };
        let mut errors = Vec::new();
        for (batch, chunk) in items.chunks(schedule.size).enumerate() {
            schedule.before_batch(batch, &ctx).await?;
            let start = batch * schedule.size;
            let requests = stream::iter(start..start + chunk.len()).map(|i| {
                let item = &items[i];
                let s = scope.item(item, &items, i);
                let (cfg, method, file, credential, budget) =
                    (&cfg, method.clone(), &file, credential.as_ref(), &budget);
                async move {
                    let result = if cfg.pagination.paginate {
                        let mut budget = budget.lock().await;
                        match tokio::time::timeout(
                            timeout,
                            self.paginate(cfg, timeout, &s, credential, &mut budget),
                        )
                        .await
                        {
                            Ok(result) => result,
                            Err(_) => Err("HTTP pagination exceeded the request timeout".into()),
                        }
                    } else if let Some(file) = file {
                        match tokio::time::timeout(
                            timeout,
                            file.request(self, cfg, method, timeout, &s, credential),
                        )
                        .await
                        {
                            Ok(result) => result,
                            Err(_) => Err("HTTP file transfer exceeded the request timeout".into()),
                        }
                    } else {
                        self.request(cfg, method, timeout, &s, credential).await
                    };
                    (i, result)
                }
            });
            let mut pending = requests.buffered(schedule.concurrency);
            while let Some((i, result)) = tokio::select! {
                biased;
                _ = ctx.cancellation.cancelled() => return Err(NodeError::Execution("HTTP request cancelled".into())),
                next = pending.next() => next,
            } {
                match result {
                    Ok(result) if cfg.body_only => {
                        let rows = wormation_triggers::input::into_items(result);
                        if out.len().saturating_add(rows.len()) > MAX_ITEMS {
                            return Err(NodeError::Execution(
                                "HTTP Request is limited to 100,000 body items".into(),
                            ));
                        }
                        for row in rows {
                            output_budget
                                .charge(&row, !out.is_empty())
                                .map_err(NodeError::Execution)?;
                            sources.record(MAIN, (0, i), None);
                            out.push(row);
                        }
                    }
                    Ok(result) => {
                        sources.record(MAIN, (0, i), None);
                        out.push(result);
                    }
                    Err(error) => {
                        let error = match &credential {
                            Some(auth) => auth.secrets.redact(&error),
                            None => error,
                        };
                        ctx.item_error(&mut errors, i, &items[i], error)?;
                    }
                }
            }
        }
        ctx.record_sources(sources);
        Ok(NodeResult::with_errors(
            PortItems::from([(MAIN.into(), out)]),
            errors,
        ))
    }
}

impl HttpRequest {
    async fn request(
        &self,
        cfg: &Config,
        method: reqwest::Method,
        timeout: Duration,
        scope: &Scope<'_>,
        credential: Option<&Resolved>,
    ) -> Result<Value, String> {
        let request = self.build_request(cfg, method, timeout, scope, credential.is_some())?;
        let mut bytes_left = MAX_RESPONSE_BYTES;
        let response = self
            .fetch(cfg, request, credential, &mut bytes_left)
            .await?;
        Ok(response.output(credential, cfg.body_only))
    }

    fn client(&self, restricted: bool) -> &reqwest::Client {
        if restricted {
            &self.authenticated_client
        } else {
            &self.client
        }
    }

    fn build_request(
        &self,
        cfg: &Config,
        method: reqwest::Method,
        timeout: Duration,
        scope: &Scope<'_>,
        restricted: bool,
    ) -> Result<reqwest::Request, String> {
        let url = render_string(&cfg.url, scope).map_err(|e| e.to_string())?;
        let mut url = reqwest::Url::parse(url.trim()).map_err(|e| {
            if cfg.pagination.paginate {
                format!("invalid pagination URL: {e}")
            } else {
                format!("invalid URL `{url}`: {e}")
            }
        })?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(format!("unsupported URL scheme `{}`", url.scheme()));
        }
        if !self.options.allows(&url) {
            let host = url.host_str().unwrap_or("").trim_matches(['[', ']']);
            return Err(format!("requests to {host} are blocked (private network)"));
        }
        if (cfg.pagination.paginate || cfg.uses_binary())
            && (!url.username().is_empty() || url.password().is_some())
        {
            return Err(
                "HTTP pagination and file transfer URLs cannot include user information".into(),
            );
        }
        if !cfg.path_segments.is_empty() || cfg.path_tail.is_some() {
            let mut path = url
                .path_segments_mut()
                .map_err(|_| "base URL cannot contain path segments")?;
            path.pop_if_empty();
            for segment in &cfg.path_segments {
                let segment = render_string(segment, scope).map_err(|error| error.to_string())?;
                if segment.is_empty() || matches!(segment.as_str(), "." | "..") {
                    return Err("API path segments cannot be empty or dot segments".into());
                }
                path.push(&segment);
            }
            if let Some(tail) = &cfg.path_tail {
                let tail = render_string(tail, scope).map_err(|error| error.to_string())?;
                if tail.len() > 4096 || tail.split('/').count() > 64 {
                    return Err("relative API paths allow up to 4096 bytes and 64 segments".into());
                }
                for segment in tail.split('/') {
                    if matches!(segment, "" | "." | "..")
                        || segment.contains('\\')
                        || segment.chars().any(char::is_control)
                    {
                        return Err(
                            "API file paths must be relative and cannot contain traversal segments"
                                .into(),
                        );
                    }
                    path.push(segment);
                }
            }
        }

        let pairs = |list: &[KeyValue]| -> Result<Vec<(String, String)>, String> {
            list.iter()
                .filter(|kv| !kv.name.trim().is_empty())
                .map(|kv| {
                    Ok((
                        render_string(&kv.name, scope).map_err(|e| e.to_string())?,
                        render_string(&kv.value, scope).map_err(|e| e.to_string())?,
                    ))
                })
                .collect()
        };

        let mut req = self
            .client(restricted)
            .request(method, url)
            .timeout(timeout)
            .query(&pairs(&cfg.query)?);
        for (name, value) in pairs(&cfg.headers)? {
            req = req.header(name, value);
        }
        req = match cfg.body_type {
            BodyType::None | BodyType::Binary => req,
            BodyType::Json => {
                let text = render_string(&cfg.body, scope).map_err(|e| e.to_string())?;
                let body: Value = if text.trim().is_empty() {
                    Value::Null
                } else {
                    serde_json::from_str(&text)
                        .map_err(|e| format!("body is not valid JSON: {e}"))?
                };
                req.json(&body)
            }
            BodyType::Form => req.form(&pairs(&cfg.body_fields)?),
            BodyType::Raw => {
                let content_type = if cfg.content_type.trim().is_empty() {
                    "text/plain"
                } else {
                    cfg.content_type.trim()
                };
                req.header(reqwest::header::CONTENT_TYPE, content_type)
                    .body(render_string(&cfg.body, scope).map_err(|e| e.to_string())?)
            }
        };

        req.build().map_err(describe)
    }

    async fn fetch(
        &self,
        cfg: &Config,
        request: reqwest::Request,
        credential: Option<&Resolved>,
        bytes_left: &mut usize,
    ) -> Result<Response, String> {
        let paginated = cfg.pagination.paginate;
        let (resp, encoded) = self.send(cfg, request, credential).await?;
        Self::parse_response(cfg, resp, encoded, credential, bytes_left, paginated).await
    }

    async fn parse_response(
        cfg: &Config,
        mut resp: reqwest::Response,
        encoded: Option<Zeroizing<String>>,
        credential: Option<&Resolved>,
        bytes_left: &mut usize,
        paginated: bool,
    ) -> Result<Response, String> {
        let redactor = credential.map(|auth| {
            auth.secrets
                .redactor(&[encoded.as_deref().map_or("", String::as_str)])
        });
        let request_error = |error: reqwest::Error| {
            if let Some(redactor) = &redactor {
                redactor.redact(&describe(error.without_url()))
            } else if paginated || cfg.uses_binary() {
                describe(error.without_url())
            } else {
                describe(error)
            }
        };
        let status = resp.status();
        let headers = response_headers(&resp);
        let is_json_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.contains("json"));

        let mut bytes = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(request_error)? {
            let Some(remaining) = bytes_left.checked_sub(chunk.len()) else {
                *bytes_left = 0;
                return Err(if paginated {
                    "HTTP pagination exceeded the response byte budget".into()
                } else {
                    format!(
                        "response is larger than {} MiB",
                        MAX_RESPONSE_BYTES / 1024 / 1024
                    )
                });
            };
            *bytes_left = remaining;
            bytes.extend_from_slice(&chunk);
        }
        let text = || String::from_utf8_lossy(&bytes).into_owned();
        // Keep the existing parse/error order for one-request executions.
        if paginated && !status.is_success() {
            return Err(format!("pagination request failed with status {status}"));
        }
        let format = if paginated {
            ResponseFormat::Json
        } else {
            cfg.response_format
        };
        let body = match format {
            ResponseFormat::Text => Value::String(text()),
            ResponseFormat::Json if bytes.is_empty() => Value::Null,
            ResponseFormat::Json => serde_json::from_slice(&bytes)
                .map_err(|e| format!("response is not valid JSON: {e}"))?,
            ResponseFormat::Auto if is_json_type => {
                serde_json::from_slice(&bytes).unwrap_or_else(|_| Value::String(text()))
            }
            ResponseFormat::Auto => Value::String(text()),
            ResponseFormat::Binary => return Err("binary responses must be streamed".into()),
        };

        if cfg.fail_on_error.unwrap_or(true) && !status.is_success() {
            let message = text();
            let safe = redactor
                .as_ref()
                .map_or_else(|| message.clone(), |redactor| redactor.redact(&message));
            let preview: String = safe.chars().take(ERROR_BODY_PREVIEW).collect();
            return Err(format!("request failed with status {status}: {preview}"));
        }
        Ok(Response {
            status: status.as_u16(),
            headers,
            body,
            encoded,
        })
    }

    async fn send(
        &self,
        cfg: &Config,
        mut request: reqwest::Request,
        credential: Option<&Resolved>,
    ) -> Result<(reqwest::Response, Option<Zeroizing<String>>), String> {
        let encoded = credential
            .map(|auth| http_auth::apply(&mut request, auth))
            .transpose()?;
        let restricted = credential.is_some() || cfg.pagination.paginate || cfg.uses_binary();
        let response = wormation_observability::http_client::execute(
            self.client(restricted),
            request,
            restricted,
        )
        .await
        .map_err(|error| {
            if restricted {
                describe(error.without_url())
            } else {
                describe(error)
            }
        })
        .map_err(|error| match credential {
            Some(auth) => auth
                .secrets
                .redactor(&[encoded.as_deref().map_or("", String::as_str)])
                .redact(&error),
            None => error,
        })?;
        Ok((response, encoded))
    }
}

pub fn download_metadata(
    response: &reqwest::Response,
    credential: Option<&Resolved>,
    encoded: &str,
) -> Result<Value, String> {
    let status = response.status();
    if !status.is_success() || status == reqwest::StatusCode::PARTIAL_CONTENT {
        return Err(format!("file download failed with status {status}"));
    }
    let metadata = json!({"status": status.as_u16(), "headers": response_headers(response)});
    Ok(match credential {
        Some(auth) => http_auth::redact_json(&auth.secrets.redactor(&[encoded]), metadata),
        None => metadata,
    })
}

fn response_headers(response: &reqwest::Response) -> Map<String, Value> {
    let mut headers = Map::<String, Value>::new();
    for (name, value) in response.headers() {
        let value = String::from_utf8_lossy(value.as_bytes()).into_owned();
        headers
            .entry(name.as_str())
            .and_modify(|existing| {
                if let Value::String(text) = existing {
                    text.push_str(", ");
                    text.push_str(&value);
                }
            })
            .or_insert(Value::String(value));
    }
    headers
}

struct Response {
    status: u16,
    headers: Map<String, Value>,
    body: Value,
    encoded: Option<Zeroizing<String>>,
}

impl Response {
    fn output(self, credential: Option<&Resolved>, body_only: bool) -> Value {
        let output = if body_only {
            self.body
        } else {
            Value::Object(Map::from_iter([
                ("status".into(), Value::from(self.status)),
                ("headers".into(), Value::Object(self.headers)),
                ("body".into(), self.body),
            ]))
        };
        match credential.map(|auth| {
            auth.secrets
                .redactor(&[self.encoded.as_deref().map_or("", String::as_str)])
        }) {
            Some(redactor) => http_auth::redact_json(&redactor, output),
            None => output,
        }
    }
}

/// Error text including the cause chain (reqwest's own message is terse).
fn describe(err: reqwest::Error) -> String {
    let mut msg = err.to_string();
    let mut source = std::error::Error::source(&err);
    while let Some(cause) = source {
        msg.push_str(": ");
        msg.push_str(&cause.to_string());
        source = cause.source();
    }
    msg
}

/// An empty list retains the ordinary public-only policy.
struct PublicOnlyResolver(Vec<ipnet::IpNet>);

fn plugin_ranges(values: &[String]) -> Result<Vec<ipnet::IpNet>, &'static str> {
    use ipnet::IpNet;
    if !(1..=32).contains(&values.len()) {
        return Err("Enter between 1 and 32 addresses or networks.");
    }
    let mut ranges = Vec::new();
    for value in values {
        let value = value.trim();
        let net = value
            .parse::<IpNet>()
            .or_else(|_| value.parse::<IpAddr>().map(IpNet::from))
            .map_err(|_| "Enter a valid IP address or CIDR network.")?;
        if net.network() != net.addr() {
            return Err("Use the network address for a CIDR range (host bits must be zero).");
        }
        let valid = match net {
            IpNet::V4(v) => v.network().is_private() && v.broadcast().is_private(),
            IpNet::V6(v) => v.prefix_len() >= 7 && v.network().is_unique_local(),
        };
        if !valid || !plugin_address(net.addr(), &[net]) {
            return Err("Only private IPv4 and unique-local IPv6 ranges are allowed.");
        }
        if ranges.contains(&net) {
            return Err("Remove duplicate addresses or networks.");
        }
        ranges.push(net);
    }
    Ok(ranges)
}

fn plugin_address(ip: IpAddr, ranges: &[ipnet::IpNet]) -> bool {
    let ip = ip.to_canonical();
    if ip == IpAddr::from([0xfd00, 0xec2, 0, 0, 0, 0, 0, 0x254]) {
        return false;
    }
    is_public(ip) || ranges.iter().any(|net| net.contains(&ip))
}

#[derive(Debug, thiserror::Error)]
#[error("destination blocked by network policy")]
struct BlockedDestination;

impl HttpOptions {
    pub fn normalize_plugin_range(value: &str) -> Result<String, &'static str> {
        Ok(plugin_ranges(&[value.to_owned()])?[0].to_string())
    }

    /// Dedicated to a single already-authorized origin. No redirects, ambient
    /// proxies or connection reuse across policy snapshots.
    pub fn plugin_client(url: &reqwest::Url, ranges: &[String]) -> Result<reqwest::Client, String> {
        let ranges = plugin_ranges(ranges)?;
        if url.scheme() != "https"
            || url.port() == Some(0)
            || url.host_str().is_none_or(|h| {
                h.trim_matches(['[', ']'])
                    .parse()
                    .is_ok_and(|ip| !plugin_address(ip, &ranges))
            })
        {
            return Err(Self::plugin_blocked(Some(url)));
        }
        Self {
            deny_private_networks: true,
        }
        .client_builder()
        .dns_resolver(Arc::new(PublicOnlyResolver(ranges)))
        .no_proxy()
        .retry(reqwest::retry::never())
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "could not initialize plugin HTTP client".to_owned())
    }

    pub const PLUGIN_DENIAL: &'static str = "Network access blocked";

    pub fn plugin_blocked(url: Option<&reqwest::Url>) -> String {
        // Never echo a request path, query, userinfo or the worker's DNS answers.
        let host = url
            .and_then(reqwest::Url::host_str)
            .unwrap_or("this destination");
        format!(
            "{}: {host} resolves to a restricted IP range. Ask an installation administrator to check this tenant’s allowlist under Admin settings → Network access. Loopback, link-local and metadata addresses always stay blocked.",
            Self::PLUGIN_DENIAL
        )
    }

    /// Whether the network policy refused every address of the destination.
    pub fn is_blocked(error: &reqwest::Error) -> bool {
        let mut cause = std::error::Error::source(error);
        while let Some(err) = cause {
            if err.is::<BlockedDestination>() {
                return true;
            }
            cause = err.source();
        }
        false
    }

    pub fn plugin_error(error: reqwest::Error) -> String {
        if Self::is_blocked(&error) {
            return Self::plugin_blocked(error.url());
        }
        "plugin HTTP request failed".into()
    }
}

impl Resolve for PublicOnlyResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let ranges = self.0.clone();
        Box::pin(async move {
            let host = name.as_str().to_owned();
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0))
                .await?
                .filter(|a| plugin_address(a.ip(), &ranges))
                .collect();
            if addrs.is_empty() {
                return Err(BlockedDestination.into());
            }
            Ok(Box::new(addrs.into_iter()) as Addrs)
        })
    }
}

pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_multicast()
                || a == 0
                || (a == 100 && (64..128).contains(&b)) // carrier-grade NAT
                || (a == 198 && (b == 18 || b == 19))) // benchmarking
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public(IpAddr::V4(v4));
            }
            let first = v6.segments()[0];
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (first & 0xfe00) == 0xfc00 // unique local
                || (first & 0xffc0) == 0xfe80) // link local
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn plugin_ranges_are_private_and_canonical() {
        let normalize = |items: &[&str]| {
            super::plugin_ranges(&items.iter().map(|s| s.to_string()).collect::<Vec<_>>())
                .map(|nets| nets.iter().map(ToString::to_string).collect::<Vec<_>>())
        };
        assert_eq!(
            normalize(&["192.168.110.26", "fd12::1"]).unwrap(),
            ["192.168.110.26/32", "fd12::1/128"]
        );
        for value in [
            "",
            "0.0.0.0/0",
            "127.0.0.1",
            "169.254.169.254",
            "10.0.0.0/7",
            "192.168.110.26/24",
            "172.16.0.0/11",
            "::ffff:192.168.110.26",
            "fd00:ec2::254",
            "fe80::/10",
            "fc00::/6",
            "224.0.0.1",
            "::1",
            "8.8.8.8",
        ] {
            assert!(normalize(&[value]).is_err(), "{value}");
        }
        assert!(normalize(&[]).is_err());
        assert!(normalize(&["10.1.1.1", "10.1.1.1/32"]).is_err());
    }

    #[test]
    fn plugin_dns_filters_each_answer_and_rechecks_after_address_changes() {
        let ranges = super::plugin_ranges(&[
            "192.168.110.26".into(),
            "172.16.0.0/12".into(),
            "fc00::/7".into(),
        ])
        .unwrap();
        let allowed = |s: &str| super::plugin_address(s.parse().unwrap(), &ranges);
        for ip in [
            "192.168.110.26",
            "::ffff:192.168.110.26",
            "172.16.0.0",
            "172.31.255.255",
            "172.32.0.0", // public; exceptions do not narrow ordinary access
            "fd12::1",
            "8.8.8.8",
        ] {
            assert!(allowed(ip), "{ip}");
        }
        for ip in [
            "192.168.110.27",
            "::ffff:192.168.110.27",
            "192.168.110.25",
            "fd00:ec2::254",
            "::ffff:169.254.169.254",
            "::1",
            "fe80::1",
        ] {
            assert!(!allowed(ip), "{ip}");
        }
        assert!(!super::plugin_address(
            "192.168.110.26".parse().unwrap(),
            &[]
        ));
    }

    #[tokio::test]
    async fn private_exception_does_not_authorize_localhost() {
        let url = reqwest::Url::parse("https://localhost/secret-path?token=hidden").unwrap();
        let client = super::HttpOptions::plugin_client(&url, &["10.0.0.0/8".into()]).unwrap();
        let err = client.get(url).send().await.unwrap_err();
        let message = super::HttpOptions::plugin_error(err);
        assert!(
            message.contains("localhost resolves to a restricted IP range"),
            "{message}"
        );
        assert!(message.contains("Admin settings → Network access"));
        assert!(!message.contains("secret-path") && !message.contains("hidden"));
    }

    use axum::Router;
    use axum::http::StatusCode;
    use axum::routing::{get, post};

    use super::*;
    use crate::builtin::test_support::{ctx, port};

    #[test]
    fn disabled_request_can_omit_its_required_credential_but_retains_references() {
        let registry = crate::Registry::with_builtins(&crate::BuiltinOptions::default());
        let mut flow: wormation_engine::FlowDefinition = serde_json::from_value(json!({
            "nodes": [{"id":"http","type":"core.http","config":{"authMode":"credential"}}],
        }))
        .unwrap();
        assert!(registry.credential_references(&flow).is_err());
        flow.nodes[0].disabled = true;
        assert!(registry.credential_references(&flow).unwrap().is_empty());

        flow.nodes[0].config["credential"] = json!("invalid");
        assert!(registry.credential_references(&flow).is_err());
        let id = uuid::Uuid::new_v4();
        flow.nodes[0].config["credential"] = json!(id);
        let references = registry.credential_references(&flow).unwrap();
        assert_eq!(references[0].id, id);
        assert_eq!(references[0].allowed_types, http_auth::HTTP_CREDENTIALS);
    }

    async fn server() -> String {
        let app = Router::new()
            .route(
                "/users/{id}",
                get(
                    |axum::extract::Path(id): axum::extract::Path<u32>| async move {
                        axum::Json(json!({ "id": id, "name": format!("user{id}") }))
                    },
                ),
            )
            .route("/echo", post(|body: String| async move { body }))
            .route(
                "/fail",
                get(|| async { (StatusCode::BAD_GATEWAY, "upstream down") }),
            )
            .route("/big", get(|| async { "x".repeat(MAX_RESPONSE_BYTES + 1) }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}")
    }

    fn node() -> HttpRequest {
        HttpRequest::new(&HttpOptions::default(), None)
    }

    #[tokio::test]
    async fn v2_emits_parsed_body_items_or_a_single_full_response() {
        let base = server().await;
        let http = node().v2();
        let gauge = json!({
            "timestamp":"2026-12-19T23:00:00+01:00", "value":125.0,
            "stateMnwMhw":"normal", "stateNswHsw":"normal"
        });
        for (body, expected) in [
            (gauge.clone(), json!([gauge])),
            (
                json!({"body":[1,2],"headers":{}, "status":7}),
                json!([{"body":[1,2],"headers":{}, "status":7}]),
            ),
            (
                json!([{"id":1},2,null,[3]]),
                json!([{"id":1},{"value":2},{"value":null},{"value":[3]}]),
            ),
            (json!([]), json!([])),
            (json!(null), json!([{}])),
            (json!(false), json!([{"value":false}])),
        ] {
            let mut cfg = json!({"method":"POST", "url":format!("{base}/echo"),
                "bodyType":"raw", "body":body.to_string(), "responseFormat":"json"});
            let run = async |config: &Value| {
                port(
                    http.execute(ctx(config, vec![json!({})])).await.unwrap(),
                    MAIN,
                )
            };
            assert_eq!(Value::Array(run(&cfg).await), expected);
            cfg["useRawData"] = json!(true);
            let rows = run(&cfg).await;
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0]["body"], body);
            assert_eq!(rows[0]["status"], 200);
            assert!(rows[0]["headers"].is_object());
        }
        assert!(http.check_config(&json!({"useRawData":"false"})).is_err());
        let mut cfg = json!({"url":format!("{base}/fail")});
        assert!(http.execute(ctx(&cfg, vec![json!({})])).await.is_err());
        cfg["failOnError"] = json!(false);
        assert_eq!(
            port(
                http.execute(ctx(&cfg, vec![json!({})])).await.unwrap(),
                MAIN
            ),
            [json!({"value":"upstream down"})]
        );
    }

    #[test]
    fn body_output_budget_counts_escaped_values_and_separators() {
        let item = json!({"value":"\n"});
        let mut budget = OutputBudget {
            remaining: item.to_string().len() * 2 + 1,
            message: "limit",
        };
        budget.charge(&item, false).unwrap();
        budget.charge(&item, true).unwrap();
        assert_eq!(budget.remaining, 0);
        assert!(budget.charge(&item, true).is_err());
    }

    #[tokio::test]
    async fn bookmark_url_uses_named_output_without_sending_request() {
        let cfg: Config = serde_json::from_value(
            json!({"url":"https://bookmarks.example.test/api/bookmarks/{{ $('validateId').item.id }}/"}),
        )
        .unwrap();
        let rows = [json!({"id":999})];
        for (id, text) in [
            (json!(1484), "1484"),
            (json!(1543), "1543"),
            (json!(1543.7), "1543.7"),
            (json!("001543"), "001543"),
        ] {
            let outputs =
                std::collections::BTreeMap::from([("validateId".into(), vec![json!({"id":id})])]);
            let mut scope = Scope::bare("test", &Value::Null);
            scope.node_outputs = Some(&outputs);
            let req = node()
                .build_request(
                    &cfg,
                    reqwest::Method::GET,
                    Duration::from_secs(5),
                    &scope.item(&rows[0], &rows, 0),
                    false,
                )
                .unwrap();
            assert_eq!(
                req.url().as_str(),
                format!("https://bookmarks.example.test/api/bookmarks/{text}/")
            );
        }
    }

    #[tokio::test]
    async fn requests_per_item_with_templates() {
        let base = server().await;
        let config = json!({ "url": format!("{base}/users/{{{{ $json.id }}}}") });
        let out = node()
            .execute(ctx(&config, vec![json!({ "id": 1 }), json!({ "id": 2 })]))
            .await
            .unwrap();
        let items = port(out, "main");
        assert_eq!(items[1]["status"], 200);
        assert_eq!(items[1]["body"], json!({ "id": 2, "name": "user2" }));
    }

    #[tokio::test]
    async fn pair_templates_render_per_item_and_array_results_stay_literal() {
        let app = Router::new().route(
            "/",
            get(
                |uri: axum::http::Uri, headers: axum::http::HeaderMap| async move {
                    axum::Json(json!({
                        "query": uri.query(),
                        "static": headers["x-static"].to_str().unwrap(),
                        "eu": headers.get("x-region-eu").map(|v| v.to_str().unwrap()),
                        "us": headers.get("x-region-us").map(|v| v.to_str().unwrap()),
                    }))
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let inputs = vec![
            json!({"filter":"city","term":"A&B","region":"EU","id":42}),
            json!({"filter":"country","term":"DE","region":"US","id":7}),
        ];
        let cfg = json!({
            "url":url,
            "query":[{"name":"{{ $json.filter }}","value":"{{ $json.term }}"},
                {"name":"tag","value":"one"},{"name":"tag","value":""},{"name":" ","value":"ignored"}],
            "headers":[{"name":"X-Region-{{ $json.region }}","value":"order-{{ $json.id }}"},
                {"name":"X-Static","value":"always"}]
        });
        for http in [node(), node().v2()] {
            let descriptor = crate::parameters::describe(http.descriptor());
            let fields = descriptor.config_schema["fields"].as_array().unwrap();
            for name in ["query", "headers", "bodyFields"] {
                let field = fields.iter().find(|f| f["name"] == name).unwrap();
                assert_eq!(field["templateKeyValues"] == true, name != "bodyFields");
                assert_eq!(field["runtimeType"], "array");
            }
            let out = port(http.execute(ctx(&cfg, inputs.clone())).await.unwrap(), MAIN);
            let rows: Vec<_> = out
                .iter()
                .map(|row| row.get("body").unwrap_or(row))
                .collect();
            assert_eq!(rows[0]["query"], "city=A%26B&tag=one&tag=");
            assert_eq!(rows[0]["eu"], "order-42");
            assert_eq!(rows[1]["query"], "country=DE&tag=one&tag=");
            assert_eq!(rows[1]["us"], "order-7");
            assert!(rows.iter().all(|row| row["static"] == "always"));
        }

        let mut bound = cfg;
        bound["$expressions"] = json!({"query":"{{ $json.q }}","headers":"{{ $json.h }}"});
        let input = json!({"q":[{"name":"q","value":"{{ $json.id }}"}],
            "h":[{"name":"X-Static","value":"{{ $json.id }}"}],"id":42});
        let out =
            crate::execute_with_parameters(&node().v2(), ctx(&bound, vec![input, json!({"id":7})]))
                .await
                .unwrap();
        let rows = port(out, MAIN);
        assert_eq!(rows.len(), 2);
        for row in rows {
            assert_eq!(row["static"], "{{ $json.id }}");
            assert_eq!(row["query"], "q=%7B%7B+%24json.id+%7D%7D");
        }
    }

    #[tokio::test]
    async fn invalid_pair_templates_and_credential_collisions_fail_before_dispatch() {
        use wormation_credentials::SecretFields;
        let http = node();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let item = json!({"name":"token","invalid":"bad name","value":"a\nb"});
        let scope = Scope::bare("test", &Value::Null);
        let scope = scope.item(&item, std::slice::from_ref(&item), 0);
        let build = |pairs: Value| {
            let cfg: Config = serde_json::from_value(json!({"url":url, "headers":pairs,
                "query":[{"name":"{{ $json.name }}","value":"q"}]}))
            .unwrap();
            http.build_request(
                &cfg,
                reqwest::Method::GET,
                Duration::from_secs(1),
                &scope,
                true,
            )
        };
        for header in [
            json!({"name":"X-Test","value":"{{ $json."}),
            json!({"name":"{{ $json.invalid }}","value":"ok"}),
            json!({"name":"X-Test","value":"{{ $json.value }}"}),
        ] {
            assert!(build(json!([header])).is_err());
        }
        let credential = Resolved {
            kind: "httpQueryKey".into(),
            public: [
                ("origin".into(), url.clone()),
                ("parameter".into(), "token".into()),
            ]
            .into(),
            secrets: SecretFields::from_strings(
                [("value".into(), "private-fixture".into())].into(),
            ),
        };
        let cfg = serde_json::from_value(json!({"url":url})).unwrap();
        let err = http
            .send(&cfg, build(json!([])).unwrap(), Some(&credential))
            .await
            .unwrap_err();
        assert_eq!(err, "credential query parameter is already present");
        assert!(
            tokio::time::timeout(Duration::from_millis(10), listener.accept())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn cancellation_interrupts_a_batch_pause() {
        let base = server().await;
        let cfg = json!({"url": format!("{base}/users/1"), "batching":"sequential",
            "batchSize":1, "batchPauseMs":5000});
        let context = ctx(&cfg, vec![json!({}), json!({})]);
        let cancellation = context.cancellation.clone();
        let http = node();
        let request = http.execute(context);
        tokio::pin!(request);
        assert!(
            tokio::time::timeout(Duration::from_millis(100), &mut request)
                .await
                .is_err()
        );
        cancellation.cancel();
        let error = tokio::time::timeout(Duration::from_secs(1), request)
            .await
            .unwrap()
            .unwrap_err();
        assert!(error.to_string().contains("cancelled"));
    }

    #[tokio::test(start_paused = true)]
    async fn pauses_only_between_nonempty_batches() {
        let value = json!({"batching":"sequential", "batchSize":5, "batchPauseMs":1000});
        let cfg: Config = config(&value).unwrap();
        let context = ctx(&value, vec![]);
        for (count, seconds) in [(0, 0), (1, 0), (5, 0), (6, 1), (20, 3), (21, 4)] {
            let schedule = cfg.schedule(count).unwrap();
            let start = tokio::time::Instant::now();
            for batch in 0..count.div_ceil(schedule.size) {
                schedule.before_batch(batch, &context).await.unwrap();
            }
            assert_eq!(start.elapsed(), Duration::from_secs(seconds));
        }
    }

    #[tokio::test]
    async fn batch_concurrency_order_and_barriers() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        for (mode, expected) in [("sequential", 1), ("parallel", 2)] {
            let peak = Arc::new(AtomicUsize::new(0));
            let active = Arc::new(AtomicUsize::new(0));
            let completed = Arc::new(AtomicUsize::new(0));
            let app = Router::new().route(
                "/{id}",
                get({
                    let peak = peak.clone();
                    let completed = completed.clone();
                    move |axum::extract::Path(id): axum::extract::Path<usize>| {
                        let (active, peak, completed) =
                            (active.clone(), peak.clone(), completed.clone());
                        async move {
                            assert!(completed.load(SeqCst) >= id / 3 * 3);
                            peak.fetch_max(active.fetch_add(1, SeqCst) + 1, SeqCst);
                            tokio::time::sleep(Duration::from_millis(if id % 3 == 0 {
                                20
                            } else {
                                2
                            }))
                            .await;
                            active.fetch_sub(1, SeqCst);
                            completed.fetch_add(1, SeqCst);
                            axum::Json(json!(id))
                        }
                    }
                }),
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let cfg = json!({"url": format!("http://{addr}/{{{{ $json.id }}}}"), "batching":mode,
                "batchSize":3, "batchConcurrency":2, "batchPauseMs":10});
            let output = node()
                .execute(ctx(&cfg, (0..7).map(|id| json!({"id":id})).collect()))
                .await
                .unwrap();
            server.abort();
            assert_eq!(peak.load(SeqCst), expected);
            assert_eq!(completed.load(SeqCst), 7);
            for (id, item) in port(output, MAIN).iter().enumerate() {
                assert_eq!(item["body"], id);
            }
        }
    }

    #[test]
    fn validates_batch_limits_before_dispatch() {
        let cfg: Config = config(&json!({"batching":"sequential","batchSize":5})).unwrap();
        assert!(cfg.schedule(155).is_ok());
        assert!(cfg.schedule(156).is_err());
        for invalid in [
            json!({"batching":"parallel","batchConcurrency":17}),
            json!({"batching":"parallel","paginate":true}),
            json!({"batching":"sequential","batchSize":0}),
        ] {
            assert!(node().check_config(&invalid).is_err());
        }
    }

    #[tokio::test]
    async fn sends_json_body() {
        let base = server().await;
        let config = json!({
            "method": "POST", "url": format!("{base}/echo"),
            "bodyType": "json", "body": "{\"n\": {{ $json.n }}}", "responseFormat": "json"
        });
        let out = node()
            .execute(ctx(&config, vec![json!({ "n": 5 })]))
            .await
            .unwrap();
        assert_eq!(port(out, "main")[0]["body"], json!({ "n": 5 }));
    }

    #[tokio::test]
    async fn fails_on_error_status_and_size() {
        let base = server().await;
        let config = json!({ "url": format!("{base}/fail") });
        let err = node()
            .execute(ctx(&config, vec![json!({})]))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("502"), "{err}");

        let lenient = json!({ "url": format!("{base}/fail"), "failOnError": false });
        let out = node()
            .execute(ctx(&lenient, vec![json!({})]))
            .await
            .unwrap();
        assert_eq!(port(out, "main")[0]["status"], 502);

        let big = json!({ "url": format!("{base}/big") });
        let err = node()
            .execute(ctx(&big, vec![json!({})]))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("larger than"), "{err}");
    }

    #[tokio::test]
    async fn blocks_private_networks_when_configured() {
        let base = server().await;
        let guarded = HttpRequest::new(
            &HttpOptions {
                deny_private_networks: true,
            },
            None,
        );
        let config = json!({ "url": format!("{base}/users/1") });
        let err = guarded
            .execute(ctx(&config, vec![json!({})]))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("blocked"), "{err}");
        let by_name = json!({ "url": base.replace("127.0.0.1", "localhost") + "/users/1" });
        let err = guarded
            .execute(ctx(&by_name, vec![json!({})]))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("blocked"), "{err}");
    }

    #[test]
    fn classifies_addresses() {
        for private in [
            "10.1.2.3",
            "127.0.0.1",
            "169.254.169.254",
            "192.168.1.1",
            "100.64.0.1",
            "::1",
            "fd00::1",
            "::ffff:10.0.0.1",
        ] {
            assert!(!is_public(private.parse().unwrap()), "{private}");
        }
        for public in ["1.1.1.1", "2606:4700::1111"] {
            assert!(is_public(public.parse().unwrap()), "{public}");
        }
    }
}
