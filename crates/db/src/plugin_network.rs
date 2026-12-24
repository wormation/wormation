use crate::{PgPool, Result, Uuid};

#[derive(sqlx::FromRow, Debug)]
pub struct Rule {
    pub cidr: String,
    pub description: String,
    pub enabled: bool,
    pub revision: Uuid,
}

pub async fn list(pool: &PgPool, tenant: Uuid) -> Result<Vec<Rule>> {
    Ok(sqlx::query_as(
        "SELECT cidr, description, enabled, revision FROM tenant_network_allowlist
         WHERE tenant_id=$1 ORDER BY cidr",
    )
    .bind(tenant)
    .fetch_all(pool)
    .await?)
}

pub async fn enabled(pool: &PgPool, tenant: Uuid) -> Result<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT cidr FROM tenant_network_allowlist WHERE tenant_id=$1 AND enabled ORDER BY cidr",
    )
    .bind(tenant)
    .fetch_all(pool)
    .await?)
}

/// Recheck the installation's ordinary grants even when its registry is warm.
/// The private ranges themselves depend only on the tenant.
pub async fn for_node(
    pool: &PgPool,
    tenant: Uuid,
    installation: Uuid,
) -> Result<Option<(Vec<String>, Vec<String>)>> {
    Ok(sqlx::query_as(
        "SELECT approved_hosts, ARRAY(SELECT cidr FROM tenant_network_allowlist
            WHERE tenant_id=$1 AND enabled)
         FROM plugin_versions WHERE tenant_id=$1 AND installation=$2 AND enabled",
    )
    .bind(tenant)
    .bind(installation)
    .fetch_optional(pool)
    .await?)
}

/// Recheck the exact installation and its credential binding at request time.
/// A selection without a recipe needs either the package HTTP grant or the
/// separately granted HTTP alternative on this exact kind. Also covers the
/// active build of a development link.
pub async fn for_request(
    pool: &PgPool,
    tenant: Uuid,
    installation: Uuid,
    credential: Option<Uuid>,
    recipe: Option<&str>,
    alternative_kind: Option<&str>,
) -> Result<Option<(Vec<String>, Vec<String>)>> {
    Ok(sqlx::query_as(
        "SELECT approved_hosts, ARRAY(SELECT cidr FROM tenant_network_allowlist
            WHERE tenant_id=$1 AND enabled)
         FROM plugin_access WHERE tenant_id=$1 AND installation=$2
         AND ($3::uuid IS NULL OR
             ($4::text IS NULL AND
               (CASE WHEN $5::text IS NULL THEN allow_credential
                     ELSE $5=ANY(kinds) AND (operation_grants -> $5::text) ? 'http-alternative' END)
               AND EXISTS (SELECT FROM credentials WHERE tenant_id=$1 AND id=$3 AND type NOT LIKE 'plugin:%'))
             OR ($4=ANY(approved_types) AND EXISTS (
                 SELECT FROM active_plugin_credentials WHERE tenant_id=$1 AND id=$3 AND recipe=$4)))",
    )
    .bind(tenant)
    .bind(installation)
    .bind(credential)
    .bind(recipe)
    .bind(alternative_kind)
    .fetch_optional(pool)
    .await?)
}

/// Fence an outstanding call against cancellation, reclaim and reinstall.
/// When called inside the staging transaction, hold both rows through commit.
pub async fn active_invocation<'e>(
    pool: impl sqlx::PgExecutor<'e>,
    tenant: Uuid,
    installation: Uuid,
    claim: crate::queue::Claim,
    kind: &str,
    operation: Option<&str>,
) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM plugin_versions v JOIN runs r USING(tenant_id)
         WHERE v.tenant_id=$1 AND v.installation=$2 AND v.enabled
           AND r.id=$3 AND r.attempts=$4 AND r.status='running' AND NOT r.cancel_requested
           AND $5=ANY(v.kinds) AND ($6::text IS NULL OR
             (jsonb_typeof(v.operation_grants -> $5::text)='array'
              AND (v.operation_grants -> $5::text) ? $6
              AND ($6 NOT IN ('binary-upload-form-data','binary-upload-raw') OR
                   (v.operation_grants -> $5::text) ? 'binary-upload')))
           FOR SHARE OF r,v)",
    )
    .bind(tenant)
    .bind(installation)
    .bind(claim.id)
    .bind(claim.attempt)
    .bind(kind)
    .bind(operation)
    .fetch_one(pool)
    .await?)
}

pub enum Change {
    Saved(Rule),
    Conflict,
    Full,
}

/// Serialize edits per tenant to enforce the enabled range limit. Revisions
/// change on every write, so stale forms cannot recreate a deleted entry.
pub async fn change(
    pool: &PgPool,
    tenant: Uuid,
    actor: Uuid,
    revision: Option<Uuid>,
    input: Option<&Rule>,
) -> Result<Change> {
    let mut tx = pool.begin().await?;
    if sqlx::query_scalar::<_, Uuid>("SELECT id FROM tenants WHERE id=$1 FOR UPDATE")
        .bind(tenant)
        .fetch_optional(&mut *tx)
        .await?
        .is_none()
    {
        return Ok(Change::Conflict);
    }
    if input.is_some_and(|r| r.enabled)
        && sqlx::query_scalar::<_, bool>(
            "SELECT count(*) >= 32 FROM tenant_network_allowlist
         WHERE tenant_id=$1 AND enabled AND revision IS DISTINCT FROM $2",
        )
        .bind(tenant)
        .bind(revision)
        .fetch_one(&mut *tx)
        .await?
    {
        return Ok(Change::Full);
    }
    let row: Option<Rule> = match (revision, input) {
        (None, Some(rule)) => sqlx::query_as(
            "INSERT INTO tenant_network_allowlist(tenant_id,cidr,description,enabled)
             VALUES($1,$2,$3,$4) ON CONFLICT DO NOTHING
             RETURNING cidr,description,enabled,revision")
            .bind(tenant).bind(&rule.cidr).bind(&rule.description).bind(rule.enabled)
            .fetch_optional(&mut *tx).await?,
        (Some(old), Some(rule)) => sqlx::query_as(
            "UPDATE tenant_network_allowlist SET cidr=$3,description=$4,enabled=$5,revision=gen_random_uuid()
             WHERE tenant_id=$1 AND revision=$2
             RETURNING cidr,description,enabled,revision")
            .bind(tenant).bind(old).bind(&rule.cidr).bind(&rule.description).bind(rule.enabled)
            .fetch_optional(&mut *tx).await?,
        (Some(old), None) => sqlx::query_as(
            "DELETE FROM tenant_network_allowlist WHERE tenant_id=$1 AND revision=$2
             RETURNING cidr,description,enabled,revision")
            .bind(tenant).bind(old).fetch_optional(&mut *tx).await?,
        (None,None) => None,
    };
    let Some(row) = row else {
        return Ok(Change::Conflict);
    };
    let action = match (input, revision) {
        (None, _) => "plugin.network.delete",
        (_, None) => "plugin.network.create",
        _ => "plugin.network.update",
    };
    crate::team::audit(
        &mut *tx,
        tenant,
        Some(actor),
        action,
        Some(row.revision),
        &serde_json::json!({"enabled":row.enabled,"previous":revision}),
    )
    .await?;
    tx.commit().await?;
    Ok(Change::Saved(row))
}
