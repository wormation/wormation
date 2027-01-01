use crate::{Error, Result};
use wormation_db::{PgPool, Uuid, kv as store, workflow_variables::Error as DbError};
use wormation_engine::state::{Condition, KvAction, KvRequest};

fn error(e: DbError) -> Error {
    match e {
        DbError::KvConflict(_) => {
            Error::Conflict("Key already exists or changed. Reload and try again.")
        }
        DbError::Invalid => Error::Invalid("Invalid key, JSON value or expiry".into()),
        DbError::Storage(_) => Error::Invalid("KV storage unavailable".into()),
        _ => Error::Invalid(e.to_string()),
    }
}

pub async fn list(
    pool: &PgPool,
    tenant: Uuid,
    live: bool,
    prefix: &str,
    after: &str,
    limit: u32,
) -> Result<(Vec<store::Metadata>, Option<String>)> {
    let limit = if limit == 0 { 50 } else { limit.min(100) } as usize;
    let mut entries = store::list(pool, tenant, !live, prefix, after, limit as i64 + 1)
        .await
        .map_err(error)?;
    let next = if entries.len() > limit {
        entries.pop();
        entries.last().map(|r| r.key.clone())
    } else {
        None
    };
    Ok((entries, next))
}

pub async fn get(pool: &PgPool, tenant: Uuid, live: bool, key: &str) -> Result<store::Entry> {
    store::get(pool, tenant, !live, key)
        .await
        .map_err(error)?
        .ok_or(Error::NotFound("key"))
}

pub struct Write {
    pub key: String,
    pub value_json: String,
    pub revision: String,
    pub ttl_seconds: Option<u32>,
    pub preserve_expiry: bool,
}
pub async fn set(pool: &PgPool, tenant: Uuid, live: bool, input: Write) -> Result<String> {
    let value = serde_json::from_str(&input.value_json)
        .map_err(|_| Error::Invalid("Enter valid JSON".into()))?;
    let condition = if input.revision.is_empty() {
        Condition::Absent
    } else {
        Condition::Revision(input.revision)
    };
    let action = KvAction::Set {
        value,
        condition,
        ttl: input.ttl_seconds,
        preserve_expiry: input.preserve_expiry,
    };
    let result = store::manage(
        pool,
        tenant,
        !live,
        KvRequest {
            key: input.key,
            action,
        },
    )
    .await
    .map_err(error)?;
    Ok(result["revision"]
        .as_str()
        .expect("Set returns a revision")
        .into())
}
pub async fn delete(
    pool: &PgPool,
    tenant: Uuid,
    live: bool,
    key: String,
    revision: String,
) -> Result<()> {
    if revision.is_empty() {
        return Err(Error::Invalid("Supply the current revision".into()));
    }
    store::manage(
        pool,
        tenant,
        !live,
        KvRequest {
            key,
            action: KvAction::Delete(Condition::Revision(revision)),
        },
    )
    .await
    .map_err(error)?;
    Ok(())
}
