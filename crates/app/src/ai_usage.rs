use crate::{Error, Result};
use wormation_db::{PgPool, Uuid};

#[derive(sqlx::FromRow, serde::Serialize)]
pub struct Month {
    pub month: String,
    pub input_tokens: String,
    pub output_tokens: String,
    pub cost_micros: String,
    pub reported: i64,
    pub estimated: i64,
    pub reported_micros: String,
    pub estimated_micros: String,
    pub tracked_requests: i64,
    pub incomplete_sources: bool,
}

#[derive(serde::Serialize)]
pub struct Usage {
    pub budget: Option<i64>,
    pub usd_limit_micros: Option<i64>,
    pub months: Vec<Month>,
    pub more: bool,
}

pub async fn get(pool: &PgPool, tenant: Uuid, offset: u32) -> Result<Usage> {
    let mut db = pool.acquire().await?;
    on_connection(&mut db, tenant, offset).await
}

pub(crate) async fn on_connection(
    db: &mut sqlx::PgConnection,
    tenant: Uuid,
    offset: u32,
) -> Result<Usage> {
    let (budget, usd_limit_micros) = sqlx::query_as(
        "SELECT ai_token_budget,ai_usd_limit_micros FROM tenant_settings WHERE tenant_id=$1",
    )
    .bind(tenant)
    .fetch_optional(&mut *db)
    .await?
    .unwrap_or_default();
    let mut months=sqlx::query_as("SELECT to_char(month,'YYYY-MM') AS month, input_tokens::text,
        output_tokens::text,cost_micros::text,reported,estimated,reported_micros::text,estimated_micros::text,
        tracked_requests,incomplete_sources FROM (
            SELECT month,input_tokens,output_tokens,cost_micros,reported,estimated,reported_micros,estimated_micros,
                tracked_requests,detail_gap OR tracked_requests <> detail_requests AS incomplete_sources
            FROM ai_usage_monthly WHERE tenant_id=$1
            UNION ALL SELECT start,0,0,0,0,0,0,0,0,false FROM (SELECT date_trunc('month',now() AT TIME ZONE 'UTC')::date AS start) m
            WHERE NOT EXISTS (SELECT 1 FROM ai_usage_monthly WHERE tenant_id=$1 AND month=start)
        ) u ORDER BY u.month DESC LIMIT 13 OFFSET $2")
        .bind(tenant).bind(i64::from(offset)).fetch_all(db).await?;
    let more = months.len() > 12;
    months.truncate(12);
    Ok(Usage {
        budget,
        usd_limit_micros,
        months,
        more,
    })
}

pub enum Limit {
    Tokens(Option<i64>),
    UsdMicros(Option<i64>),
}

pub async fn set(pool: &PgPool, tenant: Uuid, change: Limit) -> Result<()> {
    let (sql, budget) = match change {
        Limit::Tokens(n) => (
            "INSERT INTO tenant_settings(tenant_id,ai_token_budget) VALUES($1,$2)
         ON CONFLICT(tenant_id) DO UPDATE SET ai_token_budget=excluded.ai_token_budget",
            n,
        ),
        Limit::UsdMicros(n) => (
            "INSERT INTO tenant_settings(tenant_id,ai_usd_limit_micros) VALUES($1,$2)
         ON CONFLICT(tenant_id) DO UPDATE SET ai_usd_limit_micros=excluded.ai_usd_limit_micros",
            n,
        ),
    };
    if budget.is_some_and(|n| n < 0) {
        return Err(Error::Invalid("Budget must be zero or more".into()));
    }
    sqlx::query(sql)
        .bind(tenant)
        .bind(budget)
        .execute(pool)
        .await?;
    Ok(())
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn monthly_budget_uses_recorded_tokens_and_utc(pool: PgPool) {
    use Limit::{Tokens, UsdMicros};
    use wormation_db::{DEFAULT_TENANT_ID as tenant, ai::budget_error};
    assert_eq!(
        get(&pool, tenant, 0).await.unwrap().months[0].input_tokens,
        "0"
    );
    sqlx::query("INSERT INTO ai_usage_monthly(tenant_id,month,input_tokens,output_tokens,cost_micros)
        SELECT $1,(date_trunc('month',now() AT TIME ZONE 'UTC')-i*interval '1 month')::date,8,4,50 FROM generate_series(0,12) i")
        .bind(tenant).execute(&pool).await.unwrap();
    assert!(set(&pool, tenant, Tokens(Some(-1))).await.is_err());
    assert!(set(&pool, tenant, UsdMicros(Some(-1))).await.is_err());
    set(&pool, tenant, UsdMicros(Some(51))).await.unwrap();
    assert_eq!(budget_error(&pool, tenant).await.unwrap(), None);
    set(&pool, tenant, Tokens(Some(12))).await.unwrap();
    let first = get(&pool, tenant, 0).await.unwrap();
    assert!(first.more);
    assert_eq!(first.budget, Some(12));
    assert_eq!(first.months[0].cost_micros, "50");
    assert_eq!(get(&pool, tenant, 12).await.unwrap().months.len(), 1);
    assert_eq!(first.usd_limit_micros, Some(51));
    assert!(first.months[0].incomplete_sources);
    assert!(
        budget_error(&pool, tenant)
            .await
            .unwrap()
            .unwrap()
            .contains("token")
    );
    assert_eq!(get(&pool, Uuid::new_v4(), 0).await.unwrap().budget, None);
    set(&pool, tenant, UsdMicros(Some(50))).await.unwrap();
    set(&pool, tenant, Tokens(None)).await.unwrap();
    assert!(
        budget_error(&pool, tenant)
            .await
            .unwrap()
            .unwrap()
            .contains("USD")
    );
    sqlx::query("DELETE FROM ai_usage_monthly WHERE tenant_id=$1 AND month=date_trunc('month',now() AT TIME ZONE 'UTC')::date")
        .bind(tenant).execute(&pool).await.unwrap();
    assert_eq!(budget_error(&pool, tenant).await.unwrap(), None);
    set(&pool, tenant, UsdMicros(Some(0))).await.unwrap();
    assert!(budget_error(&pool, tenant).await.unwrap().is_some());
    set(&pool, tenant, UsdMicros(None)).await.unwrap();
    assert_eq!(budget_error(&pool, tenant).await.unwrap(), None);
}
