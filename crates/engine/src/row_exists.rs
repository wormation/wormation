//! Output choices shared by Row Exists and Key Exists.

use serde_json::{Value, json};

use crate::{MAIN_PORT, Node, internal_table};

pub const HINT: &str = "This existence check sends items to `true` and `false`. Set Output to Filter for a single `main` output, for example in a loop. Upgrade the node first if it has no Output setting.";

const DATABASES: [&str; 5] = [
    "integration.postgres",
    "integration.mysql",
    "integration.mariadb",
    "integration.mssql",
    "integration.oracle",
];

/// The behavior version of `kind` that added the filter output.
pub fn filter_version(kind: &str) -> Option<u32> {
    match kind {
        crate::state::KV_KIND => Some(1),
        internal_table::KIND => Some(4),
        "integration.mssql" | "integration.oracle" => Some(2),
        _ if DATABASES.contains(&kind) => Some(3),
        _ => None,
    }
}

/// Database nodes that can check for a row.
pub fn database_kinds() -> impl Iterator<Item = &'static str> {
    DATABASES.into_iter()
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Output {
    /// Every item goes to `true` or `false`.
    #[default]
    Branches,
    /// Items pass on `main` if the check has this result. Others are dropped.
    Filter { pass: bool },
}

impl Output {
    pub fn parse(config: &Value) -> Result<Self, String> {
        for key in ["existsOutput", "passWhen"] {
            if config["$expressions"].get(key).is_some() {
                return Err(format!("{key} must be a literal choice"));
            }
        }
        let pass = match config.get("passWhen").map(Value::as_str) {
            None | Some(Some("exists")) => true,
            Some(Some("notExists")) => false,
            _ => return Err("passWhen must be `exists` or `notExists`".into()),
        };
        match config.get("existsOutput").map(Value::as_str) {
            None | Some(Some("branches")) => Ok(Self::Branches),
            Some(Some("filter")) => Ok(Self::Filter { pass }),
            _ => Err("existsOutput must be `branches` or `filter`".into()),
        }
    }

    /// Like `parse`, for a behavior version without the filter output.
    pub fn parse_legacy(config: &Value, kind: &str) -> Result<Self, String> {
        match config.get("existsOutput") {
            None => Ok(Self::Branches),
            Some(value) if value == "branches" => Ok(Self::Branches),
            _ => Err(format!(
                "The Filter output of Row Exists requires behavior v{} of this node",
                filter_version(kind).unwrap_or_default()
            )),
        }
    }

    /// Ports of a configuration that may still be incomplete.
    pub fn ports(config: &Value) -> Vec<String> {
        if config["existsOutput"] == "filter" {
            vec![MAIN_PORT.into()]
        } else {
            vec!["true".into(), "false".into()]
        }
    }

    /// Where an item goes, or `None` if the filter drops it.
    pub fn port(self, hit: bool) -> Option<&'static str> {
        match self {
            Self::Branches => Some(if hit { "true" } else { "false" }),
            Self::Filter { pass } => (hit == pass).then_some(MAIN_PORT),
        }
    }
}

/// Form fields for the versions with a filter output.
pub fn fields() -> [Value; 2] {
    fields_with_labels("A row exists", "No row exists")
}

pub fn fields_with_labels(present: &str, missing: &str) -> [Value; 2] {
    [
        json!({"name":"existsOutput","label":"Output","type":"select","default":"branches","runtimeExpression":false,
            "options":[{"value":"branches","label":"True and false"},{"value":"filter","label":"Filter"}],
            "description":"Filter passes items on main and drops the rest. Loops need this single output.",
            "showIf":{"operation":["exists"]}}),
        json!({"name":"passWhen","label":"Pass items when","type":"select","default":"exists","runtimeExpression":false,
            "options":[{"value":"exists","label":present},{"value":"notExists","label":missing}],
            "showIf":{"operation":["exists"],"existsOutput":["filter"]}}),
    ]
}

/// Whether this existence check has two outputs, which a loop rejects.
pub(crate) fn branches(node: &Node) -> bool {
    filter_version(&node.kind).is_some()
        && node.config["operation"] == "exists"
        && node.config["existsOutput"] != "filter"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_defaults_and_rejects_unknown_or_bound_choices() {
        for config in [json!({}), json!({"passWhen":"notExists"})] {
            assert_eq!(Output::parse(&config), Ok(Output::Branches));
        }
        let filter = |when: &str| Output::parse(&json!({"existsOutput":"filter","passWhen":when}));
        assert_eq!(filter("exists"), Ok(Output::Filter { pass: true }));
        assert_eq!(filter("notExists"), Ok(Output::Filter { pass: false }));
        assert_eq!(
            Output::parse(&json!({"existsOutput":"filter"})),
            Ok(Output::Filter { pass: true })
        );
        for config in [
            json!({"existsOutput":"main"}),
            json!({"existsOutput":null}),
            json!({"passWhen":true}),
            json!({"existsOutput":"{{ 'filter' }}"}),
            json!({"$expressions":{"existsOutput":"{{ 'filter' }}"}}),
            json!({"$expressions":{"passWhen":"{{ 'exists' }}"}}),
        ] {
            assert!(Output::parse(&config).is_err(), "{config}");
        }
    }

    #[test]
    fn routes_each_result() {
        let route = |output: Output| [true, false].map(|hit| output.port(hit));
        assert_eq!(route(Output::Branches), [Some("true"), Some("false")]);
        assert_eq!(route(Output::Filter { pass: true }), [Some("main"), None]);
        assert_eq!(route(Output::Filter { pass: false }), [None, Some("main")]);
    }
}
