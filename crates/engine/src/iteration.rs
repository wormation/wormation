//! V2 control bindings are private to the first direct body step.
use crate::Node;
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    Pagination,
    Condition,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum Check {
    While,
    #[default]
    Until,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum Output {
    #[default]
    Summary,
    Last,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Control {
    pub mode: Mode,
    #[serde(default)]
    pub check: Check,
    pub condition: String,
    #[serde(default)]
    pub next_input: Option<Value>,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub port: String,
    #[serde(default)]
    pub target: String,
    #[serde(default)]
    pub next_value: String,
    #[serde(default = "maximum")]
    pub max_iterations: u32,
    #[serde(default)]
    pub pause_ms: u64,
    #[serde(default)]
    pub output: Output,
}

fn maximum() -> u32 {
    1000
}

impl Control {
    pub fn parse(value: &Value) -> Result<Option<Self>, String> {
        if value.get("mode").is_none() || value["mode"] == "forEach" {
            return Ok(None);
        }
        let control: Self =
            serde_json::from_value(value.clone()).map_err(|e| format!("Invalid loop: {e}"))?;
        if !(1..=maximum()).contains(&control.max_iterations) || control.pause_ms > 86_400_000 {
            return Err("Use 1–1,000 iterations and a delay of 0–86,400,000 ms.".into());
        }
        if value.get("execution").is_some_and(|v| v != "sequential")
            || value.get("batchFailure").is_some_and(|v| v != "stop")
            || value.get("$expressions").is_some()
        {
            return Err("Controlled loops run sequentially and stop on failure.".into());
        }
        if control.next_input.as_ref().is_some_and(|v| !v.is_object()) {
            return Err("Next input must be a JSON object.".into());
        }
        if control.mode == Mode::Pagination
            && (control.source.is_empty()
                || control.port.is_empty()
                || control.target.is_empty()
                || control.next_value.is_empty()
                || control.next_input.is_some())
        {
            return Err("Select a pagination source, output, target and next value.".into());
        }
        if control.mode == Mode::Condition
            && (!control.source.is_empty()
                || !control.port.is_empty()
                || !control.target.is_empty()
                || !control.next_value.is_empty())
        {
            return Err("Condition loops use the terminal result only.".into());
        }
        Ok(Some(control))
    }

    pub fn validate_source(&self, node: &Node, ports: &[String]) -> Result<(), String> {
        if node.id != self.source
            || node.disabled
            || !node.pin_data.is_empty()
            || !ports.contains(&self.port)
        {
            return Err(
                "Choose an enabled, unpinned first body step and an available control output."
                    .into(),
            );
        }
        let config = &node.config;
        let valid = match node.kind.as_str() {
            "core.internal_table" => {
                self.port == "page"
                    && self.target == "cursor"
                    && config.get("operation").is_none_or(|v| v == "list")
            }
            "integration.postgres"
            | "integration.mysql"
            | "integration.mariadb"
            | "integration.oracle"
            | "integration.mssql" => {
                self.port == "page" && self.target == "offset" && config["operation"] == "select"
            }
            "core.http" => {
                self.port == "main"
                    && self.target.starts_with("query.")
                    && !self.target[6..].trim().is_empty()
                    && config["paginate"] != true
                    && config["query"].as_array().is_some_and(|pairs| {
                        pairs
                            .iter()
                            .filter(|pair| pair["name"] == self.target[6..])
                            .count()
                            == 1
                    })
            }
            "integration.graphql" => {
                self.port == "main"
                    && self.target.starts_with("variables.")
                    && self.graphql(config).is_ok()
            }
            _ => false,
        };
        let root = match node.kind.as_str() {
            "core.http" => "query",
            "integration.graphql" => "body",
            _ => &self.target,
        };
        if !valid || config["$expressions"].get(root).is_some() {
            return Err("Enable pagination and choose a cursor, offset, existing HTTP query parameter or GraphQL variable.".into());
        }
        Ok(())
    }

    fn graphql(&self, config: &Value) -> Result<Value, String> {
        let body: Value = serde_json::from_str(config["body"].as_str().unwrap_or_default())
            .map_err(|_| "Expected a JSON GraphQL body")?;
        let mut current = &body;
        for key in self.target.split('.') {
            if key.is_empty() || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                return Err("Invalid GraphQL variable name".into());
            }
            current = current.get(key).ok_or("Missing GraphQL variable")?;
        }
        if current.is_array() || current.is_object() {
            return Err("Select a scalar variable".into());
        }
        Ok(body)
    }

    /// Only call on the child projection after validating the binding.
    pub fn parameter(
        &self,
        config: &mut Value,
        replacement: Option<Value>,
    ) -> Result<Value, String> {
        let mut body = Value::Null;
        let mut is_graphql = false;
        let field = if let Some(name) = self.target.strip_prefix("query.") {
            let pair = config["query"]
                .as_array_mut()
                .and_then(|pairs| pairs.iter_mut().find(|p| p["name"] == name))
                .ok_or("Missing query parameter")?;
            &mut pair["value"]
        } else if self.target.starts_with("variables.") {
            body = self.graphql(config)?;
            is_graphql = true;
            let mut field = &mut body;
            for name in self.target.split('.') {
                field = &mut field[name];
            }
            field
        } else {
            &mut config[&self.target]
        };
        let old = field.clone();
        if let Some(value) = replacement {
            *field = value;
            if is_graphql {
                config["body"] = Value::String(body.to_string());
            }
        }
        Ok(old)
    }
}
