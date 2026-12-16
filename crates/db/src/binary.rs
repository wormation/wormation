use bytes::Bytes;
use futures_util::{Stream, StreamExt, TryStreamExt, stream::BoxStream};

use crate::{PgPool, Result, Uuid};

pub const MAX_BYTES: i64 = 64 * 1024 * 1024;
pub type Staging = sqlx::Transaction<'static, sqlx::Postgres>;
const CHUNK_BYTES: usize = 256 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum WriteError {
    #[error("binary objects are limited to 64 MiB")]
    TooLarge,
    #[error("execution is no longer available")]
    RunGone,
    #[error("could not read binary source: {0}")]
    Source(String),
    #[error(transparent)]
    Store(#[from] sqlx::Error),
}

#[derive(serde::Serialize)]
pub struct Reference {
    pub id: Uuid,
    pub size: i64,
}

pub async fn write(
    pool: &PgPool,
    tenant: Uuid,
    run: Uuid,
    source: impl Stream<Item = std::result::Result<Bytes, String>>,
) -> std::result::Result<Reference, WriteError> {
    let mut tx = pool.begin().await?;
    let reference = write_in(&mut tx, tenant, run, source).await?;
    tx.commit().await?;
    Ok(reference)
}

/// Stage all parts of an incoming file or message in its caller's transaction.
pub async fn write_in(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    tenant: Uuid,
    run: Uuid,
    source: impl Stream<Item = std::result::Result<Bytes, String>>,
) -> std::result::Result<Reference, WriteError> {
    let id = Uuid::new_v4();
    let registered = sqlx::query(
        "INSERT INTO binary_objects (tenant_id, id, run_id, size)
         SELECT tenant_id, $3, id, 0 FROM runs WHERE tenant_id = $1 AND id = $2 AND status = 'running'",
    ).bind(tenant).bind(run).bind(id).execute(&mut **tx).await?;
    if registered.rows_affected() != 1 {
        return Err(WriteError::RunGone);
    }
    let mut size = 0i64;
    let mut sequence = 0i32;
    futures_util::pin_mut!(source);
    while let Some(bytes) = source.next().await {
        let bytes = bytes.map_err(WriteError::Source)?;
        size = size.saturating_add(i64::try_from(bytes.len()).unwrap_or(i64::MAX));
        if size > MAX_BYTES {
            return Err(WriteError::TooLarge);
        }
        for chunk in bytes.chunks(CHUNK_BYTES) {
            sqlx::query(
                "INSERT INTO binary_chunks (tenant_id, object_id, number, data) VALUES ($1, $2, $3, $4)",
            ).bind(tenant).bind(id).bind(sequence).bind(chunk).execute(&mut **tx).await?;
            sequence += 1;
        }
    }
    sqlx::query("UPDATE binary_objects SET size = $3 WHERE tenant_id = $1 AND id = $2")
        .bind(tenant)
        .bind(id)
        .bind(size)
        .execute(&mut **tx)
        .await?;
    Ok(Reference { id, size })
}

pub async fn size(pool: &PgPool, tenant: Uuid, id: Uuid) -> Result<Option<i64>> {
    Ok(
        sqlx::query_scalar("SELECT size FROM binary_objects WHERE tenant_id = $1 AND id = $2")
            .bind(tenant)
            .bind(id)
            .fetch_optional(pool)
            .await?,
    )
}

pub async fn size_in_run(pool: &PgPool, tenant: Uuid, run: Uuid, id: Uuid) -> Result<Option<i64>> {
    Ok(sqlx::query_scalar(
        "SELECT size FROM binary_objects WHERE tenant_id = $1 AND run_id = $2 AND id = $3",
    )
    .bind(tenant)
    .bind(run)
    .bind(id)
    .fetch_optional(pool)
    .await?)
}

pub fn chunks(pool: &PgPool, tenant: Uuid, object: Uuid) -> BoxStream<'_, Result<Bytes>> {
    chunks_in(pool, tenant, object)
}

pub fn chunks_in<'e>(
    db: impl sqlx::PgExecutor<'e> + 'e,
    tenant: Uuid,
    object: Uuid,
) -> BoxStream<'e, Result<Bytes>> {
    sqlx::query_scalar::<_, Vec<u8>>(
        "SELECT data FROM binary_chunks WHERE tenant_id = $1 AND object_id = $2 ORDER BY number",
    )
    .bind(tenant)
    .bind(object)
    .fetch(db)
    .map_ok(Bytes::from)
    .map_err(Into::into)
    .boxed()
}
