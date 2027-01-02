//! Shared WebAuthn state. Only the auth crate interprets verifier data.
use crate::{PgPool, Result, Uuid, team};
use chrono::{DateTime, Utc};
use serde_json::Value;

#[derive(Clone)]
pub struct Browser {
    pub user: Uuid,
    pub tenant: Uuid,
    pub session_hash: Vec<u8>,
}

#[derive(sqlx::FromRow)]
pub struct Entry {
    pub id: Uuid,
    pub name: String,
    pub created_at: DateTime<Utc>,
    pub last_used_at: Option<DateTime<Utc>>,
    pub current: bool,
    pub rp_id: String,
    pub credential_id: Vec<u8>,
}

impl Browser {
    pub async fn list(&self, pool: &PgPool) -> Result<Vec<Entry>> {
        Ok(sqlx::query_as(
            "SELECT p.id, p.name, p.created_at, p.last_used_at, p.rp_id, p.credential_id,
                    (p.id IS NOT DISTINCT FROM s.passkey_id) AS current
             FROM passkeys p JOIN sessions s ON s.user_id=p.user_id
             WHERE p.user_id=$1 AND s.token_hash=$2 AND s.tenant_id=$3
             ORDER BY p.created_at, p.id",
        )
        .bind(self.user)
        .bind(&self.session_hash)
        .bind(self.tenant)
        .fetch_all(pool)
        .await?)
    }

    pub async fn account(&self, pool: &PgPool) -> Result<Option<(String, bool)>> {
        Ok(sqlx::query_as(
            "SELECT u.password_hash,t.local_login FROM users u
             JOIN memberships m ON m.user_id=u.id JOIN tenants t ON t.id=m.tenant_id
             WHERE u.id=$1 AND t.id=$2 AND u.password_hash<>''",
        )
        .bind(self.user)
        .bind(self.tenant)
        .fetch_optional(pool)
        .await?)
    }

    pub async fn change(&self, pool: &PgPool, change: Change<'_>) -> Result<Outcome> {
        let mut tx = pool.begin().await?;
        // All enrollment completions for this account serialize on the user.
        // Recheck the live cookie, membership and policy after the browser prompt.
        let Some((local, current)) = sqlx::query_as::<_, (bool, Option<Uuid>)>(
            "SELECT t.local_login,s.passkey_id FROM sessions s
             JOIN users u ON u.id=s.user_id JOIN tenants t ON t.id=s.tenant_id
             JOIN memberships m ON m.user_id=u.id AND m.tenant_id=t.id
             WHERE s.token_hash=$1 AND s.user_id=$2 AND s.tenant_id=$3
               AND s.csrf_hash IS NOT NULL AND s.expires_at>now() AND u.password_hash<>''
               AND (t.local_login OR NOT s.password_login)
             FOR NO KEY UPDATE OF u FOR SHARE OF t, m, s",
        )
        .bind(&self.session_hash)
        .bind(self.user)
        .bind(self.tenant)
        .fetch_optional(&mut *tx)
        .await?
        else {
            return Ok(Outcome::Rejected);
        };
        let (action, result) = match change {
            Change::Register {
                rp,
                credential,
                verifier,
                name,
            } => {
                if !local {
                    return Ok(Outcome::Rejected);
                }
                let inserted = sqlx::query(
                    "INSERT INTO passkeys(user_id,rp_id,credential_id,verifier,name)
                     SELECT $1,$2,$3,$4,$5 WHERE (SELECT count(*) FROM passkeys WHERE user_id=$1)<10
                     ON CONFLICT (rp_id,credential_id) DO NOTHING",
                )
                .bind(self.user)
                .bind(rp)
                .bind(credential)
                .bind(verifier)
                .bind(name)
                .execute(&mut *tx)
                .await?;
                if inserted.rows_affected() == 0 {
                    return Ok(Outcome::Rejected);
                }
                ("auth.passkey_registered", Outcome::Saved)
            }
            Change::Rename(id, name) => {
                if sqlx::query("UPDATE passkeys SET name=$3 WHERE user_id=$1 AND id=$2")
                    .bind(self.user)
                    .bind(id)
                    .bind(name)
                    .execute(&mut *tx)
                    .await?
                    .rows_affected()
                    == 0
                {
                    return Ok(Outcome::Rejected);
                }
                ("auth.passkey_renamed", Outcome::Saved)
            }
            Change::Remove(id) => {
                if sqlx::query("DELETE FROM passkeys WHERE user_id=$1 AND id=$2")
                    .bind(self.user)
                    .bind(id)
                    .execute(&mut *tx)
                    .await?
                    .rows_affected()
                    == 0
                {
                    return Ok(Outcome::Rejected);
                }
                let outcome = if current == Some(id) {
                    Outcome::SignedOut
                } else {
                    Outcome::Saved
                };
                ("auth.passkey_removed", outcome)
            }
        };
        team::audit(
            &mut *tx,
            self.tenant,
            Some(self.user),
            action,
            Some(self.user),
            &Value::Null,
        )
        .await?;
        tx.commit().await?;
        Ok(result)
    }
}

pub enum Change<'a> {
    Register {
        rp: &'a str,
        credential: &'a [u8],
        verifier: &'a Value,
        name: &'a str,
    },
    Rename(Uuid, &'a str),
    Remove(Uuid),
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Saved,
    SignedOut,
    Rejected,
}

pub struct Attempt<'a> {
    pub origin: &'a str,
    pub binding: &'a [u8],
    pub owner: Option<(Uuid, Uuid)>,
}

impl Attempt<'_> {
    pub async fn start(
        &self,
        pool: &PgPool,
        name: Option<&str>,
        state: &Value,
    ) -> Result<Option<Uuid>> {
        let mut tx = pool.begin().await?;
        // Serialize admission across replicas, never the authenticator interaction.
        sqlx::query("SELECT pg_advisory_xact_lock(529,1)")
            .execute(&mut *tx)
            .await?;
        prune(&mut *tx).await?;
        let (user, tenant) = self.owner.unzip();
        let id = sqlx::query_scalar(
            "INSERT INTO passkey_attempts(origin,binding,user_id,tenant_id,name,state)
             SELECT $1,$2,$3,$4,$5,$6 WHERE (SELECT count(*) FROM passkey_attempts)<4096
             RETURNING id",
        )
        .bind(self.origin)
        .bind(self.binding)
        .bind(user)
        .bind(tenant)
        .bind(name)
        .bind(state)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(id)
    }

    // Autocommit the deletion separately. A failed verification cannot resurrect it.
    pub async fn consume(
        &self,
        pool: &PgPool,
        id: Uuid,
    ) -> Result<Option<(Value, Option<String>)>> {
        let (user, tenant) = self.owner.unzip();
        Ok(sqlx::query_as(
            "DELETE FROM passkey_attempts WHERE id=$1 AND origin=$2 AND binding=$3
             AND user_id IS NOT DISTINCT FROM $4 AND tenant_id IS NOT DISTINCT FROM $5
             AND expires_at>now() RETURNING state,name",
        )
        .bind(id)
        .bind(self.origin)
        .bind(self.binding)
        .bind(user)
        .bind(tenant)
        .fetch_optional(pool)
        .await?)
    }
}

pub async fn prune<'e>(db: impl crate::PgExecutor<'e>) -> Result<()> {
    sqlx::query(
        "DELETE FROM passkey_attempts WHERE id IN (SELECT id FROM passkey_attempts
         WHERE expires_at<=now() ORDER BY expires_at LIMIT 256 FOR UPDATE SKIP LOCKED)",
    )
    .execute(db)
    .await?;
    Ok(())
}

#[derive(sqlx::FromRow)]
pub struct VerifiedKey {
    pub id: Uuid,
    pub revision: i64,
    pub verifier: Value,
}

pub async fn lookup(
    pool: &PgPool,
    user: Uuid,
    rp: &str,
    credential: &[u8],
) -> Result<Option<VerifiedKey>> {
    Ok(sqlx::query_as(
        "SELECT id,revision,verifier FROM passkeys
        WHERE user_id=$1 AND rp_id=$2 AND credential_id=$3",
    )
    .bind(user)
    .bind(rp)
    .bind(credential)
    .fetch_optional(pool)
    .await?)
}
