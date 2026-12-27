//! Personal approval counts, mailbox verification and delivery leases.
use crate::{PgPool, Result, Uuid};
use chrono::{DateTime, Utc};
use sqlx::{Postgres, Transaction};

#[derive(sqlx::FromRow)]
pub struct Assignment {
    pub id: Uuid,
    pub run_id: Uuid,
    pub created_at: DateTime<Utc>,
}

// Use the same eligibility checks at read time and just before delivery.
macro_rules! actionable {
    () => {
        " FROM run_approvals a
          JOIN runs r ON r.tenant_id=a.tenant_id AND r.id=a.run_id
          JOIN node_runs n ON n.tenant_id=a.tenant_id AND n.run_id=a.run_id AND n.node_id=a.node_id
          JOIN memberships m ON m.tenant_id=a.tenant_id AND m.user_id=a.approver_id
          WHERE a.tenant_id=$1 AND a.approver_id=$2 AND m.role <> 'viewer'
            AND a.status='pending' AND a.expires_at>statement_timestamp()
            AND r.status='waiting' AND NOT r.cancel_requested AND n.status='waiting'
            AND r.agent_preview IS NULL "
    };
}

pub async fn summary(pool: &PgPool, tenant: Uuid, user: Uuid) -> Result<Vec<Assignment>> {
    Ok(sqlx::query_as(concat!(
        "SELECT a.id,a.run_id,a.created_at",
        actionable!(),
        "ORDER BY a.created_at DESC,a.id DESC LIMIT 100"
    ))
    .bind(tenant)
    .bind(user)
    .fetch_all(pool)
    .await?)
}

pub(crate) async fn enqueue(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    run: Uuid,
    node: &str,
) -> Result<()> {
    sqlx::query(
        "WITH targets AS (
         SELECT a.tenant_id,a.id,d.id AS destination,d.reminder,a.expires_at,a.created_at
           FROM run_approvals a JOIN runs r ON r.tenant_id=a.tenant_id AND r.id=a.run_id
           JOIN notification_destinations d ON d.tenant_id=a.tenant_id AND d.user_id=a.approver_id
          WHERE a.tenant_id=$1 AND a.run_id=$2 AND a.node_id=$3 AND a.expires_at>statement_timestamp()
            AND r.mode='trigger' AND r.agent_preview IS NULL AND r.package_test_entry IS NULL
          ORDER BY d.id FOR SHARE OF d
         )
         INSERT INTO notification_deliveries(tenant_id,approval_id,destination_id,reminder,due_at)
         SELECT t.tenant_id,t.id,t.destination,e.reminder,
                CASE WHEN e.reminder THEN t.expires_at-interval '24 hours' ELSE t.created_at END
           FROM targets t CROSS JOIN (VALUES(false),(true)) e(reminder)
          WHERE NOT e.reminder OR (t.reminder AND t.expires_at>t.created_at+interval '48 hours')
         ON CONFLICT DO NOTHING"
    ).bind(tenant).bind(run).bind(node).execute(&mut **tx).await?;
    Ok(())
}

#[derive(sqlx::FromRow, Default)]
pub struct Preferences {
    pub email: bool,
    pub email_reminder: bool,
    pub push: bool,
    pub push_reminder: bool,
    pub pending: bool,
    pub email_failed: bool,
    pub push_failed: bool,
    pub device_in_use: bool,
}

#[derive(Clone, Copy)]
pub struct Member {
    pub tenant: Uuid,
    pub user: Uuid,
}

impl Member {
    pub async fn preferences(self, pool: &PgPool, device: Uuid) -> Result<Preferences> {
        Ok(sqlx::query_as(
            "SELECT e.id IS NOT NULL AS email,coalesce(e.reminder,false) AS email_reminder,
                    p.id IS NOT NULL AS push,coalesce(p.reminder,false) AS push_reminder,
                    coalesce(c.digest IS NOT NULL AND c.sent_at>now()-interval '10 minutes' AND c.attempts<5,false) AS pending,
                    coalesce(e.failed,false) AS email_failed,coalesce(p.failed,false) AS push_failed,
                    EXISTS(SELECT FROM notification_destinations WHERE user_id=$2 AND device_id=$3) AS device_in_use
             FROM memberships m
             LEFT JOIN notification_destinations e ON e.tenant_id=m.tenant_id AND e.user_id=m.user_id AND e.device_id IS NULL
             LEFT JOIN notification_destinations p ON p.tenant_id=m.tenant_id AND p.user_id=m.user_id AND p.device_id=$3
             LEFT JOIN notification_codes c ON c.tenant_id=m.tenant_id AND c.user_id=m.user_id
             WHERE m.tenant_id=$1 AND m.user_id=$2 AND m.role<>'viewer'"
        ).bind(self.tenant).bind(self.user).bind(device).fetch_one(pool).await?)
    }

    // Serialize opt-ins with address changes and role revocation.
    async fn lock(self, tx: &mut Transaction<'_, Postgres>) -> Result<String> {
        Ok(sqlx::query_scalar(
            "SELECT u.email FROM users u JOIN memberships m ON u.id=m.user_id
             WHERE m.tenant_id=$1 AND u.id=$2 AND m.role<>'viewer' FOR UPDATE OF u,m",
        )
        .bind(self.tenant)
        .bind(self.user)
        .fetch_one(&mut **tx)
        .await?)
    }

    pub async fn issue(self, pool: &PgPool, digest: &[u8]) -> Result<Option<String>> {
        let mut tx = pool.begin().await?;
        let address = self.lock(&mut tx).await?;
        let result=sqlx::query(
            "INSERT INTO notification_codes(tenant_id,user_id,digest) VALUES ($1,$2,$3)
             ON CONFLICT (tenant_id,user_id) DO UPDATE SET sent_at=now(),digest=excluded.digest,attempts=0
             WHERE notification_codes.sent_at <= now()-interval '1 minute'"
        ).bind(self.tenant).bind(self.user).bind(digest).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok((result.rows_affected() == 1).then_some(address))
    }

    pub async fn verify(self, pool: &PgPool, digest: &[u8]) -> Result<bool> {
        let mut tx = pool.begin().await?;
        self.lock(&mut tx).await?;
        let valid = sqlx::query_scalar::<_, bool>(
            "UPDATE notification_codes SET attempts=attempts+1,
                digest=CASE WHEN digest=$3 THEN NULL ELSE digest END
             WHERE tenant_id=$1 AND user_id=$2 AND digest IS NOT NULL AND attempts<5
               AND sent_at>now()-interval '10 minutes' RETURNING digest IS NULL",
        )
        .bind(self.tenant)
        .bind(self.user)
        .bind(digest)
        .fetch_optional(&mut *tx)
        .await?
        .unwrap_or(false);
        if valid {
            sqlx::query("INSERT INTO notification_destinations(tenant_id,user_id) VALUES ($1,$2) ON CONFLICT DO NOTHING")
                .bind(self.tenant).bind(self.user).execute(&mut *tx).await?;
        }
        tx.commit().await?;
        Ok(valid)
    }

    pub async fn register(self, pool: &PgPool, device: Uuid, subscription: &[u8]) -> Result<bool> {
        let mut tx = pool.begin().await?;
        self.lock(&mut tx).await?;
        let inserted=sqlx::query(
            "INSERT INTO notification_destinations(tenant_id,user_id,device_id,subscription)
             SELECT $1,$2,$3,$4 WHERE (SELECT count(*) FROM notification_destinations
             WHERE tenant_id=$1 AND user_id=$2 AND device_id<>$3)<10
             ON CONFLICT (tenant_id,user_id,device_id) DO UPDATE SET subscription=excluded.subscription,failed=false"
        ).bind(self.tenant).bind(self.user).bind(device).bind(subscription).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(inserted.rows_affected() == 1)
    }

    pub async fn disable(self, pool: &PgPool, device: Option<Uuid>) -> Result<()> {
        let mut tx = pool.begin().await?;
        self.lock(&mut tx).await?;
        if device.is_none() {
            sqlx::query(
                "UPDATE notification_codes SET digest=NULL WHERE tenant_id=$1 AND user_id=$2",
            )
            .bind(self.tenant)
            .bind(self.user)
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query("DELETE FROM notification_destinations WHERE tenant_id=$1 AND user_id=$2 AND device_id IS NOT DISTINCT FROM $3")
            .bind(self.tenant).bind(self.user).bind(device).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn reminder(
        self,
        pool: &PgPool,
        device: Option<Uuid>,
        enabled: bool,
    ) -> Result<bool> {
        let mut tx = pool.begin().await?;
        let id = sqlx::query_scalar::<_, Uuid>(
            "UPDATE notification_destinations SET reminder=$4
             WHERE tenant_id=$1 AND user_id=$2 AND device_id IS NOT DISTINCT FROM $3 RETURNING id",
        )
        .bind(self.tenant)
        .bind(self.user)
        .bind(device)
        .bind(enabled)
        .fetch_optional(&mut *tx)
        .await?;
        if !enabled && let Some(id) = id {
            sqlx::query("DELETE FROM notification_deliveries WHERE tenant_id=$1 AND destination_id=$2 AND reminder AND outcome IS NULL")
                .bind(self.tenant).bind(id).execute(&mut *tx).await?;
        }
        tx.commit().await?;
        Ok(id.is_some())
    }

    pub async fn test_device(self, pool: &PgPool, device: Uuid) -> Result<Option<(Uuid, Vec<u8>)>> {
        Ok(sqlx::query_as(
            "UPDATE notification_destinations SET tested_at=now()
            WHERE tenant_id=$1 AND user_id=$2 AND device_id=$3 AND
              (tested_at IS NULL OR tested_at<now()-interval '1 minute') RETURNING id,subscription",
        )
        .bind(self.tenant)
        .bind(self.user)
        .bind(device)
        .fetch_optional(pool)
        .await?)
    }
}

/// Session logout revokes this user's browser across all their memberships.
pub async fn logout(pool: &PgPool, user: Uuid, device: Uuid) -> Result<()> {
    sqlx::query("DELETE FROM notification_destinations WHERE user_id=$1 AND device_id=$2")
        .bind(user)
        .bind(device)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn retire(pool: &PgPool, tenant: Uuid, destination: Uuid) -> Result<()> {
    sqlx::query("DELETE FROM notification_destinations WHERE tenant_id=$1 AND id=$2 AND device_id IS NOT NULL")
        .bind(tenant).bind(destination).execute(pool).await?;
    Ok(())
}

#[derive(sqlx::FromRow)]
pub struct Lease {
    pub tenant_id: Uuid,
    pub approval_id: Uuid,
    pub destination_id: Uuid,
    pub reminder: bool,
    pub lease: Uuid,
    pub attempts: i32,
    pub user_id: Uuid,
}

#[derive(sqlx::FromRow)]
pub struct Message {
    pub run_id: Uuid,
    pub expires_at: DateTime<Utc>,
    pub email: String,
    pub device_id: Option<Uuid>,
    pub subscription: Option<Vec<u8>>,
}

// Only the queue claim spans tenants. All subsequent operations fence the
// specific row by tenant, destination and a fresh random lease.
pub async fn claim(pool: &PgPool, email: bool, push: bool) -> Result<Option<Lease>> {
    Ok(sqlx::query_as(
        "WITH job AS (
           SELECT q.*,d.user_id FROM notification_deliveries q
           JOIN notification_destinations d ON d.tenant_id=q.tenant_id AND d.id=q.destination_id
           WHERE q.outcome IS NULL AND q.due_at<=now() AND
             CASE WHEN d.device_id IS NULL THEN $1 ELSE $2 END
           ORDER BY q.due_at LIMIT 1 FOR UPDATE OF q SKIP LOCKED
         ) UPDATE notification_deliveries q SET lease=gen_random_uuid(),due_at=now()+interval '60 seconds'
           FROM job WHERE q.tenant_id=job.tenant_id AND q.approval_id=job.approval_id
            AND q.destination_id=job.destination_id AND q.reminder=job.reminder
           RETURNING q.*,job.user_id"
    ).bind(email).bind(push).fetch_optional(pool).await?)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Accepted,
    Retry,
    Failed,
    Skipped,
    Gone,
}

impl Lease {
    pub async fn prepare(&self, pool: &PgPool) -> Result<Option<Message>> {
        let mut tx = pool.begin().await?;
        for (user, limit) in [(None, 300), (Some(self.user_id), 30)] {
            let rate=sqlx::query("INSERT INTO notification_rates(tenant_id,user_id,bucket,used)
                VALUES ($1,$2,date_trunc('minute',now()),1)
                ON CONFLICT (tenant_id,user_id) DO UPDATE SET bucket=excluded.bucket,
                  used=CASE WHEN notification_rates.bucket=excluded.bucket THEN notification_rates.used+1 ELSE 1 END
                WHERE notification_rates.bucket<>excluded.bucket OR notification_rates.used<$3")
                .bind(self.tenant_id).bind(user).bind(limit).execute(&mut *tx).await?;
            if rate.rows_affected() == 0 {
                tx.rollback().await?;
                // The lease deadline doubles as the next eligible time.
                return Ok(None);
            }
        }
        let message=sqlx::query_as(concat!(
            "SELECT a.run_id,a.expires_at,u.email,d.device_id,d.subscription FROM
             (SELECT a.*",actionable!(),
             "AND a.id=$3 AND r.mode='trigger' AND r.package_test_entry IS NULL) a
             JOIN users u ON u.id=a.approver_id
             JOIN notification_destinations d ON d.tenant_id=a.tenant_id AND d.user_id=u.id AND d.id=$4
             JOIN notification_deliveries q ON q.tenant_id=d.tenant_id AND q.destination_id=d.id
              AND q.approval_id=a.id AND q.lease=$5 AND q.outcome IS NULL AND q.due_at>statement_timestamp()
             WHERE NOT q.reminder OR (d.reminder AND EXISTS(
               SELECT FROM notification_deliveries first_send WHERE first_send.tenant_id=q.tenant_id
                AND first_send.approval_id=q.approval_id AND first_send.destination_id=q.destination_id
                AND NOT first_send.reminder AND first_send.outcome='accepted'
                AND first_send.finished_at<=now()-interval '24 hours'))"
        )).bind(self.tenant_id).bind(self.user_id).bind(self.approval_id).bind(self.destination_id).bind(self.lease)
            .fetch_optional(&mut *tx).await?;
        if message.is_some() {
            tx.commit().await?;
        } else {
            tx.rollback().await?;
            self.finish(pool, Outcome::Skipped).await?;
        }
        Ok(message)
    }

    pub async fn finish(&self, pool: &PgPool, outcome: Outcome) -> Result<()> {
        let status = match outcome {
            Outcome::Accepted => Some("accepted"),
            Outcome::Retry if self.attempts < 4 => None,
            Outcome::Failed | Outcome::Retry => Some("failed"),
            Outcome::Skipped | Outcome::Gone => Some("skipped"),
        };
        let mut tx = pool.begin().await?;
        let result = sqlx::query(
            "UPDATE notification_deliveries SET attempts=attempts+1,lease=NULL,outcome=$4,
            finished_at=CASE WHEN $4 IS NOT NULL THEN now() END,
            due_at=now()+interval '15 seconds'*power(3,attempts)
            WHERE tenant_id=$1 AND destination_id=$2 AND lease=$3 AND outcome IS NULL",
        )
        .bind(self.tenant_id)
        .bind(self.destination_id)
        .bind(self.lease)
        .bind(status)
        .execute(&mut *tx)
        .await?;
        if result.rows_affected() == 1 {
            if outcome == Outcome::Gone {
                sqlx::query("DELETE FROM notification_destinations WHERE tenant_id=$1 AND id=$2")
                    .bind(self.tenant_id)
                    .bind(self.destination_id)
                    .execute(&mut *tx)
                    .await?;
            } else if let Some("accepted" | "failed") = status {
                sqlx::query(
                    "UPDATE notification_destinations SET failed=$3 WHERE tenant_id=$1 AND id=$2",
                )
                .bind(self.tenant_id)
                .bind(self.destination_id)
                .bind(status == Some("failed"))
                .execute(&mut *tx)
                .await?;
            }
        }
        tx.commit().await?;
        Ok(())
    }
}
