pub mod agent_library;
pub mod agent_preview;
pub mod ai_reports;
pub mod ai_usage;
pub mod builtin_upgrade;
pub mod bundles;
pub mod changelog;
pub mod credential_inventory;
pub mod dashboards;
pub mod data_flow_map;
pub mod database_catalog;
pub mod document_preview;
pub mod environments;
pub mod events;
pub mod flow_directory;
pub mod flow_health;
pub mod flows;
pub mod git;
pub mod graphql;
pub mod history;
pub mod internal_tables;
pub mod kv;
pub mod mapping;
pub mod marketplace;
pub mod mcp_servers;
pub mod mcp_workflows;
pub mod native_retirement;
pub mod node_diagnostics;
pub mod node_rename;
pub mod node_updates;
pub mod packages;
pub mod plugin_credentials;
pub mod plugin_replacement;
pub mod plugin_upgrade;
pub mod published_fleet;
pub mod remote_directories;
pub mod run_logs;
pub mod run_trace;
pub mod runs;
pub mod schedules;
pub mod search;
pub mod trigger_samples;
pub mod version_diff;
pub mod webhook_endpoints;
pub mod workflow_archive;
pub mod workflow_chat;
pub mod workflow_variables;

use wormation_db::DbError;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Invalid(String),
    #[error("{0} not found")]
    NotFound(&'static str),
    #[error("{0}")]
    Conflict(&'static str),
    #[error("{0}")]
    AlreadyExists(&'static str),
    #[error("{0}")]
    Permission(&'static str),
    #[error(transparent)]
    Database(DbError),
}

impl From<DbError> for Error {
    fn from(error: DbError) -> Self {
        match error {
            DbError::InvalidCredentialReference
            | DbError::InvalidSkill
            | DbError::InvalidErrorFlow
            | DbError::Trigger(_) => Self::Invalid(error.to_string()),
            DbError::WebhookPathTaken => {
                Self::AlreadyExists("webhook path is already registered for this tenant")
            }
            DbError::FolderNotFound => Self::NotFound("flow folder"),
            DbError::FolderCycle => Self::Invalid(error.to_string()),
            DbError::FolderNotEmpty => {
                Self::Conflict("move the flows and subfolders out before deleting this folder")
            }
            DbError::Sqlx(sqlx::Error::Database(ref database))
                if database.constraint() == Some("package_release_removed") =>
            {
                Self::Invalid(database.message().to_owned())
            }
            other => Self::Database(other),
        }
    }
}

impl From<sqlx::Error> for Error {
    fn from(error: sqlx::Error) -> Self {
        DbError::from(error).into()
    }
}

pub type Result<T> = std::result::Result<T, Error>;
pub mod secret_managers;
