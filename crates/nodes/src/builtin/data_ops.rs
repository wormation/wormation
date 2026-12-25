use async_trait::async_trait;
use regex::{Regex, RegexBuilder};
use serde::Deserialize;
use serde_json::{Value, json};
use wormation_expr::{SlugLanguage, slug};

use super::{descriptor, parsers::serialized_size, transform::field};
use crate::{
    MAIN, Node, NodeContext, NodeDescriptor, NodeError, NodeResult, PortItems, util::schema,
};

const BUDGET: usize = 16 * 1024 * 1024;
const MAX_MATCHES: usize = 1_000;

pub enum DataOp {
    Text,
    TextV2,
    Math,
    Regex,
}

const TEXT: &[(&str, &str)] = &[
    ("trim", "Trim"),
    ("clean", "Normalize whitespace"),
    ("upper", "Uppercase"),
    ("lower", "Lowercase"),
    ("title", "Title case"),
    ("slug", "Slugify"),
    ("snake", "Snake case"),
    ("camel", "Camel case"),
    ("pascal", "Pascal case"),
    ("reverse", "Reverse"),
    ("truncate", "Truncate"),
    ("replace", "Replace literal"),
];
const MATH: &[(&str, &str)] = &[
    ("add", "Add"),
    ("subtract", "Subtract"),
    ("multiply", "Multiply"),
    ("divide", "Divide"),
    ("modulo", "Remainder"),
    ("power", "Power"),
    ("percent", "Percentage of input"),
    ("change", "Percentage change to second value"),
    ("sqrt", "Square root"),
    ("abs", "Absolute value"),
    ("round", "Round"),
    ("floor", "Floor"),
    ("ceil", "Ceiling"),
];
const REGEX: &[(&str, &str)] = &[
    ("first", "Extract first"),
    ("all", "Extract all"),
    ("test", "Test match"),
    ("replace", "Replace all"),
];

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Config {
    input_field: Option<String>,
    output_field: Option<String>,
    operation: Option<String>,
    operand_field: String,
    operand: f64,
    length: Option<usize>,
    pattern: String,
    replacement: String,
    capture: String,
}

struct Plan {
    slug_language: SlugLanguage,
    input: String,
    output: String,
    operation: String,
    config: Config,
    regex: Option<Regex>,
    capture: usize,
}

fn default_field(name: &str, label: &str, value: &str) -> Value {
    schema::with(
        schema::field(name, label, "string"),
        "default",
        json!(value),
    )
}

impl DataOp {
    fn options(&self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Text | Self::TextV2 => TEXT,
            Self::Math => MATH,
            Self::Regex => REGEX,
        }
    }

    fn input(&self) -> &'static str {
        if matches!(self, Self::Math) {
            "value"
        } else {
            "text"
        }
    }

    fn slug_language(&self, value: &Value) -> Result<SlugLanguage, String> {
        // v1 ignored unknown fields, including any pre-existing language key.
        if !matches!(self, Self::TextV2) {
            return Ok(SlugLanguage::Unicode);
        }
        match value.get("language") {
            None => Ok(SlugLanguage::Unicode),
            // Descriptor clients may send the default option instead of omitting it.
            Some(tag) if tag == "" => Ok(SlugLanguage::Unicode),
            Some(tag) if tag == "de" => Ok(SlugLanguage::German),
            _ => Err("choose German (de) or omit language to keep Unicode".into()),
        }
    }

    fn plan(&self, value: &Value) -> Result<Plan, String> {
        let mut config: Config = crate::util::config(value).map_err(|e| e.to_string())?;
        let operation = config
            .operation
            .take()
            .unwrap_or_else(|| self.options()[0].0.into());
        if !self.options().iter().any(|(op, _)| *op == operation) {
            return Err("unknown operation".into());
        }
        let input = config
            .input_field
            .take()
            .unwrap_or_else(|| self.input().into());
        let output = config
            .output_field
            .take()
            .unwrap_or_else(|| "result".into());
        if input.trim().is_empty()
            || output.trim().is_empty()
            || output.contains('.')
            || output.len() > 256
        {
            return Err("provide an input path and a single output field (up to 256 bytes)".into());
        }
        let mut capture = 0;
        let regex = if matches!(self, Self::Regex) || operation == "replace" {
            if config.pattern.is_empty()
                || config.pattern.len() > 4096
                || config.replacement.len() > 4096
            {
                return Err(
                    "provide a pattern; pattern and replacement must each fit in 4096 bytes".into(),
                );
            }
            let pattern = if matches!(self, Self::Text | Self::TextV2) {
                regex::escape(&config.pattern)
            } else {
                config.pattern.clone()
            };
            let re = RegexBuilder::new(&pattern)
                .size_limit(1024 * 1024)
                .build()
                .map_err(|e| e.to_string())?;
            if matches!(operation.as_str(), "first" | "all") && !config.capture.is_empty() {
                capture = config
                    .capture
                    .parse::<usize>()
                    .ok()
                    .filter(|i| *i < re.captures_len())
                    .or_else(|| {
                        re.capture_names()
                            .position(|name| name == Some(config.capture.as_str()))
                    })
                    .ok_or("unknown capture group")?;
            }
            Some(re)
        } else {
            None
        };
        Ok(Plan {
            slug_language: self.slug_language(value)?,
            input,
            output,
            operation,
            config,
            regex,
            capture,
        })
    }
}

impl Plan {
    fn apply(&self, kind: &DataOp, row: &Value) -> Result<Value, &'static str> {
        let input = field(row, &self.input);
        let op = self.operation.as_str();
        if matches!(kind, DataOp::Math) {
            let a = input.as_f64().ok_or("expected a numeric input")?;
            let result = match op {
                "sqrt" => a.sqrt(),
                "abs" => a.abs(),
                "round" => a.round(),
                "floor" => a.floor(),
                "ceil" => a.ceil(),
                _ => {
                    let b = if self.config.operand_field.is_empty() {
                        self.config.operand
                    } else {
                        field(row, &self.config.operand_field)
                            .as_f64()
                            .ok_or("expected a numeric second field")?
                    };
                    match op {
                        "add" => a + b,
                        "subtract" => a - b,
                        "multiply" => a * b,
                        "divide" => a / b,
                        "modulo" => a % b,
                        "power" => a.powf(b),
                        "percent" => a * (b / 100.0),
                        "change" => (b - a) / a * 100.0,
                        _ => unreachable!(),
                    }
                }
            };
            return result
                .is_finite()
                .then(|| Value::from(result))
                .ok_or("undefined calculation or numeric overflow");
        }
        let text = input.as_str().ok_or("expected a text input")?;
        if text.len() > 1024 * 1024 {
            return Err("text exceeds 1 MiB");
        }
        if let Some(re) = &self.regex {
            return self.matches(re, text, matches!(kind, DataOp::Regex));
        }
        Ok(Value::String(match op {
            "trim" => text.trim().to_owned(),
            "clean" => text.split_whitespace().collect::<Vec<_>>().join(" "),
            "upper" => text.to_uppercase(),
            "lower" => text.to_lowercase(),
            "slug" => slug(text, self.slug_language),
            "reverse" => text.chars().rev().collect(),
            "truncate" => text
                .chars()
                .take(self.config.length.unwrap_or(80))
                .collect(),
            _ => words(text, op),
        }))
    }

    fn matches(&self, re: &Regex, text: &str, expand: bool) -> Result<Value, &'static str> {
        if self.operation == "test" {
            return Ok(re.is_match(text).into());
        }
        let mut values = Vec::new();
        let mut replaced = String::new();
        let mut end = 0;
        let replacement = &self.config.replacement;
        let refs = if expand {
            replacement.matches('$').count()
        } else {
            0
        };
        for (i, caps) in re.captures_iter(text).enumerate() {
            if i >= MAX_MATCHES {
                return Err("more than 1,000 matches");
            }
            if self.operation != "replace" {
                let value = caps
                    .get(self.capture)
                    .map(|m| Value::from(m.as_str()))
                    .unwrap_or_default();
                if self.operation == "first" {
                    return Ok(value);
                }
                values.push(value);
                continue;
            }
            let m = caps.get(0).expect("whole match");
            replaced.push_str(&text[end..m.start()]);
            // Bound even a single expansion containing repeated references to a large group.
            if replaced.len() + replacement.len() + refs * m.len() > BUDGET {
                return Err("replacement exceeds expansion budget");
            }
            if expand {
                caps.expand(replacement, &mut replaced);
            } else {
                replaced.push_str(replacement);
            }
            end = m.end();
        }
        Ok(match self.operation.as_str() {
            "replace" => {
                replaced.push_str(&text[end..]);
                replaced.into()
            }
            "all" => Value::Array(values),
            _ => Value::Null,
        })
    }
}

fn words(text: &str, op: &str) -> String {
    let mut out = String::new();
    let mut start = true;
    let mut lower = false;
    for c in text.chars() {
        if !c.is_alphanumeric() {
            start = true;
            continue;
        }
        if start || (lower && c.is_uppercase()) {
            if !out.is_empty() {
                match op {
                    "snake" => out.push('_'),
                    "title" => out.push(' '),
                    _ => {}
                }
            }
            if matches!(op, "title" | "pascal") || (op == "camel" && !out.is_empty()) {
                out.extend(c.to_uppercase());
            } else {
                out.extend(c.to_lowercase());
            }
        } else {
            out.extend(c.to_lowercase());
        }
        lower = c.is_lowercase();
        start = false;
    }
    out
}

#[async_trait]
impl Node for DataOp {
    fn descriptor(&self) -> NodeDescriptor {
        let mut fields = vec![
            schema::select(
                "operation",
                "Operation",
                self.options(),
                self.options()[0].0,
            ),
            default_field("inputField", "Input field", self.input()),
        ];
        let only = |f, ops: &[&str]| schema::show_if(f, "operation", ops);
        let (kind, name, description, icon) = match self {
            Self::Text | Self::TextV2 => {
                if matches!(self, Self::TextV2) {
                    fields.push(only(
                        json!({
                            "name": "language", "label": "Language", "type": "select",
                            "runtimeExpression": false,
                            "placeholder": "Default (keep Unicode)",
                            "options": [
                                {"value": "", "label": "Default (keep Unicode)"},
                                {"value": "de", "label": "German"}
                            ]
                        }),
                        &["slug"],
                    ));
                }
                fields.push(only(
                    schema::with(
                        schema::field("length", "Maximum characters", "number"),
                        "default",
                        json!(80),
                    ),
                    &["truncate"],
                ));
                fields.push(only(
                    schema::field("pattern", "Find", "string"),
                    &["replace"],
                ));
                (
                    "core.transformText",
                    "Transform Text",
                    "Clean, change case, slugify, truncate or replace text.",
                    "case-sensitive",
                )
            }
            Self::Regex => {
                fields.push(schema::field("pattern", "Regular expression", "string"));
                fields.push(only(
                    schema::field(
                        "capture",
                        "Capture name or index (blank: whole match)",
                        "string",
                    ),
                    &["first", "all"],
                ));
                (
                    "core.regex",
                    "Regex",
                    "Extract, test or replace regular expression matches.",
                    "regex",
                )
            }
            Self::Math => {
                let binary = [
                    "add", "subtract", "multiply", "divide", "modulo", "power", "percent", "change",
                ];
                fields.push(only(
                    schema::with(
                        schema::field("operand", "Second value", "number"),
                        "default",
                        json!(0),
                    ),
                    &binary,
                ));
                fields.push(only(
                    schema::field("operandField", "Second field (overrides value)", "string"),
                    &binary,
                ));
                (
                    "core.math",
                    "Math",
                    "Calculate arithmetic, percentages, powers and rounding per item.",
                    "sigma",
                )
            }
        };
        if !matches!(self, Self::Math) {
            fields.push(only(
                schema::field("replacement", "Replacement", "string"),
                &["replace"],
            ));
        }
        fields.push(default_field("outputField", "Output field", "result"));
        descriptor(kind, name, "Data", description, icon, schema::form(fields))
    }

    fn check_config(&self, value: &Value) -> Result<(), String> {
        self.plan(value).map(|_| ())
    }

    fn check_config_with_bindings(
        &self,
        config: &Value,
        _: &serde_json::Map<String, Value>,
    ) -> Result<(), String> {
        self.slug_language(config).map(|_| ())
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let plan = self.plan(ctx.config).map_err(NodeError::Config)?;
        let mut output = Vec::new();
        let mut errors = Vec::new();
        let mut remaining = BUDGET;
        let mut sources = ctx.output_sources();
        for (index, mut row) in ctx.take_main().into_iter().enumerate() {
            match plan.apply(self, &row) {
                Ok(value) => {
                    let size =
                        serialized_size(&value).map_err(|e| NodeError::Execution(e.to_string()))?;
                    remaining = remaining
                        .checked_sub(size + plan.output.len() + 4)
                        .ok_or_else(|| NodeError::Execution("results exceed 16 MiB".into()))?;
                    row[&plan.output] = value;
                    output.push(row);
                    sources.record(MAIN, (0, index), None);
                }
                Err(e) => ctx.item_error(&mut errors, index, &row, e)?,
            }
        }
        ctx.record_sources(sources);
        Ok(NodeResult::with_errors(
            PortItems::from([(MAIN.into(), output)]),
            errors,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        BuiltinOptions, Registry,
        builtin::test_support::{ctx, port},
    };

    #[test]
    fn legacy_slug_boundaries_and_unicode() {
        let plan = DataOp::Text
            .plan(&json!({"operation":"slug","language":"de"}))
            .unwrap();
        for (text, expected) in [
            ("  Grüße aus Köln!  ", "grüße-aus-köln"),
            ("MüllerStraße 42", "müller-straße-42"),
            ("GROẞE STRAẞE", "große-straße"),
            ("Mu\u{308}ller", "mu-ller"),
            ("Café / 東京 — München", "café-東京-münchen"),
            ("--- 🎉 ---", ""),
        ] {
            assert_eq!(
                plan.apply(&DataOp::Text, &json!({"text": text})).unwrap(),
                expected
            );
        }
    }

    #[tokio::test]
    async fn slug_language_is_opt_in_for_transform_text_v2() {
        let registry = Registry::with_builtins(&BuiltinOptions::default());
        let kind = "core.transformText";
        assert_eq!(registry.latest(kind), Some(2));
        let cfg = json!({"operation":"slug","language":"de"});
        let rows = vec![
            json!({"text":"Mu\u{308}llerStraße 42"}),
            json!({"text":"ÖL"}),
        ];
        for version in [None, Some(1), Some(2)] {
            let node = registry.lookup(kind, version).unwrap();
            let schema = node.descriptor().config_schema;
            let language = schema["fields"]
                .as_array()
                .unwrap()
                .iter()
                .find(|f| f["name"] == "language");
            if version == Some(2) {
                assert_eq!(language.unwrap()["showIf"], json!({"operation":["slug"]}));
            } else {
                assert!(language.is_none());
            }
            let default = port(
                node.execute(ctx(&json!({"operation":"slug"}), rows.clone()))
                    .await
                    .unwrap(),
                MAIN,
            );
            assert_eq!(default[0]["result"], "mu-ller-straße-42");
            assert_eq!(default[1]["result"], "öl");
            let out = port(node.execute(ctx(&cfg, rows.clone())).await.unwrap(), MAIN);
            if version == Some(2) {
                assert_eq!(out[0]["result"], "mueller-strasse-42");
                assert_eq!(out[1]["result"], "oel");
            } else {
                assert_eq!(out, default);
            }
        }
        for invalid in [json!("fr"), json!(42), Value::Null] {
            let config = json!({"operation":"slug","language":invalid});
            assert!(DataOp::TextV2.check_config(&config).is_err());
            assert!(
                DataOp::TextV2
                    .check_config_with_bindings(&config, &serde_json::Map::new())
                    .is_err()
            );
        }
        let empty = DataOp::TextV2
            .plan(&json!({"operation":"slug","language":""}))
            .unwrap();
        assert_eq!(
            empty.apply(&DataOp::TextV2, &json!({"text":"ÖL"})).unwrap(),
            "öl"
        );
        let plan = DataOp::TextV2.plan(&cfg).unwrap();
        assert!(
            plan.apply(
                &DataOp::TextV2,
                &json!({"text":"a".repeat(1024 * 1024 + 1)})
            )
            .is_err()
        );
    }

    #[tokio::test]
    async fn shop_smoke_flow() {
        let bundle: Value = serde_json::from_str(include_str!(
            "../../../../examples/node-smoke-tests/50-data-operations.json"
        ))
        .unwrap();
        let registry = Registry::with_builtins(&BuiltinOptions::default());
        let mut rows = vec![json!({})];
        for step in bundle["flows"][0]["definition"]["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .skip(1)
        {
            let node = registry.get(step["type"].as_str().unwrap()).unwrap();
            node.check_config(&step["config"]).unwrap();
            rows = port(
                node.execute(ctx(&step["config"], rows)).await.unwrap(),
                MAIN,
            );
        }
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["group"], "east");
        assert_eq!(rows[0]["median"], 10.0);
        assert_eq!(rows[0]["standardDeviation"], 2.0);
    }

    #[tokio::test]
    async fn captures_replacement_and_unicode() {
        let run = async |kind: DataOp, cfg: Value, text: &str| {
            let rows = vec![json!({"text":text})];
            let out = port(kind.execute(ctx(&cfg, rows)).await.unwrap(), MAIN);
            assert_eq!(out[0]["text"], text);
            out[0]["result"].clone()
        };
        assert_eq!(
            run(
                DataOp::Text,
                json!({"operation":"truncate","length":2}),
                "ü🌱x"
            )
            .await,
            "ü🌱"
        );
        assert_eq!(
            run(
                DataOp::Text,
                json!({"operation":"replace","pattern":".","replacement":"$1"}),
                "a.b"
            )
            .await,
            "a$1b"
        );
        assert_eq!(
            run(
                DataOp::Regex,
                json!({"pattern":"(a)?b","capture":"1","operation":"all"}),
                "ab b"
            )
            .await,
            json!(["a", null])
        );
        assert_eq!(
            run(
                DataOp::Regex,
                json!({"pattern":"(a)","replacement":"$1!","operation":"replace"}),
                "aba"
            )
            .await,
            "a!ba!"
        );
        assert!(
            run(DataOp::Regex, json!({"pattern":"x"}), "abc")
                .await
                .is_null()
        );
    }

    #[tokio::test]
    async fn rejects_invalid_operations_and_excessive_matches() {
        assert!(DataOp::Regex.check_config(&json!({"pattern":"("})).is_err());
        assert!(
            DataOp::Regex
                .check_config(&json!({"pattern":"x","capture":"missing"}))
                .is_err()
        );
        let cfg = json!({"operation":"all","pattern":"."});
        assert!(
            DataOp::Regex
                .execute(ctx(&cfg, vec![json!({"text":"x".repeat(1001)})]))
                .await
                .is_err()
        );
        let cfg = json!({"operation":"divide","operand":0});
        assert!(
            DataOp::Math
                .execute(ctx(&cfg, vec![json!({"value":3})]))
                .await
                .is_err()
        );
        assert!(
            DataOp::Math
                .execute(ctx(&json!({}), vec![json!({"value":"3"})]))
                .await
                .is_err()
        );
    }
}
