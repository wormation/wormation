use std::time::Duration;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Request, Response, Status};
use wormation_app::{flows, run_trace, runs};
use wormation_assistant::{self as plan, Purpose};
use wormation_auth::Scope;
use wormation_credentials::Address;
use wormation_db::{Uuid, assistant as jobs, credentials};
use wormation_engine::FlowDefinition;

use super::{
    app_err,
    convert::{definition_from_pb, definition_to_pb},
    db_err, parse_id,
    pb::{self, assistant_service_server::AssistantService},
};
use crate::{AppState, auth};

pub struct AssistantApi {
    state: AppState,
}

impl AssistantApi {
    pub fn new(state: AppState) -> Self {
        Self { state }
    }

    async fn run_context(
        &self,
        tenant: Uuid,
        flow: Uuid,
        input: &pb::ChatRequest,
        include_data: bool,
        explain: bool,
    ) -> Result<(Option<Value>, Vec<pb::AssistantTraceNode>), Status> {
        if input.run_id.is_empty() {
            return Ok((None, Vec::new()));
        }
        let run = parse_id(&input.run_id)?;
        let Some((run, nodes)) = runs::state(&self.state.pool, tenant, run)
            .await
            .map_err(app_err)?
            .filter(|(run, _)| run.flow_id == flow)
        else {
            return Err(Status::not_found("execution not found for this flow"));
        };
        let focus = if input.node_id.is_empty() {
            nodes
                .iter()
                .find(|node| node.status == wormation_db::RunStatus::Failed)
                .map(|node| node.node_id.as_str())
        } else {
            Some(input.node_id.as_str())
        };
        let (trace, evidence) = if explain {
            let page = run_trace::list(&self.state.pool, tenant, run.id, "", 4, focus)
                .await
                .map_err(app_err)?;
            trace_context(page)
        } else {
            (Value::Null, Vec::new())
        };
        let sample = if let Some(node) = focus.filter(|_| include_data) {
            let page = runs::node_data(
                &self.state.pool,
                &self.state.registry,
                tenant,
                runs::Page {
                    run: run.id,
                    node,
                    side: runs::Side::Input,
                    source: "",
                    port: "",
                    offset: 0,
                    limit: 1,
                    max_item_bytes: Some(2048),
                },
            )
            .await
            .map_err(app_err)?;
            page.items
        } else {
            Value::Null
        };
        let node_statuses: Vec<_> = nodes
            .iter()
            .take(100)
            .map(|node| {
                json!({
                    "id": node.node_id,
                    "status": node.status.as_str(),
                    "error": node.error.as_deref().map(|message| clip(message, 512)),
                })
            })
            .collect();
        Ok((
            Some(json!({
                "status": run.status.as_str(), "error": run.error.as_deref().map(|message| clip(message, 512)),
                "nodes": node_statuses, "focus": focus, "input_sample": sample, "trace": trace,
            })),
            evidence,
        ))
    }
}

fn trace_context(mut page: run_trace::Page) -> (Value, Vec<pb::AssistantTraceNode>) {
    let mut evidence = Vec::<pb::AssistantTraceNode>::new();
    let mut include = |id: &str, name: &str| {
        if !evidence.iter().any(|entry| entry.node_id == id) {
            evidence.push(pb::AssistantTraceNode {
                node_id: id.into(),
                name: name.into(),
            });
        }
    };
    for rank in page.slowest.iter().chain(&page.slowest_delays) {
        include(&rank.node_id, &rank.name);
    }
    for node in &mut page.nodes {
        if node.elapsed.is_some() || !node.segments.is_empty() {
            include(&node.node_id, &node.name);
        }
        node.segments_truncated |= node.segments.len() > 4;
        node.segments.truncate(4);
        node.output_items = None;
    }
    (
        json!({
            "queue": page.queue, "elapsed_ms": page.elapsed_ms, "active": page.active,
            "detailed": page.detailed, "incomplete": page.incomplete, "truncated": page.truncated,
            "nodes": page.nodes, "more_nodes": page.next_cursor.is_some() || page.previous_cursor.is_some(),
            "slowest_work": page.slowest, "longest_delays": page.slowest_delays,
        }),
        evidence,
    )
}

fn clip(text: &str, chars: usize) -> String {
    text.chars().take(chars).collect()
}

fn settings(row: jobs::Settings) -> pb::AssistantSettings {
    pb::AssistantSettings {
        enabled: row.enabled_credential().is_some(),
        credential_id: row
            .credential_id
            .map(|id| id.to_string())
            .unwrap_or_default(),
        model: row.model,
        include_run_data: row.include_run_data,
    }
}

fn snapshot_hash(
    name: &str,
    draft: &FlowDefinition,
    timezone: wormation_expr::Tz,
) -> sha2::digest::Output<Sha256> {
    Sha256::digest(serde_json::to_vec(&(name, draft, timezone)).expect("flow serializes"))
}

fn proposed_draft(
    registry: &wormation_nodes::Registry,
    mut base: pb::Flow,
    draft: &FlowDefinition,
    operations: Vec<flows::Patch>,
    timezone: wormation_expr::Tz,
) -> Result<Option<(pb::Flow, pb::AssistantPinMapping)>, plan::Error> {
    let plan::ReviewedProposal {
        name,
        graph,
        pin_owners,
    } = plan::reviewed_proposal(registry, &base.name, draft, operations, timezone)?;
    if name == base.name && graph == *draft {
        return Ok(None);
    }
    let (nodes, edges) = definition_to_pb(graph);
    base.name = name;
    base.nodes = nodes;
    base.edges = edges;
    let entries = pin_owners
        .into_iter()
        .map(
            |(current_id, original_id)| pb::assistant_pin_mapping::Entry {
                original_id,
                current_id,
            },
        )
        .collect();
    Ok(Some((base, pb::AssistantPinMapping { entries })))
}

fn decode(row: jobs::Status) -> Result<plan::Result, Status> {
    let result = row
        .result
        .ok_or_else(|| Status::failed_precondition("proposal is unavailable"))?;
    serde_json::from_value(result.0)
        .map_err(|_| Status::internal("could not load assistant result"))
}

#[tonic::async_trait]
impl AssistantService for AssistantApi {
    async fn get_assistant_settings(
        &self,
        request: Request<pb::GetAssistantSettingsRequest>,
    ) -> Result<Response<pb::GetAssistantSettingsResponse>, Status> {
        auth::session_user(&request)?;
        let tenant = auth::tenant(&request)?;
        let row = jobs::settings(&self.state.pool, tenant)
            .await
            .map_err(db_err)?;
        Ok(Response::new(pb::GetAssistantSettingsResponse {
            settings: Some(settings(row)),
            credential_types: wormation_ai::CHAT_CREDENTIALS
                .iter()
                .map(ToString::to_string)
                .collect(),
        }))
    }

    async fn save_assistant_settings(
        &self,
        request: Request<pb::SaveAssistantSettingsRequest>,
    ) -> Result<Response<pb::SaveAssistantSettingsResponse>, Status> {
        auth::session_user(&request)?;
        let tenant = auth::tenant(&request)?;
        let input = request
            .into_inner()
            .settings
            .ok_or_else(|| Status::invalid_argument("settings are required"))?;
        let credential_id = if input.credential_id.is_empty() {
            None
        } else {
            let credential = parse_id(&input.credential_id)?;
            let kind = credentials::get(&self.state.pool, Address { tenant, credential })
                .await
                .map_err(db_err)?
                .ok_or_else(|| Status::not_found("AI credential not found"))?
                .kind;
            if !wormation_ai::CHAT_CREDENTIALS.contains(&kind.as_str()) {
                return Err(Status::invalid_argument("select an AI provider credential"));
            }
            Some(credential)
        };
        let model = input.model.trim().to_owned();
        if model.len() > 200 {
            return Err(Status::invalid_argument("model name exceeds 200 bytes"));
        }
        if input.enabled && (credential_id.is_none() || model.is_empty()) {
            return Err(Status::invalid_argument(
                "select a provider credential and a default model to enable the flow assistant",
            ));
        }
        let row = jobs::Settings {
            credential_id,
            model,
            include_run_data: input.include_run_data,
            enabled: input.enabled,
        };
        jobs::save_settings(&self.state.pool, tenant, &row)
            .await
            .map_err(db_err)?;
        Ok(Response::new(pb::SaveAssistantSettingsResponse {
            settings: Some(settings(row)),
        }))
    }

    type ChatStream = ReceiverStream<Result<pb::ChatResponse, Status>>;

    async fn chat(
        &self,
        request: Request<pb::ChatRequest>,
    ) -> Result<Response<Self::ChatStream>, Status> {
        super::require_behavior_client(&request, self.state.registry.versioned_writes())?;
        let user = auth::session_user(&request)?;
        let tenant = auth::tenant(&request)?;
        if !request.get_ref().run_id.is_empty()
            && !auth::principal(&request)?.allows(Scope::RunsRead)
        {
            return Err(Status::permission_denied(
                "execution inspection is not permitted",
            ));
        }
        let input = request.into_inner();
        let pool = &self.state.pool;
        let settings = jobs::settings(pool, tenant).await.map_err(db_err)?;
        let credential = settings.enabled_credential().ok_or_else(|| {
            Status::failed_precondition("the flow assistant is disabled for this tenant")
        })?;
        if self.state.credential_key.is_none() {
            return Err(Status::failed_precondition(
                "encrypted credentials are unavailable",
            ));
        }
        let history = input
            .history
            .iter()
            .rev()
            .take(6)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .filter(|turn| matches!(turn.role.as_str(), "user" | "assistant"))
            .map(|turn| json!({"role": turn.role, "text": clip(&turn.text, 2048)}))
            .collect();
        let skill = input.purpose == pb::AssistantPurpose::Skill as i32;
        if skill != input.skill.is_some() {
            return Err(Status::invalid_argument(
                "skill context requires skill mode",
            ));
        }
        let (prompt, context) = if let Some(s) = input.skill {
            if input.draft.is_some()
                || !input.upgrades.is_empty()
                || !input.run_id.is_empty()
                || !input.node_id.is_empty()
                || !input.documentation_url.is_empty()
                || !input.guide_text.is_empty()
            {
                return Err(Status::invalid_argument(
                    "skill requests accept only skill text and conversation",
                ));
            }
            let prompt = plan::skill::prompt(
                plan::skill::Context {
                    name: s.name,
                    description: s.description,
                    instructions: s.instructions,
                    aliases: s.aliases,
                    name_locked: s.name_locked,
                },
                input.prompt,
                history,
            )
            .map_err(|e| Status::invalid_argument(e.to_string()))?;
            (prompt, None)
        } else if input.purpose == pb::AssistantPurpose::Guide as i32 {
            if input.draft.is_some()
                || !input.upgrades.is_empty()
                || !input.run_id.is_empty()
                || !input.node_id.is_empty()
                || !input.documentation_url.is_empty()
                || input.guide_text.trim().is_empty()
            {
                return Err(Status::invalid_argument(
                    "guide questions require only page help and a message",
                ));
            }
            let prompt = plan::guide_prompt(&input.prompt, &input.guide_text, history)
                .map_err(|error| Status::invalid_argument(error.to_string()))?;
            (prompt, None)
        } else {
            if !input.guide_text.is_empty() {
                return Err(Status::invalid_argument("page help requires guide mode"));
            }
            let purpose = match pb::AssistantPurpose::try_from(input.purpose) {
                Ok(pb::AssistantPurpose::Edit) => Purpose::Edit,
                Ok(pb::AssistantPurpose::Explain) => Purpose::Explain,
                Ok(pb::AssistantPurpose::Expression) => Purpose::Expression,
                Ok(pb::AssistantPurpose::Configure) => Purpose::Configure,
                Ok(pb::AssistantPurpose::PluginUpgrade) => Purpose::PluginUpgrade,
                Ok(pb::AssistantPurpose::Code) => Purpose::Code,
                _ => return Err(Status::invalid_argument("select an assistant purpose")),
            };
            let base = input
                .draft
                .as_ref()
                .ok_or_else(|| Status::invalid_argument("draft is required"))?;
            let flow = parse_id(&base.id)?;
            let draft = definition_from_pb(base)?;
            let saved = flows::get(pool, tenant, flow).await.map_err(app_err)?;
            let timezone = match base.settings.as_ref().and_then(|s| s.timezone.as_deref()) {
                Some(zone) => super::expressions::draft_timezone(pool, tenant, Some(zone)).await?,
                None => saved
                    .settings
                    .draft_timezone(pool, tenant)
                    .await
                    .map_err(db_err)?,
            };
            let explain = matches!(purpose, Purpose::Explain);
            let code = matches!(purpose, Purpose::Code);
            if code && !input.run_id.is_empty() {
                return Err(Status::invalid_argument(
                    "script requests do not accept a run",
                ));
            }
            let (run, trace_evidence) = self
                .run_context(tenant, flow, &input, settings.include_run_data, explain)
                .await?;
            let docs = if matches!(purpose, Purpose::Configure)
                && !input.documentation_url.trim().is_empty()
            {
                Some(
                    plan::fetch_documentation(input.documentation_url.trim())
                        .await
                        .map_err(|error| Status::invalid_argument(error.to_string()))?,
                )
            } else {
                None
            };
            let registry = self.state.tenant_nodes_nonblocking(tenant, None).await?;
            let prompt = if matches!(purpose, Purpose::PluginUpgrade) {
                let pins = input
                    .upgrades
                    .iter()
                    .map(|s| (s.source.as_str(), s.target.as_str()))
                    .collect::<Vec<_>>();
                plan::upgrade_prompt(&registry, &pins)
            } else if code {
                plan::code_prompt(&draft, &input.node_id, &input.prompt, history)
            } else {
                plan::prompt_in_zone(
                    &registry,
                    &plan::Request {
                        purpose,
                        prompt: input.prompt,
                        name: base.name.clone(),
                        draft: if explain && run.is_some() {
                            FlowDefinition::default()
                        } else {
                            draft.clone()
                        },
                        run,
                        documentation: docs,
                        history,
                    },
                    timezone,
                )
            }
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
            (
                prompt,
                Some(FlowContext {
                    timezone,
                    flow,
                    base: base.clone(),
                    draft,
                    registry,
                    trace_evidence,
                    code,
                    allow_patch: matches!(purpose, Purpose::Edit | Purpose::Configure),
                    check_expression: matches!(
                        purpose,
                        Purpose::Expression | Purpose::Edit | Purpose::Configure
                    ),
                }),
            )
        };
        let draft_hash = context
            .as_ref()
            .map(|ctx| snapshot_hash(&ctx.base.name, &ctx.draft, ctx.timezone));
        let submission = jobs::submit(
            pool,
            jobs::Submit {
                tenant,
                user,
                flow: context.as_ref().map(|ctx| ctx.flow),
                kind: if skill {
                    jobs::JobKind::Skill
                } else if context.is_some() {
                    jobs::JobKind::Flow
                } else {
                    jobs::JobKind::Guide
                },
                credential,
                model: &settings.model,
                include_run_data: settings.include_run_data,
                draft_hash: draft_hash.as_ref().map_or(&[], |hash| hash.as_slice()),
                prompt: &prompt,
                allow_patch: context.as_ref().is_some_and(|ctx| ctx.allow_patch),
            },
        )
        .await
        .map_err(db_err)?;
        let job = match submission {
            jobs::Submission::Queued(job) => job,
            jobs::Submission::AtCapacity => {
                return Err(Status::resource_exhausted(
                    "too many pending assistant requests",
                ));
            }
            jobs::Submission::SettingsChanged => {
                return Err(Status::failed_precondition(
                    "flow assistant settings changed; reload and try again",
                ));
            }
        };
        let pool = pool.clone();
        let (sender, receiver) = mpsc::channel(4);
        tokio::spawn(async move {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(85);
            let mut last = String::new();
            loop {
                let result = match jobs::status(&pool, tenant, user, job).await {
                    Ok(Some(row)) => {
                        if row.status == last {
                            None
                        } else {
                            last.clone_from(&row.status);
                            Some(event(job, row, context.as_ref()))
                        }
                    }
                    Ok(None) => Some(Err(Status::not_found("assistant request no longer exists"))),
                    Err(error) => Some(Err(db_err(error))),
                };
                if let Some(result) = result {
                    let done = result.as_ref().map_or(true, |r| {
                        matches!(r.status.as_str(), "succeeded" | "failed")
                    });
                    if sender.send(result).await.is_err() || done {
                        return;
                    }
                }
                tokio::select! {
                    _ = sender.closed() => return,
                    _ = tokio::time::sleep_until(deadline) => {
                        let _ = sender.send(Err(Status::deadline_exceeded("assistant request timed out"))).await;
                        return;
                    }
                    _ = tokio::time::sleep(Duration::from_millis(300)) => {}
                }
            }
        });
        Ok(Response::new(ReceiverStream::new(receiver)))
    }

    async fn apply_proposal(
        &self,
        request: Request<pb::ApplyProposalRequest>,
    ) -> Result<Response<pb::ApplyProposalResponse>, Status> {
        super::require_behavior_client(&request, self.state.registry.versioned_writes())?;
        let user = auth::session_user(&request)?;
        let tenant = auth::tenant(&request)?;
        let input = request.into_inner();
        let job = parse_id(&input.job_id)?;
        let base = input
            .draft
            .ok_or_else(|| Status::invalid_argument("draft is required"))?;
        let draft = definition_from_pb(&base)?;
        let row = jobs::status(&self.state.pool, tenant, user, job)
            .await
            .map_err(db_err)?
            .ok_or_else(|| Status::not_found("assistant proposal not found"))?;
        if row.kind != jobs::JobKind::Flow || row.flow_id != Some(parse_id(&base.id)?) {
            return Err(Status::not_found(
                "assistant proposal not found for this flow",
            ));
        }
        let pool = &self.state.pool;
        let timezone = match base.settings.as_ref().and_then(|s| s.timezone.as_deref()) {
            Some(zone) => super::expressions::draft_timezone(pool, tenant, Some(zone)).await?,
            None => flows::get(pool, tenant, parse_id(&base.id)?)
                .await
                .map_err(app_err)?
                .settings
                .draft_timezone(pool, tenant)
                .await
                .map_err(db_err)?,
        };
        if row.draft_hash != snapshot_hash(&base.name, &draft, timezone).as_slice() {
            return Err(Status::failed_precondition(
                "the draft changed; request a fresh proposal",
            ));
        }
        let result = decode(row)?;
        if result.reply.operations.is_empty() {
            return Err(Status::failed_precondition(
                "assistant response did not propose a change",
            ));
        }
        let registry = self.state.tenant_nodes(tenant, None).await?;
        let (draft, mapping) =
            proposed_draft(&registry, base, &draft, result.reply.operations, timezone)
                .map_err(|error| Status::invalid_argument(error.to_string()))?
                .ok_or_else(|| {
                    Status::failed_precondition("the proposal does not change the draft")
                })?;
        Ok(Response::new(pb::ApplyProposalResponse {
            draft: Some(draft),
            pin_mapping: Some(mapping),
        }))
    }
}

struct FlowContext {
    timezone: wormation_expr::Tz,
    flow: Uuid,
    registry: wormation_nodes::Registry,
    base: pb::Flow,
    draft: FlowDefinition,
    allow_patch: bool,
    check_expression: bool,
    code: bool,
    trace_evidence: Vec<pb::AssistantTraceNode>,
}

fn event(
    id: Uuid,
    row: jobs::Status,
    context: Option<&FlowContext>,
) -> Result<pb::ChatResponse, Status> {
    let mut response = pb::ChatResponse {
        job_id: id.to_string(),
        status: row.status.clone(),
        message: row.error.clone().unwrap_or_default(),
        ..Default::default()
    };
    if row.status == "succeeded" {
        if row.kind == jobs::JobKind::Skill {
            let review: plan::skill::Review = row
                .result
                .and_then(|v| serde_json::from_value(v.0).ok())
                .ok_or_else(|| Status::internal("could not load skill review"))?;
            response.message = review.answer;
            response.skill_proposal = review.proposal.map(|p| pb::SkillProposal {
                name: p.name,
                description: p.description,
                instructions: p.instructions,
            });
            return Ok(response);
        }
        let result = decode(row)?;
        let Some(FlowContext {
            timezone,
            registry,
            base,
            draft,
            allow_patch,
            check_expression,
            code,
            trace_evidence,
            ..
        }) = context
        else {
            response.message = result.reply.answer;
            return Ok(response);
        };
        if *code {
            response.message = result.reply.answer;
            response.code = result
                .reply
                .code
                .filter(|code| code.len() <= plan::MAX_SCRIPT_BYTES)
                .unwrap_or_default();
            return Ok(response);
        }
        response.trace_nodes = trace_evidence
            .iter()
            .filter(|node| result.reply.trace_node_ids.contains(&node.node_id))
            .cloned()
            .collect();
        response.expression = result
            .reply
            .expression
            .filter(|expression| expression.len() <= 16_384)
            .unwrap_or_default();
        if *check_expression
            && !response.expression.is_empty()
            && let Some(warning) = wormation_expr::date_formats::proposal_warning_in_zone(
                &response.expression,
                *timezone,
            )
        {
            response.expression.clear();
            response.status = "failed".into();
            response.message = format!("{warning} Ask again or open Format codes.");
            return Ok(response);
        }
        if !*allow_patch {
            response.message = result.reply.answer;
        } else if result.reply.operations.is_empty() {
            response.message = "No draft changes were proposed. The canvas is unchanged.".into();
            if let Some(question) = result.reply.question.filter(|text| !text.trim().is_empty()) {
                response.message.push_str("\n\n");
                response.message.push_str(&clip(question.trim(), 2048));
            }
        } else {
            match proposed_draft(
                registry,
                base.clone(),
                draft,
                result.reply.operations,
                *timezone,
            ) {
                Ok(Some((draft, mapping))) => {
                    response.message =
                        "A proposal is ready. Review it and select Apply to draft to update the canvas."
                            .into();
                    response.proposal = Some(draft);
                    response.pin_mapping = Some(mapping);
                }
                Ok(None) => {
                    response.message =
                        "The proposal makes no changes. The canvas is unchanged.".into();
                }
                Err(error) => {
                    response.status = "failed".into();
                    response.message = format!(
                        "The canvas is unchanged. The proposed draft did not validate: {error}"
                    );
                }
            }
        }
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wormation_nodes::{BuiltinOptions, Registry};

    #[test]
    fn edit_events_report_actual_draft_changes() {
        let registry = Registry::with_builtins(&BuiltinOptions::default());
        let (nodes, edges) = definition_to_pb(flows::default_definition());
        let base = pb::Flow {
            name: "Original".into(),
            nodes,
            edges,
            ..Default::default()
        };
        let draft = definition_from_pb(&base).unwrap();
        let event_for = |operations, allow_patch| {
            let row = jobs::Status {
                status: "succeeded".into(),
                flow_id: Some(Uuid::nil()),
                kind: jobs::JobKind::Flow,
                draft_hash: vec![],
                result: Some(sqlx::types::Json(json!({
                    "reply": {
                        "answer": "I added a node to the canvas.",
                        "operations": operations,
                    },
                    "usage": wormation_ai::Usage::default(),
                }))),
                error: None,
            };
            let ctx = FlowContext {
                timezone: wormation_expr::Tz::UTC,
                registry: registry.clone(),
                flow: Uuid::nil(),
                base: base.clone(),
                draft: draft.clone(),
                allow_patch,
                check_expression: true,
                code: false,
                trace_evidence: vec![],
            };
            event(Uuid::nil(), row, Some(&ctx)).unwrap()
        };

        for (operations, status) in [
            (json!([]), "succeeded"),
            (json!([{"op": "rename", "name": "Original"}]), "succeeded"),
            (
                json!([{"op": "add_node", "type": "unknown", "after": "start"}]),
                "failed",
            ),
        ] {
            let response = event_for(operations, true);
            assert_eq!(response.status, status);
            assert!(response.proposal.is_none());
            assert!(response.message.contains("The canvas is unchanged."));
            assert!(!response.message.contains("I added"));
        }

        let operation =
            json!([{"op": "add_node", "type": "core.noop", "id": "next", "after": "start"}]);
        let response = event_for(operation.clone(), true);
        assert!(response.message.contains("Apply to draft"));
        let preview = response.proposal.unwrap();
        assert!(preview.nodes.iter().any(|node| node.id == "next"));
        assert!(preview.edges.iter().any(|edge| edge.to == "next"));
        assert!(!base.nodes.iter().any(|node| node.id == "next"));

        assert!(event_for(operation, false).proposal.is_none());
    }

    #[test]
    fn code_events_return_a_bounded_script_without_a_draft_change() {
        let event_for = |code: String| {
            let row = jobs::Status {
                status: "succeeded".into(),
                flow_id: Some(Uuid::nil()),
                kind: jobs::JobKind::Flow,
                draft_hash: vec![],
                result: Some(sqlx::types::Json(json!({
                    "reply": {
                        "answer": "Adds a position.", "code": code, "expression": "ignored",
                        "operations": [{"op": "rename", "name": "Ignored"}],
                    },
                    "usage": wormation_ai::Usage::default(),
                }))),
                error: None,
            };
            let ctx = FlowContext {
                timezone: wormation_expr::Tz::UTC,
                registry: Registry::with_builtins(&BuiltinOptions::default()),
                flow: Uuid::nil(),
                base: pb::Flow::default(),
                draft: flows::default_definition(),
                allow_patch: false,
                check_expression: false,
                code: true,
                trace_evidence: vec![],
            };
            event(Uuid::nil(), row, Some(&ctx)).unwrap()
        };
        let response = event_for("return items;".into());
        assert_eq!(response.message, "Adds a position.");
        assert_eq!(response.code, "return items;");
        assert!(response.proposal.is_none() && response.expression.is_empty());
        assert!(event_for("x".repeat(64 * 1024 + 1)).code.is_empty());
    }
}
