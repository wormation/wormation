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

pub struct SplitOut;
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

#[async_trait]
impl Node for SplitOut {
    fn descriptor(&self) -> NodeDescriptor {
        descriptor(
            "core.splitOut",
            "Split Out",
            "Data",
            "Turn the values of an array field into separate items.",
            "ungroup",
            schema::form(vec![
                schema::with(
                    text("field", "Array field", ""),
                    "mapArrayPath",
                    json!(true),
                ),
                text(
                    "outputField",
                    "Output field (defaults to the array field)",
                    "",
                ),
                schema::field("keepOtherFields", "Keep other fields", "boolean"),
            ]),
        )
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let cfg: SplitConfig = config(ctx.config)?;
        let source = cfg.field.trim();
        if source.is_empty() {
            return Err(NodeError::Config("select an array field".into()));
        }
        let output = if cfg.output_field.trim().is_empty() {
            source
        } else {
            cfg.output_field.trim()
        };
        let mut items = Vec::new();
        let mut errors = Vec::new();
        let mut bytes = 0usize;
        let mut sources = ctx.output_sources();
        for (index, item) in ctx.take_main().into_iter().enumerate() {
            let Some(values) = field(&item, source).as_array() else {
                ctx.item_error(
                    &mut errors,
                    index,
                    &item,
                    format!("`{source}` is not an array"),
                )?;
                continue;
            };
            if items.len().saturating_add(values.len()) > 100_000 {
                return Err(NodeError::Execution(
                    "Split Out is limited to 100,000 output items".into(),
                ));
            }
            let mut other = if cfg.keep_other_fields {
                item.as_object().cloned().unwrap_or_default()
            } else {
                Map::new()
            };
            if cfg.keep_other_fields {
                remove_field(&mut other, source);
            }
            for value in values {
                let mut result = other.clone();
                set_path(&mut result, output, value.clone());
                let result = Value::Object(result);
                bytes += result.to_string().len();
                if bytes > MAX_SPLIT_OUTPUT_BYTES {
                    return Err(NodeError::Execution(
                        "Split Out output exceeds 16 MiB".into(),
                    ));
                }
                items.push(result);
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
    async fn splits_sorts_deduplicates_limits_and_aggregates() {
        let items = apply(
            &SplitOut,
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
