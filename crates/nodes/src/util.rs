//! Helpers shared by the built-in nodes.

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::NodeError;

/// Parses a node config; `null` (an unconfigured node) means all defaults.
pub fn config<T: DeserializeOwned + Default>(value: &Value) -> Result<T, NodeError> {
    if value.is_null() {
        return Ok(T::default());
    }
    serde_json::from_value(value.clone()).map_err(|e| NodeError::Config(e.to_string()))
}

/// Reads a dot path (`a.b.0.c`) from a value.
pub fn get_path<'v>(value: &'v Value, path: &str) -> Option<&'v Value> {
    path.split('.')
        .filter(|p| !p.is_empty())
        .try_fold(value, |v, key| match v {
            Value::Array(a) => key.parse::<usize>().ok().and_then(|i| a.get(i)),
            other => other.get(key),
        })
}

/// Writes a dot path into an object, creating intermediate objects.
pub fn set_path(target: &mut Map<String, Value>, path: &str, value: Value) {
    let mut parts = path.split('.').filter(|p| !p.is_empty()).peekable();
    let mut current = target;
    while let Some(part) = parts.next() {
        if parts.peek().is_none() {
            current.insert(part.to_owned(), value);
            return;
        }
        let entry = current
            .entry(part.to_owned())
            .or_insert_with(|| Value::Object(Map::new()));
        if !entry.is_object() {
            *entry = Value::Object(Map::new());
        }
        current = entry.as_object_mut().expect("just ensured");
    }
}

/// A name/value pair from a key/value list field.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct KeyValue {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub value: String,
}

/// Builders for the editor's config form description.
pub mod schema {
    use serde_json::{Value, json};

    pub fn form(fields: Vec<Value>) -> Value {
        json!({ "fields": fields })
    }

    pub fn field(name: &str, label: &str, kind: &str) -> Value {
        json!({ "name": name, "label": label, "type": kind })
    }

    pub fn select(name: &str, label: &str, options: &[(&str, &str)], default: &str) -> Value {
        let options: Vec<_> = options
            .iter()
            .map(|(value, label)| json!({ "value": value, "label": label }))
            .collect();
        json!({ "name": name, "label": label, "type": "select", "options": options, "default": default })
    }

    /// Adds a property to a field description.
    pub fn with(mut field: Value, key: &str, value: Value) -> Value {
        field[key] = value;
        field
    }

    /// Shows the field only while `other` has one of `values`.
    pub fn show_if(field: Value, other: &str, values: &[&str]) -> Value {
        with(field, "showIf", json!({ other: values }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn paths() {
        let mut obj = Map::new();
        set_path(&mut obj, "a.b", json!(1));
        set_path(&mut obj, "a.c", json!(2));
        let v = Value::Object(obj);
        assert_eq!(v, json!({ "a": { "b": 1, "c": 2 } }));
        assert_eq!(get_path(&v, "a.c"), Some(&json!(2)));
        assert_eq!(get_path(&json!({ "l": [1, 2] }), "l.1"), Some(&json!(2)));
    }
}
