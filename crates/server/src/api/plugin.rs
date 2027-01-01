use super::parse_id;
use serde_json::{Value, json};
use tonic::{Request, Response, Status};
use wormation_app::marketplace::installation::{self, Confirmation, Disposition, Selection};
use wormation_app::marketplace::{self, Listing, Release, Task};
use wormation_app::plugin_credentials::{self, Change, Preview, Review};
use wormation_auth::Scope;
use wormation_db::plugin_links::Compatibility;
use wormation_db::{Uuid, marketplace as jobs, plugins, team};
use wormation_plugin_host::installer::Package;

use super::{
    db_err,
    pb::{self, plugin_service_server::PluginService},
};
use crate::{AppState, auth};

pub struct PluginApi(AppState);

async fn require_protected_workers(
    pool: &wormation_db::PgPool,
    scoped: bool,
    signing: bool,
) -> Result<(), Status> {
    use wormation_db::workers;
    if !workers::supports(pool, workers::PROTECTED_HTTP)
        .await
        .map_err(db_err)?
        || (scoped
            && !workers::supports(pool, workers::PROTECTED_FORGEJO)
                .await
                .map_err(db_err)?)
        || (signing
            && !workers::supports(pool, workers::FORGEJO_SIGNING)
                .await
                .map_err(db_err)?)
    {
        return Err(Status::failed_precondition(
            "Start a worker and upgrade all live workers before approving protected HTTP",
        ));
    }
    Ok(())
}

pub(crate) fn dev_links_enabled() -> bool {
    #[cfg(all(feature = "plugin-dev-links", debug_assertions))]
    return wormation_plugin_host::dev::enabled();
    #[cfg(not(all(feature = "plugin-dev-links", debug_assertions)))]
    false
}

fn require_dev_links() -> Result<(), Status> {
    if !dev_links_enabled() {
        return Err(Status::unimplemented("development plugin links disabled"));
    }
    Ok(())
}

#[cfg(not(all(feature = "plugin-dev-links", debug_assertions)))]
#[test]
fn link_gate_is_unimplemented_outside_development_builds() {
    assert_eq!(
        require_dev_links().unwrap_err().code(),
        tonic::Code::Unimplemented
    );
}

impl PluginApi {
    pub fn new(state: AppState) -> Self {
        Self(state)
    }

    async fn search_response(
        &self,
        tenant: Uuid,
        page: marketplace::Search,
        instance: Option<Uuid>,
    ) -> Result<pb::SearchPluginsResponse, Status> {
        let versions = plugins::list(&self.0.pool, tenant).await.map_err(db_err)?;
        let instance = instance.map(|id| id.to_string());
        Ok(pb::SearchPluginsResponse {
            quota: page.quota.map(quota),
            stale_age_seconds: page.stale_age_seconds,
            retry_seconds: page.retry_seconds,
            partial: page.partial,
            more: page.more,
            truncated: page.truncated,
            repositories: page
                .repos
                .into_iter()
                .filter(|(_, name, _)| instance.is_some() || !retired_repository(name))
                .map(|(id, name, description)| pb::PluginRepository {
                    id,
                    name,
                    description,
                    installed: versions.iter().any(|v| {
                        v.provenance.as_ref().is_some_and(|p| {
                            let same_origin = match &instance {
                                None => p["instance"].is_null(),
                                Some(source) => p["instance"]["id"] == *source,
                            };
                            same_origin && p["release"]["repository_id"] == id
                        })
                    }),
                })
                .collect(),
        })
    }
}

fn requests(recipes: plugins::Recipes) -> Vec<pb::PluginCredentialRequest> {
    use wormation_credentials::plugin::Auth;
    recipes
        .into_iter()
        .map(|(id, r)| {
            let d = r.definition;
            pb::PluginCredentialRequest {
                token_host: d.auth.token_host().unwrap_or_default().into(),
                id,
                label: d.label,
                origin: d.origin.unwrap_or_default(),
                strategy: match d.auth {
                    Auth::Retired{..}=>"Unsupported credential type".into(),
                    Auth::SecretPath{prefix,path,..}=>format!("POST /{prefix}•••{path}"),
                    Auth::Webhook{paths,query,..}=>format!("POST stored webhook below {}{}",paths.join(" or "),query.map(|q|format!("?{q}")).unwrap_or_default()),
                    Auth::Bearer { .. } => "Bearer".into(),
                    Auth::Basic { .. } => "Basic".into(),
                    Auth::OAuth1 { signature_method, .. } => {
                        let methods: Vec<_> = d
                            .fields
                            .iter()
                            .filter(|f| f.name == signature_method)
                            .flat_map(|f| f.options.iter().map(|o| o.value.as_str()))
                            .collect();
                        format!("OAuth 1.0a, {}", methods.join(" or "))
                    }
                    Auth::Header { name, .. } => format!("Header: {name}"),
                    Auth::OAuth2AuthorizationCode{authorization_url,token_url,scope,routes,permissions,lookup,..}=>{
                        let describe = |scope: &str, routes: &[wormation_credentials::plugin::Route]| {
                            format!("(scope {scope}); {}", routes.iter().map(|r|format!("{} {}",r.method,r.path)).collect::<Vec<_>>().join(", "))
                        };
                        let access = if permissions.is_empty() {
                            describe(&scope, &routes)
                        } else {
                            permissions.iter().map(|p| format!("{}: {}",p.value,describe(&p.scope,&p.routes))).collect::<Vec<_>>().join(" or ")
                        };
                        let picker = lookup.map(|l| {
                            l.paths().map(|(path, choices)| {
                                let permission = if !l.scope.is_empty() { format!("scope {}",l.scope) }
                                    else if choices.is_empty() { "existing scope".into() }
                                    else { format!("access: {}", choices.join(", ")) };
                                format!("; lookup only: GET {path} ({permission})")
                            }).collect::<String>()
                        }).unwrap_or_default();
                        format!("OAuth 2 consent via {authorization_url}, exchange via {token_url} {access}{picker}")
                    },
                    Auth::OAuth2ClientCredentials {
                        token_url,
                        token_path,
                        scope,
                        ..
                    } => {
                        let endpoint = token_url.unwrap_or_else(|| {
                            format!("<Service URL>{}", token_path.unwrap_or_default())
                        });
                        match scope {
                            Some(scope) => {
                                format!("OAuth 2 client credentials via {endpoint} (scope {scope})")
                            }
                            None => format!("OAuth 2 client credentials via {endpoint}"),
                        }
                    }
                },
                fields: d
                    .fields
                    .into_iter()
                    .map(|f| {
                        format!(
                            "{} ({}, {})",
                            f.label,
                            f.name,
                            if f.secret { "secret" } else { "public" }
                        )
                    })
                    .collect(),
                bindings: r
                    .bindings
                    .into_iter()
                    .map(|b| {
                        format!(
                            "{} ({})",
                            b.kinds.join(", "),
                            if b.required { "required" } else { "optional" }
                        )
                    })
                    .collect(),
                test_path: d.test_path.unwrap_or_default(),
            }
        })
        .collect()
}

/// The package icon: a built-in name, or the glyph of `plugin:<name>`.
fn package_icon(icon: &str, icons: &Value) -> (String, Option<pb::IconGlyph>) {
    match icon.strip_prefix(wormation_plugin_host::icon::PREFIX) {
        Some(name) => (
            String::new(),
            icons.get(name).and_then(super::convert::glyph_to_pb),
        ),
        None => (icon.to_owned(), None),
    }
}

fn operations(
    requests: plugins::Operations,
    grants: &plugins::Operations,
) -> Vec<pb::PluginOperation> {
    let mut result = Vec::new();
    for (kind, ops) in requests {
        for operation in ops.into_iter().filter(|op| !plugins::retired_operation(op)) {
            result.push(pb::PluginOperation {
                approved: grants
                    .get(&kind)
                    .is_some_and(|set| set.contains(&operation)),
                kind: kind.clone(),
                operation,
            });
        }
    }
    result
}

// The UI can group declarations only when the installed kinds share one
// required connection type. Keep presentation strings out of that comparison.
fn lookup_review(mut lookups: Value, recipes: &plugins::Recipes) -> String {
    if let Some(kinds) = lookups.as_object_mut() {
        for data in kinds.values_mut() {
            let Some(kind) = data["kind"].as_str() else {
                continue;
            };
            let mut bindings = recipes.iter().flat_map(|(id, recipe)| {
                recipe
                    .bindings
                    .iter()
                    .filter(|b| b.kinds.iter().any(|k| k == kind))
                    .map(move |b| (id, b.required))
            });
            if let Some((id, true)) = bindings.next()
                && bindings.next().is_none()
            {
                data["connectionType"] = Value::String(id.clone());
            }
        }
    }
    lookups.to_string()
}

fn to_pb(version: plugins::Version) -> pb::PluginVersion {
    let (icon, custom_icon) = package_icon(&version.icon, &version.icons);
    pb::PluginVersion {
        credential_provider: version.kinds.is_empty(),
        installation: version.installation.to_string(),
        operations: operations(version.operation_requests, &version.operation_grants),
        lookups_json: lookup_review(version.lookups, &version.credential_recipes),
        compiled_size_bytes: None,
        provider_pin: version.provider_pin.unwrap_or_default(),
        credential_usage: None,
        node_count: None,
        flow_count: None,
        icon,
        custom_icon,
        credential_requests: requests(version.credential_recipes),
        approved_types: version.approved_types,
        origin: version.provenance.as_ref().map(origin),
        package: version.package,
        version: version.version,
        digest: hex::encode(version.digest),
        kinds: version.kinds,
        requested_hosts: version.requested_hosts,
        approved_hosts: version.approved_hosts,
        requests_credential: version.requests_credential,
        allow_credential: version.allow_credential,
        enabled: version.enabled,
        tenant_hosts: version.tenant_hosts,
        hosts_from_credentials: version.hosts_from_credentials,
    }
}

fn origin(value: &Value) -> pb::PluginOrigin {
    let r = &value["release"];
    pb::PluginOrigin {
        instance_id: value["instance"]["id"].as_str().unwrap_or_default().into(),
        instance_name: value["instance"]["name"]
            .as_str()
            .unwrap_or_default()
            .into(),
        base_url: value["instance"]["base_url"]
            .as_str()
            .unwrap_or_default()
            .into(),
        repository: r["repository"].as_str().unwrap_or_default().into(),
        repository_id: r["repository_id"].as_u64().unwrap_or_default(),
        release_id: r["release_id"].as_u64().unwrap_or_default(),
        asset_id: r["asset_id"].as_u64().unwrap_or_default(),
        tag: r["tag"].as_str().unwrap_or_default().into(),
        prerelease: r["prerelease"] == true,
        commit: r["commit"].as_str().unwrap_or_default().into(),
        bundle_digest: value["bundle"].as_str().unwrap_or_default().into(),
        source_id: value["source"].as_str().unwrap_or_default().into(),
        signed: value["package"]["signed"] == true,
        transport: value["transport"].as_str().unwrap_or_default().into(),
    }
}

fn caller<T>(req: &Request<T>) -> Result<(Uuid, Uuid), Status> {
    Ok((
        auth::require_scope(req, Scope::Admin)?.tenant_id,
        auth::session_user(req)?,
    ))
}

fn missing() -> Status {
    Status::not_found("Source or preview missing, changed or expired. Refresh versions.")
}
fn retired_repository(name: &str) -> bool {
    name.eq_ignore_ascii_case("wormation/credential-provider-google")
}

fn curated(p: marketplace::curated::Plugin) -> pb::CuratedPlugin {
    use marketplace::curated::{Kind, Status as Check};
    pb::CuratedPlugin {
        package: p.package,
        name: p.name,
        summary: p.summary,
        category: p.category,
        icon: p.icon,
        credential_provider: p.kind == Kind::CredentialProvider,
        repository: p.repository,
        repository_id: p.repository_id,
        requires: p.requires,
        quality: quality(p.level) as i32,
        tag: p.tested.tag,
        bundle_sha256: p.tested.bundle_sha256,
        tested_wormation: p.tested.wormation,
        tested_date: p.tested.date.to_string(),
        checks: p
            .checks
            .into_iter()
            .map(|c| pb::QualityCheck {
                rule: c.rule,
                status: match c.status {
                    Check::Done => pb::QualityCheckStatus::Done,
                    Check::Todo => pb::QualityCheckStatus::Todo,
                    Check::Exempt => pb::QualityCheckStatus::Exempt,
                } as i32,
                note: c.note,
            })
            .collect(),
        screenshots: p
            .screenshots
            .into_iter()
            .map(|s| pb::CuratedScreenshot {
                sha256: s.sha256,
                thumbnail_sha256: s.thumbnail_sha256,
                width: s.width,
                height: s.height,
                alt: s.alt,
                caption: s.caption,
                release: s.release,
            })
            .collect(),
    }
}
fn quality(level: marketplace::curated::Level) -> pb::PluginQuality {
    use marketplace::curated::Level;
    match level {
        Level::Bronze => pb::PluginQuality::Bronze,
        Level::Silver => pb::PluginQuality::Silver,
        Level::Gold => pb::PluginQuality::Gold,
        Level::Platinum => pb::PluginQuality::Platinum,
    }
}
fn curated_disabled() -> Status {
    Status::failed_precondition("Curated plugins are disabled by the operator")
}
fn refresh_search() -> Status {
    Status::failed_precondition(
        "GitHub search settings changed or the credential is invalid. Refresh Marketplace or upgrade your client.",
    )
}
fn quota(q: jobs::github::Quota) -> pb::SearchQuota {
    pb::SearchQuota {
        limit: q.limit,
        remaining: q.remaining,
        reset_epoch: q.reset_epoch,
    }
}
fn github_update(s: jobs::topics::Summary) -> pb::GithubUpdate {
    pb::GithubUpdate {
        repository_id: s.repository_id,
        repository: s.repository,
        package: s.package,
        stable: s.stable,
        overall: s.overall,
        checked_epoch: s.checked_epoch,
        incomplete: s.incomplete,
    }
}
fn refresh_releases() -> Status {
    Status::failed_precondition(
        "GitHub release settings changed or unavailable. Refresh Marketplace and verify the release credential.",
    )
}
fn limited(limit: marketplace::discovery::Limit) -> Status {
    let mut status = Status::resource_exhausted(limit.to_string());
    let q = limit.quota.unwrap_or_default();
    for (key, value) in [
        ("retry-after", Some(i64::from(limit.seconds))),
        ("x-ratelimit-limit", q.limit.map(i64::from)),
        ("x-ratelimit-remaining", q.remaining.map(i64::from)),
        ("x-ratelimit-reset", q.reset_epoch),
    ] {
        if let Some(n) = value {
            status
                .metadata_mut()
                .insert(key, n.to_string().parse().unwrap());
        }
    }
    status
}

async fn source(
    state: &AppState,
    tenant: Uuid,
    input: pb::PluginSource,
) -> Result<jobs::Source, Status> {
    let url = wormation_app::git::repository(&input.repository).map_err(super::app_err)?;
    let credential_id = if input.credential_id.is_empty() {
        None
    } else {
        let credential = parse_id(&input.credential_id)?;
        let metadata = wormation_db::credentials::get(
            &state.pool,
            wormation_credentials::Address { tenant, credential },
        )
        .await
        .map_err(db_err)?
        .ok_or_else(missing)?;
        if metadata.kind != "httpBasic"
            || metadata
                .public_meta
                .get("origin")
                .and_then(|v| reqwest::Url::parse(v).ok())
                .is_none_or(|o| o.origin() != url.origin())
        {
            return Err(Status::invalid_argument(
                "Select an HTTP Basic credential bound to the exact Git origin",
            ));
        }
        Some(credential)
    };
    if input.name.trim().is_empty()
        || input.name.len() > 100
        || !marketplace::identifier(&input.package)
    {
        return Err(Status::invalid_argument(
            "Provide a source name and expected package ID",
        ));
    }
    Ok(jobs::Source {
        id: if input.revision == 0 {
            Uuid::nil()
        } else {
            parse_id(&input.id)?
        },
        name: input.name.trim().into(),
        repository: url.as_str().trim_end_matches('/').into(),
        package: input.package,
        revision: input.revision,
        credential_id,
    })
}

fn comparison(result: installation::Comparison, data: &Value) -> pb::PluginComparison {
    let installed = result.installed.as_ref();
    pb::PluginComparison {
        disposition: match result.disposition {
            Disposition::New => pb::PluginDisposition::New,
            Disposition::Linkable => pb::PluginDisposition::Linkable,
            Disposition::Blocked => pb::PluginDisposition::Blocked,
            Disposition::AlreadyLinked => pb::PluginDisposition::AlreadyLinked,
            Disposition::Drift => pb::PluginDisposition::Drift,
        } as i32,
        installation: installed
            .map(|e| e.row.installation.to_string())
            .unwrap_or_default(),
        checks: result
            .checks
            .into_iter()
            .map(|(label, failure)| pb::PluginVerification {
                label: label.into(),
                passed: failure.is_none(),
                reason: failure.unwrap_or_default().into(),
            })
            .collect(),
        manifest_digest: data["package"]["manifest"]
            .as_str()
            .unwrap_or_default()
            .into(),
        installed_manifest_digest: installed
            .and_then(|e| e.manifest_hash.as_ref())
            .map(hex::encode)
            .unwrap_or_default(),
        installed_digest: installed
            .map(|e| hex::encode(&e.row.digest))
            .unwrap_or_default(),
        recorded: installed
            .and_then(|e| e.row.provenance.as_ref())
            .map(origin),
        conflicting_sources: result.conflicts.iter().map(origin).collect(),
    }
}

async fn instance(
    state: &AppState,
    tenant: Uuid,
    input: pb::MarketplaceInstance,
) -> Result<jobs::Instance, Status> {
    let name = input.name.trim();
    if name.is_empty()
        || name.chars().count() > 80
        || name.eq_ignore_ascii_case("github")
        || name.eq_ignore_ascii_case("github.com")
        || !matches!(input.provider.as_str(), "forgejo" | "gitlab" | "github")
        || input.id.is_empty() != (input.revision == 0)
    {
        return Err(Status::invalid_argument(
            "Provide a distinct instance name and select a provider",
        ));
    }
    let credential_id = if input.credential_id.is_empty() {
        None
    } else {
        Some(parse_id(&input.credential_id)?)
    };
    let base_url = if let Some(credential) = credential_id {
        let meta = wormation_db::credentials::get(
            &state.pool,
            wormation_credentials::Address { tenant, credential },
        )
        .await
        .map_err(db_err)?
        .ok_or_else(missing)?;
        let root = meta
            .public_meta
            .get("baseUrl")
            .and_then(|v| wormation_credentials::forge::root(v))
            .ok_or_else(|| {
                Status::invalid_argument("Select an API credential with an HTTPS base URL")
            })?;
        if wormation_credentials::forge::Provider::from_kind(&meta.kind)
            .is_none_or(|p| p.name() != input.provider)
            || (!input.base_url.is_empty()
                && wormation_credentials::forge::root(&input.base_url).as_ref() != Some(&root))
        {
            return Err(Status::invalid_argument(
                "Choose an API credential for this exact provider and base URL",
            ));
        }
        root
    } else {
        wormation_credentials::forge::root(&input.base_url).ok_or_else(|| {
            Status::invalid_argument(
                "Enter the HTTPS installation root without credentials, query or fragment",
            )
        })?
    };
    if !marketplace::forge::valid_root(&input.provider, &base_url, credential_id.is_some()) {
        return Err(Status::invalid_argument(
            "Use a GitHub API credential for https://api.github.com or select a different installation URL",
        ));
    }
    let item = jobs::Instance {
        name: name.into(),
        provider: input.provider,
        base_url,
        id: if input.id.is_empty() {
            Uuid::nil()
        } else {
            parse_id(&input.id)?
        },
        credential_id,
        enabled: input.enabled,
        revision: input.revision,
    };
    Ok(item)
}

fn preview(value: &Value) -> Result<pb::PluginVersion, Status> {
    let r: Release = serde_json::from_value(value["release"].clone()).map_err(|_| missing())?;
    let package = &value["package"];
    if plugins::legacy_google_pin(package["provider_pin"].as_str()) {
        return Err(Status::failed_precondition(
            plugins::GOOGLE_PROVIDER_RETIRED,
        ));
    }
    let icon = package_icon(
        package["icon"].as_str().unwrap_or_default(),
        &package["icons"],
    );
    Ok(pb::PluginVersion {
        credential_provider: package["credential_provider"] == true,
        lookups_json: package["lookups"].to_string(),
        operations: operations(
            package
                .get("operations")
                .cloned()
                .map(serde_json::from_value)
                .transpose()
                .map_err(|_| missing())?
                .unwrap_or_default(),
            &Default::default(),
        ),
        provider_pin: package["provider_pin"].as_str().unwrap_or_default().into(),
        credential_requests: requests(match package.get("recipes") {
            Some(value) => serde_json::from_value(value.clone()).map_err(|_| missing())?,
            None => Default::default(),
        }),
        package: r.package,
        version: r.tag.strip_prefix('v').ok_or_else(missing)?.into(),
        digest: package["component"].as_str().ok_or_else(missing)?.into(),
        kinds: serde_json::from_value(package["kinds"].clone()).map_err(|_| missing())?,
        requested_hosts: serde_json::from_value(package["hosts"].clone()).map_err(|_| missing())?,
        requests_credential: package["credential"] == true,
        tenant_hosts: package["tenant_hosts"] == true,
        hosts_from_credentials: package["hosts_from_credentials"] == true,
        icon: icon.0,
        custom_icon: icon.1,
        origin: Some(origin(value)),
        ..Default::default()
    })
}

fn installed(result: plugins::UploadResult) -> Result<pb::PluginVersion, Status> {
    match result {
        plugins::UploadResult::Installed(version) => Ok(to_pb(*version)),
        plugins::UploadResult::MissingProvider => Err(Status::failed_precondition(
            "install the required credential provider with the exact version, contract digest and signing identity first",
        )),
        plugins::UploadResult::Limit => Err(Status::resource_exhausted(
            "tenant can store up to 16 plugin versions",
        )),
        plugins::UploadResult::Conflict => Err(Status::already_exists(
            "this package version is already installed",
        )),
    }
}

fn link_changes(changes: Vec<pb::PluginCredentialChange>) -> Vec<Change> {
    changes
        .into_iter()
        .map(|c| Change {
            id: c.id,
            target_type: c.target_type,
            grant: c.grant,
            revision: c.revision,
            route_review: (!c.route_review.is_empty()).then_some(c.route_review),
            move_here: c.move_here,
        })
        .collect()
}

fn routes_pb(routes: Vec<wormation_credentials::plugin::Route>) -> Vec<pb::PluginRoute> {
    routes
        .into_iter()
        .map(|r| pb::PluginRoute {
            method: r.method,
            path: r.path,
        })
        .collect()
}

#[tonic::async_trait]
impl PluginService for PluginApi {
    async fn lookup_plugin_choices(
        &self,
        req: Request<pb::LookupPluginChoicesRequest>,
    ) -> Result<Response<pb::LookupPluginChoicesResponse>, Status> {
        use wormation_plugin_host::lookups;
        let principal = auth::require_scope(&req, Scope::CredentialsRead)?;
        auth::require_scope(&req, Scope::FlowsWrite)?;
        let caller = wormation_db::plugin_choices::Caller {
            tenant: principal.tenant_id,
            user: principal
                .session_user()
                .ok_or_else(|| Status::permission_denied("Editor session required"))?,
            token: None,
        };
        let input = req.into_inner();
        let request = lookups::Request {
            flow: parse_id(&input.flow_id)?,
            kind: input.kind,
            field: input.field,
            credential: (!input.credential_id.is_empty())
                .then(|| parse_id(&input.credential_id))
                .transpose()?,
            parents: input.parents.into_iter().collect(),
            search: input.search,
            continuation: (!input.continuation.is_empty())
                .then(|| parse_id(&input.continuation))
                .transpose()?,
        };
        let page = lookups::lookup(&self.0.pool, caller, request)
            .await
            .map_err(Status::failed_precondition)?;
        Ok(Response::new(pb::LookupPluginChoicesResponse {
            truncated: page.truncated,
            skipped: page.skipped,
            choices: page
                .choices
                .into_iter()
                .map(|ch| pb::PluginChoice {
                    label: ch.label,
                    value: ch.value,
                    detail: ch.detail,
                })
                .collect(),
            continuation: page
                .continuation
                .map(|id| id.to_string())
                .unwrap_or_default(),
        }))
    }

    async fn list_protected_bindings(
        &self,
        req: Request<pb::ListProtectedBindingsRequest>,
    ) -> Result<Response<pb::ListProtectedBindingsResponse>, Status> {
        let tenant = auth::require_scope(&req, Scope::Admin)?.tenant_id;
        auth::require_scope(&req, Scope::CredentialsRead)?;
        let installation = parse_id(&req.get_ref().installation)?;
        let bindings = wormation_db::protected_http::list(&self.0.pool, tenant, installation)
            .await
            .map_err(db_err)?
            .into_iter()
            .map(|b| {
                let t: wormation_plugin_host::protected::Target = serde_json::from_value(b.target)
                    .map_err(|_| Status::internal("Protected target unavailable"))?;
                Ok(pb::ProtectedBinding {
                    id: b.id.to_string(),
                    kind: b.kind,
                    action: b.action,
                    credential: b.auth.to_string(),
                    source: b.source.map(|id| id.to_string()).unwrap_or_default(),
                    destination: b.destination.map(|id| id.to_string()).unwrap_or_default(),
                    state: b.state,
                    target: Some(pb::ProtectedTarget {
                        base_url: t.base_url,
                        owner: t.owner,
                        repo: t.repo,
                        account: t.account,
                        name: t.name,
                        scopes: t.scopes,
                        page: t.page,
                        limit: t.limit,
                        email: t.email,
                        endpoint: t.endpoint,
                        challenge: t.challenge,
                    }),
                })
            })
            .collect::<Result<_, Status>>()?;
        Ok(Response::new(pb::ListProtectedBindingsResponse {
            bindings,
        }))
    }

    async fn approve_protected_binding(
        &self,
        req: Request<pb::ApproveProtectedBindingRequest>,
    ) -> Result<Response<pb::ApproveProtectedBindingResponse>, Status> {
        use wormation_plugin_host::protected::{self, Review, Target};
        let principal = auth::require_scope(&req, Scope::Admin)?;
        auth::require_scope(&req, Scope::CredentialsRead)?;
        let (tenant, actor) = (principal.tenant_id, principal.user_id);
        let input = req.into_inner();
        let installation = parse_id(&input.installation)?;
        let only = std::collections::HashSet::from([input.kind.as_str()]);
        let registry = self
            .0
            .plugins
            .registry(&self.0.pool, tenant, &self.0.registry, Some(&only))
            .await
            .map_err(|_| Status::failed_precondition("Plugin unavailable"))?;
        let node = registry
            .get(&input.kind)
            .ok_or_else(|| Status::failed_precondition("Enable this plugin version first"))?;
        let profile = &node.descriptor().config_schema["protectedHttp"];
        if !protected::allows(profile, &input.action) {
            return Err(Status::invalid_argument(
                "Action does not match the installed kind",
            ));
        }
        require_protected_workers(
            &self.0.pool,
            profile.is_array(),
            input.action.starts_with("activitypub"),
        )
        .await?;
        let t = input
            .target
            .ok_or_else(|| Status::invalid_argument("Choose a concrete target"))?;
        let id = protected::approve(
            &self.0.pool,
            tenant,
            actor.ok_or_else(|| Status::permission_denied("Sign in as a tenant administrator"))?,
            Review {
                installation,
                kind: input.kind,
                action: input.action,
                auth: parse_id(&input.credential)?,
                source: (!input.source.is_empty())
                    .then(|| parse_id(&input.source))
                    .transpose()?,
                target: Target {
                    base_url: t.base_url,
                    owner: t.owner,
                    repo: t.repo,
                    account: t.account,
                    name: t.name,
                    scopes: t.scopes,
                    page: t.page,
                    limit: t.limit,
                    email: t.email,
                    endpoint: t.endpoint,
                    challenge: t.challenge,
                },
            },
        )
        .await
        .map_err(|_| {
            Status::failed_precondition(
                "Check the dedicated connection, protected input, target and installation grants",
            )
        })?;
        Ok(Response::new(pb::ApproveProtectedBindingResponse {
            id: id.to_string(),
        }))
    }

    async fn retire_protected_binding(
        &self,
        req: Request<pb::RetireProtectedBindingRequest>,
    ) -> Result<Response<pb::RetireProtectedBindingResponse>, Status> {
        let principal = auth::require_scope(&req, Scope::Admin)?;
        auth::require_scope(&req, Scope::CredentialsRead)?;
        let input = req.get_ref();
        if !wormation_db::protected_http::retire(
            &self.0.pool,
            principal.tenant_id,
            principal
                .user_id
                .ok_or_else(|| Status::permission_denied("Sign in as a tenant administrator"))?,
            parse_id(&input.id)?,
            input.reconciled,
        )
        .await
        .map_err(db_err)?
        {
            return Err(Status::failed_precondition(
                "Wait for active requests and reconcile any uncertain write before retiring the binding",
            ));
        }
        Ok(Response::new(pb::RetireProtectedBindingResponse {}))
    }

    async fn get_server_info(
        &self,
        req: Request<pb::GetServerInfoRequest>,
    ) -> Result<Response<pb::GetServerInfoResponse>, Status> {
        use wormation_plugin_host::tenant::CompileState;

        let tenant = auth::principal(&req)?.tenant_id;
        let enabled = dev_links_enabled();
        let builds = if enabled {
            wormation_db::plugins_dev::revisions(&self.0.pool, tenant)
                .await
                .map_err(db_err)?
                .into_iter()
                .map(|(package, revision)| {
                    let digest = revision
                        .split_once(':')
                        .and_then(|(hex_digest, _)| hex::decode(hex_digest).ok())
                        .and_then(|bytes| <[u8; 32]>::try_from(bytes.as_slice()).ok());
                    let value = match digest.map(|d| self.0.plugins.compile_state(d)) {
                        Some(CompileState::Ready) | None => revision,
                        Some(CompileState::Compiling { .. }) => format!("{revision}:compiling"),
                        Some(CompileState::Failed { .. }) => format!("{revision}:failed"),
                        Some(CompileState::Idle) => format!("{revision}:pending"),
                    };
                    (package, value)
                })
                .collect()
        } else {
            Default::default()
        };
        Ok(Response::new(pb::GetServerInfoResponse {
            plugin_dev_links_enabled: enabled,
            builds,
            compiling: self.0.plugins.is_compiling(),
        }))
    }

    async fn list_dev_plugins(
        &self,
        req: Request<pb::ListDevPluginsRequest>,
    ) -> Result<Response<pb::ListDevPluginsResponse>, Status> {
        use wormation_plugin_host::tenant::CompileState;

        require_dev_links()?;
        let (tenant, _) = caller(&req)?;
        let links = wormation_db::plugins_dev::list(&self.0.pool, tenant)
            .await
            .map_err(db_err)?
            .into_iter()
            .map(|l| {
                let (compile_status, compile_message) =
                    match <[u8; 32]>::try_from(l.digest.as_slice()) {
                        Ok(digest) => match self.0.plugins.compile_state(digest) {
                            CompileState::Ready => ("ready", "Component loaded.".to_owned()),
                            CompileState::Compiling { message } => ("compiling", message),
                            CompileState::Failed { message } => ("failed", message),
                            CompileState::Idle => ("", String::new()),
                        },
                        Err(_) => ("", String::new()),
                    };
                let protocol = l.protocol().unwrap_or_default().to_owned();
                let revision = l
                    .approved_policy
                    .as_ref()
                    .map(|_| l.revision.to_string())
                    .unwrap_or_default();
                let (icon, custom_icon) = package_icon(l.icon(), &l.icons);
                pb::DevPlugin {
                    compiled_size_bytes: self.0.plugins.compiled_size(&l.digest),
                    icon,
                    custom_icon,
                    package: l.package,
                    path: l.path,
                    component_path: l.component_path,
                    digest: hex::encode(l.digest),
                    last_built_at: l.last_built_at.to_rfc3339(),
                    last_checked_at: l.last_checked_at.to_rfc3339(),
                    last_error: l.last_error.unwrap_or_default(),
                    failed_digest: l.failed_digest.map(hex::encode).unwrap_or_default(),
                    approved_hosts: l.approved_hosts,
                    compile_status: compile_status.to_owned(),
                    compile_message,
                    protocol,
                    revision,
                    review: None,
                    installation: l.installation.to_string(),
                    kinds: l.kinds,
                }
            })
            .collect();
        Ok(Response::new(pb::ListDevPluginsResponse {
            links,
            reports_compiled_size: true,
        }))
    }

    async fn browse_dev_plugin_directories(
        &self,
        req: Request<pb::BrowseDevPluginDirectoriesRequest>,
    ) -> Result<Response<pb::BrowseDevPluginDirectoriesResponse>, Status> {
        require_dev_links()?;
        caller(&req)?;
        use wormation_plugin_host::directories::{Directory, browse};
        let listing = browse(req.into_inner().path)
            .await
            .map_err(Status::failed_precondition)?;
        let convert = |d: Directory| pb::DevPluginDirectory {
            name: d.name,
            path: d.path,
        };
        Ok(Response::new(pb::BrowseDevPluginDirectoriesResponse {
            current: listing.current.map(convert),
            ancestors: listing.ancestors.into_iter().map(convert).collect(),
            children: listing.children.into_iter().map(convert).collect(),
            unavailable: listing
                .unavailable
                .into_iter()
                .map(|u| pb::UnavailableDevPluginDirectory {
                    path: u.path,
                    reason: u.reason.to_owned(),
                })
                .collect(),
        }))
    }

    async fn link_dev_plugin(
        &self,
        req: Request<pb::LinkDevPluginRequest>,
    ) -> Result<Response<pb::LinkDevPluginResponse>, Status> {
        require_dev_links()?;
        let (tenant, actor) = caller(&req)?;
        let r = req.into_inner();
        let digest = self
            .0
            .plugins
            .link_dev(
                &self.0.pool,
                tenant,
                actor,
                (r.path, r.component_path, r.tenant_hosts),
            )
            .await
            .map_err(|e| Status::invalid_argument(format!("{e:#}")))?;
        Ok(Response::new(pb::LinkDevPluginResponse { digest }))
    }

    async fn preview_dev_plugin(
        &self,
        req: Request<pb::PreviewDevPluginRequest>,
    ) -> Result<Response<pb::PreviewDevPluginResponse>, Status> {
        require_dev_links()?;
        let (tenant, _) = caller(&req)?;
        let r = req.into_inner();
        let p = self
            .0
            .plugins
            .preview_dev(
                &self.0.pool,
                tenant,
                r.path,
                r.component_path,
                r.tenant_hosts,
            )
            .await
            .map_err(|e| Status::invalid_argument(format!("{e:#}")))?;
        Ok(Response::new(pb::PreviewDevPluginResponse {
            package: p.package,
            version: p.version,
            protocol: p.protocol,
            digest: p.digest,
            kinds: p
                .kinds
                .into_iter()
                .map(|k| pb::DevPluginKindAccess {
                    kind: k.kind,
                    requires: k.requires,
                    automatic_retry: k.automatic_retry,
                })
                .collect(),
            hosts: p.hosts,
            tenant_hosts: p.tenant_hosts,
            hosts_from_credentials: p.hosts_from_credentials,
            http_credential: p.http_credential,
            credentials: p
                .credentials
                .into_iter()
                .map(|c| pb::DevPluginCredentialAccess {
                    id: c.id,
                    label: c.label,
                    origin: c.origin,
                    kinds: c.kinds,
                    required: c.required,
                })
                .collect(),
            confirmation: String::new(),
        }))
    }

    async fn review_dev_plugin(
        &self,
        req: Request<pb::ReviewDevPluginRequest>,
    ) -> Result<Response<pb::ReviewDevPluginResponse>, Status> {
        require_dev_links()?;
        caller(&req)?;
        Err(Status::failed_precondition(
            "Development links apply every build automatically and need no review",
        ))
    }

    async fn reload_dev_plugin(
        &self,
        req: Request<pb::ReloadDevPluginRequest>,
    ) -> Result<Response<pb::ReloadDevPluginResponse>, Status> {
        require_dev_links()?;
        let (tenant, _) = caller(&req)?;
        let digest = self
            .0
            .plugins
            .reload_dev(&self.0.pool, tenant, &req.into_inner().package)
            .await
            .map_err(|e| Status::invalid_argument(format!("{e:#}")))?;
        Ok(Response::new(pb::ReloadDevPluginResponse {
            digest,
            review: None,
        }))
    }

    async fn unlink_dev_plugin(
        &self,
        req: Request<pb::UnlinkDevPluginRequest>,
    ) -> Result<Response<pb::UnlinkDevPluginResponse>, Status> {
        require_dev_links()?;
        let (tenant, _) = caller(&req)?;
        if !wormation_db::plugins_dev::unlink(&self.0.pool, tenant, &req.into_inner().package)
            .await
            .map_err(db_err)?
        {
            return Err(Status::not_found("plugin not linked"));
        }
        Ok(Response::new(pb::UnlinkDevPluginResponse {}))
    }

    async fn save_marketplace_instance(
        &self,
        req: Request<pb::SaveMarketplaceInstanceRequest>,
    ) -> Result<Response<pb::SaveMarketplaceInstanceResponse>, Status> {
        let (tenant, actor) = caller(&req)?;
        let item = instance(
            &self.0,
            tenant,
            req.into_inner().instance.ok_or_else(missing)?,
        )
        .await?;
        let id = jobs::save_instance(&self.0.pool, tenant, actor, &item)
            .await
            .map_err(|e| {
                if e.is_unique_violation() {
                    Status::already_exists("Instance name or URL already registered")
                } else {
                    db_err(e)
                }
            })?
            .ok_or_else(missing)?;
        Ok(Response::new(pb::SaveMarketplaceInstanceResponse {
            id: id.to_string(),
        }))
    }
    async fn remove_marketplace_instance(
        &self,
        req: Request<pb::RemoveMarketplaceInstanceRequest>,
    ) -> Result<Response<pb::RemoveMarketplaceInstanceResponse>, Status> {
        let (tenant, actor) = caller(&req)?;
        let i = req.into_inner();
        if !jobs::remove_instance(&self.0.pool, tenant, actor, parse_id(&i.id)?, i.revision)
            .await
            .map_err(db_err)?
        {
            return Err(missing());
        }
        Ok(Response::new(pb::RemoveMarketplaceInstanceResponse {}))
    }
    async fn set_github_search(
        &self,
        req: Request<pb::SetGithubSearchRequest>,
    ) -> Result<Response<pb::SetGithubSearchResponse>, Status> {
        let (tenant, actor) = caller(&req)?;
        let input = req.into_inner();
        let id = (!input.credential_id.is_empty())
            .then(|| parse_id(&input.credential_id))
            .transpose()?;
        let revision = jobs::github::bind(&self.0.pool, tenant, actor, id, input.expected_revision)
            .await
            .map_err(db_err)?
            .ok_or_else(refresh_search)?;
        Ok(Response::new(pb::SetGithubSearchResponse { revision }))
    }

    async fn set_github_releases(
        &self,
        req: Request<pb::SetGithubReleasesRequest>,
    ) -> Result<Response<pb::SetGithubReleasesResponse>, Status> {
        let (tenant, actor) = caller(&req)?;
        let input = req.into_inner();
        let credential = (!input.credential_id.is_empty())
            .then(|| parse_id(&input.credential_id))
            .transpose()?;
        let revision = jobs::github::bind_releases(
            &self.0.pool,
            tenant,
            actor,
            credential,
            input.expected_revision,
        )
        .await
        .map_err(db_err)?
        .ok_or_else(refresh_releases)?;
        Ok(Response::new(pb::SetGithubReleasesResponse { revision }))
    }

    async fn browse_github(
        &self,
        req: Request<pb::BrowseGithubRequest>,
    ) -> Result<Response<pb::BrowseGithubResponse>, Status> {
        let (tenant, _) = caller(&req)?;
        let input = req.into_inner();
        marketplace::terms(&input.query, input.page)
            .map_err(|e| Status::invalid_argument(e.to_string()))?;
        if !marketplace::browse::enabled()
            || jobs::github::binding(&self.0.pool, tenant)
                .await
                .map_err(db_err)?
                .0
                .is_some()
        {
            return Err(refresh_search());
        }
        let data = marketplace::browse::browse(
            &self.0.pool,
            tenant,
            &input.query,
            input.page,
            input.refresh,
            &input.continuation,
        )
        .await
        .map_err(|e| {
            e.downcast_ref::<marketplace::discovery::Limit>()
                .copied()
                .map(limited)
                .unwrap_or_else(|| {
                    Status::unavailable(
                        "Browse unavailable. Refresh repositories or open a repository directly.",
                    )
                })
        })?;
        Ok(Response::new(pb::BrowseGithubResponse {
            results: Some(self.search_response(tenant, data.results, None).await?),
            loaded: data.loaded,
            age_seconds: data.age_seconds,
            continuation: data.continuation,
        }))
    }

    async fn search_plugins(
        &self,
        req: Request<pb::SearchPluginsRequest>,
    ) -> Result<Response<pb::SearchPluginsResponse>, Status> {
        let (tenant, _) = caller(&req)?;
        let input = req.into_inner();
        let binding = jobs::github::binding(&self.0.pool, tenant)
            .await
            .map_err(db_err)?;
        if binding.0.is_some() {
            return Err(refresh_search());
        }
        marketplace::terms(&input.query, input.page)
            .map_err(|e| Status::invalid_argument(e.to_string()))?;
        let page = marketplace::discovery::search(&self.0.pool, &input.query, input.page)
            .await
            .map_err(|e| {
                if let Some(limit) = e.downcast_ref::<marketplace::discovery::Limit>() {
                    limited(*limit)
                } else {
                    Status::unavailable("GitHub search is unavailable. Try again later.")
                }
            })?;
        if jobs::github::binding(&self.0.pool, tenant)
            .await
            .map_err(db_err)?
            != binding
        {
            return Err(refresh_search());
        }
        Ok(Response::new(
            self.search_response(tenant, page, None).await?,
        ))
    }

    async fn list_curated_plugins(
        &self,
        req: Request<pb::ListCuratedPluginsRequest>,
    ) -> Result<Response<pb::ListCuratedPluginsResponse>, Status> {
        caller(&req)?;
        if !marketplace::curated::enabled() {
            return Err(curated_disabled());
        }
        let current = marketplace::curated::list(&self.0.pool, req.get_ref().refresh)
            .await
            .map_err(|_| Status::unavailable("Curated list unavailable. Try again later."))?;
        Ok(Response::new(pb::ListCuratedPluginsResponse {
            generation: current.generation,
            age_seconds: current.age_seconds,
            retry_seconds: current.retry_seconds,
            rules: current
                .catalog
                .rules
                .into_iter()
                .map(|r| pb::QualityRule {
                    id: r.id,
                    level: quality(r.level) as i32,
                    title: r.title,
                })
                .collect(),
            plugins: current.catalog.plugins.into_iter().map(curated).collect(),
        }))
    }

    async fn get_curated_image(
        &self,
        req: Request<pb::GetCuratedImageRequest>,
    ) -> Result<Response<pb::GetCuratedImageResponse>, Status> {
        caller(&req)?;
        if !marketplace::curated::enabled() {
            return Err(curated_disabled());
        }
        let input = req.into_inner();
        let data = marketplace::curated::image(&self.0.pool, &input.package, &input.sha256)
            .await
            .map_err(|_| Status::unavailable("Screenshot unavailable"))?
            .ok_or_else(|| Status::not_found("Screenshot is not part of the curated list"))?;
        Ok(Response::new(pb::GetCuratedImageResponse {
            data: data.to_vec(),
        }))
    }

    async fn list_plugin_sources(
        &self,
        req: Request<pb::ListPluginSourcesRequest>,
    ) -> Result<Response<pb::ListPluginSourcesResponse>, Status> {
        let (tenant, _) = caller(&req)?;
        let sources = jobs::sources(&self.0.pool, tenant).await.map_err(db_err)?;
        let (credential, github_revision) = jobs::github::binding(&self.0.pool, tenant)
            .await
            .map_err(db_err)?;
        let (release, github_release_revision) = jobs::github::releases(&self.0.pool, tenant)
            .await
            .map_err(db_err)?;
        let github_updates = if marketplace::public_enabled() && release.is_none() {
            jobs::topics::installed(&self.0.pool, tenant)
                .await
                .map_err(db_err)?
                .into_iter()
                .map(github_update)
                .collect()
        } else {
            vec![]
        };
        Ok(Response::new(pb::ListPluginSourcesResponse {
            github_release_credential_id: release.map(|id| id.to_string()).unwrap_or_default(),
            github_release_revision,
            github_updates,
            github_browse_enabled: marketplace::browse::enabled() && credential.is_none(),
            github_list_enabled: marketplace::browse::enabled(),
            curated_enabled: marketplace::curated::enabled(),
            github_revision,
            github_credential_id: credential.map(|id| id.to_string()).unwrap_or_default(),
            instances: jobs::instances(&self.0.pool, tenant)
                .await
                .map_err(db_err)?
                .into_iter()
                .map(|s| pb::MarketplaceInstance {
                    id: s.id.to_string(),
                    provider: s.provider,
                    name: s.name,
                    base_url: s.base_url,
                    enabled: s.enabled,
                    revision: s.revision,
                    credential_id: s.credential_id.map(|c| c.to_string()).unwrap_or_default(),
                })
                .collect(),
            discovery_enabled: marketplace::public_enabled(),
            sources: sources
                .into_iter()
                .map(|s| pb::PluginSource {
                    id: s.id.to_string(),
                    name: s.name,
                    package: s.package,
                    repository: s.repository,
                    revision: s.revision,
                    credential_id: s.credential_id.map(|c| c.to_string()).unwrap_or_default(),
                })
                .collect(),
        }))
    }

    async fn save_plugin_source(
        &self,
        req: Request<pb::SavePluginSourceRequest>,
    ) -> Result<Response<pb::SavePluginSourceResponse>, Status> {
        let (tenant, actor) = caller(&req)?;
        let item = source(
            &self.0,
            tenant,
            req.into_inner().source.ok_or_else(missing)?,
        )
        .await?;
        let id = jobs::save(&self.0.pool, tenant, actor, &item)
            .await
            .map_err(|e| {
                if e.is_unique_violation() {
                    Status::already_exists("Source name or repository is already registered")
                } else {
                    db_err(e)
                }
            })?
            .ok_or_else(missing)?;
        Ok(Response::new(pb::SavePluginSourceResponse {
            id: id.to_string(),
        }))
    }

    async fn remove_plugin_source(
        &self,
        req: Request<pb::RemovePluginSourceRequest>,
    ) -> Result<Response<pb::RemovePluginSourceResponse>, Status> {
        let (tenant, actor) = caller(&req)?;
        if !jobs::remove(&self.0.pool, tenant, actor, parse_id(&req.get_ref().id)?)
            .await
            .map_err(db_err)?
        {
            return Err(missing());
        }
        Ok(Response::new(pb::RemovePluginSourceResponse {}))
    }

    async fn fetch_plugin(
        &self,
        req: Request<pb::FetchPluginRequest>,
    ) -> Result<Response<pb::FetchPluginResponse>, Status> {
        use pb::fetch_plugin_request::Target;
        let (tenant, actor) = caller(&req)?;
        let input = req.into_inner();
        let (page, prerelease) = (input.page, input.prerelease);
        if page >= 1000 {
            return Err(Status::invalid_argument("Too many pages"));
        }
        let mut forge = None;
        let mut release_revision = None;
        let (src, task) = match input.target.ok_or_else(missing)? {
            Target::OpenGithubRepository(repo) => {
                if retired_repository(&repo) {
                    return Err(Status::failed_precondition(
                        plugins::GOOGLE_PROVIDER_RETIRED,
                    ));
                }
                if page != 0 || !marketplace::repo_name(&repo) {
                    return Err(Status::invalid_argument("Enter owner/repository"));
                }
                let id = marketplace::browse::open(
                    &self.0.pool,
                    tenant,
                    actor,
                    repo,
                    prerelease,
                    input.expected_release_revision,
                )
                .await
                .map_err(|_| refresh_releases())?;
                return Ok(Response::new(pb::FetchPluginResponse {
                    id: id.to_string(),
                }));
            }
            Target::PublicGithub(input) => {
                marketplace::terms(&input.query, page)
                    .map_err(|e| Status::invalid_argument(e.to_string()))?;
                let (credential, revision) = jobs::github::binding(&self.0.pool, tenant)
                    .await
                    .map_err(db_err)?;
                if credential.is_none() || revision != input.expected_revision {
                    return Err(refresh_search());
                }
                (
                    None,
                    Task::PublicGithub {
                        query: input.query,
                        page,
                        revision,
                        browse: false,
                    },
                )
            }
            Target::PublicGithubBrowse(input) => {
                if !marketplace::public_enabled() {
                    return Err(missing());
                }
                if !marketplace::browse::enabled() {
                    return Err(Status::failed_precondition(
                        "GitHub browsing is disabled by the operator. Search or open a repository instead.",
                    ));
                }
                if page >= 10 {
                    return Err(Status::invalid_argument("Too many browse pages"));
                }
                let (credential, revision) = jobs::github::binding(&self.0.pool, tenant)
                    .await
                    .map_err(db_err)?;
                if credential.is_none() || revision != input.expected_revision {
                    return Err(refresh_search());
                }
                (
                    None,
                    Task::PublicGithub {
                        query: String::new(),
                        page,
                        revision,
                        browse: true,
                    },
                )
            }
            Target::MarketplaceBrowse(input) => {
                if !marketplace::public_enabled() {
                    return Err(missing());
                }
                if page >= 10 {
                    return Err(Status::invalid_argument("Too many browse pages"));
                }
                let id = parse_id(&input.instance_id)?;
                let item = jobs::instance(&self.0.pool, tenant, id, input.revision)
                    .await
                    .map_err(db_err)?
                    .ok_or_else(missing)?;
                forge = Some((id, item.revision));
                (None, Task::Browse { page })
            }
            Target::TestInstance(input) => {
                if !marketplace::public_enabled() {
                    return Err(missing());
                }
                let item = instance(&self.0, tenant, input).await?;
                if item.revision != 0
                    && !jobs::instances(&self.0.pool, tenant)
                        .await
                        .map_err(db_err)?
                        .iter()
                        .any(|s| {
                            s.id == item.id
                                && s.revision == item.revision
                                && s.provider == item.provider
                                && s.base_url == item.base_url
                        })
                {
                    return Err(missing());
                }
                (None, Task::TestInstance(item))
            }
            Target::Marketplace(query) => {
                use pb::marketplace_query::Operation;
                if !marketplace::public_enabled() {
                    return Err(missing());
                }
                let id = parse_id(&query.instance_id)?;
                let item = jobs::instance(&self.0.pool, tenant, id, query.revision)
                    .await
                    .map_err(db_err)?
                    .ok_or_else(missing)?;
                forge = Some((id, item.revision));
                let task = match query.operation.ok_or_else(missing)? {
                    Operation::Search(q)
                        if q.len() <= 100
                            && q.chars().all(|c| c.is_alphanumeric() || " ._-".contains(c)) =>
                    {
                        Task::Search {
                            query: q.trim().into(),
                            page,
                        }
                    }
                    Operation::Repository(r)
                        if r.id > 0 && marketplace::forge::repository(&item.provider, &r.name) =>
                    {
                        Task::Releases {
                            repository: r.name,
                            id: r.id,
                            prerelease,
                            page,
                        }
                    }
                    _ => {
                        return Err(Status::invalid_argument(
                            "Use literal search terms or select a valid repository",
                        ));
                    }
                };
                (None, task)
            }
            Target::Github(repo) => {
                if retired_repository(&repo.name) {
                    return Err(Status::failed_precondition(
                        plugins::GOOGLE_PROVIDER_RETIRED,
                    ));
                }
                if !marketplace::public_enabled()
                    || !marketplace::repo_name(&repo.name)
                    || repo.id == 0
                {
                    return Err(missing());
                }
                let revision = jobs::github::releases(&self.0.pool, tenant)
                    .await
                    .map_err(db_err)?
                    .1;
                if input
                    .expected_release_revision
                    .is_some_and(|v| v != revision)
                {
                    return Err(refresh_releases());
                }
                release_revision = Some(revision);
                (
                    None,
                    Task::Github {
                        repository: repo.name,
                        id: repo.id,
                        allow_cached: input.allow_cached_versions,
                        prerelease,
                        page,
                    },
                )
            }
            Target::Curated(selection) => {
                if !marketplace::curated::enabled() {
                    return Err(curated_disabled());
                }
                let plugin = marketplace::curated::select(
                    &self.0.pool,
                    &selection.package,
                    selection.generation,
                )
                .await
                .map_err(|_| Status::unavailable("Curated list unavailable. Try again later."))?
                .ok_or_else(|| {
                    Status::failed_precondition(
                        "The curated list has changed. Refresh it and try again.",
                    )
                })?;
                let (_, revision) = jobs::github::releases(&self.0.pool, tenant)
                    .await
                    .map_err(db_err)?;
                if input
                    .expected_release_revision
                    .is_some_and(|r| r != revision)
                {
                    return Err(refresh_releases());
                }
                release_revision = Some(revision);
                (
                    None,
                    Task::Curated {
                        repository: plugin.repository,
                        id: plugin.repository_id,
                        package: plugin.package,
                        tag: plugin.tested.tag,
                        sha256: plugin.tested.bundle_sha256,
                    },
                )
            }
            Target::SourceId(id) => {
                let id = parse_id(&id)?;
                let item = jobs::sources(&self.0.pool, tenant)
                    .await
                    .map_err(db_err)?
                    .into_iter()
                    .find(|s| s.id == id)
                    .ok_or_else(missing)?;
                (Some((id, item.revision)), Task::Git { prerelease, page })
            }
            Target::Test(item) => {
                let item = source(&self.0, tenant, item).await?;
                (
                    None,
                    Task::Test {
                        url: item.repository,
                        credential: item.credential_id,
                    },
                )
            }
            Target::Preview(selection) => {
                let job = jobs::job(
                    &self.0.pool,
                    tenant,
                    actor,
                    parse_id(&selection.listing_id)?,
                )
                .await
                .map_err(db_err)?
                .ok_or_else(missing)?;
                if job.source_id.is_none() && !marketplace::public_enabled() {
                    return Err(missing());
                }
                forge = job.instance_id.zip(job.instance_revision);
                if forge.is_none() && job.source_id.is_none() {
                    release_revision = Some(job.release_revision.unwrap_or_default());
                    if input.expected_release_revision.is_some()
                        && input.expected_release_revision != release_revision
                    {
                        return Err(refresh_releases());
                    }
                }
                let listing: Listing = serde_json::from_value(job.result.ok_or_else(missing)?)
                    .map_err(|_| missing())?;
                let release = listing
                    .releases
                    .into_iter()
                    .nth(selection.index as usize)
                    .ok_or_else(missing)?;
                (
                    job.source_id.zip(job.source_revision),
                    Task::Preview(release),
                )
            }
        };
        let id = jobs::enqueue(
            &self.0.pool,
            tenant,
            actor,
            src,
            forge,
            release_revision,
            json!(task),
        )
        .await
        .map_err(db_err)?;
        if id.is_none()
            && let Task::PublicGithub { revision, .. } = task
            && jobs::github::binding(&self.0.pool, tenant)
                .await
                .map_err(db_err)?
                .1
                != revision
        {
            return Err(refresh_search());
        }
        let id = id.ok_or_else(|| {
            Status::resource_exhausted("Fetch queue full or source changed; refresh and retry")
        })?;
        Ok(Response::new(pb::FetchPluginResponse {
            id: id.to_string(),
        }))
    }

    async fn get_plugin_fetch(
        &self,
        req: Request<pb::GetPluginFetchRequest>,
    ) -> Result<Response<pb::GetPluginFetchResponse>, Status> {
        let (tenant, actor) = caller(&req)?;
        let job = jobs::job(&self.0.pool, tenant, actor, parse_id(&req.get_ref().id)?)
            .await
            .map_err(db_err)?
            .ok_or_else(missing)?;
        if let Some(revision) = job.release_revision
            && !marketplace::browse::current_release(&self.0.pool, tenant, revision)
                .await
                .map_err(|_| refresh_releases())?
        {
            return Err(refresh_releases());
        }
        if job.forge_request && !marketplace::public_enabled() {
            return Err(missing());
        }
        if let Some((id, revision)) = job.instance_id.zip(job.instance_revision)
            && jobs::instance(&self.0.pool, tenant, id, revision)
                .await
                .map_err(db_err)?
                .is_none()
        {
            return Err(missing());
        }
        if let Some(revision) = job.github_revision
            && (!marketplace::public_enabled()
                || jobs::github::binding(&self.0.pool, tenant)
                    .await
                    .map_err(db_err)?
                    .1
                    != revision)
        {
            return Err(refresh_search());
        }
        if job.github_revision.is_some() && job.browse_request && !marketplace::browse::enabled() {
            return Err(refresh_search());
        }
        let mut response = pb::GetPluginFetchResponse {
            validation_log: job.validation_log,
            ready: job.result.is_some() || job.error.is_some(),
            error: job.error.unwrap_or_default(),
            expires_at: job.expires_at.to_rfc3339(),
            ..Default::default()
        };
        if !response.ready {
            response.phase = if !job.running {
                pb::PluginFetchPhase::Queued
            } else if job.validating {
                pb::PluginFetchPhase::Validating
            } else {
                pb::PluginFetchPhase::Downloading
            } as i32;
        }
        if let Some(data) = job.result {
            response.quota = serde_json::from_value(data["quota"].clone())
                .ok()
                .map(quota);
            if let Some(deadline) = data["retry_at"].as_i64() {
                let seconds = (deadline - chrono::Utc::now().timestamp())
                    .clamp(0, i64::from(u32::MAX)) as u32;
                response.retry_seconds = Some(seconds);
                response.limit_reason = match data["reason"].as_str() {
                    Some("reserve") => pb::GithubLimitReason::PreviewReserve,
                    Some("core") => pb::GithubLimitReason::Core,
                    _ => pb::GithubLimitReason::Search,
                } as i32;
                response.error = if data["reason"] == "reserve" {
                    format!(
                        "Remaining GitHub requests reserved for Preview. Retry browsing in {seconds} seconds"
                    )
                } else {
                    format!("GitHub rate limit. Retry in {seconds} seconds")
                };
            } else if let Some(search) = data.get("search") {
                let page: marketplace::Search =
                    serde_json::from_value(search.clone()).map_err(|_| missing())?;
                if job.instance_id.is_none() && job.github_revision.is_none() {
                    return Err(missing());
                }
                response.more = page.more;
                response.truncated = page.truncated;
                response.search = Some(self.search_response(tenant, page, job.instance_id).await?);
            } else if data.get("release").is_some() {
                let version = preview(&data)?;
                let mut db = self.0.pool.acquire().await.map_err(super::database_error)?;
                let result = installation::compare(&mut db, tenant, &data, false)
                    .await
                    .map_err(super::app_err)?;
                response.source_change = !result.conflicts.is_empty();
                response.comparison = Some(comparison(result, &data));
                response.preview = Some(version);
            } else if data["tested"] != true {
                if let Some(summary) = data.get("github_update") {
                    let update = github_update(
                        serde_json::from_value(summary.clone()).map_err(|_| missing())?,
                    );
                    response.github_repository = Some(pb::PluginRepository {
                        id: update.repository_id,
                        name: update.repository.clone(),
                        ..Default::default()
                    });
                    response.github_update = Some(update);
                }
                let listing: Listing = serde_json::from_value(data).map_err(|_| missing())?;
                response.warnings = listing.warnings;
                response.more = listing.more;
                response.releases = listing
                    .releases
                    .into_iter()
                    .map(|r| pb::PluginRelease {
                        tag: r.tag,
                        package: r.package,
                        commit: r.commit,
                        prerelease: r.prerelease,
                    })
                    .collect();
            }
        }
        Ok(Response::new(response))
    }

    async fn link_plugin_source(
        &self,
        req: Request<pb::LinkPluginSourceRequest>,
    ) -> Result<Response<pb::LinkPluginSourceResponse>, Status> {
        let (tenant, actor) = caller(&req)?;
        let input = req.into_inner();
        let row = Selection {
            tenant,
            actor,
            preview: parse_id(&input.preview_id)?,
            accept_source_change: input.accept_source_change,
        }
        .link(
            &self.0.pool,
            &self.0.plugins,
            parse_id(&input.expected_installation)?,
        )
        .await
        .map_err(super::app_err)?;
        Ok(Response::new(pb::LinkPluginSourceResponse {
            plugin: Some(to_pb(row)),
        }))
    }

    async fn install_plugin(
        &self,
        req: Request<pb::InstallPluginRequest>,
    ) -> Result<Response<pb::InstallPluginResponse>, Status> {
        let (tenant, actor) = caller(&req)?;
        let id = parse_id(&req.get_ref().preview_id)?;
        let Confirmation {
            mut tx,
            data,
            release: r,
            package,
        } = Selection {
            tenant,
            actor,
            preview: id,
            accept_source_change: req.get_ref().accept_source_change,
        }
        .confirm(&self.0.pool, &self.0.plugins)
        .await
        .map_err(super::app_err)?;
        let mut result = plugins::install(
            &mut tx,
            tenant,
            package.upload(),
            &package.manifest_hash,
            Some(&data),
            package.prepared.signer.as_deref(),
            package.provider(),
        )
        .await
        .map_err(db_err)?;
        plugins::record_capabilities(
            &mut tx,
            tenant,
            &mut result,
            package.operations(),
            &package.prepared.lookups,
        )
        .await
        .map_err(db_err)?;
        wormation_db::triggers::callback_ingress::record(
            &mut tx,
            tenant,
            &result,
            &package.prepared.callback_triggers,
        )
        .await
        .map_err(db_err)?;
        let conflict = if matches!(result, plugins::UploadResult::Conflict) {
            sqlx::query_scalar::<_,bool>("SELECT digest<>$4 OR manifest_hash IS DISTINCT FROM $5 FROM plugin_versions WHERE tenant_id=$1 AND package=$2 AND version=$3")
                .bind(tenant).bind(&r.package).bind(&package.prepared.manifest.version).bind(package.prepared.digest.as_slice())
                .bind(&package.manifest_hash).fetch_one(&mut *tx).await.map_err(super::database_error)?
        } else {
            false
        };
        let outcome = match &result {
            plugins::UploadResult::Installed(_) => "installed",
            plugins::UploadResult::Limit => "quota",
            plugins::UploadResult::MissingProvider => "missing_provider",
            _ if conflict => "conflict",
            _ => "duplicate",
        };
        team::audit(
            &mut *tx,
            tenant,
            Some(actor),
            "plugin.install",
            Some(id),
            &json!({"package":r.package,"tag":r.tag,
            "bundle":data["bundle"],"component":data["package"]["component"],"result":outcome}),
        )
        .await
        .map_err(db_err)?;
        tx.commit().await.map_err(super::database_error)?;
        if conflict {
            return Err(Status::already_exists(
                "Different content or manifest already installed at this version",
            ));
        }
        let mut version = installed(result)?;
        version.origin = Some(origin(&data));
        Ok(Response::new(pb::InstallPluginResponse {
            plugin: Some(version),
        }))
    }
    async fn list_plugins(
        &self,
        req: Request<pb::ListPluginsRequest>,
    ) -> Result<Response<pb::ListPluginsResponse>, Status> {
        let principal = auth::require_scope(&req, Scope::Admin)?;
        let tenant = principal.tenant_id;
        let plugins = plugins::list(&self.0.pool, tenant).await.map_err(db_err)?;
        let counts = if !plugins.is_empty()
            && principal.allows(Scope::FlowsRead)
            && principal.allows(Scope::FlowsWrite)
        {
            Some(plugins::usage(&self.0.pool, tenant).await.map_err(db_err)?)
        } else {
            None
        };
        let inspect = principal.allows(Scope::CredentialsRead)
            && principal.allows(Scope::FlowsRead)
            && principal.allows(Scope::FlowsWrite)
            && plugins
                .iter()
                .any(|v| v.requests_credential || !v.credential_recipes.is_empty());
        let mut usage = std::collections::HashMap::<Uuid, pb::PluginCredentialUsage>::new();
        if inspect {
            for row in wormation_db::plugin_links::usage(&self.0.pool, tenant)
                .await
                .map_err(db_err)?
            {
                let summary = usage.entry(row.installation).or_default();
                summary.used = row.used_count as u64;
                summary.available = row.available_count as u64;
                summary.accounts.push(pb::PluginCredentialAccount {
                    id: row.id.to_string(),
                    name: row.name,
                    flow_count: row.flow_count as u64,
                    available: row.available,
                    shared: row.shared,
                });
            }
        }
        Ok(Response::new(pb::ListPluginsResponse {
            supports_source_link: true,
            reports_compiled_size: true,
            plugins: plugins
                .into_iter()
                .map(|version| {
                    let totals = counts
                        .as_ref()
                        .map(|rows| rows.get(&version.installation).copied().unwrap_or_default());
                    let credential_usage = (inspect
                        && !version.kinds.is_empty()
                        && (version.requests_credential || !version.credential_recipes.is_empty()))
                    .then(|| usage.remove(&version.installation).unwrap_or_default());
                    pb::PluginVersion {
                        compiled_size_bytes: self.0.plugins.compiled_size(&version.digest),
                        credential_usage,
                        node_count: totals.map(|(nodes, _)| nodes as u64),
                        flow_count: totals.map(|(_, flows)| flows as u64),
                        ..to_pb(version)
                    }
                })
                .collect(),
        }))
    }

    async fn upload_plugin(
        &self,
        req: Request<pb::UploadPluginRequest>,
    ) -> Result<Response<pb::UploadPluginResponse>, Status> {
        let tenant = auth::require_scope(&req, Scope::Admin)?.tenant_id;
        let req = req.into_inner();
        if req.manifest_json.len() > wormation_plugin_host::tenant::MAX_MANIFEST {
            return Err(Status::invalid_argument(format!(
                "plugin manifest exceeds {} KiB",
                wormation_plugin_host::tenant::MAX_MANIFEST / 1024
            )));
        }
        let manifest = serde_json::from_str(&req.manifest_json).map_err(|error| {
            Status::invalid_argument(format!("invalid plugin manifest: {error}"))
        })?;
        let package = Package::prepare(&self.0.plugins, manifest, req.component)
            .await
            .map_err(|error| Status::invalid_argument(format!("{error:#}")))?;
        package
            .check_protocol(&self.0.pool)
            .await
            .map_err(|e| Status::failed_precondition(e.to_string()))?;
        let mut tx = self.0.pool.begin().await.map_err(super::database_error)?;
        let mut result = plugins::install(
            &mut tx,
            tenant,
            package.upload(),
            &package.manifest_hash,
            None,
            package.prepared.signer.as_deref(),
            package.provider(),
        )
        .await
        .map_err(db_err)?;
        plugins::record_capabilities(
            &mut tx,
            tenant,
            &mut result,
            package.operations(),
            &package.prepared.lookups,
        )
        .await
        .map_err(db_err)?;
        wormation_db::triggers::callback_ingress::record(
            &mut tx,
            tenant,
            &result,
            &package.prepared.callback_triggers,
        )
        .await
        .map_err(db_err)?;
        tx.commit().await.map_err(super::database_error)?;
        Ok(Response::new(pb::UploadPluginResponse {
            plugin: Some(installed(result)?),
        }))
    }

    async fn list_plugin_credentials(
        &self,
        req: Request<pb::ListPluginCredentialsRequest>,
    ) -> Result<Response<pb::ListPluginCredentialsResponse>, Status> {
        auth::require_scope(&req, Scope::CredentialsRead)?;
        let tenant = auth::require_scope(&req, Scope::Admin)?.tenant_id;
        let r = req.into_inner();
        let page = plugin_credentials::preview(
            &self.0.pool,
            tenant,
            Preview {
                package: r.package,
                version: r.version,
                after: (!r.after.is_empty()).then_some(r.after),
            },
        )
        .await
        .map_err(super::app_err)?;
        Ok(Response::new(pb::ListPluginCredentialsResponse {
            installation: page.installation.to_string(),
            signer: page.signer.unwrap_or_default(),
            next: page.next.map(|id| id.to_string()).unwrap_or_default(),
            candidates: page
                .candidates
                .into_iter()
                .map(|c| pb::PluginCredentialCandidate {
                    source_package: c.source_package,
                    id: c.id.to_string(),
                    name: c.name,
                    origin: c.origin,
                    source_version: c.source_version,
                    target_type: c.target_type,
                    linked: c.linked,
                    reason: c.reason,
                    revision: c.revision,
                    target_version: c.target_version,
                    compatibility: match c.compatibility {
                        Compatibility::Exact => {
                            pb::plugin_credential_candidate::Compatibility::Exact
                        }
                        Compatibility::Routes => {
                            pb::plugin_credential_candidate::Compatibility::Routes
                        }
                        Compatibility::Blocked => {
                            pb::plugin_credential_candidate::Compatibility::Blocked
                        }
                    } as i32,
                    routes: c.routes.map(|r| pb::PluginRouteReview {
                        id: r.id,
                        access: r.routes.access,
                        access_label: r.routes.access_label,
                        added: routes_pb(r.routes.added),
                        removed: routes_pb(r.routes.removed),
                    }),
                })
                .collect(),
        }))
    }

    async fn review_plugin_credentials(
        &self,
        req: Request<pb::ReviewPluginCredentialsRequest>,
    ) -> Result<Response<pb::ReviewPluginCredentialsResponse>, Status> {
        auth::require_scope(&req, Scope::CredentialsRead)?;
        let principal = auth::require_scope(&req, Scope::Admin)?;
        let (tenant, actor) = (principal.tenant_id, principal.user_id);
        let req = req.into_inner();
        plugin_credentials::apply(
            &self.0.pool,
            tenant,
            actor,
            Review {
                installation: req.installation,
                acknowledge_unsigned: req.acknowledge_unsigned,
                changes: link_changes(req.changes),
            },
            None,
        )
        .await
        .map_err(super::app_err)?;
        Ok(Response::new(pb::ReviewPluginCredentialsResponse {}))
    }

    async fn set_plugin_activation(
        &self,
        req: Request<pb::SetPluginActivationRequest>,
    ) -> Result<Response<pb::SetPluginActivationResponse>, Status> {
        let principal = auth::require_scope(&req, Scope::Admin)?;
        let (tenant, actor) = (principal.tenant_id, principal.user_id);
        if !req.get_ref().changes.is_empty() {
            auth::require_scope(&req, Scope::CredentialsRead)?;
        }
        let mut req = req.into_inner();
        for host in &mut req.hosts {
            *host = host.trim().trim_end_matches('.').to_ascii_lowercase();
            if !wormation_plugin_host::tenant::valid_host(host) {
                return Err(Status::invalid_argument(format!(
                    "`{host}` is not an exact HTTPS host; omit scheme, default port, path and wildcards"
                )));
            }
        }
        req.hosts.sort();
        req.hosts.dedup();
        if req.hosts.len() > wormation_plugin_host::tenant::MAX_HOSTS {
            return Err(Status::invalid_argument("approve up to 32 hosts"));
        }
        if req.enabled
            && let Some(version) = plugins::list(&self.0.pool, tenant)
                .await
                .map_err(db_err)?
                .iter()
                .find(|v| v.package == req.package && v.version == req.version)
        {
            if !version.credential_recipes.is_empty()
                && !wormation_db::workers::supports_plugin_credentials(&self.0.pool)
                    .await
                    .map_err(db_err)?
            {
                return Err(Status::failed_precondition(
                    "start a worker and upgrade all live workers to support plugin credentials before enabling this version",
                ));
            }
            let scoped = version
                .operation_requests
                .values()
                .any(|ops| ops.contains(wormation_plugin_host::protected::SCOPED));
            if scoped
                || req
                    .operations
                    .iter()
                    .any(|op| op.approved && op.operation.starts_with("protected-"))
            {
                let signing = version
                    .operation_requests
                    .values()
                    .any(|ops| ops.contains(wormation_plugin_host::protected::SIGN));
                require_protected_workers(&self.0.pool, scoped, signing).await?;
            }
        }
        let mut grants = plugins::Operations::new();
        for op in req.operations.into_iter().filter(|op| op.approved) {
            grants.entry(op.kind).or_default().insert(op.operation);
        }
        let plugin = plugin_credentials::apply(
            &self.0.pool,
            tenant,
            actor,
            Review {
                installation: req.installation,
                acknowledge_unsigned: req.acknowledge_unsigned,
                changes: link_changes(req.changes),
            },
            Some((
                plugins::Activation {
                    approved_types: &req.approved_types,
                    package: &req.package,
                    version: &req.version,
                    enabled: req.enabled,
                    hosts: &req.hosts,
                    credential: req.allow_credential,
                },
                grants,
            )),
        )
        .await
        .map_err(super::app_err)?;
        Ok(Response::new(pb::SetPluginActivationResponse {
            plugin: Some(to_pb(plugin)),
        }))
    }

    async fn inspect_plugin_removal(
        &self,
        req: Request<pb::InspectPluginRemovalRequest>,
    ) -> Result<Response<pb::InspectPluginRemovalResponse>, Status> {
        let tenant = auth::require_scope(&req, Scope::Admin)?.tenant_id;
        let req = req.into_inner();
        let check = wormation_app::plugin_upgrade::inspect(
            &self.0.pool,
            tenant,
            &wormation_app::plugin_upgrade::Pin {
                package: req.package,
                version: req.version,
                digest: req.digest,
            },
        )
        .await
        .map_err(super::app_err)?;
        Ok(Response::new(pb::InspectPluginRemovalResponse {
            installation: check.installation.to_string(),
            draft_nodes: check.draft_nodes as u64,
            published_nodes: check.published_nodes as u64,
            package_nodes: check.package_nodes as u64,
            pending_nodes: check.pending_nodes as u64,
            historical_nodes: check.historical_nodes as u64,
            dependent_credentials: check.dependent_credentials as u64,
            dependent_packages: check.dependent_packages as u64,
        }))
    }

    async fn list_plugin_removal_credentials(
        &self,
        req: Request<pb::ListPluginRemovalCredentialsRequest>,
    ) -> Result<Response<pb::ListPluginRemovalCredentialsResponse>, Status> {
        use pb::plugin_removal_credential::Reason;
        use wormation_db::workers;
        auth::require_scope(&req, Scope::CredentialsRead)?;
        let tenant = auth::require_scope(&req, Scope::Admin)?.tenant_id;
        let r = req.into_inner();
        let after = (!r.after.is_empty())
            .then(|| parse_id(&r.after))
            .transpose()?;
        let pin = parse_id(&r.installation)?;
        let digest =
            hex::decode(&r.digest).map_err(|_| Status::invalid_argument("invalid digest"))?;
        let workers_ready = workers::supports(&self.0.pool, workers::PLUGIN_REUSE)
            .await
            .map_err(db_err)?;
        let (mut rows, versions) = plugins::removal_credentials(
            &self.0.pool,
            tenant,
            &r.package,
            &r.version,
            workers_ready,
            (pin, &digest),
            after,
        )
        .await
        .map_err(db_err)?
        .ok_or_else(|| Status::failed_precondition("installation changed; reload plugins"))?;
        let next = if rows.len() > 25 {
            rows[24].id.to_string()
        } else {
            String::new()
        };
        rows.truncate(25);
        let credentials = rows
            .into_iter()
            .map(|row| {
                let mut targets: Vec<_> = versions
                    .iter()
                    .filter(|v| v.installation != pin)
                    .filter_map(|v| {
                        let guidance = row.guidance(v)?;
                        Some(pb::PluginReuseTarget {
                            package: v.package.clone(),
                            version: v.version.clone(),
                            digest: hex::encode(&v.digest),
                            enabled: v.enabled,
                            type_approved: guidance.type_approved,
                            destination_approved: guidance.destination_approved,
                            linked: guidance.linked,
                            route_review: guidance.route_review,
                        })
                    })
                    .take(4)
                    .collect();
                let more_available = targets.len() > 3;
                targets.truncate(3);
                pb::PluginRemovalCredential {
                    id: row.id.to_string(),
                    name: row.name,
                    reason: (if row.provider_owned {
                        Reason::ProviderOwned
                    } else {
                        Reason::NoActiveAlternative
                    }) as i32,
                    targets,
                    more_available,
                }
            })
            .collect();
        Ok(Response::new(pb::ListPluginRemovalCredentialsResponse {
            credentials,
            next,
            workers_ready,
        }))
    }

    async fn delete_plugin(
        &self,
        req: Request<pb::DeletePluginRequest>,
    ) -> Result<Response<pb::DeletePluginResponse>, Status> {
        let tenant = auth::require_scope(&req, Scope::Admin)?.tenant_id;
        let req = req.into_inner();
        let installation = (!req.installation.is_empty())
            .then(|| parse_id(&req.installation))
            .transpose()?;
        if !plugins::remove(
            &self.0.pool,
            tenant,
            &req.package,
            &req.version,
            installation,
            req.acknowledge_history,
            req.force_draft_nodes,
        )
        .await
        .map_err(db_err)?
        {
            return Err(Status::failed_precondition(
                "version still in use or installation changed; reload plugins and check removal again",
            ));
        }
        Ok(Response::new(pb::DeletePluginResponse {}))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn link_requires_an_admin_user_session() {
        use super::{Scope, Uuid, caller, pb};
        use wormation_auth::{ApiToken, Principal, Role};

        let mut req = tonic::Request::new(pb::LinkPluginSourceRequest::default());
        let mut principal = Principal {
            tenant_id: Uuid::new_v4(),
            user_id: Some(Uuid::new_v4()),
            role: Role::Editor,
            api_token: None,
            email: String::new(),
            display_name: String::new(),
            super_admin: false,
        };
        req.extensions_mut().insert(principal.clone());
        assert_eq!(
            caller(&req).unwrap_err().code(),
            tonic::Code::PermissionDenied
        );
        principal.role = Role::Admin;
        principal.api_token = Some(ApiToken {
            id: Uuid::new_v4(),
            scopes: [Scope::Admin].into(),
        });
        req.extensions_mut().insert(principal.clone());
        assert_eq!(
            caller(&req).unwrap_err().code(),
            tonic::Code::PermissionDenied
        );
        principal.api_token = None;
        req.extensions_mut().insert(principal.clone());
        assert_eq!(
            caller(&req).unwrap(),
            (principal.tenant_id, principal.user_id.unwrap())
        );
    }

    #[test]
    fn lookup_review_requires_one_unambiguous_binding() {
        let recipe = |kinds: &[&str], required: bool| {
            json!({
                "definition": {"id":"api", "label":"API", "fields":[],
                    "auth":{"kind":"bearer", "token":"key"}},
                "bindings":[{"type":"api", "kinds":kinds, "required":required}]
            })
        };
        let recipes = serde_json::from_value(json!({
            "first":recipe(&["files","shared"], true),
            "second":recipe(&["shared"], true),
            "third":recipe(&["optional"], false)
        }))
        .unwrap();
        let mut lookups = json!({
            "a":{"kind":"files","routes":{}}, "b":{"kind":"shared"},
            "c":{"kind":"optional"}, "d":{"kind":"other"}
        });
        let review = super::lookup_review(lookups.clone(), &recipes);
        lookups["a"]["connectionType"] = json!("first");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&review).unwrap(),
            lookups
        );
    }

    #[test]
    fn origin_preserves_forge_prerelease_for_plain_version_tags() {
        let value = json!({"release": {"tag": "v0.1.0", "prerelease": true}});
        assert!(super::origin(&value).prerelease);
        assert!(!super::origin(&json!({"release": {"tag": "v0.1.0"}})).prerelease);
    }

    #[test]
    fn package_icon_is_built_in_or_custom() {
        let icons = json!({"vash": {"viewBox": "0 0 1 1", "children": [{"tag": "rect"}]}});
        assert_eq!(
            super::package_icon("server-cog", &icons),
            ("server-cog".into(), None)
        );
        let (name, glyph) = super::package_icon("plugin:vash", &icons);
        assert!(name.is_empty());
        assert_eq!(glyph.unwrap().children[0].tag, "rect");
        assert_eq!(
            super::package_icon("plugin:gone", &icons),
            (String::new(), None)
        );
        assert_eq!(super::package_icon("", &json!({})), (String::new(), None));
    }
}
