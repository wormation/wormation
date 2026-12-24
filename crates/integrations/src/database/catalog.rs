use sqlx::{AssertSqlSafe, Row};
use wormation_credentials::Resolved;
use wormation_db::credential_jobs::{DatabaseCatalogPage, DatabaseCatalogRequest, DatabaseColumn};

use super::{Database, DbConnection, DbTransaction, db_error};

pub async fn browse(
    credential: &Resolved,
    request: &DatabaseCatalogRequest,
) -> Result<DatabaseCatalogPage, String> {
    let db = match credential.kind.as_str() {
        "postgres" => Database::Postgres,
        "mysql" => Database::Mysql,
        "mssql" => Database::Mssql,
        "oracle" => Database::Oracle,
        _ => {
            return Err(
                "select a PostgreSQL, MySQL-compatible, Oracle or SQL Server credential".into(),
            );
        }
    };
    let fetch = async {
        let mut connection = db.connect(credential).await?;
        let mut entries = match &mut connection {
            DbConnection::Mssql(connection) => Box::pin(connection.catalog(request)).await?,
            DbConnection::Oracle(connection) => connection.catalog(request).await?,
            connection => catalog_entries(connection, request)
                .await
                .map_err(db_error)?,
        };
        let next_offset = (entries.len() > request.limit as usize)
            .then_some(request.offset + request.limit)
            .filter(|offset| *offset <= 1_000_000);
        entries.truncate(request.limit as usize);
        let names = entries.iter().map(|(name, _)| name.clone()).collect();
        let columns = entries
            .into_iter()
            .filter_map(|(_, column)| column)
            .collect();
        Ok(DatabaseCatalogPage {
            names,
            next_offset,
            columns,
        })
    };
    tokio::time::timeout(std::time::Duration::from_secs(10), fetch)
        .await
        .map_err(|_| "database catalog lookup timed out".to_string())?
        .map_err(|error: String| credential.secrets.redact(&error))
}

macro_rules! pg_visible_relation {
    () => {
        "c.relkind IN ('r', 'p', 'v', 'm', 'f')
         AND has_schema_privilege(n.oid, 'USAGE')
         AND (has_table_privilege(c.oid, 'SELECT,INSERT,UPDATE')
              OR has_any_column_privilege(c.oid, 'SELECT,INSERT,UPDATE'))"
    };
}

async fn catalog_entries(
    conn: &mut DbConnection,
    request: &DatabaseCatalogRequest,
) -> Result<Vec<(String, Option<DatabaseColumn>)>, sqlx::Error> {
    let namespace = request.namespace.as_deref();
    let relation = request.relation.as_deref();
    let search = &request.search;
    let limit = i64::from(request.limit) + 1;
    let offset = i64::from(request.offset);
    match conn {
        DbConnection::Mssql(_) | DbConnection::Oracle(_) => unreachable!("has its own catalog"),
        DbConnection::Postgres(conn) => {
            let sql = match (namespace, relation) {
                (Some(_), Some(_)) => concat!(
                    "SELECT a.attname::text AS name, pg_catalog.format_type(a.atttypid,a.atttypmod),
                            NOT a.attnotnull, (a.atthasdef OR a.attidentity = 'd'),
                            (a.attgenerated <> '' OR a.attidentity = 'a')
                     FROM pg_catalog.pg_attribute a
                     JOIN pg_catalog.pg_class c ON c.oid = a.attrelid
                     JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
                     WHERE n.nspname::text = $1 AND c.relname::text = $2
                       AND a.attnum > 0 AND NOT a.attisdropped
                       AND has_column_privilege(c.oid, a.attnum, 'SELECT,INSERT,UPDATE') AND ",
                    pg_visible_relation!()
                ),
                (Some(_), None) => concat!(
                    "SELECT c.relname::text AS name
                     FROM pg_catalog.pg_class c
                     JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
                     WHERE n.nspname::text = $1 AND $2::text IS NULL AND ",
                    pg_visible_relation!()
                ),
                _ => {
                    "SELECT n.nspname::text AS name FROM pg_catalog.pg_namespace n
                      WHERE $1::text IS NULL AND $2::text IS NULL
                        AND n.nspname NOT IN ('pg_catalog', 'information_schema')
                        AND n.nspname !~ '^pg_(temp|toast)'
                        AND has_schema_privilege(n.oid, 'USAGE')"
                }
            };
            sqlx::query(AssertSqlSafe(format!(
                "SELECT * FROM ({sql}) catalog WHERE strpos(lower(name), lower($3)) > 0
                 ORDER BY name COLLATE \"C\" LIMIT $4 OFFSET $5"
            )))
            .bind(namespace)
            .bind(relation)
            .bind(search)
            .bind(limit)
            .bind(offset)
            .try_map(|row: sqlx::postgres::PgRow| {
                let name: String = row.try_get(0)?;
                let column = if row.len() > 1 {
                    Some(DatabaseColumn {
                        name: name.clone(),
                        native_type: row.try_get(1)?,
                        nullable: row.try_get(2)?,
                        has_default: row.try_get(3)?,
                        generated: row.try_get(4)?,
                    })
                } else {
                    None
                };
                Ok((name, column))
            })
            .fetch_all(conn)
            .await
        }
        DbConnection::Mysql(conn) => {
            let sql = match (namespace, relation) {
                (Some(_), Some(_)) => {
                    "SELECT COLUMN_NAME AS name, DATA_TYPE, IS_NULLABLE, COLUMN_DEFAULT IS NOT NULL AS has_default, EXTRA
                     FROM INFORMATION_SCHEMA.COLUMNS
                     WHERE CAST(TABLE_SCHEMA AS BINARY) = CAST(? AS BINARY)
                       AND CAST(TABLE_NAME AS BINARY) = CAST(? AS BINARY)"
                }
                (Some(_), None) => {
                    "SELECT TABLE_NAME AS name FROM INFORMATION_SCHEMA.TABLES
                     WHERE CAST(TABLE_SCHEMA AS BINARY) = CAST(? AS BINARY) AND ? IS NULL
                       AND TABLE_TYPE IN ('BASE TABLE', 'VIEW', 'SYSTEM VERSIONED')"
                }
                _ => {
                    "SELECT SCHEMA_NAME AS name FROM INFORMATION_SCHEMA.SCHEMATA
                     WHERE ? IS NULL AND ? IS NULL
                       AND SCHEMA_NAME NOT IN ('information_schema', 'mysql', 'performance_schema', 'sys')"
                }
            };
            sqlx::query(AssertSqlSafe(format!(
                "SELECT * FROM ({sql}) catalog WHERE LOCATE(LOWER(?), LOWER(name)) > 0
                 ORDER BY CAST(name AS BINARY) LIMIT ? OFFSET ?"
            )))
            .bind(namespace)
            .bind(relation)
            .bind(search)
            .bind(limit)
            .bind(offset)
            .try_map(|row: sqlx::mysql::MySqlRow| {
                let name: String = row.try_get(0)?;
                let column = if row.len() > 1 {
                    let extra = row.try_get::<String, _>(4)?.to_ascii_lowercase();
                    Some(DatabaseColumn {
                        name: name.clone(),
                        native_type: row.try_get(1)?,
                        nullable: row.try_get::<String, _>(2)? == "YES",
                        has_default: row.try_get::<i64, _>(3)? != 0
                            || extra.contains("auto_increment"),
                        generated: extra.contains(" generated"),
                    })
                } else {
                    None
                };
                Ok((name, column))
            })
            .fetch_all(conn)
            .await
        }
    }
}

pub(super) async fn primary_key(
    tx: &mut DbTransaction<'_>,
    namespace: &str,
    relation: &str,
) -> Result<Vec<String>, String> {
    match tx {
        DbTransaction::Mssql(conn) => return Box::pin(conn.primary_key(namespace, relation)).await,
        DbTransaction::Oracle(conn) => return conn.primary_key(namespace, relation).await,
        DbTransaction::Postgres(tx) => {
            sqlx::query_scalar(concat!(
                "SELECT a.attname::text
             FROM pg_catalog.pg_index i
             JOIN pg_catalog.pg_class c ON c.oid = i.indrelid
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
             JOIN LATERAL unnest(i.indkey) WITH ORDINALITY AS k(attnum, position)
               ON k.position <= i.indnkeyatts
             JOIN pg_catalog.pg_attribute a ON a.attrelid = c.oid AND a.attnum = k.attnum
             WHERE i.indisprimary AND i.indisvalid
               AND n.nspname::text = $1 AND c.relname::text = $2 AND ",
                pg_visible_relation!(),
                " ORDER BY k.position"
            ))
            .bind(namespace)
            .bind(relation)
            .fetch_all(&mut **tx)
            .await
        }
        DbTransaction::Mysql(tx) => {
            sqlx::query_scalar(
                "SELECT COLUMN_NAME FROM INFORMATION_SCHEMA.KEY_COLUMN_USAGE
             WHERE CAST(TABLE_SCHEMA AS BINARY) = CAST(? AS BINARY)
               AND CAST(TABLE_NAME AS BINARY) = CAST(? AS BINARY) AND CONSTRAINT_NAME = 'PRIMARY'
             ORDER BY ORDINAL_POSITION",
            )
            .bind(namespace)
            .bind(relation)
            .fetch_all(&mut **tx)
            .await
        }
    }
    .map_err(db_error)
}
