use tonic::Status;
use wormation_app::flow_health::{self as health, State};
use wormation_db::{PgPool, Uuid};

use super::{
    app_err, pb,
    published_fleet::{dependency_status, relation, timestamp, trigger, trigger_status},
};

pub async fn list(
    pool: &PgPool,
    tenant: Uuid,
    input: pb::ListFlowHealthRequest,
) -> Result<pb::ListFlowHealthResponse, Status> {
    let states = input
        .states
        .iter()
        .map(|state| match pb::FlowHealthState::try_from(*state) {
            Ok(pb::FlowHealthState::Failing) => Ok(State::Failing),
            Ok(pb::FlowHealthState::Warning) => Ok(State::Warning),
            Ok(pb::FlowHealthState::Healthy) => Ok(State::Healthy),
            Ok(pb::FlowHealthState::Inactive) => Ok(State::Inactive),
            _ => Err(Status::invalid_argument("invalid flow health state")),
        })
        .collect::<Result<_, _>>()?;
    let page = health::list(
        pool,
        tenant,
        health::Query {
            search: input.search,
            states,
            offset: input.offset,
            limit: (input.limit > 0).then_some(input.limit),
        },
    )
    .await
    .map_err(app_err)?;
    Ok(pb::ListFlowHealthResponse {
        flows: page.flows.into_iter().map(flow).collect(),
        next_offset: page.next_offset,
        failing: page.counts.failing,
        warning: page.counts.warning,
        healthy: page.counts.healthy,
        inactive: page.counts.inactive,
        activity: Some(activity(page.activity)),
    })
}

fn activity(activity: health::Activity) -> pb::FlowHealthActivity {
    pb::FlowHealthActivity {
        succeeded: activity.succeeded.into(),
        failed: activity.failed.into(),
    }
}

fn flow(row: health::Entry) -> pb::FlowHealth {
    let state = match row.state {
        State::Failing => pb::FlowHealthState::Failing,
        State::Warning => pb::FlowHealthState::Warning,
        State::Healthy => pb::FlowHealthState::Healthy,
        State::Inactive => pb::FlowHealthState::Inactive,
    };
    pb::FlowHealth {
        id: row.id.to_string(),
        name: row.name,
        version: row.version,
        active: row.active,
        state: state.into(),
        problems: row.problems.into_iter().map(problem).collect(),
        triggers: row.triggers.into_iter().map(trigger).collect(),
        activity: Some(activity(row.activity)),
        last_start_at: timestamp(row.last_start_at),
    }
}

fn problem(row: health::Problem) -> pb::FlowProblem {
    use health::ProblemKind;
    let kind = match row.kind {
        ProblemKind::ExecutionsFailing => pb::FlowProblemKind::ExecutionsFailing,
        ProblemKind::ExecutionsRecovered => pb::FlowProblemKind::ExecutionsRecovered,
        ProblemKind::Trigger => pb::FlowProblemKind::Trigger,
        ProblemKind::Dependency => pb::FlowProblemKind::Dependency,
    };
    let id = |id: Option<Uuid>| id.map(|id| id.to_string()).unwrap_or_default();
    pb::FlowProblem {
        kind: kind.into(),
        warning: row.warning,
        node_id: row.node_id.unwrap_or_default(),
        node_name: row.node_name.unwrap_or_default(),
        node_type: row.node_type.unwrap_or_default(),
        trigger_status: row
            .trigger_status
            .map(trigger_status)
            .unwrap_or_default()
            .into(),
        relation: row.relation.map(relation).unwrap_or_default().into(),
        dependency_status: row
            .dependency_status
            .map(dependency_status)
            .unwrap_or_default()
            .into(),
        target_id: id(row.target_id),
        target_name: row.target_name.unwrap_or_default(),
        run_id: id(row.run_id),
        version: row.version.unwrap_or_default(),
        message: row.message.unwrap_or_default(),
        at: timestamp(row.at),
        failures: row.failures,
    }
}
