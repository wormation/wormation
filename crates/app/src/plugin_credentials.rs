use crate::{Error, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use wormation_credentials::plugin::{Destinations, approved_origin};
use wormation_db::{PgPool, Uuid, plugin_links, plugins, team, workers};

#[derive(Deserialize, JsonSchema)]
pub struct Preview {
    pub package: String,
    pub version: String,
    pub after: Option<String>,
}

#[derive(Serialize)]
pub struct Page {
    pub candidates: Vec<plugin_links::Candidate>,
    pub installation: Uuid,
    pub signer: Option<String>,
    pub next: Option<Uuid>,
}

pub async fn preview(pool: &PgPool, tenant: Uuid, input: Preview) -> Result<Page> {
    let version = plugins::list(pool, tenant)
        .await?
        .into_iter()
        .find(|v| v.package == input.package && v.version == input.version)
        .ok_or(Error::NotFound("plugin version"))?;
    let after = input
        .after
        .map(|id| {
            id.parse()
                .map_err(|_| Error::Invalid("invalid cursor".into()))
        })
        .transpose()?;
    let mut db = pool.acquire().await?;
    let mut candidates = plugin_links::candidates(&mut db, tenant, &version, after, None).await?;
    let next = (candidates.len() > 50).then(|| candidates[49].id);
    candidates.truncate(50);
    Ok(Page {
        candidates,
        installation: version.installation,
        signer: version.signer,
        next,
    })
}

#[derive(Deserialize, JsonSchema)]
pub struct Change {
    pub id: String,
    pub target_type: String,
    pub grant: bool,
    pub revision: String,
    /// Accepts the additional HTTP access of this exact account and version.
    /// Copy `routes.id` from list_plugin_credentials after reviewing every
    /// route in `routes.added`. Each path includes everything below it.
    #[serde(default)]
    pub route_review: Option<String>,
    /// Also make this version the account's owner. Needs `grant`. The ID,
    /// secrets and consent stay the same, and the previous version keeps access.
    #[serde(default)]
    pub move_here: bool,
}

#[derive(Deserialize, JsonSchema)]
pub struct Review {
    pub installation: String,
    pub acknowledge_unsigned: bool,
    pub changes: Vec<Change>,
}

/// gRPC may approve capabilities and links together. MCP can only change
/// links on an already reviewed installation, never widen its host grants.
pub async fn apply(
    pool: &PgPool,
    tenant: Uuid,
    actor: Option<Uuid>,
    mut review: Review,
    activation: Option<(plugins::Activation<'_>, plugins::Operations)>,
) -> Result<plugins::Version> {
    if review.changes.len() > 100 || (activation.is_none() && review.changes.is_empty()) {
        return Err(Error::Invalid("select up to 100 credentials".into()));
    }
    if review.changes.iter().any(|change| change.grant)
        && !workers::supports(pool, workers::PLUGIN_REUSE).await?
    {
        return Err(Error::Conflict(
            "start a worker and upgrade all live workers before sharing credentials",
        ));
    }
    if review.changes.iter().any(|c| c.move_here && !c.grant) {
        return Err(Error::Invalid(
            "a credential can only be moved to a version that may use it".into(),
        ));
    }
    let enabling = activation
        .as_ref()
        .is_some_and(|(update, _)| update.enabled);
    let mut tx = pool.begin().await?;
    let moving: Vec<Uuid> = review
        .changes
        .iter()
        .filter(|c| c.move_here)
        .filter_map(|c| c.id.parse().ok())
        .collect();
    if !moving.is_empty() {
        plugin_links::lock_for_move(&mut tx, tenant, &review.installation, &moving).await?;
    }
    let version = if let Some((update, grants)) = activation {
        let mut row=plugins::activate_in(&mut *tx, tenant, update).await?
            .ok_or(Error::Conflict("plugin not installed or capability not requested"))?;
        if !row.operation_requests.is_empty() || !grants.is_empty() {
            if review.installation != row.installation.to_string() {
                return Err(Error::Conflict("installation changed; reload capabilities"));
            }
            if (!row.enabled && !grants.is_empty()) || grants.iter().any(|(kind,ops)|
                ops.is_empty() || !row.kinds.contains(kind) || row.operation_requests.get(kind).is_none_or(|requested| !ops.is_subset(requested))) {
                return Err(Error::Invalid("operation not requested by this node".into()));
            }
            sqlx::query("UPDATE plugin_versions SET operation_grants=$3 WHERE tenant_id=$1 AND installation=$2")
                .bind(tenant).bind(row.installation).bind(sqlx::types::Json(&grants)).execute(&mut *tx).await?;
            team::audit(&mut *tx,tenant,actor,"plugin.operations.review",Some(row.installation),
                &serde_json::json!({"grants":grants,"enabled":row.enabled})).await?;
            row.operation_grants=grants;
        }
        Some(row)
    } else {
        plugins::lock(&mut tx, tenant, &review.installation).await?
    }
    .ok_or(Error::Conflict(
        "plugin not installed or capability not requested",
    ))?;
    if (enabling || review.changes.iter().any(|change| change.grant))
        && version.requires_retired_operation()
    {
        return Err(Error::Conflict(
            "This version requires a retired operation. Install a newer version.",
        ));
    }
    // Older workers cannot read a type with a token path. Rolling back the
    // transaction leaves the previous activation in place.
    if version.approved_types.iter().any(|id| {
        version
            .credential_recipes
            .get(id)
            .is_some_and(|r| r.definition.auth.token_path().is_some())
    }) && !workers::supports(&mut *tx, workers::CONNECTION_TOKEN).await?
    {
        return Err(Error::Conflict(
            "start a worker and upgrade all live workers before approving a credential type that signs in at its Service URL",
        ));
    }
    if version.approved_types.iter().any(|id| {
        version
            .credential_recipes
            .get(id)
            .is_some_and(|r| r.definition.auth.signs_requests())
    }) && !workers::supports(&mut *tx, workers::OAUTH1_SIGNING).await?
    {
        return Err(Error::Conflict(
            "start a worker and upgrade all live workers before approving a credential type that signs requests with OAuth 1.0a",
        ));
    }
    if enabling
        && version.shares_lookups()
        && !workers::supports(&mut *tx, workers::SHARED_CHOICES).await?
    {
        return Err(Error::Conflict(
            "start a worker and upgrade all live workers before enabling lookups shared by several connection types",
        ));
    }
    if version.approved_types.iter().any(|id| {
        version
            .credential_recipes
            .get(id)
            .is_some_and(|r| r.definition.auth.multiple_lookup_paths())
    }) && !workers::supports(&mut *tx, workers::OAUTH_LOOKUP_PATHS).await?
    {
        return Err(Error::Conflict(
            "start a worker and upgrade all live workers before approving multiple OAuth lookup paths",
        ));
    }
    if version.approved_types.iter().any(|id| {
        version.credential_recipes.get(id).is_some_and(|r| {
            r.definition.auth.selectable_access()
                || version.provider_pin.is_none() && r.definition.requires_consent()
        })
    }) && !workers::supports(&mut *tx, workers::OAUTH_PERMISSIONS).await?
    {
        return Err(Error::Conflict(
            "start a worker and upgrade all live workers before approving plugin OAuth access",
        ));
    }
    if !review.changes.is_empty() && review.installation != version.installation.to_string() {
        return Err(Error::Conflict("installation changed; reload capabilities"));
    }
    review.changes.sort_by(|a, b| a.id.cmp(&b.id));
    for change in review.changes {
        let id = change
            .id
            .parse()
            .map_err(|_| Error::Invalid("invalid credential ID".into()))?;
        let candidate = plugin_links::candidates(&mut tx, tenant, &version, None, Some(id))
            .await?
            .pop()
            .ok_or(Error::NotFound("credential candidate"))?;
        if candidate.target_type != change.target_type
            || (change.grant && !candidate.reason.is_empty())
        {
            return Err(Error::Conflict("incompatible plugin credential"));
        }
        if change.grant == candidate.linked && !change.move_here {
            continue;
        }
        if change.revision != candidate.revision {
            return Err(Error::Conflict("credential changed; reload capabilities"));
        }
        if change.grant == candidate.linked {
            move_account(&mut tx, tenant, actor, &version, &candidate).await?;
            continue;
        }
        let accepted = candidate.accepted().filter(|_| change.grant);
        if change.grant {
            if let Some(routes) = &candidate.routes {
                if !workers::supports(&mut *tx, workers::PLUGIN_ROUTE_REUSE).await? {
                    return Err(Error::Conflict(
                        "start a worker and upgrade all live workers before sharing credentials with changed HTTP access",
                    ));
                }
                match change.route_review.as_deref().filter(|id| !id.is_empty()) {
                    None if !routes.routes.added.is_empty() => {
                        return Err(Error::Conflict(
                            "review and accept the additional HTTP access before sharing this credential",
                        ));
                    }
                    Some(id) if id != routes.id => {
                        return Err(Error::Conflict(
                            "HTTP access review is out of date; reload capabilities",
                        ));
                    }
                    _ => {}
                }
            }
            if version.signer.is_none() && !review.acknowledge_unsigned {
                return Err(Error::Conflict(
                    "confirm the unsigned plugin before sharing",
                ));
            }
            let destinations = Destinations {
                hosts: &version.approved_hosts,
                from_credentials: version.hosts_from_credentials,
            };
            if !version.enabled
                || !version.approved_types.contains(&change.target_type)
                || approved_origin(&candidate.origin, destinations).is_none()
            {
                return Err(Error::Conflict(
                    "enable the version and approve the credential type and destination",
                ));
            }
            sqlx::query("INSERT INTO plugin_credential_links(tenant_id,credential_id,installation,recipe,actor,route_review)
                VALUES ($1,$2,$3,$4,$5,$6) ON CONFLICT (tenant_id,credential_id,installation)
                DO UPDATE SET granted_at=clock_timestamp(),revoked_at=NULL,actor=excluded.actor,route_review=excluded.route_review").bind(tenant).bind(id).bind(version.installation).bind(&change.target_type)
                .bind(actor).bind(accepted.as_ref().map(sqlx::types::Json)).execute(&mut *tx).await?;
        } else {
            sqlx::query("UPDATE plugin_credential_links SET revoked_at=clock_timestamp() WHERE tenant_id=$1 AND credential_id=$2 AND installation=$3")
                .bind(tenant).bind(id).bind(version.installation).execute(&mut *tx).await?;
        }
        let action = if change.grant {
            "plugin.credential.grant"
        } else {
            "plugin.credential.revoke"
        };
        let mut details = serde_json::json!({
            "package":version.package,"version":version.version,
            "installation":version.installation,"recipe":change.target_type
        });
        if let Some(accepted) = &accepted {
            details["route_review"] = serde_json::json!(accepted);
        }
        team::audit(&mut *tx, tenant, actor, action, Some(id), &details).await?;
        if change.move_here {
            move_account(&mut tx, tenant, actor, &version, &candidate).await?;
        }
    }
    tx.commit().await?;
    Ok(version)
}

/// The link must work right now. A move never adds access of its own.
async fn move_account(
    tx: &mut sqlx::PgConnection,
    tenant: Uuid,
    actor: Option<Uuid>,
    version: &plugins::Version,
    candidate: &plugin_links::Candidate,
) -> Result<()> {
    let destinations = Destinations {
        hosts: &version.approved_hosts,
        from_credentials: version.hosts_from_credentials,
    };
    if !version.enabled
        || !version.approved_types.contains(&candidate.target_type)
        || approved_origin(&candidate.origin, destinations).is_none()
    {
        return Err(Error::Conflict(
            "enable the version and approve the credential type and destination",
        ));
    }
    plugin_links::move_to(
        &mut *tx,
        tenant,
        candidate.id,
        version,
        &candidate.target_type,
        actor,
    )
    .await?
    .map_err(Error::Invalid)?;
    team::audit(
        &mut *tx,
        tenant,
        actor,
        "plugin.credential.move",
        Some(candidate.id),
        &serde_json::json!({
            "package":version.package,"from_version":candidate.source_version,
            "version":version.version,"installation":version.installation,
            "recipe":candidate.target_type
        }),
    )
    .await?;
    Ok(())
}

#[cfg(test)]
#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn operation_review_is_atomic_and_installation_bound(pool: PgPool) {
    let tenant = wormation_db::DEFAULT_TENANT_ID;
    let kind = "tenantpkg.files.download@1.0.0:fixture";
    let grants = |kind: &str, op: &str| -> plugins::Operations {
        [(kind.to_owned(), [op.to_owned()].into())].into()
    };
    let allowed = grants(kind, "binary-download");
    let mut tx = pool.begin().await.unwrap();
    let mut result = plugins::install(
        &mut tx,
        tenant,
        plugins::Upload {
            package: "files",
            version: "1.0.0",
            kinds: &[kind.into(), "other".into()],
            digest: &[1; 32],
            component: &[1],
            hosts: &[],
            credential: false,
            tenant_hosts: false,
            hosts_from_credentials: false,
            recipes: Default::default(),
            icon: "",
            icons: serde_json::json!({}),
        },
        &[2; 32],
        None,
        None,
        plugins::Provider::Standalone,
    )
    .await
    .unwrap();
    plugins::record_operations(&mut tx, tenant, &mut result, allowed.clone())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let plugins::UploadResult::Installed(version) = result else {
        panic!("installation failed")
    };
    let id = version.installation;
    let save = |tenant, installation: Uuid, enabled, operations| {
        apply(
            &pool,
            tenant,
            None,
            Review {
                installation: installation.to_string(),
                acknowledge_unsigned: false,
                changes: vec![],
            },
            Some((
                plugins::Activation {
                    package: "files",
                    version: "1.0.0",
                    enabled,
                    hosts: &[],
                    credential: false,
                    approved_types: &[],
                },
                operations,
            )),
        )
    };
    assert!(
        save(Uuid::new_v4(), id, true, allowed.clone())
            .await
            .is_err()
    );
    assert!(
        save(tenant, Uuid::new_v4(), true, allowed.clone())
            .await
            .is_err()
    );
    assert!(
        save(tenant, id, true, grants("other", "binary-download"))
            .await
            .is_err()
    );
    assert!(
        save(tenant, id, true, grants(kind, "binary-upload"))
            .await
            .is_err()
    );
    assert!(!plugins::list(&pool, tenant).await.unwrap()[0].enabled);
    for enabled in [true, false] {
        assert_eq!(
            save(tenant, id, true, allowed.clone())
                .await
                .unwrap()
                .operation_grants,
            allowed
        );
        assert!(
            save(tenant, id, enabled, Default::default())
                .await
                .unwrap()
                .operation_grants
                .is_empty()
        );
        assert!(
            plugins::list(&pool, tenant).await.unwrap()[0]
                .operation_grants
                .is_empty()
        );
    }
    sqlx::query(
        "UPDATE plugin_versions SET operation_requests=$3 WHERE tenant_id=$1 AND installation=$2",
    )
    .bind(tenant)
    .bind(id)
    .bind(sqlx::types::Json(grants(kind, "approval")))
    .execute(&pool)
    .await
    .unwrap();
    assert!(matches!(
        save(tenant, id, true, Default::default()).await,
        Err(Error::Conflict(message)) if message.contains("retired operation")
    ));
    assert!(!plugins::list(&pool, tenant).await.unwrap()[0].enabled);
    save(tenant, id, false, Default::default()).await.unwrap();
}
