use std::collections::{HashMap, HashSet};

use super::pb;
use prost::Message;
use serde_json::Value;
use tonic::Status;
use wormation_db::approvals::{self, DecisionResult};
use wormation_engine::{APPROVAL_KIND, FlowDefinition, approval::Review};

pub(super) fn row(row: approvals::Review) -> pb::RunApproval {
    let status = match row.status {
        approvals::Status::Pending => pb::ApprovalStatus::Pending,
        approvals::Status::Approved => pb::ApprovalStatus::Approved,
        approvals::Status::Rejected => pb::ApprovalStatus::Rejected,
        approvals::Status::Timeout => pb::ApprovalStatus::Timeout,
        approvals::Status::Closed => pb::ApprovalStatus::Closed,
        approvals::Status::Custom => pb::ApprovalStatus::Custom,
    };
    pb::RunApproval {
        id: row.id.to_string(),
        flow_id: row.flow_id.to_string(),
        flow_name: row.flow_name,
        run_id: row.run_id.to_string(),
        node_id: row.node_id,
        prompt: row.prompt,
        status: status.into(),
        created_at: row.created_at.to_rfc3339(),
        expires_at: row.expires_at.to_rfc3339(),
        decided_at: row
            .decided_at
            .map(|time| time.to_rfc3339())
            .unwrap_or_default(),
        decided_by: row.decided_by.map(|id| id.to_string()).unwrap_or_default(),
        flow_version: row.flow_version.unwrap_or_default(),
        published_version: row.published_version,
        mode: row.mode,
        behavior_version: if row.extended { 2 } else { 1 },
        outcome: row.outcome_key.unwrap_or_default(),
        unsaved_draft: row.unsaved_draft,
        preview: row.preview,
    }
}

pub(super) fn recorded(result: DecisionResult) -> Result<(), Status> {
    match result {
        DecisionResult::Recorded => Ok(()),
        DecisionResult::Unavailable => Err(Status::not_found("approval not found")),
        DecisionResult::Closed => Err(Status::failed_precondition(
            "approval is already decided or closed",
        )),
        DecisionResult::Invalid(message) => Err(Status::invalid_argument(message)),
        DecisionResult::RequiresInbox => Err(Status::failed_precondition(
            "Open Approvals in the current Wormation UI to review this request.",
        )),
    }
}

pub(super) fn submission(
    input: pb::SubmitApprovalDecisionRequest,
) -> Result<approvals::Submission, Status> {
    use pb::approval_answer::Value as Answer;
    if input.encoded_len() > 8192 {
        return Err(Status::invalid_argument(
            "approval submission exceeds 8 KiB",
        ));
    }
    if input.answers.len() > 8 || input.outcome.len() > 32 {
        return Err(Status::invalid_argument("invalid approval submission"));
    }
    let mut answers = Vec::new();
    for answer in input.answers {
        let value = match answer.value {
            Some(Answer::Text(text)) => Value::String(text),
            Some(Answer::Number(n)) if n.is_finite() => Value::from(n),
            Some(Answer::Checked(b)) => Value::Bool(b),
            _ => return Err(Status::invalid_argument("invalid approval answer")),
        };
        answers.push((answer.key, value));
    }
    Ok(approvals::Submission {
        outcome: input.outcome,
        answers,
    })
}

#[test]
fn submission_limits_include_the_decision_and_all_answer_keys() {
    let request = pb::SubmitApprovalDecisionRequest {
        approval_id: "00000000-0000-0000-0000-000000000001".into(),
        outcome: "approved".into(),
        answers: (1..=4)
            .map(|i| pb::ApprovalAnswer {
                key: format!("reason_{i}"),
                value: Some(pb::approval_answer::Value::Text("a".repeat(2040))),
            })
            .collect(),
    };
    assert!(matches!(submission(request), Err(e) if e.message().contains("8 KiB")));
}

fn outcome(o: wormation_engine::approval::Outcome) -> pb::ApprovalOutcome {
    pb::ApprovalOutcome {
        key: o.key,
        label: o.label,
        description: o.description,
        fields: o
            .fields
            .into_iter()
            .map(|f| pb::ApprovalField {
                key: f.key,
                label: f.label,
                kind: f.kind,
                required: f.required,
                min: f.min,
                max: f.max,
                choices: f
                    .choices
                    .into_iter()
                    .map(|c| pb::ApprovalChoice {
                        key: c.key,
                        label: c.label,
                    })
                    .collect(),
            })
            .collect(),
        ..Default::default()
    }
}

// Use snapshot edges only. Invalid routes must never look like a terminal port.
fn destinations(
    graph: FlowDefinition,
    id: &str,
    version: u32,
    outcomes: &mut [pb::ApprovalOutcome],
) -> Result<String, &'static str> {
    let nodes: HashMap<_, _> = graph.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let source = nodes
        .get(id)
        .filter(|n| n.kind == APPROVAL_KIND && n.behavior_version.unwrap_or(1) == version)
        .ok_or("Approval node unavailable in this snapshot.")?;
    if source.disabled || nodes.len() != graph.nodes.len() {
        return Err("Ambiguous snapshot node IDs.");
    }
    let mut seen = HashSet::new();
    for edge in graph.edges.iter().filter(|e| e.from == id) {
        let port = outcomes
            .iter_mut()
            .find(|o| o.key == edge.from_port)
            .ok_or("Invalid approval output in this snapshot.")?;
        let target = nodes
            .get(edge.to.as_str())
            .ok_or("Approval destination unavailable in this snapshot.")?;
        if edge.to == id || edge.to.is_empty() || edge.to_port.is_empty() {
            return Err("Invalid approval connection in this snapshot.");
        }
        if !seen.insert((&edge.from_port, &edge.to)) {
            continue;
        }
        if port.destinations.len() == 5 {
            port.remaining += 1;
            continue;
        }
        port.destinations.push(pb::ApprovalDestination {
            node_id: target.id.clone(),
            name: target.name.clone(),
            disabled: target.disabled,
        });
    }
    Ok(source.name.clone())
}

#[test]
fn snapshot_routes_are_ordered_bounded_and_do_not_expand_branches() {
    let graph: FlowDefinition=serde_json::from_value(serde_json::json!({
        "nodes":[{"id":"gate","type":"core.approval","name":"Manager"},{"id":"a","type":"core.if","disabled":true},
            {"id":"b","type":"core.noop"},{"id":"c","type":"core.noop"},{"id":"d","type":"core.noop"},
            {"id":"e","type":"core.noop"},{"id":"f","type":"core.noop"},{"id":"end","type":"core.noop"}],
        "edges":[{"from":"gate","branch":"approved","to":"a"},{"from":"a","to":"end"},
            {"from":"gate","from_port":"approved","to":"a","to_port":"other"},
            {"from":"gate","from_port":"approved","to":"c"},{"from":"gate","from_port":"approved","to":"b"},
            {"from":"gate","from_port":"approved","to":"d"},{"from":"gate","from_port":"approved","to":"e"},
            {"from":"gate","from_port":"approved","to":"f"}]
    })).unwrap();
    let mut ports: Vec<_> = Review::from_config(&Value::Null)
        .unwrap()
        .outcomes
        .into_iter()
        .map(outcome)
        .collect();
    assert_eq!(
        destinations(graph.clone(), "gate", 1, &mut ports).unwrap(),
        "Manager"
    );
    assert_eq!(ports[0].remaining, 1);
    assert!(ports[0].destinations[0].disabled);
    assert_eq!(
        ports[0]
            .destinations
            .iter()
            .map(|d| d.node_id.as_str())
            .collect::<Vec<_>>(),
        ["a", "c", "b", "d", "e"]
    );
    assert!(ports[1].destinations.is_empty());
    assert!(destinations(graph.clone(), "missing", 1, &mut ports).is_err());
    let mut broken = graph;
    broken.edges[0].to = "unknown".into();
    assert!(destinations(broken, "gate", 1, &mut ports).is_err());
}

pub(super) fn review(detail: approvals::Detail) -> Result<pb::GetApprovalReviewResponse, Status> {
    let approval = row(detail.row);
    let (review, item_count) = match detail.stored {
        Some(stored) => {
            let stored = stored.0;
            stored
                .review
                .validate()
                .map_err(|_| Status::failed_precondition("stored review unavailable"))?;
            (stored.review, stored.item_count)
        }
        None => (
            Review::from_config(&Value::Null).expect("fixed outcomes"),
            0,
        ),
    };
    let mut outcomes: Vec<_> = review.outcomes.into_iter().map(outcome).collect();
    let preview = detail
        .definition
        .and_then(|v| serde_json::from_value(v).ok())
        .ok_or("Execution snapshot unavailable.")
        .and_then(|graph| {
            destinations(
                graph,
                &approval.node_id,
                approval.behavior_version,
                &mut outcomes,
            )
        });
    let (node_name, preview_error) = match preview {
        Ok(name) => (name, String::new()),
        Err(message) => {
            for o in &mut outcomes {
                o.destinations.clear();
                o.remaining = 0;
            }
            (String::new(), message.to_owned())
        }
    };
    Ok(pb::GetApprovalReviewResponse {
        approval: Some(approval),
        node_name,
        preview_error,
        item_count,
        outcomes,
        description: review.description,
        details: review
            .details
            .into_iter()
            .map(|d| pb::ApprovalDetail {
                label: d.label,
                value: d.value,
            })
            .collect(),
    })
}
