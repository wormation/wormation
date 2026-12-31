use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;
use wormation_db::{
    PgPool, Uuid,
    event_triggers::Outcome,
    published_fleet as store,
    stream_triggers::Status,
    triggers::{self, SavedTrigger},
};
use wormation_engine::FlowDefinition;
use wormation_triggers::{CRON, ERROR, MANUAL, WEBHOOK, event, package, subflow};

use crate::{Error, Result};

const MAX_PAGE: u32 = 12;
const DETAIL_PAGE: usize = 20;
/// A schedule this late has been missed, not just delayed by a busy server.
pub(crate) const SCHEDULE_GRACE: chrono::TimeDelta = chrono::TimeDelta::minutes(5);

#[derive(Default)]
pub struct Query {
    pub after: Option<Uuid>,
    pub flow: Option<Uuid>,
    pub limit: Option<u32>,
    pub detail_offset: u32,
}

#[derive(Serialize)]
pub struct Page {
    pub flows: Vec<Entry>,
    pub next_after: Option<Uuid>,
}

#[derive(Serialize)]
pub struct Entry {
    pub id: Uuid,
    pub name: String,
    pub active: bool,
    pub version: i64,
    pub last_run: Option<LastRun>,
    pub last_retained_activity: Option<DateTime<Utc>>,
    pub recent_activity: bool,
    pub trigger_issues: u32,
    pub dependency_issues: u32,
    pub facts: Vec<Fact>,
    pub next_detail_offset: Option<u32>,
}

#[derive(Serialize)]
pub struct LastRun {
    pub id: Uuid,
    pub status: &'static str,
    pub created_at: DateTime<Utc>,
    pub version: Option<i64>,
}

#[derive(Serialize)]
#[serde(tag = "kind", content = "detail", rename_all = "snake_case")]
pub enum Fact {
    Trigger(Trigger),
    Dependency(Dependency),
    Model(Model),
    NodeType(NodeType),
}

#[derive(Serialize)]
pub struct Trigger {
    pub node_id: String,
    pub node_name: String,
    pub node_type: String,
    pub status: TriggerStatus,
    pub last_attempt_at: Option<DateTime<Utc>>,
    pub last_success_at: Option<DateTime<Utc>>,
    pub next_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TriggerStatus {
    Ready,
    OnDemand,
    Inactive,
    Unregistered,
    AwaitingPoll,
    Polling,
    Overdue,
    Failed,
    Connecting,
    Disconnected,
}

impl TriggerStatus {
    pub(crate) fn issue(self) -> bool {
        matches!(
            self,
            Self::Unregistered | Self::Overdue | Self::Failed | Self::Disconnected
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Relation {
    ExecuteFlow,
    AgentTool,
    ErrorFlow,
    PackageEntry,
}

#[derive(Serialize)]
pub struct Dependency {
    pub relation: Relation,
    pub node_id: Option<String>,
    pub target_id: Option<Uuid>,
    pub target_name: Option<String>,
    pub status: DependencyStatus,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DependencyStatus {
    Ready,
    Dynamic,
    Invalid,
    Missing,
    Unpublished,
    Inactive,
    MissingTrigger,
    Archived,
}

impl DependencyStatus {
    pub(crate) fn issue(self, relation: Relation) -> bool {
        match self {
            Self::Ready => false,
            Self::Inactive => relation == Relation::ErrorFlow,
            _ => true,
        }
    }
}

#[derive(Serialize)]
pub struct Model {
    pub node_id: String,
    pub node_type: String,
    pub model: Option<String>,
}

#[derive(Serialize)]
pub struct NodeType {
    pub node_type: String,
    pub count: u32,
    pub integration: bool,
}

pub async fn list(pool: &PgPool, tenant: Uuid, query: Query) -> Result<Page> {
    if query.flow.is_some() && query.after.is_some() {
        return Err(Error::Invalid("select a flow or a fleet cursor".into()));
    }
    if query.flow.is_none() && query.detail_offset != 0 {
        return Err(Error::Invalid("select a flow to page its inventory".into()));
    }
    let limit = if query.flow.is_some() {
        1
    } else {
        query.limit.unwrap_or(8).clamp(1, MAX_PAGE)
    };
    let mut tx = pool.begin().await.map_err(wormation_db::DbError::from)?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await
        .map_err(wormation_db::DbError::from)?;
    let mut rows = store::page(
        &mut *tx,
        tenant,
        query.after,
        query.flow,
        i64::from(limit) + 1,
    )
    .await?;
    if query.flow.is_some() && rows.is_empty() {
        return Err(Error::NotFound("published flow"));
    }
    let has_more = rows.len() > limit as usize;
    rows.truncate(limit as usize);
    let next_after = if has_more {
        rows.last().map(|row| row.id)
    } else {
        None
    };
    let flows = inspect(&mut tx, tenant, rows)
        .await?
        .into_iter()
        .map(|row| entry(row, query.detail_offset))
        .collect();
    tx.commit().await.map_err(wormation_db::DbError::from)?;
    Ok(Page { flows, next_after })
}

/// A published flow with everything the inventory knows about it, issues first.
pub(crate) struct Inspected {
    pub row: store::Published,
    pub facts: Vec<Fact>,
    trigger_issues: u32,
    dependency_issues: u32,
}

/// Health and inventory share these rules, so both report the same state.
pub(crate) async fn inspect(
    tx: &mut sqlx::PgConnection,
    tenant: Uuid,
    rows: Vec<store::Published>,
) -> Result<Vec<Inspected>> {
    let flow_ids: Vec<_> = rows.iter().map(|row| row.id).collect();
    let mut prepared = Vec::with_capacity(rows.len());
    let mut package_entries = BTreeMap::new();
    for row in rows {
        let links = dependencies(
            tx,
            tenant,
            &row.definition,
            row.settings.0.error_flow_id,
            &mut package_entries,
        )
        .await?;
        prepared.push((row, links));
    }
    let target_ids: Vec<_> = prepared
        .iter()
        .flat_map(|(_, links)| links)
        .filter_map(|link| link.target_id)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let targets: BTreeMap<_, _> = store::targets(&mut *tx, tenant, &target_ids)
        .await?
        .into_iter()
        .map(|target| (target.id, target))
        .collect();
    let registrations = triggers::list_for_flows(&mut *tx, tenant, &flow_ids).await?;
    let callbacks = triggers::callback_ingress::kinds(&mut *tx, tenant).await?;
    let mut by_flow = BTreeMap::<_, BTreeMap<_, _>>::new();
    for row in registrations {
        by_flow
            .entry(row.flow_id)
            .or_default()
            .insert(row.node_id.clone(), row);
    }
    Ok(prepared
        .into_iter()
        .map(|(row, links)| {
            let registrations = by_flow.remove(&row.id).unwrap_or_default();
            facts(row, links, &targets, &registrations, &callbacks)
        })
        .collect())
}

pub(crate) async fn dependencies(
    tx: &mut sqlx::PgConnection,
    tenant: Uuid,
    definition: &FlowDefinition,
    error_flow: Option<Uuid>,
    package_entries: &mut BTreeMap<package::Reference, DependencyStatus>,
) -> Result<Vec<Dependency>> {
    let mut links = references(definition, error_flow);
    for node in definition
        .nodes
        .iter()
        .filter(|n| !n.disabled && n.kind == package::CALL_KIND)
    {
        let mut dependency = Dependency {
            relation: Relation::PackageEntry,
            node_id: Some(label(&node.id)),
            target_id: None,
            target_name: None,
            status: DependencyStatus::Invalid,
        };
        if let Ok(reference) = package::Reference::from_config(&node.config) {
            dependency.target_name = Some(label(&format!(
                "{}@{} / {}",
                reference.release.package, reference.release.version, reference.entry
            )));
            dependency.status = match package_entries.entry(reference) {
                std::collections::btree_map::Entry::Occupied(entry) => *entry.get(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    let available = wormation_db::packages::resolve(&mut *tx, tenant, entry.key())
                        .await?
                        .is_some();
                    *entry.insert(if available {
                        DependencyStatus::Ready
                    } else {
                        DependencyStatus::Missing
                    })
                }
            };
        }
        links.push(dependency);
    }
    Ok(links)
}

impl Dependency {
    pub(crate) fn resolve_target(&mut self, target: &store::Target) {
        self.target_name = Some(label(&target.name));
        let has_trigger = if self.relation == Relation::ErrorFlow {
            target.error_trigger
        } else {
            target.subflow_trigger
        };
        self.status = if target.archived {
            DependencyStatus::Archived
        } else if !target.published {
            DependencyStatus::Unpublished
        } else if !has_trigger {
            DependencyStatus::MissingTrigger
        } else if !target.active {
            DependencyStatus::Inactive
        } else {
            DependencyStatus::Ready
        };
    }
}

pub(crate) fn label(value: &str) -> String {
    value.chars().take(200).collect()
}

pub(crate) fn references(definition: &FlowDefinition, error_flow: Option<Uuid>) -> Vec<Dependency> {
    let mut result = Vec::new();
    if let Some(target) = error_flow {
        result.push(Dependency {
            relation: Relation::ErrorFlow,
            node_id: None,
            target_id: Some(target),
            target_name: None,
            status: DependencyStatus::Missing,
        });
    }
    for node in definition.nodes.iter().filter(|node| !node.disabled) {
        match node.kind.as_str() {
            subflow::EXECUTE_KIND if node.config["mode"] == subflow::DYNAMIC_MODE => {
                match subflow::dynamic_targets(&node.config) {
                    Ok(targets) => result.extend(
                        targets
                            .into_values()
                            .collect::<BTreeSet<_>>()
                            .into_iter()
                            .map(|target_id| Dependency {
                                relation: Relation::ExecuteFlow,
                                node_id: Some(label(&node.id)),
                                target_id: Some(target_id),
                                target_name: None,
                                status: DependencyStatus::Missing,
                            }),
                    ),
                    Err(_) => result.push(reference(Relation::ExecuteFlow, &node.id, &Value::Null)),
                }
            }
            subflow::EXECUTE_KIND => result.push(reference(
                Relation::ExecuteFlow,
                &node.id,
                &node.config["flowId"],
            )),
            "ai.agent" => {
                let raw = &node.config["tools"];
                let parsed;
                let tools = if let Some(text) = raw.as_str() {
                    parsed = serde_json::from_str::<Value>(text).unwrap_or_default();
                    &parsed
                } else {
                    raw
                };
                if let Some(tools) = tools.as_array() {
                    for tool in tools.iter().filter(|tool| tool["kind"] == "flow") {
                        result.push(reference(Relation::AgentTool, &node.id, &tool["flowId"]));
                    }
                }
            }
            _ => {}
        }
    }
    result
}

fn reference(relation: Relation, node: &str, value: &Value) -> Dependency {
    let raw = value.as_str().unwrap_or_default();
    let target_id = raw.parse::<Uuid>().ok();
    let status = if target_id.is_some() {
        DependencyStatus::Missing
    } else if raw.contains("{{") {
        DependencyStatus::Dynamic
    } else {
        DependencyStatus::Invalid
    };
    Dependency {
        relation,
        node_id: Some(label(node)),
        target_id,
        target_name: None,
        status,
    }
}

fn trigger_status(
    active: bool,
    scheduled: bool,
    registered: Option<&SavedTrigger>,
) -> TriggerStatus {
    use TriggerStatus::*;
    if !scheduled {
        return OnDemand;
    }
    if !active {
        return Inactive;
    }
    let Some(row) = registered else {
        return Unregistered;
    };
    if let Some(stream) = &row.stream {
        return match stream.0.status {
            Status::Connected => Ready,
            Status::Waiting | Status::Connecting => Connecting,
            Status::Reconnecting | Status::Failed | Status::Stopped => Disconnected,
        };
    }
    if !row.is_poll {
        let late = |at| Utc::now() - at > SCHEDULE_GRACE;
        return if row.next_fire_at.is_some_and(late) {
            Overdue
        } else {
            Ready
        };
    }
    match (
        row.poll.outcome,
        row.poll.overdue,
        row.poll.in_progress,
        row.poll.previously_polled,
    ) {
        (Some(Outcome::SourceError | Outcome::TimedOut), _, _, _) => Failed,
        (_, true, _, _) => Overdue,
        (_, _, true, _) => Polling,
        (_, _, _, false) => AwaitingPoll,
        _ => Ready,
    }
}

fn facts(
    row: store::Published,
    links: Vec<Dependency>,
    targets: &BTreeMap<Uuid, store::Target>,
    registrations: &BTreeMap<String, SavedTrigger>,
    callbacks: &BTreeSet<String>,
) -> Inspected {
    let mut facts = Vec::new();
    let mut models = Vec::new();
    let mut types = BTreeMap::<_, u32>::new();
    let mut trigger_issues = 0;
    let mut dependency_issues = 0;
    for node in &row.definition.nodes {
        *types.entry(node.kind.as_str()).or_default() += 1;
        if node.disabled {
            continue;
        }
        let kind = node.kind.as_str();
        let scheduled = matches!(
            kind,
            WEBHOOK
                | CRON
                | event::RSS
                | event::FILE
                | event::IMAP
                | event::KAFKA
                | event::MQTT
                | event::RABBITMQ
                | event::SSE
                | wormation_triggers::github::KIND
        ) || callbacks.contains(kind);
        if scheduled || matches!(kind, MANUAL | ERROR | subflow::KIND) {
            let registration = registrations.get(&node.id);
            let status = if kind == ERROR && !row.active {
                TriggerStatus::Inactive
            } else {
                trigger_status(row.active, scheduled, registration)
            };
            trigger_issues += u32::from(status.issue());
            facts.push(Fact::Trigger(Trigger {
                node_id: label(&node.id),
                node_name: label(&node.name),
                node_type: label(kind),
                status,
                last_attempt_at: registration.and_then(|row| {
                    row.poll
                        .last_attempt_at
                        .or_else(|| row.stream.as_ref()?.0.connected_at)
                        .or(row.delivery.delivery_received_at)
                }),
                last_success_at: registration.and_then(|row| {
                    row.poll
                        .last_success_at
                        .or_else(|| row.stream.as_ref()?.0.last_event_at)
                        .or(row.delivery.delivery_received_at)
                }),
                next_at: registration.and_then(|row| {
                    if row.is_poll {
                        row.poll.next_poll_at
                    } else {
                        row.next_fire_at
                    }
                }),
            }));
        }
        if matches!(
            kind,
            "ai.chat"
                | "ai.extract"
                | "ai.classify"
                | "ai.embed"
                | "ai.agent"
                | "ai.yesNo"
                | "ai.decide"
        ) {
            models.push(Fact::Model(Model {
                node_id: label(&node.id),
                node_type: label(kind),
                model: node.config["model"]
                    .as_str()
                    .map(str::trim)
                    .filter(|model| !model.is_empty())
                    .map(label),
            }));
        }
    }
    for mut link in links {
        if let Some(target) = link.target_id.and_then(|id| targets.get(&id)) {
            link.resolve_target(target);
        }
        dependency_issues += u32::from(link.status.issue(link.relation));
        facts.push(Fact::Dependency(link));
    }
    // Surface diagnostic facts first even when a large graph needs several pages.
    facts.sort_by_key(|fact| match fact {
        Fact::Trigger(trigger) => !trigger.status.issue(),
        Fact::Dependency(link) => !link.status.issue(link.relation),
        _ => true,
    });
    facts.extend(models);
    facts.extend(types.into_iter().map(|(kind, count)| {
        Fact::NodeType(NodeType {
            node_type: label(kind),
            count,
            integration: kind.starts_with("integration."),
        })
    }));
    Inspected {
        row,
        facts,
        trigger_issues,
        dependency_issues,
    }
}

fn entry(inspected: Inspected, offset: u32) -> Entry {
    let Inspected {
        row,
        facts,
        trigger_issues,
        dependency_issues,
    } = inspected;
    let next_detail_offset = (facts.len() > offset as usize + DETAIL_PAGE)
        .then_some(offset.saturating_add(DETAIL_PAGE as u32));
    Entry {
        id: row.id,
        name: label(&row.name),
        version: row.version,
        active: row.active,
        last_run: row
            .last_run_id
            .zip(row.last_run_status)
            .zip(row.last_run_at)
            .map(|((id, status), created_at)| LastRun {
                id,
                status: status.as_str(),
                created_at,
                version: row.last_run_version,
            }),
        last_retained_activity: row.last_start_at,
        recent_activity: row.recent_activity,
        trigger_issues,
        dependency_issues,
        facts: facts
            .into_iter()
            .skip(offset as usize)
            .take(DETAIL_PAGE)
            .collect(),
        next_detail_offset,
    }
}

#[test]
fn inactive_error_targets_are_issues_but_inactive_subflows_are_callable() {
    let status = DependencyStatus::Inactive;
    assert!(status.issue(Relation::ErrorFlow));
    assert!(!status.issue(Relation::ExecuteFlow));
    assert!(!status.issue(Relation::AgentTool));
}
