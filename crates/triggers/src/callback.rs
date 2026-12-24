//! Callback triggers that installed plugins declare as data. The host answers
//! the callback, compares fields and enqueues; the guest never runs before that.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::{
    Error,
    sample::{Capture, Contract, Field, ValueType},
};

pub const REGISTRATION: &str = "callback";
pub const SCHEMA_KEY: &str = "callbackTrigger";
pub const REQUIREMENT: &str = "callback-trigger";
const MAX_CONDITIONS: usize = 16;
const MAX_POINTER: usize = 256;
const MAX_ID: usize = 128;
const MAX_EXAMPLE: usize = 8 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Challenge {
    /// GET with `hub.*` parameters, answered with a `hub.challenge` JSON object.
    HubJson,
}

/// A node setting that identifies a remote application.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Setting {
    pub field: String,
    /// Accept only positive whole numbers.
    #[serde(default)]
    pub integer: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Account {
    pub event: String,
    pub field: String,
    #[serde(default)]
    pub integer: bool,
}

/// Compares an event field with literals or with another event field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Condition {
    pub event: String,
    #[serde(rename = "in", default, skip_serializing_if = "Vec::is_empty")]
    pub any_of: Vec<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub same: Option<String>,
}

/// Compares an event field with the choices in a comma-separated setting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Select {
    pub event: String,
    pub field: String,
    #[serde(rename = "in")]
    pub any_of: Vec<String>,
}

/// An event that withdraws the account's link instead of starting a run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Revoke {
    /// Unix seconds. Older than the link means that the link is newer.
    pub time: String,
    pub when: Vec<Condition>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Declaration {
    pub challenge: Challenge,
    pub app: Setting,
    /// Must equal the subscription configured by the administrator.
    pub source: String,
    pub account: Account,
    #[serde(default)]
    pub positive: Vec<String>,
    #[serde(default)]
    pub require: Vec<Condition>,
    #[serde(default)]
    pub select: Vec<Select>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoke: Option<Revoke>,
    /// A sample event for the editor and field mapping.
    pub example: Map<String, Value>,
}

/// A trigger node resolved for publication.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trigger {
    /// The pinned node type, including version and digest.
    pub node: String,
    pub app: String,
    pub account: String,
    /// Event field that must equal the configured subscription. Poll triggers
    /// already use the stored name `source` for their type.
    pub subscription: String,
    pub conditions: Vec<Condition>,
    pub positive: Vec<String>,
    /// Node settings of a development link, to apply the rules of its current
    /// build at delivery. Callback triggers have no credentials.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<Value>,
}

/// Development links have no version: their node type follows the active build.
pub fn linked(node: &str) -> bool {
    node.starts_with("devlink.")
}

/// Package and exported kind of `tenantpkg.<package>.<kind>@<version>:<digest>`
/// or `devlink.<package>.<kind>`.
pub fn identity(node: &str) -> Option<(&str, &str)> {
    if let Some(linked) = node.strip_prefix("devlink.") {
        return linked.split_once('.');
    }
    node.strip_prefix("tenantpkg.")?
        .split_once('@')?
        .0
        .split_once('.')
}

pub fn route_key(package: &str, kind: &str, app: &str, account: &str) -> String {
    format!("{package}/{kind}:{app}:{account}")
}

/// Canonical text of an identifier in a callback, setting or configuration.
pub fn id(value: &Value) -> Option<String> {
    let id = match value {
        Value::String(text) => text.trim().to_owned(),
        Value::Number(number) if number.is_i64() || number.is_u64() => number.to_string(),
        _ => return None,
    };
    (!id.is_empty() && id.len() <= MAX_ID && !id.contains(|c: char| c.is_control() || c == ':'))
        .then_some(id)
}

fn positive(value: Option<&Value>) -> bool {
    value.and_then(Value::as_i64).is_some_and(|id| id > 0)
}

/// Object keys in sorted order, independent of how the sender arranged them.
pub fn digest(value: &Value) -> [u8; 32] {
    fn sorted(value: &Value) -> Value {
        match value {
            Value::Array(items) => items.iter().map(sorted).collect(),
            Value::Object(map) => {
                let mut entries: Vec<_> = map.iter().collect();
                entries.sort_by_key(|(key, _)| *key);
                Value::Object(
                    entries
                        .into_iter()
                        .map(|(key, value)| (key.clone(), sorted(value)))
                        .collect(),
                )
            }
            value => value.clone(),
        }
    }
    Sha256::digest(sorted(value).to_string().as_bytes()).into()
}

impl Condition {
    pub fn matches(&self, event: &Value) -> bool {
        let Some(actual) = event.pointer(&self.event) else {
            return false;
        };
        match &self.same {
            Some(other) => event.pointer(other) == Some(actual),
            None => self.any_of.contains(actual),
        }
    }
}

impl Trigger {
    pub fn matches(&self, event: &Value) -> bool {
        self.positive
            .iter()
            .all(|field| positive(event.pointer(field)))
            && self.conditions.iter().all(|rule| rule.matches(event))
    }
}

impl Declaration {
    /// Reads the declaration of a host-validated descriptor.
    pub fn from_schema(schema: &Value) -> Option<Self> {
        serde_json::from_value(schema.get(SCHEMA_KEY)?.clone()).ok()
    }

    /// Reads and checks an untrusted plugin form.
    pub fn check(schema: &Value) -> Result<Self, String> {
        let declaration: Self = serde_json::from_value(schema[SCHEMA_KEY].clone())
            .map_err(|error| format!("invalid {SCHEMA_KEY}: {error}"))?;
        declaration.validate(schema)?;
        Ok(declaration)
    }

    fn validate(&self, schema: &Value) -> Result<(), String> {
        let revoke = self.revoke.iter().flat_map(|revoke| &revoke.when);
        let conditions: Vec<_> = self.require.iter().chain(revoke).collect();
        if conditions.len() + self.select.len() + self.positive.len() > MAX_CONDITIONS {
            return Err(format!(
                "{SCHEMA_KEY} supports up to {MAX_CONDITIONS} conditions"
            ));
        }
        if self.revoke.as_ref().is_some_and(|r| r.when.is_empty()) {
            return Err("revoke needs at least one condition".into());
        }
        for rule in &conditions {
            if rule.same.is_some() != rule.any_of.is_empty()
                || rule.any_of.len() > MAX_CONDITIONS
                || rule.any_of.iter().any(|v| v.is_array() || v.is_object())
            {
                return Err("a condition needs either literal values or one other field".into());
            }
        }
        let pointers = [&self.source, &self.account.event]
            .into_iter()
            .chain(&self.positive)
            .chain(self.revoke.iter().map(|revoke| &revoke.time))
            .chain(self.select.iter().map(|select| &select.event))
            .chain(
                conditions
                    .iter()
                    .flat_map(|rule| std::iter::once(&rule.event).chain(&rule.same)),
            );
        for pointer in pointers {
            if !pointer.starts_with('/') || pointer.len() > MAX_POINTER {
                return Err("use JSON Pointers such as /owner_id for event fields".into());
            }
        }
        for select in &self.select {
            if select.any_of.is_empty()
                || select.any_of.len() > MAX_CONDITIONS
                || select
                    .any_of
                    .iter()
                    .any(|v| v.is_empty() || v.len() > MAX_ID || v.trim() != v || v.contains(','))
            {
                return Err("list the choices of each selected setting".into());
            }
        }
        let mut settings = BTreeSet::new();
        for name in [&self.app.field, &self.account.field]
            .into_iter()
            .chain(self.select.iter().map(|select| &select.field))
        {
            let known = schema["fields"].as_array().is_some_and(|fields| {
                fields
                    .iter()
                    .any(|f| f["name"] == name.as_str() && f["type"] == "string")
            });
            if !known || !settings.insert(name) {
                return Err(format!("`{name}` must be its own text field in the form"));
            }
        }
        if Value::Object(self.example.clone()).to_string().len() > MAX_EXAMPLE {
            return Err("the example event exceeds 8 KiB".into());
        }
        // The example documents the event, so it must start a run itself.
        let example = Value::Object(self.example.clone());
        let selected = self.select.iter().all(|select| {
            example
                .pointer(&select.event)
                .and_then(Value::as_str)
                .is_some_and(|value| select.any_of.iter().any(|choice| choice == value))
        });
        if !selected
            || !self.require.iter().all(|rule| rule.matches(&example))
            || !self.positive.iter().all(|p| positive(example.pointer(p)))
            || example.pointer(&self.source).and_then(id).is_none()
            || example.pointer(&self.account.event).and_then(id).is_none()
            || self.revokes(&example).is_some()
        {
            return Err("the example event must match the declared conditions".into());
        }
        Ok(())
    }

    pub fn resolve(&self, node: &str, config: &Value) -> Result<Trigger, Error> {
        let setting = |field: &str, integer: bool| {
            let value = config[field].as_str().and_then(|text| id(&json!(text)));
            if integer {
                value
                    .and_then(|text| text.parse::<i64>().ok())
                    .filter(|number| *number > 0)
                    .map(|number| number.to_string())
                    .ok_or_else(|| {
                        Error::Callback(format!("enter a positive whole number in `{field}`"))
                    })
            } else {
                value.ok_or_else(|| Error::Callback(format!("enter an ID in `{field}`")))
            }
        };
        let mut conditions = self.require.clone();
        for select in &self.select {
            let chosen = match &config[&select.field] {
                Value::Null => select.any_of.clone(),
                Value::String(text) => text.split(',').map(|v| v.trim().to_owned()).collect(),
                _ => Vec::new(),
            };
            if chosen.is_empty() || chosen.iter().any(|value| !select.any_of.contains(value)) {
                return Err(Error::Callback(format!(
                    "use a comma-separated list of {} in `{}`",
                    select.any_of.join(", "),
                    select.field
                )));
            }
            let chosen: BTreeSet<_> = chosen.into_iter().collect();
            conditions.push(Condition {
                event: select.event.clone(),
                any_of: chosen.into_iter().map(Value::String).collect(),
                same: None,
            });
        }
        Ok(Trigger {
            node: node.to_owned(),
            app: setting(&self.app.field, self.app.integer)?,
            account: setting(&self.account.field, self.account.integer)?,
            subscription: self.source.clone(),
            conditions,
            positive: self.positive.clone(),
            settings: linked(node).then(|| config.clone()),
        })
    }

    /// Account and time of an event that withdraws access.
    pub fn revokes(&self, event: &Value) -> Option<(String, i64)> {
        let revoke = self.revoke.as_ref()?;
        if !revoke.when.iter().all(|rule| rule.matches(event)) {
            return None;
        }
        let account = event.pointer(&self.account.event).and_then(id)?;
        let time = event.pointer(&revoke.time)?.as_i64()?;
        (time > 0).then_some((account, time))
    }

    pub fn contract(&self) -> Contract {
        let object = |path: &[&str], value_type| Field {
            path: path.iter().map(|part| (*part).to_owned()).collect(),
            value_type,
            required: true,
            nullable: false,
            description: String::new(),
        };
        let app = if self.app.integer {
            ValueType::Integer
        } else {
            ValueType::String
        };
        let mut fields = vec![
            object(&["verified"], ValueType::Boolean),
            object(&["applicationId"], app),
            object(&["event"], ValueType::Object),
        ];
        let used = |key: &str| {
            let own = |pointer: &String| pointer.split('/').nth(1) == Some(key);
            own(&self.source)
                || own(&self.account.event)
                || self.positive.iter().any(own)
                || self.require.iter().any(|rule| own(&rule.event))
                || self.select.iter().any(|select| own(&select.event))
        };
        for (key, value) in &self.example {
            let value_type = match value {
                Value::Null => ValueType::Any,
                Value::Bool(_) => ValueType::Boolean,
                Value::Number(n) if n.is_f64() => ValueType::Number,
                Value::Number(_) => ValueType::Integer,
                Value::String(_) => ValueType::String,
                Value::Array(_) => ValueType::Array,
                Value::Object(_) => ValueType::Object,
            };
            let mut field = object(&["event", key], value_type);
            field.required = used(key);
            field.nullable = value.is_null();
            fields.push(field);
        }
        Contract {
            item_input: false,
            fields,
            capture: Some(Capture::Retained),
            hint: "This is an unverified notification. Fetch the current details separately.",
        }
    }

    pub fn sample(&self) -> Value {
        envelope(
            &if self.app.integer {
                json!(1)
            } else {
                json!("example")
            },
            &Value::Object(self.example.clone()),
        )
    }
}

/// The run input. Callbacks without a signature never count as verified.
pub fn envelope(app: &Value, event: &Value) -> Value {
    json!({"verified": false, "applicationId": app, "event": event})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema() -> Value {
        json!({
            "fields": [
                {"name":"applicationId","type":"string"},
                {"name":"athleteId","type":"string"},
                {"name":"aspects","type":"string"},
            ],
            "callbackTrigger": {
                "challenge": "hub-json",
                "app": {"field":"applicationId","integer":true},
                "source": "/subscription_id",
                "account": {"event":"/owner_id","field":"athleteId","integer":true},
                "positive": ["/object_id","/owner_id","/event_time"],
                "require": [{"event":"/object_type","in":["activity"]}],
                "select": [{"event":"/aspect_type","field":"aspects","in":["create","update","delete"]}],
                "revoke": {"time":"/event_time","when":[
                    {"event":"/object_type","in":["athlete"]},
                    {"event":"/object_id","same":"/owner_id"},
                    {"event":"/updates/authorized","in":[false,"false"]},
                ]},
                "example": {"object_type":"activity","aspect_type":"create","object_id":42,
                    "owner_id":1,"subscription_id":1,"event_time":1,"updates":{}},
            },
        })
    }

    const NODE: &str = "tenantpkg.strava.strava.activity@0.1.0:abc";

    #[test]
    fn resolves_settings_and_matches_events() {
        let declaration = Declaration::check(&schema()).unwrap();
        let config = json!({"applicationId":" 0111 ","athleteId":"222","aspects":"create, delete"});
        let trigger = declaration.resolve(NODE, &config).unwrap();
        assert_eq!((&*trigger.app, &*trigger.account), ("111", "222"));
        let mut event = json!({"object_type":"activity","aspect_type":"create","object_id":5,
            "owner_id":222,"subscription_id":4,"event_time":9});
        assert!(trigger.matches(&event));
        event["aspect_type"] = json!("update");
        assert!(!trigger.matches(&event));
        event["aspect_type"] = json!("delete");
        event["object_id"] = json!(0);
        assert!(!trigger.matches(&event));
        assert_eq!(identity(NODE), Some(("strava", "strava.activity")));
        assert_eq!(trigger.settings, None);
        let dev = "devlink.strava.strava.activity";
        assert_eq!(identity(dev), identity(NODE));
        assert_eq!(
            declaration.resolve(dev, &config).unwrap().settings,
            Some(config)
        );
        for config in [
            json!({"applicationId":"0","athleteId":"1"}),
            json!({"applicationId":"1","athleteId":"{{ $json.id }}"}),
            json!({"applicationId":"1","athleteId":"1","aspects":""}),
            json!({"applicationId":"1","athleteId":"1","aspects":"create,archive"}),
            json!({"applicationId":"1","athleteId":"1","aspects":7}),
        ] {
            assert!(declaration.resolve(NODE, &config).is_err(), "{config}");
        }
    }

    #[test]
    fn revocation_needs_every_condition() {
        let declaration = Declaration::check(&schema()).unwrap();
        let mut event = json!({"object_type":"athlete","aspect_type":"update","object_id":222,
            "owner_id":222,"subscription_id":4,"event_time":9,"updates":{"authorized":"false"}});
        assert_eq!(declaration.revokes(&event), Some(("222".into(), 9)));
        event["updates"]["authorized"] = json!("true");
        assert_eq!(declaration.revokes(&event), None);
        event["updates"]["authorized"] = json!(false);
        event["object_id"] = json!(3);
        assert_eq!(declaration.revokes(&event), None);
    }

    #[test]
    fn rejects_unsafe_or_incomplete_declarations() {
        for (pointer, value) in [
            ("/challenge", json!("script")),
            ("/source", json!("subscription_id")),
            ("/app/field", json!("missing")),
            ("/account/field", json!("applicationId")),
            ("/require/0/in", json!([])),
            ("/require/0/in", json!([{"nested":1}])),
            ("/select/0/in", json!(["a,b"])),
            ("/revoke/when", json!([])),
            ("/positive", json!(vec!["/object_id"; 20])),
            ("/example/object_type", json!("athlete")),
        ] {
            let mut schema = schema();
            *schema[SCHEMA_KEY].pointer_mut(pointer).unwrap() = value;
            assert!(Declaration::check(&schema).is_err(), "{pointer}");
        }
        let mut unknown = schema();
        unknown[SCHEMA_KEY]["path"] = json!("/mine");
        assert!(Declaration::check(&unknown).is_err());
    }

    #[test]
    fn sample_and_digest_are_stable() {
        let declaration = Declaration::check(&schema()).unwrap();
        crate::sample::check_fields(&declaration.contract(), &declaration.sample()).unwrap();
        let a: Value = serde_json::from_str(r#"{"a":1,"b":{"c":2,"d":3}}"#).unwrap();
        let b: Value = serde_json::from_str(r#"{"b":{"d":3,"c":2},"a":1}"#).unwrap();
        assert_eq!(digest(&a), digest(&b));
        assert_ne!(digest(&a), digest(&json!({"a":1})));
    }
}
