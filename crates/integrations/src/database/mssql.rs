//! Microsoft SQL Server over TDS. Never use a connection again after an error, a timeout or an
//! unread result: the client can then return the rows of the previous query.
use std::{
    io,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
    task::{Context, Poll},
};

use chrono::SubsecRound;
use futures_util::TryStreamExt;
use serde_json::{Map, Value, json};
use tiberius::{
    AuthMethod, Client, ColumnData, ColumnType, EncryptionLevel, FromSql, Query, QueryItem, Row,
    error::Error,
    numeric::Numeric,
    time::chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::TcpStream,
};
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};
use wormation_credentials::{Resolved, descriptor::MssqlTls};
use wormation_db::credential_jobs::{DatabaseCatalogRequest, DatabaseColumn};

use super::{MAX_BYTES, MAX_ROWS, Output, Response, Statement, binary_value};

/// For one statement. Text uses two bytes per character on the wire.
const MAX_WIRE: usize = 4 * MAX_BYTES;
/// SQL Server allows 2,100 parameters and uses two of them for the statement itself.
const MAX_PARAMS: usize = 2_098;
/// The client reads `money` as a float, which is exact up to here.
const MAX_MONEY: f64 = 900_000_000_000.0;
/// SQL Server leaves `ARITHABORT` off. Writes to filtered indexes and computed columns then fail.
const SESSION: &str = "SET ANSI_NULLS, ANSI_PADDING, ANSI_WARNINGS, ARITHABORT, \
     CONCAT_NULL_YIELDS_NULL, QUOTED_IDENTIFIER ON; SET NUMERIC_ROUNDABORT OFF";

/// Stops reading before a single huge value fills the memory.
struct Limited {
    stream: TcpStream,
    read: Arc<AtomicUsize>,
}

impl AsyncRead for Limited {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let result = Pin::new(&mut self.stream).poll_read(cx, buf);
        let read = buf.filled().len() - before;
        if self.read.fetch_add(read, Relaxed) + read > MAX_WIRE {
            return Poll::Ready(Err(io::Error::other(
                "database result exceeds 8 MiB; page results in the query",
            )));
        }
        result
    }
}

impl AsyncWrite for Limited {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

pub(super) struct Connection {
    client: Client<Compat<Limited>>,
    read: Arc<AtomicUsize>,
}

fn error(error: Error) -> String {
    match error {
        Error::Server(error) => format!(
            "SQL Server error {} on line {}: {}",
            error.code(),
            error.line(),
            error.message()
        ),
        Error::Io { message, .. } => message,
        // The client appends advice for programmers.
        error => {
            let text = error.to_string();
            let end = text.find(" To connect anyway").unwrap_or(text.len());
            text[..end].to_owned()
        }
    }
}

pub(super) async fn connect(credential: &Resolved) -> Result<Connection, String> {
    let mut host = crate::field(credential, "host")?.to_owned();
    let mut port = crate::port(credential, "mssql")?;
    let tls = MssqlTls::parse(credential.public.get("tls").map(String::as_str))
        .map_err(|error| error.to_string())?;
    let password = credential
        .secrets
        .get("password")
        .ok_or("database password is missing")?;
    let mut routed = false;
    loop {
        let mut config = tiberius::Config::new();
        config.host(&host);
        config.port(port);
        config.database(crate::field(credential, "database")?);
        config.application_name("wormation");
        config.authentication(AuthMethod::sql_server(
            crate::field(credential, "username")?,
            password,
        ));
        // Unlike `On`, this refuses a server that declines encryption.
        config.encryption(EncryptionLevel::Required);
        config.lossy_utf16_decoding(true);
        if tls == MssqlTls::Require {
            config.trust_cert();
        }
        let stream = TcpStream::connect((host.as_str(), port))
            .await
            .map_err(|error| error.to_string())?;
        stream
            .set_nodelay(true)
            .map_err(|error| error.to_string())?;
        let read = Arc::new(AtomicUsize::new(0));
        let limited = Limited {
            stream,
            read: read.clone(),
        };
        match Client::connect(config, limited.compat_write()).await {
            Ok(client) => {
                let mut connection = Connection { client, read };
                connection.batch(SESSION).await?;
                return Ok(connection);
            }
            // Azure SQL Database can send clients directly to the node with the database.
            Err(Error::Routing {
                host: to,
                port: to_port,
            }) if !routed => {
                (host, port, routed) = (to, to_port, true);
            }
            Err(failed) => return Err(error(failed)),
        }
    }
}

/// `GO` separates batches in client tools. The server does not know it.
pub(super) fn check_sql(sql: &str) -> Result<(), String> {
    let separator = |line: &str| {
        let mut words = line.trim().trim_end_matches(';').split_whitespace();
        words
            .next()
            .is_some_and(|word| word.eq_ignore_ascii_case("go"))
            && words
                .next()
                .is_none_or(|count| count.parse::<u32>().is_ok())
            && words.next().is_none()
    };
    if sql.lines().any(separator) {
        return Err(
            "remove GO: it belongs to tools such as SSMS and is not SQL. Use one node per batch"
                .into(),
        );
    }
    Ok(())
}

impl Connection {
    async fn batch(&mut self, sql: &'static str) -> Result<(), String> {
        let result = self.client.simple_query(sql).await.map_err(error)?;
        result.into_results().await.map(drop).map_err(error)
    }

    pub(super) async fn begin(&mut self) -> Result<(), String> {
        self.client.begin_transaction().await.map_err(error)
    }

    pub(super) async fn commit(&mut self) -> Result<(), String> {
        self.client.commit_transaction().await.map_err(error)
    }

    pub(super) async fn rollback(&mut self) -> Result<(), String> {
        self.client.rollback_transaction().await.map_err(error)
    }

    pub(super) async fn set_lock_timeout(&mut self, ms: u64) -> Result<(), String> {
        let sql = format!("SET LOCK_TIMEOUT {ms}");
        let result = self.client.simple_query(sql).await.map_err(error)?;
        result.into_results().await.map(drop).map_err(error)
    }

    pub(super) async fn invoke(
        &mut self,
        statement: &Statement,
        output: &mut Output,
        response: Response,
    ) -> Result<bool, String> {
        if statement.params.len() > MAX_PARAMS {
            return Err(format!(
                "SQL Server accepts up to {MAX_PARAMS} parameters per statement"
            ));
        }
        self.read.store(0, Relaxed);
        // Without parameters the client still declares an empty list. The server puts it in front
        // of the text, where CREATE FUNCTION, PROCEDURE and VIEW have to come first.
        let mut query = if statement.params.is_empty() {
            let mut query = Query::new("EXEC sys.sp_executesql @P1");
            query.bind(statement.sql.as_str());
            query
        } else {
            Query::new(statement.sql.as_str())
        };
        for param in &statement.params {
            match param {
                Value::Null => query.bind(Option::<&str>::None),
                Value::Bool(value) => query.bind(*value),
                Value::Number(value) => {
                    if let Some(value) = value.as_i64() {
                        query.bind(value);
                    } else if let Some(value) = value.as_u64() {
                        query.bind(Numeric::new_with_scale(value.into(), 0));
                    } else {
                        query.bind(value.as_f64());
                    }
                }
                Value::String(value) => query.bind(value.as_str()),
                value => query.bind(value.to_string()),
            }
        }
        if matches!(response, Response::Normal) && !statement.rows {
            let result = query.execute(&mut self.client).await.map_err(error)?;
            output.push(json!({"rowsAffected":result.total()}))?;
            return Ok(false);
        }
        let mut items = query.query(&mut self.client).await.map_err(error)?;
        let mut sets = Vec::<Vec<Value>>::new();
        let mut bytes = output.bytes;
        let mut more = false;
        while let Some(item) = items.try_next().await.map_err(error)? {
            let row = match item {
                QueryItem::Metadata(_) => {
                    sets.push(Vec::new());
                    bytes += 3;
                    if matches!(response, Response::Normal) && sets.len() > 1 {
                        return Err(
                            "the SQL returns more than one result set; keep one SELECT per node"
                                .into(),
                        );
                    }
                    if sets.len() > MAX_ROWS {
                        return Err("procedure result exceeds database limits".into());
                    }
                    continue;
                }
                QueryItem::Row(row) => row,
            };
            match response {
                // Read to the end, because the connection is used for the next item.
                Response::Probe => more = true,
                Response::Normal if statement.page_limit == Some(output.rows.len()) => more = true,
                Response::Normal => output.push(values(&row)?)?,
                Response::Procedure => {
                    let value = values(&row)?;
                    output.nested += 1;
                    bytes += serde_json::to_vec(&value)
                        .map_err(|error| error.to_string())?
                        .len()
                        + 1;
                    if bytes > MAX_BYTES || output.rows.len() + output.nested >= MAX_ROWS {
                        return Err("procedure result exceeds database limits".into());
                    }
                    sets.last_mut()
                        .ok_or("incomplete procedure response")?
                        .push(value);
                }
            }
        }
        if matches!(response, Response::Procedure) {
            output.push(json!({"out":{},"resultSets":sets}))?;
        }
        Ok(more)
    }

    async fn rows(&mut self, sql: &str, params: &[Option<&str>]) -> Result<Vec<Row>, String> {
        self.read.store(0, Relaxed);
        let mut query = Query::new(sql);
        for param in params {
            query.bind(*param);
        }
        let rows = query.query(&mut self.client).await.map_err(error)?;
        rows.into_first_result().await.map_err(error)
    }

    pub(super) async fn primary_key(
        &mut self,
        namespace: &str,
        relation: &str,
    ) -> Result<Vec<String>, String> {
        let rows = self
            .rows(
                "SELECT c.name FROM sys.indexes i
                 JOIN sys.objects o ON o.object_id = i.object_id
                 JOIN sys.index_columns k ON k.object_id = i.object_id AND k.index_id = i.index_id
                 JOIN sys.columns c ON c.object_id = k.object_id AND c.column_id = k.column_id
                 WHERE i.is_primary_key = 1 AND k.key_ordinal > 0
                   AND SCHEMA_NAME(o.schema_id) = @P1 AND o.name = @P2
                 ORDER BY k.key_ordinal",
                &[Some(namespace), Some(relation)],
            )
            .await?;
        rows.iter().map(|row| text(row, 0)).collect()
    }

    /// The system views only list what the user may access.
    pub(super) async fn catalog(
        &mut self,
        request: &DatabaseCatalogRequest,
    ) -> Result<Vec<(String, Option<DatabaseColumn>)>, String> {
        let namespace = request.namespace.as_deref();
        let relation = request.relation.as_deref();
        let sql = match (namespace, relation) {
            (Some(_), Some(_)) => {
                "SELECT c.name, TYPE_NAME(c.user_type_id) + CASE
                        WHEN TYPE_NAME(c.system_type_id) IN ('decimal', 'numeric')
                            THEN CONCAT('(', c.precision, ',', c.scale, ')')
                        WHEN TYPE_NAME(c.system_type_id) IN ('time', 'datetime2', 'datetimeoffset')
                            THEN CONCAT('(', c.scale, ')')
                        WHEN TYPE_NAME(c.system_type_id) NOT IN
                            ('char', 'varchar', 'nchar', 'nvarchar', 'binary', 'varbinary') THEN ''
                        WHEN c.max_length = -1 THEN '(max)'
                        WHEN TYPE_NAME(c.system_type_id) IN ('nchar', 'nvarchar')
                            THEN CONCAT('(', c.max_length / 2, ')')
                        ELSE CONCAT('(', c.max_length, ')') END AS native_type,
                    c.is_nullable,
                    CAST(IIF(c.default_object_id <> 0, 1, 0) AS bit) AS has_default,
                    CAST(IIF(c.is_identity = 1 OR c.is_computed = 1 OR c.generated_always_type <> 0
                        OR TYPE_NAME(c.system_type_id) = 'timestamp', 1, 0) AS bit) AS generated
                 FROM sys.columns c JOIN sys.objects o ON o.object_id = c.object_id
                 WHERE SCHEMA_NAME(o.schema_id) = @P1 AND o.name = @P2 AND o.type IN ('U', 'V')"
            }
            (Some(_), None) => {
                "SELECT o.name FROM sys.objects o
                 WHERE SCHEMA_NAME(o.schema_id) = @P1 AND @P2 IS NULL
                   AND o.type IN ('U', 'V') AND o.is_ms_shipped = 0"
            }
            // Fixed database roles own the schemas from 16384.
            _ => {
                "SELECT s.name FROM sys.schemas s
                 WHERE @P1 IS NULL AND @P2 IS NULL AND s.schema_id < 16384
                   AND s.name NOT IN ('guest', 'INFORMATION_SCHEMA', 'sys')"
            }
        };
        let sql = format!(
            "SELECT * FROM ({sql}) entries WHERE @P3 = N'' OR CHARINDEX(LOWER(@P3), LOWER(name)) > 0
             ORDER BY name COLLATE Latin1_General_BIN2
             OFFSET {} ROWS FETCH NEXT {} ROWS ONLY",
            request.offset,
            u64::from(request.limit) + 1
        );
        let rows = self
            .rows(&sql, &[namespace, relation, Some(&request.search)])
            .await?;
        rows.iter()
            .map(|row| {
                let name = text(row, 0)?;
                let flag = |index| {
                    row.try_get::<bool, _>(index)
                        .map(Option::unwrap_or_default)
                        .map_err(error)
                };
                let column = if row.len() > 1 {
                    Some(DatabaseColumn {
                        name: name.clone(),
                        native_type: text(row, 1)?,
                        nullable: flag(2)?,
                        has_default: flag(3)?,
                        generated: flag(4)?,
                    })
                } else {
                    None
                };
                Ok((name, column))
            })
            .collect()
    }
}

fn text(row: &Row, index: usize) -> Result<String, String> {
    row.try_get::<&str, _>(index)
        .map(|value| value.unwrap_or_default().to_owned())
        .map_err(error)
}

fn values(row: &Row) -> Result<Value, String> {
    let mut result = Map::new();
    for (index, (column, data)) in row.cells().enumerate() {
        let name = column.name();
        if name.is_empty() {
            return Err(format!(
                "give result column {} a name, for example COUNT(*) AS total",
                index + 1
            ));
        }
        let value = value(column.column_type(), data)
            .map_err(|problem| format!("SQL Server column `{name}`: {problem}"))?;
        if result.insert(name.into(), value).is_some() {
            return Err(format!("give duplicate column `{name}` a unique SQL alias"));
        }
    }
    Ok(Value::Object(result))
}

fn value(kind: ColumnType, data: &ColumnData<'static>) -> Result<Value, String> {
    fn read<T: for<'a> FromSql<'a>>(data: &ColumnData<'static>) -> Result<Option<T>, String> {
        T::from_sql(data).map_err(error)
    }
    Ok(match data {
        ColumnData::Bit(value) => json!(value),
        ColumnData::U8(value) => json!(value),
        ColumnData::I16(value) => json!(value),
        ColumnData::I32(value) => json!(value),
        // JavaScript and many JSON readers would round larger numbers.
        ColumnData::I64(Some(value)) if value.unsigned_abs() > (1 << 53) - 1 => {
            json!(value.to_string())
        }
        ColumnData::I64(value) => json!(value),
        ColumnData::F64(Some(value)) if matches!(kind, ColumnType::Money | ColumnType::Money4) => {
            if value.abs() > MAX_MONEY {
                return Err("cast this money amount to decimal(19,4) in the query".into());
            }
            json!(decimal((value * 10_000.0).round() as i128, 4))
        }
        ColumnData::F32(value) => json!(value),
        ColumnData::F64(value) => json!(value),
        ColumnData::Numeric(value) => json!(value.map(|v| decimal(v.value(), v.scale()))),
        ColumnData::String(value) => json!(value),
        ColumnData::Xml(value) => json!(value.as_ref().map(ToString::to_string)),
        ColumnData::Guid(value) => json!(value.map(|value| value.to_string())),
        ColumnData::Binary(None) => Value::Null,
        ColumnData::Binary(Some(_)) if kind == ColumnType::Udt => {
            return Err("convert it to text in the query, for example with .ToString()".into());
        }
        ColumnData::Binary(Some(value)) => binary_value(value),
        ColumnData::Date(_) => json!(read::<NaiveDate>(data)?),
        ColumnData::Time(_) => json!(read::<NaiveTime>(data)?),
        // `datetime` counts 1/300 seconds. SQL Server itself shows milliseconds.
        ColumnData::DateTime(_) | ColumnData::SmallDateTime(_) => {
            json!(read::<NaiveDateTime>(data)?.map(|value| value.round_subsecs(3)))
        }
        ColumnData::DateTime2(_) => json!(read::<NaiveDateTime>(data)?),
        ColumnData::DateTimeOffset(_) => json!(read::<DateTime<FixedOffset>>(data)?),
        #[allow(unreachable_patterns)]
        _ => return Err("convert it to text in the query".into()),
    })
}

/// Plain digits without trailing zeros, as for the other databases.
fn decimal(value: i128, scale: u8) -> String {
    let scale = usize::from(scale);
    let digits = format!("{:0>1$}", value.unsigned_abs(), scale + 1);
    let (whole, fraction) = digits.split_at(digits.len() - scale);
    let fraction = fraction.trim_end_matches('0');
    let sign = if value < 0 { "-" } else { "" };
    if fraction.is_empty() {
        format!("{sign}{whole}")
    } else {
        format!("{sign}{whole}.{fraction}")
    }
}

#[test]
fn decimals_and_batch_separators() {
    for (value, scale, expected) in [
        (0, 2, "0"),
        (-5, 2, "-0.05"),
        (1200, 2, "12"),
        (123_450, 4, "12.345"),
        (100, 0, "100"),
    ] {
        assert_eq!(decimal(value, scale), expected);
    }
    for sql in ["GO", "SELECT 1\n go ;\nSELECT 2", "SELECT 1\r\nGO 5\r\n"] {
        assert!(check_sql(sql).is_err(), "{sql}");
    }
    for sql in [
        "SELECT go FROM t",
        "SELECT 1 AS\ngo_live",
        "-- GO now\nSELECT 1",
    ] {
        assert!(check_sql(sql).is_ok(), "{sql}");
    }
}
