use chrono::{DateTime, Utc};
use wormation_app::published_fleet as fleet;

use super::pb;

pub fn page(page: fleet::Page) -> pb::ListPublishedFleetResponse {
    pb::ListPublishedFleetResponse {
        flows: page.flows.into_iter().map(entry).collect(),
        next_after_flow_id: page.next_after.map(|id| id.to_string()).unwrap_or_default(),
    }
}

fn timestamp(time: Option<DateTime<Utc>>) -> String {
    time.map(|value| value.to_rfc3339()).unwrap_or_default()
}

fn entry(row: fleet::Entry) -> pb::PublishedFleetEntry {
    pb::PublishedFleetEntry {
        id: row.id.to_string(),
        name: row.name,
        active: row.active,
        version: row.version,
        last_run: row.last_run.map(|run| pb::PublishedFleetRun {
            id: run.id.to_string(),
            status: run.status.to_owned(),
            created_at: run.created_at.to_rfc3339(),
            version: run.version.unwrap_or_default(),
        }),
        last_retained_activity: timestamp(row.last_retained_activity),
        recent_activity: row.recent_activity,
        trigger_issues: row.trigger_issues,
        dependency_issues: row.dependency_issues,
        facts: row.facts.into_iter().map(fact).collect(),
        next_detail_offset: row.next_detail_offset,
    }
}

fn fact(fact: fleet::Fact) -> pb::PublishedFleetFact {
    use pb::published_fleet_fact::Detail;
    let detail = match fact {
        fleet::Fact::Trigger(row) => {
            use fleet::TriggerStatus::*;
            use pb::PublishedTriggerStatus as Status;
            let status = match row.status {
                Ready => Status::Ready,
                OnDemand => Status::OnDemand,
                Inactive => Status::Inactive,
                Unregistered => Status::Unregistered,
                AwaitingPoll => Status::AwaitingPoll,
                Polling => Status::Polling,
                Overdue => Status::Overdue,
                Failed => Status::Failed,
                Connecting => Status::Connecting,
                Disconnected => Status::Disconnected,
            };
            Detail::Trigger(pb::PublishedFleetTrigger {
                node_id: row.node_id,
                node_type: row.node_type,
                status: status.into(),
                last_attempt_at: timestamp(row.last_attempt_at),
                last_success_at: timestamp(row.last_success_at),
                next_at: timestamp(row.next_at),
            })
        }
        fleet::Fact::Dependency(row) => {
            use fleet::DependencyStatus::*;
            use pb::PublishedDependencyStatus as Status;
            let status = match row.status {
                Ready => Status::Ready,
                Dynamic => Status::Dynamic,
                Invalid => Status::Invalid,
                Missing => Status::Missing,
                Unpublished => Status::Unpublished,
                Inactive => Status::Inactive,
                MissingTrigger => Status::MissingTrigger,
                Archived => Status::Archived,
            };
            let relation = match row.relation {
                fleet::Relation::ExecuteFlow => pb::PublishedDependencyRelation::ExecuteFlow,
                fleet::Relation::AgentTool => pb::PublishedDependencyRelation::AgentTool,
                fleet::Relation::ErrorFlow => pb::PublishedDependencyRelation::ErrorFlow,
                fleet::Relation::PackageEntry => pb::PublishedDependencyRelation::PackageEntry,
            };
            Detail::Dependency(pb::PublishedFleetDependency {
                relation: relation.into(),
                node_id: row.node_id.unwrap_or_default(),
                target_id: row.target_id.map(|id| id.to_string()).unwrap_or_default(),
                target_name: row.target_name.unwrap_or_default(),
                status: status.into(),
            })
        }
        fleet::Fact::Model(row) => Detail::Model(pb::PublishedFleetModel {
            node_id: row.node_id,
            node_type: row.node_type,
            model: row.model.unwrap_or_default(),
        }),
        fleet::Fact::NodeType(row) => Detail::NodeType(pb::PublishedFleetNodeType {
            node_type: row.node_type,
            count: row.count,
            integration: row.integration,
        }),
    };
    pb::PublishedFleetFact {
        detail: Some(detail),
    }
}
