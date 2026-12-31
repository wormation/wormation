use std::{collections::BTreeMap, sync::Arc};

use async_trait::async_trait;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures_util::TryStreamExt;
use serde_json::{Map, Value, json};
use sqlx::{
    AssertSqlSafe, Column, Connection, MySql, MySqlConnection, PgConnection, Postgres, Row,
    Transaction, TypeInfo, ValueRef,
    mysql::{MySqlConnectOptions, MySqlRow, MySqlSslMode},
    postgres::{PgConnectOptions, PgRow, PgSslMode},
    types::Json,
};
use wormation_credentials::Resolved;
use wormation_expr::{Scope, render_string, render_value};
use wormation_nodes::{
    CredentialField, Node, NodeContext, NodeDescriptor, NodeError, NodeResult, Registry,
};

mod catalog;
mod dashboard;
mod extended;
mod mssql;
mod oracle;
pub use oracle::oracle_child;
mod routine;
mod select;
pub use catalog::browse;
pub use dashboard::{DashboardQueryError, run_dashboard_query};
#[cfg(test)]
mod tests;

const MAX_ROWS: usize = 10_000;
const MAX_BYTES: usize = 8 * 1024 * 1024;
const POSTGRES_AUTH: &[CredentialField] = &[CredentialField {
    field: "credential",
    types: &["postgres"],
    required: true,
}];
const MYSQL_AUTH: &[CredentialField] = &[CredentialField {
    field: "credential",
    types: &["mysql"],
    required: true,
}];

const MSSQL_AUTH: &[CredentialField] = &[CredentialField {
    field: "credential",
    types: &["mssql"],
    required: true,
}];

#[derive(Clone, Copy)]
enum Database {
    Postgres,
    Mysql,
    Mariadb,
    Mssql,
    Oracle,
}

impl Database {
    fn kind(self) -> &'static str {
        match self {
            Self::Postgres => "postgres",
            Self::Mysql => "mysql",
            Self::Mariadb => "mariadb",
            Self::Mssql => "mssql",
            Self::Oracle => "oracle",
        }
    }

    fn credential_kind(self) -> &'static str {
        match self {
            Self::Mariadb => "mysql",
            _ => self.kind(),
        }
    }

    fn ident(self, value: &str) -> Result<String, String> {
        if value.is_empty()
            || value.len() > 63
            || !value.bytes().enumerate().all(|(index, ch)| {
                ch.is_ascii_alphabetic() || ch == b'_' || (index > 0 && ch.is_ascii_digit())
            })
        {
            return Err("select a valid table or column identifier".into());
        }
        self.quote(value)
    }

    fn quote(self, value: &str) -> Result<String, String> {
        use wormation_db::credential_jobs::valid_database_identifier;
        if !valid_database_identifier(value)
            || (matches!(self, Self::Postgres) && value.len() > 63)
            || (matches!(self, Self::Mysql | Self::Mariadb) && value.chars().count() > 64)
            || (matches!(self, Self::Mssql) && value.encode_utf16().count() > 128)
            || (matches!(self, Self::Oracle) && (value.len() > 128 || value.contains('"')))
        {
            return Err("select a valid schema, table or column identifier".into());
        }
        Ok(match self {
            Self::Postgres => format!("\"{}\"", value.replace('"', "\"\"")),
            Self::Mssql => format!("[{}]", value.replace(']', "]]")),
            Self::Oracle => format!("\"{value}\""),
            _ => format!("`{}`", value.replace('`', "``")),
        })
    }

    fn marker(self, index: usize) -> String {
        match self {
            Self::Postgres => format!("${index}"),
            Self::Mssql => format!("@P{index}"),
            Self::Oracle => format!(":{index}"),
            _ => "?".into(),
        }
    }

    /// Earlier versions of the other nodes also run SQL in an older format.
    fn modern_sql(self, config: &Value) -> bool {
        matches!(self, Self::Mssql | Self::Oracle) || config["sqlVersion"].as_u64() == Some(1)
    }

    fn namespace(self) -> &'static str {
        match self {
            Self::Postgres => "public",
            Self::Mssql => "dbo",
            Self::Oracle => "SHOP",
            Self::Mysql | Self::Mariadb => "shop",
        }
    }

    async fn connect(self, credential: &Resolved) -> Result<DbConnection, String> {
        if matches!(self, Self::Oracle) {
            return oracle::connect(credential).await.map(DbConnection::Oracle);
        }
        if matches!(self, Self::Mssql) {
            // The futures of this client are too large for the stack.
            return Box::pin(mssql::connect(credential))
                .await
                .map(|conn| DbConnection::Mssql(Box::new(conn)))
                .map_err(|error| credential.secrets.redact(&error));
        }
        let host = super::field(credential, "host")?;
        let user = super::field(credential, "username")?;
        let database = super::field(credential, "database")?;
        let password = credential
            .secrets
            .get("password")
            .ok_or("database password is missing")?;
        let connection = match self {
            Self::Postgres => {
                use wormation_credentials::descriptor::PostgresTls;
                let tls = PostgresTls::parse(credential.public.get("tls").map(String::as_str))
                    .map_err(|error| error.to_string())?;
                let options = PgConnectOptions::new()
                    .host(host)
                    .port(super::port(credential, "postgres")?)
                    .username(user)
                    .password(password)
                    .database(database)
                    .ssl_mode(match tls {
                        PostgresTls::VerifyFull => PgSslMode::VerifyFull,
                        PostgresTls::Require => PgSslMode::Require,
                        PostgresTls::Disable => PgSslMode::Disable,
                    });
                PgConnection::connect_with(&options)
                    .await
                    .map(DbConnection::Postgres)
            }
            _ => {
                let options = MySqlConnectOptions::new()
                    .host(host)
                    .port(super::port(credential, "mysql")?)
                    .username(user)
                    .password(password)
                    .database(database)
                    .ssl_mode(if super::tls(credential)? {
                        MySqlSslMode::VerifyIdentity
                    } else {
                        MySqlSslMode::Disabled
                    });
                MySqlConnection::connect_with(&options)
                    .await
                    .map(DbConnection::Mysql)
            }
        };
        connection.map_err(|error| credential.secrets.redact(&error.to_string()))
    }
}

pub fn register(registry: &mut Registry) {
    for db in [Database::Postgres, Database::Mysql, Database::Mariadb] {
        registry.register(Arc::new(db));
        registry
            .register_version(2, Arc::new(extended::Extended(db, false)))
            .expect("unique database behavior");
        registry
            .register_version(3, Arc::new(extended::Extended(db, true)))
            .expect("unique database behavior");
    }
    for db in [Database::Mssql, Database::Oracle] {
        registry.register(Arc::new(extended::Extended(db, false)));
        registry
            .register_version(2, Arc::new(extended::Extended(db, true)))
            .expect("unique database behavior");
    }
}

pub async fn test(credential: &Resolved) -> Result<(), String> {
    let database = match credential.kind.as_str() {
        "postgres" => Database::Postgres,
        "mssql" => Database::Mssql,
        "oracle" => Database::Oracle,
        _ => Database::Mysql,
    };
    tokio::time::timeout(super::TIMEOUT, database.connect(credential))
        .await
        .map_err(|_| "database connect timed out")??;
    Ok(())
}

enum DbConnection {
    Postgres(PgConnection),
    Mysql(MySqlConnection),
    Mssql(Box<mssql::Connection>),
    Oracle(Box<oracle::Connection>),
}

impl DbConnection {
    async fn begin(&mut self) -> Result<DbTransaction<'_>, String> {
        match self {
            Self::Oracle(conn) => Ok(DbTransaction::Oracle(conn)),
            Self::Postgres(conn) => {
                let mut tx = conn.begin().await.map_err(db_error)?;
                sqlx::query("SET LOCAL statement_timeout = '30s'")
                    .execute(&mut *tx)
                    .await
                    .map_err(db_error)?;
                Ok(DbTransaction::Postgres(tx))
            }
            Self::Mysql(conn) => conn
                .begin()
                .await
                .map(DbTransaction::Mysql)
                .map_err(db_error),
            Self::Mssql(conn) => {
                Box::pin(conn.begin()).await?;
                Ok(DbTransaction::Mssql(conn))
            }
        }
    }
}

enum DbTransaction<'a> {
    Postgres(Transaction<'a, Postgres>),
    Mysql(Transaction<'a, MySql>),
    /// Rolls back when the connection is dropped, which every error does.
    Mssql(&'a mut mssql::Connection),
    Oracle(&'a mut oracle::Connection),
}

impl DbTransaction<'_> {
    fn system(&self) -> &'static str {
        match self {
            Self::Postgres(_) => "postgresql",
            Self::Mysql(_) => "mysql",
            Self::Mssql(_) => "microsoft.sql_server",
            Self::Oracle(_) => "oracle.db",
        }
    }

    async fn commit(self) -> Result<(), String> {
        match self {
            Self::Postgres(tx) => tx.commit().await.map_err(db_error),
            Self::Mysql(tx) => tx.commit().await.map_err(db_error),
            Self::Mssql(conn) => Box::pin(conn.commit()).await,
            Self::Oracle(conn) => conn.commit().await,
        }
    }

    #[tracing::instrument(target = "wormation", name = "db.query", skip_all,
        fields(otel.kind = "client", db.system.name = self.system(),
            db.operation.name = if statement.rows { "query" } else { "execute" }))]
    async fn run(&mut self, statement: &Statement, output: &mut Output) -> Result<bool, String> {
        self.invoke(statement, output, Response::Normal).await
    }

    async fn invoke(
        &mut self,
        statement: &Statement,
        output: &mut Output,
        response: Response,
    ) -> Result<bool, String> {
        match self {
            Self::Mssql(conn) => return Box::pin(conn.invoke(statement, output, response)).await,
            Self::Oracle(conn) => return conn.invoke(statement, output, response).await,
            Self::Postgres(tx) => {
                let sql = if statement.legacy_pg_rows {
                    format!(
                        "SELECT row_to_json(result) FROM ({}) AS result",
                        statement.sql
                    )
                } else {
                    statement.sql.clone()
                };
                // SQL is authored in the workflow or assembled from validated
                // identifiers. Item values are bound separately.
                let mut query = sqlx::query(AssertSqlSafe(sql));
                for param in &statement.params {
                    query = match param {
                        Value::Bool(value) => query.bind(value),
                        Value::Number(value) if value.is_i64() => query.bind(value.as_i64()),
                        Value::Number(value) if value.is_f64() => query.bind(value.as_f64()),
                        Value::Number(_) => {
                            return Err("PostgreSQL parameter exceeds signed 64-bit range".into());
                        }
                        Value::String(value) => query.bind(value),
                        Value::Null => query.bind(PgNull),
                        value => query.bind(Json(value)),
                    };
                }
                if matches!(response, Response::Probe) {
                    return Ok(query
                        .fetch_optional(&mut **tx)
                        .await
                        .map_err(db_error)?
                        .is_some());
                }
                if matches!(response, Response::Procedure) {
                    let mut rows = query.fetch(&mut **tx);
                    let mut out = json!({});
                    if let Some(row) = rows.try_next().await.map_err(db_error)? {
                        out = postgres_values(row)?;
                        output.nested += 1;
                        if rows.try_next().await.map_err(db_error)?.is_some() {
                            return Err("unexpected additional procedure row".into());
                        }
                    }
                    output.push(json!({"out":out,"resultSets":[]}))?;
                } else if statement.rows {
                    let mut rows = query.fetch(&mut **tx);
                    while let Some(row) = rows.try_next().await.map_err(db_error)? {
                        if statement.page_limit == Some(output.rows.len()) {
                            return Ok(true);
                        }
                        let value = if statement.legacy_pg_rows {
                            row.try_get::<Json<Value>, _>(0).map_err(db_error)?.0
                        } else {
                            postgres_values(row)?
                        };
                        output.push(value)?;
                    }
                } else {
                    let result = query.execute(&mut **tx).await.map_err(db_error)?;
                    output.push(json!({"rowsAffected":result.rows_affected()}))?;
                }
            }
            Self::Mysql(tx) => {
                let mut query = sqlx::query(AssertSqlSafe(statement.sql.as_str()));
                for param in &statement.params {
                    query = match param {
                        Value::Bool(value) => query.bind(value),
                        Value::Number(value) if value.is_i64() => query.bind(value.as_i64()),
                        Value::Number(value) if value.is_u64() => query.bind(value.as_u64()),
                        Value::Number(value) => query.bind(value.as_f64()),
                        Value::String(value) => query.bind(value),
                        Value::Null => query.bind(Option::<String>::None),
                        value => query.bind(Json(value)),
                    };
                }
                if matches!(response, Response::Probe) {
                    return Ok(query
                        .fetch_optional(&mut **tx)
                        .await
                        .map_err(db_error)?
                        .is_some());
                }
                if matches!(response, Response::Procedure) {
                    use sqlx::Executor;
                    routine::read_sets(tx.fetch_many(query), output).await?;
                } else if statement.rows {
                    let mut rows = query.fetch(&mut **tx);
                    while let Some(row) = rows.try_next().await.map_err(db_error)? {
                        if statement.page_limit == Some(output.rows.len()) {
                            return Ok(true);
                        }
                        output.push(mysql_values(row, statement.modern)?)?;
                    }
                } else {
                    let result = query.execute(&mut **tx).await.map_err(db_error)?;
                    output.push(json!({"rowsAffected":result.rows_affected()}))?;
                }
            }
        }
        Ok(false)
    }
}

struct PgNull;

impl sqlx::Type<Postgres> for PgNull {
    fn type_info() -> sqlx::postgres::PgTypeInfo {
        sqlx::postgres::PgTypeInfo::with_oid(sqlx::postgres::types::Oid(0))
    }
}

impl sqlx::Encode<'_, Postgres> for PgNull {
    fn encode_by_ref(
        &self,
        _: &mut sqlx::postgres::PgArgumentBuffer,
    ) -> Result<sqlx::encode::IsNull, sqlx::error::BoxDynError> {
        Ok(sqlx::encode::IsNull::Yes)
    }
}

fn db_error(error: sqlx::Error) -> String {
    error.to_string()
}

fn postgres_values(row: PgRow) -> Result<Value, String> {
    let mut result = Map::new();
    for (index, column) in row.columns().iter().enumerate() {
        let value = if row.try_get_raw(index).map_err(db_error)?.is_null() {
            Value::Null
        } else {
            macro_rules! read {
                ($ty:ty) => {
                    json!(row.try_get::<$ty, _>(index).map_err(db_error)?)
                };
            }
            match column.type_info().name() {
                "BOOL" => read!(bool),
                "INT2" => read!(i16),
                "INT4" => read!(i32),
                "INT8" => read!(i64),
                "FLOAT4" => read!(f32),
                "FLOAT8" => read!(f64),
                "NUMERIC" => json!(
                    row.try_get::<sqlx::types::BigDecimal, _>(index)
                        .map_err(db_error)?
                        .normalized()
                        .to_plain_string()
                ),
                "TEXT" | "VARCHAR" | "CHAR" | "NAME" | "UNKNOWN" => read!(String),
                "UUID" => read!(wormation_db::Uuid),
                "DATE" => read!(chrono::NaiveDate),
                "TIME" => read!(chrono::NaiveTime),
                "TIMESTAMP" => read!(chrono::NaiveDateTime),
                "TIMESTAMPTZ" => read!(chrono::DateTime<chrono::Utc>),
                "JSON" | "JSONB" => row.try_get::<Json<Value>, _>(index).map_err(db_error)?.0,
                "BYTEA" => binary_value(&row.try_get::<Vec<u8>, _>(index).map_err(db_error)?),
                "BOOL[]" => read!(Vec<Option<bool>>),
                "INT2[]" => read!(Vec<Option<i16>>),
                "INT4[]" => read!(Vec<Option<i32>>),
                "INT8[]" => read!(Vec<Option<i64>>),
                "TEXT[]" | "VARCHAR[]" | "CHAR[]" => read!(Vec<Option<String>>),
                ty => {
                    return Err(format!(
                        "cast PostgreSQL column `{}` ({ty}) to text in the query, or omit it from the selected columns",
                        column.name()
                    ));
                }
            }
        };
        if result.insert(column.name().into(), value).is_some() {
            return Err(format!(
                "give duplicate column `{}` a unique SQL alias",
                column.name()
            ));
        }
    }
    Ok(Value::Object(result))
}

fn mysql_values(row: MySqlRow, modern: bool) -> Result<Value, String> {
    let mut result = Map::new();
    for (index, column) in row.columns().iter().enumerate() {
        let ty = column.type_info().name();
        let value = if row.try_get_raw(index).map_err(db_error)?.is_null() {
            Value::Null
        } else {
            match ty {
                "BOOLEAN" => json!(row.try_get::<bool, _>(index).map_err(db_error)?),
                "TINYINT" | "SMALLINT" | "MEDIUMINT" | "INT" | "BIGINT" => {
                    json!(row.try_get::<i64, _>(index).map_err(db_error)?)
                }
                "TINYINT UNSIGNED" | "SMALLINT UNSIGNED" | "MEDIUMINT UNSIGNED"
                | "INT UNSIGNED" | "BIGINT UNSIGNED" | "YEAR" => {
                    json!(row.try_get::<u64, _>(index).map_err(db_error)?)
                }
                "FLOAT" => json!(row.try_get::<f32, _>(index).map_err(db_error)?),
                "DOUBLE" => json!(row.try_get::<f64, _>(index).map_err(db_error)?),
                "DATE" => json!(
                    row.try_get::<chrono::NaiveDate, _>(index)
                        .map_err(db_error)?
                ),
                "TIMESTAMP" => json!(
                    row.try_get::<chrono::DateTime<chrono::Utc>, _>(index)
                        .map_err(db_error)?
                ),
                "DATETIME" => json!(
                    row.try_get::<chrono::NaiveDateTime, _>(index)
                        .map_err(db_error)?
                ),
                "JSON" => row.try_get::<Json<Value>, _>(index).map_err(db_error)?.0,
                "DECIMAL" if modern => json!(
                    row.try_get::<sqlx::types::BigDecimal, _>(index)
                        .map_err(db_error)?
                        .normalized()
                        .to_plain_string()
                ),
                "TIME" if modern => json!(
                    row.try_get::<sqlx::mysql::types::MySqlTime, _>(index)
                        .map_err(db_error)?
                        .to_string()
                ),
                "BINARY" | "VARBINARY" if modern => {
                    let bytes = row.try_get::<Vec<u8>, _>(index).map_err(db_error)?;
                    // MySQL also uses VARBINARY for text returned by statements such as SHOW TABLES.
                    std::str::from_utf8(&bytes)
                        .map_or_else(|_| binary_value(&bytes), |text| json!(text))
                }
                "TINYBLOB" | "BLOB" | "MEDIUMBLOB" | "LONGBLOB" if modern => {
                    binary_value(&row.try_get::<Vec<u8>, _>(index).map_err(db_error)?)
                }
                "CHAR" | "VARCHAR" | "TINYTEXT" | "TEXT" | "MEDIUMTEXT" | "LONGTEXT" | "ENUM"
                | "SET" => json!(row.try_get::<String, _>(index).map_err(db_error)?),
                _ => {
                    return Err(format!(
                        "cast MySQL column `{}` ({ty}) to text in the query",
                        column.name()
                    ));
                }
            }
        };
        if result.insert(column.name().into(), value).is_some() && modern {
            return Err(format!(
                "give duplicate column `{}` a unique SQL alias",
                column.name()
            ));
        }
    }
    Ok(Value::Object(result))
}

fn binary_value(bytes: &[u8]) -> Value {
    json!({"base64": STANDARD.encode(bytes)})
}

#[derive(Default)]
struct Output {
    rows: Vec<Value>,
    bytes: usize,
    nested: usize,
}

impl Output {
    fn push(&mut self, value: Value) -> Result<(), String> {
        self.account(&value, self.rows.len())?;
        self.rows.push(value);
        Ok(())
    }

    fn account(&mut self, value: &Value, index: usize) -> Result<(), String> {
        self.bytes = self.bytes.saturating_add(
            serde_json::to_vec(&value)
                .map_err(|error| error.to_string())?
                .len()
                + 1,
        );
        if index + self.nested >= MAX_ROWS || self.bytes > MAX_BYTES {
            return Err(
                "database result exceeds 10,000 rows or 8 MiB; page results in the query".into(),
            );
        }
        Ok(())
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
enum Response {
    Normal,
    Probe,
    Procedure,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Statement {
    oracle: oracle::Kind,
    sql: String,
    params: Vec<Value>,
    rows: bool,
    legacy_pg_rows: bool,
    modern: bool,
    page_limit: Option<usize>,
}

// Validate the shape at save time, but only evaluate expressions in the item's scope.
fn write_fields(
    db: Database,
    config: &Value,
    scope: Option<&Scope<'_>>,
) -> Result<Map<String, Value>, String> {
    if config.get("values").is_some() {
        return Err("choose either writeFields or JSON values".into());
    }
    let fields = config["writeFields"]
        .as_array()
        .filter(|v| (1..=128).contains(&v.len()))
        .ok_or("provide values for 1 to 128 columns")?;
    let mut data = Map::new();
    for field in fields {
        let column = field["column"].as_str().ok_or("provide a column name")?;
        if scope.is_none() {
            if config["table"].is_string() && config["relation"].as_str().is_none_or(str::is_empty)
            {
                db.ident(column)?;
            } else {
                db.quote(column)?;
            }
        }
        if data.contains_key(column) {
            return Err(format!("duplicate column `{column}`"));
        }
        let invalid = || format!("provide one literal or expression for column `{column}`");
        let value = match (field.get("literal"), field.get("expression")) {
            (Some(value), None) if !value.is_array() && !value.is_object() => value.clone(),
            (None, Some(Value::String(source))) if wormation_expr::is_template(source) => {
                let error = || format!("invalid expression for column `{column}`");
                if let Some(scope) = scope {
                    wormation_expr::render(source, scope).map_err(|_| error())?
                } else {
                    let mut valid = true;
                    wormation_expr::map_templates(source, |expr| {
                        valid &= wormation_expr::check_syntax(expr.trim()).is_ok();
                        String::new()
                    })
                    .map_err(|_| error())?;
                    if !valid {
                        return Err(error());
                    }
                    Value::Null
                }
            }
            _ => return Err(invalid()),
        };
        if matches!(db, Database::Postgres) && value.is_u64() && !value.is_i64() {
            return Err(format!("column `{column}` exceeds the signed 64-bit range"));
        }
        data.insert(column.to_owned(), value);
    }
    if operation(config) == "upsert"
        && (scope.is_some() || config["$expressions"].get("keys").is_none())
    {
        let mut seen = std::collections::BTreeSet::new();
        for key in config["keys"]
            .as_str()
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
        {
            if !data.contains_key(key) || !seen.insert(key) {
                return Err("choose distinct conflict keys from the mapped columns".into());
            }
        }
    }
    Ok(data)
}

impl Statement {
    #[cfg(test)]
    fn new(db: Database, config: &Value, scope: &Scope<'_>) -> Result<Self, String> {
        Self::typed(db, config, scope, &oracle::Columns::default())
    }

    fn typed(
        db: Database,
        config: &Value,
        scope: &Scope<'_>,
        types: &oracle::Columns,
    ) -> Result<Self, String> {
        let operation = operation(config);
        let render_json = |key: &str, default: &str| {
            let source = config[key].as_str().unwrap_or(default);
            let text = render_string(source, scope).map_err(|error| error.to_string())?;
            serde_json::from_str::<Value>(&text).map_err(|error| format!("{key}: {error}"))
        };
        if matches!(operation, "query" | "execute") {
            let modern = db.modern_sql(config);
            let sql = config["sql"].as_str().unwrap_or_default();
            let sql = if modern {
                sql
            } else {
                sql.trim().trim_end_matches(';')
            };
            if sql.trim().is_empty() {
                return Err("enter a SQL statement".into());
            }
            if matches!(db, Database::Mssql) {
                mssql::check_sql(sql)?;
            }
            let params = if modern {
                let source = &config["parameters"];
                let literal = match source {
                    Value::String(text) => serde_json::from_str::<Value>(text).ok(),
                    Value::Array(_) => Some(source.clone()),
                    _ => None,
                };
                match literal {
                    Some(value) => render_value(&value, scope).map_err(|err| err.to_string())?,
                    None if source.is_string() || source.is_null() => {
                        render_json("parameters", "[]")?
                    }
                    None => return Err("parameters must be an array".into()),
                }
            } else {
                render_json("parameters", "[]")?
            };
            let params = params
                .as_array()
                .cloned()
                .ok_or("parameters must be an array")?;
            return Ok(Self {
                oracle: oracle::Kind::Sql,
                sql: if matches!(db, Database::Oracle) {
                    oracle::sql(sql)?
                } else {
                    sql.to_owned()
                },
                params,
                rows: operation == "query",
                legacy_pg_rows: operation == "query" && !modern,
                modern,
                page_limit: None,
            });
        }
        if !matches!(operation, "insert" | "upsert") {
            return Err("select a database operation".into());
        }
        let structured = matches!(db, Database::Mssql | Database::Oracle)
            || config["relation"].as_str().is_some_and(|s| !s.is_empty());
        let table = if structured {
            match config["namespace"].as_str().filter(|s| !s.is_empty()) {
                Some(namespace) => format!(
                    "{}.{}",
                    db.quote(namespace)?,
                    db.quote(config["relation"].as_str().unwrap_or_default())?
                ),
                None => db.quote(config["relation"].as_str().unwrap_or_default())?,
            }
        } else {
            config["table"]
                .as_str()
                .unwrap_or_default()
                .split('.')
                .map(|part| db.ident(part))
                .collect::<Result<Vec<_>, _>>()?
                .join(".")
        };
        let identifier = |value| {
            if structured {
                db.quote(value)
            } else {
                db.ident(value)
            }
        };
        let data = if config.get("writeFields").is_some() {
            write_fields(db, config, Some(scope))?
        } else if let Value::Object(data) = render_json("values", "{}")? {
            data
        } else {
            return Err("values must be an object".into());
        };
        if data.is_empty() || data.len() > 128 {
            return Err("provide values for 1 to 128 columns".into());
        }
        let columns = data
            .keys()
            .map(|name| identifier(name.as_str()))
            .collect::<Result<Vec<_>, _>>()?;
        if matches!(db, Database::Mssql) {
            return mssql_write(config, &table, data);
        }
        if matches!(db, Database::Oracle) {
            return oracle::write(config, &table, data, types);
        }
        let mut sql = match db {
            Database::Postgres => {
                // Let PostgreSQL coerce the JSON values to the actual column
                // types (including timestamps, UUIDs and domains) instead of
                // binding literal strings as text parameters.
                let projection = columns.join(", ");
                format!(
                    "INSERT INTO {table} ({projection}) SELECT {projection} FROM jsonb_populate_record(NULL::{table}, $1::jsonb)"
                )
            }
            _ => {
                let markers: Vec<_> = (1..=columns.len()).map(|index| db.marker(index)).collect();
                format!(
                    "INSERT INTO {table} ({}) VALUES ({})",
                    columns.join(", "),
                    markers.join(", ")
                )
            }
        };
        if operation == "upsert" {
            let keys: Vec<_> = config["keys"]
                .as_str()
                .unwrap_or_default()
                .split(',')
                .map(str::trim)
                .collect();
            if keys.iter().any(|key| !data.contains_key(*key)) {
                return Err("each conflict key must also be present in values".into());
            }
            let key_columns = keys
                .iter()
                .map(|key| identifier(key))
                .collect::<Result<Vec<_>, _>>()?;
            let updates: Vec<_> = columns
                .iter()
                .filter(|column| !key_columns.contains(column))
                .map(|column| match db {
                    Database::Postgres => format!("{column} = EXCLUDED.{column}"),
                    _ => format!("{column} = VALUES({column})"),
                })
                .collect();
            match db {
                Database::Postgres => {
                    sql.push_str(&format!(" ON CONFLICT ({})", key_columns.join(", ")));
                    if updates.is_empty() {
                        sql.push_str(" DO NOTHING");
                    } else {
                        sql.push_str(&format!(" DO UPDATE SET {}", updates.join(", ")));
                    }
                }
                _ => {
                    sql.push_str(" ON DUPLICATE KEY UPDATE ");
                    if updates.is_empty() {
                        sql.push_str(&format!("{} = {}", key_columns[0], key_columns[0]));
                    } else {
                        sql.push_str(&updates.join(", "));
                    }
                }
            }
        }
        let params = match db {
            Database::Postgres => vec![Value::Object(data)],
            _ => data.into_iter().map(|(_, value)| value).collect(),
        };
        Ok(Self {
            oracle: oracle::Kind::Sql,
            sql,
            params,
            rows: false,
            legacy_pg_rows: false,
            modern: false,
            page_limit: None,
        })
    }
}

fn operation(config: &Value) -> &str {
    config["operation"].as_str().unwrap_or("query")
}

/// One assignment per column. Without a type, a NULL parameter is text, which SQL Server does
/// not convert to every column type.
fn mssql_marker(params: &mut Vec<Value>, value: Value) -> String {
    if value.is_null() {
        return "NULL".into();
    }
    params.push(value);
    Database::Mssql.marker(params.len())
}

fn mssql_write(config: &Value, table: &str, data: Map<String, Value>) -> Result<Statement, String> {
    let db = Database::Mssql;
    let mut params = Vec::new();
    let mut names = Vec::new();
    let mut columns = Vec::new();
    let mut markers = Vec::new();
    for (name, value) in data {
        columns.push(db.quote(&name)?);
        markers.push(mssql_marker(&mut params, value));
        names.push(name);
    }
    let (projection, values) = (columns.join(", "), markers.join(", "));
    let insert = format!("INSERT INTO {table} ({projection})");
    let sql = if operation(config) == "upsert" {
        let keys: Vec<_> = config["keys"]
            .as_str()
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .collect();
        if keys.iter().any(|key| !names.iter().any(|name| name == key)) {
            return Err("each conflict key must also be present in values".into());
        }
        let (mut matches, mut updates) = (Vec::new(), Vec::new());
        for ((name, column), marker) in names.iter().zip(&columns).zip(&markers) {
            let list = if keys.contains(&name.as_str()) {
                &mut matches
            } else {
                &mut updates
            };
            list.push(format!("{column} = {marker}"));
        }
        let matches = matches.join(" AND ");
        // The range lock also covers a missing key, so concurrent upserts wait for each other.
        let locks = "WITH (UPDLOCK, HOLDLOCK)";
        if updates.is_empty() {
            format!(
                "{insert} SELECT {values} WHERE NOT EXISTS (SELECT 1 FROM {table} {locks} WHERE {matches})"
            )
        } else {
            format!(
                "UPDATE {table} {locks} SET {} WHERE {matches}; IF @@ROWCOUNT = 0 {insert} VALUES ({values})",
                updates.join(", ")
            )
        }
    } else {
        format!("{insert} VALUES ({values})")
    };
    Ok(Statement {
        oracle: oracle::Kind::Sql,
        sql,
        params,
        rows: false,
        legacy_pg_rows: false,
        modern: true,
        page_limit: None,
    })
}

#[async_trait]
impl Node for Database {
    fn descriptor(&self) -> NodeDescriptor {
        let kind = self.kind();
        let (display, icon) = match self {
            Self::Postgres => ("PostgreSQL", "brand:postgresql"),
            Self::Mysql => ("MySQL", "brand:mysql"),
            Self::Mariadb => ("MariaDB", "database"),
            Self::Mssql => ("Microsoft SQL Server", "database-zap"),
            Self::Oracle => ("Oracle Database", "cylinder"),
        };
        let namespace = if matches!(self, Self::Postgres | Self::Mssql | Self::Oracle) {
            "Schema"
        } else {
            "Database"
        };
        let example = match self {
            Self::Postgres => "SELECT $1::text AS value",
            Self::Mssql => "SELECT @P1 AS value",
            Self::Oracle => "SELECT :1 AS \"value\" FROM dual",
            Self::Mysql | Self::Mariadb => "SELECT ? AS value",
        };
        NodeDescriptor {
            kind: format!("integration.{kind}").into(),
            display_name: display.into(),
            category: "Integrations".into(),
            description: "Run SQL or select, insert and upsert rows with bound parameters.".into(),
            icon: icon.into(),
            inputs: vec!["main".into()],
            outputs: vec!["main".into()],
            dynamic_outputs: true,
            trigger: false,
            config_schema: json!({
                "examples":[
                    {"operation":"upsert","relation":"customers","keys":"id","writeFields":[
                        {"column":"id","expression":"{{ $json.id }}"},{"column":"status","literal":"new"}]},
                    {"operation":"insert","relation":"customers","values":"{{ $json }}"},
                    {"operation":"query","sqlVersion":1,"sqlMode":"once","sql":example,"parameters":["{{ $json.value }}"]},
                    {"operation":"select","namespace":self.namespace(),
                     "relation":"orders","columns":["id","status"],
                     "filters":[{"column":"status","operator":"eq","value":"paid"}],"filterMatch":"all",
                     "sort":[{"column":"id","direction":"asc"}],"limit":100,"pagination":true,"offset":0},
                    {"operation":"select","namespace":self.namespace(),
                     "relation":"orders","filters":{"combinator":"and","children":[
                        {"combinator":"or","children":[
                            {"column":"status","operator":"eq","value":"paid"},
                            {"column":"status","operator":"eq","value":"queued"}
                        ]},
                        {"column":"archived_at","operator":"isNull"}
                     ]}}
                ],
                "fields":[
                {"name":"credential","label":"Database credential","type":"credential","required":true},
                {"name":"operation","label":"Operation","type":"select","default":"query",
                 "options":[{"value":"query","label":"Run SQL (return rows)"},{"value":"execute","label":"Run SQL (affected rows)"},
                            {"value":"select","label":"Select Rows"},{"value":"insert","label":"Insert row"},{"value":"upsert","label":"Upsert row"}]},
                {"name":"sqlVersion","label":"SQL configuration version","type":"hidden","initial":1},
                {"name":"sqlMode","label":"Run","type":"select","default":"once",
                 "options":[{"value":"once","label":"Once"},{"value":"each","label":"For each input item"}],
                 "showIf":{"operation":["query","execute"],"sqlVersion":["1"]}},
                {"name":"sql","label":"SQL statement","type":"code","required":true,"placeholder":example,
                 "showIf":{"operation":["query","execute"]}},
                {"name":"parameters","label":"Bound parameters (JSON array)","type":"code","expression":true,"default":"[]",
                 "showIf":{"operation":["query","execute"]}},
                {"name":"databaseTarget","label":"Table","type":"databaseTarget","namespaceLabel":namespace,"showIf":{"operation":["select","insert","upsert"]}},
                {"name":"databaseSelect","label":"Rows","type":"databaseSelect","showIf":{"operation":["select"]}},
                {"name":"writeFields","label":"Column values","type":"databaseWrite","expression":true,
                 "description":"Map 1–128 columns to a scalar literal or per-item expression, or supply values as a JSON object template string instead.",
                 "showIf":{"operation":["insert","upsert"]}},
                {"name":"keys","label":"Conflict key columns (comma-separated)","type":"string","required":true,
                 "showIf":{"operation":["upsert"]}}
            ]}),
            credentials: match self {
                Self::Postgres => POSTGRES_AUTH,
                Self::Mysql | Self::Mariadb => MYSQL_AUTH,
                Self::Mssql => MSSQL_AUTH,
                Self::Oracle => &[CredentialField {
                    field: "credential",
                    types: &["oracle"],
                    required: true,
                }],
            },
        }
    }

    fn check_config(&self, config: &Value) -> Result<(), String> {
        if operation(config) == "select" {
            select::Selection::new(*self, config)?;
        } else if matches!(operation(config), "insert" | "upsert")
            && config.get("writeFields").is_some()
        {
            write_fields(*self, config, None)?;
        } else if self.modern_sql(config) && matches!(operation(config), "query" | "execute") {
            if config["sql"]
                .as_str()
                .is_none_or(|sql| sql.trim().is_empty())
            {
                return Err("enter a SQL statement".into());
            }
            if matches!(self, Self::Mssql) {
                mssql::check_sql(config["sql"].as_str().unwrap_or_default())?;
            }
            if matches!(self, Self::Oracle) {
                oracle::sql(config["sql"].as_str().unwrap_or_default())?;
            }
            if !matches!(
                config["sqlMode"].as_str().unwrap_or("once"),
                "once" | "each"
            ) {
                return Err("select Once or For each input item".into());
            }
        }
        Ok(())
    }

    fn check_config_with_bindings(
        &self,
        config: &Value,
        bindings: &Map<String, Value>,
    ) -> Result<(), String> {
        if operation(config) == "select" {
            select::Selection::check_bound_filters(*self, config, bindings)?;
        } else if matches!(operation(config), "insert" | "upsert")
            && config.get("writeFields").is_some()
        {
            write_fields(*self, config, None)?;
        }
        Ok(())
    }

    fn output_ports(&self, config: &Value) -> Vec<String> {
        if operation(config) == "select" && config["pagination"] == true {
            vec!["main".into(), "page".into()]
        } else {
            vec!["main".into()]
        }
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        self.check_config(ctx.config).map_err(NodeError::Config)?;
        let credential = super::credential(&ctx, self.credential_kind()).await?;
        let items = ctx.take_main();
        let scope = ctx.scope();
        let execute = async {
            let mut conn = self
                .connect(&credential)
                .await
                .map_err(NodeError::Execution)?;
            let mut tx = conn
                .begin()
                .await
                .map_err(|error| NodeError::Execution(credential.secrets.redact(&error)))?;
            let mut output = Output::default();
            let types = oracle::columns(&mut tx, ctx.config)
                .await
                .map_err(NodeError::Execution)?;
            if operation(ctx.config) == "select"
                && let Some(item) = items.first()
            {
                let mut selection =
                    select::Selection::new(*self, ctx.config).map_err(NodeError::Config)?;
                selection.types = types;
                let page = selection
                    .run(&mut tx, &scope.item(item, &items, 0), &mut output)
                    .await
                    .map_err(|error| NodeError::Execution(credential.secrets.redact(&error)))?;
                tx.commit()
                    .await
                    .map_err(|error| NodeError::Execution(credential.secrets.redact(&error)))?;
                let mut ports = BTreeMap::from([("main".into(), output.rows)]);
                if let Some(page) = page {
                    ports.insert("page".into(), vec![page]);
                }
                return Ok(NodeResult::Output(ports));
            }
            let once = self.modern_sql(ctx.config)
                && matches!(operation(ctx.config), "query" | "execute")
                && ctx.config["sqlMode"] != "each";
            let count = if once { 1 } else { items.len() };
            for (index, item) in items.iter().take(count).enumerate() {
                let statement =
                    Statement::typed(*self, ctx.config, &scope.item(item, &items, index), &types)
                        .map_err(|error| NodeError::item(index, error))?;
                tx.run(&statement, &mut output)
                    .await
                    .map_err(|error| NodeError::item(index, credential.secrets.redact(&error)))?;
            }
            tx.commit()
                .await
                .map_err(|error| NodeError::Execution(credential.secrets.redact(&error)))?;
            Ok(NodeResult::main(output.rows))
        };
        tokio::select! {
            biased;
            _ = ctx.cancellation.cancelled(), if matches!(self,Self::Oracle) => Err(NodeError::Execution("Oracle execution cancelled".into())),
            result = tokio::time::timeout(super::TIMEOUT, execute) => result
                .map_err(|_| NodeError::Execution("database operation timed out".into()))?,
        }
    }
}
