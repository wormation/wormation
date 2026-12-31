//! Published map inputs. Keep execution data, draft bodies and sealed fields out of this read.
use crate::{Result, Uuid};
use serde_json::Value;
use sqlx::{PgExecutor, types::Json};
use wormation_credentials::PublicMeta;

#[derive(sqlx::FromRow)]
pub struct Published {
    pub id: Uuid,
    pub name: String,
    pub version: i64,
    pub draft_version: i64,
    pub active: bool,
    // Decode separately so an unsupported definition only affects its own graph.
    pub definition: Value,
    pub settings: Value,
}

pub async fn page(
    db: impl PgExecutor<'_>,
    tenant: Uuid,
    flow: Option<Uuid>,
    start: Option<Uuid>,
    active_only: bool,
    limit: i64,
) -> Result<Vec<Published>> {
    Ok(sqlx::query_as(
        "SELECT f.id, v.name, v.version, f.draft_version, f.enabled AS active,
                v.definition, v.settings
           FROM flows f JOIN flow_versions v
             ON v.tenant_id=$1 AND v.flow_id=f.id AND v.version=f.published_version
          WHERE f.tenant_id=$1 AND f.archive_id IS NULL AND f.package_name IS NULL
            AND ($2::uuid IS NULL OR f.id=$2) AND ($3::uuid IS NULL OR f.id >= $3)
            AND (NOT $4 OR f.enabled)
          ORDER BY f.id LIMIT $5",
    )
    .bind(tenant)
    .bind(flow)
    .bind(start)
    .bind(active_only)
    .bind(limit)
    .fetch_all(db)
    .await?)
}

/// Public connection fields only. Sealed values stay in the database.
#[derive(sqlx::FromRow)]
pub struct Connection {
    pub id: Uuid,
    pub name: String,
    pub kind: String,
    pub public_meta: Json<PublicMeta>,
}

pub async fn connections(
    db: impl PgExecutor<'_>,
    tenant: Uuid,
    ids: &[Uuid],
) -> Result<Vec<Connection>> {
    Ok(sqlx::query_as(
        "SELECT id, name, type AS kind, public_meta FROM credentials
          WHERE tenant_id=$1 AND id=ANY($2)",
    )
    .bind(tenant)
    .bind(ids)
    .fetch_all(db)
    .await?)
}

pub async fn tables(
    db: impl PgExecutor<'_>,
    tenant: Uuid,
    ids: &[Uuid],
) -> Result<Vec<(Uuid, String)>> {
    Ok(
        sqlx::query_as("SELECT id, name FROM internal_tables WHERE tenant_id=$1 AND id=ANY($2)")
            .bind(tenant)
            .bind(ids)
            .fetch_all(db)
            .await?,
    )
}

#[derive(sqlx::FromRow)]
pub struct Plugin {
    pub kind: String,
    pub package: String,
    pub callback: bool,
    pub enabled: bool,
}

/// Exact installed pins and active development exports. No components or recipes leave the DB.
pub async fn plugins(
    db: impl PgExecutor<'_>,
    tenant: Uuid,
    kinds: &[String],
) -> Result<Vec<Plugin>> {
    Ok(sqlx::query_as(
        "SELECT k.kind, p.package, coalesce(p.callback_triggers ? k.kind,false) AS callback,
                p.enabled
           FROM plugin_versions p CROSS JOIN LATERAL unnest(p.kinds) k(kind)
          WHERE p.tenant_id=$1 AND k.kind=ANY($2)
          UNION ALL
         SELECT k.kind, p.package, coalesce(p.callback_triggers ? k.kind,false),
                d.installation IS NOT NULL
           FROM plugin_dev_links p
           LEFT JOIN enabled_dev_plugins d ON d.tenant_id=$1 AND d.installation=p.installation
           CROSS JOIN LATERAL unnest(p.kinds) k(kind)
          WHERE p.tenant_id=$1 AND k.kind=ANY($2)",
    )
    .bind(tenant)
    .bind(kinds)
    .fetch_all(db)
    .await?)
}

pub struct PluginUse<'a> {
    pub node: &'a str,
    pub kind: &'a str,
    pub export: &'a str,
    pub credential: Uuid,
}

/// A credential can be shared across versions and providers. Only group
/// connections bound to this exact export. The last column is set for a recipe
/// with a fixed origin, where the credential identifies an account of that
/// service. An HTTP auth override has no binding and stays out.
pub async fn plugin_connections(
    db: impl PgExecutor<'_>,
    tenant: Uuid,
    uses: &[PluginUse<'_>],
) -> Result<Vec<(String, Uuid, Option<String>)>> {
    Ok(sqlx::query_as(
        "SELECT u.node, u.credential, p.credential_recipes->a.recipe->'definition'->>'origin'
           FROM unnest($2::text[], $3::text[], $4::text[], $5::uuid[]) u(node, kind, export, credential)
           JOIN active_plugin_credentials a ON a.tenant_id=$1 AND a.id=u.credential
           JOIN plugin_access p ON p.tenant_id=$1 AND p.installation=a.installation
            AND u.kind=ANY(p.kinds)
          WHERE EXISTS (SELECT FROM jsonb_array_elements(p.credential_recipes->a.recipe->'bindings') b
                         WHERE b->'kinds' ? u.export)",
    )
    .bind(tenant)
    .bind(uses.iter().map(|u| u.node).collect::<Vec<_>>())
    .bind(uses.iter().map(|u| u.kind).collect::<Vec<_>>())
    .bind(uses.iter().map(|u| u.export).collect::<Vec<_>>())
    .bind(uses.iter().map(|u| u.credential).collect::<Vec<_>>())
    .fetch_all(db)
    .await?)
}
