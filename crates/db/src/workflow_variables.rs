use crate::{PgPool, Uuid, queue::Claim};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use wormation_engine::state::{
    Condition, Operation, SAFE, Stack, VALUE_LIMIT, Variable, valid_name,
};

type Tx<'a> = Transaction<'a, Postgres>;
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("state.invalid: invalid name, value or condition")]
    Invalid,
    #[error("state.type: expected a safe integer")]
    Type,
    #[error("state.conflict: the variable changed")]
    Conflict,
    #[error("kv.conflict: item {0}: key already exists or revision changed")]
    KvConflict(usize),
    #[error("KV Store operation exceeds the run's permissions")]
    KvPermission,
    #[error("state.quota: storage limit exceeded")]
    Quota,
    #[error("state.missing: flow not found")]
    Missing,
    #[error("state.claim: run is no longer active")]
    Lost,
    #[error("state.storage: storage unavailable")]
    Storage(#[from] sqlx::Error),
}
type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Copy)]
pub struct Owner {
    pub tenant: Uuid,
    pub flow: Option<Uuid>,
    pub manual: bool,
}

#[derive(sqlx::FromRow, serde::Serialize)]
pub struct Metadata {
    pub name: String,
    pub kind: String,
    pub revision: Uuid,
    pub bytes: i32,
    pub writer: String,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

pub(super) fn size(value: &Value) -> Result<i32> {
    let bytes = serde_json::to_vec(value).map_err(|_| Error::Invalid)?;
    if bytes.len() > VALUE_LIMIT {
        return Err(Error::Quota);
    }
    fn contains_nul(value: &Value) -> bool {
        match value {
            Value::String(s) => s.contains('\0'),
            Value::Array(values) => values.iter().any(contains_nul),
            Value::Object(map) => map.iter().any(|(k, v)| k.contains('\0') || contains_nul(v)),
            _ => false,
        }
    }
    if contains_nul(value) {
        return Err(Error::Invalid);
    }
    Ok(bytes.len() as i32)
}

async fn lock_flow(tx: &mut Tx<'_>, tenant: Uuid, flow: Uuid) -> Result<Uuid> {
    sqlx::query_scalar("SELECT coalesce(package_state_flow,id) FROM flows WHERE tenant_id=$1 AND id=$2 FOR KEY SHARE")
        .bind(tenant)
        .bind(flow)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::Missing)
}

pub async fn list(
    pool: &PgPool,
    mut owner: Owner,
    search: &str,
    after: &str,
    limit: i64,
) -> Result<Vec<Metadata>> {
    let mut tx = pool.begin().await?;
    if let Some(flow) = owner.flow {
        owner.flow = Some(lock_flow(&mut tx, owner.tenant, flow).await?);
    }
    let rows=sqlx::query_as("SELECT name,jsonb_typeof(value) AS kind,revision,bytes,writer,updated_at
        FROM workflow_variables WHERE tenant_id=$1 AND (flow_id=$2 OR (flow_id IS NULL AND $2 IS NULL))
        AND manual=$3 AND name>$4 AND strpos(lower(name),lower($5))>0 ORDER BY name LIMIT $6")
        .bind(owner.tenant).bind(owner.flow).bind(owner.manual).bind(after).bind(search).bind(limit.clamp(1,101)).fetch_all(&mut *tx).await?;
    tx.commit().await?;
    Ok(rows)
}

pub async fn manage(
    pool: &PgPool,
    mut owner: Owner,
    name: &str,
    action: Variable,
) -> Result<Value> {
    let mut tx = pool.begin().await?;
    if let Some(flow) = owner.flow {
        owner.flow = Some(lock_flow(&mut tx, owner.tenant, flow).await?);
    }
    let value = variable(&mut tx, owner, name, action, "user").await?;
    tx.commit().await?;
    Ok(value)
}

pub async fn execute(
    tx: &mut Tx<'_>,
    tenant: Uuid,
    flow: Uuid,
    claim: Claim,
    name: &str,
    operation: Operation,
) -> Result<Value> {
    if !matches!(operation, Operation::Kv(_) | Operation::KvExists { .. }) && !valid_name(name) {
        return Err(Error::Invalid);
    }
    let state_flow = lock_flow(tx, tenant, flow).await?;
    let (manual,used,access):(bool,bool,i16)=sqlx::query_as("SELECT mode='manual',used_stacks,internal_table_access FROM runs WHERE tenant_id=$1 AND flow_id=$2 AND id=$3 AND attempts=$4 AND status='running' AND NOT cancel_requested FOR NO KEY UPDATE")
        .bind(tenant).bind(flow).bind(claim.id).bind(claim.attempt).fetch_optional(&mut **tx).await?.ok_or(Error::Lost)?;
    match operation {
        Operation::KvExists { keys, .. } => {
            if !crate::internal_tables::Access::from_code(access).permits_kv(false) {
                return Err(Error::KvPermission);
            }
            crate::kv::exists(tx, tenant, manual, keys).await
        }
        Operation::Kv(requests) => {
            let writes = requests
                .iter()
                .any(|r| r.action != wormation_engine::state::KvAction::Get);
            if !crate::internal_tables::Access::from_code(access).permits_kv(writes) {
                return Err(Error::KvPermission);
            }
            crate::kv::batch(tx, tenant, manual, requests, "workflow")
                .await
                .map(Value::Array)
        }
        Operation::Variable {
            tenant: shared,
            action,
        } => {
            variable(
                tx,
                Owner {
                    tenant,
                    flow: (!shared).then_some(state_flow),
                    manual,
                },
                name,
                action,
                "workflow",
            )
            .await
        }
        Operation::Stack(action) => stack(tx, tenant, claim.id, used, name, action).await,
    }
}

async fn variable(
    tx: &mut Tx<'_>,
    owner: Owner,
    name: &str,
    action: Variable,
    writer: &str,
) -> Result<Value> {
    if !valid_name(name) {
        return Err(Error::Invalid);
    }
    let Owner {
        tenant,
        flow,
        manual,
    } = owner;
    // Lock even missing keys. Existing keys do not contend on the creation quota.
    if action != Variable::Get {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
            .bind(format!(
                "workflow.variable:{tenant}:{flow:?}:{manual}:{name}"
            ))
            .execute(&mut **tx)
            .await?;
    }
    let old: Option<(Value, Uuid)> = sqlx::query_as(
        "SELECT value,revision FROM workflow_variables WHERE tenant_id=$1
        AND (flow_id=$2 OR (flow_id IS NULL AND $2 IS NULL)) AND manual=$3 AND name=$4",
    )
    .bind(tenant)
    .bind(flow)
    .bind(manual)
    .bind(name)
    .fetch_optional(&mut **tx)
    .await?;
    let result = |row: Option<(Value, Uuid)>| match row {
        None => json!({"found":false,"value":null,"revision":null}),
        Some((value, revision)) => json!({"found":true,"value":value,"revision":revision}),
    };
    if let Variable::Set(_, cond) | Variable::Delete(cond) = &action {
        match cond {
            Condition::Absent if old.is_some() => return Err(Error::Conflict),
            Condition::Revision(expected)
                if old
                    .as_ref()
                    .is_none_or(|(_, rev)| rev.to_string() != *expected) =>
            {
                return Err(Error::Conflict);
            }
            _ => {}
        }
    }
    let value = match action {
        Variable::Get => return Ok(result(old)),
        Variable::Delete(_) => {
            if old.is_some() {
                sqlx::query("DELETE FROM workflow_variables WHERE tenant_id=$1 AND flow_id IS NOT DISTINCT FROM $2 AND manual=$3 AND name=$4")
                    .bind(tenant).bind(flow).bind(manual).bind(name).execute(&mut **tx).await?;
            }
            return Ok(result(old));
        }
        Variable::Set(v, _) => v,
        Variable::Increment(delta) => {
            let current = match &old {
                Some((v, _)) => v.as_i64().ok_or(Error::Type)?,
                None => 0,
            };
            if [current, delta].iter().any(|v| !(-SAFE..=SAFE).contains(v))
                || !(-SAFE..=SAFE).contains(&(current + delta))
            {
                return Err(Error::Type);
            }
            json!(current + delta)
        }
    };
    let bytes = size(&value)?;
    if old.is_none() {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('workflow.variable.quota:'||$1::uuid::text,0))").bind(tenant).execute(&mut **tx).await?;
        let full:bool=sqlx::query_scalar("SELECT count(*)>=10000 OR count(*) FILTER(WHERE flow_id=$2)>=256 FROM workflow_variables WHERE tenant_id=$1")
            .bind(tenant).bind(flow).fetch_one(&mut **tx).await?;
        if full {
            return Err(Error::Quota);
        }
    }
    let revision=sqlx::query_scalar("INSERT INTO workflow_variables(tenant_id,flow_id,manual,name,value,bytes,writer)
        VALUES($1,$2,$3,$4,$5,$6,$7) ON CONFLICT(tenant_id,flow_id,manual,name) DO UPDATE SET
        value=excluded.value,bytes=excluded.bytes,writer=excluded.writer,revision=excluded.revision,updated_at=excluded.updated_at RETURNING revision")
        .bind(tenant).bind(flow).bind(manual).bind(name).bind(&value).bind(bytes).bind(writer).fetch_one(&mut **tx).await?;
    Ok(result(Some((value, revision))))
}

async fn stack(
    tx: &mut Tx<'_>,
    tenant: Uuid,
    run: Uuid,
    used: bool,
    name: &str,
    action: Stack,
) -> Result<Value> {
    let depth: i32 = sqlx::query_scalar(
        "SELECT depth FROM run_stacks WHERE tenant_id=$1 AND run_id=$2 AND name=$3",
    )
    .bind(tenant)
    .bind(run)
    .bind(name)
    .fetch_optional(&mut **tx)
    .await?
    .unwrap_or(0);
    match action {
        Stack::Size => Ok(json!({"depth":depth})),
        Stack::Clear => {
            sqlx::query("DELETE FROM run_stacks WHERE tenant_id=$1 AND run_id=$2 AND name=$3")
                .bind(tenant)
                .bind(run)
                .bind(name)
                .execute(&mut **tx)
                .await?;
            Ok(json!({"depth":0}))
        }
        Stack::Push(value) => {
            let bytes = size(&value)?;
            let full:bool=sqlx::query_scalar("SELECT count(*)>=32 AND $3 OR coalesce(sum(depth),0)>=1024 OR coalesce(sum(bytes),0)+$4>1048576 FROM run_stacks WHERE tenant_id=$1 AND run_id=$2")
                .bind(tenant).bind(run).bind(depth==0).bind(i64::from(bytes)).fetch_one(&mut **tx).await?;
            if full {
                return Err(Error::Quota);
            }
            if !used {
                sqlx::query("UPDATE runs SET used_stacks=true WHERE tenant_id=$1 AND id=$2")
                    .bind(tenant)
                    .bind(run)
                    .execute(&mut **tx)
                    .await?;
            }
            sqlx::query("INSERT INTO run_stacks VALUES ($1,$2,$3,1,$4) ON CONFLICT(tenant_id,run_id,name) DO UPDATE SET depth=run_stacks.depth+1,bytes=run_stacks.bytes+$4")
                .bind(tenant).bind(run).bind(name).bind(bytes).execute(&mut **tx).await?;
            sqlx::query("INSERT INTO stack_entries VALUES ($1,$2,$3,$4,$5,$6)")
                .bind(tenant)
                .bind(run)
                .bind(name)
                .bind(depth + 1)
                .bind(value)
                .bind(bytes)
                .execute(&mut **tx)
                .await?;
            Ok(json!({"depth":depth+1}))
        }
        Stack::Peek | Stack::Pop => {
            if depth == 0 {
                return Ok(json!({"depth":0,"found":false,"value":null}));
            }
            let pop = action == Stack::Pop;
            let (value,bytes):(Value,i32)=sqlx::query_as(if pop{
                "DELETE FROM stack_entries WHERE tenant_id=$1 AND run_id=$2 AND name=$3 AND position=$4 RETURNING value,bytes"
            }else{
                "SELECT value,bytes FROM stack_entries WHERE tenant_id=$1 AND run_id=$2 AND name=$3 AND position=$4"
            }).bind(tenant).bind(run).bind(name).bind(depth).fetch_one(&mut **tx).await?;
            if pop && depth == 1 {
                sqlx::query("DELETE FROM run_stacks WHERE tenant_id=$1 AND run_id=$2 AND name=$3")
                    .bind(tenant)
                    .bind(run)
                    .bind(name)
                    .execute(&mut **tx)
                    .await?;
            } else if pop {
                sqlx::query("UPDATE run_stacks SET depth=depth-1,bytes=bytes-$4 WHERE tenant_id=$1 AND run_id=$2 AND name=$3").bind(tenant).bind(run).bind(name).bind(bytes).execute(&mut **tx).await?;
            }
            Ok(json!({"depth":depth-i32::from(pop),"found":true,"value":value}))
        }
    }
}
