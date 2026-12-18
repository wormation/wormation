//! Execution data policies and bounded cleanup of completed runs.

use serde::{Deserialize, Serialize};
use wormation_expr::Tz;

use crate::{PgPool, Result, RunStatus, Uuid, maintenance};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "execution_data_policy", rename_all = "snake_case")]
pub enum DataPolicy {
    Full,
    OnError,
    None,
}

impl DataPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::OnError => "on_error",
            Self::None => "none",
        }
    }

    pub fn outputs_discarded(self, status: RunStatus) -> bool {
        status.is_final()
            && (self == Self::None || (self == Self::OnError && status == RunStatus::Succeeded))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct AdmissionKeyPath(String);

impl AdmissionKeyPath {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for AdmissionKeyPath {
    type Error = &'static str;

    fn try_from(path: String) -> std::result::Result<Self, Self::Error> {
        if path.len() > 256
            || path.split('.').count() > 16
            || !path.split('.').all(|segment| {
                !segment.is_empty()
                    && segment
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            })
        {
            return Err(
                "use a dotted admission key path such as body.customer_id (at most 16 segments and 256 characters)",
            );
        }
        Ok(Self(path))
    }
}

/// Only drafts can inherit. The queue replaces `tenant` with a concrete zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FlowTimezone {
    #[serde(rename = "tenant")]
    Tenant,
    #[serde(untagged)]
    Fixed(Tz),
}

impl std::str::FromStr for FlowTimezone {
    type Err = &'static str;

    fn from_str(value: &str) -> std::result::Result<Self, Self::Err> {
        match value {
            "tenant" => Ok(Self::Tenant),
            _ => value
                .parse()
                .map(Self::Fixed)
                .map_err(|_| "expected an IANA time zone or tenant"),
        }
    }
}

impl FlowTimezone {
    pub fn name(self) -> &'static str {
        match self {
            Self::Tenant => "tenant",
            Self::Fixed(zone) => zone.name(),
        }
    }

    pub async fn resolve(self, pool: &PgPool, tenant: Uuid) -> Result<Tz> {
        match self {
            Self::Fixed(zone) => Ok(zone),
            Self::Tenant => {
                let name: String = sqlx::query_scalar("SELECT timezone FROM tenants WHERE id=$1")
                    .bind(tenant)
                    .fetch_one(pool)
                    .await?;
                name.parse()
                    .map_err(|_| sqlx::Error::Protocol("invalid tenant time zone".into()).into())
            }
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlowSettings {
    /// Absence in older flows and run snapshots means UTC.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<FlowTimezone>,
    /// Omit to use the tenant default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_policy: Option<DataPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_flow_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u32>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub folder: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_concurrent_runs: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub parallel_nodes: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admission_key_path: Option<AdmissionKeyPath>,
}

impl FlowSettings {
    pub async fn draft_timezone(&self, pool: &PgPool, tenant: Uuid) -> Result<Tz> {
        self.timezone
            .unwrap_or(FlowTimezone::Fixed(Tz::UTC))
            .resolve(pool, tenant)
            .await
    }

    pub fn run_timezone(&self) -> Result<Tz> {
        match self.timezone {
            Some(FlowTimezone::Fixed(zone)) => Ok(zone),
            None => Ok(Tz::UTC),
            Some(FlowTimezone::Tenant) => {
                Err(sqlx::Error::Protocol("unresolved run time zone".into()).into())
            }
        }
    }
}

#[derive(Debug, Clone, Copy, sqlx::FromRow)]
pub struct TenantSettings {
    pub data_policy: DataPolicy,
    pub retention_days: i32,
    pub max_runs_per_flow: i32,
}

pub async fn tenant_settings(pool: &PgPool, tenant: Uuid) -> Result<Option<TenantSettings>> {
    Ok(sqlx::query_as(
        "SELECT coalesce(s.data_policy, 'on_error') AS data_policy,
                coalesce(s.retention_days, 14) AS retention_days,
                coalesce(s.max_runs_per_flow, 10000) AS max_runs_per_flow
         FROM tenants t LEFT JOIN tenant_settings s ON s.tenant_id = t.id
         WHERE t.id = $1",
    )
    .bind(tenant)
    .fetch_optional(pool)
    .await?)
}

pub async fn set_tenant_settings(
    pool: &PgPool,
    tenant: Uuid,
    data_policy: Option<DataPolicy>,
    retention_days: Option<i32>,
    max_runs_per_flow: Option<i32>,
) -> Result<TenantSettings> {
    let mut tx = pool.begin().await?;
    if retention_days.is_some() || max_runs_per_flow.is_some() {
        sqlx::query("SELECT pg_advisory_xact_lock(0x52555354,1)")
            .execute(&mut *tx)
            .await?;
        crate::team::audit(
            &mut *tx,
            tenant,
            None,
            "retention.legacy",
            None,
            &serde_json::json!({
            "days":retention_days,"count":max_runs_per_flow}),
        )
        .await?;
    }
    let settings=sqlx::query_as(
        "INSERT INTO tenant_settings (tenant_id, data_policy, retention_days, max_runs_per_flow)
         VALUES ($1, coalesce($2, 'on_error'), coalesce($3, 14), coalesce($4, 10000))
         ON CONFLICT (tenant_id) DO UPDATE SET data_policy = coalesce($2, tenant_settings.data_policy),
              retention_days = coalesce($3, tenant_settings.retention_days),
              max_runs_per_flow = coalesce($4, tenant_settings.max_runs_per_flow),
              history_revision=tenant_settings.history_revision+1
         WHERE tenant_settings.legacy_history OR ($3 IS NULL AND $4 IS NULL)
         RETURNING data_policy, retention_days, max_runs_per_flow",
    )
    .bind(tenant)
    .bind(data_policy)
    .bind(retention_days)
    .bind(max_runs_per_flow)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(settings)
}

pub const BATCH_SIZE: i64 = 1000;

/// One leader deletes a bounded batch ordered by terminal timestamp.
/// Recent completed runs count towards the cap; active runs never do.
pub async fn prune(pool: &PgPool) -> Result<Option<u64>> {
    let mut tx = pool.begin().await?;
    if !maintenance::try_lock(&mut tx, maintenance::Task::ExecutionRetention).await? {
        return Ok(None);
    }

    crate::trigger_samples::prune(&mut tx, BATCH_SIZE).await?;

    sqlx::query(
        "DELETE FROM webhook_listeners WHERE id IN (
        SELECT id FROM webhook_listeners WHERE expires_at < now()
        AND NOT EXISTS (SELECT FROM recovery_gates g WHERE g.subject=webhook_listeners.tenant_id AND g.deadline>statement_timestamp())
        ORDER BY expires_at LIMIT $1 FOR UPDATE SKIP LOCKED
    )",
    )
    .bind(BATCH_SIZE)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE runs SET response = NULL WHERE id IN (
        SELECT id FROM runs WHERE response IS NOT NULL AND response_until < now()
        AND NOT EXISTS (SELECT FROM recovery_gates g WHERE g.subject=runs.tenant_id AND g.deadline>statement_timestamp())
        ORDER BY response_until LIMIT $1 FOR UPDATE SKIP LOCKED
    )",
    )
    .bind(BATCH_SIZE)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "WITH expired AS (
            SELECT tenant_id, id FROM workflow_conversations
            WHERE expires_at <= now()
              AND NOT EXISTS (SELECT FROM recovery_gates g WHERE g.subject=workflow_conversations.tenant_id AND g.deadline>statement_timestamp())
            ORDER BY expires_at LIMIT $1 FOR UPDATE SKIP LOCKED
         )
         DELETE FROM workflow_conversations c USING expired e
         WHERE c.tenant_id = e.tenant_id AND c.id = e.id",
    )
    .bind(BATCH_SIZE)
    .execute(&mut *tx)
    .await?;

    let mut deleted = 0;
    for stage in 0..=2 {
        if stage == 1 {
            sqlx::query(
                "WITH pending AS (
                SELECT tenant_id,id FROM runs WHERE status IN ('succeeded','failed','cancelled')
                AND NOT EXISTS (SELECT FROM recovery_gates g WHERE g.subject=runs.tenant_id AND g.deadline>statement_timestamp())
                AND snapshot_bytes IS NULL ORDER BY tenant_id,id LIMIT $1 FOR UPDATE SKIP LOCKED
            ) UPDATE runs r SET snapshot_bytes=snapshot_size(r)
              FROM pending p WHERE r.tenant_id=p.tenant_id AND r.id=p.id",
            )
            .bind(BATCH_SIZE)
            .execute(&mut *tx)
            .await?;
        }
        deleted += sqlx::query(include_str!("expire_snapshots.sql"))
            .bind(BATCH_SIZE - deleted)
            .bind(stage)
            .execute(&mut *tx)
            .await?
            .rows_affected() as i64;
        if deleted == BATCH_SIZE {
            break;
        }
    }
    sqlx::query("SELECT compact_execution_history(now(),$1)")
        .bind(BATCH_SIZE as i32)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Some(deleted as u64))
}

pub async fn prune_revisions(pool: &PgPool) -> Result<Option<u64>> {
    let mut tx = pool.begin().await?;
    if !maintenance::try_lock(&mut tx, maintenance::Task::ExecutionRetention).await? {
        return Ok(None);
    }
    let removed = sqlx::query(include_str!("expire_revisions.sql"))
        .bind(BATCH_SIZE)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    tx.commit().await?;
    Ok(Some(removed))
}
