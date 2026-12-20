//! Reviewed HTTP profiles. The guest can only request a public operation;
//! the async worker reconstructs it and owns the entire secret-bearing call.
use super::{ComponentNode, host::HttpRequest, http::Network};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashSet};
use wormation_credentials::{Address, PublicMeta, Reference, SecretFields, forge};
use wormation_db::{
    PgPool, Uuid, credentials,
    protected_http::{self as db, Binding},
};
use wormation_nodes::{CredentialField, NodeContext};

pub const INPUT: &str = "protected-input";
pub const CAPTURE: &str = "protected-capture";
pub const CONSUME: &str = "protected-consume";
pub const DENIED: &str =
    "Protected request denied. Check the selected binding, target and permissions.";
pub const UNCERTAIN: &str = "Protected write outcome unknown. Ask an administrator to check or revoke the remote effect and reconcile the binding before retrying.";

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    UpdateRepoSecret,
    UserCreateToken,
    RegisterRepoRunner,
    DeclareRepoRunner,
    VerifyToken,
    Exchange,
}

impl Action {
    pub fn parse(name: &str) -> Result<Self> {
        Ok(serde_json::from_value(json!(name))?)
    }

    fn input(self) -> bool {
        matches!(self, Self::UpdateRepoSecret | Self::Exchange)
    }
    fn capture(self) -> bool {
        matches!(
            self,
            Self::UserCreateToken | Self::RegisterRepoRunner | Self::Exchange
        )
    }
    fn auth(self) -> &'static str {
        match self {
            Self::UserCreateToken | Self::Exchange => "httpBasic",
            Self::DeclareRepoRunner => "forgejoRunner",
            _ => "forgejoApi",
        }
    }
    pub(super) fn fields(self) -> &'static [CredentialField] {
        if self == Self::DeclareRepoRunner {
            &[CredentialField {
                field: "credential",
                types: &["forgejoRunner"],
                required: true,
            }]
        } else if self.auth() == "httpBasic" {
            &[CredentialField {
                field: "credential",
                types: &["httpBasic"],
                required: true,
            }]
        } else {
            &[CredentialField {
                field: "credential",
                types: &["forgejoApi"],
                required: true,
            }]
        }
    }
    pub(super) fn requirements(self, requires: &mut BTreeSet<String>) {
        if self.input() {
            requires.insert(INPUT.into());
        }
        if self.capture() {
            requires.insert(CAPTURE.into());
        }
        if matches!(self, Self::VerifyToken | Self::DeclareRepoRunner) {
            requires.insert(CONSUME.into());
        }
    }
}

/// Each profile has a closed public shape. No path, URL, header, response
/// projection, secret field name or request body can be supplied by a guest.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Target {
    pub base_url: String,
    #[serde(default)]
    pub owner: String,
    #[serde(default)]
    pub repo: String,
    #[serde(default)]
    pub account: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub scopes: Vec<String>,
}

fn identifier(text: &str) -> bool {
    (1..=128).contains(&text.len())
        && text != "."
        && text != ".."
        && text
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

struct Request {
    method: &'static str,
    url: String,
    public: Value,
    host: String,
}

impl Target {
    fn request(&self, action: Action, meta: &PublicMeta) -> Result<Request> {
        let base = forge::root(&self.base_url).context(DENIED)?;
        ensure!(base == self.base_url && !base.ends_with("/api/v1"), DENIED);
        let origin = reqwest::Url::parse(&base)?.origin().ascii_serialization();
        let host = origin.trim_start_matches("https://").to_owned();
        if action.auth() == "httpBasic" {
            ensure!(meta.get("origin") == Some(&origin), DENIED);
        } else {
            ensure!(
                meta.get("baseUrl").and_then(|v| forge::root(v)).as_ref() == Some(&base),
                DENIED
            );
        }
        if matches!(
            action,
            Action::UpdateRepoSecret | Action::RegisterRepoRunner | Action::DeclareRepoRunner
        ) {
            ensure!(identifier(&self.owner) && identifier(&self.repo), DENIED);
        } else {
            ensure!(self.owner.is_empty() && self.repo.is_empty(), DENIED);
        }
        if action != Action::UserCreateToken {
            ensure!(self.account.is_empty() && self.scopes.is_empty(), DENIED);
        }
        let root = format!("{base}/api/v1");
        let repo = format!("{root}/repos/{}/{}/actions", self.owner, self.repo);
        let name = &self.name;
        let (method, url, public) = match action {
            Action::UpdateRepoSecret => {
                ensure!(
                    identifier(name)
                        && name
                            .bytes()
                            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_'),
                    DENIED
                );
                ("PUT", format!("{repo}/secrets/{name}"), json!({}))
            }
            Action::RegisterRepoRunner => {
                ensure!(identifier(name), DENIED);
                ("POST", format!("{repo}/runners"), json!({"name":name}))
            }
            Action::DeclareRepoRunner => {
                ensure!(
                    meta.get("owner") == Some(&self.owner)
                        && meta.get("repo") == Some(&self.repo)
                        && meta.get("name") == Some(name)
                        && identifier(name),
                    DENIED
                );
                (
                    "POST",
                    format!("{base}/api/actions/runner.v1.RunnerService/Declare"),
                    json!({"version":"wormation","labels":[]}),
                )
            }
            Action::UserCreateToken => {
                ensure!(
                    identifier(&self.account)
                        && identifier(name)
                        && (1..=16).contains(&self.scopes.len())
                        && self.scopes.iter().all(|s| matches!(
                            s.split_once(':'),
                            Some((
                                "read" | "write",
                                "user"
                                    | "repository"
                                    | "issue"
                                    | "organization"
                                    | "package"
                                    | "notification"
                                    | "misc"
                                    | "activitypub"
                            ))
                        ))
                        && self.scopes.iter().collect::<BTreeSet<_>>().len() == self.scopes.len(),
                    DENIED
                );
                (
                    "POST",
                    format!("{root}/users/{}/tokens", self.account),
                    json!({"name":name,"scopes":self.scopes}),
                )
            }
            Action::VerifyToken => {
                ensure!(name.is_empty(), DENIED);
                ("GET", format!("{root}/user"), Value::Null)
            }
            // Reserved non-routable service for the combined contract fixture.
            Action::Exchange => {
                ensure!(
                    base == "https://exchange.example" && name.is_empty(),
                    DENIED
                );
                ("POST", format!("{base}/exchange"), json!({}))
            }
        };
        Ok(Request {
            method,
            url,
            public,
            host,
        })
    }
}

pub struct Review {
    pub installation: Uuid,
    pub kind: String,
    pub action: String,
    pub auth: Uuid,
    pub source: Option<Uuid>,
    pub target: Target,
}

pub async fn approve(pool: &PgPool, tenant: Uuid, actor: Uuid, review: Review) -> Result<Uuid> {
    let action = Action::parse(&review.action)?;
    ensure!(action.input() == review.source.is_some(), DENIED);
    let meta = credentials::get(
        pool,
        Address {
            tenant,
            credential: review.auth,
        },
    )
    .await?
    .context(DENIED)?;
    ensure!(meta.kind == action.auth(), DENIED);
    let request = review.target.request(action, &meta.public_meta)?;
    let mut dest = PublicMeta::from([("baseUrl".to_owned(), review.target.base_url.clone())]);
    let kind = if action == Action::RegisterRepoRunner {
        dest.insert("owner".into(), review.target.owner.clone());
        dest.insert("repo".into(), review.target.repo.clone());
        dest.insert("name".into(), review.target.name.clone());
        "forgejoRunner"
    } else {
        "forgejoApi"
    };
    let binding = Binding {
        id: Uuid::new_v4(),
        installation: review.installation,
        kind: review.kind,
        action: review.action,
        target: serde_json::to_value(review.target)?,
        auth: review.auth,
        source: review.source,
        destination: action.capture().then(Uuid::new_v4),
        state: "ready".into(),
    };
    db::approve(
        pool,
        tenant,
        actor,
        db::Approval {
            binding: &binding,
            auth_type: action.auth(),
            auth_public: &meta.public_meta,
            destination: action.capture().then_some((kind, &dest)),
            host: &request.host,
        },
    )
    .await?;
    Ok(binding.id)
}

/// Catalogue access alone does not grant access to connection or binding IDs.
pub fn restrict_catalog(schema: &mut Value, can_read_credentials: bool) {
    if !can_read_credentials && schema.get("protectedHttp").is_some() {
        attach(schema, &[]);
    }
}

pub(super) fn attach(schema: &mut Value, bindings: &[Binding]) {
    let options = bindings
        .iter()
        .map(|b| {
            let t = &b.target;
            let scope = ["baseUrl", "owner", "repo", "account", "name"]
                .into_iter()
                .filter_map(|k| t[k].as_str().filter(|s| !s.is_empty()))
                .collect::<Vec<_>>()
                .join("/");
            let label = format!("{} · {} · {} · {}", b.action, scope, t["scopes"], b.id);
            json!({"value":b.id,"label":label,"credential":b.auth})
        })
        .collect::<Vec<_>>();
    schema["fields"] = json!([
        {"name":"credential","type":"credential","label":"Dedicated connection","required":true},
        {"name":"binding","type":"select","label":"Approved target","runtimeExpression":false,
         "required":true,"options":options,"description":"Review the action and exact target. Writes may change a secret or issue a new credential."},
        {"name":"confirm","type":"select","label":"Confirm this action and target","runtimeExpression":false,
         "required":true,"options":options,"confirmationFor":"binding","description":"Confirm the same binding to authorize the action. Issuance fills a single-use protected destination."}
    ]);
}

pub(super) fn selected<'a>(node: &'a ComponentNode, config: &Value) -> Result<&'a Binding, String> {
    if node.installation.is_none()
        || !config.as_object().is_some_and(|m| m.len() == 3)
        || config["confirm"] != config["binding"]
    {
        return Err(DENIED.into());
    }
    node.protected
        .iter()
        .find(|b| {
            config["binding"] == b.id.to_string() && config["credential"] == b.auth.to_string()
        })
        .ok_or_else(|| DENIED.to_owned())
}

pub(super) fn references(binding: &Binding) -> Vec<Reference> {
    let mut refs = vec![];
    if let Some(id) = binding.source {
        refs.push(Reference {
            id,
            allowed_types: vec!["protectedValue".into()],
        });
    }
    if let Some(id) = binding.destination {
        refs.push(Reference {
            id,
            allowed_types: vec!["forgejoApi".into(), "forgejoRunner".into()],
        });
    }
    refs
}

// Deserialize named fields directly: serde rejects duplicate protected keys.
#[derive(Deserialize)]
struct Issued {
    id: i64,
    uuid: Option<String>,
    token: Option<String>,
    sha1: Option<String>,
}

fn project(
    action: Action,
    status: u16,
    body: &[u8],
    target: &Target,
) -> Result<(Value, Option<SecretFields>)> {
    if action == Action::UpdateRepoSecret {
        ensure!(matches!(status, 201 | 204) && body.is_empty(), UNCERTAIN);
        return Ok((json!({"status":status,"target":target.name}), None));
    }
    ensure!(
        status
            == if action == Action::VerifyToken {
                200
            } else {
                201
            },
        UNCERTAIN
    );
    let data: Issued = serde_json::from_slice(body)?;
    ensure!(data.id > 0, UNCERTAIN);
    let token = match (action, data.sha1, data.token) {
        (Action::UserCreateToken, Some(s), None)
        | (Action::RegisterRepoRunner | Action::Exchange, None, Some(s)) => s,
        (Action::VerifyToken, None, None) => return Ok((json!({"id":data.id}), None)),
        _ => anyhow::bail!(UNCERTAIN),
    };
    ensure!(
        (1..=4096).contains(&token.len()) && token.bytes().all(|b| b.is_ascii_graphic()),
        UNCERTAIN
    );
    let mut fields = std::collections::BTreeMap::from([("token".into(), token)]);
    if action == Action::RegisterRepoRunner {
        let uuid = data.uuid.context(UNCERTAIN)?;
        ensure!(uuid.parse::<Uuid>()?.to_string() == uuid, UNCERTAIN);
        fields.insert("uuid".into(), uuid);
    }
    Ok((
        json!({"id":data.id,"captured":true}),
        Some(SecretFields::from_strings(fields)),
    ))
}

fn declared(status: u16, body: &[u8], auth: &SecretFields) -> Result<Value> {
    #[derive(Deserialize)]
    struct Response {
        runner: Runner,
    }
    #[derive(Deserialize)]
    struct Runner {
        uuid: String,
        id: String,
    }
    ensure!(status == 200, UNCERTAIN);
    let runner = serde_json::from_slice::<Response>(body)?.runner;
    ensure!(auth.get("uuid") == Some(&runner.uuid), UNCERTAIN);
    let id = runner.id.parse::<i64>()?;
    ensure!(id > 0, UNCERTAIN);
    Ok(json!({"id":id,"declared":true}))
}

pub(super) async fn dispatch(
    node: &ComponentNode,
    ctx: &NodeContext<'_>,
    item: i32,
    req: HttpRequest,
    limit: usize,
) -> Result<(u16, Value)> {
    let binding = selected(node, ctx.config).map_err(anyhow::Error::msg)?;
    let (pool, tenant, installation) = node.installation.as_ref().context(DENIED)?;
    let action = Action::parse(&binding.action)?;
    let target: Target = serde_json::from_value(binding.target.clone())?;
    let meta = credentials::get(
        pool,
        Address {
            tenant: *tenant,
            credential: binding.auth,
        },
    )
    .await?
    .context(DENIED)?;
    let request = target.request(action, &meta.public_meta)?;
    let public = if request.public.is_null() {
        None
    } else {
        Some(serde_json::to_vec(&request.public)?)
    };
    ensure!(
        req.headers.is_empty()
            && req.method == request.method
            && req.url == request.url
            && req.body == public
            && limit >= 256
            && node.hosts.contains(&request.host),
        DENIED
    );
    let claim = node.claim.context(DENIED)?;
    let op = if action.input() {
        INPUT
    } else if action.capture() {
        CAPTURE
    } else {
        CONSUME
    };
    ensure!(
        wormation_db::plugin_network::active_invocation(
            pool,
            *tenant,
            *installation,
            claim,
            &binding.kind,
            Some(op)
        )
        .await?,
        DENIED
    );
    let auth = ctx.credentials.protected(binding.id, binding.auth).await?;
    ensure!(
        auth.kind == action.auth() && auth.public == meta.public_meta.0,
        DENIED
    );
    let mut body = request.public;
    let mut revision = None;
    if let Some(id) = binding.source {
        revision = Some(
            credentials::get(
                pool,
                Address {
                    tenant: *tenant,
                    credential: id,
                },
            )
            .await?
            .context(DENIED)?
            .updated_at,
        );
        let value = ctx.credentials.protected(binding.id, id).await?;
        ensure!(value.kind == "protectedValue", DENIED);
        body["data"] = json!(
            value
                .secrets
                .get("value")
                .filter(|v| !v.is_empty() && v.len() <= 65536)
                .context(DENIED)?
        );
    }
    let key = if action.capture() {
        Some(ctx.credentials.capture_key().context(DENIED)?)
    } else {
        None
    };
    let (hosts, ranges) = wormation_db::plugin_network::for_request(
        pool,
        *tenant,
        *installation,
        Some(binding.auth),
        None,
        None,
    )
    .await?
    .context(DENIED)?;
    ensure!(hosts.contains(&request.host), DENIED);
    let mut req = HttpRequest {
        method: req.method,
        url: req.url,
        headers: vec![],
        body: None,
    };
    if !body.is_null() {
        req.headers
            .push(("content-type".into(), "application/json".into()));
        req.body = Some(serde_json::to_vec(&body)?);
    }
    let dispatch = db::Dispatch {
        host: &request.host,
        tenant: *tenant,
        binding,
        claim,
        node: ctx.node_id,
        item,
        source_revision: revision,
    };
    let network = Network::scoped(ranges);
    let allowed = HashSet::from([request.host.clone()]);
    let runner = action == Action::DeclareRepoRunner;
    let mut prepared = network
        .prepare(&allowed, req, (!runner).then_some(&auth), None)
        .map_err(anyhow::Error::msg)?;
    if runner {
        prepared.runner(&auth)?;
    }
    dispatch.begin(pool).await?;
    let result = async {
        let (mut response, _) = Network::dispatch(prepared)
            .await
            .map_err(anyhow::Error::msg)?;
        ensure!(
            !response.headers().contains_key("sha1") && !response.headers().contains_key("token"),
            UNCERTAIN
        );
        let status = response.status().as_u16();
        let mut bytes = zeroize::Zeroizing::new(Vec::new());
        while let Some(chunk) = response.chunk().await? {
            ensure!(
                bytes.len() + chunk.len() <= limit.min(2 * 1024 * 1024),
                UNCERTAIN
            );
            bytes.extend_from_slice(&chunk);
        }
        let (receipt, fields) = if runner {
            (declared(status, &bytes, &auth.secrets)?, None)
        } else {
            project(action, status, &bytes, &target)?
        };
        let sealed = if let Some(fields) = fields {
            let key = key.context(UNCERTAIN)?;
            Some((
                key.id(),
                key.seal_fields(
                    Address {
                        tenant: *tenant,
                        credential: binding.destination.context(UNCERTAIN)?,
                    },
                    &fields,
                )?,
            ))
        } else {
            None
        };
        dispatch.finish(pool, &receipt, sealed).await?;
        Ok::<_, anyhow::Error>((status, receipt))
    }
    .await;
    result.map_err(|_| anyhow::anyhow!(UNCERTAIN))
}
