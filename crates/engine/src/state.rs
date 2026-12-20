use serde_json::Value;

pub const VALUE_LIMIT: usize = 16 * 1024;
pub const SAFE: i64 = 9_007_199_254_740_991;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DedupPolicy {
    /// Zero keeps each distinct key until cleared.
    AcrossRuns {
        ttl_seconds: i32,
    },
    ValueChanges {
        forward_first: bool,
    },
}

pub fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .enumerate()
            .all(|(i, b)| b == b'_' || b.is_ascii_alphabetic() || (i > 0 && b.is_ascii_digit()))
}

#[derive(Debug, Clone, PartialEq)]
pub enum Condition {
    Always,
    Absent,
    Revision(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Variable {
    Get,
    Set(Value, Condition),
    Increment(i64),
    Delete(Condition),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Stack {
    Push(Value),
    Peek,
    Pop,
    Size,
    Clear,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Operation {
    Variable { tenant: bool, action: Variable },
    Stack(Stack),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Batch {
    pub name: String,
    pub field: String,
    pub operation: Operation,
    pub items: Vec<Value>,
}
