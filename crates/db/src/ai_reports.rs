//! Read narrow projections in a single report snapshot. Never fetch flow payloads,
//! credential secrets, session state or the contents of an assistant job.
use crate::{Result, Uuid};
use chrono::{DateTime, NaiveDate, Utc};
use futures_util::TryStreamExt;
use sqlx::PgConnection;

#[derive(sqlx::FromRow)]
pub struct Binding {
    pub flow: Uuid,
    pub name: String,
    pub active: bool,
    pub archived: bool,
    pub package: String,
    pub draft: bool,
    pub published: i64,
    pub node: String,
    pub label: String,
    pub kind: String,
    pub disabled: bool,
    pub credential: Option<Uuid>,
    pub model: String,
}

pub async fn bindings(
    db: &mut PgConnection,
    tenant: Uuid,
    archived: bool,
    credential: Option<Uuid>,
    mut visit: impl FnMut(Binding),
) -> Result<()> {
    // Both versions of a binding are consecutive. The indexed lookup narrows
    // credential drill-downs before expanding any node arrays.
    let mut rows = sqlx::query_as(
        "SELECT f.id AS flow,f.name,(f.enabled OR f.package_release_id IS NOT NULL) AS active,
            f.archive_id IS NOT NULL AS archived,
            CASE WHEN f.package_name IS NULL THEN ''
                 ELSE concat_ws(' · ',f.package_name,coalesce(root.version,p.version,'Draft'),f.package_member_key) END AS package,
            version.draft,version.published,n->>'id' AS node,coalesce(n->>'name','') AS label,
            n->>'type' AS kind,coalesce(n->>'disabled'='true',false) AS disabled,
            CASE WHEN n#>>'{config,credential}' ~* '^[a-f0-9]{8}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{12}$'
              THEN (n#>>'{config,credential}')::uuid END AS credential,
            coalesce(n#>>'{config,model}','') AS model
         FROM flows f
         LEFT JOIN flow_versions v ON v.tenant_id=$1 AND v.flow_id=f.id
              AND v.version=f.published_version AND f.draft_version<>f.published_version
         LEFT JOIN flow_package_releases p ON p.tenant_id=$1 AND p.id=f.package_release_id
         LEFT JOIN flow_package_releases root ON root.tenant_id=$1 AND root.id=p.deployment_of
         CROSS JOIN LATERAL (VALUES
            (f.definition, f.package_release_id IS NULL,
                CASE WHEN f.published_version=f.draft_version OR f.package_release_id IS NOT NULL
                    THEN coalesce(f.published_version,f.draft_version) ELSE 0 END),
            (v.definition,false,v.version)) version(body,draft,published)
         CROSS JOIN LATERAL jsonb_array_elements(version.body->'nodes') n
         WHERE f.tenant_id=$1 AND ($2 OR f.archive_id IS NULL)
           AND ($3::uuid IS NULL OR EXISTS (SELECT FROM flow_credentials c
                WHERE c.tenant_id=$1 AND c.flow_id=f.id AND c.credential_id=$3))
           AND (p.id IS NULL OR (NOT p.is_test AND NOT p.removed AND NOT coalesce(root.removed,false) AND
              ((p.deployment_of IS NULL AND p.active_deployment IS NULL) OR root.active_deployment=p.id)))
           AND n->>'type' IN ('ai.chat','ai.extract','ai.classify','ai.embed','ai.agent','ai.yesNo','ai.decide')
         ORDER BY f.id,node,version.draft DESC")
        .bind(tenant).bind(archived).bind(credential).fetch(db);
    while let Some(row) = rows.try_next().await? {
        visit(row);
    }
    Ok(())
}

#[derive(sqlx::FromRow)]
pub struct Activity {
    pub provider: String,
    pub model: String,
    pub credential_id: Uuid,
    pub flow_id: Option<Uuid>,
    pub flow_name: Option<String>,
    pub archived: bool,
    pub source: String,
    pub day: NaiveDate,
    pub requests: i64,
    pub priced: i64,
    pub reported: i64,
    pub estimated: i64,
    pub reported_micros: String,
    pub estimated_micros: String,
    pub input_tokens: String,
    pub output_tokens: String,
    pub cost_micros: String,
    pub last_used: DateTime<Utc>,
}

pub struct Period {
    pub start: NaiveDate,
    pub until: NaiveDate,
    pub credential: Option<Uuid>,
    pub flow: Option<Uuid>,
}

pub async fn activity(
    db: &mut PgConnection,
    tenant: Uuid,
    period: &Period,
    source: &str,
    mut visit: impl FnMut(Activity) -> Result<()>,
) -> Result<()> {
    let mut rows = sqlx::query_as(
        "SELECT a.provider,a.model,a.credential_id,a.flow_id,f.name AS flow_name,
            f.archive_id IS NOT NULL AS archived,a.source,a.day,
            a.requests,a.priced,a.input_tokens::text,a.output_tokens::text,a.cost_micros::text,a.last_used,
            a.reported,a.estimated,a.reported_micros::text,a.estimated_micros::text
         FROM ai_usage_daily a LEFT JOIN flows f ON f.tenant_id=$1 AND f.id=a.flow_id
         WHERE a.tenant_id=$1 AND a.day >= $2 AND a.day < $3
            AND ($4::uuid IS NULL OR a.credential_id=$4)
            AND ($5::uuid IS NULL OR a.flow_id=$5)
            AND ($6='' OR a.source=$6)")
        .bind(tenant).bind(period.start).bind(period.until)
        .bind(period.credential).bind(period.flow).bind(source).fetch(db);
    while let Some(row) = rows.try_next().await? {
        visit(row)?;
    }
    Ok(())
}
