//! Durable human decisions, fenced by the same run lock as cancellation and claims.

use chrono::{DateTime, Utc};
use serde_json::{Map, Value};
use sqlx::types::Json;
use wormation_engine::approval::{Field, Stored};

use crate::{PgPool, Result, RunStatus, Uuid, queue};

#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "approval_status", rename_all = "snake_case")]
pub enum Status {
    Pending,
    Approved,
    Rejected,
    Timeout,
    Closed,
    Custom,
}

#[derive(Clone, Copy)]
pub enum Decision {
    Approve,
    Reject,
}

#[derive(Debug, PartialEq, Eq)]
pub enum DecisionResult {
    Recorded,
    Unavailable,
    Closed,
    RequiresInbox,
    Invalid(String),
}

pub struct Request<'a> {
    pub approver_email: &'a str,
    pub prompt: &'a str,
    pub timeout_seconds: i32,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Advance {
    Parked,
    Resolved(Status),
    Answered { key: String, answers: Value },
    InvalidApprover,
    LostClaim,
}

pub async fn advance(
    pool: &PgPool,
    tenant: Uuid,
    claim: queue::Claim,
    node: &str,
    request: Request<'_>,
    run_deadline: Option<DateTime<Utc>>,
) -> Result<Advance> {
    advance_review(pool, tenant, claim, node, request, run_deadline, None).await
}

pub async fn stored(pool: &PgPool, tenant: Uuid, run: Uuid, node: &str) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM run_approvals
        WHERE tenant_id=$1 AND run_id=$2 AND node_id=$3 AND review IS NOT NULL)",
    )
    .bind(tenant)
    .bind(run)
    .bind(node)
    .fetch_one(pool)
    .await?)
}

#[derive(sqlx::FromRow)]
struct Checkpoint {
    status: Status,
    expires_at: DateTime<Utc>,
    outcome_key: Option<String>,
    answers: Option<Value>,
}

pub async fn advance_review(
    pool: &PgPool,
    tenant: Uuid,
    claim: queue::Claim,
    node: &str,
    request: Request<'_>,
    run_deadline: Option<DateTime<Utc>>,
    review: Option<&Stored>,
) -> Result<Advance> {
    let mut tx = pool.begin().await?;
    let owned = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM runs WHERE tenant_id = $1 AND id = $2
          AND attempts = $3 AND status = 'running' AND NOT cancel_requested FOR UPDATE",
    )
    .bind(tenant)
    .bind(claim.id)
    .bind(claim.attempt)
    .fetch_optional(&mut *tx)
    .await?;
    if owned.is_none() {
        return Ok(Advance::LostClaim);
    }

    let existing: Option<Checkpoint> = sqlx::query_as(
        "SELECT status, expires_at, outcome_key, answers FROM run_approvals
          WHERE tenant_id = $1 AND run_id = $2 AND node_id = $3",
    )
    .bind(tenant)
    .bind(claim.id)
    .bind(node)
    .fetch_optional(&mut *tx)
    .await?;
    let expires_at = match existing {
        Some(Checkpoint {
            status: Status::Pending,
            expires_at,
            ..
        }) => expires_at,
        Some(Checkpoint {
            outcome_key: Some(key),
            answers: Some(answers),
            ..
        }) => return Ok(Advance::Answered { key, answers }),
        Some(row) => return Ok(Advance::Resolved(row.status)),
        None => {
            let expires_at: Option<DateTime<Utc>> = sqlx::query_scalar(
                "INSERT INTO run_approvals (tenant_id, run_id, node_id, approver_id, prompt, expires_at, review)
                 SELECT $1, $2, $3, m.user_id, $5,
                        least(statement_timestamp() + $6::integer * interval '1 second', $7::timestamptz), $8
                   FROM memberships m JOIN users u ON u.id = m.user_id
                  WHERE m.tenant_id = $1 AND m.role <> 'viewer' AND lower(u.email) = lower($4)
                 RETURNING expires_at",
            )
            .bind(tenant)
            .bind(claim.id)
            .bind(node)
            .bind(request.approver_email)
            .bind(request.prompt)
            .bind(request.timeout_seconds)
            .bind(run_deadline)
            .bind(review.map(Json))
            .fetch_optional(&mut *tx)
            .await?;
            let Some(expires_at) = expires_at else {
                return Ok(Advance::InvalidApprover);
            };
            crate::notifications::enqueue(&mut tx, tenant, claim.id, node).await?;
            expires_at
        }
    };

    let expired = sqlx::query(
        "UPDATE run_approvals SET status = 'timeout', decided_at = expires_at
          WHERE tenant_id = $1 AND run_id = $2 AND node_id = $3
            AND expires_at <= statement_timestamp()",
    )
    .bind(tenant)
    .bind(claim.id)
    .bind(node)
    .execute(&mut *tx)
    .await?;
    if expired.rows_affected() != 0 {
        tx.commit().await?;
        return Ok(Advance::Resolved(Status::Timeout));
    }

    queue::set_node(
        &mut *tx,
        claim,
        node,
        RunStatus::Waiting,
        None,
        Some(expires_at),
        None,
    )
    .await?;
    sqlx::query(
        "UPDATE runs SET status = 'waiting', run_after = $3, worker_id = NULL
          WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant)
    .bind(claim.id)
    .bind(expires_at)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Advance::Parked)
}

#[derive(Debug, sqlx::FromRow)]
pub struct Review {
    pub id: Uuid,
    pub flow_id: Uuid,
    pub flow_name: String,
    pub flow_version: Option<i64>,
    pub published_version: Option<i64>,
    pub unsaved_draft: bool,
    pub mode: String,
    pub extended: bool,
    pub outcome_key: Option<String>,
    pub run_id: Uuid,
    pub node_id: String,
    pub prompt: String,
    pub status: Status,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub decided_by: Option<Uuid>,
    pub decided_at: Option<DateTime<Utc>>,
}

pub const PAGE_SIZE: usize = 30;

#[derive(Clone, Copy)]
pub enum InboxTab {
    Pending,
    Completed,
    Expired,
}

macro_rules! review_query {
    ($extra:literal, $filter:expr) => { concat!(
        "SELECT a.id, r.flow_id, coalesce(v.name, f.name) AS flow_name, a.run_id, a.node_id, a.prompt,
                r.flow_version, f.published_version, coalesce(r.unsaved_draft,false) AS unsaved_draft,
                r.mode, a.review IS NOT NULL AS extended, a.outcome_key,
                a.created_at, a.expires_at, a.decided_by,
                CASE WHEN a.status <> 'pending' THEN a.status
                     WHEN r.cancel_requested OR r.status IN ('failed', 'cancelled', 'succeeded') THEN 'closed'
                     WHEN a.expires_at <= statement_timestamp() THEN 'timeout'
                     ELSE 'pending' END AS status,
                CASE WHEN a.decided_at IS NOT NULL THEN a.decided_at
                     WHEN a.expires_at <= statement_timestamp() AND NOT r.cancel_requested
                      AND (r.finished_at IS NULL OR r.finished_at >= a.expires_at) THEN a.expires_at
                     ELSE r.finished_at END AS decided_at", $extra, "
           FROM run_approvals a JOIN runs r ON r.tenant_id = a.tenant_id AND r.id = a.run_id
           JOIN flows f ON f.tenant_id = r.tenant_id AND f.id = r.flow_id
           LEFT JOIN flow_versions v ON v.tenant_id=r.tenant_id AND v.flow_id=r.flow_id AND v.version=r.flow_version
           JOIN memberships m ON m.tenant_id=a.tenant_id AND m.user_id=a.approver_id AND m.role <> 'viewer'
          WHERE a.tenant_id = $1 AND a.approver_id = $2 AND ", $filter)
    };
}

#[derive(sqlx::FromRow)]
pub struct Detail {
    #[sqlx(flatten)]
    pub row: Review,
    pub stored: Option<Json<Stored>>,
    pub definition: Option<Value>,
}

pub async fn get(pool: &PgPool, tenant: Uuid, user: Uuid, id: Uuid) -> Result<Option<Detail>> {
    Ok(sqlx::query_as(review_query!(
        ", a.review AS stored, r.definition",
        "a.id=$3"
    ))
    .bind(tenant)
    .bind(user)
    .bind(id)
    .fetch_optional(pool)
    .await?)
}

pub async fn list(
    pool: &PgPool,
    tenant: Uuid,
    user: Uuid,
    run_id: Option<Uuid>,
    offset: u32,
) -> Result<Vec<Review>> {
    Ok(sqlx::query_as(review_query!(
        "",
        "($3::uuid IS NULL OR a.run_id = $3)
          ORDER BY (a.status = 'pending' AND a.expires_at > statement_timestamp()
                    AND NOT r.cancel_requested AND r.status = 'waiting') DESC,
                   a.created_at DESC, a.id DESC
          LIMIT $4 OFFSET $5"
    ))
    .bind(tenant)
    .bind(user)
    .bind(run_id)
    .bind(PAGE_SIZE as i64 + 1)
    .bind(i64::from(offset))
    .fetch_all(pool)
    .await?)
}

/// Filter before applying the page boundary. Use the same effective status
/// as the review, even before a worker has persisted a timeout or closure.
pub async fn list_tab(
    pool: &PgPool,
    tenant: Uuid,
    user: Uuid,
    run_id: Option<Uuid>,
    offset: u32,
    tab: InboxTab,
) -> Result<Vec<Review>> {
    macro_rules! page {
        ($condition:literal, $statuses:literal) => {
            concat!(
                "SELECT * FROM (",
                review_query!(
                    "",
                    concat!(
                        "($3::uuid IS NULL OR a.run_id=$3) AND r.agent_preview IS NULL AND ",
                        $condition
                    )
                ),
                ") inbox WHERE status IN (",
                $statuses,
                ")
                 ORDER BY created_at DESC, id DESC LIMIT $4 OFFSET $5"
            )
        };
    }
    let query = match tab {
        InboxTab::Pending => page!(
            "a.status='pending' AND r.status='waiting' AND EXISTS (
               SELECT FROM node_runs n WHERE n.tenant_id=a.tenant_id AND n.run_id=a.run_id
                 AND n.node_id=a.node_id AND n.status='waiting')",
            "'pending'"
        ),
        InboxTab::Completed => page!("true", "'approved','rejected','custom'"),
        InboxTab::Expired => page!("true", "'timeout','closed'"),
    };
    Ok(sqlx::query_as(query)
        .bind(tenant)
        .bind(user)
        .bind(run_id)
        .bind(PAGE_SIZE as i64 + 1)
        .bind(i64::from(offset))
        .fetch_all(pool)
        .await?)
}

macro_rules! pending {
    () => {
        " FROM run_approvals a JOIN runs r ON r.tenant_id=a.tenant_id AND r.id=a.run_id
           WHERE a.tenant_id=$1 AND r.flow_id=$2 AND r.mode = 'trigger' AND r.agent_preview IS NULL
             AND r.status='waiting' AND NOT r.cancel_requested
             AND a.status='pending' AND a.expires_at > statement_timestamp()"
    };
}

pub async fn pending_count(pool: &PgPool, tenant: Uuid, flow: Uuid) -> Result<i64> {
    Ok(sqlx::query_scalar(concat!("SELECT count(*)", pending!()))
        .bind(tenant)
        .bind(flow)
        .fetch_one(pool)
        .await?)
}

pub async fn pending_runs(
    pool: &PgPool,
    tenant: Uuid,
    flow: Uuid,
    offset: u32,
) -> Result<Vec<(Uuid, Option<i64>, DateTime<Utc>)>> {
    Ok(sqlx::query_as(concat!(
        "SELECT r.id,r.flow_version,min(a.expires_at)",
        pending!(),
        " GROUP BY r.id,r.flow_version ORDER BY min(a.expires_at),r.id LIMIT $3 OFFSET $4"
    ))
    .bind(tenant)
    .bind(flow)
    .bind(PAGE_SIZE as i64 + 1)
    .bind(i64::from(offset))
    .fetch_all(pool)
    .await?)
}

pub struct Submission {
    pub outcome: String,
    pub answers: Vec<(String, Value)>,
}

impl Submission {
    fn validate(self, review: &Stored) -> std::result::Result<(Status, String, Value), String> {
        review.review.validate()?;
        let selected = review
            .review
            .outcomes
            .iter()
            .find(|o| o.key == self.outcome && o.key != "timeout")
            .ok_or("choose a configured decision")?;
        let mut values = Map::new();
        for (key, value) in self.answers {
            if !selected.fields.iter().any(|f| f.key == key) || values.insert(key, value).is_some()
            {
                return Err("unknown or duplicate approval field".into());
            }
        }
        for field in &selected.fields {
            if !valid_answer(field, values.get(&field.key)) {
                return Err(format!("invalid or missing field: {}", field.key));
            }
        }
        if serde_json::to_vec(&values).map_or(true, |bytes| bytes.len() > 8192) {
            return Err("approval answers exceed 8 KiB".into());
        }
        let status = match self.outcome.as_str() {
            "approved" => Status::Approved,
            "rejected" => Status::Rejected,
            _ => Status::Custom,
        };
        Ok((status, self.outcome, Value::Object(values)))
    }
}

fn valid_answer(f: &Field, value: Option<&Value>) -> bool {
    let Some(value) = value else {
        return !f.required;
    };
    match f.kind.as_str() {
        "text" | "longText" => value.as_str().is_some_and(|s| {
            !s.contains('\0')
                && (!f.required || !s.trim().is_empty())
                && s.len() <= if f.kind == "text" { 256 } else { 2048 }
        }),
        "choice" => f.choices.iter().any(|c| value.as_str() == Some(&c.key)),
        "date" => value.as_str().is_some_and(|s| {
            s.len() == 10
                && !s.starts_with("0000")
                && chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d")
                    .is_ok_and(|d| d.to_string() == s)
        }),
        "number" => value.as_f64().is_some_and(|n| {
            n.is_finite() && f.min.is_none_or(|m| n >= m) && f.max.is_none_or(|m| n <= m)
        }),
        "checkbox" => value.as_bool().is_some_and(|b| b || !f.required),
        _ => false,
    }
}

enum Action {
    Legacy(Decision),
    Submit(Submission),
}

#[test]
fn answers_are_typed_and_scoped_to_the_chosen_outcome() {
    use serde_json::json;
    let stored=Stored{item_count:2,review:wormation_engine::approval::Review::from_config(&json!({
        "review":{"includeAnswers":true,"outcomes":[{"key":"approved","label":"Approve","fields":[
            {"key":"amount","kind":"number","label":"Amount","min":0,"max":5},
            {"key":"ack","kind":"checkbox","label":"Confirmed","required":true},
            {"key":"copy","kind":"checkbox","label":"Send copy"},
            {"key":"reason","kind":"text","label":"Reason"},
            {"key":"date","kind":"date","label":"Date"},
            {"key":"region","kind":"choice","label":"Region","choices":[{"key":"de","label":"Germany"},{"key":"it","label":"Italy"}]}
        ]}]}
    })).unwrap()};
    let validate = |key: &str, value| {
        Submission {
            outcome: "approved".into(),
            answers: vec![("ack".into(), json!(true)), (key.to_owned(), value)],
        }
        .validate(&stored)
    };
    for (key, value) in [
        ("amount", json!("0")),
        ("amount", json!(6)),
        ("amount", json!(-1)),
        ("date", json!("2026-02-29")),
        ("ack", json!(true)),
        ("region", json!("fr")),
        ("reason", json!("é".repeat(129))),
        ("other", Value::Null),
    ] {
        assert!(validate(key, value).is_err());
    }
    for (key, value) in [
        ("amount", json!(0)),
        ("amount", json!(5)),
        ("copy", json!(false)),
        ("date", json!("2024-02-29")),
        ("region", json!("it")),
    ] {
        assert_eq!(validate(key, value.clone()).unwrap().2[key], value);
    }
    assert!(
        Submission {
            outcome: "approved".into(),
            answers: vec![("ack".into(), json!(false))]
        }
        .validate(&stored)
        .is_err()
    );
}

pub async fn decide(
    pool: &PgPool,
    tenant: Uuid,
    user: Uuid,
    approval: Uuid,
    decision: Decision,
) -> Result<DecisionResult> {
    decide_assigned(pool, tenant, user, approval, Action::Legacy(decision)).await
}

pub async fn submit(
    pool: &PgPool,
    tenant: Uuid,
    user: Uuid,
    approval: Uuid,
    data: Submission,
) -> Result<DecisionResult> {
    decide_assigned(pool, tenant, user, approval, Action::Submit(data)).await
}

async fn decide_assigned(
    pool: &PgPool,
    tenant: Uuid,
    user: Uuid,
    approval: Uuid,
    decision: Action,
) -> Result<DecisionResult> {
    let mut tx = pool.begin().await?;
    let run: Option<Uuid> = sqlx::query_scalar(
        "SELECT r.id FROM run_approvals a JOIN runs r
              ON r.tenant_id = a.tenant_id AND r.id = a.run_id
           JOIN memberships m ON m.tenant_id = a.tenant_id AND m.user_id = a.approver_id
          WHERE a.tenant_id = $1 AND a.id = $2 AND a.approver_id = $3 AND m.role <> 'viewer'
          FOR UPDATE OF r FOR SHARE OF m",
    )
    .bind(tenant)
    .bind(approval)
    .bind(user)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(run) = run else {
        return Ok(DecisionResult::Unavailable);
    };
    record(tx, tenant, run, user, approval, decision).await
}

pub async fn discord_link(
    pool: &PgPool,
    tenant: Uuid,
    application: &str,
    email: &str,
    discord_user: &str,
) -> Result<bool> {
    let result = sqlx::query(
        "INSERT INTO discord_approval_links (tenant_id, application_id, discord_user_id, user_id)
         SELECT m.tenant_id, $2, $4, m.user_id
           FROM memberships m JOIN users u ON u.id = m.user_id
          WHERE m.tenant_id = $1 AND lower(u.email) = lower($3) AND m.role <> 'viewer'
         ON CONFLICT (tenant_id, application_id, user_id) DO UPDATE
            SET discord_user_id = EXCLUDED.discord_user_id",
    )
    .bind(tenant)
    .bind(application)
    .bind(email)
    .bind(discord_user)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() != 0)
}

pub async fn discord_unlink(
    pool: &PgPool,
    tenant: Uuid,
    application: &str,
    discord_user: &str,
) -> Result<bool> {
    let result = sqlx::query(
        "DELETE FROM discord_approval_links
          WHERE tenant_id = $1 AND application_id = $2 AND discord_user_id = $3",
    )
    .bind(tenant)
    .bind(application)
    .bind(discord_user)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() != 0)
}

/// Reserve a stable reference before a notification is sent. The target must
/// be an Approval in the same run snapshot.
pub async fn discord_button(
    pool: &PgPool,
    tenant: Uuid,
    run: Uuid,
    approval_node: &str,
) -> Result<Option<Uuid>> {
    Ok(sqlx::query_scalar(
        "INSERT INTO discord_approval_buttons (tenant_id, run_id, node_id)
         SELECT r.tenant_id, r.id, $3 FROM runs r
          WHERE r.tenant_id = $1 AND r.id = $2 AND r.status = 'running' AND NOT r.cancel_requested
            AND r.definition->'nodes' @> jsonb_build_array(jsonb_build_object('id', $3::text, 'type', $4::text))
         ON CONFLICT (tenant_id, run_id, node_id) DO UPDATE SET node_id = EXCLUDED.node_id
         RETURNING id",
    )
    .bind(tenant)
    .bind(run)
    .bind(approval_node)
    .bind(wormation_engine::APPROVAL_KIND)
    .fetch_optional(pool)
    .await?)
}

pub async fn decide_from_discord(
    pool: &PgPool,
    tenant: Uuid,
    application: &str,
    discord_user: &str,
    button: Uuid,
    decision: Decision,
) -> Result<DecisionResult> {
    let mut tx = pool.begin().await?;
    let target: Option<(Uuid, Uuid, Uuid)> = sqlx::query_as(
        "SELECT r.id, a.approver_id, a.id
           FROM discord_approval_buttons b
           JOIN run_approvals a ON a.tenant_id = b.tenant_id AND a.run_id = b.run_id AND a.node_id = b.node_id
           JOIN runs r ON r.tenant_id = a.tenant_id AND r.id = a.run_id
           JOIN memberships m ON m.tenant_id = a.tenant_id AND m.user_id = a.approver_id
           JOIN discord_approval_links l ON l.tenant_id = m.tenant_id AND l.user_id = m.user_id
          WHERE b.tenant_id = $1 AND b.id = $2 AND l.application_id = $3 AND l.discord_user_id = $4
            AND m.role <> 'viewer'
           FOR UPDATE OF r FOR SHARE OF m, l",
    )
    .bind(tenant)
    .bind(button)
    .bind(application)
    .bind(discord_user)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((run, user, approval)) = target else {
        return Ok(DecisionResult::Unavailable);
    };
    record(tx, tenant, run, user, approval, Action::Legacy(decision)).await
}

async fn record(
    mut tx: sqlx::Transaction<'_, sqlx::Postgres>,
    tenant: Uuid,
    run: Uuid,
    user: Uuid,
    approval: Uuid,
    decision: Action,
) -> Result<DecisionResult> {
    let schema: Option<Option<Json<Stored>>> = sqlx::query_scalar(
        "SELECT review FROM run_approvals WHERE tenant_id=$1 AND id=$2 AND run_id=$3
          AND status='pending' AND expires_at>statement_timestamp() FOR UPDATE",
    )
    .bind(tenant)
    .bind(approval)
    .bind(run)
    .fetch_optional(&mut *tx)
    .await?;
    let (status, key, answers) = match (schema, decision) {
        (None, _) => return Ok(DecisionResult::Closed),
        (Some(None), Action::Legacy(d)) => (
            match d {
                Decision::Approve => Status::Approved,
                Decision::Reject => Status::Rejected,
            },
            None,
            None,
        ),
        (Some(Some(schema)), Action::Submit(data)) => match data.validate(&schema) {
            Ok((s, k, a)) => (s, Some(k), Some(a)),
            Err(message) => return Ok(DecisionResult::Invalid(message)),
        },
        _ => return Ok(DecisionResult::RequiresInbox),
    };
    let changed = sqlx::query(
        "UPDATE run_approvals a SET status = $4, decided_by = $3, decided_at = statement_timestamp(),
                                    outcome_key=$5, answers=$6
          FROM runs r, node_runs n
          WHERE a.tenant_id = $1 AND a.id = $2 AND a.status = 'pending'
            AND a.expires_at > statement_timestamp()
            AND r.tenant_id = a.tenant_id AND r.id = a.run_id
            AND r.status = 'waiting' AND NOT r.cancel_requested
            AND n.tenant_id = a.tenant_id AND n.run_id = a.run_id AND n.node_id = a.node_id
            AND n.status = 'waiting'",
    )
    .bind(tenant)
    .bind(approval)
    .bind(user)
    .bind(status)
    .bind(key)
    .bind(answers)
    .execute(&mut *tx)
    .await?;
    if changed.rows_affected() == 0 {
        return Ok(DecisionResult::Closed);
    }
    sqlx::query("UPDATE runs SET run_after = now() WHERE tenant_id = $1 AND id = $2")
        .bind(tenant)
        .bind(run)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(DecisionResult::Recorded)
}
