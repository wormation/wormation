//! Short-lived credential jobs for explicit, read-only plugin field lookups.
use crate::{PgPool, Result, Uuid};
use serde_json::Value;

#[derive(Clone, Copy)]
pub struct Caller {
    pub tenant: Uuid,
    pub user: Uuid,
    pub token: Option<Uuid>,
}

pub struct Selection<'a> {
    pub flow: Uuid,
    pub kind: &'a str,
    pub credential: Option<Uuid>,
    pub field: &'a str,
    pub parents: Value,
    pub search: &'a str,
    pub continuation: Option<Uuid>,
}

pub enum Admission {
    Queued(Uuid),
    Denied,
    Throttled,
    Upgrade,
}

pub async fn begin(
    pool: &PgPool,
    caller: Caller,
    selection: Selection<'_>,
    parent_count: fn(&Value) -> Option<usize>,
) -> Result<Admission> {
    let mut tx = pool.begin().await?;
    // Serialize only this requester's admissions, including independent tokens.
    let membership = sqlx::query_scalar::<_, Uuid>(
        "SELECT user_id FROM memberships WHERE tenant_id=$1 AND user_id=$2
         AND role IN ('owner','admin','editor') FOR UPDATE",
    )
    .bind(caller.tenant)
    .bind(caller.user)
    .fetch_optional(&mut *tx)
    .await?;
    if membership.is_none() {
        return Ok(Admission::Denied);
    }
    let full: bool = sqlx::query_scalar(
        "SELECT count(*) FILTER (WHERE created_at > now()-interval '1 minute') >= 30
         OR count(*) FILTER (WHERE status IN ('queued','running')) >= 2
         FROM credential_jobs WHERE tenant_id=$1 AND choice_user=$2 AND expires_at>now()",
    )
    .bind(caller.tenant)
    .bind(caller.user)
    .fetch_one(&mut *tx)
    .await?;
    if full {
        return Ok(Admission::Throttled);
    }
    let id = Uuid::new_v4();
    let inserted = if selection.credential.is_none() {
        if selection.continuation.is_some() {
            return Ok(Admission::Denied);
        }
        sqlx::query(
            "INSERT INTO credential_jobs
              (id,tenant_id,kind,status,expires_at,choice_user,choice_token,choice_flow,
               choice_installation,choice_digest,choice_kind,choice_operation,choice_parents,
               choice_search,choice_page,choice_revision)
             SELECT $1,$2,'plugin_choices','queued',now()+interval '2 minutes',$3,$4,$5,
                    v.installation,v.digest,$6,'choices:' || $7::text,$8,$9,1,v.revision
               FROM plugin_access v
              WHERE v.tenant_id=$2 AND $6=ANY(v.kinds)
                AND (starts_with($6,'tenantpkg.') OR v.dev)
                AND v.lookups->$6::text->'routes'->$7::text ? 'publicHost'",
        )
        .bind(id)
        .bind(caller.tenant)
        .bind(caller.user)
        .bind(caller.token)
        .bind(selection.flow)
        .bind(selection.kind)
        .bind(selection.field)
        .bind(&selection.parents)
        .bind(selection.search)
        .execute(&mut *tx)
        .await?
    } else {
        sqlx::query(
        "INSERT INTO credential_jobs
         (id,tenant_id,kind,status,credential_id,credential_version,expires_at,
          choice_user,choice_token,choice_flow,choice_installation,choice_digest,choice_kind,
          choice_operation,choice_parents,choice_search,choice_page,choice_revision,choice_cursor)
         SELECT $1,$2,'plugin_choices','queued',c.id,c.updated_at,now()+interval '2 minutes',
          $3,$4,$5,v.installation,v.digest,$6,op,$9,$10,coalesce(prev.choice_page+1,1),v.revision,prev.choice_next_cursor
         FROM plugin_access v
         JOIN credentials c ON c.tenant_id=v.tenant_id AND c.id=$7
          CROSS JOIN LATERAL jsonb_array_elements_text(v.operation_requests->$6::text) op
          CROSS JOIN LATERAL (SELECT v.lookups->$6::text->'routes'->split_part(op,':',2) AS route) r
         LEFT JOIN credential_jobs prev ON prev.tenant_id=$2 AND prev.choice_next=$11
           AND prev.status='succeeded' AND prev.expires_at>now() AND prev.choice_page<1000
           AND prev.choice_user=$3 AND prev.choice_token IS NOT DISTINCT FROM $4
           AND prev.choice_flow=$5 AND prev.choice_installation=v.installation AND prev.choice_digest=v.digest
           AND prev.choice_kind=$6 AND prev.choice_operation=op AND prev.credential_id=c.id
           AND prev.choice_revision IS NOT DISTINCT FROM v.revision
           AND prev.credential_version=c.updated_at AND prev.choice_parents=$9 AND prev.choice_search=$10
         WHERE v.tenant_id=$2 AND $6=ANY(v.kinds) AND (starts_with($6,'tenantpkg.') OR v.dev)
            AND ((starts_with(op,'choices:') AND
              coalesce(route->>'target',split_part(op,':',2))=$8 AND
              (NOT (route ? 'target') OR (
                EXISTS (SELECT FROM active_plugin_credentials a
                  WHERE a.tenant_id=v.tenant_id AND a.id=c.id AND a.installation=v.installation
                  AND route->'connection' @> (v.credential_recipes->a.recipe->'definition'->'id'))
                AND NOT EXISTS (SELECT FROM jsonb_each(route->'when') s
                  WHERE (s.value ? ($9::jsonb->>s.key)) IS NOT TRUE))))
            OR (starts_with(op,'lookup:') AND split_part(op,':',3)=$8
           AND (($9='{}' AND split_part(op,':',4)='') OR
                ($9<>'{}' AND $9::jsonb ? split_part(op,':',4) AND
                 $9::jsonb - split_part(op,':',4)='{}'))))
           AND ($11 IS NULL OR prev.id IS NOT NULL)",
    ).bind(id).bind(caller.tenant).bind(caller.user).bind(caller.token)
        .bind(selection.flow).bind(selection.kind).bind(selection.credential)
        .bind(selection.field).bind(selection.parents).bind(selection.search)
    .bind(selection.continuation).execute(&mut *tx).await?
    };
    if inserted.rows_affected() != 1
        || !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM authorized_plugin_choices WHERE tenant_id=$1 AND id=$2)",
        )
        .bind(caller.tenant)
        .bind(id)
        .fetch_one(&mut *tx)
        .await?
    {
        return Ok(Admission::Denied);
    }
    // Keep the insert invisible to workers until the fleet check passes.
    if let Some((Some(route), lookup)) = sqlx::query_as::<_, (Option<Value>, Option<Value>)>(
        "SELECT a.declaration, v.credential_recipes->a.recipe->'definition'->'auth'->'lookup'
         FROM authorized_plugin_choices a JOIN plugin_access v
           ON (v.tenant_id,v.installation)=(a.tenant_id,a.choice_installation)
         WHERE a.tenant_id=$1 AND a.id=$2 AND starts_with(a.choice_operation,'choices:')",
    )
    .bind(caller.tenant)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    {
        // Use the host validator on the authorized declaration. Counting request
        // values would miss optional parents omitted by the caller.
        let Some(count) = parent_count(&route) else {
            return Ok(Admission::Denied);
        };
        let nested = |v: &Value| v.as_str().is_some_and(|s| s.contains('['));
        let scoped = route.get("target").is_some()
            || nested(&route["search"])
            || ["param", "size", "cursor"]
                .iter()
                .any(|k| nested(&route["page"][k]))
            || route["query"]
                .as_object()
                .is_some_and(|q| q.keys().any(|k| k.contains('[')));
        let header = route["query"]
            .as_object()
            .is_some_and(|q| q.values().any(|spec| spec.get("a1Header").is_some()));
        if !crate::workers::supports(&mut *tx, crate::workers::PLUGIN_CHOICES).await?
            || (header
                && !crate::workers::supports(&mut *tx, crate::workers::A1_HEADER_CHOICES).await?)
            || (lookup.is_some()
                && !crate::workers::supports(&mut *tx, crate::workers::OAUTH_PERMISSIONS).await?)
            || (lookup.is_some_and(|l| l.get("additional").is_some())
                && !crate::workers::supports(&mut *tx, crate::workers::OAUTH_LOOKUP_PATHS).await?)
            || (route.get("publicHost").is_some()
                && !crate::workers::supports(&mut *tx, crate::workers::PUBLIC_CHOICES).await?)
            || (route["connection"].is_array()
                && !crate::workers::supports(&mut *tx, crate::workers::SHARED_CHOICES).await?)
            || (count > 3
                && !crate::workers::supports(&mut *tx, crate::workers::FOUR_PARENT_CHOICES).await?)
            || (scoped
                && !crate::workers::supports(&mut *tx, crate::workers::SCOPED_CHOICES).await?)
        {
            return Ok(Admission::Upgrade);
        }
    }
    tx.commit().await?;
    Ok(Admission::Queued(id))
}

#[derive(sqlx::FromRow)]
pub struct Work {
    pub declaration: Option<Value>,
    pub parents: Value,
    pub cursor: Option<String>,
    pub recipe: Option<String>,
    pub dev: bool,
    pub installation: Uuid,
    pub profile: String,
    pub parent: Option<String>,
    pub search: String,
    pub page: i32,
}

pub async fn work(pool: &PgPool, tenant: Uuid, id: Uuid) -> Result<Option<Work>> {
    Ok(sqlx::query_as(
        "SELECT choice_installation AS installation,split_part(choice_operation,':',2) AS profile,
         choice_parents->>split_part(choice_operation,':',4) AS parent,
         choice_search AS search,choice_page AS page,
         CASE WHEN starts_with(choice_operation,'choices:') THEN declaration END AS declaration,
         choice_parents AS parents,
         choice_cursor AS cursor,recipe,dev
         FROM authorized_plugin_choices WHERE tenant_id=$1 AND id=$2 AND status='running' AND attempts=1",
    ).bind(tenant).bind(id).fetch_optional(pool).await?)
}

pub async fn complete(
    pool: &PgPool,
    tenant: Uuid,
    id: Uuid,
    page: Value,
    next: Option<Uuid>,
    cursor: Option<&str>,
) -> Result<()> {
    sqlx::query(
        "UPDATE credential_jobs SET status='succeeded', finished_at=now(), choice_result=$3, choice_next=$4,choice_next_cursor=$5
         WHERE tenant_id=$1 AND id=$2 AND status='running' AND attempts=1
           AND EXISTS(SELECT FROM authorized_plugin_choices WHERE tenant_id=$1 AND id=$2)"
    ).bind(tenant).bind(id).bind(page).bind(next).bind(cursor).execute(pool).await?;
    Ok(())
}

#[derive(sqlx::FromRow)]
pub struct Outcome {
    pub status: String,
    pub error: Option<String>,
    pub page: Option<Value>,
}

pub async fn read(pool: &PgPool, caller: Caller, id: Uuid) -> Result<Option<Outcome>> {
    Ok(sqlx::query_as(
        "SELECT status,error,choice_result AS page FROM authorized_plugin_choices
         WHERE tenant_id=$1 AND choice_user=$2 AND choice_token IS NOT DISTINCT FROM $3 AND id=$4",
    )
    .bind(caller.tenant)
    .bind(caller.user)
    .bind(caller.token)
    .bind(id)
    .fetch_optional(pool)
    .await?)
}

pub async fn cancel(pool: &PgPool, caller: Caller, id: Uuid) -> Result<()> {
    sqlx::query(
        "UPDATE credential_jobs SET status='failed',finished_at=now(),choice_next=NULL,choice_result=NULL
         WHERE tenant_id=$1 AND choice_user=$2 AND choice_token IS NOT DISTINCT FROM $3 AND id=$4"
    ).bind(caller.tenant).bind(caller.user).bind(caller.token).bind(id).execute(pool).await?;
    Ok(())
}
