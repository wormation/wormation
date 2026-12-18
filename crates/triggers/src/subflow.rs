use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

pub const KIND: &str = "trigger.subflow";
pub const EXECUTE_KIND: &str = "core.executeFlow";
pub const MAX_DEPTH: i16 = 10;
pub const MAX_CALLS: usize = 1_000;
pub const BATCH_MODE: &str = "batches";
pub const DYNAMIC_MODE: &str = "dynamic";
pub const MAX_DYNAMIC_TARGETS: usize = 32;
pub const MAX_BATCH_SIZE: usize = 1_000;
pub const MAX_BATCH_ITEMS: usize = 100_000;
pub const DEFAULT_BATCH_SIZE: usize = 100;
pub use wormation_engine::iteration::{Check, Control, Mode, Output};

pub fn control(node: &wormation_engine::Node) -> Result<Option<Control>, String> {
    if node.kind == wormation_engine::LOOP_KIND && node.behavior_version == Some(2) {
        Control::parse(&node.config)
    } else {
        Ok(None)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Target {
    Flow(Uuid),
    PublishedFlow(Uuid),
    Package(super::package::Reference),
}

pub fn is_batched(node: &wormation_engine::Node) -> bool {
    node.kind == wormation_engine::LOOP_KIND
        || (node.kind == EXECUTE_KIND && node.config["mode"] == BATCH_MODE)
}

#[derive(Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LoopOutput {
    #[default]
    Items,
    Summary,
}

#[derive(Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LoopExecution {
    #[default]
    Sequential,
    Parallel,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LoopConfig {
    batch_size: Option<usize>,
    concurrency: Option<usize>,
    pub execution: LoopExecution,
    pub pause_ms: u64,
    pub batch_failure: BatchFailure,
    pub output: LoopOutput,
}

impl LoopConfig {
    pub fn parse(value: &Value) -> Result<Self, String> {
        let config: Self = if value.is_null() {
            Self::default()
        } else {
            serde_json::from_value(value.clone()).map_err(|e| e.to_string())?
        };
        if !(1..=MAX_BATCH_SIZE).contains(&config.size())
            || !(1..=16).contains(&config.width())
            || config.pause_ms > 86_400_000
        {
            return Err("Use 1–1,000 items per batch, 1–16 concurrent batches and a pause of 0–86,400,000 ms.".into());
        }
        Ok(config)
    }

    pub fn size(&self) -> usize {
        self.batch_size.unwrap_or(1)
    }
    pub fn width(&self) -> usize {
        if self.execution == LoopExecution::Parallel {
            self.concurrency.unwrap_or(2)
        } else {
            1
        }
    }
}

#[derive(Deserialize)]
pub struct Alias {
    pub name: String,
    pub value: Uuid,
}

pub fn dynamic_targets(config: &Value) -> Result<BTreeMap<String, Uuid>, crate::Error> {
    let values = config["targets"].as_array().ok_or_else(|| {
        crate::Error::Subflow("define the allowed sub-flow aliases and IDs".into())
    })?;
    if !(1..=MAX_DYNAMIC_TARGETS).contains(&values.len()) {
        return Err(crate::Error::Subflow(format!(
            "define between 1 and {MAX_DYNAMIC_TARGETS} sub-flow aliases"
        )));
    }
    let mut targets = BTreeMap::new();
    for value in values {
        let Alias { name, value } = serde_json::from_value(value.clone())?;
        if name.trim() != name || name.is_empty() || name.len() > 64 {
            return Err(crate::Error::Subflow(
                "aliases must contain 1–64 bytes with no surrounding whitespace".into(),
            ));
        }
        if targets.insert(name, value).is_some() {
            return Err(crate::Error::Subflow(
                "sub-flow aliases must be unique".into(),
            ));
        }
    }
    Ok(targets)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BatchFailure {
    #[default]
    Stop,
    Continue,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchConfig {
    pub flow_id: Uuid,
    #[serde(default = "default_batch_size")]
    pub batch_size: usize,
    #[serde(default)]
    pub batch_failure: BatchFailure,
    #[serde(default)]
    pub collect_results: bool,
}

fn default_batch_size() -> usize {
    DEFAULT_BATCH_SIZE
}

impl BatchConfig {
    pub fn parse(config: &Value) -> Result<Self, crate::Error> {
        let config: Self = serde_json::from_value(config.clone())?;
        if !(1..=MAX_BATCH_SIZE).contains(&config.batch_size) {
            return Err(crate::Error::Subflow(format!(
                "batch size must be between 1 and {MAX_BATCH_SIZE}"
            )));
        }
        Ok(config)
    }
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Trigger {
    pub description: String,
    #[serde(deserialize_with = "schema")]
    pub input_schema: InputSchema,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct InputSchema {
    #[serde(rename = "type")]
    kind: Object,
    pub properties: BTreeMap<String, Property>,
    pub required: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Object {
    #[default]
    Object,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Property {
    #[serde(rename = "type")]
    kind: Type,
    #[serde(default)]
    pub description: String,
    #[serde(rename = "maxLength", default, skip_serializing_if = "Option::is_none")]
    max_length: Option<u32>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Type {
    String,
    Number,
    Integer,
    Boolean,
    Object,
    Array,
}

fn schema<'de, D: serde::Deserializer<'de>>(input: D) -> Result<InputSchema, D::Error> {
    let value = Value::deserialize(input)?;
    match value {
        Value::String(text) if text.trim().is_empty() => Ok(InputSchema::default()),
        Value::String(text) => serde_json::from_str(&text).map_err(serde::de::Error::custom),
        value => serde_json::from_value(value).map_err(serde::de::Error::custom),
    }
}

impl Trigger {
    pub fn parse(config: &Value) -> Result<Self, crate::Error> {
        let trigger: Self = if config.is_null() {
            Self::default()
        } else {
            serde_json::from_value(config.clone())?
        };
        trigger.input_schema.validate()?;
        Ok(trigger)
    }

    pub fn validate_item(&self, item: &Value) -> Result<(), crate::Error> {
        self.input_schema.validate_item(item)
    }
}

impl InputSchema {
    pub(super) fn sample_fields(&self) -> Vec<crate::sample::Field> {
        use crate::sample::{Field, ValueType};
        self.properties
            .iter()
            .map(|(name, property)| Field {
                path: vec![name.clone()],
                value_type: match property.kind {
                    Type::String => ValueType::String,
                    Type::Number => ValueType::Number,
                    Type::Integer => ValueType::Integer,
                    Type::Boolean => ValueType::Boolean,
                    Type::Object => ValueType::Object,
                    Type::Array => ValueType::Array,
                },
                required: self.required.contains(name),
                nullable: false,
                description: property.description.clone(),
            })
            .collect()
    }

    pub(super) fn sample_item(&self) -> Value {
        use serde_json::json;
        Value::Object(
            self.properties
                .iter()
                .map(|(name, property)| {
                    let sample = match property.kind {
                        Type::String => json!(
                            "Example"
                                .chars()
                                .take(property.max_length.unwrap_or(7) as usize)
                                .collect::<String>()
                        ),
                        Type::Number => json!(1.5),
                        Type::Integer => json!(1),
                        Type::Boolean => json!(true),
                        Type::Object => json!({}),
                        Type::Array => json!([]),
                    };
                    (name.clone(), sample)
                })
                .collect(),
        )
    }

    pub fn validate(&self) -> Result<(), crate::Error> {
        if self.properties.len() > 100 || self.properties.keys().any(|name| name.trim().is_empty())
        {
            return Err(crate::Error::Subflow(
                "define up to 100 named input properties".into(),
            ));
        }
        for field in &self.required {
            if !self.properties.contains_key(field) {
                return Err(crate::Error::Subflow(format!(
                    "required field `{field}` is not defined"
                )));
            }
        }
        for (name, property) in &self.properties {
            if property.max_length.is_some() && !matches!(property.kind, Type::String) {
                return Err(crate::Error::Subflow(format!(
                    "field `{name}` uses maxLength but is not a string"
                )));
            }
        }
        Ok(())
    }

    pub fn shape(&self) -> Value {
        let properties: BTreeMap<_, _> = self
            .properties
            .iter()
            .map(|(name, property)| (name, (&property.kind, property.max_length)))
            .collect();
        let required: std::collections::BTreeSet<_> = self.required.iter().collect();
        serde_json::json!({ "properties": properties, "required": required })
    }

    pub fn validate_item(&self, item: &Value) -> Result<(), crate::Error> {
        for (name, property) in &self.properties {
            let Some(value) = item.get(name) else {
                if self.required.contains(name) {
                    return Err(crate::Error::Subflow(format!(
                        "missing required field `{name}`"
                    )));
                }
                continue;
            };
            let valid = match property.kind {
                Type::String => value.is_string(),
                Type::Number => value.is_number(),
                Type::Integer => value.as_f64().is_some_and(|number| number.fract() == 0.0),
                Type::Boolean => value.is_boolean(),
                Type::Object => value.is_object(),
                Type::Array => value.is_array(),
            };
            if !valid {
                return Err(crate::Error::Subflow(format!(
                    "field `{name}` must have type {:?}",
                    property.kind
                )));
            }
            if let (Some(limit), Some(text)) = (property.max_length, value.as_str())
                && text.chars().nth(limit as usize).is_some()
            {
                return Err(crate::Error::Subflow(format!(
                    "field `{name}` must have at most {limit} characters"
                )));
            }
        }
        Ok(())
    }
}
