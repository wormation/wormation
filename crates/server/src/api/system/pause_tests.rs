use super::*;
use tonic::Code;
use wormation_auth::{Principal, Role};
use wormation_db::{DEFAULT_TENANT_ID, Uuid};

fn admin<T>(message: T) -> Request<T> {
    let mut req = Request::new(message);
    req.extensions_mut().insert(Principal {
        user_id: Some(Uuid::new_v4()),
        tenant_id: DEFAULT_TENANT_ID,
        email: String::new(),
        display_name: String::new(),
        api_token: None,
        role: Role::Admin,
        super_admin: true,
    });
    req
}

fn server(pool: &PgPool) -> SystemApi {
    SystemApi::new(
        pool.clone(),
        None,
        None,
        wormation_app::events::RunEvents::start(pool.clone()),
        Default::default(),
    )
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn worker_directory_reports_http_private_network_policy(pool: PgPool) {
    let api = server(&pool);
    for (name, policy) in [
        ("allow", Some(true)),
        ("deny", Some(false)),
        ("legacy", None),
    ] {
        let id = Uuid::new_v4();
        workers::heartbeat(&pool, id, name, "test", None, "", None)
            .await
            .unwrap();
        if let Some(allow) = policy {
            workers::report_capabilities(
                &pool,
                id,
                &[workers::http_private_network_policy(allow).into()],
            )
            .await
            .unwrap();
        }
    }
    let response = api
        .list_workers(admin(pb::ListWorkersRequest {}))
        .await
        .unwrap();
    let policies: Vec<_> = response
        .get_ref()
        .workers
        .iter()
        .map(|w| (w.worker_id.as_str(), w.http_allow_private_networks))
        .collect();
    assert_eq!(
        policies,
        [
            ("allow", Some(true)),
            ("deny", Some(false)),
            ("legacy", None)
        ]
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn protocol_requires_pause_and_ready_workers(pool: PgPool) {
    let api = server(&pool);
    let update = |target: &str| {
        api.activate_plugin_protocol(admin(pb::ActivatePluginProtocolRequest {
            target: target.into(),
        }))
    };
    let list = || api.list_workers(admin(pb::ListWorkersRequest {}));
    let id = Uuid::new_v4();
    assert_eq!(
        update("0.3.0").await.unwrap_err().code(),
        Code::FailedPrecondition
    );
    api.set_installation_pause(admin(pb::SetInstallationPauseRequest {
        paused: true,
        clear_individual: false,
    }))
    .await
    .unwrap();
    workers::heartbeat(&pool, id, "runner", "test", None, "", None)
        .await
        .unwrap();
    workers::report_capabilities(
        &pool,
        id,
        &[
            "host:plugin-protocol:0.3.0".into(),
            workers::PLUGIN_REUSE.into(),
        ],
    )
    .await
    .unwrap();
    let before = list().await.unwrap().into_inner();
    assert_eq!(before.active_plugin_protocol, "0.2.0");
    assert_eq!(before.workers[0].plugin_protocols, ["0.3.0"]);
    assert_eq!(
        update("0.3.0").await.unwrap_err().code(),
        Code::FailedPrecondition
    );
    assert!(!wormation_db::versioned_writes(&pool).await.unwrap());
    let replica = wormation_nodes::Registry::default();
    let service = replica.clone();
    crate::refresh_write_policy(&pool, &replica).await.unwrap();
    assert!(!service.versioned_writes());
    for (claims, stale) in [(1, false), (0, true), (0, false)] {
        sqlx::query(
            "UPDATE worker_registrations SET pause_supported=true, outstanding_claims=$1,
             last_seen_at=CASE WHEN $2 THEN (SELECT changed_at FROM workflow_dispatch_control)
             - interval '1 second' ELSE now() END WHERE instance_id=$3",
        )
        .bind(claims)
        .bind(stale)
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
        if claims > 0 || stale {
            assert_eq!(
                update("0.3.0").await.unwrap_err().code(),
                Code::FailedPrecondition
            );
        }
    }
    assert_eq!(
        update("0.4.0").await.unwrap_err().code(),
        Code::FailedPrecondition
    );
    for unsupported in [
        "UPDATE worker_registrations SET node_capabilities=NULL",
        "UPDATE worker_registrations SET node_capabilities=ARRAY['host:plugin-protocol:0.2.0']",
    ] {
        sqlx::query(unsupported).execute(&pool).await.unwrap();
        assert_eq!(
            update("0.3.0").await.unwrap_err().code(),
            Code::FailedPrecondition
        );
    }
    sqlx::query(
        "UPDATE worker_registrations SET node_capabilities=ARRAY['host:plugin-protocol:0.3.0']",
    )
    .execute(&pool)
    .await
    .unwrap();
    update(&before.supported_plugin_protocol).await.unwrap();
    update("0.3.0").await.unwrap();
    let after = list().await.unwrap().into_inner();
    assert!(after.globally_paused);
    assert!(after.workers[0].online);
    crate::refresh_write_policy(&pool, &replica).await.unwrap();
    assert!(service.versioned_writes());
    assert_eq!(after.active_plugin_protocol, "0.3.0");
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn pause_target_errors(pool: PgPool) {
    let api = server(&pool);
    let request = |instance_id| {
        admin(pb::SetWorkerPauseRequest {
            instance_id,
            paused: true,
        })
    };
    let id = Uuid::new_v4();
    for (target, code) in [
        ("runner".to_string(), Code::InvalidArgument),
        (id.to_string(), Code::NotFound),
    ] {
        assert_eq!(
            api.set_worker_pause(request(target))
                .await
                .unwrap_err()
                .code(),
            code
        );
    }
    workers::heartbeat(&pool, id, "runner", "test", None, "", None)
        .await
        .unwrap();
    workers::stop(&pool, id).await.unwrap();
    assert_eq!(
        api.set_worker_pause(request(id.to_string()))
            .await
            .unwrap_err()
            .code(),
        Code::FailedPrecondition
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn pause_survives_server_recreation(pool: PgPool) {
    server(&pool)
        .set_installation_pause(admin(pb::SetInstallationPauseRequest {
            paused: true,
            clear_individual: false,
        }))
        .await
        .unwrap();
    let listing = server(&pool)
        .list_workers(admin(pb::ListWorkersRequest {}))
        .await
        .unwrap()
        .into_inner();
    assert!(listing.globally_paused && listing.pause_controls && listing.workers.is_empty());
}
