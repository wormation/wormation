use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, PgExecutor, Postgres, Transaction, types::Json};

use super::{IndexMode, indexes};
pub use crate::resource_icons::IconEdit;
use crate::{PgPool, Uuid, team};

use super::{Error, FieldSettings, Kind, Result, folders::require_folder, set_timeouts, settings};

const TABLE_LIMIT: i64 = 50;
const COLUMN_LIMIT: usize = 64;
pub const TABLE_ICONS: &[&str] = &[
    "archive",
    "book-text",
    "box",
    "calendar-days",
    "clipboard-check",
    "database",
    "file-text",
    "folder",
    "folder-lock",
    "globe",
    "inbox",
    "layers",
    "list",
    "mail",
    "message-square",
    "package",
    "shield-check",
    "sparkles",
    "table-2",
    "tags",
    "workflow",
];

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct Table {
    pub id: Uuid,
    pub name: String,
    pub revision: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder_id: Option<Uuid>,
    #[serde(skip)]
    pub(super) next_column: i32,
    #[serde(skip)]
    pub(super) row_count: i32,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Column {
    pub index_mode: IndexMode,
    pub id: Uuid,
    pub name: String,
    pub key: String,
    pub kind: Kind,
    pub length: Option<i32>,
    pub target_table: Option<Uuid>,
    pub label_column: Option<Uuid>,
    #[sqlx(json(nullable))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settings: Option<FieldSettings>,
}

#[derive(Debug, Serialize)]
pub struct Schema {
    #[serde(flatten)]
    pub table: Table,
    pub columns: Vec<Column>,
    #[serde(skip)]
    pub(super) relation: String,
}

impl Schema {
    pub fn check_capacity(&self, additional: u32) -> Result<()> {
        if i64::from(self.table.row_count) + i64::from(additional) > 100_000 {
            return Err(Error::Limit("a table can have at most 100,000 rows"));
        }
        Ok(())
    }

    pub fn column(&self, id: Uuid) -> Result<&Column> {
        self.columns
            .iter()
            .find(|column| column.id == id)
            .ok_or_else(|| Error::Invalid(format!("column {id} is unavailable on this table")))
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ColumnSpec {
    pub name: String,
    #[serde(default)]
    pub kind: Kind,
    pub length: Option<i32>,
    pub target_table: Option<Uuid>,
    pub label_column: Option<Uuid>,
    pub settings: Option<FieldSettings>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(tag = "operation", rename_all = "snake_case")]
pub enum SchemaEdit {
    CreateTable {
        name: String,
        folder_id: Option<Uuid>,
    },
    CreateTableWithIcon {
        name: String,
        icon: Option<String>,
        folder_id: Option<Uuid>,
    },
    RenameTable {
        name: String,
    },
    UpdateTable {
        name: String,
        icon: Option<IconEdit>,
    },
    DeleteTable,
    AddColumn {
        column: ColumnSpec,
        /// Omit for a column without a managed index.
        index_mode: Option<IndexMode>,
    },
    RenameColumn {
        column_id: Uuid,
        name: String,
    },
    UpdateColumn {
        column_id: Uuid,
        name: String,
        settings: Option<FieldSettings>,
        /// Omit to keep the current index.
        index_mode: Option<IndexMode>,
    },
    DeleteColumn {
        column_id: Uuid,
    },
    SetColumnIndex {
        column_id: Uuid,
        mode: IndexMode,
    },
}

#[derive(Clone, Copy)]
pub(super) enum Lock {
    Read,
    Write,
    Schema,
}

pub(super) fn name(input: &str) -> Result<&str> {
    let name = input.trim();
    if name.is_empty() || name.chars().count() > 100 || name.contains('\0') {
        return Err(Error::Invalid("provide a name of 1–100 characters".into()));
    }
    Ok(name)
}

fn quoted(identifier: &str) -> String {
    format!("\"{}\"", identifier.replace('"', "\"\""))
}

fn relation(namespace: &str, table: Uuid) -> String {
    format!("{}.\"it_{}\"", quoted(namespace), table.simple())
}

pub(super) fn column_sql(id: Uuid) -> String {
    format!("\"c_{}\"", id.simple())
}

pub async fn tables<'a>(
    executor: impl PgExecutor<'a>,
    tenant: Uuid,
    search: &str,
) -> Result<Vec<Table>> {
    if search.chars().count() > 100 || search.contains('\0') {
        return Err(Error::Invalid(
            "table search is limited to 100 characters".into(),
        ));
    }
    Ok(sqlx::query_as(
        "SELECT id, name, revision, icon, folder_id, next_column, row_count FROM internal_tables
         WHERE tenant_id = $1 AND strpos(lower(name), lower($2)) > 0 ORDER BY lower(name), id",
    )
    .bind(tenant)
    .bind(search.trim())
    .fetch_all(executor)
    .await?)
}

pub async fn schema(pool: &PgPool, tenant: Uuid, table: Uuid) -> Result<Schema> {
    let mut tx = pool.begin().await?;
    set_timeouts(&mut tx).await?;
    let schema = load(&mut tx, tenant, table, Lock::Read).await?;
    tx.commit().await?;
    Ok(schema)
}

pub async fn row_schema(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    table: Uuid,
    write: bool,
) -> Result<Schema> {
    load(
        tx,
        tenant,
        table,
        if write { Lock::Write } else { Lock::Read },
    )
    .await
}

pub(super) async fn load(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    table: Uuid,
    lock: Lock,
) -> Result<Schema> {
    macro_rules! query {
        ($lock:literal) => {
            concat!(
                "SELECT t.id, t.name, t.revision, t.icon, t.folder_id, t.next_column, t.row_count, n.nspname::text
                 FROM internal_tables t JOIN pg_class c ON c.oid = t.tableoid
                 JOIN pg_namespace n ON n.oid = c.relnamespace
                 WHERE t.tenant_id = $1 AND t.id = $2 ",
                $lock
            )
        };
    }
    #[derive(sqlx::FromRow)]
    struct Located {
        #[sqlx(flatten)]
        table: Table,
        nspname: String,
    }
    let row: Located = sqlx::query_as(match lock {
        Lock::Read => query!("FOR KEY SHARE OF t"),
        Lock::Write => query!("FOR NO KEY UPDATE OF t"),
        Lock::Schema => query!("FOR UPDATE OF t"),
    })
    .bind(tenant)
    .bind(table)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Missing("table"))?;
    let columns = sqlx::query_as(
        "SELECT id, name, key, kind, length, target_table, label_column, settings, index_mode FROM internal_table_columns
         WHERE tenant_id = $1 AND table_id = $2 ORDER BY position",
    )
    .bind(tenant)
    .bind(table)
    .fetch_all(&mut **tx)
    .await?;
    Ok(Schema {
        table: row.table,
        columns,
        relation: relation(&row.nspname, table),
    })
}

pub(super) async fn lock_catalog(tx: &mut Transaction<'_, Postgres>, tenant: Uuid) -> Result<()> {
    set_timeouts(tx).await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('wormation.internal_tables:' || $1::uuid::text, 0))")
        .bind(tenant).execute(&mut **tx).await?;
    Ok(())
}

// Partition-local index names differ. Only apply this to writes of the table
// name or folder, never to column, view or folder creation.
pub(super) fn table_name_error(error: sqlx::Error, name: &str, folder: Option<Uuid>) -> Error {
    if matches!(&error, sqlx::Error::Database(db) if db.is_unique_violation()) {
        let location = if folder.is_some() {
            "this folder"
        } else {
            "Unfiled"
        };
        Error::TableNameConflict(format!(
            "A table named “{name}” already exists in {location}. Choose another name or folder."
        ))
    } else {
        error.into()
    }
}

pub async fn update_schema(
    pool: &PgPool,
    tenant: Uuid,
    actor: Option<Uuid>,
    table: Option<Uuid>,
    revision: Option<i32>,
    edit: SchemaEdit,
) -> Result<Option<Schema>> {
    let mut tx = pool.begin().await?;
    lock_catalog(&mut tx, tenant).await?;
    if matches!(
        edit,
        SchemaEdit::CreateTable { .. } | SchemaEdit::CreateTableWithIcon { .. }
    ) {
        if table.is_some() || revision.is_some() {
            return Err(Error::Invalid(
                "omit the table ID and revision when creating a table".into(),
            ));
        }
        let (input, icon, folder_id) = match &edit {
            SchemaEdit::CreateTable { name, folder_id } => (name, None, *folder_id),
            SchemaEdit::CreateTableWithIcon {
                name,
                icon,
                folder_id,
            } => (name, icon.as_deref().map(icon_id).transpose()?, *folder_id),
            _ => unreachable!("creation variant checked above"),
        };
        let created = create(&mut tx, tenant, actor, name(input)?, icon, folder_id).await?;
        tx.commit().await?;
        return Ok(Some(created));
    }
    let (Some(table), Some(revision)) = (table, revision) else {
        return Err(Error::Invalid(
            "provide the table ID and expected revision".into(),
        ));
    };
    let current = load(&mut tx, tenant, table, Lock::Schema).await?;
    if current.table.revision != revision {
        return Err(Error::Conflict(
            "the table schema changed; reload before editing".into(),
        ));
    }
    let mut details = None;
    let (action, column, deleted) = match edit {
        SchemaEdit::SetColumnIndex { column_id, mode } => {
            details = set_index(&mut tx, tenant, &current, column_id, mode).await?;
            if details.is_none() {
                tx.commit().await?;
                return Ok(Some(current));
            }
            ("table.column.index", Some(column_id), false)
        }
        SchemaEdit::RenameTable { name: input } => {
            let name = name(&input)?;
            sqlx::query("UPDATE internal_tables SET name = $3 WHERE tenant_id = $1 AND id = $2")
                .bind(tenant)
                .bind(table)
                .bind(name)
                .execute(&mut *tx)
                .await
                .map_err(|e| table_name_error(e, name, current.table.folder_id))?;
            ("table.rename", None, false)
        }
        SchemaEdit::UpdateTable { name: input, icon } => {
            let name = name(&input)?;
            let icon = match &icon {
                Some(IconEdit::Set { id }) => Some(icon_id(id)?),
                Some(IconEdit::Clear) => None,
                None => current.table.icon.as_deref(),
            };
            sqlx::query(
                "UPDATE internal_tables SET name = $3, icon = $4 WHERE tenant_id = $1 AND id = $2",
            )
            .bind(tenant)
            .bind(table)
            .bind(name)
            .bind(icon)
            .execute(&mut *tx)
            .await
            .map_err(|e| table_name_error(e, name, current.table.folder_id))?;
            ("table.update", None, false)
        }
        SchemaEdit::DeleteTable => {
            if let Some((source, column)) = inbound_links(&mut *tx, tenant, table).await?.first() {
                return Err(Error::Conflict(format!(
                    "remove the link column “{column}” from “{source}” first"
                )));
            }
            sqlx::query(AssertSqlSafe(format!("DROP TABLE {}", current.relation)))
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM internal_tables WHERE tenant_id = $1 AND id = $2")
                .bind(tenant)
                .bind(table)
                .execute(&mut *tx)
                .await?;
            ("table.delete", None, true)
        }
        SchemaEdit::AddColumn { column, index_mode } => {
            let id = add_column(&mut tx, tenant, &current, column).await?;
            if let Some(mode) = index_mode {
                let edited = load(&mut tx, tenant, table, Lock::Schema).await?;
                details = set_index(&mut tx, tenant, &edited, id, mode).await?;
            }
            ("table.column.create", Some(id), false)
        }
        SchemaEdit::RenameColumn {
            column_id,
            name: input,
        } => {
            current.column(column_id)?;
            sqlx::query("UPDATE internal_table_columns SET name = $4 WHERE tenant_id = $1 AND table_id = $2 AND id = $3")
                .bind(tenant).bind(table).bind(column_id).bind(name(&input)?).execute(&mut *tx).await?;
            ("table.column.rename", Some(column_id), false)
        }
        SchemaEdit::UpdateColumn {
            column_id,
            name: input,
            settings,
            index_mode,
        } => {
            let column = current.column(column_id)?;
            let settings = settings::validate(column.kind, settings, column.settings.as_ref())?;
            let max = settings::rating_max(settings.as_ref());
            if column.kind == Kind::Rating && max < settings::rating_max(column.settings.as_ref()) {
                let column = column_sql(column_id);
                let out_of_range: bool = sqlx::query_scalar(AssertSqlSafe(format!(
                    "SELECT EXISTS (SELECT 1 FROM {} WHERE tenant_id = $1 AND {column} > $2)",
                    current.relation
                )))
                .bind(tenant)
                .bind(max)
                .fetch_one(&mut *tx)
                .await?;
                if out_of_range {
                    return Err(Error::Conflict(format!(
                        "update ratings above {max} before lowering the maximum"
                    )));
                }
            }
            sqlx::query("UPDATE internal_table_columns SET name = $4, settings = $5 WHERE tenant_id = $1 AND table_id = $2 AND id = $3")
                .bind(tenant).bind(table).bind(column_id).bind(name(&input)?)
                .bind(settings.map(Json)).execute(&mut *tx).await?;
            if let Some(mode) = index_mode {
                // Reload so a duplicate error uses the submitted name.
                let edited = load(&mut tx, tenant, table, Lock::Schema).await?;
                details = set_index(&mut tx, tenant, &edited, column_id, mode).await?;
            }
            ("table.column.update", Some(column_id), false)
        }
        SchemaEdit::DeleteColumn { column_id } => {
            current.column(column_id)?;
            let column = column_sql(column_id);
            sqlx::query(AssertSqlSafe(format!(
                "ALTER TABLE {} DROP COLUMN {column}",
                current.relation
            )))
            .execute(&mut *tx)
            .await?;
            sqlx::query("DELETE FROM internal_table_columns WHERE tenant_id = $1 AND table_id = $2 AND id = $3")
                .bind(tenant).bind(table).bind(column_id).execute(&mut *tx).await?;
            ("table.column.delete", Some(column_id), false)
        }
        SchemaEdit::CreateTable { .. } | SchemaEdit::CreateTableWithIcon { .. } => {
            unreachable!("creation is handled before loading the schema")
        }
    };
    team::audit(
        &mut *tx,
        tenant,
        actor,
        action,
        Some(table),
        &details.unwrap_or_else(|| json!({"column_id": column})),
    )
    .await?;
    let saved = if deleted {
        None
    } else {
        sqlx::query(
            "UPDATE internal_tables SET revision = revision + 1 WHERE tenant_id = $1 AND id = $2",
        )
        .bind(tenant)
        .bind(table)
        .execute(&mut *tx)
        .await?;
        Some(load(&mut tx, tenant, table, Lock::Read).await?)
    };
    tx.commit().await?;
    Ok(saved)
}

/// Changes a managed index and returns its audit details, or `None` if the
/// column already uses the mode.
async fn set_index(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    schema: &Schema,
    column_id: Uuid,
    mode: IndexMode,
) -> Result<Option<Value>> {
    let column = schema.column(column_id)?;
    if column.index_mode == mode {
        return Ok(None);
    }
    if mode != IndexMode::None {
        indexes::check_quota(schema, Some(column_id))?;
    }
    // Metadata takes the recovery gate before any physical change.
    sqlx::query("UPDATE internal_table_columns SET index_mode=$4 WHERE tenant_id=$1 AND table_id=$2 AND id=$3")
        .bind(tenant).bind(schema.table.id).bind(column_id).bind(mode).execute(&mut **tx).await?;
    indexes::change(tx, schema, column, column.index_mode, mode).await?;
    Ok(Some(
        json!({"column_id":column_id,"old_mode":column.index_mode,"new_mode":mode}),
    ))
}

fn icon_id(icon: &str) -> Result<&str> {
    if crate::resource_icons::contains(icon) {
        Ok(icon)
    } else {
        Err(Error::Invalid(
            "select an icon from the table icon catalog".into(),
        ))
    }
}

async fn create(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    actor: Option<Uuid>,
    name: &str,
    icon: Option<&str>,
    folder_id: Option<Uuid>,
) -> Result<Schema> {
    require_folder(tx, tenant, folder_id).await?;
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM internal_tables WHERE tenant_id = $1")
            .bind(tenant)
            .fetch_one(&mut **tx)
            .await?;
    if count >= TABLE_LIMIT {
        return Err(Error::Limit("a tenant can have at most 50 internal tables"));
    }
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO internal_tables (tenant_id, name, icon, folder_id)
         VALUES ($1, $2, $3, $4) RETURNING id",
    )
    .bind(tenant)
    .bind(name)
    .bind(icon)
    .bind(folder_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(|e| table_name_error(e, name, folder_id))?;
    let schema = load(tx, tenant, id, Lock::Read).await?;
    create_relation(tx, tenant, &schema.relation).await?;
    team::audit(
        &mut **tx,
        tenant,
        actor,
        "table.create",
        Some(id),
        &folder_id.map_or(serde_json::Value::Null, |id| json!({"folder_id": id})),
    )
    .await?;
    Ok(schema)
}

async fn create_relation(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    relation: &str,
) -> Result<()> {
    sqlx::query(AssertSqlSafe(format!(
        "CREATE TABLE {} (
             tenant_id uuid NOT NULL CHECK (tenant_id = '{tenant}'),
              id uuid NOT NULL DEFAULT gen_random_uuid(),
              revision integer NOT NULL DEFAULT 1,
              row_position bigint GENERATED ALWAYS AS IDENTITY,
              PRIMARY KEY (tenant_id, id)
         )",
        relation
    )))
    .execute(&mut **tx)
    .await?;
    sqlx::query(AssertSqlSafe(format!(
        "CREATE TRIGGER check_recovery_gate BEFORE INSERT OR UPDATE OR DELETE
         ON {} FOR EACH ROW EXECUTE FUNCTION check_recovery_gate()",
        relation
    )))
    .execute(&mut **tx)
    .await?;
    sqlx::query(AssertSqlSafe(format!(
        "CREATE INDEX ON {} (tenant_id, row_position, id)",
        relation
    )))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

// Inspect raw values before PostgreSQL casts can silently normalize input.
async fn validate_archive_rows(tx: &mut Transaction<'_, Postgres>, schema: &Schema) -> Result<()> {
    use futures_util::TryStreamExt;
    let columns: Vec<_> = schema
        .columns
        .iter()
        .filter(|col| {
            matches!(
                col.kind,
                Kind::Url
                    | Kind::MultiSelect
                    | Kind::Tags
                    | Kind::Decimal
                    | Kind::Percentage
                    | Kind::Duration
                    | Kind::ExternalId
                    | Kind::Email
                    | Kind::Phone
                    | Kind::Uuid
                    | Kind::IpAddress
            )
        })
        .map(|col| (format!("c_{}", col.id.simple()), col))
        .collect();
    if columns.is_empty() {
        return Ok(());
    }
    let mut rows = sqlx::query_scalar::<_, Json<serde_json::Value>>(
        "SELECT body FROM pg_temp.recovery_rows WHERE category=$1",
    )
    .bind(format!("it_{}", schema.table.id.simple()))
    .fetch(&mut **tx);
    while let Some(row) = rows.try_next().await? {
        for (key, col) in &columns {
            let value = &row[key];
            if col.kind.is_collection() && !value.is_null() {
                let normalized = super::values::members(col, value, None, true)?;
                if *value != serde_json::Value::from(normalized) {
                    return Err(Error::Invalid("noncanonical collection in backup".into()));
                }
            } else if !value.is_null() {
                super::validate_cell(col, value)?;
            }
        }
    }
    Ok(())
}

/// Rebuild physical tables from the destination catalog. Identifiers come
/// exclusively from the provisioned schema and typed UUIDs, never file paths.
pub async fn restore_relations(tx: &mut Transaction<'_, Postgres>, tenant: Uuid) -> Result<()> {
    let ids: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM internal_tables WHERE tenant_id=$1")
        .bind(tenant)
        .fetch_all(&mut **tx)
        .await?;
    if ids.len() > TABLE_LIMIT as usize {
        return Err(Error::Limit("too many tables"));
    }
    let mut schemas = Vec::new();
    for id in ids {
        let schema = load(tx, tenant, id, Lock::Schema).await?;
        if schema.columns.len() > COLUMN_LIMIT {
            return Err(Error::Limit("too many columns"));
        }
        indexes::check_quota(&schema, None)?;
        create_relation(tx, tenant, &schema.relation).await?;
        for col in &schema.columns {
            let settings = settings::validate(col.kind, col.settings.clone(), None)?;
            sqlx::query(AssertSqlSafe(format!(
                "ALTER TABLE {} ADD COLUMN {} {}",
                schema.relation,
                column_sql(col.id),
                col.kind
                    .definition(col.length, &column_sql(col.id), settings.as_ref())
            )))
            .execute(&mut **tx)
            .await?;
        }
        validate_archive_rows(tx, &schema).await?;
        let sql=format!("INSERT INTO {0} OVERRIDING SYSTEM VALUE SELECT (jsonb_populate_record(NULL::{0},body)).*
            FROM pg_temp.recovery_rows WHERE category=$1 ORDER BY (body->>'row_position')::bigint",schema.relation);
        let count = sqlx::query(AssertSqlSafe(sql))
            .bind(format!("it_{}", id.simple()))
            .execute(&mut **tx)
            .await?
            .rows_affected();
        if count != schema.table.row_count as u64 {
            return Err(Error::Invalid("table count mismatch".into()));
        }
        sqlx::query(AssertSqlSafe(format!("SELECT setval(pg_get_serial_sequence($1,'row_position'),coalesce(max(row_position),0)+1,false) FROM {}",schema.relation)))
            .bind(&schema.relation).execute(&mut **tx).await?;
        schemas.push(schema);
    }
    // Add foreign keys only after all referenced records exist.
    for schema in &schemas {
        for col in &schema.columns {
            if col.index_mode != IndexMode::None {
                indexes::change(tx, schema, col, IndexMode::None, col.index_mode).await?;
            }
            if let Some(target) = col.target_table {
                let target = schemas
                    .iter()
                    .find(|s| s.table.id == target)
                    .ok_or(Error::Missing("link target"))?;
                let column = column_sql(col.id);
                let constraint = format!("it_link_{}", col.id.simple());
                sqlx::query(AssertSqlSafe(format!(
                    "ALTER TABLE {} ADD CONSTRAINT {constraint} FOREIGN KEY (tenant_id,{column})
                    REFERENCES {} (tenant_id,id) ON DELETE RESTRICT",
                    schema.relation, target.relation
                )))
                .execute(&mut **tx)
                .await?;
                sqlx::query(AssertSqlSafe(format!("CREATE INDEX {constraint} ON {} (tenant_id,{column},row_position,id) WHERE {column} IS NOT NULL",schema.relation)))
                    .execute(&mut **tx).await?;
            }
        }
    }
    Ok(())
}

async fn add_column(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    schema: &Schema,
    spec: ColumnSpec,
) -> Result<Uuid> {
    if schema.columns.len() >= COLUMN_LIMIT {
        return Err(Error::Limit("a table can have at most 64 active columns"));
    }
    let name = name(&spec.name)?;
    let settings = settings::validate(spec.kind, spec.settings, None)?;
    let length = match (spec.kind, spec.length) {
        (Kind::Varchar, Some(length @ 1..=4096)) => Some(length),
        (Kind::Varchar, None) => Some(255),
        (_, None) => None,
        _ => {
            return Err(Error::Invalid(
                "Short text length must be 1–4096 characters".into(),
            ));
        }
    };
    let target = match (spec.kind, spec.target_table, spec.label_column) {
        (Kind::Link, Some(target), label) if target != schema.table.id => {
            let target = load(tx, tenant, target, Lock::Read).await?;
            if let Some(label) = label
                && !target.column(label)?.kind.is_text()
            {
                return Err(Error::Invalid(
                    "select a Short text or Long text label column".into(),
                ));
            }
            Some(target)
        }
        (Kind::Link, ..) => {
            return Err(Error::Invalid(
                "select another table as the link target".into(),
            ));
        }
        (_, None, None) => None,
        _ => {
            return Err(Error::Invalid(
                "only a Link column can have a target or label".into(),
            ));
        }
    };
    let id = Uuid::new_v4();
    let position = schema.table.next_column;
    let stem: String = name
        .chars()
        .take(40)
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    let stem = stem.trim_matches('_');
    let stem = if stem.is_empty() { "column" } else { stem };
    let key = format!("{stem}_{position}");
    let column = column_sql(id);
    let sql_type = spec.kind.definition(length, &column, settings.as_ref());
    sqlx::query(
        "INSERT INTO internal_table_columns (tenant_id, table_id, id, name, key, position, kind, length, target_table, label_column, settings)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
    ).bind(tenant).bind(schema.table.id).bind(id).bind(name).bind(key).bind(position)
        .bind(spec.kind).bind(length).bind(spec.target_table).bind(spec.label_column)
        .bind(settings.map(Json)).execute(&mut **tx).await?;
    sqlx::query(AssertSqlSafe(format!(
        "ALTER TABLE {} ADD COLUMN {column} {sql_type}",
        schema.relation
    )))
    .execute(&mut **tx)
    .await?;
    if let Some(target) = target {
        let constraint = format!("it_link_{}", id.simple());
        sqlx::query(AssertSqlSafe(format!(
            "ALTER TABLE {} ADD CONSTRAINT {constraint} FOREIGN KEY (tenant_id, {column})
             REFERENCES {} (tenant_id, id) ON DELETE RESTRICT",
            schema.relation, target.relation
        )))
        .execute(&mut **tx)
        .await?;
        sqlx::query(AssertSqlSafe(format!(
            "CREATE INDEX {constraint} ON {} (tenant_id, {column}, row_position, id) WHERE {column} IS NOT NULL",
            schema.relation
        )))
        .execute(&mut **tx)
        .await?;
    }
    sqlx::query(
        "UPDATE internal_tables SET next_column = next_column + 1 WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant)
    .bind(schema.table.id)
    .execute(&mut **tx)
    .await?;
    Ok(id)
}

pub(super) async fn inbound_links<'a>(
    executor: impl PgExecutor<'a>,
    tenant: Uuid,
    table: Uuid,
) -> Result<Vec<(String, String)>> {
    Ok(sqlx::query_as(
        "SELECT t.name, c.name FROM internal_table_columns c JOIN internal_tables t
           ON (t.tenant_id, t.id) = (c.tenant_id, c.table_id)
         WHERE c.tenant_id = $1 AND c.target_table = $2 ORDER BY c.table_id, c.position LIMIT 1",
    )
    .bind(tenant)
    .bind(table)
    .fetch_all(executor)
    .await?)
}
