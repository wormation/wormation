use tonic::Status;
use wormation_app::node_updates::{self as updates, Source, State};
use wormation_db::Uuid;

use super::{app_err, parse_id, pb};
use crate::AppState;

pub async fn list(
    state: &AppState,
    tenant: Uuid,
    input: pb::ListNodeUpdatesRequest,
) -> Result<pb::ListNodeUpdatesResponse, Status> {
    let query = updates::Query {
        state: match input.state() {
            pb::NodeUpdateState::Unspecified if input.state == 0 => None,
            pb::NodeUpdateState::UpdateAvailable => Some(State::UpdateAvailable),
            pb::NodeUpdateState::PublishToApply => Some(State::PublishToApply),
            _ => return Err(Status::invalid_argument("invalid node update state")),
        },
        source: match input.source() {
            pb::NodeUpdateSource::Unspecified if input.source == 0 => None,
            pb::NodeUpdateSource::BuiltIn => Some(Source::BuiltIn),
            pb::NodeUpdateSource::Plugin => Some(Source::Plugin),
            _ => return Err(Status::invalid_argument("invalid node update source")),
        },
        flow: (!input.flow_id.is_empty())
            .then(|| parse_id(&input.flow_id))
            .transpose()?,
        offset: input.offset,
        limit: (input.limit > 0).then_some(input.limit),
        node_offset: input.node_offset,
        search: input.search,
    };
    let page = updates::list(&state.pool, &state.registry, tenant, query)
        .await
        .map_err(app_err)?;
    Ok(pb::ListNodeUpdatesResponse {
        flows: page.flows.into_iter().map(flow).collect(),
        next_offset: page.next_offset,
        flow_count: page.counts.flows,
        update_available: page.counts.update_available,
        publish_to_apply: page.counts.publish_to_apply,
    })
}

fn flow(row: updates::Entry) -> pb::FlowNodeUpdates {
    pb::FlowNodeUpdates {
        id: row.id.to_string(),
        name: row.name,
        active: row.active,
        draft_version: row.draft_version,
        published_version: row.published_version.unwrap_or_default(),
        node_count: row.node_count,
        nodes: row.nodes.into_iter().map(node).collect(),
    }
}

fn node(row: updates::OutdatedNode) -> pb::NodeUpdate {
    let source = match row.source {
        Source::BuiltIn => pb::NodeUpdateSource::BuiltIn,
        Source::Plugin => pb::NodeUpdateSource::Plugin,
    };
    let state = match row.state {
        State::UpdateAvailable => pb::NodeUpdateState::UpdateAvailable,
        State::PublishToApply => pb::NodeUpdateState::PublishToApply,
    };
    pb::NodeUpdate {
        id: row.id,
        name: row.name,
        r#type: row.kind,
        type_name: row.type_name,
        source: source.into(),
        package: row.package.unwrap_or_default(),
        state: state.into(),
        current_version: row.current_version,
        available_version: row.available_version,
        published: row.published,
        disabled: row.disabled,
    }
}
