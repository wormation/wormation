mod aggregate;
mod catalog;
mod folders;
mod indexes;
mod rows;
mod settings;
mod sort;
mod values;
mod views;

use serde::{Deserialize, Serialize};
use sqlx::{Postgres, Transaction};

pub use aggregate::{DashboardError, query_dashboard_panel};
pub use catalog::{
    Column, ColumnSpec, IconEdit, Schema, SchemaEdit, TABLE_ICONS, Table, restore_relations,
    row_schema, schema, tables, update_schema,
};
pub use folders::{
    Directory, Folder, delete_folder, directory, folder_page, move_table, save_folder,
};
pub use indexes::{IndexMode, unique_conflicts};
pub use rows::{
    Row, RowPage, edit_rows, get_row, link_labels, list_rows, row_exists, validate_filter_fields,
};
pub use rows::{append_batch, existing_ids, validate_create_size};
pub use settings::{CheckboxGlyph, ColorSwatch, FieldSettings, RatingGlyph, SelectOption};
pub use values::{Kind, validate_temporal, value as validate_cell};
pub use views::{View, ViewEdit, edit_view, list_views};
pub use wormation_engine::internal_table::{
    Cells as CellPatch, Combinator as FilterCombinator, Direction as SortDirection,
    Edit as RowEdit, Filter, FilterClause, FilterGroup, Filters, Operator as FilterOperator,
    Query as RowQuery, Sort,
};

pub use wormation_engine::internal_table::BATCH_LIMIT as ROW_LIMIT;
pub const ROW_BYTES: usize = 64 * 1024;
pub const PAGE_BYTES: usize = 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Invalid(String),
    #[error("{0} is unavailable")]
    Missing(&'static str),
    #[error("{0}")]
    Conflict(String),
    #[error("{0}")]
    TableNameConflict(String),
    #[error("{0}: resolve duplicate values in this unique column")]
    Duplicate(String),
    #[error("{0}")]
    Limit(&'static str),
    #[error("internal table database error")]
    Database(#[source] sqlx::Error),
    #[error("internal table audit error")]
    Audit(#[from] crate::DbError),
}

impl From<sqlx::Error> for Error {
    fn from(error: sqlx::Error) -> Self {
        if let sqlx::Error::Database(db) = &error {
            return match db.code().as_deref() {
                Some("23505") => Self::Conflict("that name already exists".into()),
                Some("55P03" | "57014" | "40P01") => {
                    Self::Conflict("the table is busy; reload and try again".into())
                }
                Some("54011") => {
                    Self::Limit("this table has exhausted its PostgreSQL column slots")
                }
                _ => Self::Database(error),
            };
        }
        Self::Database(error)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// Minimal authority recorded by the server, never read from a node's config.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Access {
    #[default]
    None,
    Read,
    Write,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Authority {
    pub access: Access,
    pub actor: Option<crate::Uuid>,
}

impl Access {
    pub fn from_code(code: i16) -> Self {
        match code {
            1 => Self::Read,
            2 => Self::Write,
            _ => Self::None,
        }
    }

    pub fn code(self) -> i16 {
        match self {
            Self::None => 0,
            Self::Read => 1,
            Self::Write => 2,
        }
    }

    pub fn permits(self, write: bool) -> bool {
        match self {
            Self::None => false,
            Self::Read => !write,
            Self::Write => true,
        }
    }
}

pub async fn set_timeouts(tx: &mut Transaction<'_, Postgres>) -> Result<()> {
    sqlx::query("SET LOCAL lock_timeout = '3s'")
        .execute(&mut **tx)
        .await?;
    sqlx::query("SET LOCAL statement_timeout = '10s'")
        .execute(&mut **tx)
        .await?;
    Ok(())
}
