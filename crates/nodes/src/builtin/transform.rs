use std::collections::HashSet;

use async_trait::async_trait;
use chrono::{Datelike, Timelike};
use chrono_tz::Tz;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use wormation_engine::state::DedupPolicy;
use wormation_expr::{compare, date, format_date, render, render_string, shift_days};

use super::descriptor;
use crate::util::{config, schema, set_path};
use crate::{
    DedupBatch, MAIN, Node, NodeContext, NodeDescriptor, NodeError, NodeResult, PortItems,
};

pub struct SplitOut(pub u32);
pub struct Aggregate;
pub struct Sort;
pub struct Limit;
pub struct Deduplicate;
pub struct DateTime;

const MAX_SPLIT_OUTPUT_BYTES: usize = 16 * 1024 * 1024;

pub(super) fn field<'a>(item: &'a Value, path: &str) -> &'a Value {
    if path.is_empty() {
        return item;
    }
    path.split('.')
        .try_fold(item, |item, part| match item {
            Value::Array(values) => values.get(part.parse::<usize>().ok()?),
            value => value.get(part),
        })
        .unwrap_or(&Value::Null)
}

fn remove_field(object: &mut Map<String, Value>, path: &str) {
    if let Some((head, tail)) = path.split_once('.') {
        if let Some(Value::Object(child)) = object.get_mut(head) {
            remove_field(child, tail);
        }
    } else {
        object.remove(path);
    }
}

fn text(name: &str, label: &str, default: &str) -> Value {
    schema::with(
        schema::field(name, label, "string"),
        "default",
        json!(default),
    )
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct SplitConfig {
    field: String,
    output_field: String,
    keep_other_fields: bool,
}

/// Options added in v2. v1 ignores them.
#[derive(Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct SplitEntries {
    mode: SplitMode,
    key_field: String,
}

impl Default for SplitEntries {
    fn default() -> Self {
        Self {
            mode: SplitMode::Array,
            key_field: "key".into(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
enum SplitMode {
    Array,
    Object,
}

fn segments(path: &str) -> Vec<&str> {
    path.split('.').filter(|part| !part.is_empty()).collect()
}

impl SplitConfig {
    /// Where to put each value. `None` makes the value the item itself.
    fn output(&self, mode: SplitMode) -> Option<&str> {
        let source = self.field.trim();
        match self.output_field.trim() {
            "" if mode == SplitMode::Array => Some(source),
            "" if self.keep_other_fields && !source.is_empty() => Some(source),
            "" => None,
            output => Some(output),
        }
    }

    fn check_key(&self, entries: &SplitEntries) -> Result<(), String> {
        let name = entries.key_field.trim();
        if entries.mode == SplitMode::Array || name.is_empty() {
            return Ok(());
        }
        let key = segments(name);
        if key.is_empty() {
            return Err(format!("`{name}` is not a valid key field"));
        }
        if let Some(output) = self.output(entries.mode) {
            let output = segments(output);
            if key.iter().zip(&output).all(|(key, output)| key == output) {
                return Err(format!(
                    "key field `{name}` overlaps the output field; choose another name"
                ));
            }
        }
        Ok(())
    }
}

/// Writes the entry's key without replacing data.
fn set_key(item: &mut Map<String, Value>, path: &str, key: &str) -> Result<(), String> {
    let mut current = Some(&*item);
    let mut parts = segments(path).into_iter().peekable();
    while let Some(part) = parts.next() {
        match current.and_then(|object| object.get(part)) {
            None => break,
            Some(Value::Object(child)) if parts.peek().is_some() => current = Some(child),
            Some(_) => {
                return Err(format!(
                    "entry `{key}` already has a value at `{path}`; choose another key field"
                ));
            }
        }
    }
    set_path(item, path, key.into());
    Ok(())
}

impl SplitOut {
    fn entries(&self, value: &Value) -> Result<SplitEntries, NodeError> {
        if self.0 == 1 {
            Ok(SplitEntries::default())
        } else {
            config(value)
        }
    }

    fn type_error(&self, mode: SplitMode, source: &str, value: &Value) -> String {
        let name = if source.is_empty() {
            "the item".into()
        } else {
            format!("`{source}`")
        };
        match (mode, value) {
            (SplitMode::Array, Value::Object(_)) if self.0 > 1 => {
                format!("{name} is an object, not an array; set Split to Object entries")
            }
            (SplitMode::Array, _) => format!("{name} is not an array"),
            (SplitMode::Object, Value::Array(_)) => {
                format!("{name} is an array, not an object; set Split to Array items")
            }
            (SplitMode::Object, _) => format!("{name} is not an object"),
        }
    }
}

#[async_trait]
impl Node for SplitOut {
    fn descriptor(&self) -> NodeDescriptor {
        let field = |label| schema::with(text("field", label, ""), "mapArrayPath", json!(true));
        let keep = schema::field("keepOtherFields", "Keep other fields", "boolean");
        let (description, fields) = if self.0 == 1 {
            (
                "Turn the values of an array field into separate items.",
                vec![
                    field("Array field"),
                    text(
                        "outputField",
                        "Output field (defaults to the array field)",
                        "",
                    ),
                    keep,
                ],
            )
        } else {
            (
                "Turn the items of an array or the entries of an object into separate items.",
                vec![
                    // The other fields depend on the mode, so it stays static.
                    schema::with(
                        schema::select(
                            "mode",
                            "Split",
                            &[("array", "Array items"), ("object", "Object entries")],
                            "array",
                        ),
                        "runtimeExpression",
                        json!(false),
                    ),
                    schema::with(field("Field"), "mapObjectPath", json!({"mode": ["object"]})),
                    schema::with(
                        schema::show_if(text("keyField", "Key field", "key"), "mode", &["object"]),
                        "description",
                        json!("Receives the key of each entry. Leave empty to omit it."),
                    ),
                    schema::with(
                        text("outputField", "Output field", ""),
                        "description",
                        json!(
                            "Leave empty to use the source field for array items, or to make each object entry its own item. Entries that are not objects then go to a field named value."
                        ),
                    ),
                    keep,
                ],
            )
        };
        descriptor(
            "core.splitOut",
            "Split Out",
            "Data",
            description,
            "ungroup",
            schema::form(fields),
        )
    }

    fn check_config(&self, value: &Value) -> Result<(), String> {
        if self.0 == 1 {
            return Ok(());
        }
        let cfg: SplitConfig = config(value).map_err(|error| error.to_string())?;
        let entries = self.entries(value).map_err(|error| error.to_string())?;
        cfg.check_key(&entries)
    }

    fn check_editor_config(&self, value: &Value) -> Result<(), String> {
        if self.0 > 1
            && value["mode"] != "object"
            && value["$expressions"]["field"].is_null()
            && value["field"]
                .as_str()
                .unwrap_or_default()
                .trim()
                .is_empty()
        {
            return Err("Select an array field.".into());
        }
        Ok(())
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let cfg: SplitConfig = config(ctx.config)?;
        let entries = self.entries(ctx.config)?;
        let mode = entries.mode;
        let source = cfg.field.trim();
        if source.is_empty() && mode == SplitMode::Array {
            return Err(NodeError::Config("select an array field".into()));
        }
        cfg.check_key(&entries).map_err(NodeError::Config)?;
        let output = cfg.output(mode);
        let key_field = entries.key_field.trim();
        let mut items = Vec::new();
        let mut errors = Vec::new();
        let mut bytes = 0usize;
        let mut sources = ctx.output_sources();
        for (index, item) in ctx.take_main().into_iter().enumerate() {
            let selected = field(&item, source);
            let values: Vec<(Option<&str>, &Value)> = match (mode, selected) {
                (SplitMode::Array, Value::Array(values)) => {
                    values.iter().map(|value| (None, value)).collect()
                }
                (SplitMode::Object, Value::Object(values)) => values
                    .iter()
                    .map(|(key, value)| (Some(key.as_str()), value))
                    .collect(),
                _ => {
                    let error = self.type_error(mode, source, selected);
                    ctx.item_error(&mut errors, index, &item, error)?;
                    continue;
                }
            };
            if items.len().saturating_add(values.len()) > 100_000 {
                return Err(NodeError::Execution(
                    "Split Out is limited to 100,000 output items".into(),
                ));
            }
            let mut other = if cfg.keep_other_fields && !source.is_empty() {
                item.as_object().cloned().unwrap_or_default()
            } else {
                Map::new()
            };
            remove_field(&mut other, source);
            // An invalid entry rejects its whole input item, without partial output.
            let (start, start_bytes) = (items.len(), bytes);
            let mut failed = None;
            for (key, value) in values {
                let mut result = match (output, value) {
                    (None, Value::Object(value)) => value.clone(),
                    (output, value) => {
                        let mut result = other.clone();
                        set_path(&mut result, output.unwrap_or("value"), value.clone());
                        result
                    }
                };
                if let Some(key) = key.filter(|_| !key_field.is_empty())
                    && let Err(error) = set_key(&mut result, key_field, key)
                {
                    failed = Some(error);
                    break;
                }
                let result = Value::Object(result);
                bytes += result.to_string().len();
                if bytes > MAX_SPLIT_OUTPUT_BYTES {
                    return Err(NodeError::Execution(
                        "Split Out output exceeds 16 MiB".into(),
                    ));
                }
                items.push(result);
            }
            if let Some(error) = failed {
                items.truncate(start);
                bytes = start_bytes;
                ctx.item_error(&mut errors, index, &item, error)?;
                continue;
            }
            for _ in start..items.len() {
                sources.record(MAIN, (0, index), None);
            }
        }
        ctx.record_sources(sources);
        Ok(NodeResult::with_errors(
            PortItems::from([(MAIN.into(), items)]),
            errors,
        ))
    }
}

#[derive(Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct AggregateConfig {
    output_field: String,
}

impl Default for AggregateConfig {
    fn default() -> Self {
        Self {
            output_field: "items".into(),
        }
    }
}

#[async_trait]
impl Node for Aggregate {
    fn descriptor(&self) -> NodeDescriptor {
        descriptor(
            "core.aggregate",
            "Aggregate",
            "Data",
            "Collect the input items into an array in one item.",
            "layers",
            schema::form(vec![text("outputField", "Output field", "items")]),
        )
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let cfg: AggregateConfig = config(ctx.config)?;
        if cfg.output_field.trim().is_empty() {
            return Err(NodeError::Config("set an output field".into()));
        }
        let mut value = Map::new();
        set_path(
            &mut value,
            cfg.output_field.trim(),
            Value::Array(ctx.take_main()),
        );
        Ok(NodeResult::main(vec![Value::Object(value)]))
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct SortConfig {
    field: String,
    descending: bool,
}

#[async_trait]
impl Node for Sort {
    fn descriptor(&self) -> NodeDescriptor {
        descriptor(
            "core.sort",
            "Sort",
            "Data",
            "Sort items by a field, keeping ties in input order.",
            "arrow-down-wide-narrow",
            schema::form(vec![
                text("field", "Sort field", ""),
                schema::field("descending", "Descending", "boolean"),
            ]),
        )
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let cfg: SortConfig = config(ctx.config)?;
        let mut items = ctx.take_main();
        let compare_items = |a: &Value, b: &Value| {
            let order = compare(field(a, cfg.field.trim()), field(b, cfg.field.trim()));
            if cfg.descending {
                order.reverse()
            } else {
                order
            }
        };
        let mut sources = ctx.output_sources();
        if sources.track() {
            let mut indexed: Vec<_> = items.into_iter().enumerate().collect();
            indexed.sort_by(|(_, a), (_, b)| compare_items(a, b));
            items = indexed
                .into_iter()
                .map(|(index, item)| {
                    sources.record(MAIN, (0, index), None);
                    item
                })
                .collect();
            ctx.record_sources(sources);
        } else {
            items.sort_by(compare_items);
        }
        Ok(NodeResult::main(items))
    }
}

#[derive(Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct LimitConfig {
    #[serde(deserialize_with = "limit_count")]
    count: usize,
    keep_last: bool,
}

fn limit_count<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<usize, D::Error> {
    let number = serde_json::Number::deserialize(deserializer)?;
    if let Some(count) = number.as_u64().and_then(|n| usize::try_from(n).ok()) {
        return Ok(count);
    }
    // Numeric fields from Edit Fields can reach a typed expression as 2.0.
    if let Some(n) = number.as_f64()
        && n >= 0.0
        && n.fract() == 0.0
        && n < (usize::MAX as f64 + 1.0)
    {
        return Ok(n as usize);
    }
    Err(serde::de::Error::custom(
        "Maximum items must be a non-negative integer",
    ))
}

impl Default for LimitConfig {
    fn default() -> Self {
        Self {
            count: 10,
            keep_last: false,
        }
    }
}

#[async_trait]
impl Node for Limit {
    fn descriptor(&self) -> NodeDescriptor {
        descriptor(
            "core.limit",
            "Limit",
            "Data",
            "Keep the first or last items up to a maximum count.",
            "list-end",
            schema::form(vec![
                schema::with(
                    schema::field("count", "Maximum items", "number"),
                    "default",
                    json!(10),
                ),
                schema::field("keepLast", "Keep last items", "boolean"),
            ]),
        )
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let cfg: LimitConfig = config(ctx.config)?;
        let mut items = ctx.take_main();
        let start = if cfg.keep_last {
            items.len().saturating_sub(cfg.count)
        } else {
            0
        };
        items.drain(..start);
        items.truncate(cfg.count);
        let mut sources = ctx.output_sources();
        if sources.track() {
            for index in start..start + items.len() {
                sources.record(MAIN, (0, index), None);
            }
            ctx.record_sources(sources);
        }
        Ok(NodeResult::main(items))
    }
}

#[derive(Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct DedupConfig {
    field: String,
    scope: DedupScope,
    key: String,
    ttl_seconds: i32,
    forward_first: bool,
    state_generation: i32,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
enum DedupScope {
    #[default]
    CurrentRun,
    AcrossRuns,
    ValueChanges,
}

impl Default for DedupConfig {
    fn default() -> Self {
        Self {
            field: String::new(),
            scope: DedupScope::CurrentRun,
            key: String::new(),
            ttl_seconds: 3600,
            forward_first: false,
            state_generation: 1,
        }
    }
}

impl DedupConfig {
    fn parse(value: &Value) -> Result<Self, NodeError> {
        let config: Self = config(value)?;
        if !matches!(config.scope, DedupScope::CurrentRun) {
            if config.key.trim().is_empty() {
                return Err(NodeError::Config("provide a key expression".into()));
            }
            if config.state_generation < 1 {
                return Err(NodeError::Config(
                    "state generation must be positive".into(),
                ));
            }
        }
        if matches!(config.scope, DedupScope::AcrossRuns)
            && !(0..=30 * 24 * 3600).contains(&config.ttl_seconds)
        {
            return Err(NodeError::Config(
                "expiry must be 0 (never) or between 1 second and 30 days".into(),
            ));
        }
        Ok(config)
    }
}

#[async_trait]
impl Node for Deduplicate {
    fn descriptor(&self) -> NodeDescriptor {
        descriptor(
            "core.deduplicate",
            "Remove Duplicates",
            "Data",
            "Keep distinct items or forward changes to the previous value across runs.",
            "copy-minus",
            schema::form(vec![
                schema::select(
                    "scope",
                    "Scope",
                    &[
                        ("currentRun", "Current run"),
                        ("acrossRuns", "Across runs"),
                        ("valueChanges", "Only when value changes"),
                    ],
                    "currentRun",
                ),
                schema::show_if(
                    text("field", "Field (blank compares whole items)", ""),
                    "scope",
                    &["currentRun"],
                ),
                schema::show_if(
                    schema::with(text("key", "Key expression", ""), "expression", json!(true)),
                    "scope",
                    &["acrossRuns", "valueChanges"],
                ),
                schema::show_if(
                    schema::with(
                        schema::field("ttlSeconds", "Expiry (seconds, 0 = never)", "number"),
                        "default",
                        json!(3600),
                    ),
                    "scope",
                    &["acrossRuns"],
                ),
                schema::show_if(
                    schema::with(
                        schema::field("forwardFirst", "Forward first value", "boolean"),
                        "default",
                        json!(false),
                    ),
                    "scope",
                    &["valueChanges"],
                ),
                schema::show_if(
                    schema::with(
                        schema::field("stateGeneration", "State generation", "number"),
                        "default",
                        json!(1),
                    ),
                    "scope",
                    &["acrossRuns", "valueChanges"],
                ),
            ]),
        )
    }

    fn check_config(&self, value: &Value) -> Result<(), String> {
        DedupConfig::parse(value)
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let cfg = DedupConfig::parse(ctx.config)?;
        let mut items = ctx.take_main();
        let policy = match cfg.scope {
            DedupScope::CurrentRun => {
                let mut seen = HashSet::new();
                items.retain(|item| seen.insert(field(item, cfg.field.trim()).to_string()));
                return Ok(NodeResult::main(items));
            }
            DedupScope::AcrossRuns => DedupPolicy::AcrossRuns {
                ttl_seconds: cfg.ttl_seconds,
            },
            DedupScope::ValueChanges => DedupPolicy::ValueChanges {
                forward_first: cfg.forward_first,
            },
        };
        if items.len() > 10_000 {
            return Err(NodeError::Execution(
                "across-run deduplication handles at most 10,000 items per execution".into(),
            ));
        }
        let scope = ctx.scope();
        let keys = items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let value = render(&cfg.key, &scope.item(item, &items, index))
                    .map_err(|error| NodeError::item(index, error))?;
                let valid = match &value {
                    Value::String(key) => !key.trim().is_empty(),
                    Value::Number(_) | Value::Bool(_) => true,
                    _ => false,
                };
                let key = value.to_string();
                if !valid || key.len() > 1024 {
                    return Err(NodeError::item(
                        index,
                        "deduplication key must be a non-empty scalar of at most 1,024 encoded bytes",
                    ));
                }
                Ok(key)
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(NodeResult::Deduplicate(DedupBatch {
            keys,
            items,
            policy,
            generation: cfg.state_generation,
        }))
    }
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
enum DateMode {
    #[default]
    Format,
    Shift,
    Extract,
}

#[derive(Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct DateConfig {
    mode: DateMode,
    source: String,
    input_format: String,
    format: String,
    timezone: Option<Tz>,
    days: i64,
    output_field: String,
}

impl Default for DateConfig {
    fn default() -> Self {
        Self {
            mode: DateMode::Format,
            source: "{{ $json.date }}".into(),
            input_format: String::new(),
            format: "%Y-%m-%d".into(),
            timezone: None,
            days: 0,
            output_field: "date".into(),
        }
    }
}

impl DateConfig {
    fn transform(&self, text: &str, default_zone: Tz) -> Result<Value, wormation_expr::ExprError> {
        let zone = self.timezone.unwrap_or(default_zone);
        let input_format = (!self.input_format.is_empty()).then_some(self.input_format.as_str());
        let date = date(text, input_format, zone)?;
        Ok(match self.mode {
            DateMode::Format => format_date(date, &self.format)?.into(),
            DateMode::Shift => shift_days(date, self.days)?.to_rfc3339().into(),
            DateMode::Extract => json!({
                "year": date.year(), "month": date.month(), "day": date.day(),
                "hour": date.hour(), "minute": date.minute(), "second": date.second(),
                "weekday": date.weekday().number_from_monday(), "timezone": zone.name(),
            }),
        })
    }
}

#[async_trait]
impl Node for DateTime {
    fn descriptor(&self) -> NodeDescriptor {
        descriptor(
            "core.dateTime",
            "Date & Time",
            "Data",
            "Format a date, shift calendar days, or extract its parts.",
            "calendar-cog",
            schema::form(vec![
                schema::select(
                    "mode",
                    "Operation",
                    &[
                        ("format", "Format"),
                        ("shift", "Shift days"),
                        ("extract", "Extract parts"),
                    ],
                    "format",
                ),
                schema::with(
                    text("source", "Date expression", "{{ $json.date }}"),
                    "expression",
                    json!(true),
                ),
                text("inputFormat", "Input format (blank for ISO)", ""),
                schema::with(
                    schema::field("timezone", "Time zone", "string"),
                    "widget",
                    json!("timezone"),
                ),
                schema::show_if(
                    text("format", "Output format", "%Y-%m-%d"),
                    "mode",
                    &["format"],
                ),
                schema::show_if(schema::field("days", "Days", "number"), "mode", &["shift"]),
                text("outputField", "Output field", "date"),
            ]),
        )
    }

    fn check_config(&self, value: &Value) -> Result<(), String> {
        if let Some(zone) = value.get("timezone")
            && zone
                .as_str()
                .and_then(|name| name.parse::<Tz>().ok())
                .is_none()
        {
            return Err("use a valid IANA time zone, such as UTC or Europe/Berlin".into());
        }
        Ok(())
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let cfg: DateConfig = config(ctx.config)?;
        if cfg.output_field.trim().is_empty() {
            return Err(NodeError::Config("set an output field".into()));
        }
        let items = ctx.take_main();
        let scope = ctx.scope();
        let mut output = Vec::with_capacity(items.len());
        let mut errors = Vec::new();
        let mut sources = ctx.output_sources();
        for (index, item) in items.iter().enumerate() {
            match render_string(&cfg.source, &scope.item(item, &items, index))
                .and_then(|text| cfg.transform(&text, scope.timezone))
            {
                Ok(date) => {
                    let mut value = item.as_object().cloned().unwrap_or_default();
                    set_path(&mut value, cfg.output_field.trim(), date);
                    sources.record(MAIN, (0, index), None);
                    output.push(Value::Object(value));
                }
                Err(error) => ctx.item_error(&mut errors, index, item, error)?,
            }
        }
        ctx.record_sources(sources);
        Ok(NodeResult::with_errors(
            PortItems::from([(MAIN.into(), output)]),
            errors,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Items,
        builtin::test_support::{ctx, port},
    };

    async fn apply(node: &dyn Node, config: Value, items: Items) -> Items {
        port(node.execute(ctx(&config, items)).await.unwrap(), MAIN)
    }

    #[tokio::test]
    async fn limit_respects_bounds_and_rejects_invalid_counts() {
        let items: Items = (0..12).map(|id| json!({"id": id})).collect();
        assert_eq!(apply(&Limit, json!({}), items.clone()).await, items[..10]);
        for last in [false, true] {
            let config = |count| json!({"count": count, "keepLast": last});
            assert_eq!(apply(&Limit, config(20), items.clone()).await, items);
            assert!(apply(&Limit, config(0), items.clone()).await.is_empty());
        }
        for count in [json!(-1), json!(1.5)] {
            let config = json!({"count": count});
            assert!(matches!(
                Limit.execute(ctx(&config, items.clone())).await,
                Err(NodeError::Config(_))
            ));
        }
    }

    #[tokio::test]
    async fn dedup_persistent_policies_and_bounds() {
        let mut config = json!({"scope":"acrossRuns", "key":"{{ $json.ip }}"});
        assert_eq!(DedupConfig::parse(&config).unwrap().ttl_seconds, 3600);
        for seconds in [0, 1, 2_592_000] {
            config["ttlSeconds"] = json!(seconds);
            assert!(Deduplicate.check_config(&config).is_ok());
        }
        for seconds in [json!(-1), json!(2_592_001), json!(0.5)] {
            config["ttlSeconds"] = seconds;
            assert!(Deduplicate.check_config(&config).is_err());
        }
        let mut config = json!({"scope":"valueChanges","key":"{{ $json.ip }}"});
        let items = vec![json!({"ip":42}), json!({"ip":"42"})];
        let NodeResult::Deduplicate(batch) =
            Deduplicate.execute(ctx(&config, items)).await.unwrap()
        else {
            panic!("expected persistent state")
        };
        assert_eq!(
            batch.policy,
            DedupPolicy::ValueChanges {
                forward_first: false
            }
        );
        assert_ne!(batch.keys[0], batch.keys[1]);
        assert!(
            Deduplicate
                .execute(ctx(&config, vec![json!({"ip":""})]))
                .await
                .is_err()
        );
        config["stateGeneration"] = json!(0);
        assert!(Deduplicate.check_config(&config).is_err());
        assert!(
            Deduplicate
                .check_config(&json!({"scope":"valueChanges"}))
                .is_err()
        );
    }

    #[tokio::test]
    async fn split_versions_agree_on_arrays() {
        for config in [
            json!({"field": "data.values"}),
            json!({"field": "data.values", "keepOtherFields": true}),
            json!({"field": " data.values ", "outputField": "a.b", "keepOtherFields": true}),
            json!({"field": "data.values", "outputField": "data"}),
        ] {
            let items = vec![
                json!({"id": 1, "data": {"values": [1, null, {"x": 2}, [3]], "count": 4}}),
                json!({"id": 2, "data": {"values": []}}),
            ];
            let old = apply(&SplitOut(1), config.clone(), items.clone()).await;
            assert_eq!(old.len(), 4);
            let mut upgraded = config.clone();
            assert_eq!(apply(&SplitOut(2), config, items.clone()).await, old);
            upgraded["mode"] = json!("array");
            assert_eq!(apply(&SplitOut(2), upgraded, items).await, old);
        }
        // v1 never learned the new options, even if they are present.
        let config = json!({"field": "x", "mode": "object", "keyField": "x"});
        assert!(SplitOut(1).check_config(&config).is_ok());
        assert_eq!(
            apply(&SplitOut(1), config, vec![json!({"x": [1]})]).await,
            [json!({"x": 1})]
        );
        for (value, v1, v2) in [
            (
                json!({}),
                "`x` is not an array",
                "set Split to Object entries",
            ),
            (json!(1), "`x` is not an array", "`x` is not an array"),
        ] {
            for (version, message) in [(1, v1), (2, v2)] {
                let config = json!({"field": "x"});
                let error = SplitOut(version)
                    .execute(ctx(&config, vec![json!({"x": value})]))
                    .await
                    .unwrap_err()
                    .to_string();
                assert!(error.contains(message), "v{version}: {error}");
            }
        }
    }

    #[tokio::test]
    async fn splits_object_entries_at_any_depth() {
        let models = json!({
            "liquid/d1": {"id": "liquid/d1", "limit": {"output": 0}},
            "levanto/sage-v1.4": {"id": "levanto/sage-v1.4"},
        });
        let expected = [
            json!({"id": "levanto/sage-v1.4", "key": "levanto/sage-v1.4"}),
            json!({"id": "liquid/d1", "limit": {"output": 0}, "key": "liquid/d1"}),
        ];
        let nested = json!({"page": 1, "data": {"catalog": {"models": models}, "count": 2}});
        let split = |config: Value, item: &Value| {
            let mut config = config;
            config["mode"] = json!("object");
            let items = vec![item.clone()];
            async move { apply(&SplitOut(2), config, items).await }
        };
        assert_eq!(split(json!({}), &models).await, expected);
        // There are no other fields when the whole item is split.
        assert_eq!(
            split(json!({"keepOtherFields": true}), &models).await,
            expected
        );
        let path = "data.catalog.models";
        assert_eq!(split(json!({"field": path}), &nested).await, expected);
        assert_eq!(
            split(json!({"field": path, "keepOtherFields": true}), &nested).await[1],
            json!({
                "page": 1, "key": "liquid/d1",
                "data": {"count": 2, "catalog": {"models": {"id": "liquid/d1", "limit": {"output": 0}}}},
            })
        );
        assert_eq!(
            split(
                json!({"field": path, "outputField": "model", "keyField": "meta.slug"}),
                &nested
            )
            .await[0],
            json!({"model": {"id": "levanto/sage-v1.4"}, "meta": {"slug": "levanto/sage-v1.4"}})
        );
        assert_eq!(
            split(json!({"field": path, "keyField": ""}), &nested).await[0],
            json!({"id": "levanto/sage-v1.4"})
        );
        // Other values use `value`. Keys sort as text.
        assert_eq!(
            split(json!({}), &json!({"9": 1.08, "10": null, "a": [1]})).await,
            [
                json!({"key": "10", "value": null}),
                json!({"key": "9", "value": 1.08}),
                json!({"key": "a", "value": [1]}),
            ]
        );
        assert!(split(json!({}), &json!({})).await.is_empty());
        assert!(
            split(json!({"field": "x"}), &json!({"x": {}}))
                .await
                .is_empty()
        );
    }

    #[tokio::test]
    async fn rejects_invalid_entries_without_partial_output() {
        let run = |config: Value, items: Items| async move {
            let mut context = ctx(&config, items);
            context.collect_item_errors = true;
            let NodeResult::OutputWithErrors { output, errors } =
                SplitOut(2).execute(context).await.unwrap()
            else {
                panic!("expected item errors")
            };
            (output, errors)
        };
        let config = json!({"mode": "object", "field": "x"});
        let (output, errors) = run(
            config.clone(),
            vec![
                json!({"x": {"a": {"id": 1}, "b": {"key": "taken"}}}),
                json!({"x": [1]}),
                json!({}),
                json!({"x": {"c": {"id": 3}}}),
            ],
        )
        .await;
        assert_eq!(output[MAIN], [json!({"id": 3, "key": "c"})]);
        assert_eq!(errors.len(), 3);
        for (failed, message) in errors.iter().zip([
            "entry `b` already has a value at `key`",
            "set Split to Array items",
            "`x` is not an object",
        ]) {
            assert!(failed.error.contains(message), "{}", failed.error);
        }
        // Never write through a value that is not an object.
        let nested = json!({"mode": "object", "keyField": "id.key"});
        let error = SplitOut(2)
            .execute(ctx(&nested, vec![json!({"a": {"id": 1}})]))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("choose another key field"));

        let large: Map<_, _> = (0..100_001).map(|id| (id.to_string(), json!(1))).collect();
        let error = SplitOut(2)
            .execute(ctx(&config, vec![json!({"x": large})]))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("100,000"));
        let key = "k".repeat(MAX_SPLIT_OUTPUT_BYTES);
        let error = SplitOut(2)
            .execute(ctx(&config, vec![json!({"x": {key: 1}})]))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("16 MiB"));
    }

    #[test]
    fn checks_split_configuration() {
        let check = |config: Value| SplitOut(2).check_config(&config);
        for config in [
            json!({}),
            json!({"mode": "object"}),
            json!({"mode": "object", "outputField": "keys"}),
            json!({"mode": "object", "field": "key"}),
            json!({"mode": "object", "outputField": "key", "keyField": ""}),
            json!({"field": "key", "outputField": "key"}),
        ] {
            assert!(check(config.clone()).is_ok(), "{config}");
        }
        for config in [
            json!({"mode": "auto"}),
            json!({"mode": "object", "keyField": "."}),
            json!({"mode": "object", "outputField": "key"}),
            json!({"mode": "object", "outputField": "a", "keyField": "a.b"}),
            json!({"mode": "object", "outputField": "a.b", "keyField": "a"}),
            json!({"mode": "object", "field": "key", "keepOtherFields": true}),
        ] {
            assert!(check(config.clone()).is_err(), "{config}");
        }
        let editor = |config: Value| SplitOut(2).check_editor_config(&config);
        assert!(editor(json!({"field": " "})).is_err());
        assert!(editor(json!({"mode": "object"})).is_ok());
        assert!(editor(json!({"$expressions": {"field": "{{ $json.path }}"}})).is_ok());
    }

    #[tokio::test]
    async fn splits_sorts_deduplicates_limits_and_aggregates() {
        let items = apply(
            &SplitOut(1),
            json!({"field": "data.values", "outputField": "key", "keepOtherFields": true}),
            vec![json!({"origin": "first", "data": {"values": [3, 1, 3, 2], "count": 4}})],
        )
        .await;
        assert_eq!(items.len(), 4);
        assert_eq!(
            items[0],
            json!({"origin": "first", "data": {"count": 4}, "key": 3})
        );
        let items = apply(&Sort, json!({"field": "key"}), items).await;
        let items = apply(&Deduplicate, json!({"field": "key"}), items).await;
        let items = apply(&Limit, json!({"count": 2, "keepLast": true}), items).await;
        assert_eq!(
            items
                .iter()
                .map(|item| item["key"].as_i64().unwrap())
                .collect::<Vec<_>>(),
            [2, 3]
        );
        let aggregate = apply(
            &Aggregate,
            json!({"outputField": "results.items"}),
            items.clone(),
        )
        .await;
        assert_eq!(aggregate, [json!({"results": {"items": items}})]);
    }

    #[tokio::test]
    async fn transforms_dates_using_the_selected_time_zone() {
        assert!(
            DateTime
                .check_config(&json!({"timezone":"Wrong/City"}))
                .is_err()
        );
        assert!(DateTime.check_config(&json!({})).is_ok());
        let input = vec![json!({"date": "2026-07-01T22:30:00Z"})];
        let date = apply(
            &DateTime,
            json!({"timezone": "Europe/Berlin", "outputField": "result"}),
            input.clone(),
        )
        .await;
        assert_eq!(date[0]["result"], "2026-07-02");
        let shifted = apply(
            &DateTime,
            json!({"mode": "shift", "days": -1, "timezone": "Europe/Berlin"}),
            input.clone(),
        )
        .await;
        assert_eq!(shifted[0]["date"], "2026-07-01T00:30:00+02:00");
        let extracted = apply(
            &DateTime,
            json!({"mode": "extract", "timezone": "Europe/Berlin"}),
            input,
        )
        .await;
        assert_eq!(extracted[0]["date"]["hour"], 0);
    }
}
