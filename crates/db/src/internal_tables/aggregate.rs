use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{Postgres, QueryBuilder, Row as SqlxRow};
use tokio::sync::Semaphore;
use wormation_dashboards::{
    BucketSize, ChartConfig, DimensionKind, FilterGroup, MAX_CATEGORIES, MAX_PIE_SLICES,
    MAX_RESULT_BYTES, MAX_RESULT_POINTS, MAX_SERIES, MAX_TABLE_PAGE_SIZE, Measure, MeasureOp,
    OptionMeta, Panel, PanelErrorKind, PanelSource, QueryResult, ResolvedRange, ResultColumn,
    ResultColumnRole, RowTableColumnRef, SeriesMeta, TimeBucket, build_buckets,
    check_result_budget,
    expression::{self, ColumnType, Compiled, Compiler, Dialect, Part, SourceColumn},
    json_path_label, parse_json_path, parse_timezone, row_table_order, to_pg_text_array,
};
use wormation_engine::internal_table::Filters as EngFilters;

use crate::{PgPool, Uuid};

use super::{Column, Error, FieldSettings, Kind, Schema, catalog::column_sql, rows, set_timeouts};

const MAX_CONCURRENT_QUERIES: usize = 4;

fn query_semaphore() -> &'static Semaphore {
    static SEM: OnceLock<Semaphore> = OnceLock::new();
    SEM.get_or_init(|| Semaphore::new(MAX_CONCURRENT_QUERIES))
}

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct DashboardError {
    pub kind: PanelErrorKind,
    pub message: String,
}

impl DashboardError {
    fn new(kind: PanelErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

impl From<Error> for DashboardError {
    fn from(error: Error) -> Self {
        match error {
            Error::Missing(what) => Self::new(
                PanelErrorKind::MissingSource,
                format!("{what} is unavailable"),
            ),
            Error::Invalid(message) => {
                if message.contains("column") && message.contains("unavailable") {
                    Self::new(PanelErrorKind::MissingColumn, message)
                } else {
                    Self::new(PanelErrorKind::InvalidQuery, message)
                }
            }
            Error::Limit(message) => Self::new(PanelErrorKind::LimitExceeded, message),
            Error::Conflict(message) if message.contains("busy") => Self::new(
                PanelErrorKind::Timeout,
                "query timed out; try narrowing the time range",
            ),
            Error::Conflict(message) => Self::new(PanelErrorKind::InvalidQuery, message),
            Error::Database(sqlx::Error::Database(db)) if db.code().as_deref() == Some("57014") => {
                Self::new(PanelErrorKind::Timeout, "query timed out after 10 seconds")
            }
            Error::Database(ref err) => {
                tracing::warn!(error = %err, "internal table dashboard query failed");
                Self::new(PanelErrorKind::Unavailable, "internal table query failed")
            }
            _ => Self::new(PanelErrorKind::Unavailable, "internal table query failed"),
        }
    }
}

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Int => "int",
        Kind::Bigint => "bigint",
        Kind::Float => "float",
        Kind::Boolean => "boolean",
        Kind::Varchar => "varchar",
        Kind::Text => "text",
        Kind::Json => "json",
        Kind::Date => "date",
        Kind::Datetime => "datetime",
        Kind::Timestamp => "timestamp",
        Kind::Time => "time",
        Kind::Money => "money",
        Kind::Link => "link",
        Kind::Rating => "rating",
        Kind::Color => "color",
        Kind::SingleSelect => "single_select",
        Kind::Url => "url",
        Kind::Email => "email",
        Kind::Phone => "phone",
        Kind::Uuid => "uuid",
        Kind::ExternalId => "external_id",
        Kind::IpAddress => "ip_address",
        Kind::Decimal => "decimal",
        Kind::Percentage => "percentage",
        Kind::Duration => "duration",
        Kind::MultiSelect => "multi_select",
        Kind::Tags => "tags",
    }
}

fn is_numeric(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Int
            | Kind::Rating
            | Kind::Bigint
            | Kind::Float
            | Kind::Money
            | Kind::Decimal
            | Kind::Percentage
            | Kind::Duration
    )
}

fn is_exact_numeric(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Bigint | Kind::Money | Kind::Decimal | Kind::Percentage | Kind::Duration
    )
}

fn is_temporal(kind: Kind) -> bool {
    matches!(kind, Kind::Date | Kind::Datetime | Kind::Timestamp)
}

fn is_groupable(kind: Kind) -> bool {
    !matches!(kind, Kind::Json | Kind::MultiSelect | Kind::Tags)
}

/// One grouping of an aggregate query. Expressions have no single source column.
struct Dim<'a> {
    kind: DimensionKind,
    column: Option<&'a Column>,
    path: Option<Vec<String>>,
    label: String,
    expression: Option<Compiled>,
}

impl Dim<'_> {
    fn result_column(&self, key: String) -> ResultColumn {
        let bucket = self.kind == DimensionKind::TimeBucket;
        ResultColumn {
            key,
            label: self.label.clone(),
            kind: match (self.column, &self.expression) {
                _ if bucket => "time_bucket",
                (_, Some(expression)) => expression.kind.as_str(),
                (Some(column), _) if self.path.is_none() => kind_name(column.kind),
                _ => "text",
            }
            .into(),
            role: if bucket {
                ResultColumnRole::TimeBucket
            } else {
                ResultColumnRole::Dimension
            },
            source_column: self.column.map(|c| c.id.to_string()),
            currency: self.column.and_then(column_currency),
            decimals: None,
        }
    }
}

fn count_or_null(op: MeasureOp) -> Value {
    if matches!(op, MeasureOp::CountRows | MeasureOp::CountDistinct) {
        Value::String("0".into())
    } else {
        Value::Null
    }
}

fn expression_column(column: &Column) -> SourceColumn {
    let ident = column_sql(column.id);
    let (sql, kind) = match column.kind {
        Kind::Json => (ident, ColumnType::Json),
        Kind::Boolean => (ident, ColumnType::Bool),
        Kind::Timestamp => (ident, ColumnType::Instant),
        Kind::Datetime => (ident, ColumnType::Local),
        Kind::Date => (ident, ColumnType::Date),
        kind if !is_groupable(kind) => (ident, ColumnType::Unsupported),
        kind if is_numeric(kind) => (ident, ColumnType::Number),
        _ => (ident, ColumnType::Text),
    };
    SourceColumn {
        sql,
        kind,
        name: column.name.clone(),
    }
}

fn compile_dimension(
    dim: &wormation_dashboards::Dimension,
    schema: &Schema,
    tz: chrono_tz::Tz,
) -> Result<Compiled, DashboardError> {
    let invalid = |e: wormation_dashboards::Error| {
        DashboardError::new(PanelErrorKind::InvalidQuery, e.to_string())
    };
    for column in expression::used_columns(dim, false).map_err(invalid)? {
        resolve_col(schema, &column)?;
    }
    let resolve = |id: &str| resolve_col(schema, id).ok().map(expression_column);
    Compiler::new(Dialect::Postgres, tz, false, &resolve)
        .compile(dim)
        .map_err(invalid)
}

fn parse_col_id(raw: &str) -> Result<Uuid, DashboardError> {
    raw.parse::<Uuid>().map_err(|_| {
        DashboardError::new(
            PanelErrorKind::MissingColumn,
            format!("column `{raw}` is unavailable"),
        )
    })
}

fn resolve_col<'a>(schema: &'a Schema, raw: &str) -> Result<&'a Column, DashboardError> {
    let id = parse_col_id(raw)?;
    schema.column(id).map_err(|_| {
        DashboardError::new(
            PanelErrorKind::MissingColumn,
            format!("column `{raw}` is no longer available"),
        )
    })
}

fn convert_filters(group: &FilterGroup) -> Result<EngFilters, DashboardError> {
    let val = serde_json::to_value(group)
        .map_err(|e| DashboardError::new(PanelErrorKind::InvalidQuery, e.to_string()))?;
    serde_json::from_value::<EngFilters>(val)
        .map_err(|e| DashboardError::new(PanelErrorKind::InvalidQuery, e.to_string()))
}

fn apply_time_filter(
    query: &mut QueryBuilder<Postgres>,
    column: &Column,
    range: &ResolvedRange,
    tz: chrono_tz::Tz,
) {
    let ident = column_sql(column.id);
    match column.kind {
        Kind::Timestamp => {
            query
                .push(format!(" AND {ident} >= "))
                .push_bind(range.start)
                .push(format!(" AND {ident} < "))
                .push_bind(range.end);
        }
        Kind::Datetime => {
            let local_start = range.start.with_timezone(&tz).naive_local();
            let local_end = range.end.with_timezone(&tz).naive_local();
            query
                .push(format!(" AND {ident} >= "))
                .push_bind(local_start)
                .push(format!(" AND {ident} < "))
                .push_bind(local_end);
        }
        Kind::Date => {
            query
                .push(format!(" AND {ident} >= "))
                .push_bind(range.start_date)
                .push(format!(" AND {ident} < "))
                .push_bind(range.end_date_exclusive);
        }
        _ => {}
    }
}

fn push_bucket_match(
    query: &mut QueryBuilder<Postgres>,
    column: &Column,
    buckets: &[TimeBucket],
    tz: chrono_tz::Tz,
) {
    let ident = column_sql(column.id);
    match column.kind {
        Kind::Timestamp => {
            let starts: Vec<DateTime<Utc>> = buckets.iter().map(|b| b.start).collect();
            let ends: Vec<DateTime<Utc>> = buckets.iter().map(|b| b.end).collect();
            let idxs: Vec<i32> = buckets.iter().map(|b| b.index as i32).collect();
            query
                .push(" JOIN unnest(")
                .push_bind(idxs)
                .push("::int[], ")
                .push_bind(starts)
                .push("::timestamptz[], ")
                .push_bind(ends)
                .push(format!(
                    "::timestamptz[]) AS _b(idx, b_start, b_end) ON {ident} >= _b.b_start AND {ident} < _b.b_end"
                ));
        }
        Kind::Datetime => {
            let starts: Vec<chrono::NaiveDateTime> = buckets
                .iter()
                .map(|b| b.start.with_timezone(&tz).naive_local())
                .collect();
            let ends: Vec<chrono::NaiveDateTime> = buckets
                .iter()
                .map(|b| b.end.with_timezone(&tz).naive_local())
                .collect();
            let idxs: Vec<i32> = buckets.iter().map(|b| b.index as i32).collect();
            query
                .push(" JOIN unnest(")
                .push_bind(idxs)
                .push("::int[], ")
                .push_bind(starts)
                .push("::timestamp[], ")
                .push_bind(ends)
                .push(format!(
                    "::timestamp[]) AS _b(idx, b_start, b_end) ON {ident} >= _b.b_start AND {ident} < _b.b_end"
                ));
        }
        Kind::Date => {
            let starts: Vec<chrono::NaiveDate> = buckets
                .iter()
                .filter_map(|b| b.start_date.parse().ok())
                .collect();
            let ends: Vec<chrono::NaiveDate> = buckets
                .iter()
                .filter_map(|b| b.end_date_exclusive.parse().ok())
                .collect();
            let idxs: Vec<i32> = buckets.iter().map(|b| b.index as i32).collect();
            query
                .push(" JOIN unnest(")
                .push_bind(idxs)
                .push("::int[], ")
                .push_bind(starts)
                .push("::date[], ")
                .push_bind(ends)
                .push(format!(
                    "::date[]) AS _b(idx, b_start, b_end) ON {ident} >= _b.b_start AND {ident} < _b.b_end"
                ));
        }
        _ => {}
    }
}

/// Safely compile a PostgreSQL `#>>` JSON extraction using a bound `text[]` array.
/// Each expression fragment records a static prefix, optional bound `text[]` path, and suffix.
#[derive(Clone)]
enum SqlExpr {
    Static(String),
    JsonExtract {
        prefix: String,
        ident: String,
        path: Vec<String>,
        suffix: String,
    },
    /// Safe numeric JSON extraction: non-numeric values evaluate to NULL instead of erroring.
    JsonNumeric {
        prefix: String,
        ident: String,
        path: Vec<String>,
        suffix: String,
    },
    /// A compiled grouping expression.
    Parts {
        parts: Vec<Part>,
        suffix: String,
    },
}

impl SqlExpr {
    fn push_into(&self, query: &mut QueryBuilder<Postgres>) {
        match self {
            Self::Static(s) => {
                query.push(s);
            }
            Self::JsonExtract {
                prefix,
                ident,
                path,
                suffix,
            } => {
                query
                    .push(format!("{prefix}({ident} #>> "))
                    .push_bind(path.clone())
                    .push(format!("::text[]){suffix}"));
            }
            Self::JsonNumeric {
                prefix,
                ident,
                path,
                suffix,
            } => {
                // Bind path twice cleanly inside CASE WHEN regex check -> cast to numeric.
                query
                    .push(format!("{prefix}(CASE WHEN ({ident} #>> "))
                    .push_bind(path.clone())
                    .push(format!(
                        "::text[]) ~ '^-?[0-9]+(\\.[0-9]+)?$' THEN ({ident} #>> "
                    ))
                    .push_bind(path.clone())
                    .push(format!("::text[])::numeric END){suffix}"));
            }
            Self::Parts { parts, suffix } => {
                for part in parts {
                    match part {
                        Part::Sql(sql) => query.push(sql),
                        Part::Bind(text) => query.push_bind(text.clone()),
                        Part::BindArray(path) => query.push_bind(path.clone()),
                        Part::Wall(_) => unreachable!("Postgres converts time zones itself"),
                    };
                }
                query.push(suffix);
            }
        }
    }
}

fn row_value_sql(col: &Column) -> String {
    let ident = column_sql(col.id);
    if col.kind == Kind::Timestamp {
        format!("to_jsonb({ident} AT TIME ZONE 'UTC') #>> '{{}}' || 'Z'")
    } else if col.kind == Kind::IpAddress {
        format!("host({ident})")
    } else if col.kind.is_collection() {
        format!("to_jsonb({ident})::text")
    } else {
        format!("{ident}::text")
    }
}

fn measure_sql_expr(
    measure: &Measure,
    schema: &Schema,
) -> Result<(SqlExpr, String, Option<String>, Option<String>), DashboardError> {
    let raw_path = measure
        .json_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match measure.op {
        MeasureOp::Last => {
            let col = resolve_col(schema, measure.column.as_deref().unwrap_or_default())?;
            let id = Some(col.id.to_string());
            if let Some(path) = raw_path {
                if col.kind != Kind::Json {
                    return Err(DashboardError::new(
                        PanelErrorKind::InvalidQuery,
                        format!("{}: JSON path requires a JSON column", col.name),
                    ));
                }
                let segs = parse_json_path(path).map_err(|e| {
                    DashboardError::new(PanelErrorKind::InvalidQuery, e.to_string())
                })?;
                let label = json_path_label(&col.name, &segs);
                return Ok((
                    SqlExpr::JsonExtract {
                        prefix: String::new(),
                        ident: column_sql(col.id),
                        path: to_pg_text_array(&segs),
                        suffix: String::new(),
                    },
                    "text".into(),
                    id,
                    Some(format!("Last value of {label}")),
                ));
            }
            Ok((
                SqlExpr::Static(row_value_sql(col)),
                kind_name(col.kind).into(),
                id,
                None,
            ))
        }
        MeasureOp::CountRows => Ok((
            SqlExpr::Static("count(*)::text".into()),
            "bigint".into(),
            None,
            None,
        )),
        MeasureOp::CountDistinct => {
            let col = resolve_col(schema, measure.column.as_deref().unwrap_or_default())?;
            let ident = column_sql(col.id);
            if let Some(p) = raw_path {
                if col.kind != Kind::Json {
                    return Err(DashboardError::new(
                        PanelErrorKind::InvalidQuery,
                        format!("{}: JSON path requires a JSON column", col.name),
                    ));
                }
                let segs = parse_json_path(p).map_err(|e| {
                    DashboardError::new(PanelErrorKind::InvalidQuery, e.to_string())
                })?;
                let label = json_path_label(&col.name, &segs);
                Ok((
                    SqlExpr::JsonExtract {
                        prefix: "count(DISTINCT ".into(),
                        ident,
                        path: to_pg_text_array(&segs),
                        suffix: ")::text".into(),
                    },
                    "bigint".into(),
                    Some(col.id.to_string()),
                    Some(format!("Distinct {label}")),
                ))
            } else {
                Ok((
                    SqlExpr::Static(format!("count(DISTINCT {ident})::text")),
                    "bigint".into(),
                    Some(col.id.to_string()),
                    None,
                ))
            }
        }
        MeasureOp::Sum => {
            let col = resolve_col(schema, measure.column.as_deref().unwrap_or_default())?;
            let ident = column_sql(col.id);
            if let Some(p) = raw_path {
                if col.kind != Kind::Json {
                    return Err(DashboardError::new(
                        PanelErrorKind::InvalidQuery,
                        format!("{}: JSON path requires a JSON column", col.name),
                    ));
                }
                let segs = parse_json_path(p).map_err(|e| {
                    DashboardError::new(PanelErrorKind::InvalidQuery, e.to_string())
                })?;
                let label = json_path_label(&col.name, &segs);
                Ok((
                    SqlExpr::JsonNumeric {
                        prefix: "sum".into(),
                        ident,
                        path: to_pg_text_array(&segs),
                        suffix: "::text".into(),
                    },
                    "decimal".into(),
                    Some(col.id.to_string()),
                    Some(format!("Sum of {label}")),
                ))
            } else {
                if !is_numeric(col.kind) {
                    return Err(DashboardError::new(
                        PanelErrorKind::InvalidQuery,
                        format!("{}: Sum requires a numeric column", col.name),
                    ));
                }
                let expr = if col.kind == Kind::Float {
                    format!("sum({ident})::double precision::text")
                } else {
                    format!("sum({ident})::text")
                };
                Ok((
                    SqlExpr::Static(expr),
                    if col.kind == Kind::Float {
                        "float"
                    } else {
                        kind_name(col.kind)
                    }
                    .into(),
                    Some(col.id.to_string()),
                    None,
                ))
            }
        }
        MeasureOp::Avg => {
            let col = resolve_col(schema, measure.column.as_deref().unwrap_or_default())?;
            let ident = column_sql(col.id);
            if let Some(p) = raw_path {
                if col.kind != Kind::Json {
                    return Err(DashboardError::new(
                        PanelErrorKind::InvalidQuery,
                        format!("{}: JSON path requires a JSON column", col.name),
                    ));
                }
                let segs = parse_json_path(p).map_err(|e| {
                    DashboardError::new(PanelErrorKind::InvalidQuery, e.to_string())
                })?;
                let label = json_path_label(&col.name, &segs);
                Ok((
                    SqlExpr::JsonNumeric {
                        prefix: "round(avg".into(),
                        ident,
                        path: to_pg_text_array(&segs),
                        suffix: ", 6)::text".into(),
                    },
                    "decimal".into(),
                    Some(col.id.to_string()),
                    Some(format!("Avg of {label}")),
                ))
            } else {
                if !is_numeric(col.kind) {
                    return Err(DashboardError::new(
                        PanelErrorKind::InvalidQuery,
                        format!("{}: Average requires a numeric column", col.name),
                    ));
                }
                let expr = if col.kind == Kind::Float {
                    format!("avg({ident})::double precision::text")
                } else {
                    format!("round(avg({ident})::numeric, 6)::text")
                };
                Ok((
                    SqlExpr::Static(expr),
                    "decimal".into(),
                    Some(col.id.to_string()),
                    None,
                ))
            }
        }
        MeasureOp::Min => {
            let col = resolve_col(schema, measure.column.as_deref().unwrap_or_default())?;
            let ident = column_sql(col.id);
            if let Some(p) = raw_path {
                if col.kind != Kind::Json {
                    return Err(DashboardError::new(
                        PanelErrorKind::InvalidQuery,
                        format!("{}: JSON path requires a JSON column", col.name),
                    ));
                }
                let segs = parse_json_path(p).map_err(|e| {
                    DashboardError::new(PanelErrorKind::InvalidQuery, e.to_string())
                })?;
                let label = json_path_label(&col.name, &segs);
                Ok((
                    SqlExpr::JsonExtract {
                        prefix: "min".into(),
                        ident,
                        path: to_pg_text_array(&segs),
                        suffix: "::text".into(),
                    },
                    "text".into(),
                    Some(col.id.to_string()),
                    Some(format!("Min of {label}")),
                ))
            } else {
                Ok((
                    SqlExpr::Static(format!("min({ident})::text")),
                    kind_name(col.kind).into(),
                    Some(col.id.to_string()),
                    None,
                ))
            }
        }
        MeasureOp::Max => {
            let col = resolve_col(schema, measure.column.as_deref().unwrap_or_default())?;
            let ident = column_sql(col.id);
            if let Some(p) = raw_path {
                if col.kind != Kind::Json {
                    return Err(DashboardError::new(
                        PanelErrorKind::InvalidQuery,
                        format!("{}: JSON path requires a JSON column", col.name),
                    ));
                }
                let segs = parse_json_path(p).map_err(|e| {
                    DashboardError::new(PanelErrorKind::InvalidQuery, e.to_string())
                })?;
                let label = json_path_label(&col.name, &segs);
                Ok((
                    SqlExpr::JsonExtract {
                        prefix: "max".into(),
                        ident,
                        path: to_pg_text_array(&segs),
                        suffix: "::text".into(),
                    },
                    "text".into(),
                    Some(col.id.to_string()),
                    Some(format!("Max of {label}")),
                ))
            } else {
                Ok((
                    SqlExpr::Static(format!("max({ident})::text")),
                    kind_name(col.kind).into(),
                    Some(col.id.to_string()),
                    None,
                ))
            }
        }
    }
}

fn option_meta_for(column: &Column) -> Option<Vec<OptionMeta>> {
    let options = match &column.settings {
        Some(FieldSettings::SingleSelect { options }) => options,
        _ => return None,
    };
    Some(
        options
            .iter()
            .map(|o| OptionMeta {
                key: o.key.clone(),
                label: o.label.clone(),
                color: o.color.clone(),
                archived: o.archived,
            })
            .collect(),
    )
}

fn column_currency(_column: &Column) -> Option<String> {
    None
}

fn parse_sort_decimal(v: &Value) -> f64 {
    match v {
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        Value::String(s) => s.parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    }
}

fn add_decimal_strings(a: &Value, b: &Value) -> Value {
    let sa = match a {
        Value::String(s) => s.as_str(),
        Value::Number(n) => return Value::from(n.as_f64().unwrap_or(0.0) + parse_sort_decimal(b)),
        _ => "0",
    };
    let sb = match b {
        Value::String(s) => s.as_str(),
        Value::Number(n) => return Value::from(parse_sort_decimal(a) + n.as_f64().unwrap_or(0.0)),
        _ => "0",
    };
    // Exact integer addition when both are plain signed integers (bigint/count/duration).
    if let (Ok(ia), Ok(ib)) = (sa.parse::<i128>(), sb.parse::<i128>()) {
        return Value::String((ia + ib).to_string());
    }
    // Fixed-scale decimal string addition so money/decimal sums don't lose precision.
    if let (Some(fa), Some(fb)) = (parse_scaled(sa), parse_scaled(sb)) {
        let scale = fa.1.max(fb.1);
        let a_scaled = fa.0 * 10_i128.pow(scale - fa.1);
        let b_scaled = fb.0 * 10_i128.pow(scale - fb.1);
        return Value::String(format_scaled(a_scaled + b_scaled, scale));
    }
    Value::String((parse_sort_decimal(a) + parse_sort_decimal(b)).to_string())
}

fn parse_scaled(s: &str) -> Option<(i128, u32)> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let (neg, rest) = match s.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    };
    let (whole, frac) = match rest.split_once('.') {
        Some((w, f)) => (w, f),
        None => (rest, ""),
    };
    if !whole.bytes().all(|b| b.is_ascii_digit()) || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let combined = format!("{whole}{frac}");
    let mag: i128 = combined.parse().ok()?;
    let val = if neg { -mag } else { mag };
    Some((val, frac.len() as u32))
}

fn format_scaled(value: i128, scale: u32) -> String {
    if scale == 0 {
        return value.to_string();
    }
    let neg = value < 0;
    let digits = value.unsigned_abs().to_string();
    let s = scale as usize;
    let body = if digits.len() <= s {
        format!("0.{}{digits}", "0".repeat(s - digits.len()))
    } else {
        let split = digits.len() - s;
        format!("{}.{}", &digits[..split], &digits[split..])
    };
    if neg { format!("-{body}") } else { body }
}

fn value_from_text(text: Option<String>, kind: Kind, exact: bool) -> Value {
    let Some(text) = text else {
        return Value::Null;
    };
    if exact || is_exact_numeric(kind) {
        return Value::String(text);
    }
    match kind {
        Kind::Int | Kind::Rating => text
            .parse::<i64>()
            .map(Value::from)
            .unwrap_or_else(|_| Value::String(text)),
        Kind::Float => text
            .parse::<f64>()
            .ok()
            .and_then(serde_json::Number::from_f64)
            .map(Value::Number)
            .unwrap_or_else(|| Value::String(text)),
        Kind::Boolean => match text.as_str() {
            "true" | "t" => Value::Bool(true),
            "false" | "f" => Value::Bool(false),
            _ => Value::String(text),
        },
        _ => Value::String(text),
    }
}

async fn fetch_link_labels(
    tx: &mut sqlx::Transaction<'_, Postgres>,
    tenant: Uuid,
    _schema: &Schema,
    col_values: &[(usize, &Column)],
    rows: &[Vec<Value>],
) -> BTreeMap<String, BTreeMap<String, String>> {
    let mut out: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for &(col_idx, col) in col_values {
        if col.kind != Kind::Link {
            continue;
        }
        let (Some(target_table), Some(label_col)) = (col.target_table, col.label_column) else {
            continue;
        };
        let ids: Vec<Uuid> = rows
            .iter()
            .filter_map(|r| r.get(col_idx)?.as_str()?.parse().ok())
            .collect();
        if ids.is_empty() {
            continue;
        }
        let Ok(target) = super::row_schema(tx, tenant, target_table, false).await else {
            continue;
        };
        if !target.column(label_col).is_ok_and(|c| c.kind.is_text()) {
            continue;
        }
        let ident = column_sql(label_col);
        let mut q = QueryBuilder::new(format!(
            "SELECT id, left({ident}, 200) FROM {} WHERE tenant_id = ",
            target.relation
        ));
        q.push_bind(tenant)
            .push(" AND id = ANY(")
            .push_bind(ids)
            .push(format!(") AND {ident} <> ''"));
        if let Ok(found) = q
            .build_query_as::<(Uuid, String)>()
            .fetch_all(&mut **tx)
            .await
        {
            let map = found.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
            out.insert(col.id.to_string(), map);
        }
    }
    out
}

pub async fn query_dashboard_panel(
    pool: &PgPool,
    tenant: Uuid,
    panel: &Panel,
    range: Option<&ResolvedRange>,
    effective_time_zone: &str,
    page: usize,
) -> Result<QueryResult, DashboardError> {
    let PanelSource::InternalTable { table_id } = panel.source else {
        return Err(DashboardError::new(
            PanelErrorKind::InvalidQuery,
            "expected an Internal Table panel source",
        ));
    };
    let tz = parse_timezone(Some(effective_time_zone))
        .map_err(|e| DashboardError::new(PanelErrorKind::InvalidQuery, e.to_string()))?;

    let _permit = query_semaphore()
        .acquire()
        .await
        .map_err(|_| DashboardError::new(PanelErrorKind::Unavailable, "query runner closed"))?;

    let mut tx = pool
        .begin()
        .await
        .map_err(|e| DashboardError::from(Error::from(e)))?;
    set_timeouts(&mut tx).await?;

    let schema = super::row_schema(&mut tx, tenant, table_id, false).await?;

    // Check time column if configured.
    let time_col = match panel.query.time_column.as_deref().filter(|s| !s.is_empty()) {
        Some(raw) => {
            let col = resolve_col(&schema, raw)?;
            if !is_temporal(col.kind) {
                return Err(DashboardError::new(
                    PanelErrorKind::InvalidQuery,
                    format!(
                        "{}: time filter requires a Date, Datetime, or Timestamp column",
                        col.name
                    ),
                ));
            }
            Some(col)
        }
        None => None,
    };
    let not_filtered_by_time = time_col.is_none() || range.is_none();

    // Validate filters.
    let checked_filters = if let Some(group) = &panel.query.filters {
        let eng_filters = convert_filters(group)?;
        Some(rows::checked_filters(&schema, &eng_filters)?)
    } else {
        None
    };

    let mut result =
        if matches!(panel.chart, ChartConfig::Table { .. }) && panel.query.measures.is_empty() {
            run_row_table(
                &mut tx,
                tenant,
                &schema,
                panel,
                time_col,
                range,
                tz,
                checked_filters.as_ref(),
                page,
            )
            .await?
        } else {
            run_aggregate(
                &mut tx,
                tenant,
                &schema,
                panel,
                time_col,
                range,
                tz,
                checked_filters.as_ref(),
                page,
            )
            .await?
        };

    result.time_zone = effective_time_zone.to_owned();
    result.not_filtered_by_time = not_filtered_by_time;
    result.resolved_range = if not_filtered_by_time {
        None
    } else {
        range.cloned()
    };
    result.executed_at = Utc::now();

    let encoded_len = serde_json::to_vec(&result)
        .map(|b| b.len())
        .unwrap_or(usize::MAX);
    check_result_budget(result.rows.len(), result.columns.len(), encoded_len)
        .map_err(|e| DashboardError::new(PanelErrorKind::LimitExceeded, e.to_string()))?;
    if encoded_len > MAX_RESULT_BYTES
        || result.rows.len() * result.columns.len().max(1) > MAX_RESULT_POINTS
    {
        return Err(DashboardError::new(
            PanelErrorKind::LimitExceeded,
            "result exceeds size limits",
        ));
    }

    tx.commit()
        .await
        .map_err(|e| DashboardError::from(Error::from(e)))?;
    Ok(result)
}

#[allow(clippy::too_many_arguments)]
async fn run_row_table(
    tx: &mut sqlx::Transaction<'_, Postgres>,
    tenant: Uuid,
    schema: &Schema,
    panel: &Panel,
    time_col: Option<&Column>,
    range: Option<&ResolvedRange>,
    tz: chrono_tz::Tz,
    filters: Option<&EngFilters<rows::CheckedFilter>>,
    page: usize,
) -> Result<QueryResult, DashboardError> {
    let ChartConfig::Table { page_size } = panel.chart else {
        unreachable!();
    };
    let page_size = page_size.clamp(1, MAX_TABLE_PAGE_SIZE);
    let offset = page.saturating_mul(page_size) as i64;

    let cols: Vec<&Column> = panel
        .query
        .columns
        .iter()
        .map(|raw| resolve_col(schema, raw))
        .collect::<Result<_, _>>()?;

    let order = row_table_order(cols.len(), &panel.query.json_columns);
    let mut select_exprs: Vec<SqlExpr> = Vec::with_capacity(order.len());
    let mut result_cols = Vec::with_capacity(order.len());
    let mut option_meta = BTreeMap::new();
    let mut link_cols = Vec::new();

    for (out_idx, entry) in order.iter().enumerate() {
        match *entry {
            RowTableColumnRef::Regular(idx) => {
                let col = cols[idx];
                let expr = row_value_sql(col);
                select_exprs.push(SqlExpr::Static(format!("{expr} AS c{out_idx}")));
                if let Some(meta) = option_meta_for(col) {
                    option_meta.insert(col.id.to_string(), meta);
                }
                if col.kind == Kind::Link {
                    link_cols.push((out_idx, col));
                }
                result_cols.push(ResultColumn {
                    key: format!("c{out_idx}"),
                    label: col.name.clone(),
                    kind: kind_name(col.kind).into(),
                    role: ResultColumnRole::Column,
                    source_column: Some(col.id.to_string()),
                    currency: column_currency(col),
                    decimals: panel.display.decimals,
                });
            }
            RowTableColumnRef::Json(ji) => {
                let jc = &panel.query.json_columns[ji];
                let col = resolve_col(schema, &jc.column)?;
                if col.kind != Kind::Json {
                    return Err(DashboardError::new(
                        PanelErrorKind::InvalidQuery,
                        format!("{}: JSON path extraction requires a JSON column", col.name),
                    ));
                }
                let segs = parse_json_path(&jc.path).map_err(|e| {
                    DashboardError::new(PanelErrorKind::InvalidQuery, e.to_string())
                })?;
                let label = jc
                    .label
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| json_path_label(&col.name, &segs));
                select_exprs.push(SqlExpr::JsonExtract {
                    prefix: String::new(),
                    ident: column_sql(col.id),
                    path: to_pg_text_array(&segs),
                    suffix: format!(" AS c{out_idx}"),
                });
                result_cols.push(ResultColumn {
                    key: format!("j{ji}"),
                    label,
                    kind: "text".into(),
                    role: ResultColumnRole::Column,
                    source_column: Some(col.id.to_string()),
                    currency: None,
                    decimals: panel.display.decimals,
                });
            }
        }
    }

    let mut count_q = QueryBuilder::new(format!(
        "SELECT count(*) FROM {} WHERE tenant_id = ",
        schema.relation
    ));
    count_q.push_bind(tenant);
    if let (Some(tc), Some(r)) = (time_col, range) {
        apply_time_filter(&mut count_q, tc, r, tz);
    }
    if let Some(f) = filters {
        rows::apply_filters(&mut count_q, schema, f)?;
    }
    let total_rows: i64 = count_q
        .build_query_scalar()
        .fetch_one(&mut **tx)
        .await
        .map_err(|e| DashboardError::from(Error::from(e)))?;

    let mut q = QueryBuilder::new("SELECT ");
    for (i, expr) in select_exprs.iter().enumerate() {
        if i > 0 {
            q.push(", ");
        }
        expr.push_into(&mut q);
    }
    q.push(format!(" FROM {} WHERE tenant_id = ", schema.relation));
    q.push_bind(tenant);
    if let (Some(tc), Some(r)) = (time_col, range) {
        apply_time_filter(&mut q, tc, r, tz);
    }
    if let Some(f) = filters {
        rows::apply_filters(&mut q, schema, f)?;
    }
    if let Some(sort) = panel.query.sort.first()
        && let Ok(col) = resolve_col(schema, &sort.field)
        && is_groupable(col.kind)
    {
        let dir = match sort.direction {
            wormation_dashboards::SortDirection::Asc => "ASC",
            wormation_dashboards::SortDirection::Desc => "DESC",
        };
        q.push(format!(
            " ORDER BY {} {dir} NULLS LAST, row_position, id",
            column_sql(col.id)
        ));
    } else {
        q.push(" ORDER BY row_position, id");
    }
    q.push(" LIMIT ")
        .push_bind((page_size + 1) as i64)
        .push(" OFFSET ")
        .push_bind(offset);

    let raw_rows = q
        .build()
        .fetch_all(&mut **tx)
        .await
        .map_err(|e| DashboardError::from(Error::from(e)))?;
    let has_more = raw_rows.len() > page_size;
    let mut rows_out = Vec::with_capacity(raw_rows.len().min(page_size));
    for r in raw_rows.into_iter().take(page_size) {
        let mut cells = Vec::with_capacity(order.len());
        for (out_idx, entry) in order.iter().enumerate() {
            let text: Option<String> = r.try_get(out_idx).ok().flatten();
            let val = match *entry {
                RowTableColumnRef::Regular(idx) => {
                    let col = cols[idx];
                    if col.kind.is_collection() || col.kind == Kind::Json {
                        text.and_then(|s| serde_json::from_str(&s).ok())
                            .unwrap_or(Value::Null)
                    } else {
                        value_from_text(text, col.kind, is_exact_numeric(col.kind))
                    }
                }
                RowTableColumnRef::Json(_) => text.map(Value::String).unwrap_or(Value::Null),
            };
            cells.push(val);
        }
        rows_out.push(cells);
    }

    let link_labels = fetch_link_labels(tx, tenant, schema, &link_cols, &rows_out).await;

    Ok(QueryResult {
        kv: vec![],
        columns: result_cols,
        rows: rows_out,
        series: Vec::new(),
        bucket_bounds: Vec::new(),
        resolved_range: None,
        bucket: None,
        time_zone: String::new(),
        not_filtered_by_time: true,
        total_rows,
        has_more,
        truncated: false,
        notice: None,
        link_labels,
        option_meta,
        query_id: None,
        executed_at: Utc::now(),
    })
}

#[allow(clippy::too_many_arguments)]
async fn run_aggregate(
    tx: &mut sqlx::Transaction<'_, Postgres>,
    tenant: Uuid,
    schema: &Schema,
    panel: &Panel,
    time_col: Option<&Column>,
    range: Option<&ResolvedRange>,
    tz: chrono_tz::Tz,
    filters: Option<&EngFilters<rows::CheckedFilter>>,
    page: usize,
) -> Result<QueryResult, DashboardError> {
    let mut dim_cols: Vec<Dim<'_>> = Vec::with_capacity(panel.query.dimensions.len());
    let mut has_time_bucket = false;
    let mut bucket_col: Option<&Column> = None;

    for dim in &panel.query.dimensions {
        if dim.kind == DimensionKind::Expression {
            let compiled = compile_dimension(dim, schema, tz)?;
            dim_cols.push(Dim {
                kind: dim.kind,
                column: None,
                path: None,
                label: compiled.label.clone(),
                expression: Some(compiled),
            });
            continue;
        }
        let col = resolve_col(schema, &dim.column)?;
        let plain = |path, label| Dim {
            kind: dim.kind,
            column: Some(col),
            path,
            label,
            expression: None,
        };
        let json_path = dim
            .json_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if dim.kind == DimensionKind::TimeBucket {
            if !is_temporal(col.kind) {
                return Err(DashboardError::new(
                    PanelErrorKind::InvalidQuery,
                    format!(
                        "{}: time bucket requires a Date, Datetime, or Timestamp column",
                        col.name
                    ),
                ));
            }
            if has_time_bucket {
                return Err(DashboardError::new(
                    PanelErrorKind::InvalidQuery,
                    "only one time bucket dimension is allowed",
                ));
            }
            has_time_bucket = true;
            bucket_col = Some(col);
            dim_cols.push(plain(None, col.name.clone()));
        } else if let Some(p) = json_path {
            if col.kind != Kind::Json {
                return Err(DashboardError::new(
                    PanelErrorKind::InvalidQuery,
                    format!("{}: JSON path requires a JSON column", col.name),
                ));
            }
            let segs = parse_json_path(p)
                .map_err(|e| DashboardError::new(PanelErrorKind::InvalidQuery, e.to_string()))?;
            let label = json_path_label(&col.name, &segs);
            dim_cols.push(plain(Some(to_pg_text_array(&segs)), label));
        } else if !is_groupable(col.kind) {
            return Err(DashboardError::new(
                PanelErrorKind::InvalidQuery,
                format!(
                    "{}: JSON (without a path), Multi-select, and Tags columns cannot be used as groups",
                    col.name
                ),
            ));
        } else {
            dim_cols.push(plain(None, col.name.clone()));
        }
    }

    let split_col = match panel.query.split_by.as_deref().filter(|s| !s.is_empty()) {
        Some(raw) => {
            let col = resolve_col(schema, raw)?;
            if !is_groupable(col.kind) {
                return Err(DashboardError::new(
                    PanelErrorKind::InvalidQuery,
                    format!("{}: cannot split series by this column type", col.name),
                ));
            }
            Some(col)
        }
        None => None,
    };

    let mut measure_specs = Vec::with_capacity(panel.query.measures.len());
    for (idx, m) in panel.query.measures.iter().enumerate() {
        let (expr, kind, src_col, auto_label) = measure_sql_expr(m, schema)?;
        measure_specs.push((idx, m, expr, kind, src_col, auto_label));
    }

    // Resolve buckets if a time bucket dimension is present.
    let (resolved_bucket, buckets): (Option<BucketSize>, Vec<TimeBucket>) =
        if let Some(bcol) = bucket_col {
            let Some(r) = range else {
                return Err(DashboardError::new(
                    PanelErrorKind::InvalidQuery,
                    "time bucket charts require a time range",
                ));
            };
            let (size, list) = build_buckets(r, tz, panel.query.bucket, bcol.kind == Kind::Date)
                .map_err(|e| DashboardError::new(PanelErrorKind::LimitExceeded, e.to_string()))?;
            (Some(size), list)
        } else {
            (None, Vec::new())
        };

    // Build SQL query.
    let mut select_exprs: Vec<SqlExpr> = Vec::new();
    let mut group_exprs: Vec<SqlExpr> = Vec::new();
    let mut option_meta = BTreeMap::new();
    let mut link_cols = Vec::new();

    for (idx, dim) in dim_cols.iter().enumerate() {
        let Some(col) = dim.column else {
            let parts = dim.expression.iter().flat_map(|e| e.parts.clone());
            select_exprs.push(SqlExpr::Parts {
                parts: parts.collect(),
                suffix: format!(" AS d{idx}"),
            });
            group_exprs.push(SqlExpr::Static((idx + 1).to_string()));
            continue;
        };
        if let Some(meta) = option_meta_for(col) {
            option_meta.insert(col.id.to_string(), meta);
        }
        if dim.kind == DimensionKind::TimeBucket {
            select_exprs.push(SqlExpr::Static(format!("_b.idx::text AS d{idx}")));
            group_exprs.push(SqlExpr::Static("_b.idx".to_owned()));
        } else if let Some(path) = &dim.path {
            let ident = column_sql(col.id);
            select_exprs.push(SqlExpr::JsonExtract {
                prefix: String::new(),
                ident,
                path: path.clone(),
                suffix: format!(" AS d{idx}"),
            });
            // Reference the SELECT position so Postgres does not treat a second bound
            // parameter as a different GROUP BY expression.
            group_exprs.push(SqlExpr::Static((idx + 1).to_string()));
        } else {
            let ident = column_sql(col.id);
            select_exprs.push(SqlExpr::Static(format!("{ident}::text AS d{idx}")));
            group_exprs.push(SqlExpr::Static(ident));
            if col.kind == Kind::Link {
                link_cols.push((idx, col));
            }
        }
    }

    if let Some(scol) = split_col {
        if let Some(meta) = option_meta_for(scol) {
            option_meta.insert(scol.id.to_string(), meta);
        }
        let ident = column_sql(scol.id);
        select_exprs.push(SqlExpr::Static(format!("{ident}::text AS _split")));
        group_exprs.push(SqlExpr::Static(ident));
    }

    for (idx, _, expr, _, _, _) in &measure_specs {
        let mut aliased = expr.clone();
        match &mut aliased {
            SqlExpr::Static(s) => s.push_str(&format!(" AS m{idx}")),
            SqlExpr::JsonExtract { suffix, .. }
            | SqlExpr::JsonNumeric { suffix, .. }
            | SqlExpr::Parts { suffix, .. } => {
                suffix.push_str(&format!(" AS m{idx}"));
            }
        }
        select_exprs.push(aliased);
    }

    let mut q = QueryBuilder::new("SELECT ");
    for (i, expr) in select_exprs.iter().enumerate() {
        if i > 0 {
            q.push(", ");
        }
        expr.push_into(&mut q);
    }
    q.push(format!(" FROM {}", schema.relation));
    if let Some(bcol) = bucket_col {
        push_bucket_match(&mut q, bcol, &buckets, tz);
    }
    q.push(" WHERE tenant_id = ").push_bind(tenant);
    if let (Some(tc), Some(r)) = (time_col, range) {
        apply_time_filter(&mut q, tc, r, tz);
    }
    if let Some(f) = filters {
        rows::apply_filters(&mut q, schema, f)?;
    }
    let last = panel.query.is_last();
    if last {
        let mut order = Vec::new();
        for field in panel.query.last_order() {
            let col = resolve_col(schema, field)?;
            if !is_groupable(col.kind) {
                return Err(DashboardError::new(
                    PanelErrorKind::InvalidQuery,
                    format!("{}: select a sortable column for Last value", col.name),
                ));
            }
            let ident = column_sql(col.id);
            if order.is_empty() {
                q.push(format!(" AND {ident} IS NOT NULL"));
            }
            order.push(format!("{ident} DESC NULLS LAST"));
        }
        order.push("row_position DESC, id DESC".into());
        q.push(format!(" ORDER BY {} LIMIT 1", order.join(", ")));
    } else if !group_exprs.is_empty() {
        q.push(" GROUP BY ");
        for (i, expr) in group_exprs.iter().enumerate() {
            if i > 0 {
                q.push(", ");
            }
            expr.push_into(&mut q);
        }
    }

    let raw_rows = q
        .build()
        .fetch_all(&mut **tx)
        .await
        .map_err(|e| DashboardError::from(Error::from(e)))?;

    // If split_by is active, pivot series into columns (limit MAX_SERIES = 10).
    if let Some(scol) = split_col {
        let m0 = &measure_specs[0];
        let m_tuple = (m0.0, m0.1, String::new(), m0.3.clone(), m0.4.clone());
        return pivot_split_result(
            tx,
            tenant,
            schema,
            panel,
            &dim_cols[0],
            scol,
            &m_tuple,
            resolved_bucket,
            range,
            &buckets,
            raw_rows,
            option_meta,
            link_cols,
        )
        .await;
    }

    // Build column definitions.
    let mut result_cols = Vec::new();
    for (idx, dim) in dim_cols.iter().enumerate() {
        result_cols.push(dim.result_column(format!("d{idx}")));
    }
    for (idx, m, _, kind, src_col, auto_label) in &measure_specs {
        let src_column = src_col
            .as_deref()
            .and_then(|id| id.parse().ok())
            .and_then(|id| schema.column(id).ok());
        if last && let Some(col) = src_column {
            if let Some(meta) = option_meta_for(col) {
                option_meta.insert(col.id.to_string(), meta);
            }
            if col.kind == Kind::Link {
                link_cols.push((0, col));
            }
        }
        result_cols.push(ResultColumn {
            key: format!("m{idx}"),
            label: m
                .label
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned)
                .or_else(|| auto_label.clone())
                .unwrap_or_else(|| match (m.op, src_column) {
                    (MeasureOp::CountRows, _) => "Count".into(),
                    (MeasureOp::CountDistinct, Some(c)) => format!("Distinct {}", c.name),
                    (MeasureOp::Sum, Some(c)) => format!("Sum of {}", c.name),
                    (MeasureOp::Avg, Some(c)) => format!("Avg of {}", c.name),
                    (MeasureOp::Min, Some(c)) => format!("Min of {}", c.name),
                    (MeasureOp::Max, Some(c)) => format!("Max of {}", c.name),
                    (MeasureOp::Last, Some(c)) => format!("Last value of {}", c.name),
                    _ => m.op.as_str().into(),
                }),
            kind: kind.clone(),
            role: ResultColumnRole::Measure,
            source_column: src_col.clone(),
            currency: src_column.and_then(column_currency),
            decimals: panel.display.decimals,
        });
    }

    let dim_count = dim_cols.len();
    let meas_count = measure_specs.len();

    // Materialize rows with exact string values for counts/bigints/decimals/money.
    let mut rows_out: Vec<Vec<Value>> = Vec::with_capacity(raw_rows.len());
    if last {
        let text = raw_rows
            .first()
            .map(|r| r.try_get::<Option<String>, _>(0))
            .transpose()
            .map_err(|e| DashboardError::from(Error::from(e)))?
            .flatten();
        let value = if result_cols[0].kind == "boolean" {
            value_from_text(text, Kind::Boolean, false)
        } else {
            text.map(Value::String).unwrap_or(Value::Null)
        };
        rows_out.push(vec![value]);
    } else if has_time_bucket && dim_count == 1 {
        let mut by_idx: HashMap<usize, Vec<Value>> = HashMap::new();
        for r in raw_rows {
            let idx_str: Option<String> = r.try_get(0).ok().flatten();
            let Some(bidx) = idx_str.and_then(|s| s.parse::<usize>().ok()) else {
                continue;
            };
            let mut vals = Vec::with_capacity(meas_count);
            for m_i in 0..meas_count {
                let text: Option<String> = r.try_get(dim_count + m_i).ok().flatten();
                vals.push(text.map(Value::String).unwrap_or(Value::Null));
            }
            by_idx.insert(bidx, vals);
        }
        for bucket in &buckets {
            let mut row = Vec::with_capacity(1 + meas_count);
            row.push(Value::String(bucket.label.clone()));
            if let Some(vals) = by_idx.remove(&bucket.index) {
                row.extend(vals);
            } else {
                for (_, m, _, _, _, _) in &measure_specs {
                    row.push(count_or_null(m.op));
                }
            }
            rows_out.push(row);
        }
    } else {
        for r in raw_rows {
            let mut row = Vec::with_capacity(dim_count + meas_count);
            for (i, dim) in dim_cols.iter().enumerate() {
                let text: Option<String> = r.try_get(i).ok().flatten();
                if dim.kind == DimensionKind::TimeBucket {
                    let label = text
                        .and_then(|s| s.parse::<usize>().ok())
                        .and_then(|idx| buckets.get(idx))
                        .map(|b| Value::String(b.label.clone()))
                        .unwrap_or(Value::Null);
                    row.push(label);
                } else if let Some(expression) = &dim.expression {
                    row.push(expression.value(text));
                } else if let Some(col) = dim.column.filter(|_| dim.path.is_none()) {
                    row.push(value_from_text(text, col.kind, is_exact_numeric(col.kind)));
                } else {
                    row.push(text.map(Value::String).unwrap_or(Value::Null));
                }
            }
            for m_i in 0..meas_count {
                let text: Option<String> = r.try_get(dim_count + m_i).ok().flatten();
                row.push(text.map(Value::String).unwrap_or(Value::Null));
            }
            rows_out.push(row);
        }
    }

    // List every hour, weekday or month. Ranked charts and Pie show the largest groups.
    let cycle = match (&panel.chart, dim_cols.as_slice()) {
        (ChartConfig::Bar { .. } | ChartConfig::Table { .. }, [dim]) => {
            dim.expression.as_ref().and_then(|e| e.cycle)
        }
        _ => None,
    };
    if let Some(cycle) = cycle {
        let defaults: Vec<_> = measure_specs
            .iter()
            .map(|(_, m, ..)| count_or_null(m.op))
            .collect();
        expression::complete_cycle(&mut rows_out, cycle, &defaults);
    }

    // Apply sorting for non-time-bucket charts.
    if !last && panel.chart.group_limit().is_none() && !has_time_bucket && !rows_out.is_empty() {
        if let Some(sort) = panel.query.sort.first() {
            let col_idx = result_cols
                .iter()
                .position(|c| {
                    c.key == sort.field || c.source_column.as_deref() == Some(sort.field.as_str())
                })
                .unwrap_or(dim_count);
            let desc = sort.direction == wormation_dashboards::SortDirection::Desc;
            if let Some(expression) = dim_cols.get(col_idx).and_then(|d| d.expression.as_ref()) {
                let numeric = expression.kind == expression::ResultKind::Number;
                expression::sort_rows(&mut rows_out, col_idx, sort.direction, numeric);
            } else {
                rows_out.sort_by(|a, b| {
                    let ord = if col_idx >= dim_count {
                        parse_sort_decimal(&a[col_idx])
                            .partial_cmp(&parse_sort_decimal(&b[col_idx]))
                            .unwrap_or(std::cmp::Ordering::Equal)
                    } else {
                        a[col_idx].to_string().cmp(&b[col_idx].to_string())
                    };
                    if desc { ord.reverse() } else { ord }
                });
            }
        } else if cycle.is_some() {
            // Already in calendar order.
        } else if matches!(panel.chart, ChartConfig::Table { .. }) {
            wormation_dashboards::rank_groups(&mut rows_out, dim_count, usize::MAX);
        } else if meas_count > 0 {
            // Default: largest first by first measure.
            rows_out.sort_by(|a, b| {
                parse_sort_decimal(&b[dim_count])
                    .partial_cmp(&parse_sort_decimal(&a[dim_count]))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
        }
    }

    let mut notice = None;
    let mut truncated = false;
    let total_rows = rows_out.len() as i64;
    let mut has_more = false;

    if let Some(limit) = panel.chart.group_limit() {
        notice = wormation_dashboards::rank_groups(&mut rows_out, dim_count, limit);
        truncated = notice.is_some();
    }
    match &panel.chart {
        ChartConfig::Pie { .. } => {
            if rows_out
                .iter()
                .any(|r| parse_sort_decimal(&r[dim_count]) < 0.0)
            {
                notice = Some("Pie charts cannot display negative values.".into());
            } else if rows_out.len() > MAX_PIE_SLICES {
                let all_additive = measure_specs
                    .iter()
                    .all(|(_, m, _, _, _, _)| m.op.is_additive());
                let keep = rows_out.split_off(MAX_PIE_SLICES);
                if all_additive {
                    let mut other = vec![Value::String("Other".into())];
                    for m_i in 0..meas_count {
                        let sum = keep.iter().fold(Value::String("0".into()), |acc, r| {
                            add_decimal_strings(&acc, &r[dim_count + m_i])
                        });
                        other.push(sum);
                    }
                    rows_out.push(other);
                    notice = Some(format!("Grouped {} smaller slices into Other.", keep.len()));
                } else {
                    notice = Some(format!("Showing {} of {total_rows}.", MAX_PIE_SLICES));
                }
                truncated = true;
            }
        }
        ChartConfig::Bar { .. } if !has_time_bucket => {
            if rows_out.len() > MAX_CATEGORIES {
                let all_additive = measure_specs
                    .iter()
                    .all(|(_, m, _, _, _, _)| m.op.is_additive());
                let keep = rows_out.split_off(MAX_CATEGORIES);
                if all_additive {
                    let mut other = vec![Value::String("Other".into())];
                    for m_i in 0..meas_count {
                        let sum = keep.iter().fold(Value::String("0".into()), |acc, r| {
                            add_decimal_strings(&acc, &r[dim_count + m_i])
                        });
                        other.push(sum);
                    }
                    rows_out.push(other);
                    notice = Some(format!(
                        "Grouped {} smaller categories into Other.",
                        keep.len()
                    ));
                } else {
                    notice = Some(format!("Showing {} of {total_rows}.", MAX_CATEGORIES));
                }
                truncated = true;
            }
        }
        ChartConfig::Table { page_size } => {
            let ps = (*page_size).clamp(1, MAX_TABLE_PAGE_SIZE);
            let start = page.saturating_mul(ps);
            if start >= rows_out.len() {
                rows_out.clear();
            } else {
                let end = (start + ps).min(rows_out.len());
                has_more = end < rows_out.len();
                rows_out = rows_out[start..end].to_vec();
            }
        }
        _ => {}
    }

    let link_labels = fetch_link_labels(tx, tenant, schema, &link_cols, &rows_out).await;

    let series: Vec<SeriesMeta> = measure_specs
        .iter()
        .enumerate()
        .map(|(i, _)| SeriesMeta {
            key: result_cols[dim_count + i].key.clone(),
            label: result_cols[dim_count + i].label.clone(),
            color: None,
        })
        .collect();

    Ok(QueryResult {
        kv: vec![],
        columns: result_cols,
        rows: rows_out,
        series,
        bucket_bounds: wormation_dashboards::bucket_bounds(panel, range, &buckets),
        resolved_range: None,
        bucket: resolved_bucket,
        time_zone: String::new(),
        not_filtered_by_time: false,
        total_rows,
        has_more,
        truncated,
        notice,
        link_labels,
        option_meta,
        query_id: None,
        executed_at: Utc::now(),
    })
}

#[allow(clippy::too_many_arguments)]
async fn pivot_split_result(
    tx: &mut sqlx::Transaction<'_, Postgres>,
    tenant: Uuid,
    schema: &Schema,
    panel: &Panel,
    dim: &Dim<'_>,
    split_col: &Column,
    measure: &(usize, &Measure, String, String, Option<String>),
    resolved_bucket: Option<BucketSize>,
    range: Option<&ResolvedRange>,
    buckets: &[TimeBucket],
    raw_rows: Vec<sqlx::postgres::PgRow>,
    option_meta: BTreeMap<String, Vec<OptionMeta>>,
    link_cols: Vec<(usize, &Column)>,
) -> Result<QueryResult, DashboardError> {
    let is_bucket = dim.kind == DimensionKind::TimeBucket;
    let is_additive = measure.1.op.is_additive();

    let mut series_totals: HashMap<String, f64> = HashMap::new();
    let mut dim_totals: HashMap<String, f64> = HashMap::new();
    let mut entries: Vec<(String, String, Value)> = Vec::with_capacity(raw_rows.len());

    for r in raw_rows {
        let d_raw: Option<String> = r.try_get(0).ok().flatten();
        let s_raw: Option<String> = r.try_get(1).ok().flatten();
        let m_raw: Option<String> = r.try_get(2).ok().flatten();
        // Typed expression groups travel as JSON, which keeps `(empty)` apart from text.
        let d_key = match (&dim.expression, d_raw) {
            (Some(expression), raw) => expression.value(raw).to_string(),
            (None, Some(raw)) => raw,
            (None, None) => continue,
        };
        let s_key = s_raw.unwrap_or_else(|| "(empty)".into());
        let val = m_raw.map(Value::String).unwrap_or(Value::Null);
        let mag = parse_sort_decimal(&val);
        *series_totals.entry(s_key.clone()).or_default() += mag;
        *dim_totals.entry(d_key.clone()).or_default() += mag;
        entries.push((d_key, s_key, val));
    }

    let mut ordered_series: Vec<(String, f64)> = series_totals.into_iter().collect();
    ordered_series.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let total_series = ordered_series.len();
    let mut notices = Vec::new();
    let mut truncated = false;
    let mut fold_other_series = false;
    let kept_series: Vec<String> = if total_series > MAX_SERIES {
        truncated = true;
        if is_additive {
            fold_other_series = true;
            notices.push(format!(
                "Grouped {} smaller series into Other.",
                total_series - MAX_SERIES
            ));
            ordered_series
                .into_iter()
                .take(MAX_SERIES)
                .map(|(k, _)| k)
                .collect()
        } else {
            notices.push(format!("Showing {MAX_SERIES} of {total_series} series."));
            ordered_series
                .into_iter()
                .take(MAX_SERIES)
                .map(|(k, _)| k)
                .collect()
        }
    } else {
        ordered_series.into_iter().map(|(k, _)| k).collect()
    };

    let mut final_series = kept_series.clone();
    if fold_other_series {
        final_series.push("Other".into());
    }
    let series_index: HashMap<String, usize> = final_series
        .iter()
        .enumerate()
        .map(|(i, k)| (k.clone(), i))
        .collect();

    // Determine ordered dimension keys.
    let dim_keys: Vec<(String, Value)> = if is_bucket {
        buckets
            .iter()
            .map(|b| (b.index.to_string(), Value::String(b.label.clone())))
            .collect()
    } else {
        let mut list: Vec<(String, f64)> = dim_totals.into_iter().collect();
        list.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        let total_dims = list.len();
        if total_dims > MAX_CATEGORIES {
            truncated = true;
            notices.push(format!(
                "Showing {MAX_CATEGORIES} of {total_dims} categories."
            ));
            list.truncate(MAX_CATEGORIES);
        }
        list.into_iter()
            .map(|(k, _)| {
                let value = match &dim.expression {
                    Some(_) => serde_json::from_str(&k).unwrap_or(Value::Null),
                    None => Value::String(k.clone()),
                };
                (k, value)
            })
            .collect()
    };

    let dim_row_idx: HashMap<String, usize> = dim_keys
        .iter()
        .enumerate()
        .map(|(i, (k, _))| (k.clone(), i))
        .collect();

    let default_val = count_or_null(measure.1.op);
    let mut rows_out: Vec<Vec<Value>> = dim_keys
        .iter()
        .map(|(_, label)| {
            let mut r = Vec::with_capacity(1 + final_series.len());
            r.push(label.clone());
            r.resize(1 + final_series.len(), default_val.clone());
            r
        })
        .collect();

    for (d_key, s_key, val) in entries {
        let Some(&ri) = dim_row_idx.get(&d_key) else {
            continue;
        };
        let target_s = if let Some(&si) = series_index.get(&s_key) {
            si
        } else if fold_other_series {
            final_series.len() - 1
        } else {
            continue;
        };
        let slot = &mut rows_out[ri][1 + target_s];
        if slot.is_null() {
            *slot = val;
        } else if is_additive {
            *slot = add_decimal_strings(slot, &val);
        } else {
            *slot = val;
        }
    }

    if let Some(expression) = &dim.expression {
        let defaults = vec![default_val; final_series.len()];
        if let Some(cycle) = expression.cycle {
            expression::complete_cycle(&mut rows_out, cycle, &defaults);
        }
        let numeric = expression.kind == expression::ResultKind::Number;
        // Series have no columns to sort by, so only the group itself applies.
        if let Some(sort) = panel.query.sort.first().filter(|s| s.field == "d0") {
            expression::sort_rows(&mut rows_out, 0, sort.direction, numeric);
        }
    }

    let split_labels: HashMap<String, String> = option_meta
        .get(&split_col.id.to_string())
        .map(|opts| {
            opts.iter()
                .map(|o| (o.key.clone(), o.label.clone()))
                .collect()
        })
        .unwrap_or_default();

    let mut columns = vec![dim.result_column("d0".into())];
    let mut series = Vec::with_capacity(final_series.len());
    for (idx, key) in final_series.iter().enumerate() {
        let col_key = format!("s{idx}");
        let label = split_labels
            .get(key)
            .cloned()
            .unwrap_or_else(|| key.clone());
        let color = option_meta
            .get(&split_col.id.to_string())
            .and_then(|opts| opts.iter().find(|o| o.key == *key))
            .and_then(|o| o.color.clone());
        columns.push(ResultColumn {
            key: col_key.clone(),
            label: label.clone(),
            kind: measure.3.clone(),
            role: ResultColumnRole::Measure,
            source_column: measure.4.clone(),
            currency: None,
            decimals: panel.display.decimals,
        });
        series.push(SeriesMeta {
            key: col_key,
            label,
            color,
        });
    }

    let link_labels = fetch_link_labels(tx, tenant, schema, &link_cols, &rows_out).await;
    let total_rows = rows_out.len() as i64;
    Ok(QueryResult {
        kv: vec![],
        columns,
        rows: rows_out,
        series,
        bucket_bounds: wormation_dashboards::bucket_bounds(panel, range, buckets),
        resolved_range: None,
        bucket: resolved_bucket,
        time_zone: String::new(),
        not_filtered_by_time: false,
        total_rows,
        has_more: false,
        truncated,
        notice: (!notices.is_empty()).then(|| notices.join(" ")),
        link_labels,
        option_meta,
        query_id: None,
        executed_at: Utc::now(),
    })
}
