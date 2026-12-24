use super::*;

#[derive(Serialize, Deserialize)]
pub(in crate::database) enum Kind {
    Sql,
    Merge,
    Routine {
        owner: String,
        package: Option<String>,
        name: String,
        modes: Vec<String>,
        rows: bool,
    },
}

impl Kind {
    pub(in crate::database) fn routine(config: &Value) -> Self {
        let full = config["routine"].as_str().unwrap_or_default();
        let (package, name) = full
            .split_once('.')
            .map_or((None, full), |(p, n)| (Some(p.to_owned()), n));
        Self::Routine {
            owner: config["routineNamespace"]
                .as_str()
                .unwrap_or_default()
                .into(),
            package,
            name: name.into(),
            rows: config["returns"] == "rows",
            modes: config["arguments"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|a| {
                    match a["mode"].as_str() {
                        Some("out") => "OUT",
                        Some("inout") => "IN/OUT",
                        _ => "IN",
                    }
                    .into()
                })
                .collect(),
        }
    }
}

pub(in crate::database) fn sql(source: &str) -> Result<String, String> {
    if source.lines().any(|line| line.trim() == "/") {
        return Err("remove the SQL client / command on its own line".into());
    }
    let source = source.trim();
    let mut body = source;
    loop {
        if let Some(line) = body.strip_prefix("--") {
            body = line
                .split_once('\n')
                .map_or("", |(_, rest)| rest.trim_start());
        } else if let Some(comment) = body.strip_prefix("/*") {
            body = comment
                .split_once("*/")
                .map_or("", |(_, rest)| rest.trim_start());
        } else {
            break;
        }
    }
    let mut words = body.split_whitespace().map(str::to_ascii_uppercase);
    let block = match words.next().as_deref() {
        Some("BEGIN" | "DECLARE") => true,
        Some("CREATE") => matches!(
            words
                .find(|w| !matches!(
                    w.as_str(),
                    "OR" | "REPLACE" | "EDITIONABLE" | "NONEDITIONABLE"
                ))
                .as_deref(),
            Some("TRIGGER" | "FUNCTION" | "PROCEDURE" | "PACKAGE" | "TYPE")
        ),
        _ => false,
    };
    Ok(if block {
        source
    } else {
        source.strip_suffix(';').unwrap_or(source)
    }
    .into())
}

pub(in crate::database) type Columns = BTreeMap<String, (String, u64)>;

pub(in crate::database) async fn columns(
    tx: &mut DbTransaction<'_>,
    config: &Value,
) -> Result<Columns, String> {
    let DbTransaction::Oracle(conn) = tx else {
        return Ok(Columns::default());
    };
    if matches!(operation(config), "query" | "execute") {
        return Ok(Columns::default());
    }
    let rows = conn
        .lookup(
            "SELECT column_name,data_type,char_length FROM all_tab_columns
        WHERE owner=NVL(:1,USER) AND table_name=:2",
            vec![config["namespace"].clone(), config["relation"].clone()],
        )
        .await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            (
                text(&r, "COLUMN_NAME"),
                (
                    text(&r, "DATA_TYPE"),
                    r["CHAR_LENGTH"].as_u64().unwrap_or_default(),
                ),
            )
        })
        .collect())
}

fn text(row: &Value, key: &str) -> String {
    row[key].as_str().unwrap_or_default().into()
}

pub(in crate::database) fn bind(
    types: &Columns,
    params: &mut Vec<Value>,
    name: &str,
    mut value: Value,
) -> Result<String, String> {
    let (ty, width) = types
        .get(name)
        .ok_or("column is not visible in the Oracle catalog")?;
    let mut marker = Database::Oracle.marker(params.len() + 1);
    match ty.as_str() {
        "NUMBER" if value.is_boolean() => value = json!(u8::from(value == true)),
        "CHAR" | "NCHAR" if (1..=32767).contains(width) => {
            marker = format!("CAST({marker} AS {ty}({width}))");
        }
        t if (t == "DATE" || t.starts_with("TIMESTAMP")) && !value.is_null() && value != "" => {
            let invalid = "enter an ISO 8601 date or timestamp for Oracle";
            let s = value.as_str().ok_or(invalid)?;
            let time = chrono::DateTime::parse_from_rfc3339(s)
                .map(|d| d.naive_utc())
                .or_else(|_| s.parse::<chrono::NaiveDateTime>())
                .or_else(|_| {
                    s.parse::<chrono::NaiveDate>()
                        .map(|d| d.and_time(chrono::NaiveTime::MIN))
                })
                .map_err(|_| invalid)?;
            if t == "DATE" {
                value = json!(time.format("%Y-%m-%dT%H:%M:%S").to_string());
                marker = format!("TO_DATE({marker},'YYYY-MM-DD\"T\"HH24:MI:SS')");
            } else {
                value = json!(time.format("%Y-%m-%dT%H:%M:%S%.9f").to_string());
                marker = format!("TO_TIMESTAMP({marker},'YYYY-MM-DD\"T\"HH24:MI:SS.FF9')");
                if t.contains("TIME ZONE") {
                    marker = format!("FROM_TZ({marker},'+00:00')");
                }
            }
        }
        _ => {}
    }
    params.push(value);
    Ok(marker)
}

pub(in crate::database) fn write(
    config: &Value,
    table: &str,
    data: Map<String, Value>,
    types: &Columns,
) -> Result<Statement, String> {
    let mut params = Vec::new();
    let mut columns = Vec::new();
    let mut markers = Vec::new();
    for (name, value) in &data {
        columns.push(Database::Oracle.quote(name)?);
        markers.push(bind(types, &mut params, name, value.clone())?);
    }
    let insert = format!(
        "INSERT ({}) VALUES ({})",
        columns.join(", "),
        markers.join(", ")
    );
    let (oracle, sql) = if operation(config) == "upsert" {
        let keys = config["keys"]
            .as_str()
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .collect::<Vec<_>>();
        if keys
            .iter()
            .any(|key| data.get(*key).is_none_or(|v| v.is_null() || v == ""))
        {
            return Err("map a nonempty value for every Oracle conflict key".into());
        }
        let (mut predicates, mut updates) = (Vec::new(), Vec::new());
        for ((name, column), marker) in data.keys().zip(&columns).zip(&markers) {
            let list = if keys.contains(&name.as_str()) {
                &mut predicates
            } else {
                &mut updates
            };
            list.push(format!("t.{column} = {marker}"));
        }
        let update = if updates.is_empty() {
            String::new()
        } else {
            format!(" WHEN MATCHED THEN UPDATE SET {}", updates.join(", "))
        };
        (
            Kind::Merge,
            format!(
                "MERGE INTO {table} t USING dual ON ({}){update} WHEN NOT MATCHED THEN {insert}",
                predicates.join(" AND ")
            ),
        )
    } else {
        (
            Kind::Sql,
            insert.replacen("INSERT", &format!("INSERT INTO {table}"), 1),
        )
    };
    Ok(Statement {
        oracle,
        sql,
        params,
        rows: false,
        modern: true,
        legacy_pg_rows: false,
        page_limit: None,
    })
}

impl Connection {
    pub(in crate::database) async fn primary_key(
        &mut self,
        owner: &str,
        table: &str,
    ) -> Result<Vec<String>, String> {
        let rows = self
            .lookup(
                "SELECT c.column_name FROM all_constraints k JOIN all_cons_columns c
            ON c.owner=k.owner AND c.constraint_name=k.constraint_name
            WHERE k.owner=:1 AND k.table_name=:2 AND k.constraint_type='P' AND k.status='ENABLED'
            ORDER BY c.position",
                vec![json!(owner), json!(table)],
            )
            .await?;
        Ok(rows.iter().map(|r| text(r, "COLUMN_NAME")).collect())
    }

    pub(in crate::database) async fn catalog(
        &mut self,
        request: &DatabaseCatalogRequest,
    ) -> Result<Entries, String> {
        let mut params = vec![
            json!(request.search),
            json!(request.offset),
            json!(request.limit + 1),
        ];
        let (source,order)=match (&request.namespace,&request.relation){
            (Some(owner),Some(table))=>{
                params.extend([json!(owner),json!(table)]);
                ("SELECT c.column_name AS name,c.data_type,c.nullable,c.default_length,c.virtual_column,i.generation_type,c.column_id
                  FROM all_tab_cols c LEFT JOIN all_tab_identity_cols i
                    ON i.owner=c.owner AND i.table_name=c.table_name AND i.column_name=c.column_name
                  WHERE c.owner=:4 AND c.table_name=:5 AND c.hidden_column='NO'","name")
            }
            (Some(owner),None)=>{
                params.push(json!(owner));
                ("SELECT DISTINCT object_name AS name FROM all_objects WHERE owner=:4 AND object_type IN ('TABLE','VIEW','MATERIALIZED VIEW')","name")
            }
            _=>("SELECT username AS name FROM all_users WHERE oracle_maintained='N' AND
                  (username=USER OR EXISTS (SELECT 1 FROM all_objects WHERE owner=username AND object_type IN ('TABLE','VIEW','MATERIALIZED VIEW')))",
                  "CASE WHEN name=USER THEN 0 ELSE 1 END,name"),
        };
        let sql = format!(
            "SELECT * FROM ({source}) WHERE (:1 IS NULL OR INSTR(LOWER(name),LOWER(:1))>0)
            ORDER BY {order} OFFSET :2 ROWS FETCH NEXT :3 ROWS ONLY"
        );
        let rows = self.lookup(&sql, params).await?;
        Ok(rows
            .into_iter()
            .map(|r| {
                let name = text(&r, "NAME");
                let column = request.relation.as_ref().map(|_| DatabaseColumn {
                    name: name.clone(),
                    native_type: text(&r, "DATA_TYPE"),
                    nullable: r["NULLABLE"] == "Y",
                    has_default: !r["DEFAULT_LENGTH"].is_null() || !r["GENERATION_TYPE"].is_null(),
                    generated: r["VIRTUAL_COLUMN"] == "YES" || r["GENERATION_TYPE"] == "ALWAYS",
                });
                (name, column)
            })
            .collect())
    }
}
