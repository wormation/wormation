//! Tenant-scoped protected HTTP approvals. Only public receipt fields and
//! references cross this boundary. Secret writes arrive already sealed.
use crate::{DbError, PgPool, Result, Uuid, plugin_network, plugins_dev, queue::Claim};
use serde_json::Value;
use sqlx::{Postgres, Transaction, types::Json};
use wormation_credentials::{PublicMeta, SealedFields};

#[derive(Clone, sqlx::FromRow)]
pub struct Binding {
    pub id: Uuid,
    pub installation: Uuid,
    pub kind: String,
    pub action: String,
    pub target: Value,
    pub auth: Uuid,
    pub source: Option<Uuid>,
    pub destination: Option<Uuid>,
    pub state: String,
}

pub async fn list(pool: &PgPool, tenant: Uuid, installation: Uuid) -> Result<Vec<Binding>> {
    Ok(sqlx::query_as(
        "SELECT id,installation,kind,action,target,auth,source,destination,state
         FROM plugin_http_bindings WHERE tenant_id=$1 AND installation=$2 AND state <> 'retired'
         ORDER BY kind,id",
    )
    .bind(tenant)
    .bind(installation)
    .fetch_all(pool)
    .await?)
}

pub async fn permits(pool: &PgPool, tenant: Uuid, binding: Uuid, credential: Uuid) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM plugin_http_bindings b
          WHERE tenant_id=$1 AND id=$2 AND state='ready' AND ($3 IN (auth,source) OR
            (b.action='userVerifyGPGKey' AND b.target->>'challenge'=$3::uuid::text AND EXISTS (
               SELECT FROM plugin_http_bindings i WHERE i.tenant_id=b.tenant_id AND i.auth=b.auth
               AND i.destination=$3 AND i.action='getVerificationToken' AND i.state='filled'
               AND i.target->>'name'=b.target->>'name' AND i.installation=b.installation))))",
    )
    .bind(tenant)
    .bind(binding)
    .bind(credential)
    .fetch_one(pool)
    .await?)
}

async fn audit(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    id: Uuid,
    actor: Option<Uuid>,
    outcome: &str,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO plugin_http_audit(tenant_id,binding,actor,action,outcome)
        SELECT tenant_id,id,coalesce($3,actor),action,$4 FROM plugin_http_bindings
        WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant)
    .bind(id)
    .bind(actor)
    .bind(outcome)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub struct Approval<'a> {
    pub operations: &'a [String],
    pub issuers: &'a [&'a str],
    pub endpoint: Option<&'a str>,
    pub binding: &'a Binding,
    pub auth_type: &'a str,
    pub auth_public: &'a PublicMeta,
    pub destination: Option<(&'a str, &'a PublicMeta)>,
    pub host: &'a str,
}

pub async fn approve(
    pool: &PgPool,
    tenant: Uuid,
    actor: Uuid,
    approval: Approval<'_>,
) -> Result<()> {
    let b = approval.binding;
    let mut tx = pool.begin().await?;
    // The view cannot be locked. Lock whichever row owns this installation.
    for lock in [
        "SELECT FROM plugin_versions WHERE tenant_id=$1 AND installation=$2 FOR UPDATE",
        "SELECT FROM plugin_dev_links WHERE tenant_id=$1 AND installation=$2 FOR UPDATE",
    ] {
        sqlx::query(lock)
            .bind(tenant)
            .bind(b.installation)
            .execute(&mut *tx)
            .await?;
    }
    let digest: Vec<u8> = sqlx::query_scalar(
        "SELECT digest FROM plugin_access WHERE tenant_id=$1 AND installation=$2
         AND allow_credential AND $3=ANY(kinds) AND $4=ANY(approved_hosts)
         AND cardinality($5::text[]) > 0 AND operation_grants->$3::text ?& $5
         AND ($6::text IS NULL OR $6=ANY(approved_hosts))",
    )
    .bind(tenant)
    .bind(b.installation)
    .bind(&b.kind)
    .bind(approval.host)
    .bind(approval.operations)
    .bind(approval.endpoint)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(DbError::InvalidCredentialReference)?;
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM plugin_http_bindings
        WHERE tenant_id=$1 AND installation=$2 AND state <> 'retired'",
    )
    .bind(tenant)
    .bind(b.installation)
    .fetch_one(&mut *tx)
    .await?;
    if count >= 128 || b.destination.is_some() != approval.destination.is_some() {
        return Err(DbError::InvalidCredentialReference);
    }
    if b.action == "userVerifyGPGKey" {
        sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM plugin_http_bindings
            WHERE tenant_id=$1 AND installation=$2 AND auth=$3 AND destination::text=$4
            AND action='getVerificationToken' AND state='filled' AND target->>'name'=$5 FOR SHARE",
        )
        .bind(tenant)
        .bind(b.installation)
        .bind(b.auth)
        .bind(b.target["challenge"].as_str())
        .bind(b.target["name"].as_str())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(DbError::InvalidCredentialReference)?;
    }
    // Never silently take an ordinary credential away from existing workflows.
    let auth = sqlx::query("UPDATE credentials SET protected_only=true
        WHERE tenant_id=$1 AND id=$2 AND type=$3 AND public_meta=$4
        AND (protected_only OR NOT EXISTS (SELECT FROM flow_credentials WHERE tenant_id=$1 AND credential_id=$2))
        AND NOT EXISTS (SELECT FROM plugin_http_bindings WHERE tenant_id=$1 AND destination=$2
                          AND (state <> 'filled' OR ($5 <> 'verifyToken' AND NOT action=ANY($6))))
        AND (cardinality($6::text[])=0 OR EXISTS (SELECT FROM plugin_http_bindings WHERE tenant_id=$1
            AND destination=$2 AND state='filled' AND action=ANY($6)))")
        .bind(tenant).bind(b.auth).bind(approval.auth_type).bind(Json(approval.auth_public)).bind(&b.action)
        .bind(approval.issuers)
        .execute(&mut *tx).await?;
    if auth.rows_affected() != 1 {
        return Err(DbError::InvalidCredentialReference);
    }
    if let Some(source) = b.source {
        sqlx::query_scalar::<_, Uuid>("SELECT id FROM credentials WHERE tenant_id=$1 AND id=$2 AND type='protectedValue' FOR SHARE")
            .bind(tenant).bind(source).fetch_optional(&mut *tx).await?.ok_or(DbError::InvalidCredentialReference)?;
    }
    if let Some((kind, public)) = approval.destination {
        sqlx::query("INSERT INTO credentials(tenant_id,id,name,type,public_meta,sealed_fields,key_id,created_by,protected_only)
            VALUES($1,$2,$3,$4,$5,'{}','',$6,true)")
            .bind(tenant).bind(b.destination).bind(format!("Protected {} {}",b.action,b.id))
            .bind(kind).bind(Json(public)).bind(actor).execute(&mut *tx).await?;
    }
    sqlx::query("INSERT INTO plugin_http_bindings(tenant_id,id,installation,digest,kind,action,target,auth,source,destination,actor)
        VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)")
        .bind(tenant).bind(b.id).bind(b.installation).bind(digest).bind(&b.kind).bind(&b.action)
        .bind(&b.target).bind(b.auth).bind(b.source).bind(b.destination).bind(actor).execute(&mut *tx).await?;
    audit(&mut tx, tenant, b.id, None, "approved").await?;
    tx.commit().await?;
    Ok(())
}

/// Never put a previously issued or uncertain slot back into circulation.
pub async fn retire(
    pool: &PgPool,
    tenant: Uuid,
    actor: Uuid,
    id: Uuid,
    reconciled: bool,
) -> Result<bool> {
    let mut tx = pool.begin().await?;
    let changed=sqlx::query("UPDATE plugin_http_bindings SET state='retired'
        WHERE tenant_id=$1 AND id=$2 AND state <> 'retired'
          AND (state <> 'uncertain' OR ($3 AND NOT EXISTS (
            SELECT FROM plugin_http_dispatches d JOIN runs r ON r.tenant_id=d.tenant_id AND r.id=d.run_id
            WHERE d.tenant_id=$1 AND d.binding=$2 AND d.receipt IS NULL AND r.status='running')))")
        .bind(tenant).bind(id).bind(reconciled).execute(&mut *tx).await?;
    if changed.rows_affected() != 1 {
        return Ok(false);
    }
    audit(
        &mut tx,
        tenant,
        id,
        Some(actor),
        if reconciled { "reconciled" } else { "retired" },
    )
    .await?;
    tx.commit().await?;
    Ok(true)
}

pub struct Dispatch<'a> {
    /// Revision and digest of a development build.
    pub dev: Option<(Uuid, [u8; 32])>,
    pub operations: &'a [String],
    pub endpoint: Option<&'a str>,
    pub host: &'a str,
    pub tenant: Uuid,
    pub binding: &'a Binding,
    pub claim: Claim,
    pub node: &'a str,
    pub item: i32,
    pub source_revision: Option<chrono::DateTime<chrono::Utc>>,
}

impl Dispatch<'_> {
    async fn fence(&self, tx: &mut Transaction<'_, Postgres>) -> Result<()> {
        let b = self.binding;
        if self.operations.is_empty() {
            return Err(DbError::InvalidCredentialReference);
        }
        if self.dev.is_some() {
            plugins_dev::hold(tx, self.tenant, b.installation, self.claim.id).await?;
        }
        for operation in self.operations {
            if let Some((revision, digest)) = &self.dev {
                let authority = plugins_dev::authority(
                    &mut **tx,
                    self.tenant,
                    b.installation,
                    (*revision, digest),
                    self.claim,
                    &b.kind,
                    Some(operation),
                )
                .await?;
                if authority != plugins_dev::Authority::Active {
                    return Err(DbError::InvalidCredentialReference);
                }
            } else if !plugin_network::active_invocation(
                &mut **tx,
                self.tenant,
                b.installation,
                self.claim,
                &b.kind,
                Some(operation),
            )
            .await?
            {
                return Err(DbError::InvalidCredentialReference);
            }
        }
        sqlx::query_scalar::<_,Uuid>("SELECT b.id FROM plugin_http_bindings b JOIN plugin_access v
            ON v.tenant_id=b.tenant_id AND v.installation=b.installation AND (v.dev OR v.digest=b.digest)
            JOIN credentials a ON a.tenant_id=b.tenant_id AND a.id=b.auth
            WHERE b.tenant_id=$1 AND b.id=$2 AND b.kind=$3 AND b.installation=$4 AND v.allow_credential
            AND b.action=$5 AND b.target=$6 AND b.auth=$7 AND a.protected_only
            AND b.source IS NOT DISTINCT FROM $8 AND b.destination IS NOT DISTINCT FROM $9
             AND $10=ANY(v.approved_hosts)
             AND ($11::text IS NULL OR $11=ANY(v.approved_hosts))
             AND NOT EXISTS (SELECT FROM plugin_http_bindings issuer WHERE issuer.tenant_id=b.tenant_id
                 AND issuer.destination=b.auth AND issuer.state <> 'filled')
             AND (b.action <> 'userVerifyGPGKey' OR EXISTS (
                SELECT FROM plugin_http_bindings i WHERE i.tenant_id=b.tenant_id AND i.auth=b.auth
                AND i.destination::text=b.target->>'challenge' AND i.action='getVerificationToken'
                AND i.state='filled' AND i.target->>'name'=b.target->>'name' AND i.installation=b.installation))
             AND (b.action <> 'getActionsRun' OR a.created_at > clock_timestamp()-interval '15 minutes')
            FOR UPDATE OF b")
            .bind(self.tenant).bind(b.id).bind(&b.kind).bind(b.installation).bind(&b.action).bind(&b.target)
            .bind(b.auth).bind(b.source).bind(b.destination).bind(self.host).bind(self.endpoint)
            .fetch_optional(&mut **tx).await?.ok_or(DbError::InvalidCredentialReference)?;
        Ok(())
    }

    /// Idempotent projections never reserve a destination or leave a write
    /// in doubt. Check the same claim, binding and grants on both sides.
    pub async fn check_read(&self, pool: &PgPool, completed: bool) -> Result<()> {
        let mut tx = pool.begin().await?;
        self.fence(&mut tx).await?;
        let b = self.binding;
        sqlx::query_scalar::<_,Uuid>("SELECT id FROM plugin_http_bindings
            WHERE tenant_id=$1 AND id=$2 AND state='ready' AND source IS NULL AND destination IS NULL")
            .bind(self.tenant).bind(b.id).fetch_optional(&mut *tx).await?.ok_or(DbError::InvalidCredentialReference)?;
        audit(
            &mut tx,
            self.tenant,
            b.id,
            None,
            if completed { "projected" } else { "reading" },
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Reserve and record intent in one transaction after all local checks.
    /// An error before commit rolls back both; after commit a missing receipt
    /// means uncertain, including when a worker disappears without cleanup.
    pub async fn begin(&self, pool: &PgPool) -> Result<()> {
        let mut tx = pool.begin().await?;
        self.fence(&mut tx).await?;
        let b = self.binding;
        if let Some(source) = b.source {
            sqlx::query_scalar::<_, Uuid>(
                "SELECT id FROM credentials WHERE tenant_id=$1 AND id=$2
                AND type='protectedValue' AND updated_at=$3 FOR SHARE",
            )
            .bind(self.tenant)
            .bind(source)
            .bind(self.source_revision)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(DbError::InvalidCredentialReference)?;
        }
        let changed=sqlx::query("UPDATE plugin_http_bindings b SET state='uncertain'
            WHERE tenant_id=$1 AND id=$2 AND state='ready' AND (destination IS NULL OR EXISTS(
              SELECT FROM credentials WHERE tenant_id=$1 AND id=b.destination AND protected_only AND sealed_fields='{}'
              AND managed_fields='{}' AND external_fields='{}' FOR UPDATE))")
            .bind(self.tenant).bind(b.id).execute(&mut *tx).await?;
        if changed.rows_affected() != 1 {
            return Err(DbError::InvalidCredentialReference);
        }
        let inserted = sqlx::query(
            "INSERT INTO plugin_http_dispatches(tenant_id,binding,run_id,node_id,item,attempt)
            VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT DO NOTHING",
        )
        .bind(self.tenant)
        .bind(b.id)
        .bind(self.claim.id)
        .bind(self.node)
        .bind(self.item)
        .bind(self.claim.attempt)
        .execute(&mut *tx)
        .await?;
        if inserted.rows_affected() != 1 {
            return Err(DbError::InvalidCredentialReference);
        }
        audit(&mut tx, self.tenant, b.id, None, "uncertain").await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn finish(
        &self,
        pool: &PgPool,
        receipt: &Value,
        capture: Option<(String, SealedFields)>,
    ) -> Result<()> {
        let mut tx = pool.begin().await?;
        self.fence(&mut tx).await?;
        let b = self.binding;
        let changed=sqlx::query("UPDATE plugin_http_dispatches SET receipt=$7
            WHERE tenant_id=$1 AND binding=$2 AND run_id=$3 AND node_id=$4 AND item=$5 AND attempt=$6 AND receipt IS NULL")
            .bind(self.tenant).bind(b.id).bind(self.claim.id).bind(self.node).bind(self.item).bind(self.claim.attempt)
            .bind(receipt).execute(&mut *tx).await?;
        if changed.rows_affected() != 1 || b.destination.is_some() != capture.is_some() {
            return Err(DbError::InvalidCredentialReference);
        }
        if let Some((key, sealed)) = capture {
            let saved=sqlx::query("UPDATE credentials SET key_id=$3,sealed_fields=$4,updated_at=clock_timestamp()
                WHERE tenant_id=$1 AND id=$2 AND protected_only AND sealed_fields='{}' AND managed_fields='{}' AND external_fields='{}'")
                .bind(self.tenant).bind(b.destination).bind(key).bind(Json(sealed)).execute(&mut *tx).await?;
            if saved.rows_affected() != 1 {
                return Err(DbError::InvalidCredentialReference);
            }
        }
        let changed=sqlx::query("UPDATE plugin_http_bindings SET state=CASE WHEN destination IS NULL THEN 'ready' ELSE 'filled' END
            WHERE tenant_id=$1 AND id=$2 AND state='uncertain'")
            .bind(self.tenant).bind(b.id).execute(&mut *tx).await?;
        if changed.rows_affected() != 1 {
            return Err(DbError::InvalidCredentialReference);
        }
        audit(&mut tx, self.tenant, b.id, None, "completed").await?;
        tx.commit().await?;
        Ok(())
    }
}
