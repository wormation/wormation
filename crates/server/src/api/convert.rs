//! Mapping between protobuf messages and the engine/db model.

use chrono::{DateTime, Utc};
use tonic::Status;
use wormation_db::queue::NodeState;
use wormation_db::retention::{DataPolicy, FlowSettings};
use wormation_db::runs::RunSummary;
use wormation_db::{flow_directory, flows::FlowRow};
use wormation_engine::{
    Backoff, Edge, FlowDefinition, MAIN_PORT, Node, NodeSettings, OnError, Position, Retry,
};
use wormation_nodes::NodeDescriptor;

use super::pb;

pub fn time(t: Option<DateTime<Utc>>) -> String {
    t.map(|t| t.to_rfc3339()).unwrap_or_default()
}

fn port_to_pb(port: String) -> String {
    if port == MAIN_PORT {
        String::new()
    } else {
        port
    }
}

fn port_from_pb(port: &str) -> String {
    if port.is_empty() {
        MAIN_PORT.to_owned()
    } else {
        port.to_owned()
    }
}

pub fn definition_to_pb(def: FlowDefinition) -> (Vec<pb::FlowNode>, Vec<pb::FlowEdge>) {
    let nodes = def
        .nodes
        .into_iter()
        .map(|n| {
            let pos = n.position.unwrap_or(Position { x: 0.0, y: 0.0 });
            pb::FlowNode {
                behavior_version: n.behavior_version,
                id: n.id,
                r#type: n.kind,
                config_json: if n.config.is_null() {
                    String::new()
                } else {
                    n.config.to_string()
                },
                x: pos.x,
                y: pos.y,
                settings: (!n.settings.is_default()).then(|| node_settings_to_pb(n.settings)),
                name: n.name,
                description: n.description.map(|value| pb::NodeDescription {
                    text: value.text,
                    display: Some(value.display),
                }),
                disabled: n.disabled,
                pin_data_json: if n.pin_data.is_empty() {
                    String::new()
                } else {
                    serde_json::to_string(&n.pin_data).expect("pin data serializes")
                },
            }
        })
        .collect();
    let edges = def
        .edges
        .into_iter()
        .map(|e| pb::FlowEdge {
            from: e.from,
            to: e.to,
            from_port: port_to_pb(e.from_port),
            to_port: port_to_pb(e.to_port),
        })
        .collect();
    (nodes, edges)
}

pub fn flow_to_pb(row: FlowRow) -> pb::Flow {
    let has_error_trigger = row
        .definition
        .0
        .nodes
        .iter()
        .any(|node| node.kind == wormation_triggers::ERROR);
    let has_subflow_trigger = row
        .definition
        .0
        .nodes
        .iter()
        .any(|node| node.kind == wormation_triggers::subflow::KIND);
    let (nodes, edges) = definition_to_pb(row.definition.0);
    pb::Flow {
        id: row.id.to_string(),
        name: row.name,
        enabled: row.enabled,
        nodes,
        edges,
        updated_at: row.updated_at.to_rfc3339(),
        last_run: None,
        settings: Some(settings_to_pb(row.settings.0)),
        has_error_trigger,
        has_subflow_trigger,
        package_name: String::new(),
        package_snapshot: false,
        draft_version: row.draft_version,
        published_version: row.published_version.unwrap_or_default(),
        archived_at: time(row.archived_at),
        icon: row.icon,
        ..Default::default()
    }
}

pub fn flow_list_to_pb(row: flow_directory::Entry) -> pb::Flow {
    let last_run = row.last_run_id.map(|id| pb::LastRun {
        id: id.to_string(),
        status: row
            .last_run_status
            .map(|s| s.as_str().to_owned())
            .unwrap_or_default(),
        at: time(row.last_run_at),
    });
    let mut settings = settings_to_pb(row.settings.0);
    settings.folder = row.folder_path.join(" › ");
    pb::Flow {
        id: row.id.to_string(),
        name: row.name,
        enabled: row.enabled,
        updated_at: row.updated_at.to_rfc3339(),
        last_run,
        settings: Some(settings),
        has_error_trigger: row.has_error_trigger,
        has_subflow_trigger: row.has_subflow_trigger,
        draft_version: row.draft_version,
        published_version: row.published_version.unwrap_or_default(),
        folder_id: row.folder_id.map(|id| id.to_string()).unwrap_or_default(),
        folder_path: row.folder_path,
        icon: row.icon,
        subflow_count: u32::try_from(row.subflow_count).unwrap_or(u32::MAX),
        activity: row.observed_since.map(|since| pb::FlowActivity {
            last_started_at: time(row.last_started_at),
            observed_since: since.to_rfc3339(),
            history_complete: row.history_complete,
            in_flight: row.in_flight,
        }),
        ..Default::default()
    }
}

pub fn folder_to_pb(folder: flow_directory::Folder) -> pb::FlowFolder {
    pb::FlowFolder {
        id: folder.id.to_string(),
        parent_id: folder
            .parent_id
            .map(|id| id.to_string())
            .unwrap_or_default(),
        name: folder.name,
        path: folder.path,
        has_contents: folder.has_contents,
    }
}

pub fn node_from_pb(n: &pb::FlowNode) -> Result<Node, Status> {
    let config = if n.config_json.trim().is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::from_str(&n.config_json).map_err(|e| {
            Status::invalid_argument(format!("node `{}`: invalid config_json: {e}", n.id))
        })?
    };
    if n.behavior_version == Some(0) {
        return Err(Status::invalid_argument("behaviorVersion must be positive"));
    }
    Ok(Node {
        behavior_version: n.behavior_version,
        id: n.id.clone(),
        kind: n.r#type.clone(),
        config,
        disabled: n.disabled,
        name: n.name.trim().to_owned(),
        description: match &n.description {
            Some(value) => wormation_engine::NodeDescription::new(
                &n.id,
                value.text.clone(),
                value.display.clone(),
            )
            .map_err(|error| Status::invalid_argument(error.to_string()))?,
            None => None,
        },
        pin_data: if n.pin_data_json.is_empty() {
            Default::default()
        } else {
            if n.pin_data_json.len() > wormation_engine::MAX_PIN_BYTES {
                return Err(Status::invalid_argument(format!(
                    "node `{}`: pinned data exceeds 1 MiB",
                    n.id
                )));
            }
            serde_json::from_str(&n.pin_data_json).map_err(|error| {
                Status::invalid_argument(format!("node `{}`: invalid pinned data: {error}", n.id))
            })?
        },
        settings: n
            .settings
            .as_ref()
            .map(node_settings_from_pb)
            .transpose()?
            .unwrap_or_default(),
        position: Some(Position { x: n.x, y: n.y }),
    })
}

pub fn definition_from_pb(flow: &pb::Flow) -> Result<FlowDefinition, Status> {
    let nodes = flow
        .nodes
        .iter()
        .map(node_from_pb)
        .collect::<Result<_, Status>>()?;
    let edges = flow
        .edges
        .iter()
        .map(|e| Edge {
            from: e.from.clone(),
            to: e.to.clone(),
            from_port: port_from_pb(&e.from_port),
            to_port: port_from_pb(&e.to_port),
        })
        .collect();
    Ok(FlowDefinition { nodes, edges })
}

/// A stored, validated plugin glyph (plan 179) as API message. Values that do
/// not parse as a glyph are dropped rather than passed on.
pub fn glyph_to_pb(value: &serde_json::Value) -> Option<pb::IconGlyph> {
    use wormation_plugin_host::icon::{Element, Glyph};
    fn element(e: Element) -> pb::IconElement {
        pb::IconElement {
            tag: e.tag,
            attrs: e.attrs.into_iter().collect(),
            children: e.children.into_iter().map(element).collect(),
        }
    }
    let glyph: Glyph = serde_json::from_value(value.clone()).ok()?;
    Some(pb::IconGlyph {
        view_box: glyph.view_box,
        attrs: glyph.attrs.into_iter().collect(),
        children: glyph.children.into_iter().map(element).collect(),
    })
}

pub fn node_type_to_pb(mut d: NodeDescriptor) -> pb::NodeType {
    let plugin_types: Vec<String> = d.plugin_types().into_iter().map(str::to_owned).collect();
    let custom_icon = d
        .config_schema
        .as_object_mut()
        .and_then(|schema| schema.remove(wormation_plugin_host::tenant::ICON_SCHEMA_KEY))
        .and_then(|glyph| glyph_to_pb(&glyph));
    let trigger_input = d.trigger_input().map(|contract| pb::TriggerInputContract {
        item_input: contract.item_input,
        fields: contract
            .fields
            .into_iter()
            .map(|field| pb::TriggerInputField {
                path: field.path,
                value_type: field.value_type.as_str().into(),
                required: field.required,
                nullable: field.nullable,
                description: field.description,
            })
            .collect(),
        capture: contract
            .capture
            .map(|capture| capture.as_str())
            .unwrap_or_default()
            .into(),
        hint: contract.hint.into(),
    });
    pb::NodeType {
        custom_icon,
        replacement: wormation_app::plugin_replacement::replacement(&d.kind)
            .map_or_else(String::new, |r| r.target.into()),
        behavior_version: None,
        insertion_default: false,
        deprecated: false,
        r#type: d.kind.into(),
        display_name: d.display_name.into(),
        category: d.category.into(),
        description: d.description.into(),
        icon: d.icon.into(),
        inputs: d.inputs,
        outputs: d.outputs,
        dynamic_outputs: d.dynamic_outputs,
        trigger: d.trigger,
        trigger_input,
        config_schema_json: d.config_schema.to_string(),
        credentials: d
            .credentials
            .iter()
            .map(|field| pb::NodeCredentialField {
                field: field.field.into(),
                types: field
                    .types
                    .iter()
                    .map(|id| (*id).into())
                    .chain(plugin_types.iter().cloned())
                    .collect(),
                required: field.required,
            })
            .collect(),
    }
}

fn policy_to_pb(policy: DataPolicy) -> pb::DataPolicy {
    match policy {
        DataPolicy::Full => pb::DataPolicy::Full,
        DataPolicy::OnError => pb::DataPolicy::OnError,
        DataPolicy::None => pb::DataPolicy::None,
    }
}

pub fn settings_from_pb(settings: &pb::FlowSettings) -> Result<FlowSettings, Status> {
    let data_policy = match pb::DataPolicy::try_from(settings.data_policy) {
        Ok(pb::DataPolicy::Full) => Some(DataPolicy::Full),
        Ok(pb::DataPolicy::OnError) => Some(DataPolicy::OnError),
        Ok(pb::DataPolicy::None) => Some(DataPolicy::None),
        Ok(pb::DataPolicy::Unspecified) => None,
        Err(_) => return Err(Status::invalid_argument("invalid data policy")),
    };
    if u64::from(settings.timeout_ms) > wormation_engine::MAX_NODE_TIMEOUT_MS {
        return Err(Status::invalid_argument(
            "flow timeout must not exceed 24 hours",
        ));
    }
    if settings.max_concurrent_runs > 10_000 {
        return Err(Status::invalid_argument(
            "flow concurrency must not exceed 10,000",
        ));
    }
    let error_flow_id = (!settings.error_flow_id.is_empty())
        .then(|| super::parse_id(&settings.error_flow_id))
        .transpose()?;
    let folder = settings.folder.trim().to_owned();
    let tags =
        wormation_app::flow_directory::normalize_tags(&settings.tags).map_err(super::app_err)?;
    if folder.chars().count() > 120 {
        return Err(Status::invalid_argument(
            "provide a folder name up to 120 characters",
        ));
    }
    if !settings.environment.is_empty() {
        wormation_app::environments::validate_name(&settings.environment)
            .map_err(super::app_err)?;
    }
    let admission_key_path = settings.admission_key_path.trim();
    let admission_key_path = (!admission_key_path.is_empty())
        .then(|| admission_key_path.to_owned().try_into())
        .transpose()
        .map_err(Status::invalid_argument)?;
    Ok(FlowSettings {
        timezone: settings
            .timezone
            .as_deref()
            .map(str::parse)
            .transpose()
            .map_err(Status::invalid_argument)?,
        data_policy,
        error_flow_id,
        timeout_ms: (settings.timeout_ms != 0).then_some(settings.timeout_ms),
        folder,
        tags,
        max_concurrent_runs: (settings.max_concurrent_runs > 0)
            .then_some(settings.max_concurrent_runs),
        environment: (!settings.environment.is_empty()).then(|| settings.environment.clone()),
        parallel_nodes: settings.parallel_nodes,
        admission_key_path,
    })
}

pub fn settings_to_pb(settings: FlowSettings) -> pb::FlowSettings {
    pb::FlowSettings {
        timezone: Some(settings.timezone.map_or("UTC", |zone| zone.name()).into()),
        data_policy: settings
            .data_policy
            .map_or(pb::DataPolicy::Unspecified, policy_to_pb)
            .into(),
        error_flow_id: settings
            .error_flow_id
            .map(|id| id.to_string())
            .unwrap_or_default(),
        timeout_ms: settings.timeout_ms.unwrap_or_default(),
        folder: settings.folder,
        tags: settings.tags,
        max_concurrent_runs: settings.max_concurrent_runs.unwrap_or_default(),
        environment: settings.environment.unwrap_or_default(),
        parallel_nodes: settings.parallel_nodes,
        admission_key_path: settings
            .admission_key_path
            .map_or_else(String::new, |path| path.as_str().to_owned()),
    }
}

fn node_settings_from_pb(settings: &pb::NodeSettings) -> Result<NodeSettings, Status> {
    let on_error = match pb::OnError::try_from(settings.on_error) {
        Ok(pb::OnError::Unspecified | pb::OnError::Stop) => OnError::Stop,
        Ok(pb::OnError::Continue) => OnError::Continue,
        Ok(pb::OnError::ErrorOutput) => OnError::ErrorOutput,
        Err(_) => return Err(Status::invalid_argument("invalid on-error setting")),
    };
    let retry = settings
        .retry
        .as_ref()
        .map(|settings| {
            let backoff = match pb::Backoff::try_from(settings.backoff) {
                Ok(pb::Backoff::Unspecified | pb::Backoff::Fixed) => Backoff::Fixed,
                Ok(pb::Backoff::Exponential) => Backoff::Exponential,
                Err(_) => return Err(Status::invalid_argument("invalid backoff setting")),
            };
            Ok(Retry {
                max_attempts: settings.max_attempts.try_into().map_err(|_| {
                    Status::invalid_argument("maximum attempts must be between 1 and 10")
                })?,
                backoff,
                delay_ms: u64::from(settings.delay_ms),
                max_delay_ms: u64::from(settings.max_delay_ms),
            })
        })
        .transpose()?;
    Ok(NodeSettings {
        on_error,
        retry,
        timeout_ms: (settings.timeout_ms != 0).then_some(u64::from(settings.timeout_ms)),
        emit_empty_success: settings.emit_empty_success,
    })
}

fn node_settings_to_pb(settings: NodeSettings) -> pb::NodeSettings {
    let on_error = match settings.on_error {
        OnError::Stop => pb::OnError::Stop,
        OnError::Continue => pb::OnError::Continue,
        OnError::ErrorOutput => pb::OnError::ErrorOutput,
    };
    pb::NodeSettings {
        on_error: on_error.into(),
        timeout_ms: settings.timeout_ms.unwrap_or_default() as u32,
        emit_empty_success: settings.emit_empty_success,
        retry: settings.retry.map(|retry| {
            let backoff = match retry.backoff {
                Backoff::Fixed => pb::Backoff::Fixed,
                Backoff::Exponential => pb::Backoff::Exponential,
            };
            pb::RetrySettings {
                max_attempts: u32::from(retry.max_attempts),
                backoff: backoff.into(),
                delay_ms: retry.delay_ms as u32,
                max_delay_ms: retry.max_delay_ms as u32,
            }
        }),
    }
}

pub fn run_to_pb(r: RunSummary) -> pb::Run {
    let waiting = r.status == wormation_db::RunStatus::Waiting
        && r.awaiting_node.is_none()
        && r.breakpoint_pause_id.is_none();
    pb::Run {
        id: r.id.to_string(),
        flow_id: r.flow_id.to_string(),
        status: r.status.as_str().into(),
        trigger: r.trigger,
        trigger_node_id: r.trigger_node.unwrap_or_default(),
        retry_of: r.retry_of.map(|id| id.to_string()).unwrap_or_default(),
        parent_run_id: r.parent_run_id.map(|id| id.to_string()).unwrap_or_default(),
        parent_flow_id: r
            .parent_flow_id
            .map(|id| id.to_string())
            .unwrap_or_default(),
        parent_node_id: r.parent_node_id.unwrap_or_default(),
        mode: r.mode,
        error: r.error.unwrap_or_default(),
        attempts: r.attempts,
        created_at: r.created_at.to_rfc3339(),
        started_at: time(r.started_at),
        finished_at: time(r.finished_at),
        resume_at: if waiting {
            r.run_after.to_rfc3339()
        } else {
            String::new()
        },
        draft: r.draft,
        data_policy: policy_to_pb(r.data_policy).into(),
        data_discarded: r.data_policy.outputs_discarded(r.status),
        flow_version: r.flow_version.unwrap_or_default(),
        package_deployment: r.package_deployment.unwrap_or_default(),
        breakpoint: r
            .breakpoint_pause_id
            .zip(r.breakpoint_node)
            .map(|(id, node_id)| pb::BreakpointPause {
                id: id.to_string(),
                node_id,
                expires_at: time(r.breakpoint_expires_at),
            }),
        historical_source: r
            .history_run_id
            .zip(r.history_node_id)
            .map(|(id, node_id)| pb::HistoricalSource {
                run_id: id.to_string(),
                node_id,
                mode: if r.history_test {
                    pb::HistoricalRunMode::TestNode
                } else {
                    pb::HistoricalRunMode::ReuseOutput
                }
                .into(),
            }),
    }
}

pub fn node_state_to_pb(s: NodeState) -> pb::NodeRunState {
    pb::NodeRunState {
        cache_summary: s.cache_summary.map(|row| pb::CacheSummary {
            hits: row.hits,
            misses: row.misses,
            reused: row.reused,
            bypasses: row.bypasses,
            skipped_writes: row.skipped_writes,
            reasons: row.0.reasons.into_iter().collect(),
        }),
        plugin_digest: s.plugin_digest.unwrap_or_default(),
        node_id: s.node_id,
        status: s.status.as_str().into(),
        item_counts: s.item_counts.0.into_iter().collect(),
        error: s.error.unwrap_or_default(),
        started_at: s.started_at.to_rfc3339(),
        finished_at: time(s.finished_at),
        resume_at: time(s.resume_at),
        attempts: s.attempts,
        error_count: s.error_count,
        retry_at: time(s.retry_at),
        usage_json: s.usage.map(|usage| usage.0.to_string()).unwrap_or_default(),
        reused_from: s.reused_from.map(|id| id.to_string()).unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn node_description_round_trip_and_validation() {
        let mut node = pb::FlowNode {
            id: "invoices".into(),
            r#type: "core.noop".into(),
            ..Default::default()
        };
        assert!(node_from_pb(&node).unwrap().description.is_none());
        for mode in [None, Some("hover"), Some("icon"), Some("sticky")] {
            node.description = Some(pb::NodeDescription {
                text: "é".repeat(16_384),
                display: mode.map(String::from),
            });
            let step = node_from_pb(&node).unwrap();
            assert!(step.config.is_null());
            let (nodes, _) = definition_to_pb(FlowDefinition {
                nodes: vec![step.clone()],
                edges: vec![],
            });
            assert_eq!(node_from_pb(&nodes[0]).unwrap(), step);
            assert_eq!(step.description.unwrap().display, mode.unwrap_or("hidden"));
        }
        node.description = Some(pb::NodeDescription {
            text: " \n ".into(),
            display: None,
        });
        assert!(node_from_pb(&node).unwrap().description.is_none());
        for (text, display) in [
            ("é".repeat(16_385), None),
            ("test".into(), Some("other".into())),
        ] {
            node.description = Some(pb::NodeDescription { text, display });
            let error = node_from_pb(&node).unwrap_err();
            assert_eq!(error.code(), tonic::Code::InvalidArgument);
            assert!(error.message().contains("invoices"));
        }
    }

    fn descriptor(schema: serde_json::Value) -> NodeDescriptor {
        NodeDescriptor {
            kind: "tenantpkg.vash.app@1.0.0:abc".into(),
            display_name: "App".into(),
            category: "vash".into(),
            description: "".into(),
            icon: "package".into(),
            inputs: vec!["main".into()],
            outputs: vec!["main".into()],
            dynamic_outputs: false,
            trigger: false,
            config_schema: schema,
            credentials: &[],
        }
    }

    #[test]
    fn plugin_glyph_moves_from_the_schema_to_the_node_type() {
        let glyph = json!({"viewBox": "0 0 24 24", "attrs": {"fill": "none"},
            "children": [{"tag": "g", "children": [{"tag": "circle", "attrs": {"r": "2"}}]}]});
        let pb = node_type_to_pb(descriptor(json!({"fields": [], "pluginIcon": glyph})));
        let icon = pb.custom_icon.expect("custom icon");
        assert_eq!(icon.view_box, "0 0 24 24");
        assert_eq!(icon.attrs["fill"], "none");
        assert_eq!(icon.children[0].children[0].tag, "circle");
        assert_eq!(pb.icon, "package");
        assert!(!pb.config_schema_json.contains("pluginIcon"));

        let plain = node_type_to_pb(descriptor(json!({"fields": []})));
        assert!(plain.custom_icon.is_none());
        assert!(glyph_to_pb(&json!({"children": "nope"})).is_none());
    }
}
