//! If, Filter and Switch: route or drop items by structured conditions.

use std::collections::BTreeMap;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use wormation_expr::{ConditionGroup, ConditionPatterns};

use super::descriptor;
use crate::util::{config, schema};
use crate::{ItemError, Items, MAIN, Node, NodeContext, NodeDescriptor, NodeError, NodeResult};

#[derive(Debug, Default, Deserialize)]
struct ConditionConfig {
    #[serde(default)]
    conditions: ConditionGroup,
}

pub(super) fn prepare_conditions(config: &Value) -> Result<ConditionPatterns, String> {
    let mut patterns = ConditionPatterns::new();
    if let Some(conditions) = config.get("conditions") {
        ConditionGroup::prepare(conditions, "conditions", &mut patterns)?;
    }
    Ok(patterns)
}

/// Evaluates `group` for each item and returns the per-item results.
fn evaluate_all(
    ctx: &NodeContext<'_>,
    items: &Items,
    group: &ConditionGroup,
    patterns: &ConditionPatterns,
) -> Result<(Vec<Option<bool>>, Vec<ItemError>), NodeError> {
    let scope = ctx.scope();
    let mut matches = Vec::with_capacity(items.len());
    let mut errors = Vec::new();
    for (i, item) in items.iter().enumerate() {
        match group.evaluate_prepared(&scope.item(item, items, i), patterns) {
            Ok(value) => matches.push(Some(value)),
            Err(error) => {
                ctx.item_error(&mut errors, i, item, error)?;
                matches.push(None);
            }
        }
    }
    Ok((matches, errors))
}

pub(super) fn conditions_field() -> Value {
    with_operators(schema::field("conditions", "Conditions", "conditions"))
}

fn with_operators(mut field: Value) -> Value {
    field["operators"] = wormation_expr::condition_operators();
    field["convertTypes"] = json!({"type":"boolean","default":false,"scope":"root"});
    field
}

/// Routes each item to `true` or `false`.
pub struct If;

#[async_trait]
impl Node for If {
    fn check_config(&self, config: &Value) -> Result<(), String> {
        prepare_conditions(config).map(drop)
    }

    fn descriptor(&self) -> NodeDescriptor {
        NodeDescriptor {
            outputs: vec!["true".into(), "false".into()],
            ..descriptor(
                "core.if",
                "If",
                "Flow",
                "Routes each item to the true or false output depending on conditions.",
                "split",
                schema::form(vec![conditions_field()]),
            )
        }
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let patterns = prepare_conditions(ctx.config).map_err(NodeError::Config)?;
        let cfg: ConditionConfig = config(ctx.config)?;
        let items = ctx.take_main();
        let (matches, errors) = evaluate_all(&ctx, &items, &cfg.conditions, &patterns)?;
        let (mut yes, mut no) = (Vec::new(), Vec::new());
        let mut sources = ctx.output_sources();
        for (i, (item, matched)) in items.into_iter().zip(matches).enumerate() {
            match matched {
                Some(true) => {
                    yes.push(item);
                    sources.record("true", (0, i), None);
                }
                Some(false) => {
                    no.push(item);
                    sources.record("false", (0, i), None);
                }
                None => {}
            }
        }
        ctx.record_sources(sources);
        Ok(NodeResult::with_errors(
            BTreeMap::from([("true".to_owned(), yes), ("false".to_owned(), no)]),
            errors,
        ))
    }
}

/// Keeps only the items that match.
pub struct Filter;

#[async_trait]
impl Node for Filter {
    fn check_config(&self, config: &Value) -> Result<(), String> {
        prepare_conditions(config).map(drop)
    }

    fn descriptor(&self) -> NodeDescriptor {
        descriptor(
            "core.filter",
            "Filter",
            "Flow",
            "Keeps only the items that match the conditions.",
            "filter",
            schema::form(vec![conditions_field()]),
        )
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let patterns = prepare_conditions(ctx.config).map_err(NodeError::Config)?;
        let cfg: ConditionConfig = config(ctx.config)?;
        let items = ctx.take_main();
        let (matches, errors) = evaluate_all(&ctx, &items, &cfg.conditions, &patterns)?;
        let mut sources = ctx.output_sources();
        let out = items
            .into_iter()
            .zip(matches)
            .enumerate()
            .filter_map(|(i, (item, matched))| {
                (matched == Some(true)).then(|| {
                    sources.record(MAIN, (0, i), None);
                    item
                })
            })
            .collect();
        ctx.record_sources(sources);
        Ok(NodeResult::with_errors(
            BTreeMap::from([(MAIN.into(), out)]),
            errors,
        ))
    }
}

/// Routes items to one of several outputs. Output `i` belongs to rule `i`;
/// `fallback` receives items no rule matched.
pub struct Switch;

pub const FALLBACK: &str = "fallback";

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SwitchConfig {
    #[serde(default)]
    rules: Vec<Rule>,
    #[serde(default)]
    mode: SwitchMode,
    #[serde(default)]
    fallback: bool,
}

#[derive(Debug, Default, Deserialize)]
struct Rule {
    #[serde(default)]
    conditions: ConditionGroup,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
enum SwitchMode {
    /// Send an item to the first matching rule only.
    #[default]
    First,
    /// Send an item to every matching rule.
    All,
}

fn prepare_rules(config: &Value) -> Result<ConditionPatterns, String> {
    let mut patterns = ConditionPatterns::new();
    if let Some(rules) = config.get("rules") {
        let rules = rules.as_array().ok_or("rules must be an array")?;
        for (index, rule) in rules.iter().enumerate() {
            if let Some(conditions) = rule.get("conditions") {
                ConditionGroup::prepare(
                    conditions,
                    &format!("rules.{}.conditions", index + 1),
                    &mut patterns,
                )?;
            }
        }
    }
    Ok(patterns)
}

#[async_trait]
impl Node for Switch {
    fn check_config(&self, config: &Value) -> Result<(), String> {
        prepare_rules(config).map(drop)
    }

    fn descriptor(&self) -> NodeDescriptor {
        NodeDescriptor {
            outputs: vec![],
            dynamic_outputs: true,
            ..descriptor(
                "core.switch",
                "Switch",
                "Flow",
                "Routes items to one output per rule; unmatched items go to the fallback output.",
                "signpost",
                schema::form(vec![
                    with_operators(schema::field("rules", "Routing rules", "rules")),
                    schema::select(
                        "mode",
                        "Mode",
                        &[
                            ("first", "First matching rule"),
                            ("all", "All matching rules"),
                        ],
                        "first",
                    ),
                    schema::with(
                        schema::field("fallback", "Fallback output", "boolean"),
                        "default",
                        json!(false),
                    ),
                ]),
            )
        }
    }

    fn output_ports(&self, config_value: &Value) -> Vec<String> {
        let count = config_value["rules"].as_array().map_or(0, Vec::len);
        let mut ports: Vec<String> = (0..count).map(|i| i.to_string()).collect();
        if config_value["fallback"] == true {
            ports.push(FALLBACK.into());
        }
        ports
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let patterns = prepare_rules(ctx.config).map_err(NodeError::Config)?;
        let cfg: SwitchConfig = config(ctx.config)?;
        if cfg.rules.is_empty() {
            return Err(NodeError::Config("add at least one rule".into()));
        }
        let items = ctx.take_main();
        let mut out: BTreeMap<String, Items> = self
            .output_ports(ctx.config)
            .into_iter()
            .map(|p| (p, Vec::new()))
            .collect();
        let scope = ctx.scope();
        let mut sources = ctx.output_sources();
        let mut errors = Vec::new();
        let mut matching = Vec::new();
        'items: for (i, item) in items.iter().enumerate() {
            matching.clear();
            let s = scope.item(item, &items, i);
            for (r, rule) in cfg.rules.iter().enumerate() {
                match rule.conditions.evaluate_prepared(&s, &patterns) {
                    Ok(true) => {
                        matching.push(r);
                        if cfg.mode == SwitchMode::First {
                            break;
                        }
                    }
                    Ok(false) => {}
                    Err(error) => {
                        ctx.item_error(&mut errors, i, item, error)?;
                        continue 'items;
                    }
                }
            }
            for rule in &matching {
                let port = rule.to_string();
                out.get_mut(&port).expect("port exists").push(item.clone());
                sources.record(&port, (0, i), None);
            }
            if matching.is_empty() && cfg.fallback {
                out.get_mut(FALLBACK)
                    .expect("port exists")
                    .push(item.clone());
                sources.record(FALLBACK, (0, i), None);
            }
        }
        debug_assert!(!out.contains_key(MAIN));
        ctx.record_sources(sources);
        Ok(NodeResult::with_errors(out, errors))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtin::test_support::{ctx, port};

    fn adults() -> Value {
        json!({ "conditions": { "conditions": [
            { "left": "{{ $json.age }}", "operator": "gte", "right": "18" }
        ] } })
    }

    fn people() -> Items {
        vec![
            json!({ "age": 12 }),
            json!({ "age": 30 }),
            json!({ "age": 18 }),
        ]
    }

    #[tokio::test]
    async fn random_value_smoke_flow_samples_and_splits_every_roll() {
        let bundle: Value = serde_json::from_str(include_str!(
            "../../../../examples/node-smoke-tests/74-random-values-and-ranges.json"
        ))
        .unwrap();
        let registry = crate::Registry::with_builtins(&crate::BuiltinOptions::default());
        let nodes = bundle["flows"][0]["definition"]["nodes"]
            .as_array()
            .unwrap();
        let run = async |id: &str, items: Items| {
            let step = nodes.iter().find(|node| node["id"] == id).unwrap();
            let node = registry.get(step["type"].as_str().unwrap()).unwrap();
            node.check_config(&step["config"]).unwrap();
            node.execute(ctx(&step["config"], items)).await.unwrap()
        };
        let total = port(run("total", vec![json!({})]).await, MAIN);
        let values = port(run("values", total.clone()).await, MAIN);
        let again = port(run("values", total).await, MAIN);
        for field in ["id", "eventId"] {
            assert_ne!(values[0][field], again[0][field], "{field}");
        }
        // Six digits stay text, including leading zeros.
        assert_eq!(values[0]["code"].as_str().unwrap().len(), 6);
        assert!((1..=100).contains(&values[0]["roll"].as_i64().unwrap()));

        let pages = port(run("pages", values.clone()).await, MAIN);
        let offsets: Vec<_> = pages.iter().map(|page| page["offset"].clone()).collect();
        assert_eq!(json!(offsets), json!([0, 100, 200]));

        let rolls = port(run("rolls", values).await, MAIN);
        for (id, expected) in [
            ("sample", &[("true", 10), ("false", 90)][..]),
            ("split", &[("0", 70), ("1", 20), ("fallback", 10)]),
        ] {
            for (output, count) in expected {
                let items = port(run(id, rolls.clone()).await, output);
                assert_eq!(items.len(), *count, "{id} {output}");
            }
        }
    }

    #[tokio::test]
    async fn typed_orders_route_with_nested_conditions_and_rule_local_conversion() {
        let group = json!({"combinator":"and","conditions":[
            {"left":"{{ $json.tags }}","operator":"arrayContains","right":"\"priority\""},
            {"combinator":"or","conditions":[
                {"left":"{{ $json.dueAt }}","operator":"dateTimeBefore","right":"2026-04-01T08:30:00Z"},
                {"left":"{{ $json.customer }}","operator":"objectIsEmpty"}
            ]}
        ]});
        let orders:Items=(0..5).map(|i|json!({
            "tags":if i==4 {json!([])} else {json!(["priority"])},
            "dueAt":if i==0||i==4 {"2026-04-01T10:00:00+02:00"} else {"2026-04-01T12:00:00Z"},
            "customer":match i{2=>json!({}),3=>json!({"email":null}),_=>json!({"email":"a@example.test"})}
        })).collect();
        let cfg = json!({"conditions":group});
        let expected = vec![orders[0].clone(), orders[2].clone()];
        assert_eq!(
            port(
                Filter.execute(ctx(&cfg, orders.clone())).await.unwrap(),
                "main"
            ),
            expected
        );
        let NodeResult::Output(ports) = If.execute(ctx(&cfg, orders.clone())).await.unwrap() else {
            panic!()
        };
        assert_eq!(ports["true"], expected);
        assert_eq!(ports["false"].len(), 3);
        let rule = |convert| {
            json!({"conditions":{"convertTypes":convert,"conditions":[{"combinator":"and","conditions":[
                {"left":"{{ $json.line_count }}","operator":"numberGt","right":"4"}
            ]}]}})
        };
        for mode in ["first", "all"] {
            let cfg = json!({"rules":[rule(false),rule(true)],"fallback":true,"mode":mode});
            let items = [json!(5), json!("5"), json!(4), json!("4x"), Value::Null]
                .map(|v| json!({"line_count":v}))
                .to_vec();
            let NodeResult::Output(ports) = Switch.execute(ctx(&cfg, items)).await.unwrap() else {
                panic!()
            };
            assert_eq!(ports["0"].len(), 1);
            assert_eq!(ports["1"].len(), if mode == "first" { 1 } else { 2 });
            assert_eq!(ports["fallback"].len(), 3);
        }
    }

    #[test]
    fn typed_validation_reports_paths() {
        for leaf in [
            json!({"left":"5","operator":"numberGt"}),
            json!({"left":"5","operator":"numberGt","right":"5x"}),
            json!({"left":"5","operator":"unknown"}),
            json!({"combinator":"and","conditions":[],"convertTypes":true}),
        ] {
            let cfg = json!({"rules":[{},{"conditions":{"conditions":[leaf]}}]});
            assert!(
                Switch
                    .check_config(&cfg)
                    .unwrap_err()
                    .contains("rules.2.conditions.1")
            );
        }
        assert!(
            If.check_config(&json!({"conditions":{"convertTypes":"true"}}))
                .is_err()
        );
    }

    #[tokio::test]
    async fn if_routes_items() {
        let config = adults();
        let out = If.execute(ctx(&config, people())).await.unwrap();
        let NodeResult::Output(ports) = out else {
            panic!()
        };
        assert_eq!(ports["true"].len(), 2);
        assert_eq!(ports["false"], vec![json!({ "age": 12 })]);
    }

    #[tokio::test]
    async fn filter_keeps_matches() {
        let config = adults();
        let out = Filter.execute(ctx(&config, people())).await.unwrap();
        assert_eq!(port(out, "main").len(), 2);
    }

    #[tokio::test]
    async fn switch_routes_with_fallback() {
        let config = json!({
            "fallback": true,
            "rules": [
                { "conditions": { "conditions": [{ "left": "{{ $json.age }}", "operator": "lt", "right": "13" }] } },
                { "conditions": { "conditions": [{ "left": "{{ $json.age }}", "operator": "lt", "right": "20" }] } }
            ]
        });
        assert_eq!(Switch.output_ports(&config), vec!["0", "1", "fallback"]);
        let NodeResult::Output(ports) = Switch.execute(ctx(&config, people())).await.unwrap()
        else {
            panic!()
        };
        assert_eq!(ports["0"], vec![json!({ "age": 12 })]);
        assert_eq!(ports["1"], vec![json!({ "age": 18 })]);
        assert_eq!(ports["fallback"], vec![json!({ "age": 30 })]);

        let mut all = config.clone();
        all["mode"] = json!("all");
        let NodeResult::Output(ports) = Switch.execute(ctx(&all, people())).await.unwrap() else {
            panic!()
        };
        assert_eq!(ports["1"].len(), 2);
    }

    #[tokio::test]
    async fn nested_conditions_route_and_preserve_short_circuiting() {
        let group = json!({
            "combinator":"and", "conditions":[
                {"combinator":"or", "conditions":[
                    {"left":"{{ $json.age }}","operator":"gte","right":"18"},
                    {"left":"{{ $json.age }}","operator":"lt","right":"13"},
                    {"left":"unused","operator":"regex","right":"["}
                ]},
                {"left":"{{ $json.age }}","operator":"isNotEmpty"}
            ]
        });
        let filters = json!({"conditions":group});
        assert!(
            serde_json::from_value::<Vec<wormation_expr::Condition>>(
                filters["conditions"]["conditions"].clone()
            )
            .is_err()
        );
        let output = If.execute(ctx(&filters, people())).await.unwrap();
        let NodeResult::Output(ports) = output else {
            panic!("expected routed items")
        };
        assert_eq!(ports["true"], people());
        assert!(ports["false"].is_empty());
        assert_eq!(
            port(Filter.execute(ctx(&filters, people())).await.unwrap(), MAIN),
            people()
        );
        assert!(
            Filter
                .execute(ctx(&filters, vec![json!({"age":14})]))
                .await
                .is_err()
        );

        let mut switch = json!({
            "fallback":true, "rules":[
                {"name":"Combined","conditions":{"combinator":"and","conditions":[
                    filters["conditions"].clone(), {"left":"{{ $json.age }}","operator":"gt","right":"20"}
                ]}},
                {"name":"Adult","conditions":adults()["conditions"].clone()}
            ]
        });
        for (mode, second) in [
            ("first", vec![json!({"age":18})]),
            ("all", vec![json!({"age":30}), json!({"age":18})]),
        ] {
            switch["mode"] = json!(mode);
            assert_eq!(Switch.output_ports(&switch), ["0", "1", "fallback"]);
            let NodeResult::Output(ports) = Switch.execute(ctx(&switch, people())).await.unwrap()
            else {
                panic!("expected routed items")
            };
            assert_eq!(ports["0"], [json!({"age":30})]);
            assert_eq!(ports["1"], second);
            assert_eq!(ports["fallback"], [json!({"age":12})]);
        }

        let malformed = json!({"conditions":{"conditions":[{"combinator":"or","conditions":[]}]}});
        assert!(
            If.check_config(&malformed)
                .unwrap_err()
                .contains("conditions.1")
        );
        let legacy = json!({"conditions":{"combinator":"or","conditions":[]}});
        assert_eq!(
            port(Filter.execute(ctx(&legacy, people())).await.unwrap(), MAIN),
            people()
        );
    }
}
