//! Retention is an operational policy, independent of published definitions.
use std::collections::BTreeMap;

use crate::{Error, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use wormation_db::{PgPool, Uuid, maintenance, team};

mod cleanup;
pub use cleanup::*;
mod executions;
pub use executions::*;

pub type Limits = BTreeMap<String, String>;

#[derive(Deserialize, JsonSchema)]
pub struct Query {
    pub flow_id: Option<Uuid>,
    #[serde(default)]
    pub offset: u32,
}

#[derive(Deserialize, JsonSchema)]
pub struct Update {
    pub flow_id: Option<Uuid>,
    pub revision: String,
    #[serde(default)]
    pub adopt: bool,
    /// successDays, failureDays, successCount, failureCount, revisions, flowMB, tenantGB.
    /// Positive decimal, inherit, unlimited (revisions), off (budgets).
    pub changes: Limits,
}

#[derive(Serialize, sqlx::FromRow)]
pub struct Usage {
    pub flow_id: Uuid,
    pub name: String,
    pub snapshots: i64,
    pub measured: i64,
    pub bytes: i64,
    pub flow_mb: String,
}

#[derive(Serialize)]
pub struct Policy {
    pub revision: String,
    pub name: String,
    pub legacy: bool,
    pub legacy_days: i32,
    pub legacy_count: i32,
    pub defaults: Limits,
    pub overrides: Limits,
    pub effective: Limits,
    pub snapshots: i64,
    pub measured: i64,
    pub bytes: i64,
    pub usage: Vec<Usage>,
    pub more: bool,
}

fn display(doc: &Value) -> Limits {
    doc.as_object()
        .into_iter()
        .flatten()
        .map(|(key, value)| {
            let label = if value.is_null() {
                if key == "revisions" {
                    "unlimited"
                } else {
                    "off"
                }
                .to_owned()
            } else {
                value.to_string()
            };
            (key.clone(), label)
        })
        .collect()
}

fn patch(mut doc: Value, changes: &Limits, tenant: bool) -> Result<Value> {
    for (field, raw) in changes {
        let key = field.as_str();
        let max = match key {
            "successDays" | "failureDays" => 3650,
            "successCount" | "failureCount" | "flowMB" | "revisions" => i32::MAX,
            "tenantGB" if tenant => i32::MAX,
            _ => return Err(Error::Invalid(format!("unknown retention field: {key}"))),
        };
        doc[key] = match raw.as_str() {
            "inherit" => {
                if let Some(fields) = doc.as_object_mut() {
                    fields.remove(key);
                }
                continue;
            }
            "off" if matches!(key, "flowMB" | "tenantGB") => Value::Null,
            "unlimited" if key == "revisions" => Value::Null,
            _ => json!(
                raw.parse::<i32>()
                    .ok()
                    .filter(|n| (1..=max).contains(n))
                    .ok_or_else(|| Error::Invalid(format!(
                        "{field}: enter a whole number from 1 to {max}"
                    )))?
            ),
        };
    }
    Ok(doc)
}

#[derive(sqlx::FromRow)]
struct Stored {
    name: String,
    legacy: bool,
    days: i32,
    cap: i32,
    defaults: Value,
    overrides: Value,
    revision: String,
}

async fn load(db: &mut sqlx::PgConnection, tenant: Uuid, flow: Option<Uuid>) -> Result<Stored> {
    sqlx::query_as("SELECT CASE WHEN $2::uuid IS NULL THEN t.name ELSE f.name END AS name,
        coalesce(s.legacy_history,false) AS legacy,coalesce(s.retention_days,14) AS days,
        coalesce(s.max_runs_per_flow,10000) AS cap,
        '{\"successDays\":7,\"failureDays\":30,\"successCount\":100,\"failureCount\":100,\"revisions\":20,\"flowMB\":null,\"tenantGB\":null}'::jsonb
            || CASE WHEN $2 IS NULL THEN '{}'::jsonb ELSE coalesce(s.history_limits,'{}') END AS defaults,
        coalesce(CASE WHEN $2 IS NULL THEN s.history_limits ELSE f.history_limits END,'{}') AS overrides,
        concat(coalesce(s.history_revision,0),':',coalesce(f.history_revision,0)) AS revision
        FROM tenants t LEFT JOIN tenant_settings s ON s.tenant_id=t.id
        LEFT JOIN flows f ON f.tenant_id=t.id AND f.id=$2 AND f.package_name IS NULL
        WHERE t.id=$1 AND ($2 IS NULL OR f.id IS NOT NULL)")
        .bind(tenant).bind(flow).fetch_optional(db).await?.ok_or(Error::NotFound("retention policy"))
}

pub async fn read(pool: &PgPool, tenant: Uuid, query: Query) -> Result<Policy> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    let row = load(&mut tx, tenant, query.flow_id).await?;
    let mut defaults = display(&row.defaults);
    if query.flow_id.is_some() {
        defaults.remove("tenantGB");
    }
    let overrides = display(&row.overrides);
    let mut effective = defaults.clone();
    effective.extend(overrides.clone());
    if row.legacy {
        effective = Limits::from([
            ("combinedDays".into(), row.days.to_string()),
            ("combinedCount".into(), row.cap.to_string()),
            ("revisions".into(), "unlimited".into()),
            ("flowMB".into(), "off".into()),
        ]);
    }
    let (snapshots, measured, bytes) = sqlx::query_as(
        "SELECT coalesce(sum(snapshots),0)::bigint,
        coalesce(sum(measured),0)::bigint,coalesce(sum(bytes),0)::bigint FROM snapshot_usage
        WHERE tenant_id=$1 AND ($2::uuid IS NULL OR flow_id=$2)",
    )
    .bind(tenant)
    .bind(query.flow_id)
    .fetch_one(&mut *tx)
    .await?;
    let mut usage: Vec<Usage> = if query.flow_id.is_none() {
        sqlx::query_as(
            "SELECT u.*,f.name,coalesce(p.limits->>'flowMB','off') AS flow_mb
          FROM snapshot_usage u JOIN history_policy p USING(tenant_id,flow_id)
          JOIN flows f ON f.tenant_id=u.tenant_id AND f.id=u.flow_id
          WHERE u.tenant_id=$1 ORDER BY u.bytes DESC,u.flow_id LIMIT 21 OFFSET $2",
        )
        .bind(tenant)
        .bind(i64::from(query.offset))
        .fetch_all(&mut *tx)
        .await?
    } else {
        vec![]
    };
    tx.commit().await?;
    let more = usage.len() > 20;
    usage.truncate(20);
    Ok(Policy {
        revision: row.revision,
        name: row.name,
        legacy: row.legacy,
        legacy_days: row.days,
        legacy_count: row.cap,
        defaults,
        overrides,
        effective,
        snapshots,
        measured,
        bytes,
        usage,
        more,
    })
}

pub async fn update(
    pool: &PgPool,
    tenant: Uuid,
    actor: Option<Uuid>,
    input: Update,
) -> Result<Policy> {
    let mut tx = pool.begin().await?;
    if !maintenance::try_lock(&mut tx, maintenance::Task::ExecutionRetention).await? {
        return Err(Error::Conflict(
            "Retention maintenance is busy. Retry shortly.",
        ));
    }
    let row = load(&mut tx, tenant, input.flow_id).await?;
    if row.revision != input.revision {
        tx.rollback().await?;
        return Err(Error::Conflict("Retention changed. Reload before saving."));
    }
    if row.legacy != input.adopt || (row.legacy && input.flow_id.is_some()) {
        tx.rollback().await?;
        return Err(Error::Conflict(
            "Adopt split retention at tenant level before editing individual limits.",
        ));
    }
    let doc = match patch(row.overrides, &input.changes, input.flow_id.is_none()) {
        Ok(doc) => doc,
        Err(error) => {
            // Drop queues a rollback. Release the maintenance lock before a
            // corrected request can arrive on another connection.
            tx.rollback().await?;
            return Err(error);
        }
    };
    if let Some(id) = input.flow_id {
        if sqlx::query(
            "UPDATE flows SET history_limits=$3,history_revision=history_revision+1
            WHERE tenant_id=$1 AND id=$2 AND package_name IS NULL",
        )
        .bind(tenant)
        .bind(id)
        .bind(doc)
        .execute(&mut *tx)
        .await?
        .rows_affected()
            == 0
        {
            return Err(Error::NotFound("flow"));
        }
    } else {
        sqlx::query("INSERT INTO tenant_settings(tenant_id,history_limits,history_revision) VALUES ($1,$2,1)
            ON CONFLICT(tenant_id) DO UPDATE SET history_limits=excluded.history_limits,
            history_revision=tenant_settings.history_revision+1,legacy_history=false")
            .bind(tenant).bind(doc).execute(&mut *tx).await?;
    }
    team::audit(
        &mut *tx,
        tenant,
        actor,
        "retention.update",
        input.flow_id,
        &json!({"adopt":input.adopt,"changes":input.changes}),
    )
    .await?;
    tx.commit().await?;
    read(
        pool,
        tenant,
        Query {
            flow_id: input.flow_id,
            offset: 0,
        },
    )
    .await
}
