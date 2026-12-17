//! A row lock serializes short quota updates, never network I/O. Deadlines
//! use database milliseconds so replicas need not agree on the wall clock.
use crate::{PgPool, Result, Uuid, team};
use serde::{Deserialize, Serialize};
use sqlx::types::Json;

pub async fn binding(pool: &PgPool, tenant: Uuid) -> Result<(Option<Uuid>, i64)> {
    Ok(sqlx::query_as(
        "SELECT credential_id,revision FROM github_search_settings WHERE tenant_id=$1",
    )
    .bind(tenant)
    .fetch_optional(pool)
    .await?
    .unwrap_or_default())
}

pub async fn bind(
    pool: &PgPool,
    tenant: Uuid,
    actor: Uuid,
    credential: Option<Uuid>,
    expected: i64,
) -> Result<Option<i64>> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT id FROM tenants WHERE id=$1 FOR NO KEY UPDATE")
        .bind(tenant)
        .execute(&mut *tx)
        .await?;
    let revision:Option<i64>=sqlx::query_scalar("INSERT INTO github_search_settings(tenant_id,credential_id,revision)
        SELECT $1,$2,$3::bigint+1 WHERE $3=coalesce((SELECT revision FROM github_search_settings WHERE tenant_id=$1),0)
        AND ($2::uuid IS NULL OR EXISTS (SELECT FROM credentials WHERE tenant_id=$1 AND id=$2 AND type='githubApi'
              AND rtrim(public_meta->>'baseUrl','/')='https://api.github.com' FOR SHARE))
        ON CONFLICT(tenant_id) DO UPDATE SET credential_id=excluded.credential_id,revision=excluded.revision RETURNING revision")
        .bind(tenant).bind(credential).bind(expected).fetch_optional(&mut *tx).await?;
    if let Some(revision) = revision {
        team::audit(
            &mut *tx,
            tenant,
            Some(actor),
            "plugin.github_search.save",
            credential,
            &serde_json::json!({"revision":revision}),
        )
        .await?;
        tx.commit().await?;
    }
    Ok(revision)
}

pub type Scope = Option<(Uuid, Uuid)>;
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Budget {
    attempts: Vec<i64>,
    until: i64,
    probe: i64,
    backoff: i64,
    remaining: Option<u32>,
    reset: i64,
    sequence: u64,
}

#[derive(Default, Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Quota {
    pub limit: Option<u32>,
    pub remaining: Option<u32>,
    pub reset_epoch: Option<i64>,
}

#[derive(Debug)]
pub struct Ticket {
    sequence: u64,
    probe: i64,
}
pub struct Feedback {
    pub quota: Quota,
    pub throttled: bool,
    pub retry_after: Option<u32>,
    pub success: bool,
}

impl Budget {
    fn reserve(&mut self, now: i64, capacity: usize) -> std::result::Result<Ticket, u32> {
        self.attempts.retain(|t| *t + 60000 > now);
        let mut until = self.until.max(self.probe);
        if self.attempts.len() >= capacity {
            until = until.max(self.attempts[0] + 60000);
        }
        if self.reset <= now {
            self.remaining = None;
        }
        if self.remaining == Some(0) {
            until = until.max(self.reset);
        }
        if until > now {
            return Err(seconds(until - now));
        }
        if self.until != 0 {
            self.probe = now + 60000;
        }
        if let Some(left) = &mut self.remaining {
            *left -= 1;
        }
        self.sequence += 1;
        self.attempts.push(now);
        Ok(Ticket {
            sequence: self.sequence,
            probe: self.probe,
        })
    }

    fn observe(&mut self, now: i64, ticket: Ticket, f: Feedback) -> u32 {
        let reset = f
            .quota
            .reset_epoch
            .and_then(|s| s.checked_mul(1000))
            .filter(|t| *t > now);
        let exhausted = f.quota.remaining == Some(0);
        if let Some(left) = f.quota.remaining
            && (f.success || f.throttled)
        {
            let left = left.saturating_sub((self.sequence - ticket.sequence) as u32);
            self.remaining = Some(
                self.remaining
                    .filter(|_| self.reset > now)
                    .unwrap_or(left)
                    .min(left),
            );
            self.reset = self.reset.max(reset.unwrap_or(now + 60000));
        }
        if f.throttled || (f.success && exhausted) {
            let after = f
                .retry_after
                .filter(|s| *s > 0)
                .map(|s| now + i64::from(s) * 1000);
            let deadline = after.max(reset.filter(|_| exhausted)).unwrap_or_else(|| {
                self.backoff = (self.backoff * 2).clamp(60000, 900000);
                now + self.backoff
            });
            self.until = self.until.max(deadline);
            if self.probe == ticket.probe {
                self.probe = 0;
            }
        } else if f.success && ticket.probe == self.probe && self.until <= now {
            self.probe = 0;
            self.until = 0;
            self.backoff = 0;
        }
        seconds(
            self.until
                .max(self.probe)
                .max(if self.remaining == Some(0) {
                    self.reset
                } else {
                    0
                })
                - now,
        )
    }
}
fn seconds(ms: i64) -> u32 {
    ((ms.max(0) as u64).div_ceil(1000)).min(u32::MAX as u64) as u32
}

async fn update<T>(
    pool: &PgPool,
    scope: Scope,
    apply: impl FnOnce(&mut Budget, i64) -> T,
) -> Result<T> {
    let mut tx = pool.begin().await?;
    let Json(mut state): Json<Budget> = if let Some((tenant, id)) = scope {
        sqlx::query("INSERT INTO github_search_budgets(tenant_id,credential_id) VALUES($1,$2) ON CONFLICT DO NOTHING")
            .bind(tenant).bind(id).execute(&mut *tx).await?;
        sqlx::query_scalar("SELECT state FROM github_search_budgets WHERE tenant_id=$1 AND credential_id=$2 FOR UPDATE")
            .bind(tenant).bind(id).fetch_one(&mut *tx).await?
    } else {
        sqlx::query_scalar("SELECT state FROM github_anonymous_budget FOR UPDATE")
            .fetch_one(&mut *tx)
            .await?
    };
    let now =
        sqlx::query_scalar("SELECT floor(extract(epoch FROM clock_timestamp())*1000)::bigint")
            .fetch_one(&mut *tx)
            .await?;
    let result = apply(&mut state, now);
    if let Some((tenant, id)) = scope {
        sqlx::query(
            "UPDATE github_search_budgets SET state=$3 WHERE tenant_id=$1 AND credential_id=$2",
        )
        .bind(tenant)
        .bind(id)
        .bind(Json(state))
        .execute(&mut *tx)
        .await?;
    } else {
        sqlx::query("UPDATE github_anonymous_budget SET state=$1")
            .bind(Json(state))
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(result)
}
pub async fn reserve(pool: &PgPool, scope: Scope) -> Result<std::result::Result<Ticket, u32>> {
    update(pool, scope, |b, t| {
        b.reserve(t, if scope.is_some() { 30 } else { 10 })
    })
    .await
}
pub async fn observe(pool: &PgPool, scope: Scope, ticket: Ticket, f: Feedback) -> Result<u32> {
    update(pool, scope, |b, t| b.observe(t, ticket, f)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    fn response(left: Option<u32>, throttled: bool) -> Feedback {
        Feedback {
            success: !throttled,
            throttled,
            quota: Quota {
                remaining: left,
                reset_epoch: Some(50),
                limit: Some(10),
            },
            retry_after: None,
        }
    }
    #[test]
    fn rolling_window_and_late_success() {
        let mut b = Budget::default();
        let first = b.reserve(1000, 10).unwrap();
        let last = b.reserve(2000, 10).unwrap();
        b.observe(3000, last, response(Some(0), false));
        b.observe(4000, first, response(Some(9), false));
        assert_eq!(b.reserve(5000, 10).unwrap_err(), 45);
        let probe = b.reserve(50000, 10).unwrap();
        assert!(b.reserve(50000, 10).is_err());
        b.observe(51000, probe, response(None, false));
        // The probe itself was the third request in the rolling window.
        for _ in 0..7 {
            b.reserve(51000, 10).unwrap();
        }
        assert_eq!(b.reserve(51000, 10).unwrap_err(), 10);
        b.reserve(61000, 10).unwrap();
        assert_eq!(b.reserve(61000, 10).unwrap_err(), 1);
    }
    #[test]
    fn cooldown_and_abandoned_probe() {
        let mut b = Budget::default();
        let first = b.reserve(1000, 30).unwrap();
        let second = b.reserve(1000, 30).unwrap();
        let mut f = response(Some(0), true);
        f.retry_after = Some(80);
        assert_eq!(b.observe(2000, first, f), 80);
        assert_eq!(b.observe(3000, second, response(Some(0), true)), 79);
        b.reserve(82000, 30).unwrap();
        assert_eq!(b.reserve(83000, 30).unwrap_err(), 59);
        let mut now = 142000;
        for delay in [60, 120, 240, 480, 900, 900] {
            let probe = b.reserve(now, 30).unwrap();
            assert_eq!(b.observe(now, probe, response(None, true)), delay);
            now += i64::from(delay) * 1000;
        }
    }
}
