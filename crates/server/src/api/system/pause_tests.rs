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
