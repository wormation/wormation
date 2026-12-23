use serde_json::{Value, json};
use wormation_expr::{Scope, is_template, render, render_bounded_value, value_size};

/// A node field holding a JSON object with templates in its values, or one
/// template that supplies the whole object.
pub struct JsonTemplate {
    label: &'static str,
    limit: usize,
    source: Value,
}

impl JsonTemplate {
    pub fn new(label: &'static str, value: Option<&Value>, limit: usize) -> Result<Self, String> {
        let this = |source| Self {
            label,
            limit,
            source,
        };
        let invalid = || {
            format!(
                "{label} must be a JSON object. Put expressions in quotes, such as \"{{{{ $json.id }}}}\""
            )
        };
        let object = match value {
            None | Some(Value::Null) => json!({}),
            Some(Value::String(text)) if text.len() > limit => {
                return Err(this(Value::Null).too_large());
            }
            Some(Value::String(text)) if text.trim().is_empty() => json!({}),
            Some(Value::String(text)) => match serde_json::from_str(text) {
                Ok(object) => object,
                Err(_) if is_template(text) && text.trim_start().starts_with("{{") => {
                    return Ok(this(Value::String(text.trim().to_owned())));
                }
                Err(_) => return Err(invalid()),
            },
            Some(value) => value.clone(),
        };
        if !object.is_object() {
            return Err(invalid());
        }
        if !value_size(&object).is_ok_and(|bytes| bytes <= limit) {
            return Err(this(Value::Null).too_large());
        }
        Ok(this(object))
    }

    pub fn render(&self, scope: &Scope<'_>) -> Result<Value, String> {
        let object = match &self.source {
            Value::String(template) => render(template, scope),
            object => render_bounded_value(object, scope, self.limit),
        }
        .map_err(|error| format!("could not map {}: {error}", self.label))?;
        if !object.is_object() {
            return Err(format!("{} must be a JSON object", self.label));
        }
        if serde_json::to_vec(&object).map_or(usize::MAX, |json| json.len()) > self.limit {
            return Err(self.too_large());
        }
        Ok(object)
    }

    fn too_large(&self) -> String {
        let size = match self.limit / 1024 {
            kib if kib >= 1024 => format!("{} MiB", kib / 1024),
            kib => format!("{kib} KiB"),
        };
        format!("{} exceed {size}", self.label)
    }
}
