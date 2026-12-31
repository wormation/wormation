use std::pin::Pin;
use std::time::Duration;

use tokio::sync::{broadcast, mpsc};
use tokio_stream::Stream;
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Request, Response, Status};
use wormation_app::{agent_preview, history, run_trace, runs as application};
use wormation_auth::Scope;
use wormation_db::{PgPool, Uuid, approvals, flows, queue, runs};

use super::convert::{
    definition_from_pb, definition_to_pb, node_state_to_pb, run_to_pb, settings_from_pb,
    settings_to_pb,
};
use super::pb::{self, run_service_server::RunService};
use super::{app_err, approval, db_err, parse_id};
use crate::{AppState, auth};

const DEFAULT_PAGE: i32 = 50;
const MAX_PAGE: i32 = 500;
/// WatchRun re-checks at least this often, in case a notification was lost.
const WATCH_FALLBACK: Duration = Duration::from_secs(2);

pub struct RunApi {
    state: AppState,
    channels: std::sync::Arc<wormation_notifications::Channels>,
}

fn execution_summary(stats: runs::ExecutionStats) -> pb::ExecutionSummary {
    pb::ExecutionSummary {
        expired: stats.expired,
        resolution: stats.resolution,
        total: stats.total,
        succeeded: stats.succeeded,
        failed: stats.failed,
        cancelled: stats.cancelled,
        queued: stats.queued,
        running: stats.running,
        waiting: stats.waiting,
        average_elapsed_seconds: stats.average_elapsed_seconds,
        elapsed_samples: stats.elapsed_samples,
        success_rate: stats.success_rate,
        failure_rate: stats.failure_rate,
        comparison: stats.comparison.map(|c| pb::ExecutionComparison {
            from: c.from.to_rfc3339(),
            to: c.to.to_rfc3339(),
            succeeded: c.succeeded,
            failed: c.failed,
            failure_rate: c.failure_rate,
            delta_pp: c.delta_pp,
            unavailable_reason: c.unavailable_reason.into(),
        }),
    }
}

fn log_summary(s: wormation_engine::log::LogSummary) -> pb::LogSummary {
    pb::LogSummary {
        level: s.level,
        matched: s.matched,
        unevaluated: s.unevaluated,
        message: s.message,
        truncated: s.truncated,
        examples: s
            .examples
            .into_iter()
            .map(|example| pb::LogExample {
                item_index: example.item_index,
                message: example.message,
                truncated: example.truncated,
            })
            .collect(),
    }
}

impl RunApi {
    pub fn new(
        state: AppState,
        channels: std::sync::Arc<wormation_notifications::Channels>,
    ) -> Self {
        Self { state, channels }
    }
}

/// Current run state (no item data), or `None` if the run is not visible.
async fn load_state(
    pool: &PgPool,
    tenant: Uuid,
    run_id: Uuid,
) -> Result<Option<pb::RunState>, Status> {
    let Some((run, nodes)) = application::state(pool, tenant, run_id)
        .await
        .map_err(app_err)?
    else {
        return Ok(None);
    };
    Ok(Some(run_state(run, nodes)))
}

fn run_state(run: runs::RunSummary, nodes: Vec<queue::NodeState>) -> pb::RunState {
    let mut usage = wormation_ai::Usage::default();
    for node in &nodes {
        if let Some(value) = &node.usage
            && let Ok(value) = serde_json::from_value::<wormation_ai::Usage>(value.0.clone())
        {
            usage.add(value);
        }
    }
    pb::RunState {
        run: Some(run_to_pb(run)),
        nodes: nodes.into_iter().map(node_state_to_pb).collect(),
        usage: (!usage.model.is_empty()).then_some(pb::AiUsage {
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            cost_micros: usage.cost_micros,
        }),
    }
}

fn is_final(state: &pb::RunState) -> bool {
    state
        .run
        .as_ref()
        .is_some_and(|r| matches!(r.status.as_str(), "succeeded" | "failed" | "cancelled"))
}

type WatchStream = Pin<Box<dyn Stream<Item = Result<pb::WatchRunResponse, Status>> + Send>>;

#[tonic::async_trait]
impl RunService for RunApi {
    async fn get_my_approval_summary(
        &self,
        req: Request<pb::GetMyApprovalSummaryRequest>,
    ) -> Result<Response<pb::GetMyApprovalSummaryResponse>, Status> {
        let actor = super::notifications::member(&req)?;
        let rows = wormation_db::notifications::summary(&self.state.pool, actor.tenant, actor.user)
            .await
            .map_err(db_err)?;
        let summary = rows
            .first()
            .map(|row| pb::GetMyApprovalSummaryResponse {
                pending: rows.len() as u32,
                approval_id: row.id.to_string(),
                run_id: row.run_id.to_string(),
                created_at: row
                    .created_at
                    .to_rfc3339_opts(chrono::SecondsFormat::Micros, true),
            })
            .unwrap_or_default();
        Ok(Response::new(summary))
    }

    async fn get_notification_preferences(
        &self,
        req: Request<pb::GetNotificationPreferencesRequest>,
    ) -> Result<Response<pb::GetNotificationPreferencesResponse>, Status> {
        super::notifications::preferences(&self.state.pool, &self.channels, req).await
    }

    async fn update_notification_preferences(
        &self,
        req: Request<pb::UpdateNotificationPreferencesRequest>,
    ) -> Result<Response<pb::UpdateNotificationPreferencesResponse>, Status> {
        super::notifications::update(&self.state.pool, &self.channels, req).await
    }

    async fn list_approvals(
        &self,
        req: Request<pb::ListApprovalsRequest>,
    ) -> Result<Response<pb::ListApprovalsResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let user = auth::session_user(&req)?;
        let req = req.into_inner();
        let run = (!req.run_id.is_empty())
            .then(|| parse_id(&req.run_id))
            .transpose()?;
        if req.offset > 100_000 {
            return Err(Status::invalid_argument(
                "approval inbox offset exceeds 100,000",
            ));
        }
        use approvals::InboxTab;
        use pb::ApprovalInboxTab;
        let tab = match ApprovalInboxTab::try_from(req.tab) {
            Ok(ApprovalInboxTab::Unspecified) => None,
            Ok(ApprovalInboxTab::Pending) => Some(InboxTab::Pending),
            Ok(ApprovalInboxTab::Completed) => Some(InboxTab::Completed),
            Ok(ApprovalInboxTab::Expired) => Some(InboxTab::Expired),
            Err(_) => return Err(Status::invalid_argument("Unknown approval tab.")),
        };
        let mut rows = match tab {
            Some(tab) => {
                approvals::list_tab(&self.state.pool, tenant, user, run, req.offset, tab).await
            }
            None => approvals::list(&self.state.pool, tenant, user, run, req.offset).await,
        }
        .map_err(db_err)?;
        let next_offset = (rows.len() > approvals::PAGE_SIZE)
            .then_some(req.offset + approvals::PAGE_SIZE as u32)
            .filter(|offset| *offset <= 100_000);
        rows.truncate(approvals::PAGE_SIZE);
        Ok(Response::new(pb::ListApprovalsResponse {
            approvals: rows.into_iter().map(approval::row).collect(),
            next_offset,
            tab: req.tab,
        }))
    }

    async fn get_approval_review(
        &self,
        req: Request<pb::GetApprovalReviewRequest>,
    ) -> Result<Response<pb::GetApprovalReviewResponse>, Status> {
        let row = approvals::get(
            &self.state.pool,
            auth::tenant(&req)?,
            auth::session_user(&req)?,
            parse_id(&req.get_ref().approval_id)?,
        )
        .await
        .map_err(db_err)?
        .ok_or_else(|| Status::not_found("approval not found"))?;
        Ok(Response::new(approval::review(row)?))
    }

    async fn submit_approval_decision(
        &self,
        req: Request<pb::SubmitApprovalDecisionRequest>,
    ) -> Result<Response<pb::SubmitApprovalDecisionResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let user = auth::session_user(&req)?;
        let input = req.into_inner();
        let result = approvals::submit(
            &self.state.pool,
            tenant,
            user,
            parse_id(&input.approval_id)?,
            approval::submission(input)?,
        )
        .await
        .map_err(db_err)?;
        approval::recorded(result)?;
        Ok(Response::new(pb::SubmitApprovalDecisionResponse {}))
    }

    async fn list_pending_approval_runs(
        &self,
        req: Request<pb::ListPendingApprovalRunsRequest>,
    ) -> Result<Response<pb::ListPendingApprovalRunsResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let input = req.into_inner();
        if input.offset > 100_000 {
            return Err(Status::invalid_argument("offset exceeds 100,000"));
        }
        let rows = approvals::pending_runs(
            &self.state.pool,
            tenant,
            parse_id(&input.flow_id)?,
            input.offset,
        )
        .await
        .map_err(db_err)?;
        let next_offset = (rows.len() > approvals::PAGE_SIZE)
            .then_some(input.offset + approvals::PAGE_SIZE as u32)
            .filter(|offset| *offset <= 100_000);
        Ok(Response::new(pb::ListPendingApprovalRunsResponse {
            runs: rows
                .into_iter()
                .take(approvals::PAGE_SIZE)
                .map(|(id, version, expires)| pb::PendingApprovalRun {
                    run_id: id.to_string(),
                    flow_version: version.unwrap_or_default(),
                    expires_at: expires.to_rfc3339(),
                })
                .collect(),
            next_offset,
        }))
    }

    async fn decide_approval(
        &self,
        req: Request<pb::DecideApprovalRequest>,
    ) -> Result<Response<pb::DecideApprovalResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let user = auth::session_user(&req)?;
        let req = req.into_inner();
        let decision = match pb::ApprovalDecision::try_from(req.decision) {
            Ok(pb::ApprovalDecision::Approve) => approvals::Decision::Approve,
            Ok(pb::ApprovalDecision::Reject) => approvals::Decision::Reject,
            _ => return Err(Status::invalid_argument("select Approve or Reject")),
        };
        approval::recorded(
            approvals::decide(
                &self.state.pool,
                tenant,
                user,
                parse_id(&req.approval_id)?,
                decision,
            )
            .await
            .map_err(db_err)?,
        )?;
        Ok(Response::new(pb::DecideApprovalResponse {}))
    }

    async fn preview_log(
        &self,
        req: Request<pb::PreviewLogRequest>,
    ) -> Result<Response<pb::PreviewLogResponse>, Status> {
        auth::tenant(&req)?;
        let req = req.into_inner();
        let config = serde_json::from_str(&req.config_json)
            .map_err(|_| Status::invalid_argument("Invalid Log configuration"))?;
        let item = serde_json::from_str(&req.item_json)
            .map_err(|_| Status::invalid_argument("Invalid sample object"))?;
        let summary =
            wormation_app::run_logs::preview(&config, &item, req.item_index, &req.timezone)
                .map_err(app_err)?;
        Ok(Response::new(pb::PreviewLogResponse {
            summary: Some(log_summary(summary)),
        }))
    }

    async fn list_run_logs(
        &self,
        req: Request<pb::ListRunLogsRequest>,
    ) -> Result<Response<pb::ListRunLogsResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let req = req.into_inner();
        let page = wormation_app::run_logs::list(
            &self.state.pool,
            tenant,
            parse_id(&req.run_id)?,
            &req.level,
            &req.cursor,
            req.limit,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::ListRunLogsResponse {
            entries: page
                .entries
                .into_iter()
                .map(|row| pb::RunLog {
                    node_id: row.node_id,
                    name: row.name,
                    finished_at: row.finished_at.to_rfc3339(),
                    total: row.total,
                    availability: row.availability.into(),
                    summary: row.summary.map(log_summary),
                })
                .collect(),
            next_cursor: page.next_cursor,
        }))
    }

    async fn list_run_trace(
        &self,
        req: Request<pb::ListRunTraceRequest>,
    ) -> Result<Response<pb::ListRunTraceResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let req = req.into_inner();
        let page = run_trace::list(
            &self.state.pool,
            tenant,
            parse_id(&req.run_id)?,
            &req.cursor,
            req.limit,
            Some(req.focus_node_id.as_str()).filter(|id| !id.is_empty()),
        )
        .await
        .map_err(app_err)?;
        let interval = |timing: run_trace::Interval| pb::TraceInterval {
            start_ms: timing.start_ms,
            end_ms: timing.end_ms,
        };
        let rank = |rank: run_trace::Rank| pb::TraceRank {
            node_id: rank.node_id,
            name: rank.name,
            duration_ms: rank.duration_ms,
            dominant_phase: rank.dominant_phase,
        };
        Ok(Response::new(pb::ListRunTraceResponse {
            elapsed_ms: page.elapsed_ms,
            active: page.active,
            queue: Some(interval(page.queue)),
            nodes: page
                .nodes
                .into_iter()
                .map(|node| pb::TraceNode {
                    node_id: node.node_id,
                    name: node.name,
                    kind: node.kind,
                    status: node.status.unwrap_or_default().into(),
                    reason: node.reason.unwrap_or_default().into(),
                    attempts: node.attempts,
                    output_items: node.output_items,
                    elapsed: node.elapsed.map(interval),
                    segments: node
                        .segments
                        .into_iter()
                        .map(|segment| pb::TraceSegment {
                            sequence: segment.sequence,
                            claim: segment.claim,
                            attempt: segment.attempt,
                            phases: segment
                                .phases
                                .into_iter()
                                .map(|phase| pb::TracePhase {
                                    phase: phase.phase,
                                    interval: Some(interval(phase.interval)),
                                    eligible_ms: phase.eligible_ms,
                                })
                                .collect(),
                        })
                        .collect(),
                    segments_truncated: node.segments_truncated,
                })
                .collect(),
            next_cursor: page.next_cursor.unwrap_or_default(),
            previous_cursor: page.previous_cursor.unwrap_or_default(),
            slowest: page.slowest.into_iter().map(rank).collect(),
            slowest_delays: page.slowest_delays.into_iter().map(rank).collect(),
            incomplete: page.incomplete,
            detailed: page.detailed,
            truncated: page.truncated,
        }))
    }

    async fn list_agent_steps(
        &self,
        req: Request<pb::ListAgentStepsRequest>,
    ) -> Result<Response<pb::ListAgentStepsResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let input = req.into_inner();
        let run = parse_id(&input.run_id)?;
        runs::status(&self.state.pool, tenant, run)
            .await
            .map_err(db_err)?
            .ok_or_else(|| Status::not_found("run"))?;
        let limit = if input.limit <= 0 {
            10
        } else {
            input.limit.min(20)
        };
        let (steps, total) = wormation_db::ai::trace(
            &self.state.pool,
            tenant,
            run,
            &input.node_id,
            limit.into(),
            input.offset.max(0).into(),
        )
        .await
        .map_err(db_err)?;
        Ok(Response::new(pb::ListAgentStepsResponse {
            steps: steps
                .into_iter()
                .map(|row| pb::AgentStep {
                    attempt: row.attempt,
                    item_index: row.item_index,
                    ordinal: row.ordinal,
                    recorded_at: row.recorded_at.to_rfc3339(),
                    step_json: serde_json::to_string(&row.step.0.without_provider_state())
                        .unwrap_or_default(),
                })
                .collect(),
            total,
        }))
    }

    async fn list_child_runs(
        &self,
        req: Request<pb::ListChildRunsRequest>,
    ) -> Result<Response<pb::ListChildRunsResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let input = req.into_inner();
        let parent = parse_id(&input.run_id)?;
        let limit = if input.limit <= 0 {
            20
        } else {
            input.limit.min(100)
        };
        let (children, total) = runs::children(
            &self.state.pool,
            tenant,
            parent,
            &input.node_id,
            limit.into(),
            input.offset.max(0).into(),
        )
        .await
        .map_err(db_err)?;
        Ok(Response::new(pb::ListChildRunsResponse {
            runs: children.into_iter().map(run_to_pb).collect(),
            total,
        }))
    }

    async fn get_agent_preview(
        &self,
        req: Request<pb::GetAgentPreviewRequest>,
    ) -> Result<Response<pb::GetAgentPreviewResponse>, Status> {
        let caller = super::trigger_sample::caller(auth::principal(&req)?)?;
        let input = req.get_ref();
        if input.run_id.is_empty() {
            let supported = agent_preview::supported(&self.state.pool)
                .await
                .map_err(app_err)?;
            return Ok(Response::new(pb::GetAgentPreviewResponse {
                supported,
                ..Default::default()
            }));
        }
        auth::require_scope(&req, wormation_auth::Scope::RunsRead)?;
        let result = agent_preview::state(
            &self.state.pool,
            caller.tenant,
            caller.actor,
            parse_id(&input.run_id)?,
            input.offset,
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::GetAgentPreviewResponse {
            supported: true,
            status: result.status,
            error: result.error,
            pending_json: result.pending.map(|v| v.to_string()).unwrap_or_default(),
            steps_json: result.steps.iter().map(|s| s.to_string()).collect(),
            total: result.total,
            offered_json: result.offered.to_string(),
        }))
    }

    async fn decide_agent_tool(
        &self,
        req: Request<pb::DecideAgentToolRequest>,
    ) -> Result<Response<pb::DecideAgentToolResponse>, Status> {
        let caller = super::trigger_sample::caller(auth::principal(&req)?)?;
        let input = req.into_inner();
        let sample = if input.sample_json.is_empty() {
            None
        } else {
            Some(
                serde_json::from_str(&input.sample_json)
                    .map_err(|_| Status::invalid_argument("invalid sample JSON"))?,
            )
        };
        agent_preview::decide(
            &self.state.pool,
            caller.tenant,
            caller.actor,
            agent_preview::Decision {
                run_id: parse_id(&input.run_id)?,
                pause_id: parse_id(&input.pause_id)?,
                step: input.step,
                call_id: input.call_id,
                action: input.action,
                sample,
            },
        )
        .await
        .map_err(app_err)?;
        self.state.events.wake_relay();
        Ok(Response::new(pb::DecideAgentToolResponse {}))
    }

    async fn start_run(
        &self,
        req: Request<pb::StartRunRequest>,
    ) -> Result<Response<pb::StartRunResponse>, Status> {
        if req.get_ref().draft.is_some() {
            super::require_behavior_client(&req, self.state.registry.versioned_writes())?;
        }
        let principal = auth::principal(&req)?;
        let tenant = principal.tenant_id;
        let table_authority = principal.internal_table_authority();
        let can_use_credentials = principal.allows(wormation_auth::Scope::CredentialsRead);
        let preview = req
            .get_ref()
            .agent_preview
            .as_ref()
            .map(|options| -> Result<_, Status> {
                let caller = super::trigger_sample::caller(principal)?;
                if !caller.can_test || !req.get_ref().trigger_sample_id.is_empty() {
                    return Err(Status::permission_denied(
                        "preview requires draft execution",
                    ));
                }
                Ok((
                    caller.actor,
                    agent_preview::Options {
                        preview_id: parse_id(&options.preview_id)?,
                        message: options.message.clone(),
                        draft_skills: options.draft_skills.clone(),
                    },
                ))
            })
            .transpose()?;
        let sample_caller = (!req.get_ref().trigger_sample_id.is_empty())
            .then(|| super::trigger_sample::caller(principal))
            .transpose()?;
        if req.get_ref().draft.is_some() {
            auth::require_scope(&req, wormation_auth::Scope::FlowsWrite)?;
        }
        if req.get_ref().pinned_input
            || !req.get_ref().reuse_run_id.is_empty()
            || req.get_ref().historical_source.is_some()
        {
            auth::require_scope(&req, wormation_auth::Scope::RunsRead)?;
        }
        let req = req.into_inner();
        let flow_id = parse_id(&req.flow_id)?;
        let historical = if let Some(source) = &req.historical_source {
            if !req.input_json.trim().is_empty() {
                return Err(Status::invalid_argument(
                    "recorded data supplies the run input",
                ));
            }
            let mode = match pb::HistoricalRunMode::try_from(source.mode) {
                Ok(pb::HistoricalRunMode::TestNode) => application::HistoricalMode::TestNode,
                Ok(pb::HistoricalRunMode::ReuseOutput) => application::HistoricalMode::ReuseOutput,
                _ => return Err(Status::invalid_argument("select a recorded data mode")),
            };
            Some(application::HistoricalSource {
                run: parse_id(&source.run_id)?,
                node: &source.node_id,
                mode,
            })
        } else {
            None
        };
        let definition = req.draft.as_ref().map(definition_from_pb).transpose()?;
        let kinds = definition.as_ref().map(|definition| {
            definition
                .nodes
                .iter()
                .map(|node| node.kind.as_str())
                .collect()
        });
        let registry = self
            .state
            .tenant_nodes(tenant, kinds.as_ref())
            .await?
            .with_credential_access(can_use_credentials);
        let draft_settings = req
            .draft
            .as_ref()
            .and_then(|draft| draft.settings.as_ref())
            .map(settings_from_pb)
            .transpose()?;
        let (input, settings) = if let Some(caller) = sample_caller {
            if !req.stop_before_target
                || historical.is_some()
                || !req.reuse_run_id.is_empty()
                || !req.input_json.trim().is_empty()
            {
                return Err(Status::invalid_argument(
                    "a trigger sample supplies input for a draft load only",
                ));
            }
            let loaded = wormation_app::trigger_samples::load(
                &self.state.pool,
                caller,
                wormation_app::trigger_samples::Draft {
                    flow: flow_id,
                    definition: definition
                        .as_ref()
                        .ok_or_else(|| Status::invalid_argument("the draft canvas is required"))?,
                    trigger: &req.trigger_node_id,
                    settings: draft_settings.as_ref(),
                },
                &req.target_node_id,
                parse_id(&req.trigger_sample_id)?,
            )
            .await
            .map_err(app_err)?;
            (loaded.input, Some(loaded.settings))
        } else if req.input_json.trim().is_empty() {
            (serde_json::json!({}), draft_settings)
        } else {
            (
                serde_json::from_str(&req.input_json)
                    .map_err(|e| Status::invalid_argument(format!("invalid input JSON: {e}")))?,
                draft_settings,
            )
        };
        let run_id = application::start_with_preview(
            &self.state.pool,
            &registry,
            tenant,
            application::Start {
                flow: flow_id,
                draft: definition.as_ref(),
                trace_detail: self.state.editor_trace_detail,
                trigger_node: (!req.trigger_node_id.is_empty())
                    .then_some(req.trigger_node_id.as_str()),
                target_node: (!req.target_node_id.is_empty())
                    .then_some(req.target_node_id.as_str()),
                stop_before_target: req.stop_before_target,
                pinned_input: req.pinned_input,
                reuse_run: (!req.reuse_run_id.is_empty())
                    .then(|| parse_id(&req.reuse_run_id))
                    .transpose()?,
                historical,
                breakpoint_nodes: &req.breakpoint_node_ids,
                settings: settings.as_ref(),
                input: &input,
            },
            table_authority,
            preview,
        )
        .await
        .map_err(app_err)?;
        self.state.events.wake_relay();
        Ok(Response::new(pb::StartRunResponse {
            run_id: run_id.to_string(),
        }))
    }

    async fn get_node_pin(
        &self,
        req: Request<pb::GetNodePinRequest>,
    ) -> Result<Response<pb::GetNodePinResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let input = req.into_inner();
        let id = parse_id(&input.run_id)?;
        let port = if input.port.is_empty() {
            wormation_engine::MAIN_PORT
        } else {
            &input.port
        };
        let Some((_, items)) = runs::pin_output(
            &self.state.pool,
            tenant,
            id,
            &input.node_id,
            port,
            input.max_bytes,
        )
        .await
        .map_err(db_err)?
        else {
            return Err(Status::not_found("no retained items on this port"));
        };
        let items = items.ok_or_else(|| {
            Status::resource_exhausted(
                "Pin budget exceeded. Paste a smaller sample in Edit pinned data.",
            )
        })?;
        Ok(Response::new(pb::GetNodePinResponse {
            items_json: items.0.to_string(),
        }))
    }

    async fn retry_run(
        &self,
        req: Request<pb::RetryRunRequest>,
    ) -> Result<Response<pb::RetryRunResponse>, Status> {
        let principal = auth::principal(&req)?;
        let tenant = principal.tenant_id;
        let table_authority = principal.internal_table_authority();
        let can_use_credentials = principal.allows(wormation_auth::Scope::CredentialsRead);
        let req = req.into_inner();
        let run = parse_id(&req.run_id)?;
        let from = match pb::RetryFrom::try_from(req.from) {
            Ok(pb::RetryFrom::Unspecified | pb::RetryFrom::Start) => application::RetryFrom::Start,
            Ok(pb::RetryFrom::FailedNode) => application::RetryFrom::FailedNode,
            Err(_) => return Err(Status::invalid_argument("invalid retry mode")),
        };
        let registry = self
            .state
            .tenant_nodes(tenant, None)
            .await?
            .with_credential_access(can_use_credentials);
        let id = application::retry(
            &self.state.pool,
            &registry,
            tenant,
            run,
            from,
            req.use_saved_definition,
            table_authority,
        )
        .await
        .map_err(app_err)?;
        self.state.events.wake_relay();
        Ok(Response::new(pb::RetryRunResponse {
            run_id: id.to_string(),
        }))
    }

    async fn cancel_run(
        &self,
        req: Request<pb::CancelRunRequest>,
    ) -> Result<Response<pb::CancelRunResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let run_id = parse_id(&req.get_ref().run_id)?;
        let status = application::cancel(&self.state.pool, tenant, run_id)
            .await
            .map_err(app_err)?;
        Ok(Response::new(pb::CancelRunResponse {
            status: status.as_str().into(),
        }))
    }

    async fn continue_run(
        &self,
        req: Request<pb::ContinueRunRequest>,
    ) -> Result<Response<pb::ContinueRunResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let req = req.into_inner();
        application::continue_breakpoint(
            &self.state.pool,
            tenant,
            parse_id(&req.run_id)?,
            parse_id(&req.pause_id)?,
        )
        .await
        .map_err(app_err)?;
        self.state.events.wake_relay();
        Ok(Response::new(pb::ContinueRunResponse {}))
    }

    async fn preview_execution_cleanup(
        &self,
        req: Request<pb::PreviewExecutionCleanupRequest>,
    ) -> Result<Response<pb::PreviewExecutionCleanupResponse>, Status> {
        let tenant = auth::require_scope(&req, Scope::RunsRead)?.tenant_id;
        let preview = history::preview_execution_cleanup(
            &self.state.pool,
            tenant,
            history::PreviewExecutionCleanup {
                flow_id: parse_id(&req.get_ref().flow_id)?,
            },
        )
        .await
        .map_err(app_err)?;
        let review = preview.review;
        Ok(Response::new(pb::PreviewExecutionCleanupResponse {
            name: preview.name,
            more: preview.more,
            review: Some(pb::ExecutionCleanupReview {
                flow_id: review.flow_id.to_string(),
                runs: review
                    .runs
                    .into_iter()
                    .map(|r| pb::ExecutionCleanupEntry {
                        id: r.id.to_string(),
                        created_at: r.created_at,
                        status: r.status,
                    })
                    .collect(),
            }),
        }))
    }

    async fn clean_up_executions(
        &self,
        req: Request<pb::CleanUpExecutionsRequest>,
    ) -> Result<Response<pb::CleanUpExecutionsResponse>, Status> {
        auth::require_scope(&req, Scope::RunsRead)?;
        let caller = auth::require_scope(&req, Scope::Admin)?.clone();
        let input = req.into_inner();
        let review = input
            .review
            .ok_or_else(|| Status::invalid_argument("review required"))?;
        let runs = review
            .runs
            .into_iter()
            .map(|r| {
                Ok(history::ExecutionCleanupEntry {
                    id: parse_id(&r.id)?,
                    created_at: r.created_at,
                    status: r.status,
                })
            })
            .collect::<Result<_, Status>>()?;
        let deleted = history::clean_up_executions(
            &self.state.pool,
            caller.tenant_id,
            caller.user_id,
            history::CleanUpExecutions {
                review: history::ExecutionCleanupReview {
                    flow_id: parse_id(&review.flow_id)?,
                    runs,
                },
                confirm: input.confirm,
                ignore_retention: input.ignore_retention,
            },
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::CleanUpExecutionsResponse { deleted }))
    }

    async fn delete_run(
        &self,
        req: Request<pb::DeleteRunRequest>,
    ) -> Result<Response<pb::DeleteRunResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let run = parse_id(&req.get_ref().run_id)?;
        let pool = &self.state.pool;
        if !runs::delete(pool, tenant, run).await.map_err(db_err)? {
            return Err(
                match runs::status(pool, tenant, run).await.map_err(db_err)? {
                    Some(_) => Status::failed_precondition("only completed runs can be deleted"),
                    None => Status::not_found("run not found"),
                },
            );
        }
        Ok(Response::new(pb::DeleteRunResponse {}))
    }

    async fn delete_runs(
        &self,
        req: Request<pb::DeleteRunsRequest>,
    ) -> Result<Response<pb::DeleteRunsResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let req = req.into_inner();
        let flow = parse_id(&req.flow_id)?;
        let before = chrono::DateTime::parse_from_rfc3339(&req.before)
            .map_err(|_| Status::invalid_argument("before must be an RFC 3339 timestamp"))?
            .to_utc();
        let pool = &self.state.pool;
        if flows::get(pool, tenant, flow)
            .await
            .map_err(db_err)?
            .is_none()
        {
            return Err(Status::not_found("flow not found"));
        }
        let deleted = runs::delete_before(pool, tenant, flow, before)
            .await
            .map_err(db_err)?;
        Ok(Response::new(pb::DeleteRunsResponse { deleted }))
    }

    async fn get_run(
        &self,
        req: Request<pb::GetRunRequest>,
    ) -> Result<Response<pb::GetRunResponse>, Status> {
        let principal = auth::principal(&req)?;
        let tenant = principal.tenant_id;
        let run_id = parse_id(&req.get_ref().run_id)?;
        let run = application::get(&self.state.pool, tenant, run_id)
            .await
            .map_err(app_err)?;
        if !principal.allows(wormation_auth::Scope::FlowsWrite)
            && wormation_db::packages::membership(&self.state.pool, tenant, run.summary.flow_id)
                .await
                .map_err(db_err)?
                .is_some()
        {
            return Ok(Response::new(pb::GetRunResponse {
                state: Some(run_state(run.summary, Vec::new())),
                definition: None,
            }));
        }
        let nodes = queue::node_states(&self.state.pool, tenant, run_id)
            .await
            .map_err(db_err)?;
        let flow_id = run.summary.flow_id.to_string();
        let (def_nodes, def_edges) = definition_to_pb(run.definition.0);
        Ok(Response::new(pb::GetRunResponse {
            state: Some(run_state(run.summary, nodes)),
            definition: Some(pb::Flow {
                id: flow_id,
                nodes: def_nodes,
                edges: def_edges,
                settings: Some(settings_to_pb(run.settings.0)),
                ..Default::default()
            }),
        }))
    }

    async fn list_runs(
        &self,
        req: Request<pb::ListRunsRequest>,
    ) -> Result<Response<pb::ListRunsResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let req = req.get_ref();
        let flow_id = parse_id(&req.flow_id)?;
        let limit = if req.limit <= 0 {
            20
        } else {
            req.limit.min(100)
        };
        let (rows, total) = application::list(
            &self.state.pool,
            tenant,
            flow_id,
            limit.into(),
            req.offset.max(0).into(),
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::ListRunsResponse {
            runs: rows.into_iter().map(run_to_pb).collect(),
            total,
        }))
    }

    async fn list_executions(
        &self,
        req: Request<pb::ListExecutionsRequest>,
    ) -> Result<Response<pb::ListExecutionsResponse>, Status> {
        fn nonempty(value: &str) -> Option<&str> {
            (!value.is_empty()).then_some(value)
        }

        let tenant = auth::tenant(&req)?;
        let input = req.get_ref();
        let page = application::list_executions(
            &self.state.pool,
            tenant,
            application::ListExecutions {
                flow_id: nonempty(&input.flow_id),
                status: nonempty(&input.status),
                source: nonempty(&input.source),
                from: nonempty(&input.from),
                to: nonempty(&input.to),
                cursor: nonempty(&input.cursor),
                limit: input.limit,
            },
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::ListExecutionsResponse {
            from: page.from.to_rfc3339(),
            to: page.to.to_rfc3339(),
            executions: page
                .executions
                .into_iter()
                .map(|row| pb::Execution {
                    id: row.id.to_string(),
                    flow_id: row.flow_id.to_string(),
                    flow_name: row.flow_name,
                    status: row.status,
                    source: row.source,
                    worker_id: row.worker_id,
                    created_at: row.created_at.to_rfc3339(),
                    elapsed_seconds: row.elapsed_seconds,
                    trigger_node_id: row.trigger_node_id.unwrap_or_default(),
                    trigger_node_name: row.trigger_node_name.unwrap_or_default(),
                    trigger_node_type: row.trigger_node_type.unwrap_or_default(),
                    has_trigger_output: row.has_trigger_output,
                    retry: row.retry,
                })
                .collect(),
            summary: page.summary.map(execution_summary),
            next_cursor: page.next_cursor.unwrap_or_default(),
        }))
    }

    async fn get_execution_statistics(
        &self,
        req: Request<pb::GetExecutionStatisticsRequest>,
    ) -> Result<Response<pb::GetExecutionStatisticsResponse>, Status> {
        fn nonempty(value: &str) -> Option<&str> {
            (!value.is_empty()).then_some(value)
        }
        fn interval(value: runs::ExecutionInterval) -> pb::ExecutionInterval {
            pb::ExecutionInterval {
                from: value.from.to_rfc3339(),
                to: value.to.to_rfc3339(),
                summary: Some(execution_summary(value.summary)),
            }
        }
        let tenant = auth::tenant(&req)?;
        let input = req.get_ref();
        let data = application::execution_statistics(
            &self.state.pool,
            tenant,
            application::ListExecutions {
                flow_id: nonempty(&input.flow_id),
                status: nonempty(&input.status),
                source: nonempty(&input.source),
                from: nonempty(&input.from),
                to: nonempty(&input.to),
                ..Default::default()
            },
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::GetExecutionStatisticsResponse {
            from: data.from.to_rfc3339(),
            to: data.to.to_rfc3339(),
            summary: Some(execution_summary(data.summary)),
            interval_seconds: data.interval_seconds,
            intervals: data.intervals.into_iter().map(interval).collect(),
            days: data.days.into_iter().map(interval).collect(),
        }))
    }

    type WatchRunStream = WatchStream;

    async fn watch_run(
        &self,
        req: Request<pb::WatchRunRequest>,
    ) -> Result<Response<Self::WatchRunStream>, Status> {
        let tenant = auth::tenant(&req)?;
        let run_id = parse_id(&req.get_ref().run_id)?;
        let pool = self.state.pool.clone();
        // Subscribe before the first read so no change is missed.
        let mut events = self.state.events.subscribe();
        let first = load_state(&pool, tenant, run_id)
            .await?
            .ok_or_else(|| Status::not_found("run not found"))?;

        let (tx, rx) = mpsc::channel(8);
        tokio::spawn(async move {
            let mut last = first;
            if tx
                .send(Ok(pb::WatchRunResponse {
                    state: Some(last.clone()),
                }))
                .await
                .is_err()
            {
                return;
            }
            while !is_final(&last) {
                // Wait for an event of this run, the fallback tick, or the client leaving.
                let deadline = tokio::time::sleep(WATCH_FALLBACK);
                tokio::pin!(deadline);
                loop {
                    tokio::select! {
                        event = events.recv() => match event {
                            Ok(id) if id == run_id => break,
                            Ok(_) => continue,
                            Err(broadcast::error::RecvError::Lagged(_)) => break,
                            Err(broadcast::error::RecvError::Closed) => {}
                        },
                        _ = &mut deadline => break,
                        _ = tx.closed() => return,
                    }
                }
                let state = match load_state(&pool, tenant, run_id).await {
                    Ok(Some(state)) => state,
                    Ok(None) => return, // deleted meanwhile
                    Err(status) => {
                        let _ = tx.send(Err(status)).await;
                        return;
                    }
                };
                if state != last {
                    if tx
                        .send(Ok(pb::WatchRunResponse {
                            state: Some(state.clone()),
                        }))
                        .await
                        .is_err()
                    {
                        return;
                    }
                    last = state;
                }
            }
        });
        Ok(Response::new(Box::pin(ReceiverStream::new(rx))))
    }

    async fn get_node_data(
        &self,
        req: Request<pb::GetNodeDataRequest>,
    ) -> Result<Response<pb::GetNodeDataResponse>, Status> {
        let tenant = auth::tenant(&req)?;
        let req = req.into_inner();
        let run_id = parse_id(&req.run_id)?;
        let side = match pb::DataSide::try_from(req.side) {
            Ok(pb::DataSide::Input) => application::Side::Input,
            Ok(pb::DataSide::Output) => application::Side::Output,
            _ => return Err(Status::invalid_argument("side must be INPUT or OUTPUT")),
        };
        let limit = if req.limit <= 0 {
            DEFAULT_PAGE
        } else {
            req.limit.min(MAX_PAGE)
        };
        let offset = req.offset.max(0);
        let data = application::node_data(
            &self.state.pool,
            &self.state.registry,
            tenant,
            application::Page {
                run: run_id,
                node: &req.node_id,
                side,
                source: &req.source_node_id,
                port: &req.source_port,
                offset,
                limit: limit.into(),
                max_item_bytes: None,
            },
        )
        .await
        .map_err(app_err)?;
        let into_source = |source: application::Source| pb::DataSource {
            node_id: source.node_id,
            port: source.port,
            to_port: source.to_port,
            item_count: source.item_count,
        };
        Ok(Response::new(pb::GetNodeDataResponse {
            sources: data.sources.into_iter().map(into_source).collect(),
            selected: data.selected.map(into_source),
            items_json: data.items.to_string(),
            total: data.total,
            offset,
            status: data
                .node_state
                .as_ref()
                .map(|s| s.status.as_str().to_owned())
                .unwrap_or_default(),
            error: data.node_state.and_then(|s| s.error).unwrap_or_default(),
            data_discarded: data.data_discarded,
            node_disabled: data.node_disabled,
        }))
    }
}
