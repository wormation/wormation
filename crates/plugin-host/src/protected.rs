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
mod scoped;
use scoped::Profile;

pub const INPUT: &str = "protected-input";
pub const CAPTURE: &str = "protected-capture";
pub const CONSUME: &str = "protected-consume";
pub const SCOPED: &str = "protected-forgejo-v2";
pub const READ: &str = "protected-read";
pub const SIGN: &str = "protected-forgejo-sign";
pub const DENIED: &str =
    "Protected request denied. Check the selected binding, target and permissions.";
pub const UNCERTAIN: &str = "Protected write outcome unknown. Ask an administrator to check or revoke the remote effect and reconcile the binding before retrying.";

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Action {
    UpdateRepoSecret,
    UserCreateToken,
    RegisterRepoRunner,
    DeclareRepoRunner,
    VerifyToken,
    Exchange,
    #[serde(skip)]
    Scoped(Profile),
}

pub fn allows(profile: &Value, name: &str) -> bool {
    !name.is_empty()
        && (profile == name
            || profile
                .as_array()
                .is_some_and(|list| list.iter().any(|a| a == name)))
}

pub(super) fn profile(value: &Value) -> Result<Action> {
    if let Some(name) = value.as_str() {
        return Ok(serde_json::from_value(json!(name))?);
    }
    let list = value.as_array().context(DENIED)?;
    ensure!((1..=16).contains(&list.len()), DENIED);
    let mut names = BTreeSet::new();
    let first = Profile::parse(list[0].as_str().context(DENIED)?).context(DENIED)?;
    for item in list {
        let name = item.as_str().context(DENIED)?;
        let p = Profile::parse(name).context(DENIED)?;
        ensure!(
            names.insert(name) && p.group() == first.group() && p.auth() == first.auth(),
            DENIED
        );
    }
    Ok(Action::Scoped(first))
}

impl Action {
    pub fn parse(name: &str) -> Result<Self> {
        if let Some(p) = Profile::parse(name) {
            return Ok(Self::Scoped(p));
        }
        Ok(serde_json::from_value(json!(name))?)
    }

    fn input(self) -> bool {
        matches!(self, Self::UpdateRepoSecret | Self::Exchange)
            || matches!(self,Self::Scoped(p) if p.input())
    }
    fn capture(self) -> bool {
        matches!(
            self,
            Self::UserCreateToken | Self::RegisterRepoRunner | Self::Exchange
        ) || matches!(self,Self::Scoped(p) if p.capture())
    }
    fn auth(self) -> &'static str {
        match self {
            Self::UserCreateToken | Self::Exchange => "httpBasic",
            Self::DeclareRepoRunner => "forgejoRunner",
            Self::Scoped(p) => p.auth(),
            _ => "forgejoApi",
        }
    }
    pub(super) fn fields(self) -> &'static [CredentialField] {
        if self.auth() == "forgejoActor" {
            &[CredentialField {
                field: "credential",
                types: &["forgejoActor"],
                required: true,
            }]
        } else if self.auth() == "forgejoJob" {
            &[CredentialField {
                field: "credential",
                types: &["forgejoJob"],
                required: true,
            }]
        } else if self.auth() == "forgejoOAuthClient" {
            &[CredentialField {
                field: "credential",
                types: &["forgejoOAuthClient"],
                required: true,
            }]
        } else if self.auth() == "forgejoRegistration" {
            &[CredentialField {
                field: "credential",
                types: &["forgejoRegistration"],
                required: true,
            }]
        } else if self.auth() == "forgejoRunner" {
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
        if let Self::Scoped(p) = self {
            requires.insert(SCOPED.into());
            if p.signing() {
                requires.insert(SIGN.into());
            }
            if p.read() {
                requires.insert(READ.into());
            }
            if p.consume() {
                requires.insert(CONSUME.into());
            }
        }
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
    fn operations(self) -> Vec<String> {
        let mut grants = BTreeSet::new();
        self.requirements(&mut grants);
        grants.into_iter().collect()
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
    #[serde(default)]
    pub page: u32,
    #[serde(default)]
    pub limit: u32,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub endpoint: String,
    #[serde(default)]
    pub challenge: String,
}

fn valid_scopes(scopes: &[String]) -> Result<()> {
    ensure!(
        (1..=16).contains(&scopes.len())
            && scopes.iter().all(|s| matches!(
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
            && scopes.iter().collect::<BTreeSet<_>>().len() == scopes.len(),
        DENIED
    );
    Ok(())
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
    fn remote(&self) -> Option<&str> {
        self.endpoint.strip_prefix("https://")?.split('/').next()
    }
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
        if let Action::Scoped(p) = action {
            return p.request(self, meta, &format!("{base}/api/v1"), host);
        }
        ensure!(
            self.email.is_empty()
                && self.endpoint.is_empty()
                && self.page == 0
                && self.limit == 0
                && self.challenge.is_empty(),
            DENIED
        );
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
                ensure!(identifier(&self.account) && identifier(name), DENIED);
                valid_scopes(&self.scopes)?;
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
            Action::Scoped(_) => unreachable!(),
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
    if meta.kind == "forgejoJob" {
        ensure!(
            meta.created_at > chrono::Utc::now() - chrono::Duration::minutes(15),
            DENIED
        );
    }
    let request = review.target.request(action, &meta.public_meta)?;
    let mut dest = PublicMeta::from([("baseUrl".to_owned(), review.target.base_url.clone())]);
    let kind = if let Action::Scoped(p) = action {
        p.destination(&review.target, &mut dest)
    } else if action == Action::RegisterRepoRunner {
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
        target: serde_json::to_value(&review.target)?,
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
            operations: &action.operations(),
            issuers: match action {
                Action::DeclareRepoRunner => &["registerRepoRunner", "enrollRepoRunner"],
                Action::Scoped(p) => p.issuers(),
                _ => &[],
            },
            endpoint: review.target.remote(),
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
            let scope = [
                "baseUrl", "owner", "repo", "account", "name", "email", "endpoint",
            ]
            .into_iter()
            .filter_map(|k| t[k].as_str().filter(|s| !s.is_empty()))
            .collect::<Vec<_>>()
            .join("/");
            let paging = if t["page"].as_u64().unwrap_or(0) + t["limit"].as_u64().unwrap_or(0) > 0 {
                format!(" · page {} limit {}", t["page"], t["limit"])
            } else {
                String::new()
            };
            let label = format!(
                "{} · {} · {}{} · {}",
                b.action, scope, t["scopes"], paging, b.id
            );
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
    if node.owner().is_none()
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
    if binding.action == "userVerifyGPGKey"
        && let Some(id) = binding.target["challenge"]
            .as_str()
            .and_then(|v| v.parse().ok())
    {
        refs.push(Reference {
            id,
            allowed_types: vec!["forgejoGpgChallenge".into()],
        });
    }
    if let Some(id) = binding.source {
        refs.push(Reference {
            id,
            allowed_types: vec!["protectedValue".into()],
        });
    }
    if let Some(id) = binding.destination {
        refs.push(Reference {
            id,
            allowed_types: vec![
                "forgejoApi".into(),
                "forgejoRunner".into(),
                "forgejoRegistration".into(),
                "forgejoOAuthClient".into(),
                "forgejoGpgChallenge".into(),
            ],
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
    if let Action::Scoped(p) = action {
        return p.project(target, status, body);
    }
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

pub(super) struct ResultItems {
    pub status: u16,
    pub receipt: Value,
    pub rows: Vec<Value>,
}

pub(super) async fn dispatch(
    node: &ComponentNode,
    ctx: &NodeContext<'_>,
    item: i32,
    req: HttpRequest,
    limit: usize,
) -> Result<ResultItems> {
    let binding = selected(node, ctx.config).map_err(anyhow::Error::msg)?;
    let (pool, tenant, installation, dev) = node.owner().context(DENIED)?;
    let action = Action::parse(&binding.action)?;
    let target: Target = serde_json::from_value(binding.target.clone())?;
    let meta = credentials::get(
        pool,
        Address {
            tenant,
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
    let operations = action.operations();
    for op in &operations {
        if let Some(build) = dev {
            super::extended::dev_authority(
                pool,
                tenant,
                installation,
                build,
                Some(claim),
                &binding.kind,
                Some(op),
            )
            .await
            .map_err(anyhow::Error::msg)?;
            continue;
        }
        ensure!(
            wormation_db::plugin_network::active_invocation(
                pool,
                tenant,
                installation,
                claim,
                &binding.kind,
                Some(op)
            )
            .await?,
            DENIED
        );
    }
    let mut auth = ctx.credentials.protected(binding.id, binding.auth).await?;
    ensure!(
        auth.kind == action.auth() && auth.public == meta.public_meta.0,
        DENIED
    );
    let mut body = request.public;
    let signing = matches!(action,Action::Scoped(p) if p.signing());
    if let Action::Scoped(p) = action
        && signing
    {
        body = p.activity(&target);
    }
    if auth.kind == "forgejoJob" {
        ensure!(
            request.method == "GET"
                && request.url == format!("{}/api/v1/actions/run", target.base_url)
                && meta.created_at > chrono::Utc::now() - chrono::Duration::minutes(15),
            DENIED
        );
        // Use the ordinary Forgejo authorization encoding only after the
        // dedicated credential, origin, age and exact job route have matched.
        auth.kind = "forgejoApi".into();
    }
    let mut revision = None;
    if let Some(id) = binding.source {
        revision = Some(
            credentials::get(
                pool,
                Address {
                    tenant,
                    credential: id,
                },
            )
            .await?
            .context(DENIED)?
            .updated_at,
        );
        let value = ctx.credentials.protected(binding.id, id).await?;
        ensure!(value.kind == "protectedValue", DENIED);
        let field = match action {
            Action::Scoped(p) => p.input_field(&mut body),
            _ => &mut body["data"],
        };
        let input = value
            .secrets
            .get("value")
            .filter(|v| !v.is_empty() && v.len() <= 65536)
            .context(DENIED)?;
        *field = if matches!(action,Action::Scoped(p) if p.proof()) {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Proof {
                challenge: String,
                armored_signature: String,
            }
            let proof: Proof = serde_json::from_str(input)?;
            let issued = ctx
                .credentials
                .protected(binding.id, target.challenge.parse()?)
                .await?;
            ensure!(
                issued.kind == "forgejoGpgChallenge"
                    && issued.public.get("keyId") == Some(&target.name)
                    && issued.public.get("baseUrl") == Some(&target.base_url)
                    && issued.secrets.get("challenge") == Some(&proof.challenge)
                    && proof
                        .armored_signature
                        .starts_with("-----BEGIN PGP SIGNATURE-----")
                    && proof
                        .armored_signature
                        .trim_end()
                        .ends_with("-----END PGP SIGNATURE-----")
                    && !proof.armored_signature.contains(&proof.challenge),
                DENIED
            );
            json!(proof.armored_signature)
        } else {
            json!(input)
        };
    }
    let enroll = matches!(action,Action::Scoped(p) if p.enroll());
    let check_client = matches!(action,Action::Scoped(p) if p.check_client());
    if enroll {
        body["token"] = json!(auth.secrets.get("token").context(DENIED)?);
    }
    let key = if action.capture() {
        Some(ctx.credentials.capture_key().context(DENIED)?)
    } else {
        None
    };
    let (hosts, ranges) = wormation_db::plugin_network::for_request(
        pool,
        tenant,
        installation,
        Some(binding.auth),
        None,
        None,
    )
    .await?
    .context(DENIED)?;
    ensure!(hosts.contains(&request.host), DENIED);
    if let Some(remote) = target.remote() {
        ensure!(
            hosts.iter().any(|host| host == remote) && node.hosts.contains(remote),
            DENIED
        );
    }
    let mut req = HttpRequest {
        method: req.method,
        url: req.url,
        headers: vec![],
        body: None,
    };
    if check_client {
        req.headers.push((
            "content-type".into(),
            "application/x-www-form-urlencoded".into(),
        ));
        req.body = Some(b"token=wormation-validation".to_vec());
    } else if !body.is_null() {
        req.headers.push((
            "content-type".into(),
            if signing {
                "application/activity+json"
            } else {
                "application/json"
            }
            .into(),
        ));
        req.body = Some(serde_json::to_vec(&body)?);
    }
    let dispatch = db::Dispatch {
        dev,
        operations: &operations,
        endpoint: target.remote(),
        host: &request.host,
        tenant,
        binding,
        claim,
        node: ctx.node_id,
        item,
        source_revision: revision,
    };
    let network = Network::scoped(ranges);
    let allowed = HashSet::from([request.host.clone()]);
    let runner =
        action == Action::DeclareRepoRunner || matches!(action,Action::Scoped(p) if p.declare());
    let mut prepared = network
        .prepare(
            &allowed,
            req,
            (!runner && !enroll && !check_client && !signing).then_some(&auth),
            None,
        )
        .map_err(anyhow::Error::msg)?;
    if runner {
        prepared.runner(&auth)?;
    }
    if enroll {
        prepared.enroll()?;
    }
    if check_client {
        prepared.introspect(&auth)?;
    }
    if signing {
        prepared.sign_forgejo(&auth)?;
    }
    let read = matches!(action,Action::Scoped(p) if p.read());
    if read {
        dispatch.check_read(pool, false).await?;
    } else {
        dispatch.begin(pool).await?;
    }
    let result = async {
        let (mut response, _) = Network::dispatch(prepared)
            .await
            .map_err(anyhow::Error::msg)?;
        ensure!(
            ["sha1", "token", "client_secret", "client_id"]
                .iter()
                .all(|key| !response.headers().contains_key(*key)),
            UNCERTAIN
        );
        let status = response.status().as_u16();
        if matches!(action, Action::Scoped(_)) && !matches!(status, 204) {
            ensure!(
                response.headers().get_all("content-type").iter().count() == 1
                    && response.headers()["content-type"]
                        .to_str()?
                        .split(';')
                        .next()
                        .is_some_and(|m| if matches!(action,Action::Scoped(p) if p.challenge()) {
                            m.trim() == "text/plain"
                        } else {
                            m.trim().eq_ignore_ascii_case("application/json")
                                || (signing
                                    && matches!(
                                        m.trim(),
                                        "application/activity+json" | "application/ld+json"
                                    ))
                                || (status == 201 && action.input() && m.trim() == "text/plain")
                        }),
                DENIED
            );
        }
        let mut bytes = zeroize::Zeroizing::new(Vec::new());
        while let Some(chunk) = response.chunk().await? {
            ensure!(
                bytes.len() + chunk.len() <= limit.min(2 * 1024 * 1024),
                UNCERTAIN
            );
            bytes.extend_from_slice(&chunk);
        }
        if let Action::Scoped(p) = action
            && p.read()
        {
            let rows = p.rows(&target, status, &bytes)?;
            dispatch.check_read(pool, true).await?;
            return Ok(ResultItems {
                status,
                receipt: json!({"completed":true}),
                rows,
            });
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
                        tenant,
                        credential: binding.destination.context(UNCERTAIN)?,
                    },
                    &fields,
                )?,
            ))
        } else {
            None
        };
        dispatch.finish(pool, &receipt, sealed).await?;
        Ok::<_, anyhow::Error>(ResultItems {
            status,
            rows: vec![receipt.clone()],
            receipt,
        })
    }
    .await;
    result.map_err(|_| anyhow::anyhow!(if read { DENIED } else { UNCERTAIN }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target() -> Target {
        serde_json::from_value(json!({"baseUrl":"https://git.example.org/forge"})).unwrap()
    }

    #[test]
    fn closed_profiles_keep_legacy_grants_and_separate_auth_and_effects() {
        assert_eq!(
            profile(&json!("updateRepoSecret")).unwrap().operations(),
            ["protected-input"]
        );
        for invalid in [
            json!("updateUserSecret"),
            json!(["updateRepoSecret"]),
            json!([]),
            json!(["userGetTokens", "adminListUserAccessTokens"]),
            json!(["repoListHooks", "repoCreateHook"]),
            json!(["repoGetHook", "repoGetHook"]),
            json!(["unknown"]),
        ] {
            assert!(profile(&invalid).is_err());
        }
        let list = json!(["repoListHooks", "adminGetHook"]);
        assert!(allows(&list, "adminGetHook") && !allows(&list, "userGetHook"));
        assert_eq!(profile(&list).unwrap().operations(), [SCOPED, READ]);
        let enroll = profile(&json!(["enrollUserRunner"])).unwrap();
        assert_eq!(enroll.operations(), [CAPTURE, CONSUME, SCOPED]);
    }

    #[test]
    fn only_approved_scopes_and_endpoints_are_valid() {
        let mut t = target();
        let mut meta = PublicMeta::from([("baseUrl".to_owned(), t.base_url.clone())]);
        t.owner = "team".into();
        t.name = "builder".into();
        let org = Profile::parse("orgGetRunnerRegistrationToken").unwrap();
        org.destination(&t, &mut meta);
        assert!(
            t.request(Action::parse("enrollOrgRunner").unwrap(), &meta)
                .is_ok()
        );
        t.owner.clear();
        assert!(
            t.request(Action::parse("enrollUserRunner").unwrap(), &meta)
                .is_err()
        );
        t.name.clear();
        let create = Action::parse("userCreateHook").unwrap();
        for bad in [
            "https://user:pass@example.org",
            "http://example.org",
            "https://example.org?token=x",
            "https://127.0.0.1/hook",
            "https://example.org/../hook",
        ] {
            t.endpoint = bad.into();
            assert!(t.request(create, &meta).is_err());
        }
        t.endpoint = "https://example.org/hook".into();
        assert!(t.request(create, &meta).is_ok());
        t.page = 1;
        assert!(t.request(create, &meta).is_err());
    }

    #[test]
    fn projection_validates_details_and_preserves_order_duplicates_and_empty_lists() {
        let t = target();
        let p = Profile::parse("userGetTokens").unwrap();
        let rows=p.rows(&t,200,br#"[{"id":2,"token_last_eight":"sensitive","name":"sensitive"},{"id":1},{"id":1}]"#).unwrap();
        assert_eq!(
            rows,
            json!([{"id":2},{"id":1},{"id":1}])
                .as_array()
                .unwrap()
                .clone()
        );
        assert!(p.rows(&t, 200, b"[]").unwrap().is_empty());
        for body in [
            b"{}".as_slice(),
            br#"[{"id":1,"id":2}]"#,
            br#"[{"id":0}]"#,
            br#"[{"id":1},{}]"#,
        ] {
            assert!(p.rows(&t, 200, body).is_err());
        }
        assert!(p.rows(&t, 403, b"[]").is_err());
        let p = Profile::parse("adminGetHook").unwrap();
        let mut t = t;
        t.name = "1".into();
        assert!(p.rows(&t, 200, br#"{"id":2,"active":false}"#).is_err());
    }
}
