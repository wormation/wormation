use super::*;
use oracledb as ora;
use std::io::Read;

mod routines;

pub(super) struct Session {
    conn: ora::Connection,
    deadline: Instant,
}

const LIMIT: &str = "database result exceeds 10,000 rows or 8 MiB; page results in the query";
const CONVERT: &str =
    "convert LONG, LONG RAW, BFILE, XMLTYPE, VECTOR or object columns in the Oracle query";
type Param = Box<dyn ora::ToDbValue>;

// Driver messages can include SQL, binds and connection details.
fn error(e: ora::Error) -> String {
    use ora::ErrorKind::*;
    match e.db_error_code() {
        Some(12650 | 12660 | 12679) => {
            "Oracle Native Network Encryption is unsupported; use a TLS listener".into()
        }
        Some(n) => format!("Oracle error ORA-{n:05}"),
        None => match e.kind() {
            CallTimeoutExceeded => "Oracle call timed out",
            MissingBindValue(_) | InvalidBindName(_) => "check Oracle parameters; use :1, :2, …",
            UnsupportedDbType(_) | UnsupportedObjectMetadataType(_) => CONVERT,
            ColumnTruncated(_, _) => "Oracle output was truncated; convert it to a CLOB",
            TlsOperation => "Oracle TLS certificate or hostname verification failed",
            DeadConnection | StreamOperation => concat!(
                "Oracle connection failed; check the listener, certificate and hostname. ",
                "Native Network Encryption is unsupported"
            ),
            _ => "Oracle operation failed; check statement and value types",
        }
        .into(),
    }
}

fn param(v: &Value) -> Result<Param, String> {
    Ok(match v {
        Value::Null => Box::new(None::<String>),
        Value::Bool(v) => Box::new(*v),
        Value::Number(v) => Box::new(v.to_string().parse::<ora::OracleNumber>().map_err(error)?),
        Value::String(v) => Box::new(v.clone()),
        Value::Object(map) if map.len() == 1 && map.contains_key("base64") => Box::new(
            STANDARD
                .decode(v["base64"].as_str().ok_or("expected Base64 text")?)
                .map_err(|_| "invalid Base64")?,
        ),
        _ => Box::new(v.to_string()),
    })
}

fn named(params: &[Param]) -> Vec<String> {
    (1..=params.len()).map(|i| i.to_string()).collect()
}
fn binds<'a>(names: &'a [String], params: &'a [Param]) -> Vec<(&'a str, &'a dyn ora::ToDbValue)> {
    names
        .iter()
        .zip(params)
        .map(|(n, p)| (n.as_str(), p.as_ref()))
        .collect()
}

impl Session {
    pub(super) fn open(login: Login) -> Result<Self, String> {
        let deadline = Instant::now() + crate::TIMEOUT;
        let mut config = ora::Config::default()
            .set_credentials(&login.username, &login.password)
            .set_transport_connect_timeout(Some(crate::TIMEOUT))
            .set_connect_string(&login.descriptor)
            .map_err(error)?;
        if let Some(dir) = &login.wallet {
            let mut pem = std::fs::File::create(dir.join("ewallet.pem"))
                .map_err(|_| "cannot create Oracle trust file")?;
            for cert in rustls_native_certs::load_native_certs().certs {
                writeln!(
                    pem,
                    "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----",
                    STANDARD.encode(cert)
                )
                .map_err(|_| "cannot write Oracle trust file")?;
            }
            config = config.set_wallet_location(dir.to_str().ok_or("invalid trust directory")?);
        }
        let conn = ora::connect(config).map_err(error)?;
        let db = Self { conn, deadline };
        if login.wallet.is_some() {
            db.timeout()?;
            let row = db
                .conn
                .query_row(
                    "SELECT SYS_CONTEXT('USERENV','NETWORK_PROTOCOL') FROM dual",
                    &[],
                )
                .map_err(error)?;
            if !row
                .get::<String>(0)
                .map_err(error)?
                .eq_ignore_ascii_case("tcps")
            {
                return Err("Oracle listener did not establish TLS".into());
            }
        }
        for clause in [
            "TIME_ZONE = '+00:00'",
            "NLS_DATE_FORMAT = 'YYYY-MM-DD\"T\"HH24:MI:SS'",
            "NLS_TIMESTAMP_FORMAT = 'YYYY-MM-DD\"T\"HH24:MI:SS.FF9'",
            "NLS_TIMESTAMP_TZ_FORMAT = 'YYYY-MM-DD\"T\"HH24:MI:SS.FF9TZH:TZM'",
            "NLS_NUMERIC_CHARACTERS = '.,'",
        ] {
            db.timeout()?;
            db.conn
                .execute(&format!("ALTER SESSION SET {clause}"), &[])
                .map_err(error)?;
        }
        Ok(db)
    }

    fn timeout(&self) -> Result<(), String> {
        let remaining = self
            .deadline
            .checked_duration_since(Instant::now())
            .ok_or("Oracle call timed out")?;
        // Leave time for the driver to interrupt the statement and receive the
        // reset marker before the worker enforces its hard process deadline.
        let call = remaining
            .checked_sub(std::time::Duration::from_secs(1))
            .filter(|t| !t.is_zero())
            .ok_or("Oracle call timed out")?;
        self.conn.set_call_timeout(Some(call)).map_err(error)
    }

    pub(super) fn commit(&self) -> Result<(), String> {
        self.timeout()?;
        self.conn.commit().map_err(error)
    }

    pub(super) fn execute(&self, run: Run<Statement>) -> Result<ResultPage, String> {
        let s = run.statement;
        let mut output = Output {
            bytes: run.bytes,
            nested: run.used,
            ..Default::default()
        };
        let more = if matches!(s.oracle, Kind::Routine { .. }) {
            self.routine(&s, run.response, &mut output)?;
            false
        } else {
            let params = s.params.iter().map(param).collect::<Result<Vec<_>, _>>()?;
            let names = named(&params);
            let args = binds(&names, &params);
            if s.rows {
                let cursor = self.query(&s.sql, &args)?;
                self.fetch(
                    cursor,
                    &mut output,
                    s.page_limit,
                    matches!(run.response, Response::Probe),
                )?
            } else {
                self.timeout()?;
                let mut result = self.conn.execute_named(&s.sql, &args);
                if matches!(s.oracle, Kind::Merge)
                    && result.as_ref().is_err_and(|e| e.db_error_code() == Some(1))
                {
                    self.timeout()?;
                    result = self.conn.execute_named(&s.sql, &args);
                }
                output.push(json!({"rowsAffected":result.map_err(error)?.rows_affected()}))?;
                false
            }
        };
        Ok(ResultPage {
            rows: output.rows,
            nested: output.nested - run.used,
            more,
        })
    }

    fn query(
        &self,
        sql: &str,
        args: &[(&str, &dyn ora::ToDbValue)],
    ) -> Result<ora::Cursor, String> {
        let statement = self
            .conn
            .statement(sql)
            .map_err(error)?
            .fetch_lobs()
            .prefetch_rows(0)
            .fetch_array_size(1)
            .build()
            .map_err(error)?;
        self.timeout()?;
        statement.query_named(args).map_err(error)
    }

    fn fetch(
        &self,
        mut cursor: ora::Cursor,
        output: &mut Output,
        limit: Option<usize>,
        probe: bool,
    ) -> Result<bool, String> {
        let mut names = std::collections::BTreeSet::new();
        for column in cursor.columns() {
            if !names.insert(column.name()) {
                return Err("give duplicate Oracle columns unique aliases".into());
            }
            if [
                ora::DB_TYPE_LONG,
                ora::DB_TYPE_LONG_NVARCHAR,
                ora::DB_TYPE_LONG_RAW,
                ora::DB_TYPE_BFILE,
                ora::DB_TYPE_XMLTYPE,
                ora::DB_TYPE_OBJECT,
                ora::DB_TYPE_VECTOR,
            ]
            .contains(&column.db_type())
            {
                return Err(CONVERT.into());
            }
        }
        loop {
            self.timeout()?;
            let Some(mut row) = cursor.next().transpose().map_err(error)? else {
                return Ok(false);
            };
            if probe || limit == Some(output.rows.len()) {
                return Ok(true);
            }
            let mut map = Map::new();
            let mut left = MAX_BYTES.saturating_sub(output.bytes);
            for i in 0..row.columns().len() {
                let name = row.columns()[i].name().to_owned();
                let value = self.value(&mut row, i, left)?;
                left = left
                    .checked_sub(name.len() + serde_json::to_vec(&value).map_err(|_| LIMIT)?.len())
                    .ok_or(LIMIT)?;
                map.insert(name, value);
            }
            output.push(Value::Object(map))?;
        }
    }

    fn value(&self, row: &mut ora::Row, index: usize, left: usize) -> Result<Value, String> {
        macro_rules! read {
            ($t:ty) => {
                match row.take::<Option<$t>>(index).map_err(error)? {
                    Some(v) => v,
                    None => return Ok(Value::Null),
                }
            };
        }
        let ty = row.columns()[index].db_type();
        Ok(match ty.name() {
            "DB_TYPE_NUMBER" | "DB_TYPE_BINARY_INTEGER" => number(read!(String)),
            "DB_TYPE_BINARY_FLOAT" | "DB_TYPE_BINARY_DOUBLE" => json!(read!(f64)),
            "DB_TYPE_BOOLEAN" => json!(read!(bool)),
            "DB_TYPE_DATE"
            | "DB_TYPE_TIMESTAMP"
            | "DB_TYPE_TIMESTAMP_TZ"
            | "DB_TYPE_TIMESTAMP_LTZ" => {
                let mut iso = read!(ora::OracleTimestamp).to_string();
                if ty == ora::DB_TYPE_TIMESTAMP_LTZ && !iso.ends_with('Z') {
                    iso.push('Z');
                }
                json!(iso)
            }
            "DB_TYPE_INTERVAL_DS" => json!(read!(ora::OracleIntervalDS).to_string()),
            "DB_TYPE_INTERVAL_YM" => json!(read!(ora::OracleIntervalYM).to_string()),
            "DB_TYPE_RAW" => binary_value(&read!(Vec<u8>)),
            "DB_TYPE_JSON" => json_value(read!(ora::JsonValue))?,
            "DB_TYPE_CLOB" | "DB_TYPE_NCLOB" | "DB_TYPE_BLOB" => {
                let mut lob = read!(ora::Lob);
                self.timeout()?;
                let size = lob.get_size().map_err(error)?;
                let max = if ty == ora::DB_TYPE_BLOB {
                    left / 4 * 3
                } else {
                    left
                };
                if size > max {
                    return Err(LIMIT.into());
                }
                let mut data = Vec::with_capacity(size);
                let mut buf = vec![0; 48 * 1024];
                loop {
                    self.timeout()?;
                    let n = lob
                        .read(&mut buf)
                        .map_err(|_| "could not read Oracle LOB")?;
                    if n == 0 {
                        break;
                    }
                    if data.len() + n > max {
                        return Err(LIMIT.into());
                    }
                    data.extend_from_slice(&buf[..n]);
                }
                if ty == ora::DB_TYPE_BLOB {
                    binary_value(&data)
                } else {
                    Value::String(String::from_utf8(data).map_err(|_| "invalid Oracle text")?)
                }
            }
            _ => Value::String(read!(String)),
        })
    }
}

fn number(s: String) -> Value {
    match s.parse::<i64>() {
        Ok(n) if n.unsigned_abs() <= 9_007_199_254_740_991 => json!(n),
        _ => Value::String(s),
    }
}

fn json_value(v: ora::JsonValue) -> Result<Value, String> {
    use ora::JsonValue::*;
    Ok(match v {
        Null => Value::Null,
        Boolean(v) => Value::Bool(v),
        String(v) => Value::String(v),
        Number(v) => {
            serde_json::from_str(&v.to_string()).map_err(|_| "invalid Oracle JSON number")?
        }
        BinaryFloat(v) => json!(v),
        BinaryDouble(v) => json!(v),
        Timestamp(v) => json!(v.to_string()),
        IntervalDS(v) => json!(v.to_string()),
        IntervalYM(v) => json!(v.to_string()),
        Raw(v) | JsonId(v) => binary_value(&v),
        JsonArray(v) => Value::Array(v.into_iter().map(json_value).collect::<Result<_, _>>()?),
        JsonObject(v) => Value::Object(
            v.into_iter()
                .map(|(k, v)| Ok::<_, std::string::String>((k, json_value(v)?)))
                .collect::<Result<_, _>>()?,
        ),
        Vector(_) => return Err(CONVERT.into()),
    })
}
