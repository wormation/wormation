use super::{RunApi, VersionApi, pb};
use pb::{run_service_server::RunService, version_service_server::VersionService};
use tonic::{Code, Request};
use wormation_auth::{Principal, Role};
use wormation_db::{DEFAULT_TENANT_ID as TENANT, PgPool, Uuid, flows, recovery};

fn request<T>(message: T, role: Role) -> Request<T> {
    let mut req = Request::new(message);
    req.extensions_mut().insert(Principal {
        user_id: None,
        tenant_id: TENANT,
        email: String::new(),
        display_name: String::new(),
        api_token: None,
        role,
        super_admin: false,
    });
    req
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn execution_cleanup_rpc_keeps_totals_and_removes_only_reviewed_details(pool: PgPool) {
    let api = RunApi::new(
        crate::webhooks::tests::state(&pool),
        std::sync::Arc::new(wormation_notifications::Channels::configured(None)),
    );
    let flow = flows::save(
        &pool,
        TENANT,
        flows::Save {
            id: None,
            name: "Orders",
            definition: &wormation_app::flows::default_definition(),
            enabled: false,
            settings: None,
            credentials: &[],
            registrations: &[],
        },
    )
    .await
    .unwrap()
    .unwrap()
    .id;
    sqlx::query("UPDATE tenant_settings SET legacy_history=false,history_limits='{\"successCount\":1}' WHERE tenant_id=$1")
        .bind(TENANT).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO runs(tenant_id,flow_id,trigger,definition,status,created_at,finished_at)
        SELECT $1,$2,'manual','{}','succeeded',now()-n*interval '1 minute',now() FROM generate_series(1,2)n")
        .bind(TENANT).bind(flow).execute(&pool).await.unwrap();
    let preview = |role| {
        api.preview_execution_cleanup(request(
            pb::PreviewExecutionCleanupRequest {
                flow_id: flow.to_string(),
            },
            role,
        ))
    };
    assert_eq!(
        preview(Role::Viewer).await.unwrap_err().code(),
        Code::PermissionDenied
    );
    let review = preview(Role::Operator)
        .await
        .unwrap()
        .into_inner()
        .review
        .unwrap();
    assert_eq!(review.runs.len(), 2);
    let apply = |role, ignore_retention| {
        api.clean_up_executions(request(
            pb::CleanUpExecutionsRequest {
                review: Some(review.clone()),
                confirm: true,
                ignore_retention,
            },
            role,
        ))
    };
    assert_eq!(
        apply(Role::Editor, true).await.unwrap_err().code(),
        Code::PermissionDenied
    );
    assert_eq!(
        apply(Role::Admin, false).await.unwrap_err().code(),
        Code::InvalidArgument
    );
    assert_eq!(
        apply(Role::Admin, true).await.unwrap().into_inner().deleted,
        2
    );
    assert_eq!(
        apply(Role::Admin, true).await.unwrap_err().code(),
        Code::FailedPrecondition
    );
    let page = api
        .list_executions(request(
            pb::ListExecutionsRequest {
                flow_id: flow.to_string(),
                ..Default::default()
            },
            Role::Operator,
        ))
        .await
        .unwrap()
        .into_inner();
    let summary = page.summary.unwrap();
    assert_eq!(
        (summary.total, summary.succeeded, summary.expired),
        (2, 2, 2)
    );
    assert!(page.executions.is_empty());
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn cleanup_rpc_rechecks_the_review_and_restores_as_a_new_draft(pool: PgPool) {
    let mut state = crate::webhooks::tests::state(&pool);
    state.registry = wormation_nodes::Registry::with_builtins(&Default::default());
    let api = VersionApi(state);
    let definition = serde_json::from_value(serde_json::json!({
        "nodes":[{"id":"start","type":"trigger.start"}]
    }))
    .unwrap();
    let save = |id| {
        flows::save(
            &pool,
            TENANT,
            flows::Save {
                id,
                name: "Orders",
                definition: &definition,
                enabled: true,
                settings: None,
                credentials: &[],
                registrations: &[],
            },
        )
    };
    let flow = save(None).await.unwrap().unwrap().id;
    sqlx::query("UPDATE tenant_settings SET legacy_history=false,history_limits='{\"revisions\":1}' WHERE tenant_id=$1")
        .bind(TENANT).execute(&pool).await.unwrap();
    let preview = |id: Uuid| {
        api.preview_revision_cleanup(request(
            pb::PreviewRevisionCleanupRequest {
                flow_id: id.to_string(),
                pins_after: 0,
            },
            Role::Viewer,
        ))
    };
    let apply = |review, confirm, role| {
        api.clean_up_revisions(request(
            pb::CleanUpRevisionsRequest {
                review,
                confirm,
                ignore_retention: true,
            },
            role,
        ))
    };
    assert_eq!(
        preview(Uuid::new_v4()).await.unwrap_err().code(),
        Code::NotFound
    );
    assert_eq!(
        apply(None, true, Role::Editor).await.unwrap_err().code(),
        Code::InvalidArgument
    );
    save(Some(flow)).await.unwrap().unwrap();
    save(Some(flow)).await.unwrap().unwrap();
    let review = preview(flow).await.unwrap().into_inner().review.unwrap();
    assert_eq!(review.versions, [2]);
    assert_eq!(
        api.clean_up_revisions(request(
            pb::CleanUpRevisionsRequest {
                review: Some(review.clone()),
                confirm: true,
                ignore_retention: false,
            },
            Role::Editor
        ))
        .await
        .unwrap_err()
        .code(),
        Code::InvalidArgument
    );
    assert_eq!(
        apply(Some(review.clone()), true, Role::Viewer)
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    assert_eq!(
        apply(Some(review.clone()), false, Role::Editor)
            .await
            .unwrap_err()
            .code(),
        Code::InvalidArgument
    );
    let op = recovery::freeze(&pool, TENANT, Uuid::new_v4(), &[0; 32], false)
        .await
        .unwrap();
    assert_eq!(
        preview(flow).await.unwrap_err().code(),
        Code::FailedPrecondition
    );
    assert_eq!(
        apply(Some(review.clone()), true, Role::Editor)
            .await
            .unwrap_err()
            .code(),
        Code::FailedPrecondition
    );
    let mut tx = pool.begin().await.unwrap();
    recovery::release(&mut tx, TENANT, op).await.unwrap();
    tx.commit().await.unwrap();
    save(Some(flow)).await.unwrap().unwrap();
    assert_eq!(
        apply(Some(review), true, Role::Editor)
            .await
            .unwrap_err()
            .code(),
        Code::FailedPrecondition
    );
    let fresh = preview(flow).await.unwrap().into_inner().review.unwrap();
    assert_eq!(fresh.versions, [2, 3]);
    assert_eq!(
        apply(Some(fresh), true, Role::Editor)
            .await
            .unwrap()
            .into_inner()
            .deleted,
        2
    );
    let restored = api
        .restore_version(request(
            pb::RestoreVersionRequest {
                flow_id: flow.to_string(),
                version: 1,
                expected_draft_version: 4,
            },
            Role::Editor,
        ))
        .await
        .unwrap()
        .into_inner()
        .flow
        .unwrap();
    assert_eq!((restored.draft_version, restored.published_version), (5, 1));
}
