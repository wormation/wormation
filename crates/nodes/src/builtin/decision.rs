use super::{ai::record_error, descriptor};
use crate::{
    CredentialField, HttpOptions, MAIN, Node, NodeContext, NodeDescriptor, NodeError, NodeResult,
    PortItems, Registry, util::schema,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashSet, sync::Arc};
use wormation_ai::{Client, DECISION_CREDENTIALS, DecisionModel, Question, QuestionKind, Usage};
use wormation_expr::{Scope, render_string};

struct Decide {
    single: bool,
    network: HttpOptions,
    http: reqwest::Client,
}
#[cfg(test)]
mod tests;

pub fn register(registry: &mut Registry, network: &HttpOptions) {
    for single in [true, false] {
        registry.register(Arc::new(Decide {
            single,
            network: network.clone(),
            http: network.authenticated_client(),
        }));
    }
}

#[derive(Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Config {
    credential: String,
    model: String,
    input: String,
    question: String,
    questions: Vec<Question>,
    route_by: String,
    uncertain_output: bool,
    min_probability: f64,
    output_field: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            credential: String::new(),
            model: String::new(),
            input: "{{ $json }}".into(),
            question: String::new(),
            questions: vec![],
            route_by: String::new(),
            uncertain_output: false,
            min_probability: 0.8,
            output_field: "decision".into(),
        }
    }
}

fn literal(s: &str) -> bool {
    !s.trim().is_empty() && !wormation_expr::is_template(s)
}
fn template(text: &str) -> bool {
    let mut valid = true;
    wormation_expr::map_templates(text, |expr| {
        valid &= wormation_expr::check_syntax(expr.trim()).is_ok();
        String::new()
    })
    .is_ok()
        && valid
}

impl Config {
    fn parse(value: &Value, single: bool) -> Result<Self, String> {
        let mut cfg: Self = serde_json::from_value(value.clone())
            .map_err(|_| "Check the decision fields and question types.")?;
        if single {
            cfg.route_by = "decision".into();
            cfg.questions = vec![Question {
                name: cfg.route_by.clone(),
                instructions: std::mem::take(&mut cfg.question),
                kind: QuestionKind::Predicate,
            }];
        }
        Ok(cfg)
    }

    fn validate(&self) -> Result<(), String> {
        if !literal(&self.model)
            || self.model.len() > 200
            || !literal(&self.credential)
            || !literal(&self.output_field)
        {
            return Err(
                "Select a provider and enter a literal decision model and output field.".into(),
            );
        }
        if self.input.trim().is_empty() || !template(&self.input) {
            return Err("Enter a valid decision input.".into());
        }
        if !(1..=32).contains(&self.questions.len()) {
            return Err("Add 1–32 questions.".into());
        }
        let mut names = HashSet::new();
        for (index, q) in self.questions.iter().enumerate() {
            let n = index + 1;
            if q.name.len() > 64
                || !q.name.starts_with(|c: char| c.is_ascii_alphabetic())
                || !q
                    .name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                || !names.insert(&q.name)
            {
                return Err(format!(
                    "Question {n} needs a unique name starting with a letter (up to 64 letters, digits or underscores)."
                ));
            }
            if q.instructions.trim().is_empty() || !template(&q.instructions) {
                return Err(format!("Check the instructions for question {n}."));
            }
            let mut keys = HashSet::new();
            let valid = match &q.kind {
                QuestionKind::Predicate => true,
                QuestionKind::Choice { options } => {
                    (2..=50).contains(&options.len())
                        && options.iter().all(|o| {
                            literal(&o.value) && keys.insert(&o.value) && template(&o.description)
                        })
                }
                QuestionKind::Score { levels } => {
                    (2..=10).contains(&levels.len())
                        && levels.iter().all(|l| {
                            literal(&l.label) && keys.insert(&l.label) && template(&l.description)
                        })
                }
            };
            if !valid {
                return Err(format!(
                    "Question {n} needs 2–50 unique literal options or 2–10 unique literal levels with valid descriptions."
                ));
            }
        }
        if !self.route_by.is_empty() {
            let lower = match self.route() {
                Some(QuestionKind::Predicate) => 0.5,
                Some(QuestionKind::Choice { .. }) => 0.,
                _ => {
                    return Err(
                        "Route by a current Yes/No or Choice question, or choose Don't route."
                            .into(),
                    );
                }
            };
            if self.uncertain_output
                && !(self.min_probability > lower && self.min_probability <= 1.)
            {
                return Err(format!(
                    "Minimum probability must exceed {lower} and be at most 1."
                ));
            }
        }
        Ok(())
    }

    fn route(&self) -> Option<&QuestionKind> {
        self.questions
            .iter()
            .find(|q| q.name == self.route_by)
            .map(|q| &q.kind)
    }

    fn ports(&self) -> Vec<String> {
        if self.route_by.is_empty() {
            return vec![MAIN.into()];
        }
        let mut ports = match self.route() {
            Some(QuestionKind::Predicate) => vec!["true".into(), "false".into()],
            Some(QuestionKind::Choice { options }) => {
                (0..options.len().min(50)).map(|i| i.to_string()).collect()
            }
            _ => return vec![],
        };
        if self.uncertain_output {
            ports.push("uncertain".into())
        }
        ports
    }

    fn port(&self, answers: &Value) -> Result<String, String> {
        if self.route_by.is_empty() {
            return Ok(MAIN.into());
        }
        let answer = &answers[&self.route_by];
        if answer["type"] == "refusal" {
            return if self.uncertain_output {
                Ok("uncertain".into())
            } else {
                Err("The model declined the routed question.".into())
            };
        }
        let (port, clear) = match self.route() {
            Some(QuestionKind::Predicate) => {
                let p = answer["probability"]
                    .as_f64()
                    .ok_or("Missing yes probability")?;
                let yes = p >= 0.5;
                // Compare No in its own direction: 1 - 0.8 can round below 0.2.
                (
                    yes.to_string(),
                    if yes {
                        p >= self.min_probability
                    } else {
                        1. - p >= self.min_probability || p <= 1. - self.min_probability
                    },
                )
            }
            Some(QuestionKind::Choice { options }) => {
                let i = options
                    .iter()
                    .position(|o| o.value == answer["answer"])
                    .ok_or("Unknown choice")?;
                let p = answer["probabilities"][&options[i].value].as_f64();
                (i.to_string(), p.is_some_and(|p| p >= self.min_probability))
            }
            _ => return Err("Missing routing question".into()),
        };
        Ok(if self.uncertain_output && !clear {
            "uncertain".into()
        } else {
            port
        })
    }

    async fn ask(
        &self,
        client: &dyn DecisionModel,
        scope: Scope<'_>,
    ) -> Result<wormation_ai::Decision, String> {
        let render = |s: &str| {
            render_string(s, &scope)
                .map_err(|_| "Could not evaluate a decision expression.".to_owned())
        };
        let input = render(&self.input)?;
        let mut questions = self.questions.clone();
        for q in &mut questions {
            q.instructions = render(&q.instructions)?;
            match &mut q.kind {
                QuestionKind::Predicate => {}
                QuestionKind::Choice { options } => {
                    for o in options {
                        o.description = render(&o.description)?
                    }
                }
                QuestionKind::Score { levels } => {
                    for l in levels {
                        l.description = render(&l.description)?
                    }
                }
            }
        }
        client
            .decide(self.model.trim(), &input, &questions)
            .await
            .map_err(|e| e.to_string())
    }

    async fn run(
        &self,
        single: bool,
        client: &dyn DecisionModel,
        mut ctx: NodeContext<'_>,
    ) -> Result<NodeResult, NodeError> {
        let items = ctx.take_main();
        let base = ctx.scope();
        let mut output = PortItems::new();
        let mut errors = vec![];
        let mut usage = Usage::default();
        let mut lineage = ctx.output_sources();
        // A bounded batch drains every started call on failure and joins in input order.
        for start in (0..items.len()).step_by(4) {
            let calls = (start..items.len().min(start + 4))
                .map(|i| self.ask(client, base.item(&items[i], &items, i)));
            let replies = tokio::select! {
                biased;
                _=ctx.cancellation.cancelled()=>return Err(NodeError::Execution("Decision cancelled".into())),
                replies=futures_util::future::join_all(calls)=>replies,
            };
            for (offset, reply) in replies.into_iter().enumerate() {
                let index = start + offset;
                let item = &items[index];
                let result = reply.and_then(|d| {
                    usage.add(d.usage);
                    let mut answers = d.answers.map_err(|e| e.to_string())?;
                    let port = self.port(&answers)?;
                    let mut row = item.clone();
                    row[&self.output_field] = if single {
                        answers["decision"].take()
                    } else {
                        answers
                    };
                    lineage.record(&port, (0, index), None);
                    output.entry(port).or_default().push(row);
                    Ok(())
                });
                if let Err(e) = result {
                    record_error(&ctx, &mut errors, index, item, e)
                }
            }
            if !ctx.collect_item_errors && !errors.is_empty() {
                break;
            }
        }
        ctx.record_sources(lineage);
        Ok(NodeResult::Ai {
            output,
            errors,
            usage,
        })
    }
}

#[async_trait::async_trait]
impl Node for Decide {
    fn descriptor(&self) -> NodeDescriptor {
        let mut fields = vec![
            schema::field("credential", "AI provider", "credential"),
            json!({"name":"model","label":"Decision model","type":"aiModel","required":true,"purpose":"decision"}),
            json!({"name":"input","label":"Input","type":"text","default":"{{ $json }}","expression":true}),
        ];
        let (kind, name, description, icon) = if self.single {
            fields.push(json!({"name":"question","label":"Question","type":"text","expression":true,"required":true}));
            (
                "ai.yesNo",
                "AI Yes/No",
                "Branch on a yes/no question with an optional uncertain output.",
                "circle-help",
            )
        } else {
            fields.push(json!({"name":"questions","label":"Questions","type":"questions","required":true,
                "default":[{"name":"decision","type":"predicate","instructions":""}],
                "minItems":1,"maxItems":32,"items":{"type":"object","required":["name","type","instructions"],
                "properties":{"name":{"type":"string","pattern":"^[A-Za-z][A-Za-z0-9_]{0,63}$"},"type":{"enum":["predicate","choice","score"]},
                "instructions":{"type":"string","expression":true},
                "options":{"type":"array","description":"Required for choice","minItems":2,"maxItems":50,"items":{"required":["value"],"properties":{"value":{"type":"string"},"description":{"type":"string","expression":true}}}},
                "levels":{"type":"array","description":"Required for score, lowest first","minItems":2,"maxItems":10,"items":{"required":["label"],"properties":{"label":{"type":"string"},"description":{"type":"string","expression":true}}}}}}}));
            fields.push(json!({"name":"routeBy","type":"string","label":"Route by","default":"","widget":"decisionRoute","description":"Name a predicate or choice question. Empty keeps one output."}));
            (
                "ai.decide",
                "AI Decide",
                "Ask yes/no, choice and score questions in one request per item.",
                "scale",
            )
        };
        fields.extend([
            json!({"name":"uncertainOutput","type":"boolean","label":"Add an \"uncertain\" output","default":false,"widget":"decisionUncertain"}),
            json!({"name":"minProbability","type":"number","label":"Minimum probability","default":0.8,"widget":"decisionMinimum"}),
            json!({"name":"outputField","type":"string","label":"Output field","default":"decision","widget":"decisionField"}),
        ]);
        let mut node = descriptor(kind, name, "AI", description, icon, schema::form(fields));
        node.credentials = &[CredentialField {
            field: "credential",
            types: DECISION_CREDENTIALS,
            required: true,
        }];
        node.dynamic_outputs = true;
        node.outputs = self.output_ports(&json!({}));
        node
    }
    fn output_ports(&self, value: &Value) -> Vec<String> {
        Config::parse(value, self.single)
            .map(|cfg| cfg.ports())
            .unwrap_or_default()
    }
    fn check_config(&self, value: &Value) -> Result<(), String> {
        Config::parse(value, self.single)?.validate()
    }
    async fn execute(&self, ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let cfg = Config::parse(ctx.config, self.single).map_err(NodeError::Config)?;
        cfg.validate().map_err(NodeError::Config)?;
        let id = cfg
            .credential
            .parse()
            .map_err(|_| NodeError::Config("Select a decision provider.".into()))?;
        let credential = ctx
            .credentials
            .resolve(id)
            .await
            .map_err(|e| NodeError::Execution(e.to_string()))?;
        let client = Client::from_credential(self.http.clone(), &credential)
            .map_err(|e| NodeError::Execution(e.to_string()))?
            .track(id, &credential.kind);
        if !self.network.allows(client.base_url()) {
            return Err(NodeError::Execution(
                wormation_ai::Error::Blocked.to_string(),
            ));
        }
        cfg.run(self.single, &client, ctx).await
    }
}
