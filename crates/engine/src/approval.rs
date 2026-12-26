//! Shared, bounded Approval v2 schema. Rendered text replaces templates at park.
use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const PORTS: [&str; 3] = ["approved", "rejected", "timeout"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default, schemars::JsonSchema)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Review {
    pub description: String,
    pub details: Vec<Detail>,
    pub outcomes: Vec<Outcome>,
    pub include_answers: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Detail {
    pub label: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Outcome {
    pub key: String,
    pub label: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub fields: Vec<Field>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    pub key: String,
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Field {
    pub key: String,
    pub label: String,
    pub kind: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub choices: Vec<Choice>,
    pub min: Option<f64>,
    pub max: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Stored {
    pub review: Review,
    pub item_count: u32,
}

fn key(s: &str) -> bool {
    s.len() <= 32
        && s.starts_with(|c: char| c.is_ascii_lowercase())
        && s.bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
        && !matches!(s, "constructor" | "prototype" | "main" | "error")
        && !PORTS.contains(&s)
}

fn label(s: &str) -> bool {
    !s.trim().is_empty() && s.chars().count() <= 80 && !s.chars().any(char::is_control)
}

impl Review {
    pub fn schema() -> Value {
        serde_json::json!(schemars::schema_for!(Self))
    }

    pub fn from_config(config: &Value) -> Result<Self, String> {
        let mut review: Self = match config.get("review") {
            None => Self::default(),
            Some(value) => serde_json::from_value(value.clone())
                .map_err(|_| "invalid Approval review definition")?,
        };
        // Fixed ports keep their meaning even if a draft only adds a custom action.
        for (port, name) in PORTS.into_iter().zip(["Approve", "Reject", "Timeout"]) {
            if !review.outcomes.iter().any(|o| o.key == port) {
                review.outcomes.push(Outcome {
                    key: port.into(),
                    label: name.into(),
                    description: String::new(),
                    fields: vec![],
                });
            }
        }
        review.outcomes.sort_by_key(|o| match o.key.as_str() {
            "approved" => 0,
            "rejected" => 1,
            "timeout" => 3,
            _ => 2,
        });
        review.validate()?;
        Ok(review)
    }

    pub fn validate(&self) -> Result<(), String> {
        let mut labels = HashSet::new();
        if self.details.len() > 12
            || self
                .details
                .iter()
                .any(|d| !label(&d.label) || !labels.insert(d.label.trim().to_lowercase()))
        {
            return Err(
                "Approval needs at most 12 details with distinct labels of 1–80 characters".into(),
            );
        }
        if self.outcomes.len() > 7
            || PORTS
                .iter()
                .any(|k| !self.outcomes.iter().any(|o| o.key == *k))
        {
            return Err(
                "keep all three Approval outcomes and at most four custom decisions".into(),
            );
        }
        labels.clear();
        let mut ports = HashSet::new();
        for outcome in &self.outcomes {
            let fixed = match outcome.key.as_str() {
                "approved" => Some("Approve"),
                "rejected" => Some("Reject"),
                "timeout" => Some("Timeout"),
                _ => None,
            };
            if !fixed.map_or_else(|| key(&outcome.key), |name| outcome.label == name)
                || !ports.insert(&outcome.key)
                || !label(&outcome.label)
                || !labels.insert(outcome.label.trim().to_lowercase())
            {
                return Err("use distinct Approval labels and stable lowercase decision keys; keep built-in names".into());
            }
            if outcome.fields.len() > 8
                || (!outcome.fields.is_empty()
                    && (outcome.key == "timeout" || !self.include_answers))
            {
                return Err("select one response per batch for inputs; up to eight per decision, none on timeout".into());
            }
            let mut keys = HashSet::new();
            for f in &outcome.fields {
                if !key(&f.key)
                    || !keys.insert(&f.key)
                    || !label(&f.label)
                    || !matches!(
                        f.kind.as_str(),
                        "text" | "longText" | "choice" | "number" | "checkbox" | "date"
                    )
                {
                    return Err("invalid or duplicate Approval field key, label or type".into());
                }
                if (f.kind != "number" && (f.min.is_some() || f.max.is_some()))
                    || f.min.zip(f.max).is_some_and(|(lo, hi)| lo > hi)
                {
                    return Err("invalid Approval number bounds".into());
                }
                let mut options = HashSet::new();
                if (f.kind == "choice" && !(2..=20).contains(&f.choices.len()))
                    || (f.kind != "choice" && !f.choices.is_empty())
                    || f.choices
                        .iter()
                        .any(|c| !label(&c.label) || !label(&c.key) || !options.insert(&c.key))
                {
                    return Err("provide 2–20 distinct labeled options for a choice field".into());
                }
            }
        }
        Ok(())
    }
}
