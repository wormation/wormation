use super::{
    Edge, Execution, MAIN, Node, NodeContext, NodeError, NodeResult, Outcome, PortItems, RunStatus,
    Step, Utc, Value, expired, queue, trace,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use wormation_db::node_cache::{Fill, Pending, Scope};
use wormation_engine::cache::{Config, MAX_BYTES, MAX_ITEMS};
use wormation_nodes::{Lookup, LookupResult};

#[derive(Serialize, Deserialize)]
struct ChainOutput {
    items: Vec<Value>,
    ancestry: BTreeMap<String, String>,
}

// A binary handle points into a run's retention lifecycle and cannot be
// replayed as a durable value in a different run.
fn contains_binary(value: &Value) -> bool {
    match value {
        Value::Array(values) => values.iter().any(contains_binary),
        Value::Object(object) => {
            object.get("binary").is_some_and(|v| v["id"].is_string())
                || object.values().any(contains_binary)
        }
        _ => false,
    }
}

// Only an explicit $run.input reference can be keyed across runs. For
// $run.id and ambiguous spellings, keep the current run's identity.
#[derive(Default, Ord, PartialOrd, Eq, PartialEq)]
enum RunDependency {
    #[default]
    None,
    Input,
    Identity,
}

fn run_dependency(value: &Value) -> RunDependency {
    match value {
        Value::Array(values) => values.iter().map(run_dependency).max().unwrap_or_default(),
        Value::Object(object) => object
            .values()
            .map(run_dependency)
            .max()
            .unwrap_or_default(),
        Value::String(text) => text
            .split("$run")
            .skip(1)
            .map(|tail| {
                if tail.starts_with(".input") {
                    RunDependency::Input
                } else {
                    RunDependency::Identity
                }
            })
            .max()
            .unwrap_or_default(),
        _ => RunDependency::None,
    }
}

#[test]
fn cache_distinguishes_run_input_from_run_specific_output() {
    use serde_json::json;
    assert!(matches!(
        run_dependency(&json!({"value":"{{ $json.sku }}"})),
        RunDependency::None
    ));
    assert!(matches!(
        run_dependency(&json!(["{{ $run.input.sku }}"])),
        RunDependency::Input
    ));
    assert!(matches!(
        run_dependency(&json!({"parts":["{{ $run.input }}", "{{ $run.id }}"]})),
        RunDependency::Identity
    ));
    assert!(contains_binary(
        &json!({"files":[{"binary":{"id":"file","size":10}}]})
    ));
    assert!(!contains_binary(&json!({"id":"order","binary":false})));
}

struct KeyWriter(Sha256);

impl std::io::Write for KeyWriter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.0.update(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
tokio::task_local! {
    pub(super) static FIXTURE: std::sync::Arc<dyn Fn(&reqwest::Request)->Result<LookupResult,String> + Send + Sync>;
}

impl Execution<'_> {
    // Security-sensitive database changes remove the scope in the same
    // transaction (reset_cache_access). External secret versions cannot be
    // observed that way, so these steps always take the regular execution path.
    async fn reusable_chain(&self, steps: &[&Node], hit: bool) -> anyhow::Result<bool> {
        for step in steps.iter().filter(|n| !n.disabled) {
            let Some(implementation) = self.registry.resolve(step) else {
                return Ok(false);
            };
            if step.kind.starts_with("devlink.")
                || matches!(
                    step.kind.as_str(),
                    "core.network"
                        | "core.workspaceFiles"
                        | "core.workflowGit"
                        | "integration.sshCommand"
                )
                || !implementation.allows_cached_output(&step.config).await
            {
                return Ok(false);
            }
            if step.kind.starts_with("ai.")
                && wormation_db::ai::budget_error(self.pool, self.tenant)
                    .await?
                    .is_some()
            {
                return Ok(false);
            }
            let Ok(credentials) = self.registry.node_credentials(step) else {
                return Ok(false);
            };
            for reference in credentials {
                let address = wormation_credentials::Address {
                    tenant: self.tenant,
                    credential: reference.id,
                };
                let Some(meta) = wormation_db::credentials::get(self.pool, address).await? else {
                    return Ok(false);
                };
                if meta.protected_only
                    || !meta.external_fields.is_empty()
                    || !meta.managed_fields.is_empty()
                {
                    return Ok(false);
                }
                // Provider accounts can be linked to several versions. Match
                // the referenced type against today's exact recipe grants.
                let compatible = if meta.kind.starts_with("plugin:") {
                    wormation_db::credentials::kinds(self.pool, self.tenant, Some(&[reference.id]))
                        .await?
                        .get(&reference.id)
                        .is_some_and(|types| {
                            types.iter().any(|t| reference.allowed_types.contains(t))
                        })
                } else {
                    reference.allowed_types.contains(&meta.kind)
                };
                if !compatible || (hit && self.credentials.resolve(reference.id).await.is_err()) {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    pub(super) async fn execute_cached_chain(
        &self,
        node: &Node,
        edges: &[&Edge],
        previous: Option<&queue::NodeState>,
        trace: &mut trace::Capture<'_>,
        cfg: Config,
    ) -> anyhow::Result<Step> {
        let steps = self.definition.cache_steps(&node.id)?;
        let attempt = queue::node_started(self.pool, self.claim, &node.id).await?;
        trace.set_attempt(attempt);
        let start = trace.begin();
        let scope = self.cache_scope(node);
        let mut pending = Pending::default();
        let mut key = Vec::new();
        let mut hit = None;
        let run_dependency = steps
            .iter()
            .map(|n| run_dependency(&n.config))
            .max()
            .unwrap_or_default();
        if previous.is_some() {
            // Continue committed work without mixing in a concurrent fill
            // or transferring an earlier result to a post-clear generation.
            pending.summary.reasons.insert("resumed".into());
        } else if run_dependency == RunDependency::Identity {
            pending.summary.reasons.insert("run_identity".into());
        } else {
            // The scope already pins the complete publication. Hash the
            // ordered batch and its origins; never retain upstream items
            // while executing the body. Include ambient expression inputs.
            let mut hash = KeyWriter(Sha256::new().chain_update(b"preserve-v1"));
            let inputs = self.load_inputs(edges).await?;
            let lineage = self.input_lineage(edges).await?;
            serde_json::to_writer(
                &mut hash,
                &(
                    &inputs,
                    lineage,
                    self.info.variables,
                    self.info.timezone.to_string(),
                    (run_dependency == RunDependency::Input).then_some(self.info.input),
                ),
            )?;
            drop(inputs);
            key = hash.0.finalize().to_vec();
            let cached = scope
                .read(self.pool, std::slice::from_ref(&key), &mut pending)
                .await?
                .remove(&key);
            if pending.generation.is_some() {
                let eligible = tokio::select! {
                    result = self.wait_for_cancel() => {
                        result?;
                        return Ok(Step::Halt(Outcome::Cancelled));
                    }
                    _ = super::wait_until(self.deadline) => return Ok(Step::Failed(super::RUN_TIMEOUT.into())),
                    check = self.reusable_chain(&steps, cached.is_some()) => check?,
                };
                if !eligible {
                    pending.generation = None;
                    pending.summary.reasons.insert("access_check".into());
                } else if cached.is_some() {
                    // Resolving a credential can refresh it. Never serve a
                    // value selected before the access checks in that case.
                    let generation = pending.generation.take();
                    let current = scope
                        .read(self.pool, std::slice::from_ref(&key), &mut pending)
                        .await?
                        .remove(&key);
                    if generation == pending.generation {
                        hit = current;
                    } else {
                        pending.generation = None;
                        pending.summary.reasons.insert("generation_changed".into());
                    }
                }
            }
        }

        let result = if let Some(value) = hit {
            pending.summary.hits = 1;
            serde_json::from_value::<ChainOutput>(value)?
        } else {
            let prior: HashMap<_, _> = if previous.is_some() {
                queue::node_states(self.pool, self.tenant, self.claim.id)
                    .await?
                    .into_iter()
                    .map(|state| (state.node_id.clone(), state))
                    .collect()
            } else {
                HashMap::new()
            };
            let mut incoming = edges.to_vec();
            let mut last = None;
            for step in &steps {
                if queue::cancel_requested(self.pool, self.claim).await? {
                    return Ok(Step::Halt(Outcome::Cancelled));
                }
                let state = prior.get(&step.id);
                let count = match state.map(|s| s.status) {
                    Some(RunStatus::Succeeded | RunStatus::Skipped) => {
                        state.map_or(0, |s| s.count(MAIN))
                    }
                    Some(RunStatus::Failed) => {
                        return Ok(Step::Failed(format!("Cache step `{}` failed", step.id)));
                    }
                    _ if incoming.is_empty() => {
                        queue::node_skipped(self.pool, self.claim, &step.id).await?;
                        0
                    }
                    _ => match Box::pin(self.step_node(step, &incoming, state, None)).await? {
                        Step::Completed(counts, _) => counts.get(MAIN).copied().unwrap_or(0),
                        Step::Halt(outcome) => return Ok(Step::Halt(outcome)),
                        Step::Failed(error) => {
                            queue::node_failed(self.pool, self.claim, &step.id, &error).await?;
                            return Ok(Step::Failed(format!("Cache step `{}` failed", step.id)));
                        }
                    },
                };
                last = Some(&step.id);
                incoming = self
                    .definition
                    .edges
                    .iter()
                    .filter(|e| count > 0 && e.from == step.id)
                    .collect();
            }
            let last = last.ok_or_else(|| anyhow::anyhow!("Empty Cache body"))?;
            let output = Edge::new(last, &node.id);
            let items = self
                .load_inputs(&[&output])
                .await?
                .remove(MAIN)
                .unwrap_or_default();
            let ancestry = self
                .input_lineage(&[&output])
                .await?
                .into_iter()
                .map(|(port, rows)| Ok((port, serde_json::to_string(&rows)?)))
                .collect::<serde_json::Result<_>>()?;
            let result = ChainOutput { items, ancestry };
            if pending.generation.is_some() {
                let ids: HashSet<_> = steps.iter().map(|n| n.id.as_str()).collect();
                let errors = queue::node_states(self.pool, self.tenant, self.claim.id)
                    .await?
                    .iter()
                    .any(|s| s.error_count > 0 && ids.contains(s.node_id.as_str()));
                if errors {
                    pending.summary.reasons.insert("step_errors".into());
                } else if result.items.iter().any(contains_binary) {
                    pending.summary.reasons.insert("binary_reference".into());
                } else {
                    // Bound the staging buffer even for a large successful
                    // output which can still be passed downstream.
                    let mut buffer = vec![0u8; MAX_BYTES];
                    let mut writer = std::io::Cursor::new(buffer.as_mut_slice());
                    if serde_json::to_writer(&mut writer, &result).is_ok() {
                        let length = writer.position() as usize;
                        buffer.truncate(length);
                        pending.summary.misses = 1;
                        pending.fills.push(Fill {
                            digest: key,
                            result: String::from_utf8(buffer)?,
                            deadline: Utc::now()
                                + chrono::Duration::seconds(cfg.ttl_seconds.into()),
                        });
                    } else {
                        pending.summary.reasons.insert("too_large".into());
                    }
                }
            }
            if pending.fills.is_empty() {
                pending.summary.bypasses = 1;
            }
            result
        };
        trace.end("execute", start);
        let mut tx = self.pool.begin().await?;
        scope.checkpoint(&mut tx, pending, cfg.ttl_seconds).await?;
        if expired(self.deadline) {
            return Ok(Step::Failed(super::RUN_TIMEOUT.into()));
        }
        self.store_output(
            node,
            PortItems::from([(MAIN.into(), result.items)]),
            result.ancestry,
            queue::NodeCompletion::default(),
            trace,
            Some(tx),
        )
        .await
    }

    pub(super) fn cache_scope<'a>(&self, node: &'a Node) -> Scope<'a> {
        Scope {
            tenant: self.tenant,
            flow: self.flow,
            node: &node.id,
            claim: self.claim,
        }
    }

    pub(super) async fn lookup(
        &self,
        node: &Node,
        mut ctx: NodeContext<'_>,
    ) -> Result<(NodeResult, Pending, u32), NodeError> {
        let body = self
            .definition
            .cache_body(&node.id)
            .ok_or_else(|| NodeError::Config("Missing Cache request".into()))?;
        let cfg = Config::parse(&node.config).map_err(NodeError::Config)?;
        let lookup = Lookup::new(&body.config).map_err(NodeError::Config)?;
        let mut items = ctx.pass_through_main();
        if items.len() > MAX_ITEMS {
            return Err(NodeError::Execution(
                "Cache accepts 100 items at a time. Split the input upstream.".into(),
            ));
        }
        let mut requests = Vec::with_capacity(items.len());
        let mut keys = HashSet::new();
        let mut prefix = Sha256::new();
        // Sort objects explicitly even if a dependency enables preserve_order.
        // Preserve query order and type (a URL conflates 7 and "7").
        let mut identity = serde_json::json!([
            "cache-v1",
            node.kind,
            node.behavior_version,
            node.id,
            node.config,
            body.kind,
            body.behavior_version,
            body.id,
            body.config
        ]);
        identity.sort_all_objects();
        prefix.update(identity.to_string());
        for (index, item) in items.iter().enumerate() {
            let input = cfg.project(item, index).map_err(NodeError::Config)?;
            let req = lookup.prepare(&input).map_err(NodeError::Config)?;
            let mut key = serde_json::json!([input, req.method().as_str(), req.url().as_str()]);
            key.sort_all_objects();
            let digest = prefix
                .clone()
                .chain_update(key.to_string())
                .finalize()
                .to_vec();
            keys.insert(digest.clone());
            requests.push((req, digest));
        }
        #[cfg(test)]
        let fixture = FIXTURE.try_with(Clone::clone).ok();
        #[cfg(test)]
        let needs_dns = fixture.is_none();
        #[cfg(not(test))]
        let needs_dns = true;
        if needs_dns {
            lookup.authorize().await.map_err(NodeError::Execution)?;
        }
        let mut pending = Pending::default();
        let hits = self
            .cache_scope(node)
            .read(
                self.pool,
                &keys.into_iter().collect::<Vec<_>>(),
                &mut pending,
            )
            .await
            .map_err(|_| NodeError::Execution("Cache storage unavailable".into()))?;
        let mut fresh = HashMap::<Vec<u8>, (Value, chrono::DateTime<Utc>)>::new();
        let mut bytes = 2usize;
        for (index, (item, (req, key))) in items.iter_mut().zip(requests).enumerate() {
            let stats = &mut pending.summary;
            let product = if let Some(value) = hits.get(&key) {
                stats.hits += 1;
                value.clone()
            } else if let Some((value, _)) = fresh.get(&key).filter(|(_, end)| *end > Utc::now()) {
                stats.reused += 1;
                value.clone()
            } else {
                #[cfg(test)]
                let response = if let Some(call) = &fixture {
                    call(&req)
                } else {
                    lookup.fetch(req).await
                };
                #[cfg(not(test))]
                let response = lookup.fetch(req).await;
                let LookupResult { body, freshness } = response.map_err(NodeError::Execution)?;
                let result = body.to_string();
                let policy = if pending.generation.is_none() {
                    Err("bypass")
                } else if result.len() > MAX_BYTES {
                    Err("too_large")
                } else {
                    freshness.and_then(|end| (end > Utc::now()).then_some(end).ok_or("expired"))
                };
                match policy {
                    Ok(deadline) => {
                        stats.misses += 1;
                        fresh.insert(key.clone(), (body.clone(), deadline));
                        pending.fills.push(Fill {
                            digest: key,
                            result,
                            deadline,
                        });
                    }
                    Err(reason) => {
                        stats.bypasses += 1;
                        if reason != "bypass" {
                            stats.reasons.insert(reason.into());
                        }
                    }
                }
                body
            };
            item[&cfg.result_field] = product;
            bytes += item.to_string().len() + usize::from(index > 0);
            if bytes > self.limits.max_node_output_bytes {
                return Err(NodeError::Execution(
                    "Cache result exceeds the node output limit".into(),
                ));
            }
        }
        Ok((NodeResult::main(items), pending, cfg.ttl_seconds))
    }
}
