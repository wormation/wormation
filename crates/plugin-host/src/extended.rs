//! Exact 0.3 adapter. The compiled component carries policy, never tenant state.
use super::protected;
use super::{
    Call, CallMode, ComponentNode, MAX_INPUT_BYTES, bindings::Instance, trap, validate_ports,
};
use anyhow::ensure;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};
use wormation_db::{PgPool, Uuid};
use wormation_nodes::{
    CredentialField, NodeContext, NodeError, NodeResult, PortItems, forge_types,
};

pub(super) struct Access {
    pub pool: PgPool,
    pub tenant: Uuid,
    pub installation: Uuid,
    /// Plan 313: revision and digest of a reviewed development build.
    /// The policy approved for that revision grants its operations.
    pub dev: Option<(Uuid, [u8; 32])>,
    pub claim: Option<wormation_db::queue::Claim>,
    pub kind: String,
    pub credential: Option<Uuid>,
    pub recipe: Option<String>,
    pub credential_host: Option<String>,
    pub forge_operation: Option<&'static str>,
    pub http_alternative: bool,
}

/// Live authority of a reviewed development build: the worker claim, the
/// link revision and digest, and the run's admission binding.
pub(super) async fn dev_authority<'e>(
    pool: impl wormation_db::PgExecutor<'e>,
    tenant: Uuid,
    installation: Uuid,
    (revision, digest): (Uuid, [u8; 32]),
    claim: Option<wormation_db::queue::Claim>,
    kind: &str,
    operation: Option<&str>,
) -> Result<Uuid, String> {
    use wormation_db::plugins_dev::{Authority, authority};
    let claim = claim.ok_or("development plugin requires a worker claim")?;
    match authority(
        pool,
        tenant,
        installation,
        (revision, &digest),
        claim,
        kind,
        operation,
    )
    .await
    .map_err(|_| "could not check development plugin authority")?
    {
        Authority::Active => Ok(claim.id),
        Authority::Claim => Err("plugin operation unavailable or invocation expired".into()),
        Authority::Changed => Err(wormation_nodes::DEV_BUILD_CHANGED.into()),
        Authority::Denied => Err(format!(
            "{} is not approved for this development link",
            operation.unwrap_or("operation")
        )),
    }
}

impl Access {
    pub async fn authorize(&self, capability: Option<&str>) -> Result<Uuid, String> {
        if let Some(build) = self.dev {
            return dev_authority(
                &self.pool,
                self.tenant,
                self.installation,
                build,
                self.claim,
                &self.kind,
                capability,
            )
            .await;
        }
        let claim = self
            .claim
            .ok_or("plugin operation requires a worker claim")?;
        if !wormation_db::plugin_network::active_invocation(
            &self.pool,
            self.tenant,
            self.installation,
            claim,
            &self.kind,
            capability,
        )
        .await
        .map_err(|_| "could not check plugin invocation")?
        {
            return Err("plugin operation unavailable or invocation expired".into());
        }
        Ok(claim.id)
    }

    pub async fn refresh(
        &self,
        original: &std::collections::HashSet<String>,
        operation: Option<&str>,
    ) -> Result<(super::http::Network, std::collections::HashSet<String>), String> {
        let grant = match self.dev {
            // Recheck the exact revision and the selected credential before
            // every outbound request, including later batch windows.
            Some((revision, _)) => wormation_db::plugins_dev::for_request(
                &self.pool,
                self.tenant,
                self.installation,
                revision,
                self.credential,
                self.recipe.as_deref(),
                self.http_alternative.then_some(self.kind.as_str()),
            )
            .await
            .map_err(|_| "could not check plugin access")?
            .ok_or(wormation_nodes::DEV_BUILD_CHANGED)?,
            None => wormation_db::plugin_network::for_request(
                &self.pool,
                self.tenant,
                self.installation,
                self.credential,
                self.recipe.as_deref(),
                self.http_alternative.then_some(self.kind.as_str()),
            )
            .await
            .map_err(|_| "could not check plugin access")?
            .ok_or("plugin access revoked")?,
        };
        let (mut hosts, ranges) = grant;
        // Preparing a stream or reserving callbacks may have yielded since
        // the first check. Revalidate the operation before transport.
        if let Some(forge) = self.forge_operation {
            self.authorize(Some(forge)).await?;
        }
        self.authorize(operation).await?;
        hosts.extend(self.credential_host.clone());
        Ok((
            super::http::Network::scoped(ranges),
            hosts
                .into_iter()
                .filter(|host| original.contains(host))
                .collect(),
        ))
    }
}

include!(concat!(env!("OUT_DIR"), "/extended.rs"));
use wormation::node::{host, types};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub automatic_retry: bool,
    pub requires: BTreeSet<String>,
}

pub(super) struct Forge {
    pub operation: &'static str,
    pub fields: &'static [CredentialField],
}

const FORGES: &[Forge] = &[
    Forge {
        operation: "forgejo-api",
        fields: &[CredentialField {
            field: "credential",
            types: &forge_types("forgejoApi"),
            required: true,
        }],
    },
    Forge {
        operation: "gitlab-api",
        fields: &[CredentialField {
            field: "credential",
            types: &forge_types("gitlabApi"),
            required: true,
        }],
    },
    Forge {
        operation: "github-api",
        fields: &[CredentialField {
            field: "credential",
            types: &forge_types("githubApi"),
            required: true,
        }],
    },
];

impl Policy {
    pub(super) fn protected(&self) -> bool {
        [
            protected::INPUT,
            protected::CAPTURE,
            protected::CONSUME,
            protected::READ,
            protected::SIGN,
        ]
        .iter()
        .any(|op| self.requires.contains(*op))
    }
    pub(super) fn forge(&self) -> Option<&'static Forge> {
        FORGES.iter().find(|f| self.requires.contains(f.operation))
    }

    pub(super) fn operations(&self) -> impl Iterator<Item = &str> {
        self.requires.iter().map(String::as_str).filter(|op| {
            matches!(
                *op,
                "binary-upload"
                    | protected::INPUT
                    | protected::CAPTURE
                    | protected::CONSUME
                    | protected::SCOPED
                    | protected::READ
                    | protected::SIGN
                    | super::transfer::FORM
                    | super::transfer::RAW
                    | "binary-download"
                    | "approval"
                    | "http-alternative"
                    | "signed-response"
                    | wormation_triggers::callback::REQUIREMENT
            ) || op.starts_with("lookup:")
                || op.starts_with("choices:")
                || FORGES.iter().any(|f| f.operation == *op)
        })
    }
}

fn upload_requirements(schema: &Value, requires: &mut BTreeSet<String>) -> anyhow::Result<()> {
    let Some(formats) = schema.get("uploadFormats") else {
        return Ok(());
    };
    let Some(formats) = formats.as_array() else {
        anyhow::bail!("uploadFormats must be an array")
    };
    ensure!(
        requires.contains("binary-upload") && !formats.is_empty(),
        "uploadFormats needs binary-upload and at least one format"
    );
    for format in formats {
        let grant = match format.as_str() {
            Some("form-data") => super::transfer::FORM,
            Some("raw") => super::transfer::RAW,
            _ => anyhow::bail!("unknown upload format"),
        };
        ensure!(requires.insert(grant.into()), "duplicate upload format");
    }
    Ok(())
}

fn forge_requirement(schema: &Value, requires: &mut BTreeSet<String>) -> anyhow::Result<()> {
    if let Some(kind) = schema.get("forgeCredential") {
        ensure!(
            requires.contains("required-http-credential"),
            "forgeCredential requires mandatory HTTP authentication"
        );
        let forge = FORGES
            .iter()
            .find(|f| kind == f.fields[0].types[0])
            .ok_or_else(|| anyhow::anyhow!("unknown forge credential type"))?;
        requires.insert(forge.operation.into());
    }
    Ok(())
}

pub(super) fn descriptors(
    guest: &PluginV3,
    store: &mut wasmtime::Store<Call>,
    policies: &mut BTreeMap<String, Policy>,
) -> anyhow::Result<Vec<super::types::Descriptor>> {
    use types::Capability::*;
    let mut result = Vec::new();
    for d in guest.wormation_node_node().call_descriptors(store)? {
        let mut requires = BTreeSet::new();
        for capability in d.requires {
            let name = match capability {
                Clock => "clock",
                Expressions => "expressions",
                Http => "http",
                Batch => "batch",
                BinaryDownload => "binary-download",
                BinaryUpload => "binary-upload",
                Approval => "approval",
            };
            ensure!(requires.insert(name.into()), "duplicate capability {name}");
        }
        ensure!(
            !requires.contains("batch") || d.inputs == ["main"],
            "batch requires a single main input"
        );
        ensure!(
            !requires.contains("binary-upload") || !d.automatic_retry,
            "binary-upload requires automatic_retry = false"
        );
        ensure!(
            !requires.contains("batch")
                || !(requires.contains("binary-upload") || requires.contains("binary-download")),
            "binary transfers require a non-batched kind"
        );
        ensure!(
            !requires.contains("approval")
                || (!d.automatic_retry
                    && requires.iter().all(|r: &String| matches!(
                        r.as_str(),
                        "approval" | "expressions" | "clock"
                    ))),
            "approval requires an isolated, non-retryable kind"
        );
        // The manifest must match this component opt-in exactly. Older
        // adapters derive no such requirement and reject the package.
        let schema = serde_json::from_str::<Value>(&d.config_schema)?;
        upload_requirements(&schema, &mut requires)?;
        if schema["requiredHttpCredential"] == true {
            ensure!(
                requires.contains("http"),
                "required HTTP credential needs HTTP"
            );
            requires.insert("required-http-credential".into());
        }
        forge_requirement(&schema, &mut requires)?;
        super::lookups::requirements(&schema, &mut requires)?;
        if schema["signedResponse"] == true {
            ensure!(
                !d.automatic_retry
                    && d.inputs == ["main"]
                    && requires.contains("http")
                    && requires.contains("expressions")
                    && requires
                        .iter()
                        .all(|op| matches!(op.as_str(), "http" | "expressions" | "clock")),
                "signed responses require non-retryable HTTP and expressions"
            );
            requires.insert("signed-response".into());
        }
        if schema
            .get(wormation_triggers::callback::SCHEMA_KEY)
            .is_some()
        {
            wormation_triggers::callback::Declaration::check(&schema)
                .map_err(anyhow::Error::msg)?;
            ensure!(
                !d.automatic_retry
                    && !d.dynamic_outputs
                    && d.inputs.is_empty()
                    && d.outputs == ["main"]
                    && requires.is_empty(),
                "a callback trigger needs no inputs, one main output, no capabilities and no automatic retry"
            );
            requires.insert(wormation_triggers::callback::REQUIREMENT.into());
        }
        if schema["httpAlternative"] == true {
            ensure!(
                requires.contains("http")
                    && !requires.contains("binary-upload")
                    && !requires.contains("binary-download"),
                "httpAlternative requires ordinary HTTP"
            );
            requires.insert("http-alternative".into());
        }
        if schema["downloadEnvelope"] == true {
            ensure!(
                requires.contains("binary-download"),
                "downloadEnvelope requires binary-download"
            );
            requires.insert("download-envelope".into());
        }
        if let Some(size) = schema.get("httpBodyMiB") {
            ensure!(
                size == 10 && requires.contains("batch") && requires.contains("http"),
                "httpBodyMiB must be 10 and requires batched HTTP"
            );
            requires.insert("http-body-10m".into());
        }
        if schema["pagedReads"] == true {
            ensure!(
                requires.contains("batch") && requires.contains("http"),
                "paged reads require batched HTTP"
            );
            requires.insert("paged-reads".into());
        }
        if let Some(limit) = schema.get("pageLimit") {
            ensure!(
                requires.contains("paged-reads") && limit == 100,
                "pageLimit requires paged reads and must be 100"
            );
            requires.insert("extended-pages".into());
        }
        if schema["randomHex"] == true {
            ensure!(
                requires.contains("batch") && requires.contains("expressions"),
                "random hex requires batched expressions"
            );
            requires.insert("random-hex".into());
        }
        if let Some(action) = schema.get("protectedHttp") {
            ensure!(
                !d.automatic_retry
                    && !d.dynamic_outputs
                    && d.inputs == ["main"]
                    && d.outputs == ["main"]
                    && requires
                        == BTreeSet::from([
                            "http".to_owned(),
                            "required-http-credential".to_owned()
                        ])
                    && schema.as_object().is_some_and(|m| m.len() == 3)
                    && schema["fields"] == serde_json::json!([]),
                "protected HTTP requires an isolated, non-retryable kind and host-owned fields"
            );
            protected::profile(action)?.requirements(&mut requires);
        }
        policies.insert(
            d.kind.clone(),
            Policy {
                automatic_retry: d.automatic_retry,
                requires,
            },
        );
        result.push(super::types::Descriptor {
            kind: d.kind,
            display_name: d.display_name,
            category: d.category,
            description: d.description,
            icon: d.icon,
            inputs: d.inputs,
            outputs: d.outputs,
            dynamic_outputs: d.dynamic_outputs,
            config_schema: d.config_schema,
        });
    }
    Ok(result)
}

struct Render {
    field: String,
    origin: types::Source,
    reply: oneshot::Sender<Result<String, String>>,
}

struct ProtectedRequest {
    request: host::HttpRequest,
    item: i32,
    timeout: Duration,
    reply: oneshot::Sender<Result<host::HttpResponse, String>>,
}

#[cfg(test)]
tokio::task_local! {
    pub(super) static TEST_CLOCK_MS: i64;
}

pub(super) struct Execution {
    #[cfg(test)]
    clock_ms: Option<i64>,
    policy: Policy,
    render: mpsc::Sender<Render>,
    transfer: mpsc::Sender<ProtectedRequest>,
    window: Option<std::ops::Range<usize>>,
    random_used: BTreeSet<u32>,
    paging: Option<PageBudget>,
    files: BTreeMap<(String, u32), Uuid>,
    pending: super::transfer::Pending,
    notification: Option<super::notification::Target>,
    prompt: Option<super::response::Prompt>,
}

#[derive(Default)]
struct PageBudget {
    extended: bool,
    read_only: Option<bool>,
    start: u16,
    items: u16,
}

impl PageBudget {
    fn limit(&mut self, read: bool) -> Result<u16, String> {
        if *self.read_only.get_or_insert(read) != read {
            return Err("cannot mix paged reads and other requests".into());
        }
        let per_item = match (read, self.extended) {
            (true, true) => 100,
            (true, false) => 10,
            (false, _) => 1,
        };
        Ok((self.start + per_item * self.items).min(1024))
    }
}

impl Execution {
    pub(super) fn protected(&self) -> bool {
        self.policy.protected()
    }
}

impl Call {
    pub(super) fn large_http(&self) -> bool {
        self.extended
            .as_ref()
            .is_some_and(|e| e.policy.requires.contains("http-body-10m"))
    }

    fn require(&self, name: &str) -> Result<&Execution, String> {
        let CallMode::Execute { cancel, .. } = &self.mode else {
            return Err("unavailable during metadata inspection".into());
        };
        if cancel.is_cancelled() || Instant::now() >= self.deadline {
            return Err("execution expired".into());
        }
        self.extended
            .as_ref()
            .filter(|e| e.policy.requires.contains(name))
            .ok_or_else(|| format!("missing {name} capability"))
    }
}

impl types::Host for Call {}
impl host::Host for Call {
    fn log(&mut self, level: host::LogLevel, message: String) {
        use super::host::LogLevel as Old;
        use host::LogLevel::*;
        let level = match level {
            Trace => Old::Trace,
            Debug => Old::Debug,
            Info => Old::Info,
            Warn => Old::Warn,
            Error => Old::Error,
        };
        super::host::Host::log(self, level, message);
    }
    fn now_ms(&mut self) -> Result<i64, String> {
        self.require("clock")?;
        #[cfg(test)]
        if let Some(ms) = self.extended.as_ref().and_then(|e| e.clock_ms) {
            return Ok(ms);
        }
        Ok(chrono::Utc::now().timestamp_millis())
    }
    fn render(&mut self, field: String, origin: types::Source) -> Result<String, String> {
        let execution = self.require("expressions")?;
        if execution
            .window
            .as_ref()
            .is_some_and(|range| origin.port != "main" || !range.contains(&(origin.index as usize)))
        {
            return Err("render outside current batch".into());
        }
        if field == "$randomHex" && execution.policy.requires.contains("random-hex") {
            if execution.window.is_none()
                || !self
                    .extended
                    .as_mut()
                    .unwrap()
                    .random_used
                    .insert(origin.index)
            {
                return Err("random value unavailable for this input".into());
            }
            return Ok(format!(
                "\"{}{}\"",
                Uuid::new_v4().simple(),
                Uuid::new_v4().simple()
            ));
        }
        let (reply, result) = oneshot::channel();
        execution
            .render
            .blocking_send(Render {
                field,
                origin,
                reply,
            })
            .map_err(|_| "execution stopped")?;
        result.blocking_recv().map_err(|_| "execution stopped")?
    }
    fn http_fetch(&mut self, req: host::HttpRequest) -> Result<host::HttpResponse, String> {
        if self.require("http")?.protected() {
            if self.requests >= self.request_limit {
                return Err(protected::DENIED.into());
            }
            let item = i32::from(self.requests);
            self.requests += 1;
            let timeout = self
                .deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(req.timeout_ms.into()));
            let (reply, rx) = oneshot::channel();
            self.require("http")?
                .transfer
                .blocking_send(ProtectedRequest {
                    request: req,
                    item,
                    timeout,
                    reply,
                })
                .map_err(|_| protected::DENIED)?;
            return rx.blocking_recv().map_err(|_| protected::UNCERTAIN)?;
        }
        if self.require("http")?.prompt.is_some() {
            let CallMode::Execute {
                runtime,
                cancel,
                access: Some(access),
                credential: Some(credential),
                hosts,
                node_id,
                ..
            } = &self.mode
            else {
                return Err("signed responses require an installed credential".into());
            };
            if self.requests != 0 || self.request_limit == 0 || req.method != "POST" {
                return Err("expected one response prompt".into());
            }
            self.requests += 1;
            let prompt = self.extended.as_ref().unwrap().prompt.as_ref().unwrap();
            let timeout = self
                .deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(req.timeout_ms.into()));
            let body = runtime.block_on(async {
                tokio::select! {
                    biased;
                    _=cancel.cancelled()=>Err("response prompt cancelled".to_owned()),
                    result=tokio::time::timeout(timeout,prompt.send(access,node_id,hosts,credential,&req.url,req.body.as_deref().unwrap_or_default()))=>
                        result.map_err(|_|"response prompt outcome unknown")?,
                }
            })?;
            return Ok(host::HttpResponse {
                status: 200,
                headers: vec![],
                body: body.to_string().into_bytes(),
            });
        }
        if let Some(budget) = &mut self.extended.as_mut().unwrap().paging {
            self.request_limit = budget.limit(req.method == "GET" && req.body.is_none())?;
        }
        let deadline = self.deadline;
        self.deadline = deadline.min(Instant::now() + Duration::from_millis(req.timeout_ms.into()));
        self.response_limit = Some(req.max_response_bytes as usize);
        let result = super::host::Host::http_fetch(
            self,
            super::host::HttpRequest {
                method: req.method,
                url: req.url,
                headers: req.headers,
                body: req.body,
            },
        );
        self.response_limit = None;
        self.deadline = deadline;
        result.map(|r| host::HttpResponse {
            status: r.status,
            headers: r.headers,
            body: r.body,
        })
    }
    fn download(&mut self, req: host::HttpRequest) -> Result<String, String> {
        let response = self.transfer(req, None)?;
        String::from_utf8(response.body).map_err(|_| "invalid binary reference".into())
    }
    fn upload(
        &mut self,
        req: host::HttpRequest,
        origin: types::Source,
        binary_id: String,
        metadata: String,
    ) -> Result<host::HttpResponse, String> {
        let id = binary_id
            .parse::<Uuid>()
            .map_err(|_| "invalid binary reference")?;
        if origin.port != "main"
            || self
                .require("binary-upload")?
                .files
                .get(&(origin.port, origin.index))
                != Some(&id)
        {
            return Err("upload requires the selected input item's binary reference".into());
        }
        self.transfer(req, Some((id, metadata)))
    }
    fn notify_approval(&mut self, message: String) -> Result<String, String> {
        self.require("approval")?;
        let target = self
            .extended
            .as_mut()
            .and_then(|e| e.notification.take())
            .ok_or("approval notification already attempted")?;
        let CallMode::Execute {
            runtime,
            cancel,
            access: Some(access),
            hosts,
            credential: Some(credential),
            ..
        } = &self.mode
        else {
            return Err("approval requires an installed plugin and credential".into());
        };
        let timeout = self.deadline.saturating_duration_since(Instant::now());
        self.requests += 1;
        runtime.block_on(async {
            tokio::select! {
                biased;
                _=cancel.cancelled()=>Err("approval notification cancelled".into()),
                result=tokio::time::timeout(timeout,target.send(access,hosts,credential,message))=>
                    result.map_err(|_|"approval notification outcome unknown")?,
            }
        })
    }
}

impl Call {
    fn transfer(
        &mut self,
        req: host::HttpRequest,
        upload: Option<(Uuid, String)>,
    ) -> Result<host::HttpResponse, String> {
        let operation = if upload.is_some() {
            "binary-upload"
        } else {
            "binary-download"
        };
        let policy = &self.require(operation)?.policy;
        let envelope = upload.is_none() && policy.requires.contains("download-envelope");
        let CallMode::Execute {
            runtime,
            cancel,
            access: Some(access),
            hosts,
            credential,
            ..
        } = &self.mode
        else {
            return Err("binary transfer requires an installed plugin".into());
        };
        if self.requests >= self.request_limit
            || req.body.is_some()
            || (upload.is_some()
                && (req.method != "POST"
                    || req.headers.iter().any(|(name, _)| {
                        matches!(
                            name.to_ascii_lowercase().as_str(),
                            "content-type"
                                | "content-disposition"
                                | "content-encoding"
                                | "content-range"
                                | "content-length"
                                | "transfer-encoding"
                                | "trailer"
                                | "te"
                                | "expect"
                        )
                    })))
            || (upload.is_none() && (req.method != "GET" || req.max_response_bytes == 0))
        {
            return Err("invalid binary transfer or request limit reached".into());
        }
        self.requests += 1;
        let timeout = self
            .deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(req.timeout_ms.into()));
        let execution = self.extended.as_mut().unwrap();
        let transfer = async {
            let run = access.authorize(Some(operation)).await?;
            let body = match upload {
                Some((id, json)) => Some(
                    super::transfer::upload(&access.pool, access.tenant, run, id, &json).await?,
                ),
                None => None,
            };
            let grant = body.as_ref().and_then(|b| b.grant).unwrap_or(operation);
            if !execution.policy.requires.contains(grant) {
                return Err("undeclared upload format".into());
            }
            let (network, hosts) = access.refresh(hosts, Some(grant)).await?;
            let request = super::host::HttpRequest {
                method: req.method,
                url: req.url,
                headers: req.headers,
                body: None,
            };
            let credential = credential.as_deref();
            let upload_error = |error: String| {
                if matches!(grant, super::transfer::FORM | super::transfer::RAW) {
                    format!("upload outcome unknown; check destination before retrying: {error}")
                } else {
                    error
                }
            };
            let (response, encoded) = network.send(&hosts, request, credential, body).await?;
            if operation == "binary-upload" {
                let reply = super::http::Network::read_response(
                    response,
                    credential,
                    encoded,
                    Some(req.max_response_bytes.min(65536) as usize),
                )
                .await
                .map_err(upload_error)?;
                return Ok(host::HttpResponse {
                    status: reply.status,
                    headers: reply.headers,
                    body: reply.body,
                });
            }
            let metadata = if envelope {
                Some(wormation_nodes::download_metadata(
                    &response,
                    credential,
                    encoded.as_deref().map_or("", String::as_str),
                )?)
            } else {
                None
            };
            let mut secrets = Vec::new();
            if let Some(c) = credential {
                secrets.extend(c.secrets.keys().filter_map(|k| c.secrets.get(k)));
            }
            if let Some(value) = encoded.as_ref() {
                secrets.push(value.as_str())
            }
            let reference = execution
                .pending
                .download(
                    &access.pool,
                    access.tenant,
                    run,
                    response,
                    req.max_response_bytes,
                    secrets,
                )
                .await?;
            let reference = if let Some(mut item) = metadata {
                item["binary"] =
                    serde_json::from_str(&reference).map_err(|_| "invalid binary reference")?;
                item.to_string()
            } else {
                reference
            };
            Ok(host::HttpResponse {
                status: 200,
                headers: vec![],
                body: reference.into_bytes(),
            })
        };
        runtime.block_on(async{
            tokio::select!{
                biased;
                _=cancel.cancelled()=>Err("plugin execution cancelled".into()),
                result=tokio::time::timeout(timeout,transfer)=>result.map_err(|_|"binary transfer deadline exceeded")?,
            }
        })
    }
}

fn render(node: &ComponentNode, ctx: &NodeContext<'_>, request: &Render) -> Result<String, String> {
    let field = node.descriptor.config_schema["fields"]
        .as_array()
        .and_then(|fields| {
            fields.iter().find(|f| {
                f["name"] == request.field
                    && f["expression"] == true
                    && f["runtimeExpression"] != false
            })
        })
        .filter(|_| request.field != "credential")
        .ok_or("not a declared expression field")?;
    let parsed;
    let template = if let Some(value) = ctx
        .config
        .get(&request.field)
        .filter(|v| !(v.is_null() && field["jsonTemplate"] == true))
    {
        if field["jsonTemplate"] == true
            && field["type"] == "code"
            && let Some(text) = value.as_str()
            && !text.trim_start().starts_with("{{")
        {
            parsed = serde_json::from_str(text).map_err(|_| "invalid JSON template")?;
            &parsed
        } else {
            value
        }
    } else {
        // A guest-authored default must not grant access to arbitrary
        // variables or upstream nodes absent from the saved flow.
        let default = field.get("default").ok_or("missing field")?;
        if default.to_string().contains("{{") {
            let path = default
                .as_str()
                .and_then(|s| s.strip_prefix("{{ $json."))
                .and_then(|s| s.strip_suffix(" }}"))
                .ok_or("unsupported expression default")?;
            if !path.split('.').all(super::valid_identifier) {
                return Err("unsupported expression default".into());
            }
        }
        default
    };
    let items = ctx
        .inputs
        .get(&request.origin.port)
        .ok_or("unknown input")?;
    let index = request.origin.index as usize;
    let item = items.get(index).ok_or("unknown input item")?;
    let scope = ctx.scope().item(item, items, index);
    let value = wormation_expr::render_bounded_value(template, &scope, MAX_INPUT_BYTES)
        .map_err(|e| e.to_string())?;
    let json = value.to_string();
    if json.len() > MAX_INPUT_BYTES {
        return Err("rendered field exceeds limit".into());
    }
    Ok(json)
}

pub(super) async fn execute(
    node: &ComponentNode,
    policy: &Policy,
    mut ctx: NodeContext<'_>,
    config: String,
    call: CallMode,
) -> Result<NodeResult, NodeError> {
    // Validate the entire input before the first request. The guest sees only
    // its window; render() uses the original scope on the async side.
    const WINDOW: usize = 15;
    let batch = policy.requires.contains("batch");
    let main = ctx
        .inputs
        .get("main")
        .map(Vec::as_slice)
        .unwrap_or_default();
    if batch && (main.len() > 1024 || ctx.inputs.keys().any(|port| port != "main")) {
        return Err(NodeError::Config(
            "batch requires at most 1024 items on the main input only; split larger batches".into(),
        ));
    }
    let total = main.len();
    let protected = policy.protected();
    if protected
        && (node.owner().is_none()
            || total == 0
            || ctx.inputs.len() != 1
            || ctx.resumed
            || (policy.requires.contains(protected::CAPTURE) && total != 1))
    {
        return Err(NodeError::Config(protected::DENIED.into()));
    }
    let mut bytes = config.len();
    let mut windows = Vec::new();
    for offset in (0..if batch { total.max(1) } else { 1 }).step_by(WINDOW) {
        let end = (offset + WINDOW).min(total);
        let mut inputs = Vec::new();
        for (port, items) in &ctx.inputs {
            let slice = if batch {
                &items[offset..end]
            } else {
                items.as_slice()
            };
            let items = serde_json::to_string(slice).map_err(trap)?;
            bytes = bytes.saturating_add(items.len());
            inputs.push(types::PortItems {
                port: port.clone(),
                items,
            });
        }
        if bytes > MAX_INPUT_BYTES {
            return Err(trap("plugin input exceeds 32 MiB"));
        }
        windows.push((offset..end, inputs));
    }
    let mut context = types::Context {
        node_id: ctx.node_id.into(),
        run_id: ctx.run.run_id.into(),
        batch: None,
        config,
        inputs: Vec::new(),
        resumed: ctx.resumed,
        collect_item_errors: ctx.collect_item_errors,
    };
    let runtime = node.runtime.clone();
    let component = node.component.clone();
    let descriptor = node.descriptor.clone();
    let operation = super::telemetry::operation(&descriptor.config_schema, ctx.config);
    let kind = node.guest_kind.clone();
    // Keep borrowed scope, upstream outputs and credentials on this side of
    // the blocking Wasmtime task. Only one render can be outstanding.
    let (sender, mut receiver) = mpsc::channel(1);
    let (transfer, mut requests) = mpsc::channel(1);
    let mut files = BTreeMap::new();
    if policy.requires.contains("binary-upload") {
        for (port, items) in &ctx.inputs {
            for (index, item) in items.iter().enumerate() {
                if let Some(id) = item["binary"]["id"].as_str().and_then(|s| s.parse().ok()) {
                    files.insert((port.clone(), index as u32), id);
                }
            }
        }
    }
    let execution = Execution {
        prompt: if policy.requires.contains("signed-response")
            && super::response::selected(ctx.config)
        {
            Some(super::response::Prompt::new(&ctx, main).map_err(NodeError::Execution)?)
        } else {
            None
        },
        #[cfg(test)]
        clock_ms: TEST_CLOCK_MS.try_with(|ms| *ms).ok(),
        notification: if policy.requires.contains("approval") {
            Some(super::notification::Target::new(ctx.config).map_err(NodeError::Config)?)
        } else {
            None
        },
        files,
        pending: Default::default(),
        policy: policy.clone(),
        render: sender,
        transfer,
        window: None,
        random_used: BTreeSet::new(),
        paging: policy.requires.contains("paged-reads").then(|| PageBudget {
            extended: policy.requires.contains("extended-pages"),
            ..Default::default()
        }),
    };
    let task = tokio::task::spawn_blocking(move || {
        let mut store = runtime.metadata_store().map_err(trap)?;
        let Instance::Extended(guest) = component.instantiate(&mut store).map_err(trap)? else {
            return Err(trap("incorrect component protocol"));
        };
        let interface = guest.wormation_node_node();
        let ports = if descriptor.dynamic_outputs {
            let ports = interface
                .call_output_ports(&mut store, &kind, &context.config)
                .map_err(trap)?;
            validate_ports(&ports).map_err(trap)?;
            ports
        } else {
            descriptor.outputs
        };
        store.data_mut().mode = call;
        store.data_mut().extended = Some(execution);
        if protected {
            let state = store.data_mut();
            state.request_limit = state
                .request_limit
                .min(total.try_into().unwrap_or(u16::MAX));
            if usize::from(state.request_limit) != total {
                return Err(NodeError::Config(protected::DENIED.into()));
            }
        }
        store.data_mut().deadline = Instant::now() + runtime.execution.timeout;
        store.set_fuel(runtime.execution.fuel).map_err(trap)?;
        let mut rows = Vec::new();
        let mut remaining = runtime.execution.output;
        for (range, inputs) in windows {
            context.inputs = inputs;
            if batch {
                let state = store.data_mut();
                let execution = state.extended.as_mut().unwrap();
                execution.window = Some(range.clone());
                if let Some(budget) = &mut execution.paging {
                    budget.start = state.requests;
                    budget.items = range.len() as u16;
                    state.request_limit = state.requests;
                } else {
                    state.request_limit =
                        state.requests + range.len() as u16 + u16::from(range.start == 0);
                }
                context.batch = Some(types::BatchWindow {
                    offset: range.start as u32,
                    total: total as u32,
                });
            }
            let before = store.data().requests;
            let result = interface.call_execute(&mut store, &kind, &context);
            let state = store.data_mut();
            wormation_observability::metrics::plugin_work(
                &operation,
                state.requests - before,
                std::mem::take(&mut state.telemetry.fallbacks),
                std::mem::take(&mut state.telemetry.items),
            );
            if !matches!(&result, Ok(Ok(_)))
                && let Some(message) = state.network_denial.take()
            {
                return Err(NodeError::Execution(message));
            }
            let result = result.map_err(trap)?;
            let chunk = match result {
                Err(types::NodeError::Config(s)) => return Err(NodeError::Config(bounded(s))),
                Err(types::NodeError::Execution(s)) => {
                    return Err(NodeError::Execution(bounded(s)));
                }
                Ok(result) if !batch => {
                    return Ok((
                        ports,
                        result,
                        store.data_mut().extended.take().unwrap().pending,
                    ));
                }
                Ok(types::NodeResult::Suspend(_)) => return Err(trap("batch cannot suspend")),
                Ok(types::NodeResult::Output(chunk)) => chunk,
            };
            for row in &chunk {
                let (origin, size) = match row {
                    types::Outcome::Item(item) => {
                        if !ports.contains(&item.port)
                            || !serde_json::from_str::<Value>(&item.item)
                                .is_ok_and(|v| v.is_object())
                        {
                            return Err(trap("invalid batch output"));
                        }
                        (
                            item.origin
                                .as_ref()
                                .ok_or_else(|| trap("batch output requires origin"))?,
                            item.item.len(),
                        )
                    }
                    types::Outcome::Failure(error) => (&error.origin, error.message.len()),
                };
                if origin.port != "main" || !range.contains(&(origin.index as usize)) {
                    return Err(trap("output outside current batch"));
                }
                if let types::Outcome::Failure(error) = row
                    && !context.collect_item_errors
                {
                    return Err(NodeError::item(
                        origin.index as usize,
                        bounded(error.message.clone()),
                    ));
                }
                remaining = remaining
                    .checked_sub(size.max(1))
                    .ok_or_else(|| trap("output limit exceeded"))?;
            }
            rows.extend(chunk);
        }
        Ok((ports, types::NodeResult::Output(rows), Default::default()))
    });
    let mut receipts = Vec::new();
    let mut completed = 0;
    let timeout_error = if policy.requires.contains(protected::READ) {
        protected::DENIED
    } else {
        protected::UNCERTAIN
    };
    let mut failure = None;
    if protected {
        while let Some(ProtectedRequest {
            request: req,
            item,
            timeout,
            reply,
        }) = requests.recv().await
        {
            if failure.is_some() {
                let _ = reply.send(Err(protected::DENIED.into()));
                continue;
            }
            let request = super::host::HttpRequest {
                method: req.method,
                url: req.url,
                headers: req.headers,
                body: req.body,
            };
            let send =
                protected::dispatch(node, &ctx, item, request, req.max_response_bytes as usize);
            let result = tokio::select! {
                biased;
                _=ctx.cancellation.cancelled()=>Err(timeout_error),
                result=tokio::time::timeout(timeout,send)=>match result {
                    Ok(Ok(protected::ResultItems{status,receipt,rows}))=>{
                        completed+=1;
                        let body=receipt.to_string().into_bytes();
                        receipts.extend(rows.into_iter().map(|row|types::Outcome::Item(types::OutputItem{port:"main".into(),item:row.to_string(),
                            origin:Some(types::Source{port:"main".into(),index:item as u32})})));
                        Ok(host::HttpResponse{status,body,headers:vec![]})
                    }
                    Ok(Err(e)) if e.to_string()!=protected::UNCERTAIN=>Err(protected::DENIED),
                    _=>Err(timeout_error),
                }
            };
            if let Err(message) = result {
                failure = Some(message);
            }
            let _ = reply.send(result.map_err(str::to_owned));
        }
    }
    while let Some(request) = receiver.recv().await {
        let value = render(node, &ctx, &request);
        let _ = request.reply.send(value);
    }
    let finished = task.await.map_err(trap)?;
    if let Some(message) = failure {
        return Err(NodeError::Execution(message.into()));
    }
    let (ports, result, pending) = finished?;
    let result = if protected {
        if completed != total {
            return Err(NodeError::Execution(protected::DENIED.into()));
        }
        types::NodeResult::Output(receipts)
    } else {
        result
    };
    let output = match result {
        types::NodeResult::Suspend(time) => Ok(NodeResult::Suspend {
            until: chrono::DateTime::parse_from_rfc3339(&time)
                .map_err(trap)?
                .to_utc(),
        }),
        types::NodeResult::Output(rows) => output(
            &node.descriptor.inputs,
            node.runtime.execution.output,
            &mut ctx,
            &ports,
            rows,
        ),
    }?;
    if ctx.cancellation.is_cancelled() {
        return Err(trap("plugin execution cancelled"));
    }
    let owner = node
        .installation
        .as_ref()
        .map(|(_, tenant, installation)| (*tenant, *installation, None))
        .or_else(|| {
            node.dev
                .as_ref()
                .map(|d| (d.tenant, d.installation, Some((d.revision, d.digest))))
        });
    let fence =
        owner.zip(node.claim).map(
            |((tenant, installation, dev), claim)| super::transfer::Fence {
                tenant,
                installation,
                dev,
                claim,
                kind: &node.descriptor.kind,
            },
        );
    pending.finish(&output, fence).await.map_err(trap)?;
    Ok(output)
}

fn bounded(mut text: String) -> String {
    text.truncate(text.floor_char_boundary(2048));
    text
}

fn output(
    inputs: &[String],
    mut remaining: usize,
    ctx: &mut NodeContext<'_>,
    ports: &[String],
    rows: Vec<types::Outcome>,
) -> Result<NodeResult, NodeError> {
    let mut items = PortItems::new();
    // Match NodeResult::main for empty input and all-failed collected batches.
    if ports == ["main"] {
        items.insert("main".into(), Vec::new());
    }
    let mut errors = Vec::new();
    let mut sources = ctx.output_sources();
    let mut lineage = BTreeMap::new();
    for row in rows {
        let origin = match &row {
            types::Outcome::Item(item) => item.origin.as_ref(),
            types::Outcome::Failure(error) => Some(&error.origin),
        };
        let parent = origin
            .map(|source| {
                let port = inputs
                    .iter()
                    .position(|p| p == &source.port)
                    .ok_or_else(|| trap("unknown source port"))?;
                let index = source.index as usize;
                let item = ctx
                    .inputs
                    .get(&source.port)
                    .and_then(|v| v.get(index))
                    .ok_or_else(|| trap("unknown source index"))?;
                Ok::<_, NodeError>(((port, index), item))
            })
            .transpose()?;
        match row {
            types::Outcome::Failure(error) => {
                let (origin, item) = parent.expect("failure has a source");
                let message = bounded(error.message);
                remaining = remaining
                    .checked_sub(item.to_string().len() + message.len())
                    .ok_or_else(|| trap("output limit exceeded"))?;
                ctx.item_error_from(&mut errors, origin, item, message)?;
            }
            types::Outcome::Item(item) => {
                if !ports.contains(&item.port) {
                    return Err(trap("unknown output port"));
                }
                remaining = remaining
                    .checked_sub(item.item.len())
                    .ok_or_else(|| trap("output limit exceeded"))?;
                let value: Value = serde_json::from_str(&item.item).map_err(trap)?;
                if !value.is_object() {
                    return Err(trap("plugin output must be an object"));
                }
                if lineage
                    .insert(item.port.clone(), parent.is_some())
                    .is_some_and(|prior| prior != parent.is_some())
                {
                    return Err(trap("inconsistent output lineage"));
                }
                if let Some((parent, _)) = parent {
                    sources.record(&item.port, parent, None)
                }
                items.entry(item.port).or_default().push(value);
            }
        }
    }
    ctx.record_sources(sources);
    Ok(NodeResult::with_errors(items, errors))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn upload_formats_require_explicit_nonduplicated_opt_in() {
        let schema = json!({"uploadFormats":["form-data","raw"]});
        assert!(upload_requirements(&schema, &mut BTreeSet::new()).is_err());
        let mut grants = BTreeSet::from(["binary-upload".to_owned()]);
        for bad in [
            json!(null),
            json!([]),
            json!("raw"),
            json!(["raw", "raw"]),
            json!(["file"]),
        ] {
            assert!(
                upload_requirements(&json!({"uploadFormats":bad}), &mut grants.clone()).is_err()
            );
        }
        upload_requirements(&json!({}), &mut grants).unwrap();
        assert_eq!(grants.len(), 1);
        upload_requirements(&schema, &mut grants).unwrap();
        assert!(grants.contains("binary-upload-form-data") && grants.contains("binary-upload-raw"));
    }

    #[test]
    fn forge_grants_are_explicit_and_never_union_providers() {
        let mut policy = Policy {
            automatic_retry: false,
            requires: BTreeSet::from(["http".into()]),
        };
        let github = json!({"forgeCredential":"githubApi"});
        assert!(forge_requirement(&github, &mut policy.requires).is_err());
        policy.requires.insert("required-http-credential".into());
        assert!(
            forge_requirement(
                &json!({"forgeCredential":"telegramBot"}),
                &mut policy.requires
            )
            .is_err()
        );
        forge_requirement(&json!({}), &mut policy.requires).unwrap();
        assert!(policy.forge().is_none() && policy.operations().next().is_none());
        for (kind, operation) in [
            ("githubApi", "github-api"),
            ("gitlabApi", "gitlab-api"),
            ("forgejoApi", "forgejo-api"),
        ] {
            let mut selected = policy.clone();
            selected.requires.insert("binary-download".into());
            forge_requirement(&json!({"forgeCredential":kind}), &mut selected.requires).unwrap();
            assert_eq!(
                selected.operations().collect::<Vec<_>>(),
                ["binary-download", operation]
            );
            let field = selected.forge().unwrap().fields[0];
            assert!(field.required);
            assert_eq!(field.types[0], kind);
            assert_eq!(&field.types[1..], wormation_nodes::HTTP_CREDENTIALS);
        }
    }

    #[test]
    fn paging_never_funds_writes_or_resets_the_aggregate_limit() {
        let mut budget = PageBudget::default();
        assert_eq!(budget.limit(true), Ok(0));
        budget.items = 15;
        assert_eq!(budget.limit(true), Ok(150));
        budget.start = 980;
        assert_eq!(budget.limit(true), Ok(1024));
        assert!(budget.limit(false).is_err());
        let mut extended = PageBudget {
            extended: true,
            items: 10,
            ..Default::default()
        };
        assert_eq!(extended.limit(true), Ok(1000));
        extended.start = 1000;
        assert_eq!(extended.limit(true), Ok(1024));
        assert!(extended.limit(false).is_err());
        let mut writes = PageBudget {
            extended: true,
            items: 15,
            ..Default::default()
        };
        assert_eq!(writes.limit(false), Ok(15));
        assert!(writes.limit(true).is_err());
    }
    use wormation_nodes::{ItemParents, LineageContext, RunInfo};

    #[test]
    fn mixed_outcomes_preserve_original_items_and_one_to_many_sources() {
        let mut parents = BTreeMap::new();
        let ports = ["main".to_owned()];
        let mut ctx = NodeContext {
            node_id: "test",
            config: &Value::Null,
            inputs: PortItems::from([("main".into(), vec![json!({"n":1}), json!({"n":2})])]),
            run: RunInfo {
                timezone: Default::default(),
                run_id: "run",
                tenant_id: None,
                manual: true,
                input: &Value::Null,
                variables: &Value::Null,
            },
            resumed: false,
            collect_item_errors: true,
            credentials: &wormation_credentials::NoCredentials,
            cancellation: tokio_util::sync::CancellationToken::new(),
            node_outputs: None,
            lineage: Some(LineageContext {
                linked: wormation_expr::LinkedItems {
                    lineage: &[],
                    outputs: &Default::default(),
                },
                parents: &mut parents,
            }),
            ai: None,
        };
        let origin = |index| types::Source {
            port: "main".into(),
            index,
        };
        let failure = || {
            types::Outcome::Failure(types::ItemError {
                origin: origin(0),
                message: "invalid".into(),
            })
        };
        let success = |index| {
            types::Outcome::Item(types::OutputItem {
                origin: Some(origin(index)),
                item: r#"{"ok":true}"#.into(),
                port: "main".into(),
            })
        };
        let result = output(
            &ports,
            1024,
            &mut ctx,
            &ports,
            vec![failure(), success(1), success(1)],
        )
        .unwrap();
        let NodeResult::OutputWithErrors {
            output: items,
            errors,
        } = result
        else {
            panic!("expected partial errors")
        };
        assert_eq!(items["main"].len(), 2);
        assert_eq!(errors[0].item, json!({"n":1}));
        assert_eq!(errors[0].error, "item 0: invalid");
        ctx.collect_item_errors = false;
        assert!(output(&ports, 1024, &mut ctx, &ports, vec![failure()]).is_err());
        assert!(output(&ports, 1024, &mut ctx, &ports, vec![success(2)]).is_err());
        assert!(output(&ports, 1, &mut ctx, &ports, vec![success(1)]).is_err());
        assert_eq!(
            parents["main"],
            [ItemParents::One((0, 1)), ItemParents::One((0, 1))]
        );
    }
}
