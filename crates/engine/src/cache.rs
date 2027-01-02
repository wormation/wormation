//! A private main-port chain, or a single projected HTTP lookup.
use crate::{FlowDefinition, Node, NodeCatalog, ValidationError};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

pub const KIND: &str = "core.cache";
pub const MAX_ITEMS: usize = 100;
pub const MAX_BYTES: usize = 16 * 1024;

#[derive(Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    #[default]
    Preserve,
    Lookup,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub mode: Mode,
    // Older drafts stored a checkbox. Accept either value without gating execution.
    #[serde(default, rename = "confirmSkip")]
    _legacy_confirmation: bool,
    #[serde(default)]
    pub inputs: Vec<String>,
    pub ttl_seconds: u32,
    #[serde(default = "default_result")]
    pub result_field: String,
    #[serde(default)]
    pub collapsed: bool,
}

fn default_result() -> String {
    "result".into()
}

fn identifier(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && !s.as_bytes()[0].is_ascii_digit()
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !matches!(s, "__proto__" | "constructor" | "prototype")
}

impl Config {
    pub fn parse(value: &Value) -> Result<Self, String> {
        let mut config: Self = serde_json::from_value(value.clone())
            .map_err(|_| "Check Cache mode, expiry and literal settings")?;
        if value.get("mode").is_none() && value.get("inputs").is_some() {
            config.mode = Mode::Lookup;
        }
        if !(1..=86400).contains(&config.ttl_seconds) {
            return Err("Cache ttlSeconds must be between 1 and 86400".into());
        }
        if !identifier(&config.result_field) {
            return Err("Cache resultField must be a safe identifier of 1–64 characters".into());
        }
        if config.inputs.len() > 16
            || config.inputs.iter().any(|key| !identifier(key))
            || config.inputs.iter().collect::<HashSet<_>>().len() != config.inputs.len()
        {
            return Err("Cache inputs must be at most 16 distinct field names".into());
        }
        Ok(config)
    }

    pub fn project(&self, item: &Value, index: usize) -> Result<Value, String> {
        let mut projection = serde_json::Map::new();
        if !item.is_object() {
            return Err(format!("Cache item {index}: expected an object"));
        }
        for key in &self.inputs {
            let value = &item[key];
            if !matches!(value, Value::Bool(_) | Value::Number(_) | Value::String(_)) {
                return Err(format!(
                    "Cache item {index}: {key} must be a string, number or boolean"
                ));
            }
            if value.as_str().is_some_and(|s| s.len() > 4096) {
                return Err(format!("Cache item {index}: inputs exceed 4 KiB"));
            }
            projection.insert(key.clone(), value.clone());
        }
        let result = Value::Object(projection);
        if result.to_string().len() > 4096 {
            return Err(format!("Cache item {index}: inputs exceed 4 KiB"));
        }
        Ok(result)
    }
}

pub fn request_inputs(c: &Value) -> Result<Vec<String>, String> {
    let fields = c.as_object().ok_or("Expected HTTP Request configuration")?;
    for (name, value) in fields {
        let allowed = match name.as_str() {
            "url" | "query" | "responseFormat" => true,
            "method" => value == "GET",
            "authMode" | "bodyType" => value == "none",
            "failOnError" => value == true,
            "useRawData" | "paginate" => value == false,
            "batching" => value == "off",
            "timeoutSecs" => value.as_u64().is_some_and(|n| (1..=600).contains(&n)),
            // The HTTP editor serializes hidden, inactive defaults too.
            "paginationNext" => value == "/next",
            "paginationItems" => value == "/results",
            "paginationMaxPages" => value == 10,
            "paginationMaxItems" => value == 10000,
            "paginationMaxBytes" => value == 10485760,
            "batchSize" => value == 1,
            "batchConcurrency" => value == 5,
            "batchPauseMs" => value == 1000,
            "headers" | "bodyFields" => value.as_array().is_some_and(Vec::is_empty),
            "body" | "credential" | "contentType" => value == "",
            _ => return Err("Unsupported HTTP Request field in Cache".into()),
        };
        if !allowed {
            return Err(format!("Unsupported HTTP Request setting in Cache: {name}"));
        }
    }
    if c["responseFormat"] != "json" {
        return Err("Cache requires JSON response format".into());
    }
    let raw = c["url"]
        .as_str()
        .ok_or("Cache requires a fixed HTTPS URL")?;
    let url = url::Url::parse(raw).map_err(|_| "Invalid Cache URL")?;
    if url.scheme() != "https"
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || raw.contains(['{', '}', '@'])
    {
        return Err(
            "Cache requires a fixed public HTTPS URL without user info, query or fragment".into(),
        );
    }
    let mut keys = Vec::new();
    if let Some(query) = fields.get("query") {
        for row in query
            .as_array()
            .ok_or("Cache requires literal query rows")?
        {
            if row.as_object().is_none_or(|obj| obj.len() != 2)
                || row["name"]
                    .as_str()
                    .is_none_or(|s| s.trim().is_empty() || s.contains(['{', '}']))
            {
                return Err("Cache requires literal query names".into());
            }
            let value = row["value"].as_str().ok_or("Invalid query value")?;
            if !value.contains(['{', '}']) {
                continue;
            }
            let key = value
                .strip_prefix("{{")
                .and_then(|v| v.strip_suffix("}}"))
                .and_then(|v| v.trim().strip_prefix("$json."))
                .filter(|v| identifier(v))
                .ok_or("Cache query values allow only text or {{ $json.field }}")?;
            if !keys.iter().any(|k| k == key) {
                keys.push(key.to_owned());
            }
        }
    }
    Ok(keys)
}

impl FlowDefinition {
    /// Permissions and expression inputs follow the frame even when its
    /// private edges do not appear on the path to a partial run target.
    pub fn cache_owners(&self) -> Result<HashMap<&str, &str>, ValidationError> {
        let mut owners = HashMap::new();
        if self.nodes.iter().any(|node| node.kind == KIND) {
            let mut bodies = self.private_bodies()?;
            for frame in self.nodes.iter().filter(|n| n.kind == KIND) {
                for step in bodies.remove(frame.id.as_str()).unwrap_or_default() {
                    owners.insert(step.id.as_str(), frame.id.as_str());
                }
            }
        }
        Ok(owners)
    }

    pub fn is_cache_body(&self, id: &str) -> bool {
        self.cache_owners()
            .is_ok_and(|owners| owners.contains_key(id))
    }

    pub fn cache_steps(&self, id: &str) -> Result<Vec<&Node>, ValidationError> {
        Ok(self.private_bodies()?.remove(id).unwrap_or_default())
    }

    pub fn cache_body(&self, id: &str) -> Option<&Node> {
        self.edges
            .iter()
            .find(|e| e.from == id && e.from_port == "body")
            .and_then(|e| self.node(&e.to))
    }

    pub(crate) fn validate_caches<'a>(
        &'a self,
        catalog: &dyn NodeCatalog,
        draft: bool,
        target: Option<&str>,
        bodies: &mut HashMap<&'a str, Vec<&'a Node>>,
    ) -> Result<HashSet<&'a str>, ValidationError> {
        let mut owned = HashMap::new();
        for wrapper in self.nodes.iter().filter(|n| n.kind == KIND) {
            let invalid = |reason: String| ValidationError::InvalidType {
                node: wrapper.id.clone(),
                reason,
            };
            let config = Config::parse(&wrapper.config).map_err(invalid)?;
            if wrapper.behavior_version != Some(1) || !wrapper.pin_data.is_empty() {
                return Err(invalid("Use Cache v1 without pins".into()));
            }
            let steps = bodies.remove(wrapper.id.as_str()).unwrap_or_default();
            let Some(&body) = steps.first() else {
                if draft {
                    continue;
                }
                return Err(invalid("Add a step to Cache".into()));
            };
            for step in &steps {
                if target == Some(&step.id) || !step.pin_data.is_empty() {
                    return Err(invalid(
                        "Run the Cache frame and remove pins from its steps.".into(),
                    ));
                }
                owned.insert(step.id.as_str(), wrapper.id.as_str());
            }
            if config.mode == Mode::Preserve {
                if !wrapper.settings.is_default() {
                    return Err(invalid(
                        "Configure retries, timeouts and error handling on the enclosed steps."
                            .into(),
                    ));
                }
                let mut earlier = HashSet::new();
                for step in steps {
                    if catalog.is_trigger(&step.kind)
                        || matches!(
                            step.kind.as_str(),
                            "core.wait"
                                | "core.approval"
                                | "core.respond"
                                | "core.executeFlow"
                                | "core.callPackageEntry"
                                | "core.linkIn"
                                | "core.linkOut"
                                | "core.group"
                                | "core.note"
                        )
                        || !catalog.input_ports(step).iter().any(|p| p == "main")
                        || !catalog
                            .declared_output_ports(step)
                            .iter()
                            .any(|p| p == "main")
                    {
                        return Err(invalid(format!(
                            "Keep `{}` outside Cache. Choose processing steps with a main input and output.",
                            step.id
                        )));
                    }
                    if catalog
                        .references(step)
                        .iter()
                        .any(|id| !earlier.contains(id.as_str()))
                    {
                        return Err(invalid(format!(
                            "`{}` may reference only earlier Cache steps. Pass other values in input items.",
                            step.id
                        )));
                    }
                    // Private steps are absent from partial run scopes. Apply
                    // the same checks before allowing the frame to execute.
                    catalog.check_node(step).map_err(invalid)?;
                    if !step.disabled {
                        catalog.check_config(step).map_err(invalid)?;
                    }
                    step.settings.validate().map_err(|s| invalid(s.into()))?;
                    earlier.insert(step.id.as_str());
                }
                continue;
            }
            if steps.len() != 1
                || body.kind != "core.http"
                || body.behavior_version != Some(2)
                || body.disabled
                || !body.pin_data.is_empty()
                || !body.settings.is_default()
            {
                return Err(invalid("Cache owns one enabled HTTP Request v2 with default settings, no pins or other connections. Run the frame instead.".into()));
            }
            let keys =
                request_inputs(&body.config).map_err(|reason| ValidationError::InvalidType {
                    node: body.id.clone(),
                    reason,
                })?;
            catalog
                .check_cache_request(body)
                .map_err(|reason| ValidationError::InvalidType {
                    node: body.id.clone(),
                    reason,
                })?;
            if config.inputs != keys || !catalog.references(body).is_empty() {
                return Err(invalid(
                    "Cache inputs must match query bindings in first-use order".into(),
                ));
            }
        }
        if !owned.is_empty() {
            for n in &self.nodes {
                if catalog.references(n).iter().any(|id| {
                    owned.contains_key(id.as_str())
                        && owned.get(id.as_str()) != owned.get(n.id.as_str())
                }) {
                    return Err(ValidationError::InvalidType {
                        node: n.id.clone(),
                        reason: "Reference the Cache output instead of a private step".into(),
                    });
                }
            }
        }
        Ok(owned.into_keys().collect())
    }
}
