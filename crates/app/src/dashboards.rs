use chrono::Utc;
mod kv;
pub use kv::query_kv_panels;
use sha2::{Digest, Sha256};
use wormation_dashboards::{
    DashboardDefinition, DashboardPanel, Panel, PanelErrorKind, PanelSource, QueryResult,
    ResolvedRange, TimeRange, parse_timezone, resolve_range, validate_panel,
};
use wormation_db::{
    PgPool, Uuid,
    dashboard_queries::{self, Enqueue, QueryJobRequest},
    dashboards::{self, Record, SaveError, Summary},
    internal_tables,
};

#[derive(Debug, Clone)]
pub enum PanelQueryOutcome {
    Ready(Box<QueryResult>),
    Pending {
        query_id: Uuid,
    },
    Failed {
        kind: PanelErrorKind,
        message: String,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum DashboardAppError {
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    NotFound(&'static str),
    #[error("{0}")]
    Conflict(&'static str),
    #[error("{0}")]
    Limit(String),
    #[error("{0}")]
    Permission(String),
    #[error(transparent)]
    Database(wormation_db::DbError),
}

impl From<SaveError> for DashboardAppError {
    fn from(error: SaveError) -> Self {
        match error {
            SaveError::Invalid(m) => Self::Invalid(m),
            SaveError::Limit(m) => Self::Limit(m),
            SaveError::Conflict => Self::Conflict("this dashboard was modified by someone else"),
            SaveError::NotFound => Self::NotFound("dashboard not found"),
            SaveError::Database(e) => Self::Database(e),
        }
    }
}

impl From<wormation_db::DbError> for DashboardAppError {
    fn from(error: wormation_db::DbError) -> Self {
        Self::Database(error)
    }
}

pub async fn list(
    pool: &PgPool,
    tenant: Uuid,
    search: Option<&str>,
) -> Result<Vec<Summary>, DashboardAppError> {
    Ok(dashboards::list(pool, tenant, search).await?)
}

pub async fn get(pool: &PgPool, tenant: Uuid, id: Uuid) -> Result<Record, DashboardAppError> {
    let record = dashboards::get(pool, tenant, id)
        .await?
        .ok_or(DashboardAppError::NotFound("dashboard not found"))?;
    wormation_dashboards::validate_dashboard(&record.definition.0)
        .map_err(|e| DashboardAppError::Invalid(e.to_string()))?;
    Ok(record)
}

/// Keep only safe panel details when the caller lacks access to a source.
pub fn redact_for_viewer(record: &mut Record, can_read_database: bool, can_read_kv: bool) {
    for panel in &mut record.definition.0.panels {
        if let DashboardPanel::Data(p) = panel
            && p.source.is_kv()
            && !can_read_kv
        {
            p.layout.description.clear();
            p.source = PanelSource::KvStore { selections: vec![] };
            p.chart = wormation_dashboards::ChartConfig::Stat;
            p.display = Default::default();
            p.query = Default::default();
        }
        if let DashboardPanel::Data(panel) = panel
            && panel.source.is_database()
            && !can_read_database
        {
            panel.source = PanelSource::Database {
                credential_id: Uuid::nil(),
                schema: String::new(),
                table: String::new(),
                time_zone: None,
            };
            panel.query = wormation_dashboards::PanelQuery::default();
            panel.display.stat = None;
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn save(
    pool: &PgPool,
    tenant: Uuid,
    actor: Option<Uuid>,
    id: Option<Uuid>,
    expected_revision: i32,
    name: &str,
    description: &str,
    definition: &DashboardDefinition,
    can_read_credentials: bool,
    can_read_kv: bool,
) -> Result<Record, DashboardAppError> {
    if !can_read_kv {
        if definition.has_kv_panels() {
            return Err(DashboardAppError::Permission("kv:read required".into()));
        }
        if let Some(id) = id {
            let current = get(pool, tenant, id).await?;
            // The UPDATE compares the same revision again under FOR UPDATE.
            if current.revision != expected_revision {
                return Err(SaveError::Conflict.into());
            }
            if current.definition.0.has_kv_panels() {
                return Err(DashboardAppError::Permission(
                    "kv:read required to edit this dashboard".into(),
                ));
            }
        }
    }
    if definition.has_database_panels() && !can_read_credentials {
        return Err(DashboardAppError::Permission(
            "credentials:read is required to create or change database panels".into(),
        ));
    }
    // Validate referenced database credentials belong to this tenant and are supported types.
    for cred_id in wormation_dashboards::referenced_credentials(definition) {
        let Some(meta) = wormation_db::credentials::get(
            pool,
            wormation_credentials::Address {
                tenant,
                credential: cred_id,
            },
        )
        .await?
        else {
            return Err(DashboardAppError::Invalid(
                "referenced database credential is unavailable".into(),
            ));
        };
        if !matches!(meta.kind.as_str(), "postgres" | "mysql" | "mssql") {
            return Err(DashboardAppError::Invalid(
                "only PostgreSQL, MySQL, MariaDB, and SQL Server credentials are supported".into(),
            ));
        }
    }
    match id {
        Some(existing) => Ok(dashboards::update(
            pool,
            tenant,
            actor,
            existing,
            expected_revision,
            name,
            description,
            definition,
        )
        .await?),
        None => Ok(dashboards::create(pool, tenant, actor, name, description, definition).await?),
    }
}

pub async fn duplicate(
    pool: &PgPool,
    tenant: Uuid,
    actor: Option<Uuid>,
    source_id: Uuid,
    new_name: Option<&str>,
    can_read_credentials: bool,
    can_read_kv: bool,
) -> Result<Record, DashboardAppError> {
    let source = get(pool, tenant, source_id).await?;
    if source.definition.0.has_kv_panels() && !can_read_kv {
        return Err(DashboardAppError::Permission(
            "kv:read required to duplicate this dashboard".into(),
        ));
    }
    if source.definition.0.has_database_panels() && !can_read_credentials {
        return Err(DashboardAppError::Permission(
            "credentials:read is required to duplicate a dashboard with database panels".into(),
        ));
    }
    Ok(dashboards::duplicate_record(pool, tenant, actor, source, new_name).await?)
}

pub async fn delete(pool: &PgPool, tenant: Uuid, id: Uuid) -> Result<bool, DashboardAppError> {
    Ok(dashboards::delete(pool, tenant, id).await?)
}

pub struct PanelPermissions {
    pub kv_read: bool,
    pub tables_read: bool,
    pub database_read: bool,
    pub database_preview: bool,
}

async fn tenant_timezone(pool: &PgPool, tenant: Uuid) -> String {
    sqlx::query_scalar::<_, Option<String>>("SELECT timezone FROM tenants WHERE id = $1")
        .bind(tenant)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .flatten()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "UTC".into())
}

pub async fn resolve_panel_range(
    pool: &PgPool,
    tenant: Uuid,
    dashboard_tz: Option<&str>,
    range: Option<&TimeRange>,
    round_relative: bool,
) -> Result<(String, Option<ResolvedRange>), DashboardAppError> {
    let tz_name = match dashboard_tz.map(str::trim).filter(|s| !s.is_empty()) {
        Some(tz) => tz.to_owned(),
        None => tenant_timezone(pool, tenant).await,
    };
    let tz =
        parse_timezone(Some(&tz_name)).map_err(|e| DashboardAppError::Invalid(e.to_string()))?;
    let Some(range) = range else {
        return Ok((tz_name, None));
    };
    let resolved = resolve_range(range, tz, Utc::now(), round_relative)
        .map_err(|e| DashboardAppError::Invalid(e.to_string()))?;
    Ok((tz_name, Some(resolved)))
}

fn cache_key(
    dashboard_id: Option<Uuid>,
    panel: &Panel,
    panel_revision: i32,
    credential_version: chrono::DateTime<Utc>,
    range: Option<&ResolvedRange>,
    tz: &str,
    page: usize,
) -> String {
    let mut hasher = Sha256::new();
    let payload = serde_json::json!({
        "d": dashboard_id,
        "p": panel,
        "rev": panel_revision,
        "cv": credential_version,
        "r": range,
        "tz": tz,
        "page": page,
    });
    hasher.update(serde_json::to_vec(&payload).unwrap_or_default());
    hex::encode(hasher.finalize())
}

fn queryable(panel: &DashboardPanel) -> Result<&Panel, DashboardAppError> {
    panel
        .data()
        .ok_or_else(|| DashboardAppError::Invalid("Rich Text panels have no data query.".into()))
}

#[allow(clippy::too_many_arguments)]
pub async fn query_saved_panel(
    pool: &PgPool,
    tenant: Uuid,
    dashboard_id: Uuid,
    panel_id: Uuid,
    expected_revision: Option<i32>,
    range: Option<&TimeRange>,
    page: usize,
    bypass_cache: bool,
    perms: &PanelPermissions,
) -> Result<PanelQueryOutcome, DashboardAppError> {
    let record = get(pool, tenant, dashboard_id).await?;
    if let Some(expected) = expected_revision
        && expected > 0
        && record.revision != expected
    {
        return Err(DashboardAppError::Conflict(
            "the dashboard was updated; reload to view the latest panel",
        ));
    }
    let Some(panel) = record
        .definition
        .0
        .panels
        .iter()
        .find(|p| p.layout().id == panel_id)
    else {
        return Err(DashboardAppError::NotFound("panel not found"));
    };

    let panel = queryable(panel)?;
    let effective_range = range.unwrap_or(&record.definition.0.default_range);
    let (tz_name, resolved) = resolve_panel_range(
        pool,
        tenant,
        record.definition.0.time_zone.as_deref(),
        (!panel.source.is_kv()).then_some(effective_range),
        panel.source.is_database(),
    )
    .await?;

    execute_panel(
        pool,
        tenant,
        Some(dashboard_id),
        record.revision,
        panel,
        resolved.as_ref(),
        &tz_name,
        page,
        bypass_cache,
        perms,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn preview_panel(
    pool: &PgPool,
    tenant: Uuid,
    dashboard_tz: Option<&str>,
    panel: &DashboardPanel,
    range: Option<&TimeRange>,
    page: usize,
    bypass_cache: bool,
    perms: &PanelPermissions,
) -> Result<PanelQueryOutcome, DashboardAppError> {
    let panel = queryable(panel)?;
    if panel.source.is_database() && !perms.database_preview {
        return Err(DashboardAppError::Permission(
            "dashboards:write and credentials:read are required to preview database panels".into(),
        ));
    }
    validate_panel(panel).map_err(|e| DashboardAppError::Invalid(e.to_string()))?;
    let effective_range = range.unwrap_or(&TimeRange::Last7d);
    let (tz_name, resolved) = resolve_panel_range(
        pool,
        tenant,
        dashboard_tz,
        (!panel.source.is_kv()).then_some(effective_range),
        panel.source.is_database(),
    )
    .await?;

    execute_panel(
        pool,
        tenant,
        None,
        0,
        panel,
        resolved.as_ref(),
        &tz_name,
        page,
        bypass_cache,
        perms,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn execute_panel(
    pool: &PgPool,
    tenant: Uuid,
    dashboard_id: Option<Uuid>,
    panel_revision: i32,
    panel: &Panel,
    range: Option<&ResolvedRange>,
    tz_name: &str,
    page: usize,
    bypass_cache: bool,
    perms: &PanelPermissions,
) -> Result<PanelQueryOutcome, DashboardAppError> {
    match &panel.source {
        PanelSource::KvStore { .. } => {
            let mut outcomes = kv::read(pool, tenant, &[panel], tz_name, perms).await?;
            Ok(outcomes.remove(0))
        }
        PanelSource::InternalTable { .. } => {
            if !perms.tables_read {
                return Ok(PanelQueryOutcome::Failed {
                    kind: PanelErrorKind::MissingPermission,
                    message: "Missing tables:read permission to view this panel.".into(),
                });
            }
            match internal_tables::query_dashboard_panel(pool, tenant, panel, range, tz_name, page)
                .await
            {
                Ok(result) => Ok(PanelQueryOutcome::Ready(Box::new(result))),
                Err(error) => Ok(PanelQueryOutcome::Failed {
                    kind: error.kind,
                    message: error.message,
                }),
            }
        }
        PanelSource::Database { credential_id, .. } => {
            if !perms.database_read {
                return Ok(PanelQueryOutcome::Failed {
                    kind: PanelErrorKind::MissingPermission,
                    message: "Database panels require the Operator role and runs:read permission."
                        .into(),
                });
            }
            let Some(meta) = wormation_db::credentials::get(
                pool,
                wormation_credentials::Address {
                    tenant,
                    credential: *credential_id,
                },
            )
            .await?
            else {
                return Ok(PanelQueryOutcome::Failed {
                    kind: PanelErrorKind::MissingSource,
                    message: "The connected database credential is missing.".into(),
                });
            };
            if !matches!(meta.kind.as_str(), "postgres" | "mysql" | "mssql") {
                return Ok(PanelQueryOutcome::Failed {
                    kind: PanelErrorKind::InvalidQuery,
                    message: "This credential type is not supported for dashboards.".into(),
                });
            }
            let key = cache_key(
                dashboard_id,
                panel,
                panel_revision,
                meta.updated_at,
                range,
                tz_name,
                page,
            );
            let job = dashboard_queries::enqueue_or_join(
                pool,
                Enqueue {
                    tenant_id: tenant,
                    dashboard_id,
                    panel_id: panel.layout.id,
                    panel_revision,
                    credential_id: *credential_id,
                    credential_version: meta.updated_at,
                    cache_key: &key,
                    request: QueryJobRequest {
                        panel: panel.clone(),
                        range: range.cloned(),
                        effective_time_zone: tz_name.to_owned(),
                        page,
                    },
                    bypass_cache,
                },
            )
            .await?;
            Ok(outcome_from_job(job))
        }
    }
}

pub async fn get_query_result(
    pool: &PgPool,
    tenant: Uuid,
    query_id: Uuid,
    perms: &PanelPermissions,
) -> Result<PanelQueryOutcome, DashboardAppError> {
    // Re-check role & scope on every read, including cached/shared results.
    if !perms.database_read {
        return Ok(PanelQueryOutcome::Failed {
            kind: PanelErrorKind::MissingPermission,
            message: "Database panels require the Operator role and runs:read permission.".into(),
        });
    }
    let Some(job) = dashboard_queries::get(pool, tenant, query_id).await? else {
        return Err(DashboardAppError::NotFound("dashboard query not found"));
    };
    // A preview has no saved dashboard. Its result requires the same authoring
    // rights as the original request, even if the worker has already finished.
    if job.dashboard_id.is_none() && !perms.database_preview {
        return Ok(PanelQueryOutcome::Failed {
            kind: PanelErrorKind::MissingPermission,
            message: "Database previews require dashboards:write and credentials:read.".into(),
        });
    }
    Ok(outcome_from_job(job))
}

fn outcome_from_job(job: dashboard_queries::QueryJob) -> PanelQueryOutcome {
    match job.status.as_str() {
        "succeeded" => match job.result {
            Some(res) => {
                let mut r = res.0;
                r.query_id = Some(job.id);
                PanelQueryOutcome::Ready(Box::new(r))
            }
            None => PanelQueryOutcome::Failed {
                kind: PanelErrorKind::Unavailable,
                message: "Query result is unavailable.".into(),
            },
        },
        "failed" | "expired" => {
            let kind = job
                .error_kind
                .as_deref()
                .and_then(|s| serde_json::from_value(serde_json::Value::String(s.into())).ok())
                .unwrap_or(PanelErrorKind::Unavailable);
            PanelQueryOutcome::Failed {
                kind,
                message: job
                    .error_message
                    .unwrap_or_else(|| "Database query failed.".into()),
            }
        }
        _ => PanelQueryOutcome::Pending { query_id: job.id },
    }
}
