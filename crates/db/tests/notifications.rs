use serde_json::json;
use wormation_db::{
    DEFAULT_TENANT_ID as TENANT, PgPool, Uuid, approvals, flows,
    notifications::{self as notices, Member, Outcome},
    queue::{self, RunMode},
    users,
};

async fn member(pool: &PgPool) -> Member {
    let user = users::create(pool, TENANT, "manager@example.test", "Manager", "fixture")
        .await
        .unwrap();
    Member {
        tenant: TENANT,
        user: user.id,
    }
}

async fn park(pool: &PgPool, mode: RunMode) -> Uuid {
    park_for(pool, mode, 604800).await
}

async fn park_for(pool: &PgPool, mode: RunMode, timeout_seconds: i32) -> Uuid {
    let flow = flows::save(
        pool,
        TENANT,
        flows::Save {
            id: None,
            name: "Purchase",
            definition: &Default::default(),
            enabled: true,
            settings: None,
            credentials: &[],
            registrations: &[],
        },
    )
    .await
    .unwrap()
    .unwrap();
    let id = queue::enqueue(
        pool,
        TENANT,
        flow.id,
        queue::Start::new("test", mode),
        &json!({}),
        None,
    )
    .await
    .unwrap()
    .unwrap();
    let claim = queue::claim_next(pool, "notification-test")
        .await
        .unwrap()
        .unwrap()
        .claim();
    assert_eq!(claim.id, id);
    let result = approvals::advance(
        pool,
        TENANT,
        claim,
        "manager",
        approvals::Request {
            approver_email: "manager@example.test",
            prompt: "PR-1044",
            timeout_seconds,
        },
        None,
    )
    .await
    .unwrap();
    assert!(matches!(result, approvals::Advance::Parked));
    id
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn browser_consent_is_per_tenant_and_logout_revokes_all_bindings(pool: PgPool) {
    let m = member(&pool).await;
    let other = Member {
        tenant: wormation_db::team::create_tenant(&pool, m.user, "second", "Second")
            .await
            .unwrap()
            .unwrap(),
        user: m.user,
    };
    let device = Uuid::new_v4();
    m.register(&pool, device, b"one").await.unwrap();
    let prefs = other.preferences(&pool, device).await.unwrap();
    assert!(!prefs.push && prefs.device_in_use);
    other.register(&pool, device, b"two").await.unwrap();
    let run = park(&pool, RunMode::Trigger).await;
    let job = notices::claim(&pool, false, true).await.unwrap().unwrap();
    m.disable(&pool, Some(device)).await.unwrap();
    assert!(job.prepare(&pool).await.unwrap().is_none());
    assert!(other.preferences(&pool, device).await.unwrap().push);
    assert!(
        notices::summary(&pool, other.tenant, other.user)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        notices::summary(&pool, TENANT, m.user).await.unwrap()[0].run_id,
        run
    );
    m.register(&pool, device, b"new").await.unwrap();
    assert!(notices::claim(&pool, false, true).await.unwrap().is_none());
    notices::logout(&pool, m.user, device).await.unwrap();
    assert!(
        !other
            .preferences(&pool, device)
            .await
            .unwrap()
            .device_in_use
    );
    assert!(!m.preferences(&pool, device).await.unwrap().push);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn replay_keeps_one_notice_and_preview_is_never_actionable(pool: PgPool) {
    let m = member(&pool).await;
    m.register(&pool, Uuid::new_v4(), b"one").await.unwrap();
    let preview = park(&pool, RunMode::Manual).await;
    sqlx::query(
        "UPDATE runs SET agent_preview='{}',stop_node='manager' WHERE tenant_id=$1 AND id=$2",
    )
    .bind(TENANT)
    .bind(preview)
    .execute(&pool)
    .await
    .unwrap();
    assert!(
        notices::summary(&pool, TENANT, m.user)
            .await
            .unwrap()
            .is_empty()
    );
    let run = park(&pool, RunMode::Trigger).await;
    sqlx::query("UPDATE runs SET run_after=now() WHERE tenant_id=$1 AND id=$2")
        .bind(TENANT)
        .bind(run)
        .execute(&pool)
        .await
        .unwrap();
    let claim = queue::claim_next(&pool, "recovery")
        .await
        .unwrap()
        .unwrap()
        .claim();
    assert_eq!(claim.id, run);
    let replay = approvals::advance(
        &pool,
        TENANT,
        claim,
        "manager",
        approvals::Request {
            approver_email: "manager@example.test",
            prompt: "PR-1044",
            timeout_seconds: 604800,
        },
        None,
    )
    .await
    .unwrap();
    assert_eq!(replay, approvals::Advance::Parked);
    let job = notices::claim(&pool, false, true).await.unwrap().unwrap();
    assert_eq!(job.prepare(&pool).await.unwrap().unwrap().run_id, run);
    job.finish(&pool, Outcome::Accepted).await.unwrap();
    assert!(notices::claim(&pool, true, true).await.unwrap().is_none());
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn opt_in_only_applies_to_future_assignments_and_retry_stops_on_decision(pool: PgPool) {
    let m = member(&pool).await;
    park(&pool, RunMode::Trigger).await;
    let device = Uuid::new_v4();
    m.register(&pool, device, b"sealed").await.unwrap();
    m.reminder(&pool, Some(device), true).await.unwrap();
    assert!(notices::claim(&pool, true, true).await.unwrap().is_none());
    let run = park_for(&pool, RunMode::Trigger, 48 * 3600).await;
    let job = notices::claim(&pool, false, true).await.unwrap().unwrap();
    assert_eq!(job.prepare(&pool).await.unwrap().unwrap().run_id, run);
    job.finish(&pool, Outcome::Retry).await.unwrap();
    assert_eq!(
        sqlx::query("UPDATE notification_deliveries SET due_at=now() WHERE tenant_id=$1")
            .bind(TENANT)
            .execute(&pool)
            .await
            .unwrap()
            .rows_affected(),
        1
    );
    let retry = notices::claim(&pool, false, true).await.unwrap().unwrap();
    assert_eq!(
        approvals::decide(
            &pool,
            TENANT,
            m.user,
            job.approval_id,
            approvals::Decision::Approve
        )
        .await
        .unwrap(),
        approvals::DecisionResult::Recorded
    );
    assert!(retry.prepare(&pool).await.unwrap().is_none());
    assert!(notices::claim(&pool, true, true).await.unwrap().is_none());
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn bursts_defer_without_consuming_attempts_and_failure_never_wakes_the_run(pool: PgPool) {
    let m = member(&pool).await;
    let device = Uuid::new_v4();
    m.register(&pool, device, b"sealed").await.unwrap();
    let id = park(&pool, RunMode::Trigger).await;
    sqlx::query("INSERT INTO notification_rates(tenant_id,user_id,bucket,used) VALUES ($1,$2,date_trunc('minute',now()),30)")
        .bind(TENANT).bind(m.user).execute(&pool).await.unwrap();
    let deferred = notices::claim(&pool, false, true).await.unwrap().unwrap();
    assert!(deferred.prepare(&pool).await.unwrap().is_none());
    assert!(notices::claim(&pool, false, true).await.unwrap().is_none());
    sqlx::query("DELETE FROM notification_rates WHERE tenant_id=$1")
        .bind(TENANT)
        .execute(&pool)
        .await
        .unwrap();
    for attempt in 0..5 {
        sqlx::query("UPDATE notification_deliveries SET due_at=now() WHERE tenant_id=$1")
            .bind(TENANT)
            .execute(&pool)
            .await
            .unwrap();
        let job = notices::claim(&pool, false, true).await.unwrap().unwrap();
        assert_eq!(job.attempts, attempt);
        assert!(job.prepare(&pool).await.unwrap().is_some());
        job.finish(&pool, Outcome::Retry).await.unwrap();
    }
    assert!(m.preferences(&pool, device).await.unwrap().push_failed);
    assert_eq!(
        notices::summary(&pool, TENANT, m.user).await.unwrap()[0].run_id,
        id
    );
    assert!(
        queue::claim_next(&pool, "another-worker")
            .await
            .unwrap()
            .is_none()
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn inbox_cap_expiry_and_retention(pool: PgPool) {
    use approvals::{InboxTab, list_tab};
    let m = member(&pool).await;
    let device = Uuid::new_v4();
    m.register(&pool, device, b"sealed").await.unwrap();
    let run = park(&pool, RunMode::Trigger).await;
    sqlx::query(
        "WITH n AS (
        INSERT INTO node_runs(tenant_id,run_id,node_id,status,resume_at)
        SELECT $1,$2,'test_'||i,'waiting',now()+interval '1 hour' FROM generate_series(1,105) i
        RETURNING node_id)
        INSERT INTO run_approvals(tenant_id,run_id,node_id,approver_id,prompt,expires_at)
        SELECT $1,$2,node_id,$3,'test',now()+interval '1 hour' FROM n",
    )
    .bind(TENANT)
    .bind(run)
    .bind(m.user)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        notices::summary(&pool, TENANT, m.user).await.unwrap().len(),
        100
    );
    let first = list_tab(&pool, TENANT, m.user, None, 0, InboxTab::Pending)
        .await
        .unwrap();
    assert_eq!(first.len(), approvals::PAGE_SIZE + 1);
    let second = list_tab(&pool, TENANT, m.user, Some(run), 30, InboxTab::Pending)
        .await
        .unwrap();
    assert_eq!(second[0].id, first[30].id);
    // Interleave completed rows with pending rows in creation order.
    sqlx::query(
        "UPDATE run_approvals SET status='rejected',decided_by=$2,decided_at=now()
        WHERE tenant_id=$1 AND node_id LIKE 'test_%' AND right(node_id,1) IN ('2','4','6','8','0')",
    )
    .bind(TENANT)
    .bind(m.user)
    .execute(&pool)
    .await
    .unwrap();
    let completed = list_tab(&pool, TENANT, m.user, Some(run), 30, InboxTab::Completed)
        .await
        .unwrap();
    assert_eq!(completed.len(), 22);
    assert!(
        completed
            .iter()
            .all(|row| row.status == approvals::Status::Rejected)
    );
    assert_eq!(completed[0].preview, "");
    sqlx::query("UPDATE run_approvals SET review=$3,outcome_key='rejected',answers='{}' WHERE tenant_id=$1 AND id=$2")
        .bind(TENANT)
        .bind(completed[0].id)
        .bind(serde_json::json!({"review": {"details": [
            {"label": "Subject", "value": "ü".repeat(300)}, {"label": "From", "value": "Buyer"}
        ]}, "item_count": 1}))
        .execute(&pool)
        .await
        .unwrap();
    let previewed = list_tab(&pool, TENANT, m.user, Some(run), 30, InboxTab::Completed)
        .await
        .unwrap();
    assert_eq!(previewed[0].preview, "ü".repeat(200));
    assert!(
        list_tab(&pool, TENANT, Uuid::new_v4(), None, 0, InboxTab::Completed)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        list_tab(
            &pool,
            TENANT,
            m.user,
            Some(Uuid::new_v4()),
            0,
            InboxTab::Pending
        )
        .await
        .unwrap()
        .is_empty()
    );
    assert!(
        list_tab(&pool, TENANT, m.user, None, 0, InboxTab::Expired)
            .await
            .unwrap()
            .is_empty()
    );
    sqlx::query("UPDATE run_approvals SET expires_at=now() WHERE tenant_id=$1")
        .bind(TENANT)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        list_tab(&pool, TENANT, m.user, None, 0, InboxTab::Pending)
            .await
            .unwrap()
            .is_empty()
    );
    let expired = list_tab(&pool, TENANT, m.user, None, 30, InboxTab::Expired)
        .await
        .unwrap();
    assert_eq!(expired.len(), 24);
    assert!(
        expired
            .iter()
            .all(|row| row.status == approvals::Status::Timeout)
    );
    assert!(
        notices::summary(&pool, TENANT, m.user)
            .await
            .unwrap()
            .is_empty()
    );
    let job = notices::claim(&pool, false, true).await.unwrap().unwrap();
    assert!(job.prepare(&pool).await.unwrap().is_none());
    sqlx::query("DELETE FROM runs WHERE tenant_id=$1 AND id=$2")
        .bind(TENANT)
        .bind(run)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM notification_deliveries")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn approval_delivery_lease_and_reminder(pool: PgPool) {
    let m = member(&pool).await;
    let device = Uuid::new_v4();
    assert!(m.issue(&pool, b"digest").await.unwrap().is_some());
    assert!(m.issue(&pool, b"other").await.unwrap().is_none());
    assert!(!m.verify(&pool, b"bad").await.unwrap());
    assert!(m.verify(&pool, b"digest").await.unwrap());
    assert!(!m.verify(&pool, b"digest").await.unwrap());
    assert!(m.reminder(&pool, None, true).await.unwrap());
    assert!(m.register(&pool, device, b"sealed").await.unwrap());
    let p = m.preferences(&pool, device).await.unwrap();
    assert!(p.email && p.email_reminder && p.push && !p.push_reminder && !p.pending);
    park(&pool, RunMode::Manual).await;
    assert!(notices::claim(&pool, true, true).await.unwrap().is_none());
    let run = park(&pool, RunMode::Trigger).await;
    let inbox = notices::summary(&pool, TENANT, m.user).await.unwrap();
    assert_eq!(inbox.len(), 2);
    assert_eq!(inbox[0].run_id, run);
    assert!(
        notices::summary(&pool, TENANT, Uuid::new_v4())
            .await
            .unwrap()
            .is_empty()
    );
    let (a, b) = tokio::join!(
        notices::claim(&pool, true, false),
        notices::claim(&pool, true, false)
    );
    let jobs: Vec<_> = [a.unwrap(), b.unwrap()].into_iter().flatten().collect();
    assert_eq!(jobs.len(), 1);
    let lease = &jobs[0];
    assert_eq!(
        lease.prepare(&pool).await.unwrap().unwrap().email,
        "manager@example.test"
    );
    // A replacement dispatcher takes over an expired claim. Only it can finish.
    sqlx::query("UPDATE notification_deliveries SET due_at=now() WHERE lease=$1")
        .bind(lease.lease)
        .execute(&pool)
        .await
        .unwrap();
    let replacement = notices::claim(&pool, true, false).await.unwrap().unwrap();
    lease.finish(&pool, Outcome::Failed).await.unwrap();
    assert!(replacement.prepare(&pool).await.unwrap().is_some());
    replacement.finish(&pool, Outcome::Accepted).await.unwrap();
    assert!(!m.preferences(&pool, device).await.unwrap().email_failed);
    let push = notices::claim(&pool, false, true).await.unwrap().unwrap();
    assert_eq!(
        push.prepare(&pool).await.unwrap().unwrap().device_id,
        Some(device)
    );
    push.finish(&pool, Outcome::Gone).await.unwrap();
    assert!(!m.preferences(&pool, device).await.unwrap().push);
    assert!(notices::claim(&pool, true, true).await.unwrap().is_none());
    sqlx::query(
        "UPDATE notification_deliveries SET due_at=now(),finished_at=finished_at-interval '2 days'",
    )
    .execute(&pool)
    .await
    .unwrap();
    let reminder = notices::claim(&pool, true, false).await.unwrap().unwrap();
    assert!(reminder.reminder && reminder.prepare(&pool).await.unwrap().is_some());
    reminder.finish(&pool, Outcome::Retry).await.unwrap();
    sqlx::query("UPDATE notification_deliveries SET due_at=now()")
        .execute(&pool)
        .await
        .unwrap();
    let retry = notices::claim(&pool, true, false).await.unwrap().unwrap();
    assert_eq!(retry.attempts, 1);
    sqlx::query("UPDATE runs SET cancel_requested=true WHERE id=$1")
        .bind(run)
        .execute(&pool)
        .await
        .unwrap();
    let cancelled = approvals::list_tab(
        &pool,
        TENANT,
        m.user,
        Some(run),
        0,
        approvals::InboxTab::Expired,
    )
    .await
    .unwrap();
    assert_eq!(cancelled[0].status, approvals::Status::Closed);
    assert!(retry.prepare(&pool).await.unwrap().is_none());
    assert_eq!(
        notices::summary(&pool, TENANT, m.user).await.unwrap().len(),
        1
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn consent_belongs_to_mailbox_device_and_membership(pool: PgPool) {
    let m = member(&pool).await;
    let device = Uuid::new_v4();
    m.issue(&pool, b"code").await.unwrap();
    sqlx::query("UPDATE notification_codes SET sent_at=now()-interval '11 minutes'")
        .execute(&pool)
        .await
        .unwrap();
    assert!(!m.verify(&pool, b"code").await.unwrap());
    m.issue(&pool, b"new").await.unwrap();
    assert!(m.verify(&pool, b"new").await.unwrap());
    m.register(&pool, device, b"one").await.unwrap();
    let other = Uuid::new_v4();
    m.register(&pool, other, b"two").await.unwrap();
    assert!(m.test_device(&pool, device).await.unwrap().is_some());
    assert!(m.test_device(&pool, device).await.unwrap().is_none());
    notices::logout(&pool, m.user, device).await.unwrap();
    assert!(!m.preferences(&pool, device).await.unwrap().push);
    sqlx::query("UPDATE users SET email='new@example.test' WHERE id=$1")
        .bind(m.user)
        .execute(&pool)
        .await
        .unwrap();
    let p = m.preferences(&pool, other).await.unwrap();
    assert!(p.push && !p.email);
    sqlx::query("UPDATE memberships SET role='viewer' WHERE tenant_id=$1 AND user_id=$2")
        .bind(TENANT)
        .bind(m.user)
        .execute(&pool)
        .await
        .unwrap();
    assert!(m.preferences(&pool, other).await.is_err());
    sqlx::query("UPDATE memberships SET role='operator' WHERE tenant_id=$1 AND user_id=$2")
        .bind(TENANT)
        .bind(m.user)
        .execute(&pool)
        .await
        .unwrap();
    assert!(!m.preferences(&pool, other).await.unwrap().push);
}
