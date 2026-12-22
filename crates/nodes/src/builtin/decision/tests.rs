use super::*;
use crate::{ItemParents, LineageContext, PortParents, builtin::test_support::ctx};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use wormation_ai::{Decision, Error};

fn single() -> Config {
    Config::parse(
        &json!({"model":"fixture","credential":"id","question":"Spam?","input":"{{ $json.id }}"}),
        true,
    )
    .unwrap()
}

#[test]
fn yes_no_boundaries_and_same_single_question() {
    let mut cfg = single();
    cfg.validate().unwrap();
    let multi = Config::parse(
        &json!({"questions":[{"name":"decision","type":"predicate","instructions":"Spam?"}]}),
        false,
    )
    .unwrap();
    assert_eq!(json!(cfg.questions), json!(multi.questions));
    for (p, normal, threshold) in [
        (0.93, "true", "true"),
        (0.8, "true", "true"),
        (0.799999, "true", "uncertain"),
        (0.6, "true", "uncertain"),
        (0.5, "true", "uncertain"),
        (0.35, "false", "uncertain"),
        (0.2, "false", "false"),
        (0.20001, "false", "uncertain"),
        (0.05, "false", "false"),
    ] {
        let a = json!({"decision":{"probability":p}});
        cfg.uncertain_output = false;
        assert_eq!(cfg.port(&a).unwrap(), normal);
        cfg.uncertain_output = true;
        assert_eq!(cfg.port(&a).unwrap(), threshold);
    }
    let refusal = json!({"decision":{"type":"refusal","answer":null}});
    assert_eq!(cfg.port(&refusal).unwrap(), "uncertain");
    cfg.uncertain_output = false;
    assert!(cfg.port(&refusal).is_err());
}

#[test]
fn choices_route_by_probability_and_validate_literals() {
    let value = json!({"credential":"id","model":"test","routeBy":"team","questions":[
        {"name":"team","type":"choice","instructions":"{{ $json.subject }}","options":[{"value":"billing"},{"value":"tech","description":"{{ $json.description }}"}]},
        {"name":"score","type":"score","instructions":"rate","levels":[{"label":"low"},{"label":"high"}]}]});
    let mut cfg = Config::parse(&value, false).unwrap();
    cfg.validate().unwrap();
    for enabled in [false, true] {
        cfg.uncertain_output = enabled;
        for (i, key) in ["billing", "tech"].iter().enumerate() {
            let mut answer =
                json!({"team":{"answer":key,"confidence":0.1},"score":{"type":"refusal"}});
            let fallback = if enabled {
                "uncertain".to_owned()
            } else {
                i.to_string()
            };
            assert_eq!(cfg.port(&answer).unwrap(), fallback);
            answer["team"]["probabilities"][*key] = json!(0.799999);
            assert_eq!(cfg.port(&answer).unwrap(), fallback);
            answer["team"]["probabilities"][*key] = json!(0.8);
            assert_eq!(cfg.port(&answer).unwrap(), i.to_string());
        }
        let refusal = json!({"team":{"type":"refusal"}});
        assert_eq!(
            cfg.port(&refusal).ok().as_deref(),
            enabled.then_some("uncertain")
        );
    }
    cfg.route_by.clear();
    assert_eq!(cfg.ports(), ["main"]);
    assert_eq!(
        cfg.port(&json!({"team":{"type":"refusal"}})).unwrap(),
        "main"
    );
    for (path, bad) in [
        ("/questions/0/name", "1bad"),
        ("/questions/1/name", "team"),
        ("/routeBy", "score"),
        ("/routeBy", "missing"),
        ("/questions/0/options/0/value", "tech"),
        ("/questions/1/levels/0/label", "{{ $json }}"),
        ("/model", "{{ $json }}"),
        ("/questions/0/options/0/value", "{{ $json }}"),
    ] {
        let mut v = value.clone();
        *v.pointer_mut(path).unwrap() = json!(bad);
        assert!(
            Config::parse(&v, false).unwrap().validate().is_err(),
            "{path}"
        );
    }
}

#[derive(Default)]
struct Fixture {
    active: AtomicUsize,
    peak: AtomicUsize,
    calls: AtomicUsize,
}

#[tokio::test]
async fn mixed_questions_render_once_and_only_route_the_selected_answer() {
    struct Mixed(AtomicUsize);
    #[async_trait::async_trait]
    impl DecisionModel for Mixed {
        async fn decide(
            &self,
            model: &str,
            input: &str,
            qs: &[Question],
        ) -> Result<Decision, Error> {
            assert_eq!(model, "test");
            assert_eq!(input, "Invoice");
            assert_eq!(qs.len(), 3);
            assert_eq!(qs[0].instructions, "Spam: Invoice?");
            let QuestionKind::Choice { options } = &qs[1].kind else {
                panic!()
            };
            assert_eq!(options[0].description, "Invoice help");
            let QuestionKind::Score { levels } = &qs[2].kind else {
                panic!()
            };
            assert_eq!(levels[1].description, "High: Invoice");
            self.0.fetch_add(1, SeqCst);
            Ok(Decision {
                usage: Usage::default(),
                answers: Ok(json!({
                    "spam":{"type":"predicate","probability":0.2,"answer":false},
                    "team":{"type":"choice","answer":"billing","probabilities":{"billing":0.8}},
                    "severity":{"type":"refusal","answer":null}
                })),
            })
        }
    }
    let fixture = Mixed(AtomicUsize::new(0));
    let mut cfg=Config::parse(&json!({
        "credential":"id","model":"test","input":"{{ $json.title }}","outputField":"result",
        "uncertainOutput":true,"questions":[
            {"type":"predicate","name":"spam","instructions":"Spam: {{ $json.title }}?"},
            {"type":"choice","name":"team","instructions":"Which team?","options":[{"value":"billing","description":"{{ $json.title }} help"},{"value":"tech"}]},
            {"type":"score","name":"severity","instructions":"Rate","levels":[{"label":"low"},{"label":"high","description":"High: {{ $json.title }}"}]}
        ]
    }),false).unwrap();
    for (route, port) in [("", "main"), ("spam", "false"), ("team", "0")] {
        cfg.route_by = route.into();
        cfg.validate().unwrap();
        let context = ctx(
            &Value::Null,
            vec![json!({"title":"Invoice","result":false})],
        );
        let NodeResult::Ai { output, errors, .. } =
            cfg.run(false, &fixture, context).await.unwrap()
        else {
            panic!()
        };
        assert!(errors.is_empty());
        assert_eq!(output.len(), 1);
        assert_eq!(output[port][0]["result"]["severity"]["type"], "refusal");
        assert_eq!(output[port][0]["result"].as_object().unwrap().len(), 3);
    }
    assert_eq!(fixture.0.load(SeqCst), 3);
}
#[async_trait::async_trait]
impl DecisionModel for Fixture {
    async fn decide(&self, _: &str, input: &str, qs: &[Question]) -> Result<Decision, Error> {
        assert_eq!(qs.len(), 1);
        self.calls.fetch_add(1, SeqCst);
        self.peak
            .fetch_max(self.active.fetch_add(1, SeqCst) + 1, SeqCst);
        let index = input.parse::<u64>().unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(10 - index)).await;
        self.active.fetch_sub(1, SeqCst);
        Ok(Decision {
            usage: Usage {
                model: "resolved".into(),
                input_tokens: 2,
                ..Default::default()
            },
            answers: if index == 2 {
                Err(Error::Response("malformed"))
            } else {
                Ok(json!({"decision":{"probability":0.9,"answer":true}}))
            },
        })
    }
}

#[tokio::test]
async fn bounded_ordered_lineage_errors_cancellation_and_usage() {
    let cfg = single();
    for collect in [false, true] {
        let fixture = Fixture::default();
        let mut context = ctx(
            &Value::Null,
            (0..9).map(|id| json!({"id":id,"decision":"old"})).collect(),
        );
        context.collect_item_errors = collect;
        let mut parents = PortParents::new();
        let outputs = Default::default();
        context.lineage = Some(LineageContext {
            parents: &mut parents,
            linked: wormation_expr::LinkedItems {
                lineage: &[],
                outputs: &outputs,
            },
        });
        let NodeResult::Ai {
            output,
            errors,
            usage,
        } = cfg.run(true, &fixture, context).await.unwrap()
        else {
            panic!()
        };
        let calls = if collect { 9 } else { 4 };
        assert_eq!(fixture.calls.load(SeqCst), calls);
        assert_eq!(fixture.peak.load(SeqCst), 4);
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].origin, Some((0, 2)));
        assert_eq!(usage.input_tokens, 2 * calls as u64);
        assert_eq!(usage.model, "resolved");
        for (pos, i) in (0..calls).filter(|i| *i != 2).enumerate() {
            assert_eq!(output["true"][pos]["id"], i);
            assert_eq!(output["true"][pos]["decision"]["answer"], true);
            assert_eq!(parents["true"][pos], ItemParents::One((0, i)));
        }
    }
    let fixture = Fixture::default();
    let context = ctx(&Value::Null, vec![json!({"id":0})]);
    context.cancellation.cancel();
    assert!(cfg.run(true, &fixture, context).await.is_err());
    assert_eq!(fixture.calls.load(SeqCst), 0);
}
