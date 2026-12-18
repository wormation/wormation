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
    )
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn protocol_requires_pause_and_stopped_workers(pool: PgPool) {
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
    workers::stop(&pool, id).await.unwrap();
    assert_eq!(
        update("0.4.0").await.unwrap_err().code(),
        Code::FailedPrecondition
    );
    update(&before.supported_plugin_protocol).await.unwrap();
    update("0.3.0").await.unwrap();
    let after = list().await.unwrap().into_inner();
    assert!(after.globally_paused);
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
