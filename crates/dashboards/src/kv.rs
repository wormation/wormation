//! Explicit KV selections and presentation rules for Single value panels.
use crate::{ChartConfig, Error, JsonSegment, Panel, PanelQuery, Result, parse_json_path};
use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;
use wormation_engine::state::{KV_MAX_TTL, valid_key};

pub const MAX_SELECTIONS: usize = 50;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default)]
    pub length: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Present,
    Null,
    Missing,
    PropertyMissing,
    TypeMismatch,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Reading {
    pub state: State,
    /// Type of the key before applying a property or array length.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_kind: Option<String>,
    pub kind: String,
    pub updated_at: Option<DateTime<Utc>>,
    pub expires_at: Option<DateTime<Utc>>,
}

impl Selection {
    fn segments(&self) -> Result<Vec<JsonSegment>> {
        if self
            .path
            .as_ref()
            .is_some_and(|p| p.len() > crate::json_path::MAX_JSON_PATH_LEN)
        {
            return Err(Error::Invalid("KV property exceeds 256 bytes".into()));
        }
        self.path
            .as_deref()
            .map(parse_json_path)
            .transpose()
            .map(Option::unwrap_or_default)
    }

    pub fn property(&self) -> String {
        let path = self.path.as_deref().unwrap_or("");
        if self.length {
            format!("length({path})")
        } else {
            path.to_owned()
        }
    }

    pub fn project(&self, mut value: &Value, chart: &ChartConfig) -> Result<(State, Value)> {
        for segment in self.segments()? {
            let next = match segment {
                JsonSegment::Key(key) if value.is_object() => value.get(key),
                JsonSegment::Index(index) if value.is_array() => value.get(index),
                _ => return Ok((State::TypeMismatch, Value::Null)),
            };
            let Some(found) = next else {
                return Ok((State::PropertyMissing, Value::Null));
            };
            value = found;
        }
        if self.length {
            return Ok(match value.as_array() {
                Some(items) => (State::Present, Value::from(items.len())),
                None => (State::TypeMismatch, Value::Null),
            });
        }
        if value.is_null() {
            return Ok((State::Null, Value::Null));
        }
        if matches!(chart, ChartConfig::Gauge { .. }) && !value.is_number() {
            return Ok((State::TypeMismatch, Value::Null));
        }
        Ok((State::Present, value.clone()))
    }
}

pub fn validate(panel: &Panel, selections: &[Selection]) -> Result<()> {
    if panel.query != PanelQuery::default() {
        return Err(Error::Invalid("KV Store requires an empty query".into()));
    }
    match panel.chart {
        ChartConfig::Gauge { min, max } if min >= max || !(max - min).is_finite() => {
            return Err(Error::Invalid(
                "gauge minimum must be below its maximum with a finite range".into(),
            ));
        }
        ChartConfig::Stat | ChartConfig::Gauge { .. } if selections.len() == 1 => {}
        ChartConfig::Table { page_size }
            if (1..=crate::MAX_TABLE_PAGE_SIZE).contains(&page_size)
                && (1..=MAX_SELECTIONS).contains(&selections.len()) => {}
        _ => {
            return Err(Error::Invalid(
                "Choose one key for Single value or Gauge, or 1–50 selections for Table".into(),
            ));
        }
    }
    let mut seen = BTreeSet::new();
    for selection in selections {
        if !valid_key(&selection.key) {
            return Err(Error::Invalid("Enter a valid literal KV key".into()));
        }
        if !seen.insert((&selection.key, selection.segments()?, selection.length)) {
            return Err(Error::Invalid("Duplicate KV selection".into()));
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Color {
    Green,
    Orange,
    Red,
    Grey,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Label {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<Color>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Mapping {
    pub value: Value,
    pub show: Label,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Threshold {
    pub from: f64,
    pub show: Label,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DateFormat {
    Localized,
    Iso,
    Relative,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(default, deny_unknown_fields)]
pub struct StatOptions {
    pub mappings: Vec<Mapping>,
    pub thresholds: Vec<Threshold>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base: Option<Label>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub null: Option<Label>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub missing: Option<Label>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub property_missing: Option<Label>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub date_format: Option<DateFormat>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stale_seconds: Option<u32>,
}

impl StatOptions {
    pub fn validate(&self, panel: &Panel) -> Result<()> {
        let temporal = self.date_format.is_some() || self.stale_seconds.is_some();
        if !matches!(panel.chart, ChartConfig::Stat)
            || (!panel.source.is_kv()
                && (self.missing.is_some() || self.property_missing.is_some()))
            || self
                .stale_seconds
                .is_some_and(|s| !(1..=KV_MAX_TTL).contains(&s))
            || (temporal
                && (!self.thresholds.is_empty()
                    || self.base.is_some()
                    || panel.display.decimals.is_some()
                    || !panel.display.unit.is_empty()))
        {
            return Err(Error::Invalid(
                "Incompatible Single value options or invalid stale interval".into(),
            ));
        }
        if self.mappings.len() > 32 || self.thresholds.len() > 32 {
            return Err(Error::Limit(
                "Use at most 32 mappings and 32 thresholds".into(),
            ));
        }
        for (i, m) in self.mappings.iter().enumerate() {
            if !matches!(
                m.value,
                Value::String(_) | Value::Number(_) | Value::Bool(_)
            ) || self.mappings[..i].iter().any(|other| {
                other.value == m.value
                    || (m.value.is_number() && m.value.as_f64() == other.value.as_f64())
            }) {
                return Err(Error::Invalid(
                    "Mappings require unique text, number or Boolean values".into(),
                ));
            }
        }
        if self.thresholds.iter().any(|t| !t.from.is_finite())
            || self
                .thresholds
                .windows(2)
                .any(|pair| pair[0].from >= pair[1].from)
        {
            return Err(Error::Invalid("Thresholds must increase strictly".into()));
        }
        let labels = [
            &self.base,
            &self.missing,
            &self.property_missing,
            &self.null,
        ]
        .into_iter()
        .flatten()
        .chain(self.mappings.iter().map(|m| &m.show))
        .chain(self.thresholds.iter().map(|t| &t.show));
        for label in labels {
            if label.label.trim().is_empty() || label.label.chars().count() > 128 {
                return Err(Error::Invalid("Enter a label of 1–128 characters".into()));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DashboardDefinition, validate_dashboard};
    use serde_json::json;

    #[test]
    fn definition_requires_v5_explicit_keys_and_compatible_rules() {
        let mut def = json!({"version":5,"panels":[{
            "id":uuid::Uuid::new_v4(),"title":"Heartbeat",
            "source":{"kind":"kv_store","selections":[{"key":"erp.heartbeat"}]},
            "query":{},"chart":{"kind":"stat"},
            "display":{"stat":{"mappings":[{"value":true,"show":{"label":"Healthy","color":"green"}}],
                "missing":{"label":"No heartbeat"}}}
        }]});
        let valid = |d: &Value| {
            serde_json::from_value::<DashboardDefinition>(d.clone())
                .is_ok_and(|parsed| validate_dashboard(&parsed).is_ok())
        };
        assert!(valid(&def));
        def["version"] = json!(4);
        assert!(!valid(&def));
        def["version"] = json!(5);
        for (path, bad) in [
            ("/source/selections/0/key", json!("erp.*")),
            ("/source/selections", json!([])),
            ("/chart/kind", json!("line")),
            ("/query", json!({"measures":[{"op":"count_rows"}]})),
            ("/query", json!({"key":"other"})),
            (
                "/source",
                json!({"kind":"kv_store","selections":[{"key":"erp.sync"}],"table_id":uuid::Uuid::new_v4()}),
            ),
            (
                "/source/selections",
                json!([{"key":"erp.sync","path":"items["}]),
            ),
            (
                "/source/selections",
                json!([{"key":"erp.sync","path":"a.b.c.d.e.f.g.h.i"}]),
            ),
            ("/display/stat", json!({"stale_seconds":31536001})),
            (
                "/display/stat",
                json!({"missing":{"label":"x".repeat(129)}}),
            ),
            (
                "/display/stat",
                json!({"date_format":"iso","base":{"label":"Normal"}}),
            ),
            ("/display/stat", json!({"stale_seconds":0})),
            (
                "/display/stat",
                json!({"thresholds":[{"from":9,"show":{"label":"High"}},{"from":8,"show":{"label":"Low"}}]}),
            ),
            (
                "/display/stat",
                json!({"mappings":[{"value":true,"show":{"label":"A"}},{"value":true,"show":{"label":"B"}}]}),
            ),
        ] {
            let mut changed = def.clone();
            *changed["panels"][0].pointer_mut(path).unwrap() = bad;
            assert!(!valid(&changed), "{path}");
        }
        def["panels"][0]["chart"] = json!({"kind":"table"});
        def["panels"][0]["display"] = json!({});
        def["panels"][0]["source"]["selections"] = json!([
            {"key":"erp.sync","path":"items[0]"}, {"key":"erp.sync","path":"$.items[0]"}
        ]);
        assert!(!valid(&def));
        def["panels"][0]["source"]["selections"][1]["path"] = json!("items[1]");
        assert!(valid(&def));
    }

    #[test]
    fn single_value_accepts_every_json_shape_and_keeps_projections_scoped() {
        let data = json!({"rows":[false,null,"00123",0,""],"secret":"private"});
        let mut selection = Selection {
            key: "orders.latest".into(),
            path: None,
            length: false,
        };
        for value in [
            json!(false),
            json!(0),
            json!("00123"),
            json!("2028-02-29"),
            json!("2028-02-29T23:59:59.123456"),
            json!([]),
            data.clone(),
        ] {
            assert_eq!(
                selection.project(&value, &ChartConfig::Stat).unwrap(),
                (State::Present, value)
            );
        }
        let gauge = ChartConfig::Gauge { min: 0., max: 100. };
        assert_eq!(
            selection.project(&data, &gauge).unwrap(),
            (State::TypeMismatch, Value::Null)
        );
        for (path, expected, state) in [
            ("rows", data["rows"].clone(), State::Present),
            ("rows[0]", json!(false), State::Present),
            ("rows[1]", Value::Null, State::Null),
            ("rows[2]", json!("00123"), State::Present),
            ("rows[3]", json!(0), State::Present),
            ("rows[4]", json!(""), State::Present),
            ("rows[5]", Value::Null, State::PropertyMissing),
            ("rows[1].name", Value::Null, State::TypeMismatch),
        ] {
            selection.path = Some(path.into());
            assert_eq!(
                selection.project(&data, &ChartConfig::Stat).unwrap(),
                (state, expected)
            );
        }
        selection.path = Some("rows".into());
        assert_eq!(
            selection
                .project(&json!("2028-02-29"), &ChartConfig::Stat)
                .unwrap(),
            (State::TypeMismatch, Value::Null)
        );
        selection.length = true;
        assert_eq!(
            selection.project(&data, &ChartConfig::Stat).unwrap(),
            (State::Present, json!(5))
        );
    }
}
