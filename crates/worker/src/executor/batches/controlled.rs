use super::*;
use chrono::DateTime;
use sha2::{Digest, Sha256};
use subflow::{Check, Control, Mode, Output};
use wormation_expr::{Scope, render, render_required_value, render_value};

pub(super) struct Resume {
    pub control: Control,
    pub progress: subflows::BatchProgress,
    pub attempt: i32,
    pub deadline: DateTime<Utc>,
}

fn offset(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_str()?.parse().ok())
        .filter(|v| *v >= 0)
}

fn token(control: &Control, value: &Value) -> Result<Value, &'static str> {
    if control.target == "offset" {
        return offset(value).map(Value::from).ok_or("invalid offset");
    }
    if let Some(text) = value.as_str() {
        if !text.is_empty() && text.len() <= 65536 && !text.contains("{{") {
            return Ok(value.clone());
        }
    } else if value.is_number() && control.target != "cursor" {
        return Ok(if control.target.starts_with("query.") {
            Value::String(value.to_string())
        } else {
            value.clone()
        });
    }
    Err("invalid continuation value")
}

impl Execution<'_> {
    pub(super) async fn execute_controlled(
        &self,
        node: &Node,
        edges: &[&Edge],
        resume: Resume,
        trace: &mut trace::Capture<'_>,
    ) -> anyhow::Result<Step> {
        let Resume {
            control,
            progress,
            attempt,
            deadline,
        } = resume;
        let n = progress.enqueued;
        let limit = self.limits.max_node_output_bytes;
        let Some((mut body, terminal)) = inline_body(self.definition, node)? else {
            return Ok(Step::Failed("Missing loop body".into()));
        };
        let paging = control.mode == Mode::Pagination;
        let source = if paging { &control.source } else { &terminal };
        let fail = |reason: &str| {
            Step::Failed(format!(
                "Loop {} source {source}, iteration {}: {reason}",
                node.id,
                n.max(1)
            ))
        };
        if progress.failed > 0 {
            return Ok(fail("child failed or was cancelled"));
        }
        if progress.output_bytes > limit as i64 {
            return Ok(fail("last result exceeds the byte limit"));
        }
        let input = wormation_queue::PostgresExecutionStore(self.pool)
            .read_input_batch(
                self.tenant,
                self.claim.id,
                edges,
                queue::BatchWindow {
                    offset: 0,
                    limit: 1,
                    byte_limit: limit as i64,
                },
            )
            .await?;
        if input.total != 1 {
            return Ok(fail("expected exactly one seed item"));
        }
        let Some(seed) = input.items.and_then(|mut items| items.pop()) else {
            return Ok(fail("seed too large"));
        };
        if !seed.is_object() {
            return Ok(fail("expected a seed object"));
        }
        let mut next = seed.clone();
        let mut rows = 0;
        let mut result = Vec::new();
        let mut current = None;
        let mut proceed = true;
        let keys = wormation_expr::kv_references(&node.kind, &node.config)?;
        let Ok(kv) =
            wormation_db::kv::snapshot(self.pool, self.tenant, self.info.manual, &keys).await
        else {
            return Ok(fail("KV storage unavailable"));
        };
        let scope = Scope {
            kv: Some(&kv),
            timezone: self.info.timezone,
            variables: self.info.variables,
            ..Scope::bare(self.info.run_id, &seed)
        };
        let boolean = |value: &Value| {
            render(
                &control.condition,
                &scope.item(value, std::slice::from_ref(value), 0),
            )
            .ok()
            .and_then(|v| v.as_bool())
        };
        if n > 0 {
            let saved =
                subflows::iteration(self.pool, self.tenant, self.claim.id, &node.id, attempt)
                    .await?;
            rows = saved.rows;
            if rows > MAX_BATCH_ITEMS as i64 {
                return Ok(fail("item limit exceeded"));
            }
            let Some(sqlx::types::Json(item)) = saved.control.filter(|item| item.is_object())
            else {
                return Ok(fail("expected exactly one bounded control object"));
            };
            if let Some(output) = saved.output {
                result = output.0;
            }
            if paging || control.check == Check::Until {
                let Some(value) = boolean(&item) else {
                    return Ok(fail("condition must return a boolean"));
                };
                proceed = if paging { value } else { !value };
            }
            if proceed {
                let scope = scope.item(&item, std::slice::from_ref(&item), 0);
                if paging {
                    let Ok(value) = render(&control.next_value, &scope) else {
                        return Ok(fail("cannot evaluate continuation"));
                    };
                    let value = match token(&control, &value) {
                        Ok(v) => v,
                        Err(reason) => return Ok(fail(reason)),
                    };
                    if control.target == "offset" && offset(&value) <= saved.offset {
                        return Ok(fail("SQL offset did not advance"));
                    }
                    let Some(step) = body.nodes.iter_mut().find(|step| step.id == *source) else {
                        return Ok(fail("missing source"));
                    };
                    if control
                        .parameter(&mut step.config, Some(value.clone()))
                        .is_err()
                    {
                        return Ok(fail("invalid target"));
                    }
                    current = Some(value);
                } else {
                    next = match &control.next_input {
                        None => item,
                        Some(mapping) => match render_required_value(mapping, &scope, limit) {
                            Ok(value) if value.is_object() => value,
                            _ => return Ok(fail("next input must be an object")),
                        },
                    };
                }
            }
        } else if paging {
            let Some(step) = body.nodes.iter_mut().find(|step| step.id == *source) else {
                return Ok(fail("missing source"));
            };
            let mut config = step.config.clone();
            let initial = control
                .parameter(&mut config, None)
                .map_err(anyhow::Error::msg)?;
            // The source sees a one-item child run, whereas control expressions
            // use the original seed object as $run.input.
            let child_input = json!([seed]);
            let initial_scope = Scope {
                run_input: &child_input,
                ..scope
            };
            let Ok(initial) = render_value(
                &initial,
                &initial_scope.item(&seed, std::slice::from_ref(&seed), 0),
            ) else {
                return Ok(fail("invalid initial parameter"));
            };
            current = if initial.is_null() || initial == "" {
                (control.target == "offset").then(|| json!(0))
            } else {
                match token(&control, &initial) {
                    Ok(v) => Some(v),
                    Err(reason) => return Ok(fail(reason)),
                }
            };
        }
        if !paging && control.check == Check::While {
            let Some(value) = boolean(&next) else {
                return Ok(fail("condition must return a boolean"));
            };
            proceed = value;
        }
        let preview = self.preview_loops.contains(node.id.as_str());
        if !proceed || preview {
            let (port, items) = if preview {
                ("body", if proceed { vec![next] } else { vec![] })
            } else if control.output == Output::Last {
                (MAIN, result)
            } else {
                let mut summary = json!({"iterations":n,"completed":true});
                if paging && control.port == "page" {
                    summary["itemsProcessed"] = json!(rows);
                }
                (MAIN, vec![summary])
            };
            return self
                .store_output(
                    node,
                    PortItems::from([(port.into(), items)]),
                    BTreeMap::new(),
                    queue::NodeCompletion::default(),
                    trace,
                    Some(self.pool.begin().await?),
                )
                .await;
        }
        if n >= control.max_iterations as i32 {
            return Ok(fail("maximum iterations exceeded"));
        }
        if rows >= MAX_BATCH_ITEMS as i64 {
            return Ok(fail("item limit exhausted with more work remaining"));
        }
        if serde_json::to_vec(&next)?.len() + 2 > limit {
            return Ok(fail("next input exceeds byte limit"));
        }
        let delay_ms = if n == 0 { 0 } else { control.pause_ms as i64 };
        if Utc::now() + Duration::milliseconds(delay_ms) >= deadline {
            return Ok(fail("loop deadline exceeded"));
        }
        trace.flush(self, &node.id).await;
        let binding = subflows::Binding {
            source,
            port: if paging { &control.port } else { MAIN },
            hash: current
                .as_ref()
                .map(|v| Sha256::digest(v.to_string()).to_vec()),
            offset: current.as_ref().and_then(offset),
            byte_limit: limit as i64,
        };
        match subflows::dispatch_inline(
            self.pool,
            subflows::InlineWave {
                claim: self.claim,
                tenant: self.tenant,
                node: &node.id,
                attempt,
                offset: n,
                body: &body,
                result_node: &terminal,
                inputs: &[json!([next])],
                collect: control.output == Output::Last,
                delay_ms,
                deadline,
                binding: Some(binding),
            },
        )
        .await
        {
            Ok(()) => Ok(Step::Halt(Outcome::Suspended)),
            Err(subflows::Error::Database(error)) => Err(error.into()),
            Err(error) => Ok(fail(&error.to_string())),
        }
    }
}
