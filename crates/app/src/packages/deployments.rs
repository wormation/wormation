use super::*;
use wormation_triggers::package::Release;

#[derive(Serialize, Deserialize)]
pub(super) struct Mapping {
    sources: Vec<Binding>,
    selected: Vec<Binding>,
}

pub(super) fn mapping(mode: &InstallMode, bindings: &Bindings) -> Option<Json<Mapping>> {
    let sources = match mode {
        InstallMode::Release { sources, .. } | InstallMode::Deployment { sources, .. } => {
            sources.clone()
        }
        InstallMode::Import => bindings.credentials.clone(),
        InstallMode::Test => return None,
    };
    let mut selected = bindings.credentials.clone();
    selected.sort();
    Some(Json(Mapping { sources, selected }))
}

pub(super) fn local(credentials: Vec<Binding>) -> Bindings {
    Bindings {
        environment: "default".into(),
        credentials,
        skill_choices: BTreeMap::new(),
    }
}

#[derive(sqlx::FromRow)]
struct SnapshotInfo {
    version: String,
    base_digest: String,
    number: i32,
    environment: String,
    deployment_bindings: Option<Json<Mapping>>,
}

impl SnapshotInfo {
    fn suggest(&self, sources: &[Binding]) -> Bindings {
        let mut result = local(Vec::new());
        result.environment.clone_from(&self.environment);
        let Some(Json(mapping)) = &self.deployment_bindings else {
            // A legacy deployment did not record its overrides.
            return result;
        };
        if mapping.sources.is_empty() && !mapping.selected.is_empty() {
            // A restore of a legacy snapshot recorded the destination only.
            return result;
        }
        let selected = |previous: &Binding| {
            mapping
                .selected
                .iter()
                .find(|b| b.kind == previous.kind && b.alias == previous.alias)
        };
        let same_id = |a: &Binding, b: &Binding| a.kind == b.kind && a.credential == b.credential;
        for source in sources {
            // Aliases can change when a credential is renamed. Only its local
            // identity proves that a previously selected override still fits.
            let mut choice = source.clone();
            if let Some(previous) = mapping.sources.iter().find(|b| same_id(b, source)) {
                let Some(binding) = selected(previous) else {
                    continue;
                };
                choice.credential = binding.credential;
            } else if mapping.sources.iter().any(|previous| {
                previous.kind == source.kind
                    && selected(previous).is_some_and(|b| b != previous)
                    && !sources.iter().any(|s| same_id(previous, s))
            }) {
                // A replaced source may have had a production override.
                continue;
            }
            result.credentials.push(choice);
        }
        result.credentials.sort();
        result
    }
}

#[test]
fn overrides_follow_local_ids_and_require_review_for_replaced_sources() {
    let binding = |name: &str| Binding {
        alias: name.into(),
        kind: "httpBearer".into(),
        credential: Uuid::new_v4(),
    };
    let sandbox = binding("Sandbox");
    let production = binding("Sandbox");
    let shared = binding("Accounting");
    let mut snapshot = SnapshotInfo {
        version: "1.2.3".into(),
        base_digest: String::new(),
        number: 2,
        environment: "production".into(),
        deployment_bindings: Some(Json(Mapping {
            sources: vec![sandbox.clone(), shared.clone()],
            selected: vec![production.clone(), shared.clone()],
        })),
    };
    let renamed = Binding {
        alias: "Renamed".into(),
        ..sandbox
    };
    let suggested = snapshot.suggest(std::slice::from_ref(&renamed));
    assert_eq!(suggested.environment, "production");
    assert_eq!(suggested.credentials[0].credential, production.credential);
    assert_eq!(suggested.credentials[0].alias, "Renamed");
    for replacement in [binding("Sandbox"), binding("New connection")] {
        let suggested = snapshot.suggest(&[replacement, shared.clone()]);
        assert_eq!(suggested.credentials, std::slice::from_ref(&shared));
    }
    snapshot.deployment_bindings = None;
    assert!(snapshot.suggest(&[shared]).credentials.is_empty());
}

pub(super) async fn draft_defaults(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    package: &str,
    sources: &[Binding],
) -> Result<(Option<(String, i32, String)>, Bindings)> {
    let base: Option<SnapshotInfo> = sqlx::query_as(
        "SELECT r.version,r.digest base_digest, coalesce(d.deployment_number,1) number,d.environment,d.deployment_bindings
         FROM flow_packages p JOIN flow_package_releases d ON d.tenant_id=p.tenant_id AND d.id=p.base_deployment
         JOIN flow_package_releases r ON r.tenant_id=p.tenant_id AND r.id=coalesce(d.deployment_of,d.id)
         WHERE p.tenant_id=$1 AND p.name=$2 AND r.name=p.name AND NOT r.removed")
        .bind(tenant).bind(package).fetch_optional(&mut **tx).await?;
    Ok(match base {
        Some(base) => (
            Some((base.version.clone(), base.number, base.base_digest.clone())),
            base.suggest(sources),
        ),
        None => (None, local(sources.to_vec())),
    })
}

pub(super) async fn set_base(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    package: &str,
    id: Uuid,
) -> Result<()> {
    sqlx::query("UPDATE flow_packages SET base_deployment=$3 WHERE tenant_id=$1 AND name=$2")
        .bind(tenant)
        .bind(package)
        .bind(id)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

#[derive(Serialize, sqlx::FromRow)]
pub struct Deployment {
    pub number: i32,
    pub digest: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub author: String,
}

pub async fn history(
    pool: &PgPool,
    tenant: Uuid,
    key: &Release,
    offset: u32,
) -> Result<Vec<Deployment>> {
    Ok(sqlx::query_as(
        "SELECT coalesce(d.deployment_number,1) number,d.digest,d.created_at,
                coalesce(nullif(u.display_name,''),d.author_id::text,'') author
         FROM flow_package_releases r JOIN flow_package_releases d
           ON d.tenant_id=r.tenant_id AND (d.id=r.id OR d.deployment_of=r.id)
         LEFT JOIN memberships m ON m.tenant_id=d.tenant_id AND m.user_id=d.author_id
         LEFT JOIN users u ON u.id=m.user_id
         WHERE r.tenant_id=$1 AND r.name=$2 AND r.version=$3 AND r.digest=$4
           AND r.deployment_of IS NULL AND NOT r.is_test AND NOT r.removed
         ORDER BY number DESC LIMIT 51 OFFSET $5",
    )
    .bind(tenant)
    .bind(&key.package)
    .bind(&key.version)
    .bind(&key.digest)
    .bind(i64::from(offset))
    .fetch_all(pool)
    .await?)
}

pub struct Update {
    pub release: Release,
    pub restore: u32,
    pub bindings: Option<Bindings>,
}

#[derive(Serialize)]
pub struct UpdateReview {
    pub revision: String,
    pub current: i32,
    pub preview: Preview,
    pub entry_changes: Vec<String>,
    pub changes: Vec<String>,
    pub suggested: Bindings,
    pub unchanged: bool,
    pub base_matches: bool,
}

fn schema(value: &subflow::InputSchema) -> Value {
    let mut schema = value.clone();
    schema.required.sort();
    json!(schema)
}

fn entry_changes(old: &Artifact, new: &Artifact) -> Vec<String> {
    let mut changes = Vec::new();
    for (key, a) in &old.draft.entries {
        let Some(b) = new.draft.entries.get(key) else {
            changes.push(format!("Removed {key}"));
            continue;
        };
        for (field, changed) in [
            ("title", a.title != b.title),
            ("description", a.description != b.description),
            ("member", a.member != b.member),
            ("trigger", a.trigger_node != b.trigger_node),
            ("result node", a.result_node != b.result_node),
            ("result port", a.result_port != b.result_port),
            (
                "input schema",
                schema(&old.inputs[key]) != schema(&new.inputs[key]),
            ),
            ("output schema", schema(&a.output) != schema(&b.output)),
        ] {
            if changed {
                changes.push(format!("{key}: changed {field}"))
            }
        }
    }
    for key in new.draft.entries.keys() {
        if !old.draft.entries.contains_key(key) {
            changes.push(format!("Added {key}"))
        }
    }
    changes
}

#[test]
fn entry_identity_includes_bindings_and_derived_schema_but_ignores_map_order() {
    let fixture = || {
        let input: subflow::InputSchema = serde_json::from_value(json!({
            "properties":{"id":{"type":"integer"},"region":{"type":"string"}},
            "required":["region","id"]
        }))
        .unwrap();
        let mut draft = Draft::default();
        draft.entries.insert(
            "check".into(),
            Entry {
                title: "Check".into(),
                description: String::new(),
                member: Uuid::nil(),
                trigger_node: "start".into(),
                result_node: "end".into(),
                result_port: "main".into(),
                output: input.clone(),
            },
        );
        Artifact {
            format: format::FORMAT,
            package: "demo/check".into(),
            version: "1.0.0".into(),
            draft,
            inputs: BTreeMap::from([("check".into(), input)]),
            members: vec![],
            node_types: BTreeSet::new(),
            dependencies: BTreeSet::new(),
        }
    };
    let old = fixture();
    let mut new = fixture();
    new.inputs.get_mut("check").unwrap().required.reverse();
    new.draft.title = "New package title".into();
    assert!(entry_changes(&old, &new).is_empty());
    new.inputs.get_mut("check").unwrap().required.pop();
    assert_eq!(entry_changes(&old, &new), ["check: changed input schema"]);
    let entry = new.draft.entries.get_mut("check").unwrap();
    entry.member = Uuid::new_v4();
    entry.title = "Different".into();
    entry.description = "Changed".into();
    entry.result_node = "other".into();
    entry.result_port = "other".into();
    entry.trigger_node = "other".into();
    entry.output.required.clear();
    assert_eq!(entry_changes(&old, &new).len(), 8);
    let renamed = new.draft.entries.remove("check").unwrap();
    new.draft.entries.insert("renamed".into(), renamed);
    assert_eq!(
        entry_changes(&old, &new),
        ["Removed check", "Added renamed"]
    );
}

#[derive(sqlx::FromRow)]
struct Current {
    root: Uuid,
    id: Uuid,
    artifact: String,
    digest: String,
    #[sqlx(flatten)]
    info: SnapshotInfo,
}

struct Candidate {
    review: UpdateReview,
    current: Current,
    artifact: Artifact,
    sources: Vec<Binding>,
}

async fn prepare(
    tx: &mut Transaction<'_, Postgres>,
    registry: &Registry,
    tenant: Uuid,
    request: Update,
    metadata: &[credentials::Metadata],
) -> Result<Candidate> {
    let key = request.release;
    let (source, artifact, sources, restore_bindings) = if request.restore == 0 {
        let (token, artifact, sources) = seal(
            tx,
            registry,
            tenant,
            &key.package,
            Snapshot::Release(&key.version),
            metadata,
        )
        .await?;
        (token, artifact, sources, None)
    } else {
        let (id, artifact, environment, mapping): (Uuid, String, String, Option<Json<Mapping>>) = sqlx::query_as(
            "SELECT d.id,d.artifact,d.environment,d.deployment_bindings FROM flow_package_releases r
             JOIN flow_package_releases d ON d.tenant_id=r.tenant_id AND (d.id=r.id OR d.deployment_of=r.id)
             WHERE r.tenant_id=$1 AND r.name=$2 AND r.version=$3 AND r.digest=$4 AND NOT r.is_test
               AND NOT r.removed AND r.deployment_of IS NULL AND coalesce(d.deployment_number,1)=$5")
            .bind(tenant).bind(&key.package).bind(&key.version).bind(&key.digest).bind(i64::from(request.restore))
            .fetch_optional(&mut **tx).await?.ok_or(Error::NotFound("package deployment"))?;
        let Json(mapping) = mapping.unwrap_or_else(|| {
            Json(Mapping {
                sources: vec![],
                selected: vec![],
            })
        });
        let mut bindings = local(mapping.selected);
        bindings.environment = environment;
        (
            id.to_string(),
            Artifact::decode(&artifact, registry)?,
            mapping.sources,
            Some(bindings),
        )
    };
    wormation_db::environments::lock(tx, tenant).await?;
    db::lock_release_pins(tx, tenant, &key.package, &key.version).await?;
    let current: Current = sqlx::query_as(
        "SELECT r.id AS root, r.version,r.digest base_digest,d.id,d.artifact,d.digest,coalesce(d.deployment_number,1) number,
                d.environment,d.deployment_bindings FROM flow_package_releases r
         JOIN flow_package_releases d ON d.tenant_id=r.tenant_id AND d.id=coalesce(r.active_deployment,r.id)
         WHERE r.tenant_id=$1 AND r.name=$2 AND r.version=$3 AND r.digest=$4 AND r.deployment_of IS NULL
           AND NOT r.is_test AND NOT r.removed AND NOT r.deprecated FOR UPDATE OF r")
        .bind(tenant).bind(&key.package).bind(&key.version).bind(&key.digest)
        .fetch_optional(&mut **tx).await?.ok_or(Error::Conflict("select an installed, non-deprecated release and review again"))?;
    // Publishing the same saved draft elsewhere can change its base without
    // changing any member versions. A restore is independent of the draft.
    let base: Option<Uuid> = if request.restore == 0 {
        sqlx::query_scalar(
            "SELECT base_deployment FROM flow_packages WHERE tenant_id=$1 AND name=$2",
        )
        .bind(tenant)
        .bind(&key.package)
        .fetch_one(&mut **tx)
        .await?
    } else {
        None
    };
    let before = Artifact::decode(&current.artifact, registry)?;
    let entry_changes = entry_changes(&before, &artifact);
    let mut changes = Vec::new();
    for member in &artifact.members {
        if !before.members.contains(member) {
            changes.push(format!("Added or edited {}", member.name));
        }
    }
    for member in &before.members {
        if !artifact.members.iter().any(|m| m.key == member.key) {
            changes.push(format!("Removed {}", member.name));
        }
    }
    if json!(before.draft) != json!(artifact.draft) {
        changes.push("Package settings changed".into());
    }
    for pin in before.dependencies.difference(&artifact.dependencies) {
        changes.push(format!(
            "Removed dependency {}@{}",
            pin.package, pin.version
        ));
    }
    for pin in artifact.dependencies.difference(&before.dependencies) {
        changes.push(format!("Added dependency {}@{}", pin.package, pin.version));
    }
    let mut suggested = request
        .bindings
        .or(restore_bindings)
        .unwrap_or_else(|| current.info.suggest(&sources));
    suggested.credentials.sort();
    let same_bindings = current.info.environment == suggested.environment
        && current
            .info
            .deployment_bindings
            .as_ref()
            .map_or(suggested.credentials.is_empty(), |m| {
                m.selected == suggested.credentials
            });
    if current.info.environment != suggested.environment {
        changes.push(format!(
            "Environment: {} → {}",
            current.info.environment, suggested.environment
        ));
    }
    if let Some(Json(mapping)) = &current.info.deployment_bindings {
        for choice in &suggested.credentials {
            if !mapping.selected.contains(choice) {
                changes.push(format!(
                    "Changed {} binding for {}",
                    choice.kind, choice.alias
                ));
            }
        }
    }
    let digest = format::hash(&artifact.canonical()?);
    let mut preview = preview_artifact(tx, registry, tenant, &artifact, digest.clone()).await?;
    let cyclic: bool = sqlx::query_scalar(
        "WITH RECURSIVE deps(pin) AS (
           SELECT jsonb_array_elements($2::jsonb)
           UNION
           SELECT jsonb_array_elements(r.summary->'dependencies')
           FROM deps JOIN flow_package_releases r ON r.tenant_id=$1 AND r.name=pin->>'package'
             AND r.version=pin->>'version' AND r.digest=pin->>'digest' AND NOT r.removed AND r.deployment_of IS NULL
         ) SELECT EXISTS(SELECT FROM deps WHERE pin=$3)")
        .bind(tenant).bind(Json(&artifact.dependencies)).bind(Json(&key)).fetch_one(&mut **tx).await?;
    if cyclic {
        preview
            .problems
            .push("This update creates a package dependency cycle".into());
    }
    if let Err(problem) =
        require_environment(tx, tenant, &suggested.environment, &preview.variables).await
    {
        match problem {
            Error::Invalid(message) => preview.problems.push(message),
            other => return Err(other),
        }
    }
    let aliases: BTreeSet<_> = suggested
        .credentials
        .iter()
        .map(|b| bundles::Credential {
            name: b.alias.clone(),
            kind: b.kind.clone(),
        })
        .collect();
    let complete = aliases.len() == suggested.credentials.len() && aliases == preview.credentials;
    if !complete {
        preview
            .problems
            .push("Choose one credential for each alias and review the bindings.".into());
    }
    for binding in &suggested.credentials {
        if !metadata
            .iter()
            .any(|c| c.id == binding.credential && c.kind == binding.kind)
        {
            preview.problems.push(format!(
                "Choose an accessible {} credential for {}.",
                binding.kind, binding.alias
            ));
        }
    }
    let zone = inherited_zone(
        tx,
        tenant,
        artifact.members.iter().map(|m| m.settings.timezone),
    )
    .await?;
    let revision = format::hash(
        &json!([
            "update",
            tenant,
            key,
            current.id,
            request.restore,
            base,
            source,
            digest,
            suggested,
            zone
        ])
        .to_string(),
    );
    let review = UpdateReview {
        revision,
        current: current.info.number,
        preview,
        entry_changes,
        changes,
        suggested,
        unchanged: current.digest == digest && same_bindings && complete,
        base_matches: request.restore != 0 || base == Some(current.id),
    };
    Ok(Candidate {
        review,
        current,
        artifact,
        sources,
    })
}

pub async fn review_update(
    pool: &PgPool,
    registry: &Registry,
    tenant: Uuid,
    request: Update,
) -> Result<UpdateReview> {
    let metadata = credentials::list(pool, tenant).await?;
    let mut tx = pool.begin().await?;
    let candidate = prepare(&mut tx, registry, tenant, request, &metadata).await?;
    tx.commit().await?;
    Ok(candidate.review)
}

pub async fn update(
    pool: &PgPool,
    registry: &Registry,
    tenant: Uuid,
    request: Update,
    revision: &str,
    authority: Authority,
) -> Result<Deployment> {
    let metadata = credentials::list(pool, tenant).await?;
    let mut tx = pool.begin().await?;
    let key = request.release.clone();
    let from_draft = request.restore == 0;
    let Candidate {
        review,
        current,
        artifact,
        sources,
    } = prepare(&mut tx, registry, tenant, request, &metadata).await?;
    if review.revision != revision {
        return Err(Error::Conflict(
            "deployment, bindings or draft changed; review again",
        ));
    }
    if !review.entry_changes.is_empty() {
        return Err(Error::Invalid(
            "entry points changed; publish a new release".into(),
        ));
    }
    if !review.preview.problems.is_empty() {
        return Err(Error::Invalid(review.preview.problems.join("; ")));
    }
    if review.unchanged {
        return Err(Error::Conflict("already up to date"));
    }
    let number = review
        .current
        .checked_add(1)
        .ok_or(Error::Conflict("deployment limit reached"))?;
    let (mut summary, id) = install_into(
        &mut tx,
        registry,
        tenant,
        artifact,
        review.suggested,
        authority,
        InstallMode::Deployment {
            root: current.root,
            number,
            sources,
        },
    )
    .await?;
    summary.release = key.clone();
    sqlx::query("UPDATE flow_package_releases SET active_deployment=$3,summary=$4 WHERE tenant_id=$1 AND id=$2")
        .bind(tenant).bind(current.root).bind(id).bind(Json(summary)).execute(&mut *tx).await?;
    sqlx::query(
        "UPDATE flows f SET package_state_flow=coalesce(old.package_state_flow,old.id)
        FROM flows old WHERE f.tenant_id=$1 AND f.package_release_id=$2 AND old.tenant_id=$1
           AND old.package_release_id=$3 AND f.package_member_key=old.package_member_key",
    )
    .bind(tenant)
    .bind(id)
    .bind(current.id)
    .execute(&mut *tx)
    .await?;
    if from_draft {
        set_base(&mut tx, tenant, &key.package, id).await?;
    }
    wormation_db::team::audit(
        &mut *tx,
        tenant,
        authority.actor,
        "package.update",
        Some(current.root),
        &json!({"release":key,"previous":current.id,"deployment":id,"number":number}),
    )
    .await?;
    let deployment = sqlx::query_as(
        "SELECT d.deployment_number number,d.digest,d.created_at,
                coalesce(nullif(u.display_name,''),d.author_id::text,'') author
         FROM flow_package_releases d
         LEFT JOIN memberships m ON m.tenant_id=d.tenant_id AND m.user_id=d.author_id
         LEFT JOIN users u ON u.id=m.user_id
         WHERE d.tenant_id=$1 AND d.id=$2",
    )
    .bind(tenant)
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(deployment)
}

pub async fn release_page(
    pool: &PgPool,
    tenant: Uuid,
    search: &str,
    package: &str,
    offset: u32,
    hide_unused: bool,
    visible: &str,
) -> Result<(Vec<Summary>, u32)> {
    if !hide_unused {
        return Ok((
            catalog_filtered(pool, tenant, search, package, offset).await?,
            0,
        ));
    }
    validate_search(search)?;
    let rows: Vec<(Option<Json<Summary>>, bool, i64)> = sqlx::query_as(include_str!("visible.sql"))
        .bind(tenant)
        .bind(search)
        .bind(i64::from(offset))
        .bind(package)
        .bind(visible)
        .fetch_all(pool)
        .await?;
    let hidden = rows.first().map_or(0, |r| r.2 as u32);
    Ok((
        rows.into_iter()
            .filter_map(|(summary, deprecated, _)| {
                let Json(mut summary) = summary?;
                summary.deprecated = deprecated;
                Some(summary)
            })
            .collect(),
        hidden,
    ))
}
