use crate::{PgPool, Result, Uuid};
use wormation_credentials::plugin::Recipe;
pub type Recipes = std::collections::BTreeMap<String, Recipe>;
pub type Operations = std::collections::BTreeMap<String, std::collections::BTreeSet<String>>;

const MAX_PACKAGES: i64 = 16;

pub const GOOGLE_PROVIDER_RETIRED: &str = "The shared Google provider is retired. Install the service plugin with its own Google credential.";

pub fn legacy_google_pin(pin: Option<&str>) -> bool {
    pin.is_some_and(|p| p.starts_with("google@"))
}

pub fn retired_operation(operation: &str) -> bool {
    matches!(operation, "approval" | "signed-response")
}

impl Version {
    pub fn legacy_google(&self) -> bool {
        (self.kinds.is_empty() && self.package == "google")
            || legacy_google_pin(self.provider_pin.as_deref())
    }

    /// Whether a lookup names several connection types.
    pub fn shares_lookups(&self) -> bool {
        self.lookups
            .as_object()
            .into_iter()
            .flat_map(|kinds| kinds.values())
            .filter_map(|kind| kind["routes"].as_object())
            .flat_map(|routes| routes.values())
            .any(|route| route["connection"].is_array())
    }

    /// Skip incompatible installations before compilation so they cannot
    /// prevent other packages in the same tenant from loading.
    pub fn requires_retired_operation(&self) -> bool {
        self.operation_requests
            .values()
            // Development links put the reviewed policy in operation_grants.
            .chain(self.operation_grants.values())
            .flatten()
            .any(|op| retired_operation(op))
            || self.credential_recipes.values().any(|r| {
                matches!(
                    r.definition.auth,
                    wormation_credentials::plugin::Auth::Retired { .. }
                )
            })
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Version {
    #[sqlx(default)]
    pub lookups: serde_json::Value,
    #[sqlx(default, json)]
    pub operation_requests: Operations,
    #[sqlx(default, json)]
    pub operation_grants: Operations,
    #[sqlx(default)]
    pub provider_pin: Option<String>,
    /// Plan 313: revision and reviewed policy of a protocol 0.3 development link.
    #[sqlx(default)]
    pub dev_revision: Option<Uuid>,
    #[sqlx(default)]
    pub dev_policy: Option<serde_json::Value>,
    pub installation: Uuid,
    pub signer: Option<String>,
    #[sqlx(json)]
    pub credential_recipes: Recipes,
    pub approved_types: Vec<String>,
    pub provenance: Option<serde_json::Value>,
    pub package: String,
    pub version: String,
    pub digest: Vec<u8>,
    pub kinds: Vec<String>,
    pub requested_hosts: Vec<String>,
    pub approved_hosts: Vec<String>,
    pub requests_credential: bool,
    pub allow_credential: bool,
    pub enabled: bool,
    /// Administrators may approve hosts beyond `requested_hosts`.
    pub tenant_hosts: bool,
    /// Credentials of origin-less types may point to any public origin.
    pub hosts_from_credentials: bool,
    /// Package icon: a built-in icon name or `plugin:<name>`; empty if unset.
    pub icon: String,
    /// Validated glyph trees by icon name (plan 179).
    pub icons: serde_json::Value,
}

macro_rules! columns {
    () => {
        "installation, signer, provider_pin, package, version, digest, kinds, requested_hosts, approved_hosts,
         requests_credential, allow_credential, enabled, provenance, credential_recipes, approved_types,
         tenant_hosts, hosts_from_credentials, icon, icons, operation_requests, operation_grants, lookups"
    };
}

/// SQL condition on a recipe `r.value` and a host array: a fixed origin must be
/// on an approved host; a credential-supplied origin needs at least one host,
/// unless the version takes its hosts from credentials. An OAuth token URL's
/// host must be approved too.
macro_rules! granted_origin {
    ($hosts:literal) => {
        concat!(
            "((CASE WHEN r.value->'definition' ? 'origin'
               THEN r.value->'definition'->>'origin' = ANY(SELECT 'https://' || h FROM unnest(",
            $hosts,
            ") h)
               ELSE cardinality(",
            $hosts,
            ") > 0 OR hosts_from_credentials END)
             AND (NOT (r.value->'definition'->'auth' ? 'token_url')
               OR substring(r.value->'definition'->'auth'->>'token_url' from '^[a-z][a-z0-9+.-]*://([^/?#:@]+)')
                  = ANY(",
            $hosts,
            "))
             AND (NOT (r.value->'definition'->'auth' ? 'authorization_url')
               OR substring(r.value->'definition'->'auth'->>'authorization_url' from '^https://([^/?#:@]+)')
                  = ANY(",
            $hosts,
            ")))"
        )
    };
}

pub async fn list(pool: &PgPool, tenant: Uuid) -> Result<Vec<Version>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM plugin_versions WHERE tenant_id = $1 ORDER BY package, version"
    ))
    .bind(tenant)
    .fetch_all(pool)
    .await?)
}

/// Recompute the component hash in Postgres, including for disabled installs.
/// A data-only provider stores the contract digest and an empty component.
#[derive(sqlx::FromRow)]
pub struct Evidence {
    #[sqlx(flatten)]
    pub row: Version,
    pub manifest_hash: Option<Vec<u8>>,
    pub component_valid: bool,
    pub dependency_valid: bool,
    pub callbacks: serde_json::Value,
}

pub async fn evidence(
    db: &mut sqlx::PgConnection,
    tenant: Uuid,
    package: &str,
    version: &str,
    lock: bool,
) -> Result<Option<Evidence>> {
    macro_rules! select {
        ($lock:literal) => {
            concat!("SELECT ", columns!(), ", manifest_hash,
                CASE WHEN cardinality(kinds)=0 THEN octet_length(component)=0
                     ELSE sha256(component)=digest END AS component_valid,
                CASE WHEN provider_pin IS NULL OR cardinality(kinds)=0 THEN provider_installation IS NULL
                     ELSE EXISTS (SELECT FROM plugin_versions p WHERE p.tenant_id=v.tenant_id
                          AND p.installation=v.provider_installation AND cardinality(p.kinds)=0
                          AND p.provider_pin=v.provider_pin AND p.signer IS NOT DISTINCT FROM v.signer)
                END AS dependency_valid, coalesce(callback_triggers,'{}') AS callbacks
                FROM plugin_versions v WHERE tenant_id=$1 AND package=$2 AND version=$3", $lock)
        };
    }
    Ok(sqlx::query_as(if lock {
        select!(" FOR UPDATE")
    } else {
        select!("")
    })
    .bind(tenant)
    .bind(package)
    .bind(version)
    .fetch_optional(db)
    .await?)
}

pub async fn origins(
    db: &mut sqlx::PgConnection,
    tenant: Uuid,
    package: &str,
) -> Result<Vec<serde_json::Value>> {
    Ok(sqlx::query_scalar(
        "SELECT provenance FROM plugin_versions
        WHERE tenant_id=$1 AND package=$2 AND provenance IS NOT NULL",
    )
    .bind(tenant)
    .bind(package)
    .fetch_all(db)
    .await?)
}

pub async fn link_source(
    db: &mut sqlx::PgConnection,
    tenant: Uuid,
    installation: Uuid,
    origin: &serde_json::Value,
) -> Result<Option<Version>> {
    Ok(sqlx::query_as(concat!(
        "UPDATE plugin_versions SET provenance=$3
         WHERE tenant_id=$1 AND installation=$2 AND provenance IS NULL RETURNING ",
        columns!()
    ))
    .bind(tenant)
    .bind(installation)
    .bind(origin)
    .fetch_optional(db)
    .await?)
}

pub async fn review_catalog(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    tenant: Uuid,
) -> Result<Vec<Version>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM plugin_versions WHERE tenant_id=$1 ORDER BY installation FOR SHARE"
    ))
    .bind(tenant)
    .fetch_all(&mut **tx)
    .await?)
}

// Both Installed and upgrade inventory must count the same placements. A
// published revision equal to the draft needs only one pass over its nodes.
macro_rules! current_plugin_flows {
    () => {
        "WITH current_flows AS (
           SELECT id,definition,true AS draft, published_version=draft_version AS published
           FROM flows WHERE tenant_id=$1
           UNION ALL
           SELECT f.id,v.definition,false,true FROM flows f JOIN flow_versions v
             ON v.tenant_id=f.tenant_id AND v.flow_id=f.id AND v.version=f.published_version
           WHERE f.tenant_id=$1 AND f.published_version<>f.draft_version
         ), placements AS (
           SELECT f.id,node->>'id' AS node_id,node->>'type' AS kind,draft,published,
                  node->>'name' AS name,(node->>'disabled')='true' AS disabled
           FROM current_flows f
           CROSS JOIN LATERAL jsonb_array_elements(f.definition->'nodes') node
           WHERE node->>'type' LIKE 'tenantpkg.%'
         ) "
    };
}

/// Count a placement once when the same node is in the draft and publication.
/// A draft switching versions still counts for its new and old pins separately.
pub async fn usage(
    pool: &PgPool,
    tenant: Uuid,
) -> Result<std::collections::HashMap<Uuid, (i64, i64)>> {
    let rows = sqlx::query_as::<_, (Uuid, i64, i64)>(concat!(
        current_plugin_flows!(),
        "SELECT p.installation,count(*),count(DISTINCT n.id)
         FROM (SELECT DISTINCT id,node_id,kind FROM placements) n
         JOIN plugin_versions p ON p.tenant_id=$1 AND n.kind=ANY(p.kinds)
         GROUP BY p.installation",
    ))
    .bind(tenant)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, nodes, flows)| (id, (nodes, flows)))
        .collect())
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Placement {
    pub id: String,
    pub name: String,
    pub source: String,
    pub draft: bool,
    pub published: bool,
    pub disabled: bool,
    pub published_disabled: bool,
    pub published_name: String,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct UpgradeFlow {
    pub id: Uuid,
    pub name: String,
    pub folder: Vec<String>,
    pub draft_version: i64,
    pub published_version: Option<i64>,
    pub archived: bool,
    pub snapshot: bool,
    pub draft_nodes: u64,
    pub published_nodes: u64,
    pub placements: u64,
    pub nodes: Vec<Placement>,
}

#[derive(sqlx::FromRow, serde::Serialize)]
pub struct UpgradePage {
    pub installation: Uuid,
    pub total_flows: i64,
    pub total_nodes: i64,
    pub published_flows: i64,
    #[sqlx(json)]
    pub flows: Vec<UpgradeFlow>,
    #[sqlx(default)]
    pub next: Option<Uuid>,
}

#[derive(Default)]
pub struct UpgradeQuery {
    pub after: Option<Uuid>,
    pub flow: Option<Uuid>,
    pub node_offset: u32,
    pub search: String,
    pub filter: String,
    pub include_members: bool,
}

pub async fn installation_for_pin(
    pool: &PgPool,
    tenant: Uuid,
    package: &str,
    version: &str,
    digest: &str,
) -> Result<Option<Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT installation FROM plugin_versions
         WHERE tenant_id=$1 AND package=$2 AND version=$3 AND encode(digest,'hex')=$4",
    )
    .bind(tenant)
    .bind(package)
    .bind(version)
    .bind(digest)
    .fetch_optional(pool)
    .await?)
}

/// One statement gives totals and page the same view, including empty pages.
/// Only expand node metadata for a single explicitly requested flow.
pub async fn upgrade_flows(
    pool: &PgPool,
    tenant: Uuid,
    installation: Uuid,
    q: UpgradeQuery,
) -> Result<Option<UpgradePage>> {
    let mut page = sqlx::query_as::<_, UpgradePage>(concat!(
        current_plugin_flows!(),
        ", pin AS (SELECT installation,kinds FROM plugin_versions
                   WHERE tenant_id=$1 AND installation=$2),
         matched AS (
           SELECT n.id, n.node_id, n.kind AS source, bool_or(draft) AS draft,
             coalesce(bool_or(published),false) AS published,
             coalesce(max(name) FILTER (WHERE draft),'') AS name,
             coalesce(max(name) FILTER (WHERE published),'') AS published_name,
             coalesce(bool_or(disabled) FILTER (WHERE draft),false) AS disabled,
             coalesce(bool_or(disabled) FILTER (WHERE published),false) AS published_disabled
           FROM placements n JOIN pin ON n.kind=ANY(pin.kinds)
           GROUP BY n.id,n.node_id,n.kind
         ), counts AS (
           SELECT id,count(*) placements,count(*) FILTER (WHERE draft) draft_nodes,
                  count(*) FILTER (WHERE published) published_nodes
           FROM matched GROUP BY id
         ), visible AS (
           SELECT c.*,f.name,f.folder_id,f.draft_version,f.published_version,
                  f.archive_id IS NOT NULL archived,f.package_release_id IS NOT NULL snapshot
           FROM counts c JOIN flows f ON f.tenant_id=$1 AND f.id=c.id
           WHERE $3 OR f.package_name IS NULL
         ), page AS (
           SELECT * FROM visible
           WHERE ($4::uuid IS NULL OR id>$4) AND ($5::uuid IS NULL OR id=$5)
             AND strpos(lower(name),lower($6))>0
             AND ($7='' OR ($7='draft' AND draft_nodes>0)
                  OR ($7='published' AND published_nodes>0) OR ($7='archived' AND archived))
           ORDER BY id LIMIT 26
         ), details AS (
           SELECT node_id id,source,draft,published,name,published_name,disabled,published_disabled
           FROM matched WHERE id=$5 ORDER BY node_id,source LIMIT 100 OFFSET $8
         )
         SELECT installation, (SELECT count(*) FROM visible) total_flows,
           (SELECT count(*) FROM visible WHERE published_nodes>0) published_flows,
           (SELECT coalesce(sum(placements),0)::bigint FROM visible) total_nodes,
           coalesce((SELECT jsonb_agg(to_jsonb(p) || jsonb_build_object(
             'folder',coalesce(d.path,'{}'),'nodes',coalesce((SELECT jsonb_agg(details ORDER BY id,source) FROM details),'[]'))
             ORDER BY p.id)
             FROM page p LEFT JOIN rustmation_folder_tree($1) d ON d.id=p.folder_id),'[]') flows
         FROM pin"
    )).bind(tenant).bind(installation).bind(q.include_members).bind(q.after).bind(q.flow)
      .bind(q.search).bind(q.filter).bind(i64::from(q.node_offset)).fetch_optional(pool).await?;
    if let Some(p) = &mut page
        && p.flows.len() > 25
    {
        p.flows.truncate(25);
        p.next = p.flows.last().map(|f| f.id);
    }
    Ok(page)
}

pub async fn lock(
    db: &mut sqlx::PgConnection,
    tenant: Uuid,
    installation: &str,
) -> Result<Option<Version>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM plugin_versions
        WHERE tenant_id=$1 AND installation::text=$2 FOR UPDATE"
    ))
    .bind(tenant)
    .bind(installation)
    .fetch_optional(db)
    .await?)
}

pub async fn component(
    pool: &PgPool,
    tenant: Uuid,
    package: &str,
    version: &str,
    digest: &[u8],
) -> Result<Option<Vec<u8>>> {
    Ok(sqlx::query_scalar(
        "SELECT component FROM plugin_versions
         WHERE tenant_id = $1 AND package = $2 AND version = $3 AND digest = $4 AND enabled",
    )
    .bind(tenant)
    .bind(package)
    .bind(version)
    .bind(digest)
    .fetch_optional(pool)
    .await?)
}

pub struct Upload<'a> {
    pub recipes: Recipes,
    pub package: &'a str,
    pub version: &'a str,
    pub digest: &'a [u8],
    pub kinds: &'a [String],
    pub hosts: &'a [String],
    pub tenant_hosts: bool,
    pub hosts_from_credentials: bool,
    pub credential: bool,
    pub component: &'a [u8],
    pub icon: &'a str,
    pub icons: serde_json::Value,
}

pub enum UploadResult {
    Installed(Box<Version>),
    Limit,
    Conflict,
    MissingProvider,
}

#[derive(Clone, Copy, Default)]
pub enum Provider<'a> {
    #[default]
    Standalone,
    Contract(&'a str),
    Consumer(&'a str),
}

pub async fn upload(pool: &PgPool, tenant: Uuid, manifest: Upload<'_>) -> Result<UploadResult> {
    let mut tx = pool.begin().await?;
    let result = upload_in(&mut tx, tenant, manifest, Provider::Standalone, None).await?;
    tx.commit().await?;
    Ok(result)
}

pub async fn install(
    db: &mut sqlx::PgConnection,
    tenant: Uuid,
    manifest: Upload<'_>,
    hash: &[u8],
    provenance: Option<&serde_json::Value>,
    signer: Option<&str>,
    provider: Provider<'_>,
) -> Result<UploadResult> {
    let mut result = upload_in(db, tenant, manifest, provider, signer).await?;
    if let UploadResult::Installed(row) = &mut result {
        sqlx::query("UPDATE plugin_versions SET provenance=$4,manifest_hash=$5,signer=$6 WHERE tenant_id=$1 AND package=$2 AND version=$3")
            .bind(tenant).bind(&row.package).bind(&row.version).bind(provenance).bind(hash).bind(signer).execute(db).await?;
        row.signer = signer.map(str::to_owned);
        row.provenance = provenance.cloned();
    }
    Ok(result)
}

async fn upload_in(
    tx: &mut sqlx::PgConnection,
    tenant: Uuid,
    manifest: Upload<'_>,
    provider: Provider<'_>,
    signer: Option<&str>,
) -> Result<UploadResult> {
    sqlx::query("SELECT id FROM tenants WHERE id = $1 FOR NO KEY UPDATE")
        .bind(tenant)
        .fetch_one(&mut *tx)
        .await?;
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM plugin_versions WHERE tenant_id = $1 AND package = $2 AND version = $3)",
    ).bind(tenant).bind(manifest.package).bind(manifest.version).fetch_one(&mut *tx).await?;
    if exists {
        return Ok(UploadResult::Conflict);
    }
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM plugin_versions WHERE tenant_id = $1")
            .bind(tenant)
            .fetch_one(&mut *tx)
            .await?;
    if count >= MAX_PACKAGES {
        return Ok(UploadResult::Limit);
    }
    let (pin, dependency) = match provider {
        Provider::Standalone => (None, None),
        Provider::Contract(pin) => (Some(pin), None),
        Provider::Consumer(pin) => {
            // Hold the provider until the consumer's FK is installed.
            let installation = sqlx::query_scalar::<_, Uuid>(
                "SELECT installation FROM plugin_versions WHERE tenant_id=$1
                 AND cardinality(kinds)=0 AND provider_pin=$2
                 AND signer IS NOT DISTINCT FROM $3 FOR KEY SHARE",
            )
            .bind(tenant)
            .bind(pin)
            .bind(signer)
            .fetch_optional(&mut *tx)
            .await?;
            if installation.is_none() {
                return Ok(UploadResult::MissingProvider);
            }
            (Some(pin), installation)
        }
    };
    let installed = sqlx::query_as(concat!(
        "INSERT INTO plugin_versions (tenant_id, package, version, digest, kinds,
                 requested_hosts, requests_credential, component, credential_recipes, tenant_hosts,
                 hosts_from_credentials, icon, icons, provider_pin, provider_installation)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15) RETURNING ",
        columns!()
    ))
    .bind(tenant)
    .bind(manifest.package)
    .bind(manifest.version)
    .bind(manifest.digest)
    .bind(manifest.kinds)
    .bind(manifest.hosts)
    .bind(manifest.credential)
    .bind(manifest.component)
    .bind(sqlx::types::Json(manifest.recipes))
    .bind(manifest.tenant_hosts)
    .bind(manifest.hosts_from_credentials)
    .bind(manifest.icon)
    .bind(manifest.icons)
    .bind(pin)
    .bind(dependency)
    .fetch_one(&mut *tx)
    .await?;
    Ok(UploadResult::Installed(Box::new(installed)))
}

/// Called in the installation transaction after checking the signed policies.
pub async fn record_operations(
    db: &mut sqlx::PgConnection,
    tenant: Uuid,
    result: &mut UploadResult,
    requests: Operations,
) -> Result<()> {
    record_capabilities(db, tenant, result, requests, &serde_json::json!({})).await
}

pub async fn record_capabilities(
    db: &mut sqlx::PgConnection,
    tenant: Uuid,
    result: &mut UploadResult,
    requests: Operations,
    lookups: &serde_json::Value,
) -> Result<()> {
    if let UploadResult::Installed(row) = result
        && !requests.is_empty()
    {
        row.operation_requests = sqlx::query_scalar::<_,sqlx::types::Json<Operations>>(
            "UPDATE plugin_versions SET operation_requests=$3,lookups=$4 WHERE tenant_id=$1 AND installation=$2
             AND operation_requests='{}' AND NOT enabled AND NOT EXISTS
             (SELECT FROM jsonb_object_keys($3::jsonb) k WHERE NOT (k=ANY(kinds)))
             RETURNING operation_requests"
        ).bind(tenant).bind(row.installation).bind(sqlx::types::Json(requests)).bind(lookups).fetch_one(db).await?.0;
        row.lookups = lookups.clone();
    }
    Ok(())
}

pub struct Activation<'a> {
    pub approved_types: &'a [String],
    pub package: &'a str,
    pub version: &'a str,
    pub enabled: bool,
    pub hosts: &'a [String],
    pub credential: bool,
}

pub async fn activate(
    pool: &PgPool,
    tenant: Uuid,
    update: Activation<'_>,
) -> Result<Option<Version>> {
    activate_in(pool, tenant, update).await
}

pub async fn activate_in<'e>(
    db: impl sqlx::PgExecutor<'e>,
    tenant: Uuid,
    update: Activation<'_>,
) -> Result<Option<Version>> {
    Ok(sqlx::query_as(concat!(
        "UPDATE plugin_versions SET enabled = $4, approved_hosts = $5, allow_credential = $6, approved_types = $7,
            operation_grants = CASE WHEN $4 THEN operation_grants ELSE '{}'::jsonb END
         WHERE tenant_id = $1 AND package = $2 AND version = $3
           AND (cardinality(kinds)>0 OR NOT $4)
           AND credential_recipes ?& $7 AND cardinality($7) <= 16 AND cardinality($5) <= 32
           AND NOT EXISTS (SELECT FROM jsonb_each(credential_recipes) r
              WHERE r.key = ANY($7) AND NOT ",
        granted_origin!("$5::text[]"),
        ")
           AND (tenant_hosts OR $5 <@ requested_hosts) AND (NOT $6 OR requests_credential) RETURNING ",
        columns!()
    ))
    .bind(tenant)
    .bind(update.package)
    .bind(update.version)
    .bind(update.enabled)
    .bind(update.hosts)
    .bind(update.credential)
    .bind(update.approved_types)
    .fetch_optional(db)
    .await?)
}

#[derive(sqlx::FromRow)]
pub struct Removal {
    pub dependent_packages: i64,
    pub installation: Uuid,
    pub enabled: bool,
    pub digest: Vec<u8>,
    pub draft_nodes: i64,
    pub published_nodes: i64,
    pub package_nodes: i64,
    pub pending_nodes: i64,
    pub historical_nodes: i64,
    pub dependent_credentials: i64,
}

impl Removal {
    pub fn blocked(&self) -> bool {
        self.draft_nodes > 0 || self.has_non_draft_blockers()
    }

    fn has_non_draft_blockers(&self) -> bool {
        self.dependent_packages
            + self.published_nodes
            + self.package_nodes
            + self.pending_nodes
            + self.dependent_credentials
            > 0
    }
}

macro_rules! blocking_credentials {
    () => {
        " FROM credentials c WHERE c.tenant_id = $1 AND
           (EXISTS (SELECT FROM plugin_http_bindings b WHERE b.tenant_id=$1
                 AND b.installation=p.installation AND b.state <> 'retired'
                 AND c.id IN (b.auth,b.source,b.destination))
           OR c.provider_installation=p.installation OR (
           (p.credential_recipes ? c.type OR
             (EXISTS (
               SELECT FROM plugin_credential_links l WHERE l.tenant_id=$1
                 AND l.credential_id=c.id AND l.installation=p.installation)
               AND NOT EXISTS (
               SELECT FROM plugin_versions original WHERE original.tenant_id=$1 AND
               original.installation::text=c.plugin_contract->>'installation')))
           AND NOT ($4 AND EXISTS (SELECT FROM active_plugin_credentials a
              WHERE a.tenant_id=$1 AND a.id=c.id AND a.installation<>p.installation))))"
    };
}

#[derive(sqlx::FromRow)]
pub struct BlockingCredential {
    pub id: Uuid,
    pub name: String,
    pub provider_owned: bool,
    contract: Option<sqlx::types::Json<crate::plugin_links::Contract>>,
    origin: String,
    access: Option<String>,
    links: Vec<Uuid>,
}

/// What is still missing before another version can keep an account.
#[derive(Debug, PartialEq, Eq)]
pub struct ReuseGuidance {
    pub type_approved: bool,
    pub destination_approved: bool,
    pub linked: bool,
    /// Additional HTTP access must be accepted together with the link.
    pub route_review: bool,
}

impl BlockingCredential {
    pub fn guidance(&self, v: &Version) -> Option<ReuseGuidance> {
        use wormation_credentials::plugin::{Destinations, approved_origin};
        let contract = self.contract.as_ref()?;
        let (recipe, result) = contract.compatibility(v, false, self.access.as_deref());
        if self.provider_owned || v.kinds.is_empty() {
            return None;
        }
        let routes = result.ok()?;
        let destination = approved_origin(
            contract.origin(&self.origin),
            Destinations {
                hosts: &v.approved_hosts,
                from_credentials: v.hosts_from_credentials,
            },
        )
        .is_some()
            && v.credential_recipes
                .get(recipe)?
                .definition
                .auth
                .token_host()
                .is_none_or(|host| v.approved_hosts.iter().any(|h| h == host));
        let linked = self.links.contains(&v.installation);
        Some(ReuseGuidance {
            type_approved: v.approved_types.iter().any(|id| id == recipe),
            destination_approved: destination,
            linked,
            route_review: !linked && routes.is_some_and(|r| !r.added.is_empty()),
        })
    }
}

pub async fn removal_credentials(
    pool: &PgPool,
    tenant: Uuid,
    package: &str,
    version: &str,
    reuse: bool,
    pin: (Uuid, &[u8]),
    after: Option<Uuid>,
) -> Result<Option<(Vec<BlockingCredential>, Vec<Version>)>> {
    let mut tx = pool.begin().await?;
    // Validate the pin and fetch its page from one snapshot without locking
    // versions in a different order than the transactional removal check.
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let versions: Vec<Version> = sqlx::query_as(concat!("SELECT ", columns!(),
        " FROM plugin_versions WHERE tenant_id=$1 AND (package=$2 OR provider_pin=(
           SELECT provider_pin FROM plugin_versions WHERE tenant_id=$1 AND package=$2 AND version=$3))
           ORDER BY enabled DESC, package, version"))
        .bind(tenant).bind(package).bind(version).fetch_all(&mut *tx).await?;
    if !versions.iter().any(|v| {
        v.package == package && v.version == version && v.installation == pin.0 && v.digest == pin.1
    }) {
        return Ok(None);
    }
    let rows = sqlx::query_as(concat!(
        "SELECT b.* FROM plugin_versions p CROSS JOIN LATERAL (
         SELECT c.id,c.name,coalesce(c.provider_installation=p.installation,false) provider_owned,
          c.plugin_contract contract, coalesce(c.public_meta->>'origin','') origin,
          c.public_meta->>'access' AS access,
          ARRAY(SELECT l.installation FROM plugin_credential_links l WHERE l.tenant_id=$1
            AND l.credential_id=c.id AND l.revoked_at IS NULL) links",
        blocking_credentials!(),
        " AND ($5::uuid IS NULL OR c.id>$5) ORDER BY c.id LIMIT 26
         ) b WHERE p.tenant_id=$1 AND p.package=$2 AND p.version=$3 ORDER BY b.id"
    ))
    .bind(tenant)
    .bind(package)
    .bind(version)
    .bind(reuse)
    .bind(after)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Some((rows, versions)))
}

/// On demand only: historical snapshots can be large. Keep the same pin
/// inventory as the administrative CLI. Only terminal runs are history.
pub async fn inspect_removal(
    db: &mut sqlx::PgConnection,
    tenant: Uuid,
    package: &str,
    version: &str,
    reuse: bool,
) -> Result<Option<Removal>> {
    Ok(sqlx::query_as(concat!(
        "SELECT p.installation,p.enabled,p.digest,refs.*,
          (SELECT count(*) FROM plugin_versions v WHERE v.tenant_id=$1
           AND v.provider_installation=p.installation) AS dependent_packages,
          (SELECT count(*)", blocking_credentials!(), ") AS dependent_credentials
         FROM plugin_versions p
         CROSS JOIN LATERAL (
           SELECT coalesce(sum(uses) FILTER (WHERE source='draft'),0)::bigint draft_nodes,
                  coalesce(sum(uses) FILTER (WHERE source='published'),0)::bigint published_nodes,
                  coalesce(sum(uses) FILTER (WHERE source='package'),0)::bigint package_nodes,
                  coalesce(sum(uses) FILTER (WHERE source='listener' OR (source LIKE 'run:%'
                    AND source NOT IN ('run:succeeded','run:failed','run:cancelled','run:skipped'))),0)::bigint pending_nodes,
                  coalesce(sum(uses) FILTER (WHERE source IN
                    ('history','run:succeeded','run:failed','run:cancelled','run:skipped')),0)::bigint historical_nodes
           FROM node_behavior_references($1) ref WHERE ref.kind=ANY(p.kinds)
         ) refs
         WHERE p.tenant_id=$1 AND p.package=$2 AND p.version=$3"
    )).bind(tenant).bind(package).bind(version).bind(reuse).fetch_optional(db).await?)
}

/// Legacy callers may only remove disabled releases without retained pins.
pub async fn delete(pool: &PgPool, tenant: Uuid, package: &str, version: &str) -> Result<bool> {
    remove(pool, tenant, package, version, None, false, 0).await
}

pub async fn remove(
    pool: &PgPool,
    tenant: Uuid,
    package: &str,
    version: &str,
    installation: Option<Uuid>,
    acknowledge_history: bool,
    force_draft_nodes: u64,
) -> Result<bool> {
    let reuse = crate::workers::supports(pool, crate::workers::PLUGIN_REUSE).await?;
    let mut tx = pool.begin().await?;
    // Two consumers must not each retire based on the other's active link.
    // Lock the whole shared contract in the same order across packages.
    sqlx::query(
        "SELECT installation FROM plugin_versions WHERE tenant_id=$1 AND
         (package=$2 OR provider_pin=(SELECT provider_pin FROM plugin_versions
            WHERE tenant_id=$1 AND package=$2 AND version=$3))
        ORDER BY installation FOR UPDATE",
    )
    .bind(tenant)
    .bind(package)
    .bind(version)
    .fetch_all(&mut *tx)
    .await?;
    let Some(check) = inspect_removal(&mut tx, tenant, package, version, reuse).await? else {
        return Ok(false);
    };
    if check.has_non_draft_blockers()
        || check.draft_nodes as u64 != force_draft_nodes
        || (force_draft_nodes > 0 && installation.is_none())
        || installation.is_some_and(|id| id != check.installation)
        || (installation.is_none() && check.enabled)
        || (check.historical_nodes > 0 && (installation.is_none() || !acknowledge_history))
    {
        return Ok(false);
    }
    let result = sqlx::query("DELETE FROM plugin_versions WHERE tenant_id=$1 AND installation=$2")
        .bind(tenant)
        .bind(check.installation)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(result.rows_affected() != 0)
}

/// A usable plugin credential type and the version's current host grant.
#[derive(Debug, Clone)]
pub struct Grant {
    pub recipe: Recipe,
    pub approved_hosts: Vec<String>,
    pub hosts_from_credentials: bool,
}

impl Grant {
    pub fn destinations(&self) -> wormation_credentials::plugin::Destinations<'_> {
        wormation_credentials::plugin::Destinations {
            hosts: &self.approved_hosts,
            from_credentials: self.hosts_from_credentials,
        }
    }
}

/// The recipe as one development link binds it. Links that use the same
/// provider share the recipe ID, but not its node bindings.
pub async fn granted_dev_recipe(
    pool: &PgPool,
    tenant: Uuid,
    installation: Uuid,
    id: &str,
) -> Result<Option<Grant>> {
    find_grant(pool, tenant, id, Some(installation)).await
}

pub async fn granted_recipe(pool: &PgPool, tenant: Uuid, id: &str) -> Result<Option<Grant>> {
    find_grant(pool, tenant, id, None).await
}

// plugin_access covers enabled installations and development links. Providers
// without code can grant types independently of executable activation.
async fn find_grant(
    pool: &PgPool,
    tenant: Uuid,
    id: &str,
    dev_installation: Option<Uuid>,
) -> Result<Option<Grant>> {
    let row: Option<(sqlx::types::Json<Recipe>, Vec<String>, bool)> = sqlx::query_as(concat!(
        "SELECT r.value, approved_hosts, hosts_from_credentials FROM (
         SELECT credential_recipes, approved_hosts, hosts_from_credentials
           FROM plugin_access
          WHERE tenant_id=$1 AND $2 = ANY(approved_types)
            AND ($3::uuid IS NULL OR (dev AND installation=$3))
            AND NOT jsonb_path_exists(operation_requests, '$.*[*] ? (@ == \"approval\" || @ == \"signed-response\")')
         UNION ALL
         SELECT credential_recipes, approved_hosts, hosts_from_credentials
           FROM plugin_versions
          WHERE tenant_id=$1 AND cardinality(kinds)=0 AND $2 = ANY(approved_types) AND $3 IS NULL
         ) g, LATERAL (SELECT credential_recipes -> $2::text AS value) r
         WHERE NOT jsonb_path_exists(credential_recipes, '$.*.definition.auth.kind ? (@ == \"approval\")')
           AND ",
        granted_origin!("approved_hosts")
    ))
    .bind(tenant)
    .bind(id)
    .bind(dev_installation)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(Grant::from))
}

impl From<(sqlx::types::Json<Recipe>, Vec<String>, bool)> for Grant {
    fn from(
        (recipe, approved_hosts, hosts_from_credentials): (
            sqlx::types::Json<Recipe>,
            Vec<String>,
            bool,
        ),
    ) -> Self {
        Self {
            recipe: recipe.0,
            approved_hosts,
            hosts_from_credentials,
        }
    }
}
