use serde_json::Value;

pub const VALUE_LIMIT: usize = 16 * 1024;
pub const KV_KIND: &str = "core.kvStore";
pub const SHARED_KV_CAPABILITY: &str = "feature:shared-kv";
pub const KV_VALUE_ONLY_CAPABILITY: &str = "feature:kv-get-value";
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
    Get {
        value_only: bool,
    },
    Set {
        value: Value,
        value_type: KvType,
        condition: Condition,
        ttl: Option<u32>,
        preserve_expiry: bool,
    },
    Delete(Condition),
}

impl KvAction {
    pub fn is_read(&self) -> bool {
        matches!(self, Self::Get { .. })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KvType {
    Auto,
    Text,
    Number,
    Boolean,
    Object,
    Array,
    Null,
    Date,
    Datetime,
}

impl KvType {
    pub fn parse(name: &str) -> Result<Self, String> {
        serde_json::from_value(Value::String(name.into()))
            .map_err(|_| "valueType: choose a supported data type".into())
    }

    pub fn check(self, value: &Value) -> Result<(), String> {
        let actual = match value {
            Value::String(_) => Self::Text,
            Value::Number(_) => Self::Number,
            Value::Bool(_) => Self::Boolean,
            Value::Null => Self::Null,
            Value::Object(_) => Self::Object,
            Value::Array(_) => Self::Array,
        };
        if self == Self::Auto
            || self == actual
            || (matches!(self, Self::Date | Self::Datetime) && actual == Self::Text)
        {
            Ok(())
        } else {
            Err(format!("value: expected {self:?}, received {actual:?}"))
        }
    }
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
