//! Project records onto an explicitly reviewed target schema.
use async_trait::async_trait;
use serde_json::{Value, json};
use wormation_expr::{CompiledExpression, Scope};

use super::{descriptor, parsers::serialized_size};
use crate::{
    MAIN, Node, NodeContext, NodeDescriptor, NodeError, NodeResult, PortItems, util::schema,
};

pub struct MapFields(pub u32);
const MIB: usize = 1024 * 1024;
type Path<'a> = Vec<&'a str>;

fn path(value: &Value) -> Result<Path<'_>, String> {
    let segments = value
        .as_array()
        .filter(|v| (1..=32).contains(&v.len()))
        .ok_or("expected 1–32 path segments")?;
    segments
        .iter()
        .map(|s| {
            s.as_str()
                .filter(|v| !v.is_empty())
                .ok_or_else(|| "invalid field name".into())
        })
        .collect()
}

enum Source<'a> {
    Field(Path<'a>),
    Literal(&'a Value),
    Expression(CompiledExpression<'a>),
}

struct Rule<'a> {
    to: Path<'a>,
    source: Source<'a>,
    transforms: Vec<CompiledExpression<'a>>,
    kind: &'a str,
    missing: &'a str,
    null: &'a str,
    fallback: Option<&'a Value>,
    non_nullable: bool,
}

fn option<'a>(rule: &'a Value, key: &str, choices: &[&'a str]) -> Result<&'a str, String> {
    match rule.get(key) {
        None => Ok(choices[0]),
        Some(v) => v
            .as_str()
            .filter(|s| choices.contains(s))
            .ok_or_else(|| format!("invalid {key}")),
    }
}

fn expression(text: &str) -> Option<CompiledExpression<'_>> {
    let inner = text.trim().strip_prefix("{{")?.strip_suffix("}}")?;
    CompiledExpression::parse(inner.trim()).ok()
}

fn compile(config: &Value) -> Result<Vec<Rule<'_>>, String> {
    let version = config["version"]
        .as_u64()
        .filter(|v| matches!(v, 1 | 2))
        .ok_or("expected mapping version 1 or 2")?;
    let rules = config["rules"]
        .as_array()
        .filter(|r| (1..=128).contains(&r.len()))
        .ok_or("provide 1–128 mapping rules")?;
    let mut result: Vec<Rule<'_>> = Vec::with_capacity(rules.len());
    for rule in rules {
        let to = path(&rule["to"])?;
        if result
            .iter()
            .any(|r| r.to.starts_with(&to) || to.starts_with(&r.to))
        {
            return Err(format!("overlapping target: {}", to.join(".")));
        }
        let source = match (rule.get("from"), rule.get("literal"), rule.get("expr")) {
            (Some(p), None, None) => Source::Field(path(p)?),
            (None, Some(v), None) => Source::Literal(v),
            (None, None, Some(Value::String(expr))) => Source::Expression(
                expression(expr)
                    .ok_or_else(|| format!("invalid expression for {}", to.join(".")))?,
            ),
            _ => return Err("choose exactly one field, literal or expression".into()),
        };
        let mut transforms = Vec::new();
        if let Some(raw) = rule.get("transforms") {
            if version != 2 {
                return Err("transforms require Map Fields v2".into());
            }
            let steps = raw
                .as_array()
                .ok_or_else(|| format!("{}: expected transform list", to.join(".")))?;
            if steps.len() > 8 {
                return Err(format!("{}: transform 9 exceeds eight steps", to.join(".")));
            }
            for (index, step) in steps.iter().enumerate() {
                transforms.push(
                    step.as_str().and_then(expression).ok_or_else(|| {
                        format!("{}: invalid transform {}", to.join("."), index + 1)
                    })?,
                );
            }
        }
        let kind = option(
            rule,
            "type",
            &["copy", "string", "integer", "boolean", "decimal-string"],
        )?;
        let missing = option(rule, "missing", &["error", "omit", "null", "fallback"])?;
        let null = option(rule, "null", &["keep", "error", "fallback"])?;
        let fallback = rule.get("fallback");
        if (missing == "fallback" || null == "fallback") && fallback.is_none() {
            return Err("provide a fallback".into());
        }
        result.push(Rule {
            to,
            source,
            transforms,
            kind,
            missing,
            null,
            fallback,
            non_nullable: false,
        });
    }
    if let Some(targets) = config.get("targets") {
        for field in targets.as_array().ok_or("expected target list")? {
            let target = path(&field["path"])?;
            let rule = result.iter_mut().find(|r| r.to == target);
            if field["required"] == true && rule.as_ref().is_none_or(|r| r.missing == "omit") {
                return Err(format!("required target: {}", target.join(".")));
            }
            if let Some(rule) = rule {
                if field["generated"] == true {
                    return Err(format!("generated target: {}", target.join(".")));
                }
                rule.non_nullable = field["nullable"] == false || field["required"] == true;
            }
        }
    }
    Ok(result)
}

fn cast(value: Value, kind: &str) -> Result<Value, &'static str> {
    if kind == "copy" || value.is_null() {
        return Ok(value);
    }
    if value.is_object() || value.is_array() {
        return Err("expected scalar");
    }
    let text = wormation_expr::to_text(&value);
    match kind {
        "string" => Ok(Value::String(text)),
        "integer" => text
            .parse::<i64>()
            .map(Value::from)
            .map_err(|_| "expected signed integer"),
        "boolean" => text
            .parse::<bool>()
            .map(Value::from)
            .map_err(|_| "expected true or false"),
        "decimal-string" => {
            let mut parts = text.strip_prefix('-').unwrap_or(&text).split('.');
            let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
            if !digits(parts.next().unwrap())
                || !parts.next().is_none_or(digits)
                || parts.next().is_some()
            {
                return Err("expected decimal");
            }
            Ok(Value::String(text))
        }
        _ => unreachable!(),
    }
}

impl Rule<'_> {
    fn resolve(&self, scope: &Scope<'_>) -> Result<Option<Value>, &'static str> {
        let value = match &self.source {
            Source::Literal(v) => Some((*v).clone()),
            Source::Expression(expr) => {
                Some(expr.evaluate(scope).map_err(|_| "expression failed")?)
            }
            Source::Field(p) => p.iter().try_fold(scope.json, |v, k| v.get(*k)).cloned(),
        };
        let value = match value {
            None if self.missing == "omit" => return Ok(None),
            None if self.missing == "null" => Value::Null,
            None if self.missing == "fallback" => self.fallback.unwrap().clone(),
            None => return Err("missing field"),
            Some(Value::Null) if self.null == "error" => return Err("null not allowed"),
            Some(Value::Null) if self.null == "fallback" => self.fallback.unwrap().clone(),
            Some(v) => v,
        };
        Ok(Some(value))
    }
}

fn project(rules: &[Rule<'_>], scope: &Scope<'_>, budget: usize) -> Result<(Value, usize), String> {
    let mut row = json!({});
    let mut remaining = budget;
    for rule in rules {
        let Some(value) = rule
            .resolve(scope)
            .map_err(|e| format!("{}: {e}", rule.to.join(".")))?
        else {
            continue;
        };
        let value = if rule.transforms.is_empty() {
            value
        } else {
            CompiledExpression::chain(&rule.transforms, scope, value)
                .map_err(|(step, _)| format!("{}: transform {step} failed", rule.to.join(".")))?
        };
        if rule.non_nullable && value.is_null() {
            return Err(format!("{}: target does not allow null", rule.to.join(".")));
        }
        let value = cast(value, rule.kind).map_err(|e| format!("{}: {e}", rule.to.join(".")))?;
        remaining = remaining
            .checked_sub(serialized_size(&value).map_err(|_| "invalid value")?)
            .ok_or("mapping output limit exceeded")?;
        let mut dest = &mut row;
        for key in &rule.to {
            dest = &mut dest[*key];
        }
        *dest = value;
    }
    let size = serialized_size(&row).map_err(|_| "invalid row")?;
    if size > budget {
        return Err("mapping output limit exceeded".into());
    }
    Ok((row, size))
}

pub fn preview_mapping(config: &Value, rows: &[Value]) -> Result<Value, String> {
    preview_mapping_in_zone(config, rows, chrono_tz::UTC)
}

pub fn preview_mapping_in_zone(
    config: &Value,
    rows: &[Value],
    zone: chrono_tz::Tz,
) -> Result<Value, String> {
    if rows.len() > 10 || serde_json::to_vec(rows).map_err(|_| "invalid rows")?.len() > MIB {
        return Err("preview accepts up to 10 rows and 1 MiB".into());
    }
    let rules = compile(config)?;
    let mut budget = MIB;
    let mut output = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        let mut scope = Scope::bare("", &Value::Null).item(row, rows, i);
        scope.timezone = zone;
        match project(&rules, &scope, budget) {
            Ok((value, size)) => {
                budget -= size;
                output.push(json!({"value":value}));
            }
            Err(error) if config["version"] == 2 => {
                output.push(json!({"error":format!("Row {}: {error}", i+1)}))
            }
            Err(error) => output.push(json!({"error":error})),
        }
    }
    let result = Value::Array(output);
    if serialized_size(&result).map_err(|_| "invalid preview")? > MIB {
        return Err("preview exceeds 1 MiB".into());
    }
    Ok(result)
}

impl MapFields {
    fn rules<'a>(&self, config: &'a Value) -> Result<Vec<Rule<'a>>, String> {
        if config["version"] != self.0 {
            return Err(format!("expected mapping version {}", self.0));
        }
        compile(config)
    }
}

#[async_trait]
impl Node for MapFields {
    fn descriptor(&self) -> NodeDescriptor {
        descriptor(
            "core.mapFields",
            "Map Fields",
            "Data",
            if self.0 == 2 {
                "Map fields, optionally applying up to eight transforms per rule (e.g. [\"{{ trim($value) }}\"]) before conversion."
            } else {
                "Map source fields to a target schema, convert values and prepare database records."
            },
            "cable",
            schema::form(vec![
                schema::with(
                    schema::field("version", "Mapping version", "hidden"),
                    "default",
                    json!(self.0),
                ),
                schema::with(
                    schema::field("rules", "Field mappings", "mapping"),
                    "default",
                    json!([]),
                ),
            ]),
        )
    }
    fn check_config(&self, config: &Value) -> Result<(), String> {
        self.rules(config).map(drop)
    }
    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let items = ctx.take_main();
        let rules = self.rules(ctx.config).map_err(NodeError::Config)?;
        let mut sources = ctx.output_sources();
        let mut output = Vec::new();
        let mut errors = Vec::new();
        let mut budget = 8 * MIB - 2;
        for (i, item) in items.iter().enumerate() {
            let scope = ctx.scope().item(item, &items, i);
            match project(&rules, &scope, budget) {
                Ok((value, size)) => {
                    budget = budget
                        .checked_sub(size + usize::from(!output.is_empty()))
                        .ok_or_else(|| NodeError::Execution("mapping exceeds 8 MiB".into()))?;
                    output.push(value);
                    sources.record(MAIN, (0, i), None);
                }
                Err(error) if self.0 == 2 => {
                    ctx.item_error(&mut errors, i, item, format!("Row {}: {error}", i + 1))?
                }
                Err(error) => ctx.item_error(&mut errors, i, item, error)?,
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
    use crate::builtin::test_support::{ctx, port};

    #[tokio::test]
    async fn typed_transforms_are_versioned_and_bounded() {
        let config = json!({"version":2,"rules":[
            {"from":["email"],"to":["contact","email"],"transforms":["{{ trim($value) }}","{{ lower($value) }}"]},
            {"from":["tags"],"to":["tags"],"transforms":["{{ split($value, ',') }}","{{ mapBy($value, lower(trim($value))) }}"]},
            {"from":["id"],"to":["customerId"]},
            {"from":["missing"],"missing":"omit","to":["skip"],"transforms":["{{ $index }}"]},
            {"from":["missing"],"missing":"fallback","fallback":" 42 ","to":["qty"],"type":"integer","transforms":["{{ trim($value) }}"]},
            {"literal":null,"to":["null"],"transforms":["{{ defaultIfEmpty($value, 'unknown') }}"]},
            {"literal":{"name":false},"to":["flag"],"transforms":["{{ $value.name }}"]},
            {"expr":"{{ $json.id }}","to":["empty"],"transforms":["{{ replace($value, $json.id, '') }}"]},
            {"literal":"{{ $json.id }}","to":["literal"],"transforms":["{{ $value }}"]},
            {"literal":0,"to":["zero"],"transforms":["{{ $value }}"]}
        ]});
        let rows = vec![json!({"email":" Ada@EXAMPLE.org ","tags":" Red, Blue ","id":"007"})];
        let expected = json!({"contact":{"email":"ada@example.org"},"tags":["red","blue"],"customerId":"007","qty":42,"null":"unknown","flag":false,"empty":"","literal":"{{ $json.id }}","zero":0});
        assert_eq!(
            preview_mapping(&config, &rows).unwrap()[0]["value"],
            expected
        );
        assert_eq!(
            port(
                MapFields(2)
                    .execute(ctx(&config, rows.clone()))
                    .await
                    .unwrap(),
                MAIN
            ),
            vec![expected]
        );
        assert!(MapFields(1).execute(ctx(&config, rows)).await.is_err());
        let mut v1 = config.clone();
        v1["version"] = json!(1);
        assert!(MapFields(1).check_config(&v1).is_err());
        assert!(MapFields(2).check_config(&v1).is_err());
    }

    #[test]
    fn preview_projects_expressions_and_transforms_in_the_same_flow_zone() {
        let config = json!({"version":2,"rules":[
            {"expr":"{{ $json.date.toDateString() }}","to":["day"]},
            {"from":["date"],"to":["time"],"transforms":["{{ $value.toTimeString() }}"]}
        ]});
        let rows = [json!({"date":"2026-07-01T22:30:45Z"})];
        let result = preview_mapping_in_zone(&config, &rows, chrono_tz::Europe::Berlin).unwrap();
        assert_eq!(
            result[0]["value"],
            json!({"day":"2026-07-02","time":"00:30:45"})
        );
    }

    #[test]
    fn transform_failures_are_safe_and_precise() {
        let mut config = json!({"version":2,"rules":[{"from":["x"],"to":["out","qty"]}]});
        for invalid in [
            json!(false),
            json!([null]),
            json!(["{{ private( }}"]),
            json!(vec!["{{ $value }}"; 9]),
        ] {
            config["rules"][0]["transforms"] = invalid;
            let error = preview_mapping(&config, &[]).unwrap_err();
            assert!(error.contains("out.qty") && !error.contains("private"));
        }
        config["rules"][0]["transforms"] = json!(["{{ $value }}", "{{ join($value, 'private') }}"]);
        let rows = preview_mapping(&config, &[json!({"x":["ok"]}), json!({"x":"secret"})]).unwrap();
        assert_eq!(
            rows[1],
            json!({"error":"Row 2: out.qty: transform 2 failed"})
        );
        config["rules"][0]["transforms"] =
            json!(["{{ trim($value) }}", "{{ replace($value, ' ', '-') }}"]);
        let sample = [json!({"x":" A B "})];
        assert_eq!(
            preview_mapping(&config, &sample).unwrap()[0]["value"]["out"]["qty"],
            "A-B"
        );
        config["rules"][0]["transforms"]
            .as_array_mut()
            .unwrap()
            .reverse();
        assert_eq!(
            preview_mapping(&config, &sample).unwrap()[0]["value"]["out"]["qty"],
            "-A-B-"
        );
        config["rules"][0]["type"] = json!("integer");
        assert!(preview_mapping(&config, &[json!({"x":"42.5"})]).unwrap()[0]["error"].is_string());
    }

    #[tokio::test]
    async fn projection_matches_preview() {
        let config = json!({"version":1,"rules":[
            {"from":["id"],"to":["customerId"]},
            {"from":["a.b"],"to":["a","b"]},
            {"from":["missing"],"to":["defaulted"],"missing":"omit"},
            {"expr":"{{ $json.first + ' ' + $json.last }}","to":["name"]},
            {"literal":null,"to":["empty"]},
            {"from":["active"],"to":["active"],"type":"boolean"}
        ]});
        let rows = vec![json!({"id":"007","a.b":0,"first":"Ada","last":"L.","active":"false"})];
        let expected =
            json!({"customerId":"007","a":{"b":0},"name":"Ada L.","empty":null,"active":false});
        assert_eq!(
            preview_mapping(&config, &rows).unwrap()[0]["value"],
            expected
        );
        assert_eq!(
            port(
                MapFields(1)
                    .execute(ctx(&config, rows.clone()))
                    .await
                    .unwrap(),
                MAIN
            ),
            vec![expected.clone()]
        );
        let mut upgraded = config;
        upgraded["version"] = json!(2);
        assert_eq!(
            port(
                MapFields(2).execute(ctx(&upgraded, rows)).await.unwrap(),
                MAIN
            ),
            vec![expected]
        );
    }

    #[tokio::test]
    async fn stop_mode_and_output_limits() {
        let config = json!({"version":2,"rules":[{"to":["target"],"from":["x"],"transforms":["{{ trim($value) }}","{{ parseJson($value) }}"]}]});
        let rows = vec![json!({"x":"1"}), json!({"x":"secret"})];
        let Err(error) = MapFields(2).execute(ctx(&config, rows)).await else {
            panic!("expected a row error")
        };
        assert!(
            error
                .to_string()
                .contains("Row 2: target: transform 2 failed")
        );
        assert!(!error.to_string().contains("secret"));
        let config = json!({"version":2,"rules":[{"to":["target"],"literal":"x".repeat(900_000)}]});
        let rows = vec![json!({}); 10];
        assert!(preview_mapping(&config, &rows).unwrap()[1]["error"].is_string());
        assert!(MapFields(2).execute(ctx(&config, rows)).await.is_err());
    }

    #[test]
    fn missing_null_false_and_limits_are_distinct() {
        let config = json!({"version":1,"rules":[{"to":["v"],"from":["input"],"missing":"fallback","fallback":"default"}]});
        let results = preview_mapping(
            &config,
            &[
                json!({}),
                json!({"input":null}),
                json!({"input":false}),
                json!({"input":""}),
                json!({"input":0}),
            ],
        )
        .unwrap();
        let constrained = json!({"version":1,"rules":config["rules"],"targets":[{"path":["v"],"nullable":false}]});
        assert!(
            preview_mapping(&constrained, &[json!({"input":null})]).unwrap()[0]["error"]
                .is_string()
        );
        assert_eq!(
            results,
            json!([{"value":{"v":"default"}},{"value":{"v":null}},{"value":{"v":false}},{"value":{"v":""}},{"value":{"v":0}}])
        );
        assert!(preview_mapping(&config, &vec![Value::Null; 11]).is_err());
        assert!(preview_mapping(&config, &[Value::String("x".repeat(MIB))]).is_err());
        for rule in [
            json!({"to":["x"],"expr":"{{ $json. }}"}),
            json!({"to":["x"],"from":["a"],"literal":false}),
            json!({"to":vec!["x";33],"literal":false}),
        ] {
            assert!(compile(&json!({"version":1,"rules":[rule]})).is_err());
        }
        assert!(compile(&json!({"version":1,"rules":config["rules"],"targets":[{"path":["other"],"required":true}]})).is_err());
    }

    #[test]
    fn rejects_conflicts_and_lossy_casts() {
        let config =
            json!({"version":1,"rules":[{"to":["a"],"literal":1},{"to":["a","b"],"literal":2}]});
        assert!(compile(&config).is_err());
        for v in [json!("9223372036854775808"), json!(1.1), json!(false)] {
            assert!(cast(v, "integer").is_err())
        }
        assert!(cast(json!("yes"), "boolean").is_err());
        assert_eq!(cast(json!("12.300"), "decimal-string").unwrap(), "12.300");
    }
}
