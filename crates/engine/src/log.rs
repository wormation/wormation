//! Execution data attached to the main output of a Log node.
use serde::{Deserialize, Serialize};

pub const LEVELS: &[(&str, &str)] = &[
    ("debug", "Debug"),
    ("info", "Info"),
    ("warning", "Warning"),
    ("error", "Error"),
];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LogSummary {
    pub level: String,
    pub matched: u32,
    pub unevaluated: u32,
    pub message: String,
    pub truncated: bool,
    pub examples: Vec<LogExample>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LogExample {
    pub item_index: u32,
    pub message: String,
    pub truncated: bool,
}
