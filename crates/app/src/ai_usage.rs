use crate::{Error, Result};
use wormation_db::{PgPool, Uuid};

#[derive(sqlx::FromRow, serde::Serialize)]
pub struct Month {
    pub month: String,
    pub input_tokens: String,
    pub output_tokens: String,
    pub cost_micros: String,
}

#[derive(serde::Serialize)]
pub struct Usage {
    pub budget: Option<i64>,
    pub months: Vec<Month>,
    pub more: bool,
}

pub async fn get(pool: &PgPool, tenant: Uuid, offset: u32) -> Result<Usage> {
    let budget =
        sqlx::query_scalar("SELECT ai_token_budget FROM tenant_settings WHERE tenant_id=$1")
            .bind(tenant)
            .fetch_optional(pool)
            .await?
            .flatten();
    let mut months=sqlx::query_as("SELECT to_char(month,'YYYY-MM') AS month, input_tokens::text,
        output_tokens::text,cost_micros::text FROM (
            SELECT month,input_tokens,output_tokens,cost_micros FROM ai_usage_monthly WHERE tenant_id=$1
            UNION ALL SELECT start,0,0,0 FROM (SELECT date_trunc('month',now() AT TIME ZONE 'UTC')::date AS start) m
            WHERE NOT EXISTS (SELECT 1 FROM ai_usage_monthly WHERE tenant_id=$1 AND month=start)
        ) u ORDER BY u.month DESC LIMIT 13 OFFSET $2")
        .bind(tenant).bind(i64::from(offset)).fetch_all(pool).await?;
    let more = months.len() > 12;
    months.truncate(12);
    Ok(Usage {
        budget,
        months,
        more,
    })
}

pub async fn set(pool: &PgPool, tenant: Uuid, budget: Option<i64>) -> Result<()> {
    if budget.is_some_and(|n| n < 0) {
        return Err(Error::Invalid("Budget must be zero or more tokens".into()));
    }
    sqlx::query(
        "INSERT INTO tenant_settings(tenant_id,ai_token_budget) VALUES($1,$2)
        ON CONFLICT(tenant_id) DO UPDATE SET ai_token_budget=excluded.ai_token_budget",
    )
    .bind(tenant)
    .bind(budget)
    .execute(pool)
    .await?;
    Ok(())
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn monthly_budget_uses_recorded_tokens_and_utc(pool: PgPool) {
    use wormation_db::{DEFAULT_TENANT_ID as tenant, ai::within_budget};
    assert_eq!(
        get(&pool, tenant, 0).await.unwrap().months[0].input_tokens,
        "0"
    );
    sqlx::query("INSERT INTO ai_usage_monthly(tenant_id,month,input_tokens,output_tokens,cost_micros)
        SELECT $1,(date_trunc('month',now() AT TIME ZONE 'UTC')-i*interval '1 month')::date,8,4,50 FROM generate_series(0,12) i")
        .bind(tenant).execute(&pool).await.unwrap();
    assert!(set(&pool, tenant, Some(-1)).await.is_err());
    set(&pool, tenant, Some(12)).await.unwrap();
    let first = get(&pool, tenant, 0).await.unwrap();
    assert!(first.more);
    assert_eq!(first.budget, Some(12));
    assert_eq!(first.months[0].cost_micros, "50");
    assert_eq!(get(&pool, tenant, 12).await.unwrap().months.len(), 1);
    assert!(!within_budget(&pool, tenant).await.unwrap());
    assert_eq!(get(&pool, Uuid::new_v4(), 0).await.unwrap().budget, None);
    set(&pool, tenant, None).await.unwrap();
    assert!(within_budget(&pool, tenant).await.unwrap());
}
