use serde_json::Value;

pub const VALUE_LIMIT: usize = 16 * 1024;
pub const KV_KIND: &str = "core.kvStore";
pub const KV_MAX_TTL: u32 = 365 * 86400;

pub fn valid_key(key: &str) -> bool {
    (1..=255).contains(&key.len())
        && key
            .bytes()
            .enumerate()
            .all(|(i, b)| b.is_ascii_alphanumeric() || b == b'_' || (i > 0 && b".:/-".contains(&b)))
}

#[derive(Debug, Clone, PartialEq)]
pub struct KvRequest {
    pub key: String,
    pub action: KvAction,
}

#[derive(Debug, Clone, PartialEq)]
pub enum KvAction {
    Get,
    Set {
        value: Value,
        condition: Condition,
        ttl: Option<u32>,
        preserve_expiry: bool,
    },
    Delete(Condition),
}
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
    Kv(Vec<KvRequest>),
    KvExists {
        keys: Vec<String>,
        output: crate::row_exists::Output,
    },
    Variable {
        tenant: bool,
        action: Variable,
    },
    Stack(Stack),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Batch {
    pub name: String,
    pub field: String,
    pub operation: Operation,
    pub items: Vec<Value>,
}
