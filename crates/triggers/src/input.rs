//! Convert the selected run event to the trigger's internal main input.
//! The snapshot itself remains available unchanged as `$run.input`.
use serde_json::{Value, json};
use wormation_engine::Node;

use crate::{WEBHOOK, event};

pub const VERSIONED: [&str; 6] = [
    WEBHOOK,
    event::KAFKA,
    event::RSS,
    event::FILE,
    event::IMAP,
    event::MQTT,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    Json,
    Body,
    Split(&'static str),
}

impl Input {
    pub fn for_node(node: &Node, legacy_webhook: bool) -> Self {
        match (node.kind.as_str(), node.behavior_version) {
            (WEBHOOK, Some(2)) if !legacy_webhook => {
                if node.config["useRawData"] == true {
                    Self::Body
                } else {
                    Self::Split("body")
                }
            }
            (event::KAFKA, Some(2)) => Self::Split("payload"),
            _ => Self::Json,
        }
    }

    pub fn field(self) -> Option<&'static str> {
        match self {
            Self::Json => None,
            Self::Body => Some("body"),
            Self::Split(field) => Some(field),
        }
    }

    pub fn items(self, event: &Value, limit: usize) -> Result<Vec<Value>, String> {
        let value = self.field().and_then(|key| event.get(key)).unwrap_or(event);
        let mut budget = Budget(limit);
        budget.reserve(2)?; // array delimiters
        if let Self::Split(field) = self
            && let Some(object) = event.as_object()
            && let Some(rows) = value.as_array()
        {
            if rows.is_empty() {
                return Ok(Vec::new());
            }
            // Count the borrowed envelope once, replacing the payload with a
            // one-byte placeholder. Reject oversized batches before cloning.
            let mut envelope: std::collections::BTreeMap<_, _> = object
                .iter()
                .map(|(key, value)| (key.as_str(), value))
                .collect();
            let placeholder = json!(0);
            envelope.insert(field, &placeholder);
            let mut size = Budget(usize::MAX);
            size.charge(&envelope)?;
            let overhead = usize::MAX - size.0 - 1;
            budget.reserve(overhead.saturating_mul(rows.len()))?;
            budget.reserve(rows.len() - 1)?;
            for row in rows {
                budget.charge(row)?;
            }
            return Ok(rows
                .iter()
                .map(|row| {
                    Value::Object(
                        envelope
                            .iter()
                            .map(|(&key, &value)| {
                                (key.into(), if key == field { row } else { value }.clone())
                            })
                            .collect(),
                    )
                })
                .collect());
        }
        let rows = match if self == Self::Body { value } else { event } {
            Value::Null => {
                budget.reserve(2)?;
                return Ok(vec![json!({})]);
            }
            Value::Array(rows) => rows.as_slice(),
            value => std::slice::from_ref(value),
        };
        budget.reserve(rows.len().saturating_sub(1))?;
        for row in rows {
            if !row.is_object() {
                budget.reserve(r#"{"value":}"#.len())?;
            }
            budget.charge(row)?;
        }
        Ok(rows.iter().cloned().map(wrap).collect())
    }
}

/// Consume a parsed response with the same one-level conversion as a trigger.
/// A null document means one empty item; null inside a list is a field value.
pub fn into_items(value: Value) -> impl ExactSizeIterator<Item = Value> {
    let rows = match value {
        Value::Array(rows) => rows,
        Value::Null => vec![json!({})],
        row => vec![row],
    };
    rows.into_iter().map(wrap)
}

fn wrap(value: Value) -> Value {
    if value.is_object() {
        value
    } else {
        Value::Object(serde_json::Map::from_iter([("value".into(), value)]))
    }
}

// Count bytes without allocating a second copy of the serialized input.
struct Budget(usize);

impl Budget {
    const ERROR: &'static str =
        "trigger input is larger than the limit (WORMATION_MAX_NODE_OUTPUT_BYTES)";

    fn reserve(&mut self, bytes: usize) -> Result<(), String> {
        self.0 = self.0.checked_sub(bytes).ok_or(Self::ERROR)?;
        Ok(())
    }

    fn charge(&mut self, item: &impl serde::Serialize) -> Result<(), String> {
        serde_json::to_writer(self, item).map_err(|_| Self::ERROR.into())
    }
}

impl std::io::Write for Budget {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 = self
            .0
            .checked_sub(bytes.len())
            .ok_or(std::io::ErrorKind::WriteZero)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_one_level_preserving_order_and_duplicates() {
        for (input, expected) in [
            (json!([]), json!([])),
            (json!(null), json!([{}])),
            (json!("text"), json!([{"value":"text"}])),
            (json!({"body":[1,2]}), json!([{"body":[1,2]}])),
            (
                json!([{"a":1},2,null,[3],2]),
                json!([{"a":1},{"value":2},{"value":null},{"value":[3]},{"value":2}]),
            ),
        ] {
            assert_eq!(Value::Array(into_items(input.clone()).collect()), expected);
            for (mode, event) in [
                (Input::Json, input.clone()),
                (Input::Body, json!({"body":input})),
            ] {
                let items = mode.items(&event, 1024).unwrap();
                assert_eq!(Value::Array(items), expected);
            }
        }
    }

    #[test]
    fn limits_include_repeated_metadata_and_array_punctuation() {
        let event = json!({"headers":{"x":["a","b"]},"body":[1,2]});
        let expected =
            json!([{"headers":{"x":["a","b"]},"body":1},{"headers":{"x":["a","b"]},"body":2}]);
        let size = expected.to_string().len();
        let mode = Input::Split("body");
        let single = json!({"body":null,"path":"orders"});
        assert_eq!(mode.items(&single, 1024).unwrap(), [single]);
        assert_eq!(Value::Array(mode.items(&event, size).unwrap()), expected);
        assert!(mode.items(&event, size - 1).is_err());
        assert!(mode.items(&json!({"body":[]}), 2).unwrap().is_empty());
        assert!(mode.items(&json!({"body":[]}), 1).is_err());
    }
}
