mod approval;
mod assistant;
mod auth;
mod convert;
mod credential;
mod dashboard;
mod expressions;
mod flow;
mod flow_health;
mod flow_package;
mod flow_watch;
#[cfg(test)]
mod history_tests;
mod kv;
mod node_updates;
mod notifications;
mod plugin;
mod published_fleet;
mod run;
mod search;
mod system;
mod table;
pub use kv::KvApi;
pub use pb::shared_kv_service_server::SharedKvServiceServer;
mod team;
mod trigger_sample;
mod version;
mod webhook_endpoints;
mod workflow_chat;
mod workflow_endpoint;

pub use wormation_api_proto as pb;

pub use assistant::AssistantApi;
pub use auth::AuthApi;
pub use credential::CredentialApi;
pub use dashboard::DashboardApi;
pub use flow::FlowApi;
pub use flow_package::FlowPackageApi;
pub use pb::assistant_service_server::AssistantServiceServer;
pub use pb::auth_service_server::AuthServiceServer;
pub use pb::credential_service_server::CredentialServiceServer;
pub use pb::dashboard_service_server::DashboardServiceServer;
pub use pb::flow_package_service_server::FlowPackageServiceServer;
pub use pb::flow_service_server::FlowServiceServer;
pub use pb::plugin_service_server::PluginServiceServer;
pub use pb::run_service_server::RunServiceServer;
pub use pb::search_service_server::SearchServiceServer;
pub use pb::system_service_server::SystemServiceServer;
pub use pb::table_service_server::TableServiceServer;
pub use pb::team_service_server::TeamServiceServer;
pub use pb::version_service_server::VersionServiceServer;
pub use pb::workflow_chat_service_server::WorkflowChatServiceServer;
pub use pb::workflow_endpoint_service_server::WorkflowEndpointServiceServer;
pub use plugin::PluginApi;
pub(crate) use plugin::dev_links_enabled;
pub use run::RunApi;
pub use search::SearchApi;
pub use system::SystemApi;
pub use table::TableApi;
pub use team::TeamApi;
pub use version::VersionApi;
pub use workflow_chat::WorkflowChatApi;
pub use workflow_endpoint::WorkflowEndpointApi;

use tonic::Status;
use wormation_db::{DbError, Uuid};

pub(crate) async fn audit(
    pool: &wormation_db::PgPool,
    actor: &crate::auth::Principal,
    action: &str,
    target: Option<Uuid>,
) {
    if let Err(error) = wormation_db::team::audit(
        pool,
        actor.tenant_id,
        actor.user_id,
        action,
        target,
        &serde_json::Value::Null,
    )
    .await
    {
        tracing::error!(%error, %action, "could not record audit event");
    }
}

fn database_error(error: sqlx::Error) -> Status {
    db_err(error.into())
}

fn db_err(err: DbError) -> Status {
    if matches!(err, DbError::InvalidErrorFlow) {
        return Status::invalid_argument(err.to_string());
    }
    tracing::error!(%err, "database error");
    Status::internal("database error")
}

fn app_err(err: wormation_app::Error) -> Status {
    use wormation_app::Error;
    match err {
        Error::Invalid(message) => Status::invalid_argument(message),
        Error::NotFound(kind) => Status::not_found(format!("{kind} not found")),
        Error::Conflict(message) => Status::failed_precondition(message),
        Error::AlreadyExists(message) => Status::already_exists(message),
        Error::Permission(message) => Status::permission_denied(message),
        Error::Database(error) => db_err(error),
    }
}

fn require_behavior_client<T>(req: &tonic::Request<T>, active: bool) -> Result<(), Status> {
    if active
        && req
            .metadata()
            .get("x-wormation-node-versions")
            .is_none_or(|value| value != "1")
    {
        return Err(Status::failed_precondition(
            "Reload the editor or update the client to preserve node behavior versions",
        ));
    }
    Ok(())
}

fn parse_id(id: &str) -> Result<Uuid, Status> {
    id.parse()
        .map_err(|_| Status::invalid_argument("invalid id"))
}

impl crate::AppState {
    async fn tenant_nodes(
        &self,
        tenant: Uuid,
        only: Option<&std::collections::HashSet<&str>>,
    ) -> Result<wormation_nodes::Registry, Status> {
        self.plugins
            .registry(&self.pool, tenant, &self.registry, only)
            .await
            .map_err(|error| {
                tracing::warn!(%error, %tenant, "could not load tenant plugin versions");
                Status::failed_precondition("could not load tenant plugin versions")
            })
    }

    async fn tenant_nodes_nonblocking(
        &self,
        tenant: Uuid,
        only: Option<&std::collections::HashSet<&str>>,
    ) -> Result<wormation_nodes::Registry, Status> {
        self.plugins
            .registry_nonblocking(&self.pool, tenant, &self.registry, only)
            .await
            .map_err(|error| {
                tracing::warn!(%error, %tenant, "could not load tenant plugin versions");
                Status::failed_precondition("could not load tenant plugin versions")
            })
    }
}
