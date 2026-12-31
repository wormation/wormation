mod dependencies;
mod deployments;
mod format;
mod node_test;
pub use dependencies::{
    CleanUpPackageExecutions, DependencyReview, clean_up_package_executions, review_dependencies,
};
pub use deployments::{
    Deployment, Update, UpdateReview, history, release_page, review_update, update,
};

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction, types::Json};
use wormation_db::{
    PgPool, Uuid, credentials, flows as store,
    internal_tables::{Access, Authority},
    packages as db,
    retention::FlowTimezone,
    versions,
};
use wormation_engine::{FlowDefinition, Node};
use wormation_nodes::Registry;
use wormation_triggers::{
    package::{Reference, Release},
    subflow,
};

use crate::{Error, Result, bundles, environments, flows};
pub use format::{Artifact, Contract, Draft, Entry, Summary};
pub use node_test::{NodeInput, NodeTest, test_member_node};

#[derive(Serialize, sqlx::FromRow)]
pub struct Member {
    pub id: Uuid,
    pub key: Uuid,
    pub name: String,
    pub draft_version: i64,
}

#[derive(Serialize)]
pub struct DraftState {
    pub package: String,
    pub revision: i64,
    pub discard_token: String,
    pub draft: Draft,
    pub members: Vec<Member>,
}

impl DraftState {
    fn new(
        tenant: Uuid,
        package: &str,
        revision: i64,
        base: Option<Uuid>,
        draft: Draft,
        members: Vec<Member>,
    ) -> Self {
        let versions: Vec<_> = members.iter().map(|m| (m.id, m.draft_version)).collect();
        let discard_token = format::hash(
            &json!(["discard", tenant, package, revision, base, versions]).to_string(),
        );
        Self {
            package: package.into(),
            revision,
            discard_token,
            draft,
            members,
        }
    }
}

#[derive(Serialize)]
pub struct Preview {
    pub summary: Summary,
    pub credentials: BTreeSet<bundles::Credential>,
    pub variables: BTreeSet<String>,
    pub problems: Vec<String>,
}

#[derive(Serialize)]
pub struct Review {
    pub revision: String,
    pub preview: Preview,
    pub entry_changes: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggested: Option<Bindings>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test_bindings: Option<Bindings>,
    pub base: Option<(String, i32, String)>,
}

impl Review {
    pub fn restrict(&mut self, can_read: bool) {
        if !can_read {
            self.suggested = None;
            self.test_bindings = None;
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq, Ord, PartialOrd)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub alias: String,
    pub kind: String,
    pub credential: Uuid,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Bindings {
    #[serde(default)]
    pub skill_choices: BTreeMap<String, String>,
    pub environment: String,
    #[serde(default)]
    pub credentials: Vec<Binding>,
}

#[derive(Serialize, sqlx::FromRow)]
pub struct LibraryPackage {
    pub package_name: String,
    pub version: String,
    pub title: String,
    pub description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    pub member_count: i32,
    pub entry_count: i32,
    pub all_releases_deprecated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_draft: Option<bool>,
    #[sqlx(json(nullable))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latest_available: Option<Release>,
}

#[derive(Serialize, sqlx::FromRow)]
pub struct LibraryDraft {
    pub package_name: String,
    pub title: String,
    pub description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    pub has_installed_release: bool,
    #[sqlx(json(nullable))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latest_available: Option<Release>,
}

// Both Library views use the same release ordering. Keep the newest deprecated
// row for history when no version can be edited.
macro_rules! featured_release {
    () => {
        "LATERAL (
           SELECT version, summary, deprecated FROM flow_package_releases
           WHERE tenant_id = $1 AND name = p.name AND NOT is_test AND NOT removed AND deployment_of IS NULL
           ORDER BY deprecated, major DESC, minor DESC, patch DESC LIMIT 1
         ) featured"
    };
}

fn validate_search(search: &str) -> Result<()> {
    if search.len() > 160 {
        return Err(Error::Invalid("search is limited to 160 bytes".into()));
    }
    Ok(())
}

pub async fn library_packages(
    pool: &PgPool,
    tenant: Uuid,
    search: &str,
    package_name: &str,
    offset: u32,
    include_drafts: bool,
) -> Result<Vec<LibraryPackage>> {
    validate_search(search)?;
    // Page matching names first so older title matches do not change the featured release.
    Ok(sqlx::query_as(concat!(
        "WITH names AS (
           SELECT DISTINCT name FROM flow_package_releases
            WHERE tenant_id = $1 AND NOT is_test AND NOT removed AND deployment_of IS NULL
             AND ($3 = '' OR name = $3)
             AND ($2 = '' OR strpos(lower(name), lower($2)) > 0
                          OR strpos(lower(summary->>'title'), lower($2)) > 0)
           ORDER BY name LIMIT 51 OFFSET $4
         )
         SELECT p.name AS package_name, featured.version,
                CASE WHEN NOT featured.deprecated THEN featured.summary->'release' END AS latest_available,
                featured.summary->>'title' AS title,
                COALESCE(featured.summary->>'description', '') AS description,
                -- Like a flow icon, a saved choice shows at once, not only after publishing.
                COALESCE((SELECT draft->>'icon' FROM flow_packages WHERE tenant_id = $1 AND name = p.name),
                         featured.summary->>'icon') AS icon,
                (featured.summary->>'member_count')::int AS member_count,
                (SELECT count(*)::int FROM jsonb_object_keys(featured.summary->'entries')) AS entry_count,
                featured.deprecated AS all_releases_deprecated,
                CASE WHEN $5 THEN EXISTS (
                  SELECT FROM flow_packages WHERE tenant_id = $1 AND name = p.name
                ) END AS has_draft
         FROM names p CROSS JOIN ",
        featured_release!(),
        " ORDER BY p.name",
    ))
    .bind(tenant)
    .bind(search)
    .bind(package_name)
    .bind(i64::from(offset))
    .bind(include_drafts)
    .fetch_all(pool)
    .await?)
}

pub async fn library_drafts(
    pool: &PgPool,
    tenant: Uuid,
    search: &str,
    offset: u32,
) -> Result<Vec<LibraryDraft>> {
    validate_search(search)?;
    Ok(sqlx::query_as(concat!(
        "SELECT p.name AS package_name, p.draft->>'title' AS title,
                COALESCE(p.draft->>'description', '') AS description,
                p.draft->>'icon' AS icon,
                featured.version IS NOT NULL AS has_installed_release,
                CASE WHEN NOT featured.deprecated THEN featured.summary->'release' END AS latest_available
         FROM flow_packages p LEFT JOIN ",
        featured_release!(),
        " ON true
         WHERE p.tenant_id = $1
           AND ($2 = '' OR strpos(lower(p.name), lower($2)) > 0
                        OR strpos(lower(p.draft->>'title'), lower($2)) > 0)
         ORDER BY p.name LIMIT 51 OFFSET $3",
    ))
    .bind(tenant)
    .bind(search)
    .bind(i64::from(offset))
    .fetch_all(pool)
    .await?)
}

pub async fn catalog(
    pool: &PgPool,
    tenant: Uuid,
    search: &str,
    offset: u32,
) -> Result<Vec<Summary>> {
    catalog_filtered(pool, tenant, search, "", offset).await
}

pub async fn catalog_filtered(
    pool: &PgPool,
    tenant: Uuid,
    search: &str,
    package_name: &str,
    offset: u32,
) -> Result<Vec<Summary>> {
    validate_search(search)?;
    let rows: Vec<(Json<Summary>, bool)> = sqlx::query_as(
        "SELECT summary, deprecated FROM flow_package_releases
           WHERE tenant_id = $1 AND NOT is_test AND NOT removed AND deployment_of IS NULL
           AND ($4 = '' OR name = $4)
           AND ($2 = '' OR strpos(lower(name), lower($2)) > 0 OR strpos(lower(summary->>'title'), lower($2)) > 0)
         ORDER BY name, major DESC, minor DESC, patch DESC LIMIT 51 OFFSET $3",
    )
    .bind(tenant).bind(search).bind(i64::from(offset)).bind(package_name).fetch_all(pool).await?;
    Ok(rows
        .into_iter()
        .map(|(Json(mut summary), deprecated)| {
            summary.deprecated = deprecated;
            summary
        })
        .collect())
}

pub async fn draft_names(
    pool: &PgPool,
    tenant: Uuid,
    search: &str,
    offset: u32,
) -> Result<Vec<String>> {
    validate_search(search)?;
    Ok(sqlx::query_scalar(
        "SELECT name FROM flow_packages WHERE tenant_id = $1 AND strpos(lower(name), lower($2)) > 0
         ORDER BY name LIMIT 51 OFFSET $3",
    )
    .bind(tenant)
    .bind(search)
    .bind(i64::from(offset))
    .fetch_all(pool)
    .await?)
}

// Acquire before the draft row on both creation paths and discard. Keep
// ordinary edits serialized by load_draft alone.
async fn lock_draft_name(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    package: &str,
) -> Result<i64> {
    sqlx::query("INSERT INTO package_draft_revisions (tenant_id, name) VALUES ($1, $2) ON CONFLICT DO NOTHING")
        .bind(tenant).bind(package).execute(&mut **tx).await?;
    Ok(sqlx::query_scalar(
        "SELECT last_discarded FROM package_draft_revisions WHERE tenant_id=$1 AND name=$2 FOR UPDATE",
    ).bind(tenant).bind(package).fetch_one(&mut **tx).await?)
}

async fn create_draft(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    package: &str,
    last_discarded: i64,
    draft: &Draft,
    base: Option<Uuid>,
) -> Result<i64> {
    sqlx::query_scalar(
        "INSERT INTO flow_packages (tenant_id, name, revision, draft, base_deployment)
         VALUES ($1, $2, $3::bigint + 1, $4, $5) ON CONFLICT DO NOTHING RETURNING revision",
    )
    .bind(tenant)
    .bind(package)
    .bind(last_discarded)
    .bind(Json(draft))
    .bind(base)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::AlreadyExists(
        "a draft for this package already exists",
    ))
}

async fn load_draft(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    package: &str,
) -> Result<(i64, Draft, Option<Uuid>)> {
    let row: Option<(i64, Json<Draft>, Option<Uuid>)> = sqlx::query_as(
        "SELECT revision, draft, base_deployment FROM flow_packages WHERE tenant_id = $1 AND name = $2 FOR UPDATE",
    )
    .bind(tenant)
    .bind(package)
    .fetch_optional(&mut **tx)
    .await?;
    row.map(|(revision, Json(draft), base)| (revision, draft, base))
        .ok_or(Error::NotFound("package draft"))
}

async fn members(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    package: &str,
) -> Result<Vec<Member>> {
    Ok(sqlx::query_as(
        "SELECT id, package_member_key AS key, name, draft_version FROM flows
         WHERE tenant_id = $1 AND package_name = $2 AND package_release_id IS NULL ORDER BY package_member_key
         FOR UPDATE",
    )
    .bind(tenant).bind(package).fetch_all(&mut **tx).await?)
}

async fn locked_state(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    package: &str,
) -> Result<DraftState> {
    let (revision, draft, base) = load_draft(tx, tenant, package).await?;
    let members = members(tx, tenant, package).await?;
    Ok(DraftState::new(
        tenant, package, revision, base, draft, members,
    ))
}

pub async fn get_draft(pool: &PgPool, tenant: Uuid, package: &str) -> Result<DraftState> {
    let mut tx = pool.begin().await?;
    let state = locked_state(&mut tx, tenant, package).await?;
    tx.commit().await?;
    Ok(state)
}

pub async fn discard_draft(
    pool: &PgPool,
    tenant: Uuid,
    package: &str,
    token: &str,
) -> Result<bool> {
    format::name(package)?;
    if token.is_empty() {
        return Err(Error::Invalid("provide the draft discard token".into()));
    }
    let mut tx = pool.begin().await?;
    lock_draft_name(&mut tx, tenant, package).await?;
    let state = locked_state(&mut tx, tenant, package).await?;
    if state.discard_token != token {
        return Err(Error::Conflict(
            "the shared draft changed; reload it before discarding",
        ));
    }
    // As with remove_member, cascades clean up revisions and references.
    // Installed, deployed and test members all have a package_release_id.
    sqlx::query(
        "DELETE FROM flows WHERE tenant_id=$1 AND package_name=$2 AND package_release_id IS NULL",
    )
    .bind(tenant)
    .bind(package)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM flow_packages WHERE tenant_id=$1 AND name=$2")
        .bind(tenant)
        .bind(package)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "UPDATE package_draft_revisions SET last_discarded=$3 WHERE tenant_id=$1 AND name=$2",
    )
    .bind(tenant)
    .bind(package)
    .bind(state.revision)
    .execute(&mut *tx)
    .await?;
    let installed = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM flow_package_releases WHERE tenant_id=$1 AND name=$2
          AND NOT is_test AND NOT removed AND deployment_of IS NULL)",
    )
    .bind(tenant)
    .bind(package)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(installed)
}

/// Keep an icon seeded from a release even if this server's catalog lacks it.
fn validate_icon(draft: &Draft, current: Option<&Draft>) -> Result<()> {
    if draft.icon.as_ref().is_some_and(|icon| {
        current.and_then(|draft| draft.icon.as_ref()) != Some(icon)
            && !wormation_db::resource_icons::contains(icon)
    }) {
        return Err(Error::Invalid(
            "select a package icon from the flow icon catalog".into(),
        ));
    }
    Ok(())
}

pub async fn save_draft(
    pool: &PgPool,
    tenant: Uuid,
    package: &str,
    expected: i64,
    draft: Draft,
) -> Result<DraftState> {
    format::name(package)?;
    format::draft(&draft)?;
    let mut tx = pool.begin().await?;
    let (revision, base) = if expected == 0 {
        validate_icon(&draft, None)?;
        let last = lock_draft_name(&mut tx, tenant, package).await?;
        (
            create_draft(&mut tx, tenant, package, last, &draft, None).await?,
            None,
        )
    } else {
        let (revision, current, base) = load_draft(&mut tx, tenant, package).await?;
        if revision != expected {
            return Err(Error::Conflict("the package draft changed; reload it"));
        }
        validate_icon(&draft, Some(&current))?;
        sqlx::query("UPDATE flow_packages SET draft = $3, revision = revision + 1 WHERE tenant_id = $1 AND name = $2")
            .bind(tenant).bind(package).bind(Json(&draft)).execute(&mut *tx).await?;
        (revision + 1, base)
    };
    let members = members(&mut tx, tenant, package).await?;
    if draft
        .placement
        .keys()
        .chain(draft.entries.values().map(|entry| &entry.member))
        .any(|key| !members.iter().any(|member| member.key == *key))
    {
        return Err(Error::Invalid(
            "the draft names a flow that is not a package member".into(),
        ));
    }
    tx.commit().await?;
    Ok(DraftState::new(
        tenant, package, revision, base, draft, members,
    ))
}

pub struct AddMembers<'a> {
    pub package: &'a str,
    pub expected: i64,
    pub title: &'a str,
    pub copy: &'a [Uuid],
    pub folder: &'a [String],
    pub actor: Option<Uuid>,
    pub table_access: Access,
}

pub async fn add_members(
    pool: &PgPool,
    registry: &Registry,
    tenant: Uuid,
    edit: AddMembers<'_>,
) -> Result<DraftState> {
    let AddMembers {
        package,
        expected,
        title,
        copy,
        folder,
        actor,
        table_access,
    } = edit;
    let mut tx = pool.begin().await?;
    let (revision, mut draft, base) = load_draft(&mut tx, tenant, package).await?;
    if revision != expected {
        return Err(Error::Conflict("the package draft changed; reload it"));
    }
    if !folder.is_empty() && !draft.folders.contains(folder) {
        return Err(Error::NotFound("package folder"));
    }
    let current = members(&mut tx, tenant, package).await?;
    if copy.len() > 50 || current.len() + copy.len().max(1) > 50 {
        return Err(Error::Invalid(
            "a package may contain at most 50 flows".into(),
        ));
    }
    let mut source: Vec<versions::Portable> = sqlx::query_as(
        "SELECT id, portable_id, name, definition, settings, draft_version AS version FROM flows
          WHERE tenant_id = $1 AND package_name IS NULL AND archive_id IS NULL AND id = ANY($2) ORDER BY id FOR SHARE",
    )
    .bind(tenant)
    .bind(copy)
    .fetch_all(&mut *tx)
    .await?;
    if source.len() != copy.len() {
        return Err(Error::Invalid(
            "select distinct ordinary flows from this tenant".into(),
        ));
    }
    if source.is_empty() {
        let mut definition = flows::default_definition();
        definition.nodes[0].kind = subflow::KIND.into();
        source.push(versions::Portable {
            id: Uuid::new_v4(),
            portable_id: Uuid::new_v4(),
            name: title.trim().into(),
            definition: Json(definition),
            settings: Json(wormation_db::retention::FlowSettings {
                timezone: Some(FlowTimezone::Tenant),
                ..Default::default()
            }),
            version: 1,
        });
    }
    let ids: BTreeMap<_, _> = source
        .iter()
        .map(|flow| (flow.id, Uuid::new_v4()))
        .collect();
    for mut source in source {
        crate::internal_tables::require_author(&source.definition.0, table_access)?;
        source.settings.0.folder.clear();
        source.settings.0.environment = None;
        for node in &mut source.definition.0.nodes {
            if node.kind == subflow::EXECUTE_KIND
                && let Some(id) = node.config["flowId"]
                    .as_str()
                    .and_then(|id| id.parse::<Uuid>().ok())
                && let Some(target) = ids.get(&id)
            {
                node.config["flowId"] = json!(target);
            }
        }
        let prepared = flows::prepare(
            registry,
            &source.name,
            &source.definition.0,
            Some(&source.settings.0),
        )?;
        let row = store::save_in(
            &mut tx,
            tenant,
            store::Save {
                id: None,
                name: &source.name,
                definition: &source.definition.0,
                enabled: false,
                settings: Some(&source.settings.0),
                credentials: &prepared.credentials,
                registrations: &[],
            },
            &versions::Edit {
                actor,
                message: "Add package draft member",
                ..Default::default()
            },
            Some((ids[&source.id], Uuid::new_v4())),
        )
        .await?
        .ok_or(Error::Conflict("could not create the member"))?;
        let key = Uuid::new_v4();
        db::own(&mut tx, tenant, row.id, package, None, key).await?;
        if !folder.is_empty() {
            draft.placement.insert(key, folder.to_vec());
        }
    }
    sqlx::query(
        "UPDATE flow_packages SET draft = $3, revision = revision + 1 WHERE tenant_id = $1 AND name = $2",
    )
    .bind(tenant)
    .bind(package)
    .bind(Json(&draft))
    .execute(&mut *tx)
    .await?;
    let members = members(&mut tx, tenant, package).await?;
    tx.commit().await?;
    Ok(DraftState::new(
        tenant,
        package,
        revision + 1,
        base,
        draft,
        members,
    ))
}

pub async fn remove_member(
    pool: &PgPool,
    tenant: Uuid,
    package: &str,
    expected: i64,
    key: Uuid,
) -> Result<DraftState> {
    let mut tx = pool.begin().await?;
    let (revision, mut draft, base) = load_draft(&mut tx, tenant, package).await?;
    if revision != expected {
        return Err(Error::Conflict("the package draft changed; reload it"));
    }
    if draft.entries.values().any(|entry| entry.member == key) {
        return Err(Error::Conflict("remove the member's entry points first"));
    }
    let removed = sqlx::query(
        "DELETE FROM flows WHERE tenant_id = $1 AND package_name = $2
                               AND package_release_id IS NULL AND package_member_key = $3",
    )
    .bind(tenant)
    .bind(package)
    .bind(key)
    .execute(&mut *tx)
    .await?;
    if removed.rows_affected() != 1 {
        return Err(Error::NotFound("package draft member"));
    }
    draft.placement.remove(&key);
    sqlx::query("UPDATE flow_packages SET draft = $3, revision = revision + 1 WHERE tenant_id = $1 AND name = $2")
        .bind(tenant).bind(package).bind(Json(&draft)).execute(&mut *tx).await?;
    let members = members(&mut tx, tenant, package).await?;
    tx.commit().await?;
    Ok(DraftState::new(
        tenant,
        package,
        revision + 1,
        base,
        draft,
        members,
    ))
}

async fn next_release_version(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    package: &str,
) -> Result<String> {
    let latest: Option<i64> = sqlx::query_scalar(
        "SELECT major FROM flow_package_releases
         WHERE tenant_id = $1 AND name = $2 AND NOT is_test AND deployment_of IS NULL ORDER BY major DESC LIMIT 1",
    )
    .bind(tenant)
    .bind(package)
    .fetch_optional(&mut **tx)
    .await?;
    let major = latest
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| Error::Invalid("no higher package release number is available".into()))?;
    Ok(format!("{major}.0.0"))
}

#[derive(Clone, Copy)]
pub struct MemberTest<'a> {
    pub flow_id: Uuid,
    pub trigger_node: &'a str,
}

enum Snapshot<'a> {
    Release(&'a str),
    MemberTest(MemberTest<'a>),
}

const MEMBER_TEST_ENTRY: &str = "member-test";

async fn load_members(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    package: &str,
) -> Result<Vec<versions::Portable>> {
    Ok(sqlx::query_as(
        "SELECT id, package_member_key AS portable_id, name, definition, settings, draft_version AS version FROM flows
         WHERE tenant_id = $1 AND package_name = $2 AND package_release_id IS NULL
         ORDER BY package_member_key FOR SHARE",
    )
    .bind(tenant).bind(package).fetch_all(&mut **tx).await?)
}

fn select_test_members(
    rows: &mut Vec<versions::Portable>,
    draft: &mut Draft,
    target: MemberTest<'_>,
) -> Result<()> {
    let rows_by_id: BTreeMap<_, _> = rows.iter().map(|row| (row.id, row)).collect();
    let member = rows_by_id
        .get(&target.flow_id)
        .ok_or(Error::NotFound("package draft member"))?;
    if !member
        .definition
        .nodes
        .iter()
        .any(|node| node.id == target.trigger_node && node.kind == subflow::KIND && !node.disabled)
    {
        return Err(Error::Invalid("select an enabled Sub-flow trigger".into()));
    }

    let mut pending = vec![target.flow_id];
    let mut visited = BTreeSet::new();
    while let Some(id) = pending.pop() {
        if visited.insert(id)
            && let Some(row) = rows_by_id.get(&id)
        {
            pending.extend(
                row.definition
                    .nodes
                    .iter()
                    .filter_map(format::helper_target),
            );
        }
    }
    // The test uses an internal entry to start the chosen trigger in the snapshot.
    // Entries from the package draft are unrelated to this test.
    draft.entries = BTreeMap::from([(
        MEMBER_TEST_ENTRY.into(),
        Entry {
            title: "Test flow".into(),
            description: String::new(),
            member: member.portable_id,
            trigger_node: target.trigger_node.into(),
            result_node: target.trigger_node.into(),
            result_port: "main".into(),
            output: Default::default(),
        },
    )]);
    rows.retain(|row| visited.contains(&row.id));
    let keys: BTreeSet<_> = rows.iter().map(|row| row.portable_id).collect();
    draft.placement.retain(|key, _| keys.contains(key));
    Ok(())
}

// Keep all inheriting members on the same tenant setting for the transaction.
// The zone participates in the review token but the portable artifact still
// carries the author's choice to inherit in the receiving tenant.
async fn inherited_zone(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    preferences: impl Iterator<Item = Option<FlowTimezone>>,
) -> Result<Option<FlowTimezone>> {
    if preferences
        .flatten()
        .any(|zone| zone == FlowTimezone::Tenant)
    {
        let zone: String = sqlx::query_scalar("SELECT timezone FROM tenants WHERE id=$1 FOR SHARE")
            .bind(tenant)
            .fetch_one(&mut **tx)
            .await?;
        return Ok(Some(FlowTimezone::Fixed(zone.parse().map_err(|_| {
            Error::Invalid("invalid tenant time zone".into())
        })?)));
    }
    Ok(None)
}

async fn seal(
    tx: &mut Transaction<'_, Postgres>,
    registry: &Registry,
    tenant: Uuid,
    package: &str,
    snapshot: Snapshot<'_>,
    credential_metadata: &[credentials::Metadata],
) -> Result<(String, Artifact, Vec<Binding>)> {
    let (revision, mut draft, _) = load_draft(tx, tenant, package).await?;
    let version = match snapshot {
        Snapshot::Release(version) if !version.is_empty() => {
            format::version(version)?;
            version.to_owned()
        }
        _ => next_release_version(tx, tenant, package).await?,
    };
    let mut rows = load_members(tx, tenant, package).await?;
    if let Snapshot::MemberTest(target) = snapshot {
        select_test_members(&mut rows, &mut draft, target)?;
    }
    let revisions: Vec<_> = rows.iter().map(|row| (row.id, row.version)).collect();
    let local: BTreeSet<_> = rows.iter().map(|row| row.id).collect();
    let mut references = BTreeMap::new();
    for row in &rows {
        if row.settings.error_flow_id.is_some() {
            return Err(Error::Invalid(format!(
                "member {}: remove the error-flow reference",
                row.name
            )));
        }
        for node in row
            .definition
            .nodes
            .iter()
            .filter(|node| node.kind == subflow::EXECUTE_KIND)
        {
            let target = format::helper_target(node);
            if target.is_none_or(|target| !local.contains(&target)) {
                return Err(Error::Invalid(format!(
                    "member {}, node {}: select a fixed Execute Flow target inside this package",
                    row.name, node.id,
                )));
            }
        }
        for node in &row.definition.nodes {
            for id in bundles::node_credential_ids(registry, node)? {
                references.entry(id).or_insert((&row.name, &node.id));
            }
        }
    }
    let metadata: BTreeMap<_, _> = credential_metadata.iter().map(|c| (c.id, c)).collect();
    let mut aliases = BTreeSet::new();
    let mut sources = Vec::new();
    for (id, (member, node)) in references {
        let credential = metadata.get(&id).ok_or_else(|| {
            Error::Invalid(format!(
                "member {member}, node {node}: select an accessible credential"
            ))
        })?;
        if !aliases.insert((&credential.kind, &credential.name)) {
            return Err(Error::Invalid(format!(
                "member {member}, node {node}: use distinct names for the referenced {} credentials named {:?}",
                credential.kind, credential.name
            )));
        }
        sources.push(Binding {
            alias: credential.name.clone(),
            kind: credential.kind.clone(),
            credential: credential.id,
        });
    }
    // Test pins and environment assignments are local to the source draft.
    let mut members = bundles::export_workflows(rows, credential_metadata, registry)?;
    bundles::skills::attach(tx, tenant, &mut members).await?;
    let inputs = format::contracts(&draft, &members, registry)?;
    let node_types = members
        .iter()
        .flat_map(|member| member.definition.nodes.iter().map(|node| node.kind.clone()))
        .collect();
    let mut dependencies = BTreeSet::new();
    for member in &members {
        dependencies.extend(
            format::references(&member.definition)?
                .into_iter()
                .map(|reference| reference.release),
        );
    }
    let artifact = Artifact {
        format: if bundles::skills::included(&members) {
            3
        } else if bundles::pinned(&members) {
            2
        } else {
            format::FORMAT
        },
        package: package.into(),
        version,
        draft,
        inputs,
        members,
        node_types,
        dependencies,
    };
    artifact.validate(registry)?;
    let zone = inherited_zone(
        tx,
        tenant,
        artifact.members.iter().map(|m| m.settings.timezone),
    )
    .await?;
    sources.sort();
    let token = format::hash(
        &json!([
            tenant,
            package,
            artifact.version,
            revision,
            revisions,
            sources,
            zone,
            format::hash(&artifact.canonical()?)
        ])
        .to_string(),
    );
    let token = match snapshot {
        Snapshot::MemberTest(target) => format::hash(
            &json!([
                token,
                MEMBER_TEST_ENTRY,
                target.flow_id,
                target.trigger_node
            ])
            .to_string(),
        ),
        Snapshot::Release(_) => token,
    };
    Ok((token, artifact, sources))
}

fn unavailable(reference: &Reference) -> String {
    format!(
        "install {}@{} with digest {} and entry {}",
        reference.release.package,
        reference.release.version,
        reference.release.digest,
        reference.entry
    )
}

pub async fn check_references(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    definition: &FlowDefinition,
) -> Result<()> {
    for reference in format::references(definition)? {
        if db::resolve(&mut **tx, tenant, &reference).await?.is_none() {
            return Err(Error::Invalid(unavailable(&reference)));
        }
    }
    Ok(())
}

async fn preview_artifact(
    tx: &mut Transaction<'_, Postgres>,
    registry: &Registry,
    tenant: Uuid,
    artifact: &Artifact,
    digest: String,
) -> Result<Preview> {
    let mut problems: BTreeSet<String> = artifact
        .node_types
        .iter()
        .filter(|kind| registry.get(kind).is_none())
        .map(|kind| format!("install the node type {kind}"))
        .collect();
    for member in &artifact.members {
        for reference in format::references(&member.definition)? {
            if db::resolve(&mut **tx, tenant, &reference).await?.is_none() {
                problems.insert(unavailable(&reference));
            }
        }
    }
    Ok(Preview {
        summary: artifact.summary(digest),
        credentials: artifact.credentials(),
        variables: artifact.draft.variables.clone(),
        problems: problems.into_iter().collect(),
    })
}

pub async fn preview(
    pool: &PgPool,
    registry: &Registry,
    tenant: Uuid,
    text: &str,
) -> Result<Preview> {
    let artifact = Artifact::decode(text, registry)?;
    let mut tx = pool.begin().await?;
    let digest = format::hash(&artifact.canonical()?);
    let mut result = preview_artifact(&mut tx, registry, tenant, &artifact, digest.clone()).await?;
    let existing: Option<String> = sqlx::query_scalar(
        "SELECT digest FROM flow_package_releases WHERE tenant_id = $1 AND name = $2 AND version = $3 AND NOT is_test",
    ).bind(tenant).bind(&artifact.package).bind(&artifact.version).fetch_optional(&mut *tx).await?;
    if existing.is_some_and(|existing| existing != digest) {
        result
            .problems
            .push("This version is already reserved for different content.".into());
    }
    tx.commit().await?;
    Ok(result)
}

async fn adjacent(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    package: &str,
    (major, minor, patch): (i64, i64, i64),
    earlier: bool,
) -> Result<Option<Summary>> {
    let query = if earlier {
        "SELECT summary FROM flow_package_releases WHERE tenant_id = $1 AND name = $2 AND NOT is_test
         AND deployment_of IS NULL AND (major, minor, patch) < ($3, $4, $5) ORDER BY major DESC, minor DESC, patch DESC LIMIT 1"
    } else {
        "SELECT summary FROM flow_package_releases WHERE tenant_id = $1 AND name = $2 AND NOT is_test
         AND deployment_of IS NULL AND major = $3 AND (minor, patch) > ($4, $5) ORDER BY minor, patch LIMIT 1"
    };
    let summary: Option<Json<Summary>> = sqlx::query_scalar(query)
        .bind(tenant)
        .bind(package)
        .bind(major)
        .bind(minor)
        .bind(patch)
        .fetch_optional(&mut **tx)
        .await?;
    Ok(summary.map(|Json(summary)| summary))
}

fn same_major(release: &Summary, major: i64) -> bool {
    format::version(&release.release.version).is_ok_and(|version| version.0 == major)
}

pub async fn review(
    pool: &PgPool,
    registry: &Registry,
    tenant: Uuid,
    package: &str,
    version: &str,
) -> Result<Review> {
    let metadata = credentials::list(pool, tenant).await?;
    let mut tx = pool.begin().await?;
    let (revision, artifact, sources) = seal(
        &mut tx,
        registry,
        tenant,
        package,
        Snapshot::Release(version),
        &metadata,
    )
    .await?;
    let mut preview = preview_artifact(
        &mut tx,
        registry,
        tenant,
        &artifact,
        format::hash(&artifact.canonical()?),
    )
    .await?;
    let mut changes = Vec::new();
    let version = format::version(&artifact.version)?;
    if let Some(before) = adjacent(&mut tx, tenant, package, version, true).await? {
        for (key, contract) in &preview.summary.entries {
            match before.entries.get(key) {
                None => changes.push(format!("Added {key}")),
                Some(old)
                    if old.input.shape() != contract.input.shape()
                        || old.output.shape() != contract.output.shape() =>
                {
                    changes.push(format!("Changed the contract of {key}"))
                }
                _ => {}
            }
        }
        changes.extend(
            before
                .entries
                .keys()
                .filter(|key| !preview.summary.entries.contains_key(*key))
                .map(|key| format!("Removed {key}")),
        );
        if same_major(&before, version.0)
            && let Err(error) = format::compatible(&before, &preview.summary)
        {
            preview.problems.push(error.to_string());
        }
    }
    let (base, suggested) = deployments::draft_defaults(&mut tx, tenant, package, &sources).await?;
    tx.commit().await?;
    Ok(Review {
        revision,
        preview,
        entry_changes: changes,
        suggested: Some(suggested),
        test_bindings: Some(deployments::local(sources)),
        base,
    })
}

pub async fn review_member_test(
    pool: &PgPool,
    registry: &Registry,
    tenant: Uuid,
    package: &str,
    target: MemberTest<'_>,
) -> Result<Review> {
    let metadata = credentials::list(pool, tenant).await?;
    let mut tx = pool.begin().await?;
    let (revision, artifact, sources) = seal(
        &mut tx,
        registry,
        tenant,
        package,
        Snapshot::MemberTest(target),
        &metadata,
    )
    .await?;
    let preview = preview_artifact(
        &mut tx,
        registry,
        tenant,
        &artifact,
        format::hash(&artifact.canonical()?),
    )
    .await?;
    tx.commit().await?;
    Ok(Review {
        revision,
        preview,
        entry_changes: vec![],
        suggested: Some(deployments::local(sources)),
        test_bindings: None,
        base: None,
    })
}

enum InstallMode {
    Import,
    Release {
        auto: bool,
        sources: Vec<Binding>,
    },
    Deployment {
        root: Uuid,
        number: i32,
        sources: Vec<Binding>,
    },
    Test,
}

async fn require_environment(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    environment: &str,
    variables: &BTreeSet<String>,
) -> Result<()> {
    environments::validate_name(environment)?;
    if variables.is_empty() {
        return Ok(());
    }
    let available: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM environment_variables WHERE tenant_id = $1 AND environment = $2",
    )
    .bind(tenant)
    .bind(environment)
    .fetch_all(&mut **tx)
    .await?;
    if let Some(missing) = variables
        .iter()
        .find(|required| !available.contains(required))
    {
        return Err(Error::Invalid(format!(
            "configure variable {missing} in environment {environment}"
        )));
    }
    Ok(())
}

async fn install_into(
    tx: &mut Transaction<'_, Postgres>,
    registry: &Registry,
    tenant: Uuid,
    mut artifact: Artifact,
    bindings: Bindings,
    authority: Authority,
    mode: InstallMode,
) -> Result<(Summary, Uuid)> {
    for member in &artifact.members {
        crate::internal_tables::require_author(&member.definition, authority.access)?;
    }
    let artifact_json = artifact.canonical()?;
    let digest = format::hash(&artifact_json);
    let (major, minor, patch) = format::version(&artifact.version)?;
    // Serialize installs, removals and environment changes for the tenant.
    wormation_db::environments::lock(tx, tenant).await?;
    let mut preview = preview_artifact(tx, registry, tenant, &artifact, digest.clone()).await?;
    if matches!(mode, InstallMode::Release { auto: true, .. })
        && next_release_version(tx, tenant, &artifact.package).await? != artifact.version
    {
        return Err(Error::Conflict(
            "the next package version changed; review it again",
        ));
    }
    let test = matches!(mode, InstallMode::Test);
    let deployment = match &mode {
        InstallMode::Deployment { root, number, .. } => Some((*root, *number)),
        _ => None,
    };
    let mut reinstall = None;
    if !test && deployment.is_none() {
        db::lock_release_pins(tx, tenant, &artifact.package, &artifact.version).await?;
        let found: Option<(Uuid, String, Json<Summary>, bool, bool)> = sqlx::query_as(
            "SELECT id, digest, summary, deprecated, removed FROM flow_package_releases
             WHERE tenant_id = $1 AND name = $2 AND version = $3 AND NOT is_test",
        )
        .bind(tenant)
        .bind(&artifact.package)
        .bind(&artifact.version)
        .fetch_optional(&mut **tx)
        .await?;
        if let Some((id, existing, Json(mut summary), deprecated, removed)) = found {
            if existing != digest {
                return Err(Error::AlreadyExists(
                    "this package version has different content",
                ));
            }
            summary.deprecated = deprecated;
            if !removed {
                return Ok((summary, id));
            }
            reinstall = Some(id);
            preview.summary.deprecated = deprecated;
        }
        if let Some(older) =
            adjacent(tx, tenant, &artifact.package, (major, minor, patch), true).await?
            && same_major(&older, major)
        {
            format::compatible(&older, &preview.summary)?;
        }
        if let Some(newer) =
            adjacent(tx, tenant, &artifact.package, (major, minor, patch), false).await?
        {
            format::compatible(&preview.summary, &newer)?;
        }
    }
    if !preview.problems.is_empty() {
        return Err(Error::Invalid(preview.problems.join("; ")));
    }
    require_environment(tx, tenant, &bindings.environment, &preview.variables).await?;
    let mapping = deployments::mapping(&mode, &bindings);
    let mut choices = BTreeMap::new();
    for binding in bindings.credentials {
        if choices
            .insert(
                bundles::Credential {
                    name: binding.alias,
                    kind: binding.kind,
                },
                binding.credential,
            )
            .is_some()
        {
            return Err(Error::Invalid(
                "each credential alias requires one binding".into(),
            ));
        }
    }
    if !choices.keys().eq(preview.credentials.iter()) {
        return Err(Error::Invalid(
            "bind each of the package's declared credential aliases".into(),
        ));
    }
    let mut credential_choices: Vec<_> = choices.iter().collect();
    credential_choices.sort_unstable_by_key(|(_, id)| **id);
    for (alias, id) in credential_choices {
        let valid: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM credentials WHERE tenant_id = $1 AND id = $2 AND type = $3 FOR KEY SHARE",
        ).bind(tenant).bind(id).bind(&alias.kind).fetch_optional(&mut **tx).await?;
        if valid.is_none() {
            return Err(Error::Invalid(format!(
                "credential binding {:?} must be accessible and of type {}",
                alias.name, alias.kind
            )));
        }
    }
    bundles::skills::resolve(
        tx,
        tenant,
        authority.actor,
        &mut artifact.members,
        matches!(mode, InstallMode::Import).then_some(&bindings.skill_choices),
    )
    .await?;
    let installed = bundles::prepare_import_with(
        artifact.members,
        Some(&bindings.environment),
        &BTreeMap::new(),
        registry,
        |alias| {
            choices.get(alias).copied().ok_or_else(|| {
                Error::Invalid(format!("missing credential binding for {:?}", alias.name))
            })
        },
    )?;
    let id = reinstall.unwrap_or_else(Uuid::new_v4);
    let version = if test {
        format!("test/{id}")
    } else if deployment.is_some() {
        format!("deployment/{id}")
    } else {
        artifact.version
    };
    let variables: Vec<_> = preview.variables.into_iter().collect();
    let written = sqlx::query(
        "INSERT INTO flow_package_releases
         (tenant_id, id, name, version, digest, major, minor, patch, summary, artifact, environment, variables, is_test,
          deployment_of,deployment_number,deployment_bindings,author_id)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13,$14,$15,$16,$17)
         ON CONFLICT (tenant_id, name, version) DO UPDATE
             SET summary = excluded.summary, artifact = excluded.artifact,
                  environment = excluded.environment, variables = excluded.variables, removed = false,
                  deployment_bindings=excluded.deployment_bindings,author_id=excluded.author_id,created_at=now()
             WHERE flow_package_releases.removed AND flow_package_releases.digest = excluded.digest",
    ).bind(tenant).bind(id).bind(&artifact.package).bind(version).bind(digest)
        .bind(major).bind(minor).bind(patch).bind(Json(&preview.summary)).bind(artifact_json)
          .bind(&bindings.environment).bind(variables).bind(test)
          .bind(deployment.map(|d| d.0)).bind(deployment.map(|d| d.1)).bind(mapping).bind(authority.actor)
          .execute(&mut **tx).await?;
    if written.rows_affected() != 1 {
        return Err(Error::Conflict(
            "the release changed during installation; try again",
        ));
    }
    let local: BTreeMap<_, _> = bundles::write_scoped(
        tx,
        tenant,
        &installed,
        authority,
        "Install package snapshot",
        Some((&artifact.package, Some(id))),
    )
    .await?
    .into_iter()
    .map(|(key, local, _)| (key, local))
    .collect();
    for (key, entry) in artifact.draft.entries {
        sqlx::query(
            "INSERT INTO flow_package_entries
             (tenant_id, release_id, key, member, trigger_node, result_node, result_port, output_schema)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        ).bind(tenant).bind(id).bind(key).bind(local[&entry.member]).bind(entry.trigger_node)
            .bind(entry.result_node).bind(entry.result_port).bind(Json(entry.output)).execute(&mut **tx).await?;
    }
    if matches!(mode, InstallMode::Release { .. }) {
        deployments::set_base(tx, tenant, &artifact.package, id).await?;
    }
    wormation_db::team::audit(
        &mut **tx,
        tenant,
        authority.actor,
        if test {
            "package.test"
        } else if deployment.is_some() {
            "package.deploy"
        } else {
            "package.install"
        },
        Some(id),
        &json!({"release": preview.summary.release}),
    )
    .await?;
    Ok((preview.summary, id))
}

pub async fn install(
    pool: &PgPool,
    registry: &Registry,
    tenant: Uuid,
    text: &str,
    bindings: Bindings,
    actor: Option<Uuid>,
) -> Result<Summary> {
    install_authorized(
        pool,
        registry,
        tenant,
        text,
        bindings,
        Authority {
            actor,
            ..Default::default()
        },
    )
    .await
}

pub async fn install_authorized(
    pool: &PgPool,
    registry: &Registry,
    tenant: Uuid,
    text: &str,
    bindings: Bindings,
    authority: Authority,
) -> Result<Summary> {
    let artifact = Artifact::decode(text, registry)?;
    let mut tx = pool.begin().await?;
    inherited_zone(
        &mut tx,
        tenant,
        artifact.members.iter().map(|m| m.settings.timezone),
    )
    .await?;
    let (result, _) = install_into(
        &mut tx,
        registry,
        tenant,
        artifact,
        bindings,
        authority,
        InstallMode::Import,
    )
    .await?;
    tx.commit().await?;
    Ok(result)
}

pub struct Publish<'a> {
    pub package: &'a str,
    pub version: &'a str,
    pub revision: &'a str,
    pub bindings: Bindings,
    pub actor: Option<Uuid>,
    pub table_access: Access,
}

impl Publish<'_> {
    fn authority(&self) -> Authority {
        Authority {
            access: self.table_access,
            actor: self.actor,
        }
    }
}

fn check_review(request: &Publish<'_>, revision: &str) -> Result<()> {
    if revision != request.revision {
        return Err(Error::Conflict(if request.version.is_empty() {
            "the package draft or next version changed; review it again"
        } else {
            "the package draft changed; review it again"
        }));
    }
    Ok(())
}

pub async fn publish(
    pool: &PgPool,
    registry: &Registry,
    tenant: Uuid,
    request: Publish<'_>,
) -> Result<Summary> {
    let metadata = credentials::list(pool, tenant).await?;
    let mut tx = pool.begin().await?;
    let (revision, artifact, sources) = seal(
        &mut tx,
        registry,
        tenant,
        request.package,
        Snapshot::Release(request.version),
        &metadata,
    )
    .await?;
    check_review(&request, &revision)?;
    let mode = InstallMode::Release {
        auto: request.version.is_empty(),
        sources,
    };
    let authority = request.authority();
    let (summary, _) = install_into(
        &mut tx,
        registry,
        tenant,
        artifact,
        request.bindings,
        authority,
        mode,
    )
    .await?;
    tx.commit().await?;
    Ok(summary)
}

/// Only formats 1 and 2 predate the embedded skill catalogue.
pub fn export_requires_skill_read(artifact: &str) -> bool {
    #[derive(Deserialize)]
    struct Header {
        format: u32,
    }
    !matches!(serde_json::from_str(artifact), Ok(Header { format: 1 | 2 }))
}

pub async fn export(pool: &PgPool, tenant: Uuid, package: &str, version: &str) -> Result<String> {
    sqlx::query_scalar(
        "SELECT artifact FROM flow_package_releases WHERE tenant_id = $1 AND name = $2 AND version = $3 AND NOT is_test AND NOT removed AND deployment_of IS NULL",
    ).bind(tenant).bind(package).bind(version).fetch_optional(pool).await?
        .ok_or(Error::NotFound("package release"))
}

pub async fn deprecate(
    pool: &PgPool,
    tenant: Uuid,
    package: &str,
    version: &str,
    actor: Option<Uuid>,
) -> Result<()> {
    let mut tx = pool.begin().await?;
    let id: Option<Uuid> = sqlx::query_scalar(
        "UPDATE flow_package_releases SET deprecated = true
          WHERE tenant_id = $1 AND name = $2 AND version = $3 AND NOT is_test AND NOT removed AND deployment_of IS NULL RETURNING id",
    )
    .bind(tenant)
    .bind(package)
    .bind(version)
    .fetch_optional(&mut *tx)
    .await?;
    let id = id.ok_or(Error::NotFound("package release"))?;
    wormation_db::team::audit(
        &mut *tx,
        tenant,
        actor,
        "package.deprecate",
        Some(id),
        &Value::Null,
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn delete_release(
    pool: &PgPool,
    tenant: Uuid,
    package: &str,
    version: &str,
    digest: &str,
    actor: Option<Uuid>,
) -> Result<()> {
    let mut tx = pool.begin().await?;
    wormation_db::environments::lock(&mut tx, tenant).await?;
    db::lock_release_pins(&mut tx, tenant, package, version).await?;
    let (release, deprecated): (Uuid, bool) = sqlx::query_as(
        "SELECT id, deprecated FROM flow_package_releases WHERE tenant_id = $1 AND name = $2
         AND version = $3 AND digest = $4 AND NOT is_test AND NOT removed AND deployment_of IS NULL FOR UPDATE",
    )
    .bind(tenant)
    .bind(package)
    .bind(version)
    .bind(digest)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(Error::NotFound("package release"))?;
    if !deprecated {
        return Err(Error::Conflict("deprecate this release before deleting it"));
    }

    // Keep an execution from acquiring a member FK between the history check and deletion.
    let snapshots: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM flow_package_releases WHERE tenant_id=$1 AND (id=$2 OR deployment_of=$2)",
    )
    .bind(tenant)
    .bind(release)
    .fetch_all(&mut *tx)
    .await?;
    sqlx::query("SELECT id FROM flows WHERE tenant_id = $1 AND package_release_id = ANY($2) ORDER BY id FOR UPDATE")
        .bind(tenant).bind(&snapshots).execute(&mut *tx).await?;
    let pin = json!({"package": package, "version": version, "digest": digest});
    let graph = json!({"nodes": [{"type": wormation_triggers::package::CALL_KIND, "config": {"target": {"release": pin}}}]});
    let blocker: Option<String> = sqlx::query_scalar(
        "SELECT coalesce(
            (SELECT 'Required by package ' || name || '@' || version || '.'
             FROM flow_package_releases WHERE tenant_id = $1 AND id <> $2
               AND NOT is_test AND NOT removed AND summary @> $3 LIMIT 1),
            (SELECT 'Pinned by the draft of “' || name || '”.'
             FROM flows WHERE tenant_id = $1 AND package_release_id IS NULL
               AND definition @> $4 LIMIT 1),
            (SELECT 'Pinned by a saved revision of “' || v.name || '”.'
             FROM flow_versions v JOIN flows f ON f.tenant_id = v.tenant_id AND f.id = v.flow_id
             WHERE v.tenant_id = $1 AND f.package_release_id IS DISTINCT FROM $2
               AND v.definition @> $4 LIMIT 1),
            (SELECT 'The release is used by retained execution history.'
             FROM runs WHERE tenant_id = $1 AND definition @> $4 LIMIT 1),
            (SELECT 'The release has retained execution history.'
             FROM runs r JOIN flows f ON f.tenant_id = r.tenant_id AND f.id = r.flow_id
             WHERE r.tenant_id = $1 AND f.package_release_id = ANY($5) LIMIT 1),
            (SELECT 'The release is used by retained execution history.'
             FROM subflow_calls WHERE tenant_id = $1 AND package_release_id = ANY($5) LIMIT 1)
        )",
    )
    .bind(tenant)
    .bind(release)
    .bind(Json(json!({"dependencies": [pin]})))
    .bind(Json(graph))
    .bind(&snapshots)
    .fetch_one(&mut *tx)
    .await?;
    if let Some(reason) = blocker {
        return Err(Error::Invalid(reason));
    }

    for snapshot in snapshots {
        db::delete_snapshot_members(&mut tx, tenant, snapshot).await?;
    }
    sqlx::query(
        "UPDATE flow_package_releases SET removed = true, artifact = '', environment = '', variables = '{}',
          active_deployment=NULL,deployment_bindings=NULL
         WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant)
    .bind(release)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM flow_package_releases WHERE tenant_id=$1 AND deployment_of=$2")
        .bind(tenant)
        .bind(release)
        .execute(&mut *tx)
        .await?;
    wormation_db::team::audit(
        &mut *tx,
        tenant,
        actor,
        "package.delete",
        Some(release),
        &pin,
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn test_draft(
    pool: &PgPool,
    registry: &Registry,
    tenant: Uuid,
    request: Publish<'_>,
    entry: &str,
    items: Vec<Value>,
) -> Result<(Uuid, Uuid)> {
    test_snapshot(
        pool,
        registry,
        tenant,
        request,
        TestTarget::Entry(entry),
        items,
    )
    .await
}

pub async fn test_member(
    pool: &PgPool,
    registry: &Registry,
    tenant: Uuid,
    request: Publish<'_>,
    target: MemberTest<'_>,
    items: Vec<Value>,
) -> Result<(Uuid, Uuid)> {
    test_snapshot(
        pool,
        registry,
        tenant,
        request,
        TestTarget::Member(target),
        items,
    )
    .await
}

enum TestTarget<'a> {
    Entry(&'a str),
    Member(MemberTest<'a>),
}

fn validate_test_items(items: &[Value], schema: &subflow::InputSchema) -> Result<()> {
    if items.is_empty() || serde_json::to_string(items).map_or(true, |s| s.len() > 64 * 1024) {
        return Err(Error::Invalid(
            "test input must contain items and fit in 64 KiB".into(),
        ));
    }
    for item in items {
        if !item.is_object() {
            return Err(Error::Invalid("test input items must be objects".into()));
        }
        schema
            .validate_item(item)
            .map_err(|error| Error::Invalid(error.to_string()))?;
    }
    Ok(())
}

async fn test_snapshot(
    pool: &PgPool,
    registry: &Registry,
    tenant: Uuid,
    request: Publish<'_>,
    target: TestTarget<'_>,
    items: Vec<Value>,
) -> Result<(Uuid, Uuid)> {
    let metadata = credentials::list(pool, tenant).await?;
    let mut tx = pool.begin().await?;
    let (snapshot, entry, check_output) = match target {
        TestTarget::Entry(entry) => (Snapshot::Release(request.version), entry, Some(entry)),
        TestTarget::Member(target) => (Snapshot::MemberTest(target), MEMBER_TEST_ENTRY, None),
    };
    let (revision, artifact, _) = seal(
        &mut tx,
        registry,
        tenant,
        request.package,
        snapshot,
        &metadata,
    )
    .await?;
    check_review(&request, &revision)?;
    let input = artifact
        .inputs
        .get(entry)
        .ok_or(Error::NotFound("package draft entry"))?;
    validate_test_items(&items, input)?;
    let authority = request.authority();
    let (_, release) = install_into(
        &mut tx,
        registry,
        tenant,
        artifact,
        request.bindings,
        authority,
        InstallMode::Test,
    )
    .await?;
    let runs: (Uuid, Uuid) = sqlx::query_as(
        "INSERT INTO runs (tenant_id, flow_id, trigger, mode, input, definition, trigger_node,
                            settings, data_policy, flow_version, variables, package_test_entry,
                            internal_table_access, internal_table_actor)
         SELECT f.tenant_id, f.id, 'subflow', 'manual', $4, f.definition, e.trigger_node,
                  wormation_run_settings(f.tenant_id,f.settings), 'full', f.draft_version, rustmation_package_variables(f.tenant_id, f.package_release_id, f.settings), $5, $6, $7
         FROM flow_package_entries e JOIN flows f ON f.tenant_id = e.tenant_id AND f.id = e.member
         WHERE e.tenant_id = $1 AND e.release_id = $2 AND e.key = $3
         RETURNING id, flow_id",
     ).bind(tenant).bind(release).bind(entry).bind(Json(items)).bind(check_output)
        .bind(authority.access.code()).bind(authority.actor).fetch_one(&mut *tx).await?;
    tx.commit().await?;
    Ok(runs)
}

pub async fn seed(
    pool: &PgPool,
    registry: &Registry,
    tenant: Uuid,
    package: &str,
    version: &str,
    actor: Option<Uuid>,
) -> Result<DraftState> {
    seed_authorized(
        pool,
        registry,
        tenant,
        package,
        version,
        Authority {
            actor,
            ..Default::default()
        },
    )
    .await
}

pub async fn seed_authorized(
    pool: &PgPool,
    registry: &Registry,
    tenant: Uuid,
    package: &str,
    version: &str,
    authority: Authority,
) -> Result<DraftState> {
    format::name(package)?;
    let mut tx = pool.begin().await?;
    // Take the name lock before locking the release: an update may already
    // hold the draft while discard is waiting for it.
    let last = lock_draft_name(&mut tx, tenant, package).await?;
    let record: Option<(Uuid, String)> = sqlx::query_as(
        "SELECT d.id,d.artifact FROM flow_package_releases r JOIN flow_package_releases d
           ON d.tenant_id=r.tenant_id AND d.id=coalesce(r.active_deployment,r.id)
         WHERE r.tenant_id=$1 AND r.name=$2 AND r.version=$3 AND NOT r.is_test AND NOT r.removed
           AND r.deployment_of IS NULL FOR SHARE OF r",
    )
    .bind(tenant)
    .bind(package)
    .bind(version)
    .fetch_optional(&mut *tx)
    .await?;
    let (release, text) = record.ok_or(Error::NotFound("package release"))?;
    let artifact = Artifact::decode(&text, registry)?;
    let revision = create_draft(
        &mut tx,
        tenant,
        package,
        last,
        &artifact.draft,
        Some(release),
    )
    .await?;
    let rows: Vec<versions::Portable> = sqlx::query_as(
        "SELECT f.id, f.package_member_key AS portable_id, f.name, f.definition, v.settings, f.draft_version AS version
         FROM flows f JOIN flow_versions v ON v.tenant_id=f.tenant_id AND v.flow_id=f.id AND v.version=f.draft_version
         WHERE f.tenant_id = $1 AND f.package_release_id = $2 ORDER BY f.package_member_key FOR SHARE OF f",
    ).bind(tenant).bind(release).fetch_all(&mut *tx).await?;
    let ids: BTreeMap<_, _> = rows.iter().map(|flow| (flow.id, Uuid::new_v4())).collect();
    for mut source in rows {
        crate::internal_tables::require_author(&source.definition.0, authority.access)?;
        source.settings.0.environment = None;
        for Node { config, kind, .. } in &mut source.definition.0.nodes {
            if kind == subflow::EXECUTE_KIND
                && let Some(target) = config["flowId"]
                    .as_str()
                    .and_then(|value| value.parse::<Uuid>().ok())
            {
                config["flowId"] = json!(ids[&target]);
            }
        }
        let prepared = flows::prepare(
            registry,
            &source.name,
            &source.definition.0,
            Some(&source.settings.0),
        )?;
        let saved = store::save_in(
            &mut tx,
            tenant,
            store::Save {
                id: None,
                name: &source.name,
                definition: &source.definition.0,
                enabled: false,
                settings: Some(&source.settings.0),
                credentials: &prepared.credentials,
                registrations: &[],
            },
            &versions::Edit {
                actor: authority.actor,
                message: "Seed draft from package release",
                ..Default::default()
            },
            Some((ids[&source.id], Uuid::new_v4())),
        )
        .await?
        .ok_or(Error::Conflict("could not create the member"))?;
        db::own(&mut tx, tenant, saved.id, package, None, source.portable_id).await?;
    }
    let members = members(&mut tx, tenant, package).await?;
    tx.commit().await?;
    Ok(DraftState::new(
        tenant,
        package,
        revision,
        Some(release),
        artifact.draft,
        members,
    ))
}
