//! Metadata-only lookups. Secrets never enter the compatibility check.
use crate::{PgPool, Result, Uuid, plugins::Version};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, types::Json};
use wormation_credentials::plugin::{
    Definition, Route,
    reuse::{self, Routes},
};

#[derive(Deserialize, Serialize)]
pub(crate) struct Contract {
    #[serde(default)]
    package: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    installation: String,
    provider_pin: Option<String>,
    definition: Definition,
    tenant_hosts: bool,
    hosts_from_credentials: bool,
    signer: Option<String>,
}

pub fn fingerprint(d: &Definition, tenant_hosts: bool, from_credentials: bool) -> [u8; 32] {
    // Labels, defaults and field order are presentation; required flags and
    // option values decide which stored values are valid (plan 182).
    let mut fields: Vec<_> = d
        .fields
        .iter()
        .map(|f| {
            let mut options: Vec<_> = f.options.iter().map(|o| &o.value).collect();
            options.sort_unstable();
            (&f.name, f.secret, f.required, options)
        })
        .collect();
    fields.sort_unstable();
    let bytes = serde_json::to_vec(&(
        "plugin-contract-v2",
        &d.id,
        fields,
        &d.auth,
        &d.origin,
        tenant_hosts,
        from_credentials,
        &d.test_path,
        d.expose,
    ))
    .expect("serializable plugin definition");
    Sha256::digest(bytes).into()
}

#[derive(sqlx::FromRow)]
struct Source {
    suspended: bool,
    source_package: String,
    id: Uuid,
    name: String,
    origin: String,
    source_version: String,
    contract: Json<Contract>,
    linked: bool,
    revision: String,
    access: Option<String>,
}

/// How a saved account relates to another version of its type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Compatibility {
    /// The contracts match. An ordinary link is enough.
    Exact,
    /// Only HTTP routes differ. `routes` has the details.
    Routes,
    /// See `reason`. No acknowledgement can override it.
    Blocked,
}

/// The route change an administrator reviews. Accepting `added` means
/// returning `id` with the grant.
#[derive(Clone, Serialize)]
pub struct RouteReview {
    pub id: String,
    #[serde(flatten)]
    pub routes: Routes,
}

/// Stored with the link as evidence of the accepted change.
#[derive(Deserialize, Serialize)]
pub struct AcceptedRoutes {
    pub id: String,
    pub access: String,
    pub source_package: String,
    pub source_version: String,
    pub source_installation: String,
    pub target_version: String,
    pub added: Vec<Route>,
    pub removed: Vec<Route>,
}

impl AcceptedRoutes {
    fn covers(&self, routes: &Routes) -> bool {
        self.access == routes.access && routes.added.iter().all(|r| self.added.contains(r))
    }
}

#[derive(Serialize)]
pub struct Candidate {
    pub source_package: String,
    pub id: Uuid,
    pub name: String,
    pub origin: String,
    pub source_version: String,
    pub target_type: String,
    pub linked: bool,
    pub reason: String,
    pub revision: String,
    pub target_version: String,
    pub compatibility: Compatibility,
    pub routes: Option<RouteReview>,
    #[serde(skip)]
    source_installation: String,
}

impl Candidate {
    /// The evidence to store when this link is granted.
    pub fn accepted(&self) -> Option<AcceptedRoutes> {
        let review = self.routes.as_ref()?;
        Some(AcceptedRoutes {
            id: review.id.clone(),
            access: review.routes.access.clone(),
            source_package: self.source_package.clone(),
            source_version: self.source_version.clone(),
            source_installation: self.source_installation.clone(),
            target_version: self.target_version.clone(),
            added: review.routes.added.clone(),
            removed: review.routes.removed.clone(),
        })
    }
}

impl Contract {
    /// The one comparison behind previews, grants, edits and removal guidance.
    /// `None` is an exact match. Otherwise only routes differ.
    fn compare(
        &self,
        target: &Definition,
        tenant_hosts: bool,
        from_credentials: bool,
        access: Option<&str>,
    ) -> std::result::Result<Option<Routes>, &'static str> {
        if fingerprint(
            &self.definition,
            self.tenant_hosts,
            self.hosts_from_credentials,
        ) == fingerprint(target, tenant_hosts, from_credentials)
        {
            return Ok(None);
        }
        // Accounts of a shared provider keep the exact comparison.
        if self.provider_pin.is_some()
            || !reuse::eligible(&self.definition)
            || !reuse::eligible(target)
        {
            return Err("Fields, authentication, destination policy or test path changed");
        }
        if self.tenant_hosts != tenant_hosts || self.hosts_from_credentials != from_credentials {
            return Err("Destination policy changed");
        }
        reuse::compare(&self.definition, target, access).map(Some)
    }

    pub(crate) fn compatibility<'a>(
        &self,
        version: &'a Version,
        suspended: bool,
        access: Option<&str>,
    ) -> (&'a str, std::result::Result<Option<Routes>, &'static str>) {
        let c = self;
        let d = &c.definition;
        let target = version
            .credential_recipes
            .iter()
            .find(|(_, r)| r.definition.id == d.id);
        let result = match target {
            None => Err("Credential type removed or renamed"),
            Some(_) if c.provider_pin != version.provider_pin => {
                Err("Different credential provider contract")
            }
            Some(_) if c.signer != version.signer => Err("Different signing identity"),
            Some(_) if suspended => {
                Err("Approve the type and destination on the credential provider first")
            }
            Some((_, r)) => c.compare(
                &r.definition,
                version.tenant_hosts,
                version.hosts_from_credentials,
                access,
            ),
        };
        (
            target.map(|(id, _)| id.as_str()).unwrap_or_default(),
            result,
        )
    }

    pub(crate) fn origin<'a>(&'a self, fallback: &'a str) -> &'a str {
        self.definition.origin.as_deref().unwrap_or(fallback)
    }
}

impl Source {
    fn compare(self, tenant: Uuid, version: &Version) -> Candidate {
        let (target, result) =
            self.contract
                .compatibility(version, self.suspended, self.access.as_deref());
        let (compatibility, reason, routes) = match result {
            _ if version.legacy_google() && !self.linked => (
                Compatibility::Blocked,
                crate::plugins::GOOGLE_PROVIDER_RETIRED,
                None,
            ),
            Err(reason) => (Compatibility::Blocked, reason, None),
            Ok(None) => (Compatibility::Exact, "", None),
            Ok(Some(routes)) => {
                let id = self.review_id(tenant, version, target, &routes);
                (Compatibility::Routes, "", Some(RouteReview { id, routes }))
            }
        };
        Candidate {
            origin: self.contract.origin(&self.origin).to_owned(),
            source_installation: self.contract.installation.clone(),
            source_package: self.source_package,
            id: self.id,
            name: self.name,
            source_version: self.source_version,
            target_type: target.to_owned(),
            linked: self.linked,
            reason: reason.into(),
            revision: self.revision,
            target_version: version.version.clone(),
            compatibility,
            routes,
        }
    }

    /// Changes with anything the administrator saw or relied on.
    fn review_id(&self, tenant: Uuid, target: &Version, recipe: &str, routes: &Routes) -> String {
        let bytes = serde_json::to_vec(&(
            "plugin-route-review-v1",
            (tenant, self.id, &self.revision),
            &self.contract.0,
            (target.installation, &target.digest, recipe),
            routes,
        ))
        .expect("serializable plugin contract");
        hex::encode(Sha256::digest(bytes))
    }
}

pub async fn candidates(
    db: &mut PgConnection,
    tenant: Uuid,
    v: &Version,
    after: Option<Uuid>,
    only: Option<Uuid>,
) -> Result<Vec<Candidate>> {
    if v.kinds.is_empty() {
        return Ok(Vec::new());
    }
    // A confirmation locks its credential until activation commits. A preview
    // is a single statement, bounded by the page size plus one cursor row.
    let rows = sqlx::query_as::<_,Source>(
        "SELECT c.id,c.name,coalesce(c.public_meta->>'origin','') origin,
            coalesce(c.provider_installation::text=c.plugin_contract->>'installation',false)
              AND NOT EXISTS (SELECT FROM approved_provider_accounts a
                 WHERE a.tenant_id=$1 AND a.id=c.id) suspended,
            c.plugin_contract->>'package' source_package,c.plugin_contract->>'version' source_version,c.plugin_contract contract,
            l.recipe IS NOT NULL AND l.revoked_at IS NULL linked,c.public_meta->>'access' access,
            concat(extract(epoch from c.updated_at),':',extract(epoch from l.granted_at),':',extract(epoch from l.revoked_at)) revision
         FROM credentials c LEFT JOIN plugin_credential_links l
           ON l.tenant_id=c.tenant_id AND l.credential_id=c.id AND l.installation=$2
         WHERE c.tenant_id=$1 AND (c.plugin_contract->>'package'=$3
           OR c.plugin_contract->>'provider_pin'=$6)
           AND c.plugin_contract->>'installation'<>$2::uuid::text
           AND ($4::uuid IS NULL OR c.id>$4) AND ($5::uuid IS NULL OR c.id=$5)
         ORDER BY c.id LIMIT 51 FOR SHARE OF c")
        .bind(tenant).bind(v.installation).bind(&v.package).bind(after).bind(only).bind(&v.provider_pin)
        .fetch_all(db).await?;
    Ok(rows.into_iter().map(|row| row.compare(tenant, v)).collect())
}

/// Lock every version of the package in the order that removal uses, then the
/// accounts. A move touches several installations at once.
pub async fn lock_for_move(
    db: &mut PgConnection,
    tenant: Uuid,
    installation: &str,
    accounts: &[Uuid],
) -> Result<()> {
    sqlx::query(
        "SELECT installation FROM plugin_versions WHERE tenant_id=$1 AND package=(
            SELECT package FROM plugin_versions WHERE tenant_id=$1 AND installation::text=$2)
         ORDER BY installation FOR UPDATE",
    )
    .bind(tenant)
    .bind(installation)
    .execute(&mut *db)
    .await?;
    sqlx::query(
        "SELECT id FROM credentials WHERE tenant_id=$1 AND id=ANY($2) ORDER BY id FOR UPDATE",
    )
    .bind(tenant)
    .bind(accounts)
    .execute(db)
    .await?;
    Ok(())
}

/// Make a linked installation the owner of an account (plan 514). Its contract
/// becomes the baseline for every other link. The caller holds `lock_for_move`,
/// has checked the link and rolls back if a reason is returned.
pub async fn move_to(
    db: &mut PgConnection,
    tenant: Uuid,
    id: Uuid,
    target: &Version,
    recipe: &str,
    actor: Option<Uuid>,
) -> Result<std::result::Result<(), String>> {
    let (source_recipe, Json(source)): (String, Json<Contract>) =
        sqlx::query_as("SELECT type,plugin_contract FROM credentials WHERE tenant_id=$1 AND id=$2")
            .bind(tenant)
            .bind(id)
            .fetch_one(&mut *db)
            .await?;
    if source.provider_pin.is_some() || target.provider_pin.is_some() {
        return Ok(Err(
            "Accounts of a shared credential provider cannot be moved".into(),
        ));
    }
    sqlx::query(
        "UPDATE credentials c SET type=$4, updated_at=clock_timestamp(),
            plugin_contract=plugin_contract(p,$4) || jsonb_build_object('provider_pin',p.provider_pin)
         FROM plugin_versions p
         WHERE c.tenant_id=$1 AND c.id=$2 AND p.tenant_id=$1 AND p.installation=$3",
    )
    .bind(tenant)
    .bind(id)
    .bind(target.installation)
    .bind(recipe)
    .execute(&mut *db)
    .await?;
    sqlx::query(
        "DELETE FROM plugin_credential_links WHERE tenant_id=$1 AND credential_id=$2 AND installation=$3",
    )
    .bind(tenant)
    .bind(id)
    .bind(target.installation)
    .execute(&mut *db)
    .await?;
    // Flows pinned to the previous version keep the access they already had.
    sqlx::query(
        "INSERT INTO plugin_credential_links(tenant_id,credential_id,installation,recipe,actor)
         SELECT $1,$2,installation,$4,$5 FROM plugin_versions WHERE tenant_id=$1 AND installation::text=$3
         ON CONFLICT (tenant_id,credential_id,installation) DO UPDATE SET recipe=excluded.recipe,
            granted_at=clock_timestamp(),revoked_at=NULL,actor=excluded.actor,route_review=NULL",
    )
    .bind(tenant)
    .bind(id)
    .bind(&source.installation)
    .bind(&source_recipe)
    .bind(actor)
    .execute(&mut *db)
    .await?;
    let links: Vec<(Uuid, Option<Json<AcceptedRoutes>>)> = sqlx::query_as(
        "SELECT installation,route_review FROM plugin_credential_links
         WHERE tenant_id=$1 AND credential_id=$2 AND revoked_at IS NULL ORDER BY installation",
    )
    .bind(tenant)
    .bind(id)
    .fetch_all(&mut *db)
    .await?;
    for (installation, review) in links {
        let Some(version) =
            crate::plugins::lock(&mut *db, tenant, &installation.to_string()).await?
        else {
            continue;
        };
        let label = format!("{} {}", version.package, version.version);
        let Some(link) = candidates(&mut *db, tenant, &version, None, Some(id))
            .await?
            .pop()
        else {
            return Ok(Err(format!("{label} has a different contract")));
        };
        if !link.reason.is_empty() {
            return Ok(Err(format!("{label}: {}", link.reason)));
        }
        let previous = installation.to_string() == source.installation;
        if let Some(routes) = &link.routes
            && !routes.routes.added.is_empty()
            && !previous
            && !review.is_some_and(|r| r.covers(&routes.routes))
        {
            return Ok(Err(format!(
                "{label} would need another HTTP access review. Revoke its access first"
            )));
        }
        sqlx::query(
            "UPDATE plugin_credential_links SET route_review=$4
             WHERE tenant_id=$1 AND credential_id=$2 AND installation=$3",
        )
        .bind(tenant)
        .bind(id)
        .bind(installation)
        .bind(link.accepted().map(Json))
        .execute(&mut *db)
        .await?;
    }
    Ok(Ok(()))
}

pub async fn allowed(pool: &PgPool, tenant: Uuid, id: Uuid, recipe: &str) -> Result<bool> {
    check_access(pool, tenant, id, recipe, false).await
}

/// Editing and host connection tests can use the owner's approved recipe.
/// A node must always go through `allowed`, even for a provider-owned account.
pub async fn management_allowed(
    pool: &PgPool,
    tenant: Uuid,
    id: Uuid,
    recipe: &str,
) -> Result<bool> {
    check_access(pool, tenant, id, recipe, true).await
}

/// Check each installation separately. A provider and several consumers may
/// expose the same recipe ID with different grants. Include non-revoked links
/// even if the new URL would cause them to disappear from the active view.
pub async fn incompatible_edit(
    db: &mut PgConnection,
    address: wormation_credentials::Address,
    selected: &str,
    public: &wormation_credentials::PublicMeta,
) -> Result<Option<String>> {
    use wormation_credentials::plugin::Destinations;
    #[derive(sqlx::FromRow)]
    struct Link {
        label: String,
        recipe: String,
        original: Option<Json<Contract>>,
        installed: Option<Json<Contract>>,
        definition: Option<Json<Definition>>,
        hosts: Vec<String>,
        from_credentials: bool,
        approved: bool,
        route_review: Option<Json<AcceptedRoutes>>,
    }
    let links = sqlx::query_as::<_, Link>(
        "WITH affected AS (
            SELECT tenant_id, installation, recipe FROM plugin_credential_links
             WHERE tenant_id=$1 AND credential_id=$2 AND revoked_at IS NULL
            UNION SELECT tenant_id, installation, recipe FROM active_plugin_credentials
             WHERE tenant_id=$1 AND id=$2
            UNION SELECT tenant_id, provider_installation, type FROM credentials
             WHERE tenant_id=$1 AND id=$2 AND provider_installation::text=plugin_contract->>'installation'
        )
        SELECT p.package || '@' || p.version AS label, a.recipe, c.plugin_contract AS original,
               plugin_contract(p,a.recipe) || jsonb_build_object('provider_pin',p.provider_pin) AS installed,
               p.credential_recipes->a.recipe->'definition' AS definition,
               p.approved_hosts AS hosts, p.hosts_from_credentials AS from_credentials,
               a.recipe=ANY(p.approved_types) AS approved, l.route_review
          FROM affected a JOIN plugin_versions p USING(tenant_id,installation)
          JOIN credentials c ON c.tenant_id=a.tenant_id AND c.id=$2
          LEFT JOIN plugin_credential_links l ON l.tenant_id=a.tenant_id AND l.credential_id=$2
           AND l.installation=a.installation AND l.recipe=a.recipe AND l.revoked_at IS NULL
        UNION ALL
        SELECT d.package || '@dev', a.recipe, NULL, NULL, d.credential_recipes->a.recipe->'definition',
               d.approved_hosts, d.hosts_from_credentials, a.recipe=ANY(d.approved_types), NULL
          FROM affected a JOIN enabled_dev_plugins d USING(tenant_id,installation)"
    ).bind(address.tenant).bind(address.credential).fetch_all(db).await?;
    let mut found = false;
    for link in links {
        found |= link.recipe == selected;
        let Some(Json(definition)) = link.definition else {
            return Ok(Some(link.label));
        };
        if let (Some(original), Some(installed)) = (&link.original, &link.installed) {
            let compatible = original.signer == installed.signer
                && original.provider_pin == installed.provider_pin
                && match original.compare(
                    &definition,
                    installed.tenant_hosts,
                    installed.hosts_from_credentials,
                    public.get("access").map(String::as_str),
                ) {
                    Ok(None) => true,
                    Ok(Some(routes)) => link.route_review.is_some_and(|r| r.covers(&routes)),
                    Err(_) => false,
                };
            if !compatible {
                return Ok(Some(link.label));
            }
        }
        let destinations = Destinations {
            hosts: &link.hosts,
            from_credentials: link.from_credentials,
        };
        if !link.approved || !definition.granted(destinations) {
            return Ok(Some(link.label));
        }
        if definition.credential_origin() {
            let mut url = public.get("origin").cloned().unwrap_or_default();
            if let Some(path) = public.get("service_path") {
                url.push_str(path);
            }
            if definition
                .split(
                    [("origin".into(), url)].into(),
                    false,
                    &Default::default(),
                    destinations,
                )
                .is_err()
            {
                return Ok(Some(link.label));
            }
        }
    }
    Ok((!found).then(|| selected.to_owned()))
}

async fn check_access(
    pool: &PgPool,
    tenant: Uuid,
    id: Uuid,
    recipe: &str,
    management: bool,
) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM active_plugin_credentials
        WHERE tenant_id=$1 AND id=$2 AND recipe=$3)
        OR ($4 AND EXISTS(SELECT FROM approved_provider_accounts
        WHERE tenant_id=$1 AND id=$2 AND type=$3))",
    )
    .bind(tenant)
    .bind(id)
    .bind(recipe)
    .bind(management)
    .fetch_one(pool)
    .await?)
}

pub async fn active(
    pool: &PgPool,
    tenant: Uuid,
    ids: &[Uuid],
) -> Result<std::collections::HashMap<Uuid, Vec<String>>> {
    if ids.is_empty() {
        return Ok(Default::default());
    }
    Ok(sqlx::query_as(
        "SELECT id,array_agg(DISTINCT recipe ORDER BY recipe) FROM active_plugin_credentials
        WHERE tenant_id=$1 AND id=ANY($2) GROUP BY id",
    )
    .bind(tenant)
    .bind(ids)
    .fetch_all(pool)
    .await?
    .into_iter()
    .collect())
}

#[derive(sqlx::FromRow)]
pub struct Usage {
    pub installation: Uuid,
    pub id: Uuid,
    pub name: String,
    pub flow_count: i64,
    pub available: bool,
    pub shared: bool,
    pub used_count: i64,
    pub available_count: i64,
}

/// Count a flow once even when its draft and publication both use an account.
/// Inspect only current revisions with indexed credential references; never
/// return flow definitions, run history, or credential values to the list.
pub async fn usage(pool: &PgPool, tenant: Uuid) -> Result<Vec<Usage>> {
    Ok(sqlx::query_as(
        "WITH active AS (
           SELECT DISTINCT installation,id FROM active_plugin_credentials WHERE tenant_id=$1
         ), used AS (
           SELECT p.installation,ref.credential_id AS id,count(DISTINCT ref.flow_id) AS flow_count
           FROM flow_credentials ref
           JOIN flows f ON f.tenant_id=ref.tenant_id AND f.id=ref.flow_id
           JOIN flow_versions v ON v.tenant_id=f.tenant_id AND v.flow_id=f.id
             AND v.version IN (f.draft_version,f.published_version)
           CROSS JOIN LATERAL jsonb_array_elements(v.definition->'nodes') node
           JOIN plugin_versions p ON p.tenant_id=ref.tenant_id AND node->>'type'=ANY(p.kinds)
           WHERE ref.tenant_id=$1 AND node->'config'->>'credential'=ref.credential_id::text
           GROUP BY p.installation,ref.credential_id
         ), accounts AS (
           SELECT installation,id,u.flow_count,a.id IS NOT NULL available
           FROM active a FULL JOIN used u USING (installation,id)
         ), ranked AS (
           SELECT installation,c.id,c.name,coalesce(flow_count,0) flow_count,available,
             count(*) FILTER(WHERE available) OVER (PARTITION BY c.id)>1 AS shared,
             count(flow_count) OVER (PARTITION BY installation) used_count,
             count(*) FILTER(WHERE available) OVER (PARTITION BY installation) available_count,
             row_number() OVER (PARTITION BY installation ORDER BY flow_count DESC NULLS LAST,lower(c.name),c.id) AS rank
           FROM accounts
           JOIN credentials c ON c.tenant_id=$1 AND c.id=accounts.id
         ) SELECT * FROM ranked WHERE rank<=5 ORDER BY installation,rank"
    ).bind(tenant).fetch_all(pool).await?)
}

#[test]
fn contract_ignores_presentation_but_pins_authentication_and_destination() {
    let mut d: Definition = serde_json::from_value(serde_json::json!({
        "id":"account","label":"Account","origin":"https://shop.example",
        "fields":[{"name":"user","label":"User","secret":false},{"name":"key","label":"Token","secret":true}],
        "auth":{"kind":"basic","username":"user","password":"key"}
    })).unwrap();
    let original = fingerprint(&d, false, false);
    d.fields.reverse();
    d.fields[0].label = "Password".into();
    d.label = "Shop".into();
    assert_eq!(fingerprint(&d, false, false), original);
    assert_ne!(fingerprint(&d, true, false), original);
    assert_ne!(fingerprint(&d, false, true), original);
    let mut changed = d.clone();
    changed.fields[0].secret = false;
    assert_ne!(fingerprint(&changed, false, false), original);
    changed = d.clone();
    changed.origin = Some("https://other.example".into());
    assert_ne!(fingerprint(&changed, false, false), original);
    changed = d.clone();
    changed.test_path = Some("/account".into());
    assert_ne!(fingerprint(&changed, false, false), original);
    d.auth = wormation_credentials::plugin::Auth::Bearer {
        token: "key".into(),
    };
    assert_ne!(fingerprint(&d, false, false), original);
}
