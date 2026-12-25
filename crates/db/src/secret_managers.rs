//! The database stores only approved IDs in parent records. New paths are
//! materialized in the same transaction as the credential or OAuth app.
use crate::{DbError, PgPool, Result, Uuid};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{Postgres, Transaction, types::Json};
use std::collections::BTreeMap;
use wormation_credentials::SealedFields;

#[derive(sqlx::FromRow)]
pub struct Manager {
    pub id: Uuid,
    pub name: String,
    pub provider: String,
    pub origin: String,
    pub mount: String,
    pub auth_mount: String,
    pub revision: i32,
    pub checked_at: Option<DateTime<Utc>>,
    pub result: Option<String>,
}
#[derive(sqlx::FromRow)]
pub struct Connection {
    #[sqlx(flatten)]
    pub config: Manager,
    pub key_id: String,
    pub sealed_fields: Json<SealedFields>,
}
#[derive(sqlx::FromRow)]
pub struct Reference {
    pub id: Uuid,
    pub manager_id: Uuid,
    pub path: Option<String>,
    pub field_key: Option<String>,
    pub connect_locator: Option<Json<ConnectLocator>>,
    pub label: String,
    pub usage: Vec<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectLocator {
    pub vault_id: String,
    pub item_id: String,
    pub field_id: String,
}

impl ConnectLocator {
    pub fn valid(&self) -> bool {
        let uuid = |s: &str| {
            s.len() == 26
                && s.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        };
        uuid(&self.vault_id)
            && uuid(&self.item_id)
            && (1..=200).contains(&self.field_id.len())
            && self
                .field_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Binding {
    Approved(Uuid),
    Connect {
        manager_id: Uuid,
        connect: ConnectLocator,
        label: String,
    },
    Draft {
        manager_id: Uuid,
        path: String,
        key: String,
        label: String,
    },
}
pub type Bindings = BTreeMap<String, Binding>;
pub type Approved = BTreeMap<String, Uuid>;

pub async fn list(pool: &PgPool, tenant: Uuid) -> Result<Vec<Manager>> {
    Ok(sqlx::query_as(
        "SELECT id, name, provider, origin, mount, auth_mount, revision, checked_at, result
         FROM secret_managers WHERE tenant_id = $1 ORDER BY lower(name)",
    )
    .bind(tenant)
    .fetch_all(pool)
    .await?)
}

pub async fn references(pool: &PgPool, tenant: Uuid) -> Result<Vec<Reference>> {
    Ok(sqlx::query_as("WITH consumers AS (
    SELECT name,managed_fields FROM credentials WHERE tenant_id=$1 AND managed_fields <> '{}'
    UNION ALL SELECT 'OAuth app: '||name,managed_fields FROM oauth_apps WHERE tenant_id=$1 AND managed_fields <> '{}'
 ), uses AS (SELECT name, value FROM consumers, jsonb_each_text(managed_fields))
 SELECT r.*, ARRAY(SELECT DISTINCT name FROM uses WHERE value=r.id::text ORDER BY name) AS usage
 FROM secret_references r WHERE tenant_id=$1 ORDER BY lower(label)").bind(tenant).fetch_all(pool).await?)
}

pub async fn get(pool: &PgPool, tenant: Uuid, id: Uuid) -> Result<Option<Connection>> {
    Ok(
        sqlx::query_as("SELECT * FROM secret_managers WHERE tenant_id=$1 AND id=$2")
            .bind(tenant)
            .bind(id)
            .fetch_optional(pool)
            .await?,
    )
}

pub async fn save(pool: &PgPool, tenant: Uuid, c: &Connection) -> Result<Option<Manager>> {
    let m = &c.config;
    let sql = if m.revision == 0 {
        "INSERT INTO secret_managers(tenant_id,id,name,provider,origin,mount,auth_mount,key_id,sealed_fields,revision)
 VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10::int+1) ON CONFLICT DO NOTHING RETURNING *"
    } else {
        "UPDATE secret_managers SET name=$3,provider=$4,origin=$5,mount=$6,auth_mount=$7,key_id=$8,sealed_fields=$9,
 revision=revision+1,checked_at=NULL,result=NULL WHERE tenant_id=$1 AND id=$2 AND provider=$4 AND revision=$10 RETURNING *"
    };
    Ok(sqlx::query_as(sql)
        .bind(tenant)
        .bind(m.id)
        .bind(&m.name)
        .bind(&m.provider)
        .bind(&m.origin)
        .bind(&m.mount)
        .bind(&m.auth_mount)
        .bind(&c.key_id)
        .bind(&c.sealed_fields)
        .bind(m.revision)
        .fetch_optional(pool)
        .await?)
}

pub async fn record(pool: &PgPool, tenant: Uuid, m: &Manager, result: &str) -> Result<()> {
    sqlx::query(
        "UPDATE secret_managers SET checked_at = now(), result = $4
           WHERE tenant_id = $1 AND id = $2 AND revision = $3",
    )
    .bind(tenant)
    .bind(m.id)
    .bind(m.revision)
    .bind(result)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn delete(
    pool: &PgPool,
    tenant: Uuid,
    id: Uuid,
    revision: i32,
    reference: bool,
) -> Result<bool> {
    let mut tx = pool.begin().await?;
    let count = if reference {
        // Serialize with bind() and take a fresh snapshot after waiting for writers.
        sqlx::query("SELECT id FROM secret_references WHERE tenant_id=$1 AND id=$2 FOR UPDATE")
            .bind(tenant)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM secret_references WHERE tenant_id=$1 AND id=$2 AND NOT EXISTS (
 SELECT 1 FROM credentials, jsonb_each_text(managed_fields) WHERE tenant_id=$1 AND value=$2::uuid::text
 UNION ALL SELECT 1 FROM oauth_apps, jsonb_each_text(managed_fields) WHERE tenant_id=$1 AND value=$2::uuid::text)").bind(tenant).bind(id).execute(&mut *tx).await?
    } else {
        sqlx::query(
            "DELETE FROM secret_managers WHERE tenant_id=$1 AND id=$2 AND revision=$3
                AND NOT EXISTS (SELECT 1 FROM secret_references WHERE tenant_id=$1 AND manager_id=$2)",
        ).bind(tenant).bind(id).bind(revision).execute(&mut *tx).await?
    };
    tx.commit().await?;
    Ok(count.rows_affected() == 1)
}

pub async fn lookup(pool: &PgPool, tenant: Uuid, id: Uuid) -> Result<Reference> {
    sqlx::query_as(
        "SELECT *, ARRAY[]::text[] AS usage FROM secret_references WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant)
    .bind(id)
    .fetch_optional(pool)
    .await?
    .ok_or(DbError::InvalidCredentialReference)
}
/// Read-only check for draft edits. Do not fetch a manager's sealed login
/// or publish a reference until the credential is saved.
pub async fn valid_bindings(pool: &PgPool, tenant: Uuid, fields: &Bindings) -> Result<bool> {
    for binding in fields.values() {
        let (id, kind) = match binding {
            Binding::Approved(id) => (id, "approved"),
            Binding::Connect { manager_id, .. } => (manager_id, "connect"),
            Binding::Draft { manager_id, .. } => (manager_id, "kv"),
        };
        let valid: bool = sqlx::query_scalar(
            "SELECT CASE WHEN $3='approved' THEN EXISTS(
                 SELECT FROM secret_references WHERE tenant_id=$1 AND id=$2)
             ELSE EXISTS(SELECT FROM secret_managers WHERE tenant_id=$1 AND id=$2 AND
                 (($3='connect' AND provider='onepassword') OR ($3='kv' AND provider IN ('openbao','vault'))))
             END",
        ).bind(tenant).bind(id).bind(kind).fetch_one(pool).await?;
        if !valid {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(crate) async fn bind(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    fields: &Bindings,
) -> Result<Approved> {
    let mut out = Approved::new();
    for (field, binding) in fields {
        let id: Uuid = match binding {
            Binding::Approved(id) => {
                sqlx::query_scalar(
                    "SELECT id FROM secret_references WHERE tenant_id=$1 AND id=$2 FOR KEY SHARE",
                )
                .bind(tenant)
                .bind(id)
                .fetch_optional(&mut **tx)
                .await?
            }
            Binding::Connect { manager_id, connect, label } => {
                if !connect.valid() {
                    return Err(DbError::InvalidCredentialReference);
                }
                sqlx::query_scalar(
                    "INSERT INTO secret_references AS r(tenant_id,id,manager_id,connect_locator,label)
                     SELECT tenant_id,$2,id,$4,$5 FROM secret_managers WHERE tenant_id=$1 AND id=$3 AND provider='onepassword'
                     ON CONFLICT (tenant_id,manager_id,connect_locator) DO UPDATE SET label=r.label RETURNING id",
                ).bind(tenant).bind(Uuid::new_v4()).bind(manager_id).bind(Json(connect)).bind(label)
                    .fetch_optional(&mut **tx).await?
            }
            Binding::Draft {
                manager_id,
                path,
                key,
                label,
            } => sqlx::query_scalar(
                "INSERT INTO secret_references AS r(tenant_id,id,manager_id,path,field_key,label)
 SELECT tenant_id,$2,id,$4,$5,$6 FROM secret_managers WHERE tenant_id=$1 AND id=$3 AND provider IN ('openbao','vault')
 ON CONFLICT (tenant_id,manager_id,path,field_key) DO UPDATE SET label=r.label RETURNING id",
            )
            .bind(tenant)
            .bind(Uuid::new_v4())
            .bind(manager_id)
            .bind(path)
            .bind(key)
            .bind(label)
            .fetch_optional(&mut **tx)
            .await?,
        }
        .ok_or(DbError::InvalidCredentialReference)?;
        out.insert(field.clone(), id);
    }
    Ok(out)
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Probe {
    pub id: Uuid,
    pub provider: Option<String>,
    pub connect: Option<ConnectLocator>,
    pub origin: String,
    pub mount: String,
    pub auth_mount: String,
    pub path: String,
    pub key: String,
}
