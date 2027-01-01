//! Tenant key-value storage. The caller owns the transaction so a workflow
//! mutation can be committed together with its fenced output checkpoint.
use crate::{
    PgPool, Uuid,
    workflow_variables::{Error, size},
};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use std::collections::{BTreeMap, BTreeSet};
use wormation_engine::state::{Condition, KV_MAX_TTL, KvAction, KvRequest, valid_key};

type Result<T> = std::result::Result<T, Error>;
type Tx<'a> = Transaction<'a, Postgres>;

#[derive(sqlx::FromRow, serde::Serialize, Debug)]
pub struct Metadata {
    pub key: String,
    pub kind: String,
    pub bytes: i32,
    pub writer: String,
    pub updated_at: DateTime<Utc>,
    pub expires_at: Option<DateTime<Utc>>,
    pub revision: Uuid,
}

#[derive(sqlx::FromRow, serde::Serialize, Debug)]
pub struct Entry {
    #[sqlx(flatten)]
    pub metadata: Metadata,
    pub value: Value,
}

pub async fn list(
    pool: &PgPool,
    tenant: Uuid,
    manual: bool,
    prefix: &str,
    after: &str,
    limit: i64,
) -> Result<Vec<Metadata>> {
    if [prefix, after]
        .iter()
        .any(|s| !s.is_empty() && !valid_key(s))
    {
        return Err(Error::Invalid);
    }
    Ok(sqlx::query_as(
        "SELECT key,jsonb_typeof(value) AS kind,bytes,writer,updated_at,expires_at,revision
        FROM kv_entries WHERE tenant_id=$1 AND manual=$2 AND key>$3 AND key >= $4
        AND key < ($4 || chr(127)) AND (expires_at IS NULL OR expires_at>statement_timestamp())
        ORDER BY key LIMIT $5",
    )
    .bind(tenant)
    .bind(manual)
    .bind(after)
    .bind(prefix)
    .bind(limit.clamp(1, 101))
    .fetch_all(pool)
    .await?)
}

pub async fn get(pool: &PgPool, tenant: Uuid, manual: bool, key: &str) -> Result<Option<Entry>> {
    if !valid_key(key) {
        return Err(Error::Invalid);
    }
    Ok(sqlx::query_as(
        "SELECT key,jsonb_typeof(value) AS kind,bytes,writer,updated_at,expires_at,revision,value
        FROM kv_entries WHERE tenant_id=$1 AND manual=$2 AND key=$3
        AND (expires_at IS NULL OR expires_at>statement_timestamp())",
    )
    .bind(tenant)
    .bind(manual)
    .bind(key)
    .fetch_optional(pool)
    .await?)
}

pub async fn snapshot(
    pool: &PgPool,
    tenant: Uuid,
    manual: bool,
    keys: &BTreeSet<String>,
) -> Result<BTreeMap<String, Value>> {
    if keys.is_empty() {
        return Ok(BTreeMap::new());
    }
    if keys.len() > 32 || keys.iter().any(|k| !valid_key(k)) {
        return Err(Error::Invalid);
    }
    let rows: Vec<(String, Value)> = sqlx::query_as(
        "SELECT key,value FROM kv_entries WHERE tenant_id=$1
        AND manual=$2 AND key=ANY($3) AND (expires_at IS NULL OR expires_at>statement_timestamp())",
    )
    .bind(tenant)
    .bind(manual)
    .bind(keys.iter().collect::<Vec<_>>())
    .fetch_all(pool)
    .await?;
    let mut values: BTreeMap<_, _> = rows.into_iter().collect();
    for k in keys {
        values.entry(k.clone()).or_insert(Value::Null);
    }
    Ok(values)
}

pub async fn manage(
    pool: &PgPool,
    tenant: Uuid,
    manual: bool,
    request: KvRequest,
) -> Result<Value> {
    let mut tx = pool.begin().await?;
    let mut results = batch(&mut tx, tenant, manual, vec![request], "user").await?;
    tx.commit().await?;
    results.pop().ok_or(Error::Invalid)
}

/// Return one hit per input, without loading values or taking write locks.
pub(super) async fn exists(
    tx: &mut Tx<'_>,
    tenant: Uuid,
    manual: bool,
    keys: Vec<String>,
) -> Result<Value> {
    if keys.is_empty() || keys.len() > 100 || keys.iter().any(|key| !valid_key(key)) {
        return Err(Error::Invalid);
    }
    let distinct: BTreeSet<_> = keys.iter().collect();
    let found: Vec<String> = sqlx::query_scalar(
        "SELECT key FROM kv_entries WHERE tenant_id=$1 AND manual=$2 AND key=ANY($3)
         AND (expires_at IS NULL OR expires_at>statement_timestamp())",
    )
    .bind(tenant)
    .bind(manual)
    .bind(distinct.into_iter().collect::<Vec<_>>())
    .fetch_all(&mut **tx)
    .await?;
    let found: BTreeSet<_> = found.into_iter().collect();
    Ok(Value::Array(
        keys.iter()
            .map(|key| Value::Bool(found.contains(key)))
            .collect(),
    ))
}

pub(super) async fn batch(
    tx: &mut Tx<'_>,
    tenant: Uuid,
    manual: bool,
    requests: Vec<KvRequest>,
    writer: &str,
) -> Result<Vec<Value>> {
    if requests.is_empty() || requests.len() > 100 {
        return Err(Error::Invalid);
    }
    let read = requests[0].action == KvAction::Get;
    let mut keys = BTreeSet::new();
    for r in &requests {
        if !valid_key(&r.key)
            || (r.action == KvAction::Get) != read
            || (!keys.insert(&r.key) && !read)
        {
            return Err(Error::Invalid);
        }
    }
    if read {
        let rows:Vec<(String,Value)>=sqlx::query_as("SELECT key,jsonb_build_object('key',key,'found',true,'value',value,
            'revision',revision,'expiresAt',expires_at) FROM kv_entries WHERE tenant_id=$1 AND manual=$2
            AND key=ANY($3) AND (expires_at IS NULL OR expires_at>statement_timestamp())")
            .bind(tenant).bind(manual).bind(keys.into_iter().collect::<Vec<_>>()).fetch_all(&mut **tx).await?;
        let found: BTreeMap<_, _> = rows.into_iter().collect();
        return Ok(requests
            .iter()
            .map(|r| {
                found.get(&r.key).cloned().unwrap_or_else(||
            json!({"key":r.key,"found":false,"value":null,"revision":null,"expiresAt":null}))
            })
            .collect());
    }
    // One lock per tenant covers absent keys, both modes and the shared quota.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
        .bind(format!("kv:{tenant}"))
        .execute(&mut **tx)
        .await?;
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT statement_timestamp()")
        .fetch_one(&mut **tx)
        .await?;
    let mut results = Vec::with_capacity(requests.len());
    let mut created = false;
    for (index, r) in requests.into_iter().enumerate() {
        let old:Option<(Uuid,Option<DateTime<Utc>>)>=sqlx::query_as("SELECT revision,expires_at FROM kv_entries
            WHERE tenant_id=$1 AND manual=$2 AND key=$3 AND (expires_at IS NULL OR expires_at>$4) FOR UPDATE")
            .bind(tenant).bind(manual).bind(&r.key).bind(now).fetch_optional(&mut **tx).await?;
        let condition = match &r.action {
            KvAction::Set { condition, .. } | KvAction::Delete(condition) => condition,
            KvAction::Get => return Err(Error::Invalid),
        };
        let ok = match condition {
            Condition::Always => true,
            Condition::Absent => old.is_none(),
            Condition::Revision(v) => old.is_some_and(|(id, _)| id.to_string() == *v),
        };
        if !ok {
            return Err(Error::KvConflict(index + 1));
        }
        match r.action {
            KvAction::Set {
                value,
                ttl,
                preserve_expiry,
                ..
            } => {
                let bytes = size(&value)?;
                let expires = match (ttl, preserve_expiry) {
                    (None, true) => old.ok_or(Error::Invalid)?.1,
                    (None, false) => None,
                    (Some(s @ 1..=KV_MAX_TTL), false) => {
                        Some(now + chrono::Duration::seconds(i64::from(s)))
                    }
                    _ => return Err(Error::Invalid),
                };
                created |= old.is_none();
                let revision:Uuid=sqlx::query_scalar("INSERT INTO kv_entries(tenant_id,manual,key,value,bytes,writer,updated_at,expires_at)
                    VALUES($1,$2,$3,$4,$5,$6,$7,$8) ON CONFLICT(tenant_id,manual,key) DO UPDATE SET
                    value=excluded.value,bytes=excluded.bytes,writer=excluded.writer,updated_at=excluded.updated_at,
                    expires_at=excluded.expires_at,revision=excluded.revision RETURNING revision")
                    .bind(tenant).bind(manual).bind(&r.key).bind(value).bind(bytes).bind(writer).bind(now).bind(expires).fetch_one(&mut **tx).await?;
                results.push(json!({"key":r.key,"revision":revision,"expiresAt":expires}));
            }
            KvAction::Delete(_) => {
                sqlx::query("DELETE FROM kv_entries WHERE tenant_id=$1 AND manual=$2 AND key=$3")
                    .bind(tenant)
                    .bind(manual)
                    .bind(&r.key)
                    .execute(&mut **tx)
                    .await?;
                results.push(json!({"key":r.key,"deleted":old.is_some()}));
            }
            KvAction::Get => return Err(Error::Invalid),
        }
    }
    if created
        && sqlx::query_scalar::<_, bool>(
            "SELECT count(*)>10000 FROM kv_entries WHERE tenant_id=$1
        AND (expires_at IS NULL OR expires_at>$2)",
        )
        .bind(tenant)
        .bind(now)
        .fetch_one(&mut **tx)
        .await?
    {
        return Err(Error::Quota);
    }
    cleanup(tx, tenant).await?;
    Ok(results)
}

pub async fn cleanup(tx: &mut Tx<'_>, tenant: Uuid) -> Result<()> {
    sqlx::query("DELETE FROM kv_entries WHERE tenant_id=$1 AND expires_at<=statement_timestamp()
        AND (manual,key) IN (SELECT manual,key FROM kv_entries WHERE tenant_id=$1
        AND expires_at<=statement_timestamp() ORDER BY expires_at LIMIT 100 FOR UPDATE SKIP LOCKED)")
        .bind(tenant).execute(&mut **tx).await?;
    Ok(())
}
