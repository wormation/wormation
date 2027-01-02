use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

use async_trait::async_trait;
use regex::{Regex, RegexBuilder};
use serde::Deserialize;
use serde_json::{Value, json};

use super::descriptor;
use crate::{Node, NodeContext, NodeDescriptor, NodeError, NodeResult, PortItems, util::schema};

const MAX_RULES: usize = 16;
const MAX_RULE_BYTES: usize = 32 * 1024;
const MAX_PATTERN_BYTES: usize = 512;
const MAX_TEXT_BYTES: usize = 16 * 1024;
const MAX_MATCHES: usize = 256;
const REPLACEMENT: &str = "[REDACTED]";

pub struct ScreenText;

#[derive(Deserialize)]
struct RuleInput<'a> {
    id: &'a str,
    field: &'a str,
    #[serde(flatten, borrow)]
    action: ActionInput<'a>,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
enum ActionInput<'a> {
    Block {
        pattern: &'a str,
    },
    Redact {
        pattern: &'a str,
    },
    MaxLength {
        #[serde(rename = "maxChars")]
        max_chars: usize,
    },
}

struct Rule<'a> {
    id: &'a str,
    field: &'a str,
    action: Action,
}

enum Action {
    Block(Regex),
    Redact(Regex),
    MaxLength(usize),
}

fn compile(pattern: &str, id: &str) -> Result<Regex, String> {
    if pattern.is_empty() || pattern.len() > MAX_PATTERN_BYTES {
        return Err(format!(
            "rule {id}: pattern must contain 1–{MAX_PATTERN_BYTES} bytes"
        ));
    }
    RegexBuilder::new(pattern)
        .size_limit(128 * 1024)
        .dfa_size_limit(128 * 1024)
        .nest_limit(24)
        .build()
        .map_err(|_| format!("rule {id}: invalid or too complex regular expression"))
}

fn rules(value: &Value) -> Result<Vec<Rule<'_>>, String> {
    let list = value.as_array().ok_or("rules must be a JSON array")?;
    if !(1..=MAX_RULES).contains(&list.len()) {
        return Err(format!("define between 1 and {MAX_RULES} text rules"));
    }
    let mut ids = BTreeSet::new();
    let mut rules = Vec::with_capacity(list.len());
    for (index, value) in list.iter().enumerate() {
        let RuleInput { id, field, action } = RuleInput::deserialize(value).map_err(|_| {
            format!(
                "rule {}: expected an ID, field path, and a valid action",
                index + 1
            )
        })?;
        if id.is_empty()
            || id.len() > 40
            || !id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        {
            return Err(format!(
                "rule {}: use a 1–40 character ID with letters, digits, underscores, or hyphens",
                index + 1
            ));
        }
        if !ids.insert(id) {
            return Err(format!("duplicate rule ID {id}"));
        }
        if field.len() > 128
            || field
                .split('.')
                .any(|part| part.is_empty() || part.trim() != part)
        {
            return Err(format!("rule {id}: use a dot path of at most 128 bytes"));
        }
        let action = match action {
            ActionInput::Block { pattern } => Action::Block(compile(pattern, id)?),
            ActionInput::Redact { pattern } => {
                let regex = compile(pattern, id)?;
                if regex.is_match("") {
                    return Err(format!("rule {id}: a redaction cannot match empty text"));
                }
                Action::Redact(regex)
            }
            ActionInput::MaxLength { max_chars } if (1..=MAX_TEXT_BYTES).contains(&max_chars) => {
                Action::MaxLength(max_chars)
            }
            ActionInput::MaxLength { .. } => {
                return Err(format!(
                    "rule {id}: maxChars must be between 1 and {MAX_TEXT_BYTES}"
                ));
            }
        };
        rules.push(Rule { id, field, action });
    }
    Ok(rules)
}

fn get_mut<'a>(value: &'a mut Value, path: &str) -> Option<&'a mut Value> {
    path.split('.').try_fold(value, |value, key| match value {
        Value::Array(values) => {
            let index = key.parse::<usize>().ok()?;
            // Each array slot has one path, so redaction offsets are applied once.
            (index.to_string() == key)
                .then(|| values.get_mut(index))
                .flatten()
        }
        value => value.get_mut(key),
    })
}

fn screen(mut item: Value, rules: &[Rule<'_>]) -> Result<(&'static str, Value), String> {
    let mut blocking = Vec::new();
    let mut redacting = Vec::new();
    let mut locations = BTreeMap::<&str, Vec<Range<usize>>>::new();
    let mut matches = 0;
    for rule in rules {
        let text = get_mut(&mut item, rule.field)
            .and_then(|cell| cell.as_str())
            .ok_or_else(|| {
                format!(
                    "rule {}: expected a string at the configured field",
                    rule.id
                )
            })?;
        if text.len() > MAX_TEXT_BYTES {
            return Err(format!(
                "rule {}: text exceeds {MAX_TEXT_BYTES} bytes",
                rule.id
            ));
        }
        match &rule.action {
            Action::Block(regex) if regex.is_match(text) => blocking.push(rule.id),
            Action::MaxLength(max) if text.chars().nth(*max).is_some() => blocking.push(rule.id),
            Action::Redact(regex) => {
                let ranges = locations.entry(rule.field).or_default();
                let before = ranges.len();
                for found in regex.find_iter(text) {
                    matches += 1;
                    if matches > MAX_MATCHES || found.is_empty() {
                        return Err(format!(
                            "rule {}: redaction matched empty text or exceeded the match limit",
                            rule.id
                        ));
                    }
                    ranges.push(found.range());
                }
                if ranges.len() != before {
                    redacting.push(rule.id);
                }
            }
            _ => {}
        }
    }
    if !blocking.is_empty() {
        return Ok(("blocked", json!({"ruleIds":blocking})));
    }
    for (field, mut ranges) in locations
        .into_iter()
        .filter(|(_, ranges)| !ranges.is_empty())
    {
        let cell = get_mut(&mut item, field)
            .ok_or_else(|| "screened field disappeared before redaction".to_owned())?;
        let text = cell
            .as_str()
            .ok_or_else(|| "screened field changed type before redaction".to_owned())?;
        ranges.sort_unstable_by_key(|range| range.start);
        let mut output = String::new();
        let mut end = 0;
        for range in ranges {
            if range.start >= end {
                output.push_str(&text[end..range.start]);
                output.push_str(REPLACEMENT);
            }
            end = end.max(range.end);
        }
        output.push_str(&text[end..]);
        *cell = Value::String(output);
    }
    let port = if redacting.is_empty() {
        "pass"
    } else {
        "redacted"
    };
    let mut result = json!({"ruleIds":redacting});
    result["item"] = item;
    Ok((port, result))
}

#[async_trait]
impl Node for ScreenText {
    fn descriptor(&self) -> NodeDescriptor {
        NodeDescriptor {
            outputs: ["pass", "redacted", "blocked"].map(str::to_owned).into(),
            ..descriptor(
                "core.screenText",
                "Screen Text",
                "AI",
                "Routes screened items by outcome and redacts matched text before a model call.",
                "shield-check",
                schema::form(vec![json!({
                    "name": "rules", "label": "Screening rules", "type": "code",
                    "widget": "screenTextRules", "runtimeExpression": false,
                    "description": "Supply 1–16 rules as an array or JSON string. Use unique IDs and dot paths to string fields. Patterns are Rust regular expressions. All rules check the original text; blocking takes precedence. Blocked returns only ruleIds.",
                    "examples": [
                        {"id":"ticket", "field":"text", "action":"redact", "pattern":"case-[0-9]+"},
                        {"id":"restricted", "field":"text", "action":"block", "pattern":"Internal only"},
                        {"id":"length", "field":"text", "action":"maxLength", "maxChars":2000}
                    ]
                })]),
            )
        }
    }

    fn check_config(&self, value: &Value) -> Result<(), String> {
        let value = rule_config(&value["rules"])?;
        rules(&value).map(|_| ())
    }

    fn forwards_failed_input(&self) -> bool {
        false
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let value = rule_config(&ctx.config["rules"]).map_err(NodeError::Config)?;
        let rules = rules(&value).map_err(NodeError::Config)?;
        let mut output = PortItems::new();
        let mut errors = Vec::new();
        let mut sources = ctx.output_sources();
        for (index, item) in ctx.take_main().into_iter().enumerate() {
            match screen(item, &rules) {
                Ok((port, item)) => {
                    output.entry(port.into()).or_default().push(item);
                    if port != "blocked" {
                        sources.record(port, (0, index), None);
                    }
                }
                Err(error) => ctx.item_error(&mut errors, index, &Value::Null, error)?,
            }
        }
        ctx.record_sources(sources);
        Ok(NodeResult::with_errors(output, errors))
    }
}

fn rule_config(value: &Value) -> Result<Cow<'_, Value>, String> {
    const SIZE_ERROR: &str = "screening rules exceed 32 KiB";
    if let Some(text) = value.as_str() {
        if text.len() > MAX_RULE_BYTES {
            return Err(SIZE_ERROR.into());
        }
        return serde_json::from_str(text)
            .map(Cow::Owned)
            .map_err(|_| "screening rules must be valid JSON".into());
    }
    if wormation_expr::value_size(value).map_err(|_| SIZE_ERROR)? > MAX_RULE_BYTES {
        return Err(SIZE_ERROR.into());
    }
    Ok(Cow::Borrowed(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_patterns_and_length_limits_use_the_existing_matcher() {
        let literal = r"a.b\c+[x](y){2}^$|?*";
        let value = json!([
            {"id":"literal","field":"text","action":"block","pattern":r"a\.b\\c\+\[x\]\(y\)\{2\}\^\$\|\?\*"},
            {"id":"length","field":"text","action":"maxLength","maxChars":2000}
        ]);
        let compiled = rules(&value).unwrap();
        let check = |text: String| screen(json!({"text":text}), &compiled).unwrap();
        assert_eq!(check(format!("before {literal} after")).0, "blocked");
        assert_eq!(check(literal.replace('.', "x")).0, "pass");
        assert_eq!(check("é".repeat(2000)).0, "pass");
        assert_eq!(check("é".repeat(2001)).1, json!({"ruleIds":["length"]}));
        assert!(screen(json!({"text":"é".repeat(8193)}), &compiled).is_err());
    }

    #[test]
    fn validates_rule_limits_and_rejects_empty_or_excessive_matches() {
        let rule = json!({"id":"pii", "field":"messages.0", "action":"redact", "pattern":"X"});
        for invalid in [
            json!([]),
            json!([rule, rule]),
            json!([{"id":"pii", "field":"messages.0", "action":"redact", "pattern":"X*"}]),
            json!([{"id":"pii", "field":"messages.0", "action":"maxLength", "maxChars":0}]),
        ] {
            assert!(rules(&invalid).is_err());
        }
        let value = json!([rule]);
        let compiled = rules(&value).unwrap();
        assert_eq!(
            screen(json!({"messages":["aX","b"]}), &compiled).unwrap(),
            (
                "redacted",
                json!({"item":{"messages":["a[REDACTED]","b"]},"ruleIds":["pii"]})
            )
        );
        assert!(
            screen(json!({"messages":["X".repeat(MAX_MATCHES + 1)]}), &compiled)
                .unwrap_err()
                .contains("match limit")
        );
        let value = json!([{"id":"pii", "field":"text", "action":"redact", "pattern":r"\b"}]);
        assert!(
            screen(json!({"text":"private"}), &rules(&value).unwrap())
                .unwrap_err()
                .contains("matched empty text")
        );
    }
}
