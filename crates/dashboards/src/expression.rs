//! Grouping expressions: a typed subset of Wormation expressions compiled to SQL.
//!
//! `wormation_expr` defines the syntax and the expected results. Only functions
//! that every supported database can reproduce are allowed. Column identifiers
//! arrive quoted from the caller and every literal becomes a bound parameter.

use std::collections::HashMap;

use serde_json::Value;
use wormation_expr::{
    Tz,
    syntax::{Expr, Op, parse},
};

use crate::{
    Dimension, DimensionKind, Error, JsonSegment, Result, SortDirection,
    json_path::{MAX_JSON_PATH_DEPTH, to_pg_text_array, to_sql_json_path},
};

pub const MAX_EXPRESSION_CHARS: usize = 1024;
pub const MAX_EXPRESSION_NODES: usize = 64;
/// Repeated operands can multiply. SQL Server allows 2,100 parameters per query.
const MAX_SQL_PARTS: usize = 600;
const MAX_LABEL_CHARS: usize = 120;
const FUNCTIONS: &str = "lower, upper, trim, contains, startsWith, endsWith, round, floor, ceil, abs, toString, isEmpty, defaultIfEmpty, startOf and formatDate";
const DATE_CODES: &str = "%Y, %m, %d, %H, %M, %u, %G and %V";
/// Unicode `White_Space`, which `trim` removes.
const WHITESPACE: &str = "\t\n\u{b}\u{c}\r \u{85}\u{a0}\u{1680}\u{2000}\u{2001}\u{2002}\u{2003}\u{2004}\u{2005}\u{2006}\u{2007}\u{2008}\u{2009}\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}";
/// SQL Server ignores trailing spaces when it compares or groups text.
const MSSQL_END: char = '\u{1}';

fn invalid(message: impl Into<String>) -> Error {
    Error::Invalid(message.into())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    Postgres,
    Mysql,
    Mariadb,
    Mssql,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnType {
    Text,
    Number,
    Bool,
    Json,
    /// An instant with an offset.
    Instant,
    /// A local date and time without an offset.
    Local,
    Date,
    Unsupported,
}

#[derive(Debug, Clone)]
pub struct SourceColumn {
    /// Quoted SQL identifier, optionally with a fixed cast.
    pub sql: String,
    pub kind: ColumnType,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    Sql(String),
    /// A bound text parameter.
    Bind(String),
    /// A bound PostgreSQL `text[]` parameter.
    BindArray(Vec<String>),
    /// Local time of `Compiled::walls[index]`, for databases without named zones.
    Wall(usize),
}

/// An instant column that the caller has to shift into a time zone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wall {
    pub sql: String,
    pub name: String,
    pub zone: Tz,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResultKind {
    Text,
    Number,
    Bool,
    Date,
}

impl ResultKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Number => "float",
            Self::Bool => "boolean",
            Self::Date => "date",
        }
    }
}

/// Date parts with a fixed set of values, listed completely in calendar order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cycle {
    HourOfDay,
    DayOfWeek,
    MonthOfYear,
}

impl Cycle {
    fn label(self) -> &'static str {
        match self {
            Self::HourOfDay => "Hour of day",
            Self::DayOfWeek => "Day of week",
            Self::MonthOfYear => "Month of year",
        }
    }

    pub fn values(self) -> Vec<String> {
        match self {
            Self::HourOfDay => (0..24).map(|n| format!("{n:02}")).collect(),
            Self::DayOfWeek => (1..=7).map(|n| n.to_string()).collect(),
            Self::MonthOfYear => (1..=12).map(|n| format!("{n:02}")).collect(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Compiled {
    /// Text-valued SQL to select and group by. Decode it with [`Compiled::value`].
    pub parts: Vec<Part>,
    pub kind: ResultKind,
    pub cycle: Option<Cycle>,
    pub label: String,
}

impl Compiled {
    pub fn value(&self, text: Option<String>) -> Value {
        let Some(text) = text else {
            return Value::Null;
        };
        match self.kind {
            ResultKind::Number => text
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|n| n.is_finite())
                .map_or(Value::Null, |n| {
                    let mut value = Value::from(n);
                    wormation_expr::normalize_whole_number(&mut value);
                    value
                }),
            ResultKind::Bool => Value::Bool(text.trim() == "1"),
            ResultKind::Text | ResultKind::Date => match text.strip_suffix(MSSQL_END) {
                Some(stripped) => stripped.into(),
                None => text.into(),
            },
        }
    }
}

/// The source of the single `{{ … }}` template.
fn body(template: &str) -> Result<&str> {
    if template.chars().count() > MAX_EXPRESSION_CHARS {
        return Err(Error::Limit(format!(
            "expressions allow at most {MAX_EXPRESSION_CHARS} characters"
        )));
    }
    template
        .trim()
        .strip_prefix("{{")
        .and_then(|s| s.strip_suffix("}}"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            invalid("enter one complete expression, for example {{ $json.status.upper() }}")
        })
}

fn parsed(template: &str) -> Result<Expr<'_>> {
    parse(body(template)?).map_err(|e| invalid(e.to_string()))
}

/// A `$json` column with an optional literal path into its JSON value.
fn column_path(expr: &Expr<'_>) -> Result<Option<(String, Vec<JsonSegment>)>> {
    let mut path = Vec::new();
    let mut current = expr;
    while let Expr::Member(receiver, property) = current {
        let segment = match property.as_ref() {
            Expr::Literal(Value::String(key)) => {
                if key.is_empty() || key.len() > 256 || key.chars().any(char::is_control) {
                    return Err(invalid("field names must be printable text"));
                }
                JsonSegment::Key(key.clone())
            }
            Expr::Literal(Value::Number(n)) => JsonSegment::Index(
                n.as_u64()
                    .filter(|n| *n <= 10_000)
                    .ok_or_else(|| invalid("array positions must be between 0 and 10,000"))?
                    as usize,
            ),
            _ => return Err(invalid("field names must be literal")),
        };
        path.push(segment);
        current = receiver;
    }
    if path.is_empty() {
        return match expr {
            Expr::Variable("$json") => Err(invalid("choose a column, for example $json.status")),
            Expr::Variable(name) => Err(invalid(format!(
                "`{name}` is not available here; use the columns in $json"
            ))),
            _ => Ok(None),
        };
    }
    match current {
        Expr::Variable("$json") => {}
        Expr::Variable(name) => {
            return Err(invalid(format!(
                "`{name}` is not available here; use the columns in $json"
            )));
        }
        _ => return Err(invalid("only $json columns have fields")),
    }
    path.reverse();
    if path.len() > MAX_JSON_PATH_DEPTH + 1 {
        return Err(Error::Limit(format!(
            "JSON paths allow at most {MAX_JSON_PATH_DEPTH} levels"
        )));
    }
    match path.remove(0) {
        JsonSegment::Key(name) => Ok(Some((name, path))),
        JsonSegment::Index(_) => Err(invalid("choose a column by name")),
    }
}

fn arguments<'e, 'a>(
    receiver: &'e Option<Box<Expr<'a>>>,
    args: &'e [Expr<'a>],
) -> Vec<&'e Expr<'a>> {
    receiver.as_deref().into_iter().chain(args).collect()
}

fn check_call(name: &str, args: &[&Expr<'_>]) -> Result<()> {
    let arity = match name {
        "lower" | "upper" | "trim" | "round" | "floor" | "ceil" | "abs" | "toString"
        | "isEmpty" => 1..=1,
        "contains" | "startsWith" | "endsWith" | "defaultIfEmpty" => 2..=2,
        "startOf" | "formatDate" => 2..=3,
        _ => {
            return Err(invalid(format!(
                "`{name}` cannot be used to group data; use {FUNCTIONS}"
            )));
        }
    };
    if !arity.contains(&args.len()) {
        return Err(invalid(format!("wrong number of arguments for `{name}`")));
    }
    match name {
        "startOf" => {
            unit(args[1])?;
        }
        "formatDate" => {
            date_format(args[1])?;
        }
        _ => return Ok(()),
    }
    args.get(2).map(|z| zone(z)).transpose()?;
    Ok(())
}

fn literal_text<'e>(expr: &'e Expr<'_>, what: &str) -> Result<&'e str> {
    match expr {
        Expr::Literal(Value::String(text)) => Ok(text),
        _ => Err(invalid(format!("{what} must be quoted text"))),
    }
}

fn zone(expr: &Expr<'_>) -> Result<Tz> {
    crate::parse_timezone(Some(literal_text(expr, "the time zone")?))
}

fn unit(expr: &Expr<'_>) -> Result<&'static str> {
    match literal_text(expr, "the date unit")? {
        "day" | "days" => Ok("day"),
        "week" | "weeks" => Ok("week"),
        "month" | "months" => Ok("month"),
        "year" | "years" => Ok("year"),
        _ => Err(invalid("startOf requires day, week, month or year")),
    }
}

enum DatePart {
    Code(char),
    Text(String),
}

fn date_format(expr: &Expr<'_>) -> Result<Vec<DatePart>> {
    let pattern = literal_text(expr, "the date format")?;
    let mut parts = Vec::new();
    let mut chars = pattern.chars();
    while let Some(ch) = chars.next() {
        if ch == '%' {
            match chars.next() {
                Some(code) if "YmdHMuGV".contains(code) => parts.push(DatePart::Code(code)),
                _ => {
                    return Err(invalid(format!(
                        "group dates with the format codes {DATE_CODES}"
                    )));
                }
            }
        } else if ch.is_control() {
            return Err(invalid("date separators must be printable text"));
        } else if let Some(DatePart::Text(text)) = parts.last_mut() {
            text.push(ch);
        } else {
            parts.push(DatePart::Text(ch.into()));
        }
    }
    if !parts.iter().any(|p| matches!(p, DatePart::Code(_))) || parts.len() > 16 {
        return Err(invalid(format!(
            "use up to 16 parts with the format codes {DATE_CODES}"
        )));
    }
    Ok(parts)
}

/// Check everything that does not depend on column types and list the columns used.
fn inspect(expr: &Expr<'_>, nodes: &mut usize, names: &mut Vec<String>) -> Result<()> {
    *nodes += 1;
    if *nodes > MAX_EXPRESSION_NODES {
        return Err(Error::Limit(format!(
            "expressions allow at most {MAX_EXPRESSION_NODES} parts"
        )));
    }
    if let Some((name, _)) = column_path(expr)? {
        if !names.contains(&name) {
            names.push(name);
        }
        return Ok(());
    }
    match expr {
        Expr::Literal(Value::String(text)) if text.contains('\0') => {
            Err(invalid("text cannot contain NUL"))
        }
        Expr::Literal(_) => Ok(()),
        Expr::Array(_) | Expr::Object(_) => Err(invalid("arrays and objects cannot form groups")),
        Expr::Unary(_, inner) => inspect(inner, nodes, names),
        Expr::Binary(Op::Modulo, ..) => {
            Err(invalid("`%` is not supported for grouping; use floor()"))
        }
        Expr::Binary(_, left, right) => {
            inspect(left, nodes, names)?;
            inspect(right, nodes, names)
        }
        Expr::If(condition, yes, no) => {
            inspect(condition, nodes, names)?;
            inspect(yes, nodes, names)?;
            inspect(no, nodes, names)
        }
        Expr::Call(name, receiver, args) => {
            let args = arguments(receiver, args);
            check_call(name, &args)?;
            args.iter().try_for_each(|arg| inspect(arg, nodes, names))
        }
        Expr::Variable(_) | Expr::Member(..) => unreachable!("handled by column_path"),
    }
}

fn mapped<'d>(dim: &'d Dimension, name: &'d str, database: bool) -> Result<&'d str> {
    match dim.columns.get(name) {
        Some(column) if !column.trim().is_empty() => Ok(column),
        _ if database => Ok(name),
        _ => Err(invalid(format!(
            "map `{name}` to its column ID in `columns`"
        ))),
    }
}

/// Validate a dimension before it is saved or queried. Types are checked by [`Compiler`].
pub fn check_dimension(dim: &Dimension, database: bool) -> Result<()> {
    if dim.kind != DimensionKind::Expression {
        if dim.expression.is_some() || !dim.columns.is_empty() || dim.label.is_some() {
            return Err(invalid(
                "expression settings require the grouping kind `expression`",
            ));
        }
        return Ok(());
    }
    if !dim.column.is_empty() || dim.json_path.is_some() {
        return Err(invalid(
            "an expression names its columns itself; remove the column and JSON path",
        ));
    }
    if dim
        .label
        .as_deref()
        .is_some_and(|l| l.chars().count() > MAX_LABEL_CHARS)
    {
        return Err(Error::Limit(format!(
            "group names allow at most {MAX_LABEL_CHARS} characters"
        )));
    }
    let expr = parsed(dim.expression.as_deref().unwrap_or_default())?;
    let mut names = Vec::new();
    inspect(&expr, &mut 0, &mut names)?;
    if names.is_empty() {
        return Err(invalid("use at least one column from $json"));
    }
    if dim.columns.len() > MAX_EXPRESSION_NODES
        || dim
            .columns
            .iter()
            .any(|(k, v)| k.len() > 256 || v.len() > 256)
    {
        return Err(Error::Limit("too many or too long column names".into()));
    }
    names
        .iter()
        .try_for_each(|name| mapped(dim, name, database).map(|_| ()))
}

/// The column IDs or names an expression reads.
pub fn used_columns(dim: &Dimension, database: bool) -> Result<Vec<String>> {
    let expr = parsed(dim.expression.as_deref().unwrap_or_default())?;
    let mut names = Vec::new();
    inspect(&expr, &mut 0, &mut names)?;
    names
        .iter()
        .map(|name| mapped(dim, name, database).map(str::to_owned))
        .collect()
}

#[derive(Debug, Clone, Default)]
struct Sql(Vec<Part>);

impl Sql {
    fn raw(sql: impl Into<String>) -> Self {
        Self(vec![Part::Sql(sql.into())])
    }

    fn bind(text: impl Into<String>) -> Self {
        Self(vec![Part::Bind(text.into())])
    }
}

/// Replace `{0}`, `{1}`… in trusted SQL with compiled operands.
fn fill(template: &str, operands: &[&Sql]) -> Result<Sql> {
    let mut out: Vec<Part> = Vec::new();
    let mut push = |part: Part| match (out.last_mut(), part) {
        (Some(Part::Sql(last)), Part::Sql(next)) => last.push_str(&next),
        (_, part) => out.push(part),
    };
    let mut rest = template;
    while let Some(at) = rest.find('{') {
        let index = rest.as_bytes()[at + 1] - b'0';
        push(Part::Sql(rest[..at].into()));
        for part in &operands[usize::from(index)].0 {
            push(part.clone());
        }
        rest = &rest[at + 3..];
    }
    push(Part::Sql(rest.into()));
    let bytes: usize = out
        .iter()
        .map(|p| match p {
            Part::Sql(s) | Part::Bind(s) => s.len(),
            _ => 16,
        })
        .sum();
    if out.len() > MAX_SQL_PARTS || bytes > 256 * 1024 {
        return Err(Error::Limit("simplify this expression".into()));
    }
    Ok(Sql(out))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Type {
    Null,
    Text,
    Number,
    /// Compiled as the integers 1 and 0.
    Bool,
    /// JSON text that becomes the type its context needs.
    Json,
    /// A date or time column before it is placed in a zone.
    Temporal(ColumnType),
    /// A local date and time. `None` if the value never had an offset.
    Wall(Option<Tz>),
}

impl Type {
    fn name(self) -> &'static str {
        match self {
            Self::Null => "null",
            Self::Text => "text",
            Self::Number => "a number",
            Self::Bool => "true or false",
            Self::Json => "a JSON value",
            Self::Temporal(_) | Self::Wall(_) => "a date",
        }
    }
}

struct Node {
    ty: Type,
    sql: Sql,
    /// NULL is an ordinary value here. In other results it stands for a failed
    /// evaluation and must reach the group unchanged.
    nullable: bool,
    name: String,
}

impl Node {
    fn new(ty: Type, sql: Sql) -> Self {
        Self {
            ty,
            sql,
            nullable: false,
            name: String::new(),
        }
    }
}

/// Compiles the expressions of one panel and collects the shifts they share.
pub struct Compiler<'c> {
    dialect: Dialect,
    zone: Tz,
    database: bool,
    resolve: &'c (dyn Fn(&str) -> Option<SourceColumn> + Sync),
    pub walls: Vec<Wall>,
}

impl<'c> Compiler<'c> {
    /// `resolve` returns the column for an ID or name, and `None` if it is missing.
    pub fn new(
        dialect: Dialect,
        zone: Tz,
        database: bool,
        resolve: &'c (dyn Fn(&str) -> Option<SourceColumn> + Sync),
    ) -> Self {
        Self {
            dialect,
            zone,
            database,
            resolve,
            walls: Vec::new(),
        }
    }

    pub fn compile(&mut self, dim: &Dimension) -> Result<Compiled> {
        check_dimension(dim, self.database)?;
        let template = dim.expression.as_deref().unwrap_or_default();
        let expr = parsed(template)?;
        let node = self.node(&expr, dim)?;
        if column_path(&expr)?.is_some() {
            return Err(invalid(
                "choose Column to group by a column or JSON path without changes",
            ));
        }
        let node = match node.ty {
            Type::Json => self.coerce(node, Type::Text)?,
            _ => node,
        };
        use Dialect::*;
        let (kind, sql) = match node.ty {
            Type::Text => (
                ResultKind::Text,
                match self.dialect {
                    Mssql => "{0} + NCHAR(1)",
                    _ => "{0}",
                },
            ),
            // Adding zero turns -0 into 0.
            Type::Number => (
                ResultKind::Number,
                match self.dialect {
                    Postgres => "({0} + 0e0)::text",
                    Mysql | Mariadb => "CAST(({0} + 0e0) AS CHAR)",
                    Mssql => "CONVERT(NVARCHAR(40), {0} + 0e0, 3)",
                },
            ),
            Type::Bool => (
                ResultKind::Bool,
                match self.dialect {
                    Postgres => "({0})::text",
                    Mysql | Mariadb => "CAST({0} AS CHAR)",
                    Mssql => "CAST({0} AS NVARCHAR(4))",
                },
            ),
            Type::Wall(_) => (
                ResultKind::Date,
                match self.dialect {
                    Postgres => "to_char({0}, 'YYYY-MM-DD')",
                    Mysql | Mariadb => "DATE_FORMAT({0}, '%Y-%m-%d')",
                    Mssql => "CONVERT(NVARCHAR(10), {0}, 23)",
                },
            ),
            Type::Null | Type::Json | Type::Temporal(_) => {
                return Err(invalid("return text, a number, true or false, or a date"));
            }
        };
        let cycle = cycle(&expr);
        let label = dim
            .label
            .as_deref()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_owned)
            .or_else(|| cycle.map(|c| c.label().into()))
            .unwrap_or_else(|| {
                let source = body(template).unwrap_or_default();
                let mut label: String = source.chars().take(80).collect();
                if label.len() < source.len() {
                    label.push('…');
                }
                label
            });
        Ok(Compiled {
            parts: fill(sql, &[&node.sql])?.0,
            kind,
            cycle,
            label,
        })
    }

    /// Text compared byte by byte, as in expressions, whatever the column's collation.
    fn text(&self, sql: &Sql) -> Result<Sql> {
        fill(
            match self.dialect {
                Dialect::Postgres => "({0})::text COLLATE \"C\"",
                Dialect::Mysql => "CONVERT({0} USING utf8mb4) COLLATE utf8mb4_0900_bin",
                Dialect::Mariadb => "CONVERT({0} USING utf8mb4) COLLATE utf8mb4_nopad_bin",
                Dialect::Mssql => "CAST({0} AS NVARCHAR(MAX)) COLLATE Latin1_General_100_BIN2",
            },
            &[sql],
        )
    }

    fn double(&self, sql: &Sql) -> Result<Sql> {
        fill(
            match self.dialect {
                Dialect::Postgres => "({0})::double precision",
                Dialect::Mysql | Dialect::Mariadb => "({0} + 0e0)",
                Dialect::Mssql => "CAST({0} AS FLOAT)",
            },
            &[sql],
        )
    }

    fn literal_text(&self, text: &str) -> Result<Sql> {
        self.text(&Sql::bind(text))
    }

    fn column(&mut self, name: &str, path: &[JsonSegment], dim: &Dimension) -> Result<Node> {
        let id = mapped(dim, name, self.database)?;
        let column = (self.resolve)(id)
            .ok_or_else(|| invalid(format!("column `{name}` is no longer available")))?;
        let raw = Sql::raw(column.sql.clone());
        let json_text = matches!(column.kind, ColumnType::Text)
            && self.database
            && self.dialect != Dialect::Postgres;
        let (ty, sql) = if !path.is_empty() {
            if column.kind != ColumnType::Json && !json_text {
                return Err(invalid(format!(
                    "`{name}` is not a JSON column and has no fields"
                )));
            }
            (Type::Json, self.json(&raw, path)?)
        } else {
            match column.kind {
                ColumnType::Text => (Type::Text, self.text(&raw)?),
                ColumnType::Number => (Type::Number, self.double(&raw)?),
                ColumnType::Bool => (
                    Type::Bool,
                    fill(
                        match self.dialect {
                            Dialect::Postgres => "({0})::int",
                            Dialect::Mysql | Dialect::Mariadb => "({0} <> 0)",
                            Dialect::Mssql => "CAST({0} AS INT)",
                        },
                        &[&raw],
                    )?,
                ),
                ColumnType::Instant | ColumnType::Local | ColumnType::Date => {
                    (Type::Temporal(column.kind), raw)
                }
                ColumnType::Json => {
                    return Err(invalid(format!(
                        "choose a field of the JSON column `{name}`"
                    )));
                }
                ColumnType::Unsupported => {
                    return Err(invalid(format!(
                        "`{name}` has a type that cannot be used in expressions"
                    )));
                }
            }
        };
        Ok(Node {
            ty,
            sql,
            nullable: true,
            name: column.name,
        })
    }

    fn json(&self, column: &Sql, path: &[JsonSegment]) -> Result<Sql> {
        let path = match self.dialect {
            Dialect::Postgres => Sql(vec![Part::BindArray(to_pg_text_array(path))]),
            _ => Sql::bind(to_sql_json_path(path)),
        };
        let value = fill(
            match self.dialect {
                Dialect::Postgres => "{0} #>> {1}::text[]",
                // JSON null would otherwise become the text "null".
                Dialect::Mysql | Dialect::Mariadb => {
                    "CASE WHEN JSON_TYPE(JSON_EXTRACT({0}, {1})) <> 'NULL' THEN JSON_UNQUOTE(JSON_EXTRACT({0}, {1})) END"
                }
                Dialect::Mssql => "JSON_VALUE({0}, {1})",
            },
            &[column, &path],
        )?;
        self.text(&value)
    }

    fn coerce(&self, node: Node, target: Type) -> Result<Node> {
        if node.ty == target || node.ty == Type::Null {
            return Ok(Node { ty: target, ..node });
        }
        if node.ty != Type::Json {
            return Err(invalid(format!(
                "expected {}, but this part returns {}",
                target.name(),
                node.ty.name()
            )));
        }
        let sql = match target {
            Type::Text => node.sql,
            Type::Number => fill(
                match self.dialect {
                    Dialect::Postgres => {
                        "CASE WHEN {0} ~ '^-?[0-9]+([.][0-9]+)?$' THEN ({0})::double precision END"
                    }
                    Dialect::Mysql | Dialect::Mariadb => {
                        "CASE WHEN {0} REGEXP '^-?[0-9]+([.][0-9]+)?$' THEN {0} + 0e0 END"
                    }
                    Dialect::Mssql => "TRY_CAST(NULLIF({0}, N'') AS FLOAT)",
                },
                &[&node.sql],
            )?,
            Type::Bool => fill(
                "CASE WHEN {0} = 'true' THEN 1 WHEN {0} = 'false' THEN 0 END",
                &[&node.sql],
            )?,
            _ => return Err(invalid("JSON values cannot be used as dates")),
        };
        Ok(Node {
            ty: target,
            sql,
            ..node
        })
    }

    /// Give both operands one type, so a JSON value adapts to the other side.
    fn unify(&self, left: Node, right: Node) -> Result<(Node, Node)> {
        let target = match (left.ty, right.ty) {
            (Type::Null | Type::Json, Type::Null | Type::Json) => Type::Text,
            (Type::Null | Type::Json, ty) | (ty, _) => ty,
        };
        if matches!(target, Type::Temporal(_)) {
            return Err(invalid("use formatDate or startOf with date columns"));
        }
        Ok((self.coerce(left, target)?, self.coerce(right, target)?))
    }

    /// 1 or 0. An empty column counts as false. A failed evaluation stays NULL.
    fn condition(&self, node: Node) -> Result<Sql> {
        let node = self.coerce(node, Type::Bool)?;
        if node.nullable {
            fill("COALESCE({0}, 0)", &[&node.sql])
        } else {
            Ok(node.sql)
        }
    }

    fn compare(&self, ty: Type, op: &str) -> String {
        match (ty, self.dialect) {
            (Type::Text, Dialect::Postgres) => {
                format!("({{0}}) COLLATE \"C\" {op} ({{1}}) COLLATE \"C\"")
            }
            (Type::Text, Dialect::Mssql) => {
                format!("{{0}} + NCHAR(1) {op} {{1}} + NCHAR(1)")
            }
            _ => format!("{{0}} {op} {{1}}"),
        }
    }

    /// The local time of a date column or of an earlier `startOf`.
    fn wall(&mut self, node: Node, requested: Option<Tz>) -> Result<(Sql, Option<Tz>)> {
        let zone = requested.unwrap_or(self.zone);
        match node.ty {
            Type::Wall(Some(current)) if current != zone => {
                Err(invalid("use the same time zone in startOf and formatDate"))
            }
            Type::Wall(current) => Ok((node.sql, current)),
            Type::Temporal(ColumnType::Instant) if self.dialect == Dialect::Postgres => Ok((
                fill(
                    "({0} AT TIME ZONE {1}::text)",
                    &[&node.sql, &Sql::bind(zone.name())],
                )?,
                Some(zone),
            )),
            Type::Temporal(ColumnType::Instant) => {
                let [Part::Sql(sql)] = node.sql.0.as_slice() else {
                    unreachable!("a column is one identifier");
                };
                let wall = Wall {
                    sql: sql.clone(),
                    name: node.name,
                    zone,
                };
                let index = self
                    .walls
                    .iter()
                    .position(|w| *w == wall)
                    .unwrap_or_else(|| {
                        self.walls.push(wall);
                        self.walls.len() - 1
                    });
                Ok((Sql(vec![Part::Wall(index)]), Some(zone)))
            }
            Type::Temporal(_) => Ok((
                fill(
                    match self.dialect {
                        Dialect::Postgres => "({0})::timestamp",
                        Dialect::Mysql | Dialect::Mariadb => "{0}",
                        Dialect::Mssql => "CAST({0} AS datetime2)",
                    },
                    &[&node.sql],
                )?,
                None,
            )),
            ty => Err(invalid(format!(
                "date functions need a date or time column, but this part returns {}",
                ty.name()
            ))),
        }
    }

    fn format_date(&self, wall: &Sql, format: &[DatePart]) -> Result<Sql> {
        let mut out = Sql::default();
        for part in format {
            let piece = match part {
                DatePart::Text(text) => self.literal_text(text)?,
                DatePart::Code(code) => fill(
                    match (self.dialect, code) {
                        (Dialect::Postgres, 'Y') => "to_char({0}, 'YYYY')",
                        (Dialect::Postgres, 'm') => "to_char({0}, 'MM')",
                        (Dialect::Postgres, 'd') => "to_char({0}, 'DD')",
                        (Dialect::Postgres, 'H') => "to_char({0}, 'HH24')",
                        (Dialect::Postgres, 'M') => "to_char({0}, 'MI')",
                        (Dialect::Postgres, 'u') => "to_char({0}, 'ID')",
                        (Dialect::Postgres, 'G') => "to_char({0}, 'IYYY')",
                        (Dialect::Postgres, _) => "to_char({0}, 'IW')",
                        (Dialect::Mssql, 'Y') => {
                            "RIGHT(N'0000' + CAST(YEAR({0}) AS NVARCHAR(4)), 4)"
                        }
                        (Dialect::Mssql, 'm') => "RIGHT(N'0' + CAST(MONTH({0}) AS NVARCHAR(2)), 2)",
                        (Dialect::Mssql, 'd') => "RIGHT(N'0' + CAST(DAY({0}) AS NVARCHAR(2)), 2)",
                        (Dialect::Mssql, 'H') => {
                            "RIGHT(N'0' + CAST(DATEPART(HOUR, {0}) AS NVARCHAR(2)), 2)"
                        }
                        (Dialect::Mssql, 'M') => {
                            "RIGHT(N'0' + CAST(DATEPART(MINUTE, {0}) AS NVARCHAR(2)), 2)"
                        }
                        // 1 January 1900 was a Monday. DATEPART(WEEKDAY) depends on the session.
                        (Dialect::Mssql, 'u') => {
                            "CAST((DATEDIFF(DAY, '19000101', {0}) % 7 + 7) % 7 + 1 AS NVARCHAR(1))"
                        }
                        (Dialect::Mssql, 'G') => {
                            "RIGHT(N'0000' + CAST(YEAR(DATEADD(DAY, 26 - DATEPART(ISO_WEEK, {0}), {0})) AS NVARCHAR(4)), 4)"
                        }
                        (Dialect::Mssql, _) => {
                            "RIGHT(N'0' + CAST(DATEPART(ISO_WEEK, {0}) AS NVARCHAR(2)), 2)"
                        }
                        (_, 'Y') => "DATE_FORMAT({0}, '%Y')",
                        (_, 'm') => "DATE_FORMAT({0}, '%m')",
                        (_, 'd') => "DATE_FORMAT({0}, '%d')",
                        (_, 'H') => "DATE_FORMAT({0}, '%H')",
                        (_, 'M') => "DATE_FORMAT({0}, '%i')",
                        (_, 'u') => "CAST(WEEKDAY({0}) + 1 AS CHAR)",
                        (_, 'G') => "DATE_FORMAT({0}, '%x')",
                        _ => "DATE_FORMAT({0}, '%v')",
                    },
                    &[wall],
                )?,
            };
            out = if out.0.is_empty() {
                piece
            } else {
                self.concat(&out, &piece)?
            };
        }
        self.text(&out)
    }

    fn concat(&self, left: &Sql, right: &Sql) -> Result<Sql> {
        fill(
            match self.dialect {
                Dialect::Postgres => "({0} || {1})",
                Dialect::Mysql | Dialect::Mariadb => "CONCAT({0}, {1})",
                Dialect::Mssql => "({0} + {1})",
            },
            &[left, right],
        )
    }

    fn start_of(&self, wall: &Sql, unit: &str) -> Result<Sql> {
        fill(
            match (self.dialect, unit) {
                (Dialect::Postgres, "day") => "date_trunc('day', {0})",
                (Dialect::Postgres, "week") => "date_trunc('week', {0})",
                (Dialect::Postgres, "month") => "date_trunc('month', {0})",
                (Dialect::Postgres, _) => "date_trunc('year', {0})",
                (Dialect::Mssql, "day") => "CAST(CAST({0} AS date) AS datetime2)",
                (Dialect::Mssql, "week") => {
                    "DATEADD(DAY, -((DATEDIFF(DAY, '19000101', {0}) % 7 + 7) % 7), CAST(CAST({0} AS date) AS datetime2))"
                }
                (Dialect::Mssql, "month") => {
                    "CAST(DATEFROMPARTS(YEAR({0}), MONTH({0}), 1) AS datetime2)"
                }
                (Dialect::Mssql, _) => "CAST(DATEFROMPARTS(YEAR({0}), 1, 1) AS datetime2)",
                (_, "day") => "DATE({0})",
                (_, "week") => "DATE_SUB(DATE({0}), INTERVAL WEEKDAY({0}) DAY)",
                (_, "month") => "CAST(DATE_FORMAT({0}, '%Y-%m-01') AS DATE)",
                _ => "CAST(DATE_FORMAT({0}, '%Y-01-01') AS DATE)",
            },
            &[wall],
        )
    }

    fn node(&mut self, expr: &Expr<'_>, dim: &Dimension) -> Result<Node> {
        if let Some((name, path)) = column_path(expr)? {
            return self.column(&name, &path, dim);
        }
        match expr {
            Expr::Literal(Value::Null) => Ok(Node {
                nullable: true,
                ..Node::new(Type::Null, Sql::raw("NULL"))
            }),
            Expr::Literal(Value::Bool(value)) => Ok(Node::new(
                Type::Bool,
                Sql::raw(if *value { "1" } else { "0" }),
            )),
            Expr::Literal(Value::Number(n)) => {
                let bound = Sql::bind(n.to_string());
                Ok(Node::new(
                    Type::Number,
                    match self.dialect {
                        Dialect::Postgres => fill("{0}::text::double precision", &[&bound])?,
                        _ => self.double(&bound)?,
                    },
                ))
            }
            Expr::Literal(Value::String(text)) => {
                Ok(Node::new(Type::Text, self.literal_text(text)?))
            }
            Expr::Unary(op, inner) => {
                let inner = self.node(inner, dim)?;
                let (ty, sql) = match op {
                    Op::Not => (Type::Bool, fill("(1 - {0})", &[&self.condition(inner)?])?),
                    Op::Subtract => (
                        Type::Number,
                        fill("(-{0})", &[&self.coerce(inner, Type::Number)?.sql])?,
                    ),
                    _ => (Type::Number, self.coerce(inner, Type::Number)?.sql),
                };
                Ok(Node::new(ty, sql))
            }
            Expr::Binary(op, left, right) => {
                let left = self.node(left, dim)?;
                let right = self.node(right, dim)?;
                self.binary(*op, left, right)
            }
            Expr::If(condition, yes, no) => {
                let condition = self.node(condition, dim)?;
                let condition = self.condition(condition)?;
                let (yes, no) = (self.node(yes, dim)?, self.node(no, dim)?);
                let (yes, no) = self.unify(yes, no)?;
                Ok(Node {
                    nullable: yes.nullable || no.nullable,
                    ..Node::new(
                        yes.ty,
                        fill(
                            "CASE {0} WHEN 1 THEN {1} WHEN 0 THEN {2} END",
                            &[&condition, &yes.sql, &no.sql],
                        )?,
                    )
                })
            }
            Expr::Call(name, receiver, args) => self.call(name, &arguments(receiver, args), dim),
            _ => Err(invalid("this expression cannot form groups")),
        }
    }

    fn binary(&mut self, op: Op, left: Node, right: Node) -> Result<Node> {
        let symbol = match op {
            Op::Add => " + ",
            Op::Subtract => " - ",
            Op::Multiply => " * ",
            Op::Divide => " / ",
            Op::Less => "<",
            Op::LessEqual => "<=",
            Op::Greater => ">",
            Op::GreaterEqual => ">=",
            _ => "",
        };
        match op {
            Op::And => {
                // An empty left side is the result. The right side does not run.
                let left = self.coerce(left, Type::Bool)?;
                let right = self.coerce(right, Type::Bool)?;
                Ok(Node {
                    nullable: left.nullable || right.nullable,
                    ..Node::new(
                        Type::Bool,
                        fill(
                            "CASE {0} WHEN 1 THEN {1} WHEN 0 THEN 0 END",
                            &[&left.sql, &right.sql],
                        )?,
                    )
                })
            }
            Op::Or => {
                let left = self.condition(left)?;
                let right = self.coerce(right, Type::Bool)?;
                Ok(Node {
                    nullable: right.nullable,
                    ..Node::new(
                        Type::Bool,
                        fill(
                            "CASE {0} WHEN 1 THEN 1 WHEN 0 THEN {1} END",
                            &[&left, &right.sql],
                        )?,
                    )
                })
            }
            Op::Coalesce => {
                let (left, right) = self.unify(left, right)?;
                if !left.nullable {
                    // NULL can only be a failed evaluation, which has no fallback.
                    return Ok(left);
                }
                Ok(Node {
                    nullable: right.nullable,
                    ..Node::new(
                        left.ty,
                        fill("COALESCE({0}, {1})", &[&left.sql, &right.sql])?,
                    )
                })
            }
            Op::Add if left.ty == Type::Text || right.ty == Type::Text => {
                let text = |node: Node| {
                    let node = self.coerce(node, Type::Text)?;
                    if node.nullable {
                        fill("COALESCE({0}, {1})", &[&node.sql, &self.literal_text("")?])
                    } else {
                        Ok(node.sql)
                    }
                };
                let (left, right) = (text(left)?, text(right)?);
                Ok(Node::new(Type::Text, self.concat(&left, &right)?))
            }
            Op::Add | Op::Subtract | Op::Multiply | Op::Divide => {
                let left = self.coerce(left, Type::Number)?.sql;
                let right = self.coerce(right, Type::Number)?.sql;
                let template = if op == Op::Divide {
                    "({0} / NULLIF({1}, 0e0))".to_owned()
                } else {
                    format!("({{0}}{symbol}{{1}})")
                };
                Ok(Node::new(Type::Number, fill(&template, &[&left, &right])?))
            }
            Op::Equal | Op::NotEqual => {
                let (yes, no) = if op == Op::Equal { (1, 0) } else { (0, 1) };
                if left.ty == Type::Null || right.ty == Type::Null {
                    let node = if left.ty == Type::Null { right } else { left };
                    return Ok(Node::new(
                        Type::Bool,
                        fill(
                            &format!("CASE WHEN {{0}} IS NULL THEN {yes} ELSE {no} END"),
                            &[&node.sql],
                        )?,
                    ));
                }
                let (left, right) = self.unify(left, right)?;
                let mut sql = String::from("CASE");
                for (index, node) in [&left, &right].iter().enumerate() {
                    if !node.nullable {
                        sql.push_str(&format!(" WHEN {{{index}}} IS NULL THEN NULL"));
                    }
                }
                sql.push_str(&format!(" WHEN {} THEN {yes}", self.compare(left.ty, "=")));
                if left.nullable && right.nullable {
                    sql.push_str(&format!(" WHEN {{0}} IS NULL AND {{1}} IS NULL THEN {yes}"));
                }
                sql.push_str(&format!(" ELSE {no} END"));
                Ok(Node::new(Type::Bool, fill(&sql, &[&left.sql, &right.sql])?))
            }
            Op::Less | Op::LessEqual | Op::Greater | Op::GreaterEqual => {
                let (left, right) = self.unify(left, right)?;
                if !matches!(left.ty, Type::Number | Type::Text) {
                    return Err(invalid("comparisons require two numbers or two texts"));
                }
                Ok(Node::new(
                    Type::Bool,
                    fill(
                        &format!(
                            "CASE WHEN {{0}} IS NULL OR {{1}} IS NULL THEN NULL WHEN {} THEN 1 ELSE 0 END",
                            self.compare(left.ty, symbol)
                        ),
                        &[&left.sql, &right.sql],
                    )?,
                ))
            }
            Op::Modulo | Op::Not => Err(invalid("this operator cannot be used for grouping")),
        }
    }

    fn call(&mut self, name: &str, args: &[&Expr<'_>], dim: &Dimension) -> Result<Node> {
        check_call(name, args)?;
        let first = self.node(args[0], dim)?;
        let postgres = self.dialect == Dialect::Postgres;
        let mssql = self.dialect == Dialect::Mssql;
        let mysql = matches!(self.dialect, Dialect::Mysql | Dialect::Mariadb);
        match name {
            "formatDate" => {
                let requested = args.get(2).map(|z| zone(z)).transpose()?;
                let (wall, _) = self.wall(first, requested)?;
                Ok(Node::new(
                    Type::Text,
                    self.format_date(&wall, &date_format(args[1])?)?,
                ))
            }
            "startOf" => {
                let requested = args.get(2).map(|z| zone(z)).transpose()?;
                let (wall, zone) = self.wall(first, requested)?;
                Ok(Node::new(
                    Type::Wall(zone),
                    self.start_of(&wall, unit(args[1])?)?,
                ))
            }
            "round" | "floor" | "ceil" | "abs" => {
                let value = self.coerce(first, Type::Number)?.sql;
                let truncated = if mysql {
                    "TRUNCATE({0}, 0)"
                } else if mssql {
                    "ROUND({0}, 0, 1)"
                } else {
                    "trunc({0})"
                };
                let sql = match name {
                    "floor" => "FLOOR({0})".to_owned(),
                    "ceil" => "CEILING({0})".to_owned(),
                    "abs" => "ABS({0})".to_owned(),
                    // Databases disagree on halves. Expressions round them away from zero.
                    _ => format!(
                        "({truncated} + CASE WHEN ABS({{0}} - {truncated}) >= 0.5e0 THEN SIGN({{0}}) ELSE 0e0 END)"
                    ),
                };
                Ok(Node::new(Type::Number, fill(&sql, &[&value])?))
            }
            "lower" | "upper" | "trim" => {
                let value = self.coerce(first, Type::Text)?.sql;
                let sql = match name {
                    // ICU has the full Unicode case rules, such as ß to SS.
                    "lower" if postgres => fill(
                        "lower(({0}) COLLATE \"und-x-icu\") COLLATE \"C\"",
                        &[&value],
                    )?,
                    "upper" if postgres => fill(
                        "upper(({0}) COLLATE \"und-x-icu\") COLLATE \"C\"",
                        &[&value],
                    )?,
                    "lower" => fill("LOWER({0})", &[&value])?,
                    "upper" => fill(
                        "UPPER(REPLACE({0}, {1}, {2}))",
                        &[&value, &self.literal_text("ß")?, &self.literal_text("SS")?],
                    )?,
                    _ if mssql => fill("TRIM({1} FROM {0})", &[&value, &Sql::bind(WHITESPACE)])?,
                    _ if mysql => fill(
                        "REGEXP_REPLACE({0}, {1}, {2})",
                        &[
                            &value,
                            &self.literal_text(&format!("^[{WHITESPACE}]+|[{WHITESPACE}]+$"))?,
                            &self.literal_text("")?,
                        ],
                    )?,
                    _ => fill("btrim({0}, {1}::text)", &[&value, &Sql::bind(WHITESPACE)])?,
                };
                // Functions can return the connection's collation.
                Ok(Node::new(
                    Type::Text,
                    if mysql { self.text(&sql)? } else { sql },
                ))
            }
            "contains" | "startsWith" | "endsWith" => {
                let second = self.node(args[1], dim)?;
                let value = self.coerce(first, Type::Text)?.sql;
                let part = self.coerce(second, Type::Text)?.sql;
                // LEN ignores trailing spaces.
                let length = match self.dialect {
                    Dialect::Postgres => "length({1})",
                    Dialect::Mssql => "CAST(DATALENGTH({1}) / 2 AS INT)",
                    _ => "CHAR_LENGTH({1})",
                };
                let test = match name {
                    "contains" => match self.dialect {
                        Dialect::Postgres => "strpos({0}, {1}) > 0".to_owned(),
                        Dialect::Mssql => {
                            format!("({length} = 0 OR CHARINDEX({{1}}, {{0}}) > 0)")
                        }
                        _ => "LOCATE({1}, {0}) > 0".to_owned(),
                    },
                    "startsWith" => self.compare(Type::Text, "=").replacen(
                        "{0}",
                        &format!("LEFT({{0}}, {length})"),
                        1,
                    ),
                    _ => self.compare(Type::Text, "=").replacen(
                        "{0}",
                        &format!("RIGHT({{0}}, {length})"),
                        1,
                    ),
                };
                Ok(Node::new(
                    Type::Bool,
                    fill(
                        &format!(
                            "CASE WHEN {{0}} IS NULL OR {{1}} IS NULL THEN NULL WHEN {test} THEN 1 ELSE 0 END"
                        ),
                        &[&value, &part],
                    )?,
                ))
            }
            "toString" => match first.ty {
                Type::Text | Type::Json => {
                    let mut node = self.coerce(first, Type::Text)?;
                    if node.nullable {
                        node.sql =
                            fill("COALESCE({0}, {1})", &[&node.sql, &self.literal_text("")?])?;
                        node.nullable = false;
                    }
                    Ok(node)
                }
                Type::Bool => {
                    let mut sql = "CASE {0} WHEN 1 THEN {1} WHEN 0 THEN {2} END".to_owned();
                    if first.nullable {
                        sql = "CASE {0} WHEN 1 THEN {1} WHEN 0 THEN {2} ELSE {3} END".into();
                    }
                    Ok(Node::new(
                        Type::Text,
                        fill(
                            &sql,
                            &[
                                &first.sql,
                                &self.literal_text("true")?,
                                &self.literal_text("false")?,
                                &self.literal_text("")?,
                            ],
                        )?,
                    ))
                }
                // Every database writes fractions and exponents differently.
                _ => Err(invalid(
                    "toString supports text and true or false; use formatDate for dates and return numbers directly",
                )),
            },
            "isEmpty" => {
                let first = match first.ty {
                    Type::Json => self.coerce(first, Type::Text)?,
                    _ => first,
                };
                let empty = self.empty(&first);
                Ok(Node::new(
                    Type::Bool,
                    fill(&format!("CASE {empty} THEN 1 ELSE 0 END"), &[&first.sql])?,
                ))
            }
            "defaultIfEmpty" => {
                let second = self.node(args[1], dim)?;
                let (value, fallback) = self.unify(first, second)?;
                let empty = self.empty(&value);
                Ok(Node {
                    nullable: fallback.nullable,
                    ..Node::new(
                        value.ty,
                        fill(
                            &format!("CASE {empty} THEN {{1}} ELSE {{0}} END"),
                            &[&value.sql, &fallback.sql],
                        )?,
                    )
                })
            }
            _ => unreachable!("checked by check_call"),
        }
    }

    fn empty(&self, node: &Node) -> String {
        let failed = if node.nullable {
            ""
        } else {
            "WHEN {0} IS NULL THEN NULL "
        };
        let test = match (node.ty, self.dialect) {
            (Type::Text, Dialect::Mssql) => "COALESCE(DATALENGTH({0}), 0) = 0",
            (Type::Text, _) => "COALESCE({0}, '') = ''",
            _ => "{0} IS NULL",
        };
        format!("{failed}WHEN {test}")
    }
}

fn cycle(expr: &Expr<'_>) -> Option<Cycle> {
    let Expr::Call("formatDate", receiver, args) = expr else {
        return None;
    };
    match arguments(receiver, args).get(1)? {
        Expr::Literal(Value::String(format)) => match format.as_str() {
            "%H" => Some(Cycle::HourOfDay),
            "%u" => Some(Cycle::DayOfWeek),
            "%m" => Some(Cycle::MonthOfYear),
            _ => None,
        },
        _ => None,
    }
}

/// Add the missing hours, weekdays or months and put them in calendar order.
/// Rows start with the group. `(empty)` stays last.
pub fn complete_cycle(rows: &mut Vec<Vec<Value>>, cycle: Cycle, defaults: &[Value]) {
    let mut found: HashMap<String, Vec<Value>> = HashMap::new();
    let mut rest = Vec::new();
    for row in rows.drain(..) {
        match row.first().and_then(Value::as_str) {
            Some(key) => {
                found.insert(key.to_owned(), row);
            }
            None => rest.push(row),
        }
    }
    for key in cycle.values() {
        rows.push(found.remove(&key).unwrap_or_else(|| {
            let mut row = Vec::with_capacity(1 + defaults.len());
            row.push(key.into());
            row.extend_from_slice(defaults);
            row
        }));
    }
    rows.append(&mut rest);
}

/// Order rows by one column, comparing numbers as numbers. Empty values stay last.
pub fn sort_rows(rows: &mut [Vec<Value>], column: usize, direction: SortDirection, numeric: bool) {
    let number = |v: &Value| v.as_f64().or_else(|| v.as_str()?.parse::<f64>().ok());
    rows.sort_by(|a, b| {
        let (a, b) = (&a[column], &b[column]);
        match (a.is_null(), b.is_null()) {
            (true, true) => return std::cmp::Ordering::Equal,
            (true, false) => return std::cmp::Ordering::Greater,
            (false, true) => return std::cmp::Ordering::Less,
            _ => {}
        }
        let order = if numeric {
            number(a)
                .unwrap_or(f64::NEG_INFINITY)
                .total_cmp(&number(b).unwrap_or(f64::NEG_INFINITY))
        } else {
            match (a, b) {
                (Value::String(a), Value::String(b)) => a.cmp(b),
                _ => a.to_string().cmp(&b.to_string()),
            }
        };
        match direction {
            SortDirection::Asc => order,
            SortDirection::Desc => order.reverse(),
        }
    });
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn dimension(expression: &str) -> Dimension {
        serde_json::from_value(json!({"kind":"expression","expression":expression})).unwrap()
    }

    fn compile(expression: &str, dialect: Dialect) -> Result<Compiled> {
        let resolve = |name: &str| {
            let kind = match name {
                "name" => ColumnType::Text,
                "total" => ColumnType::Number,
                "paid" => ColumnType::Bool,
                "created" => ColumnType::Instant,
                "data" => ColumnType::Json,
                "tags" => ColumnType::Unsupported,
                _ => return None,
            };
            Some(SourceColumn {
                sql: format!("[{name}]"),
                kind,
                name: name.into(),
            })
        };
        Compiler::new(dialect, Tz::UTC, true, &resolve).compile(&dimension(expression))
    }

    #[test]
    fn rejects_unsupported_expressions_before_a_query() {
        let long = format!("{{{{ $json.name + \"{}\" }}}}", "x".repeat(1024));
        let wide = format!("{{{{ $json.total{} }}}}", " + 1".repeat(64));
        let deep = format!(
            "{{{{ {}$json.total{} }}}}",
            "(".repeat(400),
            ")".repeat(400)
        );
        let negated = format!("{{{{ {}$json.paid }}}}", "!".repeat(900));
        for (expression, message) in [
            ("", "complete expression"),
            ("$json.name", "complete expression"),
            ("a {{ $json.name.upper() }}", "complete expression"),
            ("{{ $json.name.upper() }}{{ 1 }}", ""),
            ("{{ $json }}", "choose a column"),
            ("{{ 1 + 1 }}", "at least one column"),
            ("{{ $run.id }}", "`$run` is not available"),
            ("{{ $input[0].name }}", "`$input` is not available"),
            ("{{ $vars.secret }}", "is not available"),
            ("{{ $now.formatDate(\"%H\") }}", "`$now` is not available"),
            ("{{ $json.name + uuid() }}", "`uuid` cannot be used"),
            (
                "{{ $json.total + randomInt(1, 2) }}",
                "`randomInt` cannot be used",
            ),
            (
                "{{ $json.name.replace(\"a\", \"b\") }}",
                "`replace` cannot be used",
            ),
            ("{{ $json[$json.name] }}", "must be literal"),
            ("{{ $json.total % 2 }}", "floor()"),
            ("{{ [$json.name] }}", "arrays and objects"),
            ("{{ $json.created.formatDate(\"%s\") }}", "format codes"),
            ("{{ $json.created.formatDate($json.name) }}", "quoted text"),
            (
                "{{ $json.created.formatDate(\"%H\", \"Mars/Base\") }}",
                "time zone",
            ),
            (&long, "1024 characters"),
            (&wide, "64 parts"),
            (&deep, ""),
            (&negated, ""),
        ] {
            let error = check_dimension(&dimension(expression), true)
                .expect_err(expression)
                .to_string();
            assert!(error.contains(message), "{expression}: {error}");
        }
    }

    #[test]
    fn rejects_types_that_do_not_fit() {
        for (expression, message) in [
            ("{{ $json.name }}", "choose Column"),
            ("{{ $json.data.kind }}", "choose Column"),
            ("{{ $json.data }}", "choose a field of the JSON column"),
            ("{{ $json.tags + \"x\" }}", "cannot be used"),
            ("{{ $json.paid ? 1 : \"one\" }}", "expected"),
            ("{{ $json.total + $json.name }}", "expected text"),
            ("{{ $json.total.toString() }}", "toString supports"),
            ("{{ $json.name.formatDate(\"%H\") }}", "date or time column"),
            (
                "{{ $json.created == $json.created }}",
                "formatDate or startOf",
            ),
            ("{{ $json.name.kind.upper() }}", "not a JSON column"),
            ("{{ $json.gone.upper() }}", "no longer available"),
        ] {
            let error = compile(expression, Dialect::Postgres)
                .expect_err(expression)
                .to_string();
            assert!(error.contains(message), "{expression}: {error}");
        }
    }

    #[test]
    fn binds_every_literal() {
        let hostile =
            "{{ $json.name == \"'; DROP TABLE x; --\" ? \"{0}\" : $json.data[\"a' b\"] }}";
        for dialect in [
            Dialect::Postgres,
            Dialect::Mysql,
            Dialect::Mariadb,
            Dialect::Mssql,
        ] {
            let compiled = compile(hostile, dialect).unwrap();
            let sql: String = compiled
                .parts
                .iter()
                .filter_map(|p| match p {
                    Part::Sql(sql) => Some(sql.as_str()),
                    _ => None,
                })
                .collect();
            assert!(!sql.contains("DROP") && !sql.contains("a' b") && !sql.contains("{0}"));
            assert!(compiled.parts.contains(&Part::Bind("{0}".into())));
        }
        // Growing operands stay bounded.
        let nested = (0..12).fold("$json.total".to_owned(), |e, _| format!("round({e})"));
        let error = compile(&format!("{{{{ {nested} }}}}"), Dialect::Mssql).unwrap_err();
        assert!(error.to_string().contains("simplify"), "{error}");
    }

    #[test]
    fn labels_and_cycles_follow_the_whole_expression() {
        let hour = compile("{{ $json.created.formatDate(\"%H\") }}", Dialect::Mysql).unwrap();
        assert_eq!(hour.cycle, Some(Cycle::HourOfDay));
        assert_eq!(hour.label, "Hour of day");
        assert!(hour.parts.contains(&Part::Wall(0)));
        let part = compile(
            "{{ $json.created.formatDate(\"%H\") + \" h\" }}",
            Dialect::Mysql,
        )
        .unwrap();
        assert_eq!(part.cycle, None);
        assert_eq!(part.label, "$json.created.formatDate(\"%H\") + \" h\"");
    }

    #[test]
    fn completes_and_sorts_groups() {
        let mut rows = vec![vec![Value::Null, json!("4")], vec![json!("3"), json!("2")]];
        complete_cycle(&mut rows, Cycle::DayOfWeek, &[json!("0")]);
        assert_eq!(rows.len(), 8);
        assert_eq!(rows[0], [json!("1"), json!("0")]);
        assert_eq!(rows[2], [json!("3"), json!("2")]);
        assert_eq!(rows[7][0], Value::Null);
        let mut rows = vec![vec![json!(10)], vec![Value::Null], vec![json!(9)]];
        sort_rows(&mut rows, 0, SortDirection::Desc, true);
        assert_eq!(rows, [[json!(10)], [json!(9)], [Value::Null]]);
    }
}
