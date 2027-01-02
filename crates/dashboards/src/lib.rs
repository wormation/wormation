pub use chrono_tz::Tz;

pub mod expression;
pub mod json_path;
pub mod kv;
pub mod time;

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

pub use json_path::{
    JsonSegment, display_label as json_path_label, parse_json_path, to_pg_text_array,
    to_sql_json_path,
};
pub use time::{
    BucketSize, OffsetSegment, ResolvedRange, TimeBucket, TimeRange, build_buckets, local_to_utc,
    offset_segments, parse_timezone, resolve_range, round_down_10s,
};

pub const DEFINITION_VERSION: u32 = 5;
pub const MAX_RICH_TEXT_BYTES: usize = 32_768;
pub const MAX_DASHBOARDS_PER_TENANT: i64 = 100;
pub const MAX_PANELS_PER_DASHBOARD: usize = 24;
pub const MAX_SERIES: usize = 10;
pub const MAX_CATEGORIES: usize = 50;
pub const MAX_PIE_SLICES: usize = 8;
pub const MAX_MEASURES: usize = 5;
pub const MAX_TABLE_PAGE_SIZE: usize = 100;
pub const MAX_RESULT_POINTS: usize = 5_000;
pub const MAX_RESULT_BYTES: usize = 1024 * 1024;
pub const MAX_AUTO_BUCKETS: usize = 120;
pub const MAX_BUCKETS: usize = 500;
pub const INTERNAL_QUERY_TIMEOUT_SECS: u64 = 10;
pub const DATABASE_QUERY_TIMEOUT_SECS: u64 = 15;
pub const QUERY_CACHE_TTL_SECS: i64 = 30;
pub const QUERY_RETENTION_SECS: i64 = 600;
pub const QUERY_UNCLAIMED_TTL_SECS: i64 = 30;
pub const MAX_FILTER_CLAUSES: usize = 64;
pub const MAX_FILTER_GROUPS: usize = 16;
pub const MAX_FILTER_DEPTH: usize = 4;
pub const MAX_FILTER_BYTES: usize = 64 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Limit(String),
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DashboardDefinition {
    pub version: u32,
    #[serde(default)]
    pub default_range: TimeRange,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_zone: Option<String>,
    #[serde(default)]
    pub panels: Vec<DashboardPanel>,
}

impl DashboardDefinition {
    pub fn has_kv_panels(&self) -> bool {
        self.panels
            .iter()
            .filter_map(DashboardPanel::data)
            .any(|p| p.source.is_kv())
    }

    pub fn has_database_panels(&self) -> bool {
        self.panels
            .iter()
            .filter_map(DashboardPanel::data)
            .any(|p| p.source.is_database())
    }
}

impl Default for DashboardDefinition {
    fn default() -> Self {
        Self {
            version: 1,
            default_range: TimeRange::Last7d,
            time_zone: None,
            panels: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PanelLayout {
    pub id: Uuid,
    pub title: String,
    #[serde(default)]
    pub description: String,
    /// Hide the header on the dashboard while retaining the accessible title.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hide_header: bool,
    /// Consecutive panels sharing this ID occupy a separate row at their saved widths.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_id: Option<Uuid>,
    /// Width in a twelve-column grid: 1, 2, 3, 4, 6, 8 or 12.
    #[serde(default = "default_width")]
    pub width: u8,
    #[serde(default)]
    pub height: PanelHeight,
    /// Optional explicit body height in pixels (80..=1000).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height_px: Option<u16>,
}

/// Only data panels can enter the query engine and worker payloads.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Panel {
    #[serde(flatten)]
    pub layout: PanelLayout,
    pub source: PanelSource,
    pub chart: ChartConfig,
    pub query: PanelQuery,
    #[serde(default)]
    pub display: DisplayOptions,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", try_from = "Value")]
pub enum DashboardPanel {
    RichText {
        #[serde(flatten)]
        layout: PanelLayout,
        text: String,
    },
    #[serde(untagged)]
    Data(Box<Panel>),
}

// Dispatch explicitly: an untagged fallback must never swallow an unknown
// discriminator or silently drop a conflicting field (including JSON null).
impl TryFrom<Value> for DashboardPanel {
    type Error = String;

    fn try_from(mut value: Value) -> std::result::Result<Self, String> {
        let fields = value.as_object_mut().ok_or("expected a dashboard panel")?;
        // Keep rows saved by the initial single-panel layout editor.
        if fields.remove("own_row") == Some(Value::Bool(true))
            && !fields.contains_key("row_id")
            && let Some(id) = fields.get("id").cloned()
        {
            fields.insert("row_id".into(), id);
        }
        match fields.remove("kind") {
            None => {
                if fields.contains_key("text") {
                    return Err("data panels cannot contain text".into());
                }
                // Older relational definitions tolerate extra query fields. A KV
                // query must be empty, including fields serde would otherwise drop.
                if fields
                    .get("source")
                    .and_then(|s| s.get("kind"))
                    .and_then(Value::as_str)
                    == Some("kv_store")
                    && let Some(query) = fields.get("query").and_then(Value::as_object)
                    && query.keys().any(|key| {
                        !matches!(
                            key.as_str(),
                            "columns"
                                | "json_columns"
                                | "dimensions"
                                | "split_by"
                                | "measures"
                                | "filters"
                                | "time_column"
                                | "bucket"
                                | "sort"
                        )
                    })
                {
                    return Err("KV Store requires an empty query".into());
                }
                serde_json::from_value::<Panel>(value)
                    .map(Self::from)
                    .map_err(|e| e.to_string())
            }
            Some(Value::String(kind)) if kind == "rich_text" => {
                for key in ["source", "chart", "query", "display"] {
                    if fields.contains_key(key) {
                        return Err(format!("Rich Text panels cannot contain {key}"));
                    }
                }
                let Some(Value::String(text)) = fields.remove("text") else {
                    return Err("Rich Text panels require a text string".into());
                };
                let layout = serde_json::from_value(value).map_err(|e| e.to_string())?;
                Ok(Self::RichText { layout, text })
            }
            Some(_) => Err("unsupported dashboard panel kind; update Wormation".into()),
        }
    }
}

impl From<Panel> for DashboardPanel {
    fn from(panel: Panel) -> Self {
        Self::Data(Box::new(panel))
    }
}

impl DashboardPanel {
    pub fn layout(&self) -> &PanelLayout {
        match self {
            Self::Data(panel) => &panel.layout,
            Self::RichText { layout, .. } => layout,
        }
    }

    pub fn renew_id(&mut self) {
        let layout = match self {
            Self::Data(panel) => &mut panel.layout,
            Self::RichText { layout, .. } => layout,
        };
        layout.id = Uuid::new_v4();
    }

    pub fn data(&self) -> Option<&Panel> {
        match self {
            Self::Data(panel) => Some(panel),
            Self::RichText { .. } => None,
        }
    }
}

fn default_width() -> u8 {
    6
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PanelHeight {
    Compact,
    Small,
    #[default]
    Medium,
    Large,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PanelSource {
    KvStore {
        selections: Vec<kv::Selection>,
    },
    InternalTable {
        table_id: Uuid,
    },
    Database {
        credential_id: Uuid,
        schema: String,
        table: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        time_zone: Option<String>,
    },
}

impl PanelSource {
    pub fn is_kv(&self) -> bool {
        matches!(self, Self::KvStore { .. })
    }
    pub fn credential_id(&self) -> Option<Uuid> {
        match self {
            Self::Database { credential_id, .. } => Some(*credential_id),
            Self::InternalTable { .. } | Self::KvStore { .. } => None,
        }
    }

    pub fn is_database(&self) -> bool {
        matches!(self, Self::Database { .. })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChartConfig {
    Stat,
    Gauge {
        #[serde(default)]
        min: f64,
        #[serde(default = "default_gauge_max")]
        max: f64,
    },
    Funnel,
    Tree,
    Treemap,
    Parallel,
    Radar,
    Area {
        #[serde(default = "default_true")]
        show_points: bool,
        #[serde(default)]
        connect_gaps: bool,
    },
    Bar {
        #[serde(default)]
        horizontal: bool,
        #[serde(default)]
        mode: BarMode,
    },
    Line {
        #[serde(default = "default_true")]
        show_points: bool,
        #[serde(default)]
        connect_gaps: bool,
    },
    Pie {
        #[serde(default)]
        donut: bool,
    },
    Table {
        #[serde(default = "default_page_size")]
        page_size: usize,
    },
}

fn default_true() -> bool {
    true
}

fn default_page_size() -> usize {
    25
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BarMode {
    #[default]
    Grouped,
    Stacked,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DisplayOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stat: Option<kv::StatOptions>,
    #[serde(default)]
    pub x_axis_label: String,
    #[serde(default)]
    pub y_axis_label: String,
    #[serde(default)]
    pub unit: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decimals: Option<u8>,
    #[serde(default = "default_true")]
    pub show_legend: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PanelQuery {
    /// Selected row columns for ungrouped Table panels.
    #[serde(default)]
    pub columns: Vec<String>,
    /// Optional extracted scalar values from JSON/JSONB columns (PostgreSQL `#>>` / `->>`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub json_columns: Vec<JsonColumnSpec>,
    /// Grouping dimensions (category column or time bucket).
    #[serde(default)]
    pub dimensions: Vec<Dimension>,
    /// Optional second column splitting a single measure into series (Bar/Line/Area).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split_by: Option<String>,
    /// Measures to compute. Last value is available for Single value only.
    #[serde(default)]
    pub measures: Vec<Measure>,
    /// Nested AND/OR filter tree with literal values only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filters: Option<FilterGroup>,
    /// Column filtered by the dashboard time filter, or `None` for unfiltered panels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_column: Option<String>,
    /// Bucket size used when a dimension is a time bucket.
    #[serde(default)]
    pub bucket: BucketSize,
    #[serde(default)]
    pub sort: Vec<SortSpec>,
}

impl PanelQuery {
    pub fn is_last(&self) -> bool {
        matches!(self.measures.as_slice(), [m] if m.op == MeasureOp::Last)
    }

    /// Validated descending source columns. Internal Tables can fall back to row order.
    pub fn last_order(&self) -> impl Iterator<Item = &str> {
        self.sort.iter().map(|s| s.field.as_str()).chain(
            self.time_column
                .as_deref()
                .filter(|s| self.sort.is_empty() && !s.trim().is_empty()),
        )
    }
}

impl Default for PanelQuery {
    fn default() -> Self {
        Self {
            columns: Vec::new(),
            json_columns: Vec::new(),
            dimensions: Vec::new(),
            split_by: None,
            measures: Vec::new(),
            filters: None,
            time_column: None,
            bucket: BucketSize::Auto,
            sort: Vec::new(),
        }
    }
}

/// Extract a scalar value from a JSON/JSONB column using a validated key/index path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct JsonColumnSpec {
    pub column: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Optional 0-based position in the displayed row-table column order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<usize>,
}

/// Entry in a row-table's merged column order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowTableColumnRef {
    Regular(usize),
    Json(usize),
}

/// Merge regular and extracted JSON columns into their display and SELECT order.
/// JSON columns without a `position` append at the end in declaration order.
pub fn row_table_order(
    columns_len: usize,
    json_columns: &[JsonColumnSpec],
) -> Vec<RowTableColumnRef> {
    let mut merged: Vec<RowTableColumnRef> =
        (0..columns_len).map(RowTableColumnRef::Regular).collect();
    let mut indexed: Vec<(usize, usize)> = json_columns
        .iter()
        .enumerate()
        .map(|(i, jc)| (i, jc.position.unwrap_or(usize::MAX)))
        .collect();
    indexed.sort_by_key(|&(i, pos)| (pos, i));
    for (json_idx, pos) in indexed {
        let at = pos.min(merged.len());
        merged.insert(at, RowTableColumnRef::Json(json_idx));
    }
    merged
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Dimension {
    /// Source column ID (Internal Tables) or name (databases). Empty for expressions.
    #[serde(default)]
    pub column: String,
    #[serde(default)]
    pub kind: DimensionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub json_path: Option<String>,
    /// For kind `expression`: one template such as `{{ $json.created_at.formatDate("%H") }}`,
    /// which groups by hour of day. Use `%u` for the day of the week (Monday is 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expression: Option<String>,
    /// Maps each `$json` name in the expression to its column ID (Internal Tables)
    /// or column name (databases, where unmapped names refer to themselves).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub columns: BTreeMap<String, String>,
    /// Optional name of an expression group in axes, tables and exports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DimensionKind {
    #[default]
    Category,
    TimeBucket,
    /// Requires definition version 3.
    Expression,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Measure {
    pub op: MeasureOp,
    /// Required for every measure except `count_rows`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub json_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl Measure {
    pub fn key(&self, index: usize) -> String {
        format!("m{index}")
    }

    pub fn display_label(&self) -> String {
        if let Some(label) = self
            .label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return label.to_owned();
        }
        match (&self.op, &self.column) {
            (MeasureOp::CountRows, _) => "Count".into(),
            (MeasureOp::CountDistinct, Some(col)) => format!("Distinct {col}"),
            (MeasureOp::Sum, Some(col)) => format!("Sum of {col}"),
            (MeasureOp::Avg, Some(col)) => format!("Avg of {col}"),
            (MeasureOp::Min, Some(col)) => format!("Min of {col}"),
            (MeasureOp::Max, Some(col)) => format!("Max of {col}"),
            (MeasureOp::Last, Some(col)) => format!("Last value of {col}"),
            (_, None) => self.op.as_str().into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MeasureOp {
    CountRows,
    CountDistinct,
    Sum,
    Avg,
    Min,
    Max,
    /// Single value only, ordered by source columns before projection.
    Last,
}

impl MeasureOp {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CountRows => "count_rows",
            Self::CountDistinct => "count_distinct",
            Self::Sum => "sum",
            Self::Avg => "avg",
            Self::Min => "min",
            Self::Max => "max",
            Self::Last => "last",
        }
    }

    pub fn needs_column(self) -> bool {
        self != Self::CountRows
    }

    pub fn needs_numeric(self) -> bool {
        matches!(self, Self::Sum | Self::Avg)
    }

    pub fn is_additive(self) -> bool {
        matches!(self, Self::CountRows | Self::Sum)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Combinator {
    #[default]
    And,
    Or,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FilterGroup {
    pub combinator: Combinator,
    pub children: Vec<FilterClause>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum FilterClause {
    Group(FilterGroup),
    Condition(FilterCondition),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FilterCondition {
    pub column: String,
    pub operator: String,
    #[serde(default)]
    pub value: Value,
    #[serde(default)]
    pub upper: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SortSpec {
    pub field: String,
    #[serde(default)]
    pub direction: SortDirection,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum SortDirection {
    Asc,
    #[default]
    Desc,
}

/// Effective UTC interval of one displayed time bucket.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BucketBounds {
    pub start: chrono::DateTime<chrono::Utc>,
    pub end: chrono::DateTime<chrono::Utc>,
}

/// Use the same ordered buckets as the aggregate, including empty buckets.
/// Calendar buckets can extend beyond either end of the filtered interval.
pub fn bucket_bounds(
    panel: &Panel,
    range: Option<&ResolvedRange>,
    buckets: &[TimeBucket],
) -> Vec<BucketBounds> {
    let Some(range) = range else {
        return Vec::new();
    };
    if panel
        .query
        .time_column
        .as_deref()
        .is_none_or(|s| s.trim().is_empty())
        || !matches!(
            panel.chart,
            ChartConfig::Line { .. } | ChartConfig::Area { .. } | ChartConfig::Bar { .. }
        )
    {
        return Vec::new();
    }
    buckets
        .iter()
        .map(|b| BucketBounds {
            start: b.start.max(range.start),
            end: b.end.min(range.end),
        })
        .collect()
}

/// Shared query result for Internal Tables, connected databases and KV Store.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct QueryResult {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kv: Vec<kv::Reading>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bucket_bounds: Vec<BucketBounds>,
    pub columns: Vec<ResultColumn>,
    pub rows: Vec<Vec<Value>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub series: Vec<SeriesMeta>,
    #[serde(default)]
    pub resolved_range: Option<ResolvedRange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bucket: Option<BucketSize>,
    pub time_zone: String,
    pub not_filtered_by_time: bool,
    pub total_rows: i64,
    pub has_more: bool,
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub link_labels: BTreeMap<String, BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub option_meta: BTreeMap<String, Vec<OptionMeta>>,
    pub query_id: Option<Uuid>,
    pub executed_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ResultColumn {
    pub key: String,
    pub label: String,
    pub kind: String,
    pub role: ResultColumnRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_column: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decimals: Option<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ResultColumnRole {
    Dimension,
    TimeBucket,
    Series,
    Measure,
    Column,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SeriesMeta {
    pub key: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OptionMeta {
    pub key: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default)]
    pub archived: bool,
}

/// Structured error kinds surfaced distinctly by the Admin UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PanelErrorKind {
    MissingSource,
    MissingColumn,
    MissingPermission,
    Timeout,
    InvalidQuery,
    NoWorker,
    LimitExceeded,
    Unavailable,
}

fn default_gauge_max() -> f64 {
    100.0
}

impl ChartConfig {
    /// These charts display individual groups, never an artificial "Other" path.
    pub fn group_limit(&self) -> Option<usize> {
        match self {
            Self::Radar => Some(MAX_SERIES),
            Self::Funnel | Self::Tree | Self::Treemap | Self::Parallel => Some(MAX_CATEGORIES),
            _ => None,
        }
    }
}

// Distinguish exact SQL decimals that round to the same floating-point value.
fn decimal_magnitude(value: &Value) -> Option<(usize, &str, &str)> {
    let text = value.as_str()?.trim_start_matches(['-', '+']);
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    if !whole
        .bytes()
        .chain(fraction.bytes())
        .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let whole = whole.trim_start_matches('0');
    Some((whole.len(), whole, fraction.trim_end_matches('0')))
}

/// Rank by the first measure, breaking ties by the raw category path so a
/// refresh cannot swap equally ranked groups at the cutoff. Keep exact cells.
pub fn rank_groups(rows: &mut Vec<Vec<Value>>, depth: usize, limit: usize) -> Option<String> {
    let score = |row: &[Value]| {
        row[depth]
            .as_f64()
            .or_else(|| row[depth].as_str()?.parse::<f64>().ok())
            .filter(|n| !n.is_nan())
            .unwrap_or(f64::NEG_INFINITY)
    };
    let compare = |a: &Vec<Value>, b: &Vec<Value>| {
        let left = score(b);
        left.total_cmp(&score(a))
            .then_with(|| {
                let order = decimal_magnitude(&b[depth]).cmp(&decimal_magnitude(&a[depth]));
                if left.is_sign_negative() {
                    order.reverse()
                } else {
                    order
                }
            })
            .then_with(|| {
                a[..depth]
                    .iter()
                    .zip(&b[..depth])
                    .map(|(x, y)| match (x, y) {
                        (Value::String(x), Value::String(y)) => x.cmp(y),
                        (Value::String(_), _) => std::cmp::Ordering::Less,
                        (_, Value::String(_)) => std::cmp::Ordering::Greater,
                        _ => x.to_string().cmp(&y.to_string()),
                    })
                    .find(|c| !c.is_eq())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    };
    let total = rows.len();
    if total > limit {
        rows.select_nth_unstable_by(limit, compare);
        rows.truncate(limit);
    }
    rows.sort_unstable_by(compare);
    (total > limit).then(|| format!("Showing {limit} of {total} groups."))
}

pub fn validate_dashboard(def: &DashboardDefinition) -> Result<()> {
    if !(1..=DEFINITION_VERSION).contains(&def.version) {
        return Err(Error::Invalid(format!(
            "unsupported dashboard definition version {}",
            def.version
        )));
    }
    if let Some(tz) = def.time_zone.as_deref()
        && !tz.trim().is_empty()
    {
        parse_timezone(Some(tz))?;
    }
    if let TimeRange::Custom { start, end } = def.default_range
        && start >= end
    {
        return Err(Error::Invalid(
            "default time range start must be before end".into(),
        ));
    }
    if def.panels.len() > MAX_PANELS_PER_DASHBOARD {
        return Err(Error::Limit(format!(
            "a dashboard allows at most {MAX_PANELS_PER_DASHBOARD} panels"
        )));
    }
    let mut ids = BTreeSet::new();
    for panel in &def.panels {
        let layout = panel.layout();
        if def.version < 5
            && (layout.hide_header
                || layout.row_id.is_some()
                || layout.width < 3
                || layout.height == PanelHeight::Compact
                || layout.height_px.is_some_and(|px| px < 180))
        {
            return Err(Error::Invalid(
                "compact sizes, hidden headers and separate rows require dashboard version 5"
                    .into(),
            ));
        }
        let id = layout.id;
        if !ids.insert(id) {
            return Err(Error::Invalid(format!("duplicate panel id {id}")));
        }
        let panel = match panel {
            DashboardPanel::RichText { layout, text } => {
                if def.version < 4 {
                    return Err(Error::Invalid(
                        "Rich Text requires dashboard version 4".into(),
                    ));
                }
                validate_layout(layout)?;
                if text.trim().is_empty() || text.len() > MAX_RICH_TEXT_BYTES {
                    return Err(Error::Invalid(format!(
                        "Rich Text requires nonblank text of at most {MAX_RICH_TEXT_BYTES} UTF-8 bytes"
                    )));
                }
                continue;
            }
            DashboardPanel::Data(panel) => panel,
        };
        if def.version < 5
            && (panel.source.is_kv() || panel.display.stat.is_some() || panel.query.is_last())
        {
            return Err(Error::Invalid(
                "KV Store, Last value and Single value rules require dashboard version 5".into(),
            ));
        }
        if def.version < 2
            && !matches!(
                panel.chart,
                ChartConfig::Bar { .. }
                    | ChartConfig::Line { .. }
                    | ChartConfig::Pie { .. }
                    | ChartConfig::Table { .. }
            )
        {
            return Err(Error::Invalid(
                "this panel type requires dashboard version 2".into(),
            ));
        }
        if def.version < 3
            && panel
                .query
                .dimensions
                .iter()
                .any(|d| d.kind == DimensionKind::Expression)
        {
            return Err(Error::Invalid(
                "grouping by expression requires dashboard version 3".into(),
            ));
        }
        validate_panel(panel)?;
    }
    Ok(())
}

fn validate_layout(panel: &PanelLayout) -> Result<()> {
    let title = panel.title.trim();
    if title.is_empty() || title.chars().count() > 120 {
        return Err(Error::Invalid(
            "panel title must be 1 to 120 characters".into(),
        ));
    }
    if panel.description.chars().count() > 500 {
        return Err(Error::Invalid(
            "panel description allows at most 500 characters".into(),
        ));
    }
    if !matches!(panel.width, 1..=4 | 6 | 8 | 12) {
        return Err(Error::Invalid(
            "panel width must be 1, 2, 3, 4, 6, 8, or 12 columns".into(),
        ));
    }
    if let Some(px) = panel.height_px
        && !(80..=1000).contains(&px)
    {
        return Err(Error::Invalid(
            "panel height must be between 80 and 1000 pixels".into(),
        ));
    }
    Ok(())
}

pub fn validate_panel(panel: &Panel) -> Result<()> {
    validate_layout(&panel.layout)?;
    if let Some(decimals) = panel.display.decimals
        && decimals > 10
    {
        return Err(Error::Invalid("decimals must be between 0 and 10".into()));
    }
    if let Some(stat) = &panel.display.stat {
        stat.validate(panel)?;
    }
    match &panel.source {
        PanelSource::KvStore { selections } => return kv::validate(panel, selections),
        PanelSource::InternalTable { .. } => {}
        PanelSource::Database {
            schema,
            table,
            time_zone,
            ..
        } => {
            if table.trim().is_empty() {
                return Err(Error::Invalid("select a database table".into()));
            }
            if schema.len() > 256 || table.len() > 256 {
                return Err(Error::Invalid("invalid schema or table name".into()));
            }
            if let Some(tz) = time_zone.as_deref()
                && !tz.trim().is_empty()
            {
                parse_timezone(Some(tz))?;
            }
        }
    }

    let q = &panel.query;
    if q.measures.len() > MAX_MEASURES {
        return Err(Error::Limit(format!(
            "at most {MAX_MEASURES} measures are allowed per panel"
        )));
    }
    if q.json_columns.len() > 16 {
        return Err(Error::Limit(
            "at most 16 extracted JSON columns are allowed per panel".into(),
        ));
    }
    for (idx, jc) in q.json_columns.iter().enumerate() {
        if jc.column.trim().is_empty() {
            return Err(Error::Invalid(format!(
                "JSON column {}: select a source column",
                idx + 1
            )));
        }
        parse_json_path(&jc.path)
            .map_err(|e| Error::Invalid(format!("JSON column {}: {e}", idx + 1)))?;
    }
    for (idx, dim) in q.dimensions.iter().enumerate() {
        expression::check_dimension(dim, panel.source.is_database())
            .map_err(|e| Error::Invalid(format!("group {}: {e}", idx + 1)))?;
        if let Some(path) = dim.json_path.as_deref().filter(|s| !s.trim().is_empty()) {
            parse_json_path(path)
                .map_err(|e| Error::Invalid(format!("dimension {}: {e}", idx + 1)))?;
        }
    }
    for (idx, measure) in q.measures.iter().enumerate() {
        if measure.op == MeasureOp::Last {
            if !matches!(panel.chart, ChartConfig::Stat) || !q.is_last() {
                return Err(Error::Invalid("Last value requires Single value".into()));
            }
            if q.sort.len() > 2
                || q.sort.iter().any(|s| {
                    s.field.trim().is_empty()
                        || s.field.len() > 256
                        || s.direction != SortDirection::Desc
                })
                || (q.sort.len() == 2 && q.sort[0].field == q.sort[1].field)
            {
                return Err(Error::Invalid(
                    "Last value uses a descending order column and an optional distinct tie-breaker".into(),
                ));
            }
            if panel.source.is_database() && q.last_order().next().is_none() {
                return Err(Error::Invalid(
                    "Choose an order column or time column for Last value".into(),
                ));
            }
        }
        if let Some(path) = measure
            .json_path
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            parse_json_path(path)
                .map_err(|e| Error::Invalid(format!("measure {}: {e}", idx + 1)))?;
        }
        if measure.op.needs_column()
            && measure
                .column
                .as_deref()
                .map(str::trim)
                .is_none_or(str::is_empty)
        {
            return Err(Error::Invalid(format!(
                "measure {}: select a column for {}",
                idx + 1,
                measure.op.as_str()
            )));
        }
    }
    if q.split_by.is_some() && q.measures.len() != 1 {
        return Err(Error::Invalid(
            "splitting into series requires exactly one measure".into(),
        ));
    }
    if let Some(filters) = &q.filters {
        validate_filters(filters)?;
    }
    if q.sort.len() > 3 {
        return Err(Error::Limit("at most 3 sort rules are allowed".into()));
    }

    match &panel.chart {
        ChartConfig::Bar { .. } => {
            if q.dimensions.len() != 1 {
                return Err(Error::Invalid(
                    "bar charts require one category or time bucket dimension".into(),
                ));
            }
            if q.measures.is_empty() {
                return Err(Error::Invalid("bar charts require 1 to 5 measures".into()));
            }
        }
        ChartConfig::Stat | ChartConfig::Gauge { .. } => {
            if let ChartConfig::Gauge { min, max } = panel.chart
                && (!min.is_finite() || !max.is_finite() || min >= max || !(max - min).is_finite())
            {
                return Err(Error::Invalid(
                    "gauge minimum must be below its maximum with a finite range".into(),
                ));
            }
            if q.measures.len() != 1
                || !q.dimensions.is_empty()
                || q.split_by.is_some()
                || !q.columns.is_empty()
                || !q.json_columns.is_empty()
                || (!q.sort.is_empty() && !q.is_last())
            {
                return Err(Error::Invalid("single values and gauges require one measure without grouping, split or row columns; only Last value supports sorting".into()));
            }
        }
        ChartConfig::Funnel
        | ChartConfig::Tree
        | ChartConfig::Treemap
        | ChartConfig::Parallel
        | ChartConfig::Radar => {
            let hierarchy = matches!(panel.chart, ChartConfig::Tree | ChartConfig::Treemap);
            if !q.sort.is_empty() {
                return Err(Error::Invalid(
                    "this chart ranks groups by the first measure; remove custom sorting".into(),
                ));
            }
            if !(1..=if hierarchy { 3 } else { 1 }).contains(&q.dimensions.len())
                || q.dimensions.iter().any(|d| match d.kind {
                    DimensionKind::Category => d.column.trim().is_empty(),
                    DimensionKind::TimeBucket => true,
                    DimensionKind::Expression => false,
                })
                || q.split_by.is_some()
                || !q.columns.is_empty()
                || !q.json_columns.is_empty()
            {
                return Err(Error::Invalid(
                    if hierarchy {
                        "select one to three category levels without a split or row columns"
                    } else {
                        "select one category without a split or row columns"
                    }
                    .into(),
                ));
            }
            match panel.chart {
                ChartConfig::Parallel if q.measures.len() < 2 => {
                    return Err(Error::Invalid(
                        "parallel charts require 2 to 5 measures".into(),
                    ));
                }
                ChartConfig::Radar if q.measures.len() < 3 => {
                    return Err(Error::Invalid(
                        "radar charts require 3 to 5 measures".into(),
                    ));
                }
                ChartConfig::Funnel | ChartConfig::Tree | ChartConfig::Treemap
                    if q.measures.len() != 1 =>
                {
                    return Err(Error::Invalid(
                        "funnel, tree and treemap charts require one measure".into(),
                    ));
                }
                _ => {}
            }
        }
        ChartConfig::Line { .. } | ChartConfig::Area { .. } => {
            if q.dimensions.len() != 1 || q.dimensions[0].kind != DimensionKind::TimeBucket {
                return Err(Error::Invalid(
                    "line and area charts require one time bucket dimension".into(),
                ));
            }
            if q.measures.is_empty() {
                return Err(Error::Invalid(
                    "line and area charts require 1 to 5 measures".into(),
                ));
            }
        }
        ChartConfig::Pie { .. } => {
            if q.dimensions.len() != 1 || q.dimensions[0].kind == DimensionKind::TimeBucket {
                return Err(Error::Invalid(
                    "pie charts require one category dimension".into(),
                ));
            }
            if q.measures.len() != 1 || q.split_by.is_some() {
                return Err(Error::Invalid(
                    "pie charts require exactly one measure and no split column".into(),
                ));
            }
        }
        ChartConfig::Table { page_size } => {
            if !(1..=MAX_TABLE_PAGE_SIZE).contains(page_size) {
                return Err(Error::Invalid(format!(
                    "table page size must be between 1 and {MAX_TABLE_PAGE_SIZE}"
                )));
            }
            if q.split_by.is_some() {
                return Err(Error::Invalid(
                    "table panels do not use a split column".into(),
                ));
            }
            if q.measures.is_empty() {
                if q.columns.is_empty() && q.json_columns.is_empty() {
                    return Err(Error::Invalid(
                        "select at least one column or measure for the table".into(),
                    ));
                }
                if !q.dimensions.is_empty() {
                    return Err(Error::Invalid("add a measure when grouping a table".into()));
                }
            } else if q.dimensions.len() > 3 {
                return Err(Error::Limit(
                    "grouped tables allow at most 3 grouping dimensions".into(),
                ));
            }
        }
    }
    Ok(())
}

pub fn validate_filters(root: &FilterGroup) -> Result<()> {
    let encoded = serde_json::to_vec(root)
        .map_err(|_| Error::Invalid("filters cannot be encoded as JSON".into()))?;
    if encoded.len() > MAX_FILTER_BYTES {
        return Err(Error::Limit("filters allow at most 64 KiB".into()));
    }
    let mut groups = 0usize;
    let mut clauses = 0usize;
    validate_group(root, 1, &mut groups, &mut clauses)
}

fn validate_group(
    group: &FilterGroup,
    depth: usize,
    groups: &mut usize,
    clauses: &mut usize,
) -> Result<()> {
    *groups += 1;
    if depth > MAX_FILTER_DEPTH || *groups > MAX_FILTER_GROUPS {
        return Err(Error::Limit(format!(
            "use at most {MAX_FILTER_GROUPS} filter groups and {MAX_FILTER_DEPTH} nesting levels"
        )));
    }
    if group.children.is_empty() {
        return Err(Error::Invalid(
            "add a condition or remove the empty filter group".into(),
        ));
    }
    for child in &group.children {
        match child {
            FilterClause::Group(nested) => validate_group(nested, depth + 1, groups, clauses)?,
            FilterClause::Condition(cond) => {
                *clauses += 1;
                if *clauses > MAX_FILTER_CLAUSES {
                    return Err(Error::Limit(format!(
                        "at most {MAX_FILTER_CLAUSES} filter conditions are allowed"
                    )));
                }
                if cond.column.trim().is_empty() {
                    return Err(Error::Invalid("filter condition requires a column".into()));
                }
                if cond.operator.trim().is_empty() {
                    return Err(Error::Invalid(
                        "filter condition requires an operator".into(),
                    ));
                }
            }
        }
    }
    Ok(())
}

pub fn referenced_credentials(def: &DashboardDefinition) -> BTreeSet<Uuid> {
    def.panels
        .iter()
        .filter_map(DashboardPanel::data)
        .filter_map(|p| p.source.credential_id())
        .collect()
}

pub fn check_result_budget(row_count: usize, col_count: usize, encoded_bytes: usize) -> Result<()> {
    if row_count.saturating_mul(col_count.max(1)) > MAX_RESULT_POINTS {
        return Err(Error::Limit(format!(
            "result exceeds {MAX_RESULT_POINTS} data points; narrow the time range or choose a coarser bucket"
        )));
    }
    if encoded_bytes > MAX_RESULT_BYTES {
        return Err(Error::Limit(
            "result exceeds the 1 MiB response limit; narrow the time range or reduce categories"
                .into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_panel(
        chart: ChartConfig,
        dimensions: Vec<Dimension>,
        measures: Vec<Measure>,
    ) -> Panel {
        Panel {
            layout: PanelLayout {
                id: Uuid::new_v4(),
                title: "Orders".into(),
                description: String::new(),
                width: 6,
                height: PanelHeight::Medium,
                height_px: None,
                hide_header: false,
                row_id: None,
            },
            source: PanelSource::InternalTable {
                table_id: Uuid::new_v4(),
            },
            chart,
            query: PanelQuery {
                dimensions,
                measures,
                ..PanelQuery::default()
            },
            display: DisplayOptions::default(),
        }
    }

    #[test]
    fn compact_layout_is_shared_by_data_and_text_panels_in_v5() {
        for content in [
            serde_json::json!({"kind":"rich_text","text":"Hello"}),
            serde_json::json!({
                "source":{"kind":"internal_table","table_id":Uuid::new_v4()},
                "chart":{"kind":"stat"},"query":{"measures":[{"op":"count_rows"}]}
            }),
        ] {
            let mut panel = content;
            panel["id"] = serde_json::json!(Uuid::new_v4());
            panel["title"] = serde_json::json!("Orders");
            for (field, setting) in [
                ("hide_header", serde_json::json!(true)),
                ("row_id", serde_json::json!(Uuid::new_v4())),
            ] {
                panel[field] = setting.clone();
                let mut def: DashboardDefinition = serde_json::from_value(serde_json::json!({
                    "version":4, "panels":[panel]
                }))
                .unwrap();
                assert!(validate_dashboard(&def).is_err());
                def.version = 5;
                validate_dashboard(&def).unwrap();
                assert_eq!(
                    serde_json::to_value(&def).unwrap()["panels"][0][field],
                    setting
                );
                panel.as_object_mut().unwrap().remove(field);
            }
            panel["own_row"] = serde_json::json!(true);
            let legacy: DashboardPanel = serde_json::from_value(panel.clone()).unwrap();
            assert_eq!(legacy.layout().row_id, Some(legacy.layout().id));
            panel.as_object_mut().unwrap().remove("own_row");
            for (width, height, px, valid) in [
                (1, "medium", 180, true),
                (2, "small", 1000, true),
                (3, "compact", 200, true),
                (6, "small", 80, true),
                (0, "compact", 80, false),
                (5, "medium", 180, false),
                (12, "small", 79, false),
                (1, "large", 1001, false),
            ] {
                panel["width"] = serde_json::json!(width);
                panel["height"] = serde_json::json!(height);
                panel["height_px"] = serde_json::json!(px);
                let mut def: DashboardDefinition = serde_json::from_value(serde_json::json!({
                    "version":4, "panels":[panel]
                }))
                .unwrap();
                assert!(validate_dashboard(&def).is_err());
                def.version = 5;
                assert_eq!(validate_dashboard(&def).is_ok(), valid, "{panel}");
            }
        }
    }

    #[test]
    fn last_value_requires_v5_and_unambiguous_order_settings() {
        let mut panel = sample_panel(ChartConfig::Stat, vec![], vec![]);
        panel.query = serde_json::from_value(serde_json::json!({
            "measures":[{"op":"last","column":"status"}]
        }))
        .unwrap();
        let mut def = DashboardDefinition {
            version: 4,
            default_range: TimeRange::Last7d,
            time_zone: None,
            panels: vec![panel.clone().into()],
        };
        assert!(validate_dashboard(&def).is_err());
        def.version = 5;
        validate_dashboard(&def).unwrap();
        panel.source = PanelSource::Database {
            credential_id: Uuid::new_v4(),
            schema: "".into(),
            table: "events".into(),
            time_zone: None,
        };
        assert!(validate_panel(&panel).is_err());
        panel.query.time_column = Some("created".into());
        validate_panel(&panel).unwrap();
        assert_eq!(panel.query.last_order().collect::<Vec<_>>(), ["created"]);
        panel.query.sort = serde_json::from_value(serde_json::json!([
            {"field":"created"}, {"field":"id"}
        ]))
        .unwrap();
        validate_panel(&panel).unwrap();
        panel.query.sort[1].direction = SortDirection::Asc;
        assert!(validate_panel(&panel).is_err());
        panel.query.sort.clear();
        panel.chart = ChartConfig::Gauge { min: 0., max: 1. };
        assert!(validate_panel(&panel).is_err());
    }

    #[test]
    fn expressions_need_version_three_and_mapped_columns() {
        let id = Uuid::new_v4().to_string();
        let dimension: Dimension = serde_json::from_value(serde_json::json!({
            "kind": "expression",
            "expression": "{{ $json.created_at.formatDate(\"%H\") }}",
            "columns": {"created_at": id},
        }))
        .unwrap();
        let count = Measure {
            op: MeasureOp::CountRows,
            column: None,
            json_path: None,
            label: None,
        };
        let bar = ChartConfig::Bar {
            horizontal: false,
            mode: BarMode::Grouped,
        };
        let mut def = DashboardDefinition {
            version: 3,
            default_range: TimeRange::Last7d,
            time_zone: None,
            panels: vec![sample_panel(bar, vec![dimension.clone()], vec![count.clone()]).into()],
        };
        validate_dashboard(&def).unwrap();
        let saved = serde_json::to_value(&def).unwrap();
        assert_eq!(
            serde_json::from_value::<DashboardDefinition>(saved).unwrap(),
            def
        );
        for version in [1, 2] {
            def.version = version;
            let error = validate_dashboard(&def).unwrap_err().to_string();
            assert!(error.contains("version 3"), "{error}");
        }
        let mut unmapped = dimension.clone();
        unmapped.columns.clear();
        let panel = sample_panel(
            ChartConfig::Pie { donut: true },
            vec![unmapped],
            vec![count.clone()],
        );
        assert!(
            validate_panel(&panel)
                .unwrap_err()
                .to_string()
                .contains("map")
        );
        let line = ChartConfig::Line {
            show_points: true,
            connect_gaps: false,
        };
        assert!(validate_panel(&sample_panel(line, vec![dimension], vec![count])).is_err());
    }

    #[test]
    fn row_table_order_interleaves_json_columns() {
        let jc = |pos| JsonColumnSpec {
            column: "data".into(),
            path: "a".into(),
            label: None,
            position: pos,
        };
        assert_eq!(
            row_table_order(2, &[jc(None), jc(None)]),
            vec![
                RowTableColumnRef::Regular(0),
                RowTableColumnRef::Regular(1),
                RowTableColumnRef::Json(0),
                RowTableColumnRef::Json(1),
            ]
        );
        assert_eq!(
            row_table_order(2, &[jc(Some(2)), jc(Some(0))]),
            vec![
                RowTableColumnRef::Json(1),
                RowTableColumnRef::Regular(0),
                RowTableColumnRef::Json(0),
                RowTableColumnRef::Regular(1),
            ]
        );
        assert_eq!(
            row_table_order(0, &[jc(Some(10)), jc(Some(0))]),
            vec![RowTableColumnRef::Json(1), RowTableColumnRef::Json(0)]
        );
    }

    #[test]
    fn new_panels_require_v2_and_valid_shapes() {
        let count = Measure {
            op: MeasureOp::CountRows,
            column: None,
            json_path: None,
            label: None,
        };
        let mut stat = sample_panel(ChartConfig::Stat, vec![], vec![count.clone()]);
        let mut area = sample_panel(
            ChartConfig::Area {
                show_points: true,
                connect_gaps: false,
            },
            vec![],
            vec![count.clone()],
        );
        assert!(validate_panel(&area).is_err());
        area.query.dimensions.push(Dimension {
            column: "time".into(),
            kind: DimensionKind::TimeBucket,
            json_path: None,
            ..Default::default()
        });
        let mut def = DashboardDefinition {
            panels: vec![stat.clone().into(), area.into()],
            ..Default::default()
        };
        assert!(validate_dashboard(&def).is_err());
        def.version = 2;
        validate_dashboard(&def).unwrap();
        let encoded = serde_json::to_value(&def).unwrap();
        assert_eq!(encoded["panels"][0]["chart"]["kind"], "stat");
        assert_eq!(
            serde_json::from_value::<DashboardDefinition>(encoded).unwrap(),
            def
        );
        stat.query.measures.push(count);
        assert!(validate_panel(&stat).is_err());
        stat.query.measures.pop();
        stat.query.columns.push("id".into());
        assert!(validate_panel(&stat).is_err());
    }

    #[test]
    fn ranked_groups_keep_paths_stable_across_the_limit() {
        let mut rows = vec![
            vec![
                serde_json::json!("UK"),
                serde_json::json!("B"),
                serde_json::json!("1"),
            ],
            vec![
                serde_json::json!("UK"),
                serde_json::json!("A"),
                serde_json::json!("1"),
            ],
            vec![
                serde_json::json!("DE"),
                serde_json::json!("C"),
                serde_json::json!("10"),
            ],
        ];
        assert_eq!(
            rank_groups(&mut rows, 2, 2).as_deref(),
            Some("Showing 2 of 3 groups.")
        );
        assert_eq!(
            serde_json::json!(rows),
            serde_json::json!([["DE", "C", "10"], ["UK", "A", "1"]])
        );
    }

    #[test]
    fn ranked_groups_compare_large_decimal_strings_before_category_names() {
        let mut rows = vec![
            vec![Value::from("a"), Value::from("9007199254740992.01")],
            vec![Value::from("b"), Value::from("9007199254740992.02")],
            vec![Value::from("c"), Value::from("-9007199254740992.02")],
            vec![Value::from("d"), Value::from("-9007199254740992.01")],
        ];
        assert!(rank_groups(&mut rows, 1, 4).is_none());
        assert_eq!(
            rows.iter()
                .map(|r| r[0].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["b", "a", "d", "c"]
        );
    }

    #[test]
    fn grouped_charts_validate_their_axes_and_gauge_scale() {
        let count = Measure {
            op: MeasureOp::CountRows,
            column: None,
            label: None,
            json_path: None,
        };
        let category = Dimension {
            column: "status".into(),
            kind: DimensionKind::Category,
            json_path: None,
            ..Default::default()
        };
        for (kind, levels, measures) in [
            ("gauge", 0, 1),
            ("funnel", 1, 1),
            ("tree", 3, 1),
            ("treemap", 2, 1),
            ("parallel", 1, 2),
            ("radar", 1, 3),
        ] {
            let chart = serde_json::from_value(serde_json::json!({"kind":kind})).unwrap();
            let mut panel = sample_panel(
                chart,
                vec![category.clone(); levels],
                vec![count.clone(); measures],
            );
            let mut def = DashboardDefinition {
                panels: vec![panel.clone().into()],
                ..Default::default()
            };
            assert!(validate_dashboard(&def).is_err());
            def.version = 2;
            validate_dashboard(&def).unwrap();
            assert_eq!(
                serde_json::from_str::<DashboardDefinition>(&serde_json::to_string(&def).unwrap())
                    .unwrap(),
                def
            );
            panel.query.measures.pop();
            assert!(validate_panel(&panel).is_err());
            panel.query.measures.push(count.clone());
            panel.query.dimensions.push(Dimension {
                kind: DimensionKind::TimeBucket,
                ..category.clone()
            });
            assert!(validate_panel(&panel).is_err());
        }
        let gauge = sample_panel(
            ChartConfig::Gauge { min: 1.0, max: 1.0 },
            vec![],
            vec![count],
        );
        assert!(validate_panel(&gauge).is_err());
        assert_eq!(ChartConfig::Radar.group_limit(), Some(10));
        assert_eq!(ChartConfig::Treemap.group_limit(), Some(50));
    }

    #[test]
    fn rejects_unknown_definition_version() {
        let def = DashboardDefinition {
            version: DEFINITION_VERSION + 1,
            ..DashboardDefinition::default()
        };
        assert!(validate_dashboard(&def).is_err());
    }

    #[test]
    fn validates_chart_requirements_and_panel_limits() {
        let bar = sample_panel(
            ChartConfig::Bar {
                horizontal: false,
                mode: BarMode::Grouped,
            },
            vec![Dimension {
                column: Uuid::new_v4().to_string(),
                kind: DimensionKind::Category,
                json_path: None,
                ..Default::default()
            }],
            vec![Measure {
                op: MeasureOp::CountRows,
                column: None,
                json_path: None,
                label: None,
            }],
        );
        assert!(validate_panel(&bar).is_ok());

        let bad_line = sample_panel(
            ChartConfig::Line {
                show_points: true,
                connect_gaps: false,
            },
            vec![Dimension {
                column: Uuid::new_v4().to_string(),
                kind: DimensionKind::Category,
                json_path: None,
                ..Default::default()
            }],
            vec![Measure {
                op: MeasureOp::CountRows,
                column: None,
                json_path: None,
                label: None,
            }],
        );
        assert!(validate_panel(&bad_line).is_err());

        let bad_pie = sample_panel(
            ChartConfig::Pie { donut: true },
            vec![Dimension {
                column: Uuid::new_v4().to_string(),
                kind: DimensionKind::Category,
                json_path: None,
                ..Default::default()
            }],
            vec![
                Measure {
                    op: MeasureOp::CountRows,
                    column: None,
                    json_path: None,
                    label: None,
                },
                Measure {
                    op: MeasureOp::Sum,
                    column: Some("amount".into()),
                    json_path: None,
                    label: None,
                },
            ],
        );
        assert!(validate_panel(&bad_pie).is_err());

        let mut def = DashboardDefinition::default();
        for i in 0..=MAX_PANELS_PER_DASHBOARD {
            let mut p = bar.clone();
            p.layout.id = Uuid::new_v4();
            p.layout.title = format!("Panel {i}");
            def.panels.push(p.into());
        }
        assert!(validate_dashboard(&def).is_err());
    }

    #[test]
    fn rich_text_round_trip_limits_and_version() {
        let text = format!("  {}  ", "é".repeat((MAX_RICH_TEXT_BYTES - 4) / 2));
        let saved = serde_json::json!({"version":4,"panels":[{
            "id":Uuid::new_v4(),"title":"Orders","kind":"rich_text","text":text,
            "width":12,"height":"small","height_px":200
        }]});
        let mut def: DashboardDefinition = serde_json::from_value(saved).unwrap();
        validate_dashboard(&def).unwrap();
        assert!(referenced_credentials(&def).is_empty());
        assert!(!def.has_database_panels());
        let wire = serde_json::to_value(&def).unwrap();
        assert_eq!(wire["panels"][0]["kind"], "rich_text");
        assert_eq!(wire["panels"][0]["text"], text);
        assert_eq!(
            serde_json::from_value::<DashboardDefinition>(wire).unwrap(),
            def
        );
        for version in 1..4 {
            def.version = version;
            assert!(validate_dashboard(&def).is_err());
        }
        def.version = 4;
        def.panels.push(def.panels[0].clone());
        assert!(validate_dashboard(&def).is_err());
        def.panels.pop();
        for invalid in [format!("{text}!"), " \n\t".into(), String::new()] {
            let DashboardPanel::RichText { text, .. } = &mut def.panels[0] else {
                panic!()
            };
            *text = invalid;
            assert!(validate_dashboard(&def).is_err());
        }
    }

    #[test]
    fn rejects_ambiguous_panel_definitions() {
        let mut data =
            serde_json::to_value(sample_panel(ChartConfig::Stat, vec![], vec![])).unwrap();
        assert!(data.get("kind").is_none());
        for key in ["kind", "text"] {
            data[key] = Value::Null;
            assert!(serde_json::from_value::<DashboardPanel>(data.clone()).is_err());
            data.as_object_mut().unwrap().remove(key);
        }
        data["kind"] = "unknown".into();
        assert!(serde_json::from_value::<DashboardPanel>(data).is_err());
        let mut panel = serde_json::json!({"id":Uuid::new_v4(),"title":"Text","kind":"rich_text"});
        assert!(serde_json::from_value::<DashboardPanel>(panel.clone()).is_err());
        panel["text"] = "body".into();
        for key in ["source", "chart", "query", "display"] {
            let mut mixed = panel.clone();
            mixed[key] = Value::Null;
            assert!(serde_json::from_value::<DashboardPanel>(mixed).is_err());
        }
    }

    #[test]
    fn tracks_referenced_credentials() {
        let cred = Uuid::new_v4();
        let def = DashboardDefinition {
            version: 1,
            default_range: TimeRange::Last7d,
            time_zone: None,
            panels: vec![
                Panel {
                    layout: PanelLayout {
                        id: Uuid::new_v4(),
                        title: "DB".into(),
                        description: String::new(),
                        width: 6,
                        height: PanelHeight::Medium,
                        height_px: None,
                        hide_header: false,
                        row_id: None,
                    },
                    source: PanelSource::Database {
                        credential_id: cred,
                        schema: "public".into(),
                        table: "orders".into(),
                        time_zone: None,
                    },
                    chart: ChartConfig::Table { page_size: 25 },
                    query: PanelQuery {
                        columns: vec!["id".into()],
                        ..PanelQuery::default()
                    },
                    display: DisplayOptions::default(),
                }
                .into(),
            ],
        };
        assert_eq!(referenced_credentials(&def), [cred].into_iter().collect());
    }
}
