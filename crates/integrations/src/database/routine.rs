use super::*;
use sqlx::{Either, mysql::MySqlQueryResult};

pub(super) fn syntax(source: &str) -> Result<(), String> {
    let mut valid = true;
    wormation_expr::map_templates(source, |expr| {
        valid &= wormation_expr::check_syntax(expr.trim()).is_ok();
        String::new()
    })
    .map_err(|e| e.to_string())?;
    if !valid {
        return Err("invalid parameter expression".into());
    }
    Ok(())
}

pub(super) fn statement(
    db: Database,
    config: &Value,
    scope: Option<&Scope<'_>>,
) -> Result<Statement, String> {
    let pg = matches!(db, Database::Postgres);
    let procedure = operation(config) == "procedure";
    let name = |key: &str| {
        let value = config[key]
            .as_str()
            .filter(|s| !wormation_expr::is_template(s))
            .ok_or("enter static routine names")?;
        if matches!(db, Database::Oracle)
            && key == "routine"
            && let Some((package, name)) = value.split_once('.')
        {
            if name.contains('.') {
                return Err("enter ROUTINE or PACKAGE.ROUTINE".into());
            }
            return Ok(format!("{}.{}", db.quote(package)?, db.quote(name)?));
        }
        db.quote(value)
    };
    let qualified = format!("{}.{}", name("routineNamespace")?, name("routine")?);
    if config
        .get("routineMode")
        .is_some_and(|v| v != "once" && v != "each")
    {
        return Err("choose once or each".into());
    }
    let mssql = matches!(db, Database::Mssql);
    let oracle = matches!(db, Database::Oracle);
    let prefix = if procedure {
        if mssql { "EXEC" } else { "CALL" }
    } else {
        match config
            .get("returns")
            .and_then(Value::as_str)
            .unwrap_or("scalar")
        {
            "scalar" => "SELECT",
            "rows" if pg || mssql || oracle => "SELECT * FROM",
            _ => return Err("choose Scalar: MySQL and MariaDB functions return no rows".into()),
        }
    };
    let mut params = Vec::new();
    let mut slots = Vec::new();
    if let Some(args) = config.get("arguments") {
        for arg in args
            .as_array()
            .filter(|a| a.len() <= 128)
            .ok_or("supply up to 128 arguments")?
        {
            match arg.get("mode") {
                None => {}
                Some(mode) if mode == "in" || (mode == "inout" && (pg || oracle) && procedure) => {}
                Some(mode)
                    if mode == "out"
                        && (pg || oracle)
                        && procedure
                        && arg.get("literal").is_none()
                        && arg.get("expression").is_none() =>
                {
                    slots.push("NULL".into());
                    continue;
                }
                _ => {
                    return Err(
                        "OUT and INOUT require a PostgreSQL or Oracle procedure; OUT takes no value".into(),
                    );
                }
            }
            let value = match (arg.get("literal"), arg.get("expression")) {
                (Some(v), None) => v.clone(),
                (None, Some(Value::String(s))) if wormation_expr::is_template(s) => {
                    syntax(s)?;
                    if let Some(scope) = scope {
                        wormation_expr::render(s, scope).map_err(|e| e.to_string())?
                    } else {
                        Value::Null
                    }
                }
                _ => return Err("choose a literal, expression or null for each argument".into()),
            };
            params.push(value);
            slots.push(db.marker(params.len()));
        }
    }
    let alias = if prefix == "SELECT" { " AS result" } else { "" };
    let slots = slots.join(", ");
    Ok(Statement {
        oracle: if oracle {
            oracle::Kind::routine(config)
        } else {
            oracle::Kind::Sql
        },
        sql: if prefix == "EXEC" {
            format!("EXEC {qualified} {slots}")
        } else {
            format!("{prefix} {qualified}({slots}){alias}")
        },
        params,
        rows: true,
        modern: true,
        legacy_pg_rows: false,
        page_limit: None,
    })
}

/// SQLx emits one completion per SELECT (including empty sets), then a final CALL OK.
pub(super) async fn read_sets(
    mut stream: impl futures_util::Stream<
        Item = Result<Either<MySqlQueryResult, MySqlRow>, sqlx::Error>,
    > + Unpin,
    output: &mut Output,
) -> Result<(), String> {
    let mut sets = Vec::new();
    let mut current = Vec::new();
    let mut bytes = output.bytes;
    while let Some(event) = stream.try_next().await.map_err(db_error)? {
        match event {
            Either::Right(row) => {
                let value = mysql_values(row, true)?;
                output.nested += 1;
                bytes += serde_json::to_vec(&value).map_err(|e| e.to_string())?.len() + 1;
                current.push(value);
            }
            Either::Left(_) => {
                bytes += 3;
                sets.push(Value::Array(std::mem::take(&mut current)));
            }
        }
        if bytes > MAX_BYTES
            || output.rows.len() + output.nested >= MAX_ROWS
            || sets.len() > MAX_ROWS + 1
        {
            return Err("procedure result exceeds database limits".into());
        }
    }
    if !current.is_empty() || !matches!(sets.pop(),Some(Value::Array(v)) if v.is_empty()) {
        return Err("incomplete procedure response".into());
    }
    output.push(json!({"out":{},"resultSets":sets}))
}
