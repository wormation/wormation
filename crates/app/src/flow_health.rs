//! Which published flows need someone to act, and why.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use wormation_db::{PgPool, Uuid, published_fleet as store};
use wormation_engine::FlowDefinition;
use wormation_triggers::subflow;

use crate::{
    Error, Result,
    published_fleet::{
        Dependency, DependencyStatus, Fact, Inspected, Relation, Trigger, TriggerStatus, inspect,
        label,
    },
};

pub const DEFAULT_LIMIT: u32 = 50;
pub const MAX_LIMIT: u32 = 100;
const MAX_SEARCH: usize = 200;
const MAX_MESSAGE: usize = 300;
/// Enough for a row. The inventory lists the rest.
const MAX_ITEMS: usize = 10;
/// Definitions can be large, so only this many are in memory at once.
const BATCH: i64 = 50;

/// Ordered by urgency.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Failing,
    Warning,
    Healthy,
    Inactive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProblemKind {
    /// The latest finished execution failed.
    ExecutionsFailing,
    /// Executions failed, but the latest one succeeded.
    ExecutionsRecovered,
    Trigger,
    Dependency,
}

#[derive(Serialize)]
pub struct Problem {
    pub kind: ProblemKind,
    pub warning: bool,
    pub node_id: Option<String>,
    pub node_name: Option<String>,
    pub node_type: Option<String>,
    pub trigger_status: Option<TriggerStatus>,
    pub relation: Option<Relation>,
    pub dependency_status: Option<DependencyStatus>,
    pub target_id: Option<Uuid>,
    pub target_name: Option<String>,
    pub run_id: Option<Uuid>,
    /// Version of the failed execution.
    pub version: Option<i64>,
    pub message: Option<String>,
    pub at: Option<DateTime<Utc>>,
    /// Failures in a row, at most 20.
    pub failures: u32,
}

impl Problem {
    fn new(kind: ProblemKind, warning: bool) -> Self {
        Self {
            kind,
            warning,
            node_id: None,
            node_name: None,
            node_type: None,
            trigger_status: None,
            relation: None,
            dependency_status: None,
            target_id: None,
            target_name: None,
            run_id: None,
            version: None,
            message: None,
            at: None,
            failures: 0,
        }
    }
}

/// Finished production executions per hour. The last entry is the current hour.
#[derive(Clone, Default, Serialize)]
pub struct Activity {
    pub succeeded: [u32; 24],
    pub failed: [u32; 24],
}

impl Activity {
    fn failures(&self) -> u32 {
        self.failed.iter().sum()
    }

    fn total(&self) -> u32 {
        self.succeeded.iter().sum::<u32>() + self.failures()
    }
}

#[derive(Serialize)]
pub struct Entry {
    pub id: Uuid,
    pub name: String,
    pub version: i64,
    pub active: bool,
    pub state: State,
    pub problems: Vec<Problem>,
    pub triggers: Vec<Trigger>,
    pub activity: Activity,
    pub last_start_at: Option<DateTime<Utc>>,
}

#[derive(Default, Serialize)]
pub struct Counts {
    pub failing: u32,
    pub warning: u32,
    pub healthy: u32,
    pub inactive: u32,
}

#[derive(Serialize)]
pub struct Page {
    /// All published flows of the tenant, independent of the filters.
    pub counts: Counts,
    pub activity: Activity,
    pub flows: Vec<Entry>,
    pub next_offset: Option<u32>,
}

#[derive(Default)]
pub struct Query {
    pub search: String,
    /// Empty for all states.
    pub states: Vec<State>,
    pub offset: u32,
    pub limit: Option<u32>,
}

#[derive(Default)]
struct Runs {
    activity: Activity,
    last_failed: Option<Uuid>,
    /// Failures since the latest success.
    streak: u32,
}

pub async fn list(pool: &PgPool, tenant: Uuid, query: Query) -> Result<Page> {
    let search = query.search.trim().to_lowercase();
    if search.chars().count() > MAX_SEARCH {
        return Err(Error::Invalid(format!(
            "search text must not exceed {MAX_SEARCH} characters"
        )));
    }
    let mut tx = pool.begin().await.map_err(wormation_db::DbError::from)?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await
        .map_err(wormation_db::DbError::from)?;

    let mut runs = BTreeMap::<Uuid, Runs>::new();
    for row in store::hours(&mut *tx, tenant).await? {
        let run = runs.entry(row.flow_id).or_default();
        let hour = row.hour.clamp(0, 23) as usize;
        run.activity.succeeded[hour] = u32::try_from(row.succeeded).unwrap_or(u32::MAX);
        run.activity.failed[hour] = u32::try_from(row.failed).unwrap_or(u32::MAX);
        // Rows are ordered by hour, so the last one is the most recent.
        run.last_failed = row.last_failed.or(run.last_failed);
    }
    for row in store::outcomes(&mut *tx, tenant).await? {
        let run = runs.entry(row.flow_id).or_default();
        run.streak = row.failed.iter().take_while(|failed| **failed).count() as u32;
        if run.streak > 0 {
            run.last_failed = Some(row.run_id);
        }
    }
    let ids: Vec<_> = runs.values().filter_map(|run| run.last_failed).collect();
    let mut failures: BTreeMap<_, _> = store::failures(&mut *tx, tenant, &ids)
        .await?
        .into_iter()
        .map(|failure| (failure.id, failure))
        .collect();

    let mut flows = Vec::new();
    let mut after = None;
    loop {
        let mut rows = store::page(&mut *tx, tenant, after, None, BATCH).await?;
        let more = rows.len() == BATCH as usize;
        after = rows.last().map(|row| row.id);
        rows.retain(|row| !row.archived);
        for inspected in inspect(&mut tx, tenant, rows).await? {
            let run = runs.remove(&inspected.row.id).unwrap_or_default();
            let failure = run.last_failed.and_then(|id| failures.remove(&id));
            flows.push(entry(inspected, run, failure));
        }
        if !more {
            break;
        }
    }
    tx.commit().await.map_err(wormation_db::DbError::from)?;

    let mut counts = Counts::default();
    let mut activity = Activity::default();
    for flow in &flows {
        *match flow.state {
            State::Failing => &mut counts.failing,
            State::Warning => &mut counts.warning,
            State::Healthy => &mut counts.healthy,
            State::Inactive => &mut counts.inactive,
        } += 1;
        for hour in 0..24 {
            activity.succeeded[hour] += flow.activity.succeeded[hour];
            activity.failed[hour] += flow.activity.failed[hour];
        }
    }
    flows.retain(|flow| {
        (query.states.is_empty() || query.states.contains(&flow.state))
            && (search.is_empty() || flow.name.to_lowercase().contains(&search))
    });
    flows.sort_by_cached_key(|flow| {
        (
            flow.state,
            std::cmp::Reverse(flow.activity.failures()),
            flow.name.to_lowercase(),
            flow.id,
        )
    });
    let limit = query.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let end = query.offset.saturating_add(limit);
    let next_offset = (flows.len() > end as usize).then_some(end);
    Ok(Page {
        counts,
        activity,
        flows: flows
            .into_iter()
            .skip(query.offset as usize)
            .take(limit as usize)
            .collect(),
        next_offset,
    })
}

fn entry(inspected: Inspected, run: Runs, failure: Option<store::Failure>) -> Entry {
    let Inspected { row, facts, .. } = inspected;
    // Other flows can call a sub-flow that is switched off.
    let called = run.activity.total() > 0
        && row
            .definition
            .nodes
            .iter()
            .any(|node| !node.disabled && node.kind == subflow::KIND);
    let checked = row.active || called;
    let mut problems = Vec::new();
    if checked && let Some(failure) = failure {
        problems.push(execution_problem(
            &row.definition,
            row.version,
            run.streak,
            failure,
        ));
    }
    let mut triggers = Vec::new();
    for fact in facts {
        match fact {
            Fact::Trigger(trigger) => {
                if checked && trigger.status.issue() {
                    problems.push(Problem {
                        node_id: Some(trigger.node_id.clone()),
                        node_name: Some(trigger.node_name.clone()),
                        node_type: Some(trigger.node_type.clone()),
                        trigger_status: Some(trigger.status),
                        at: trigger.last_success_at,
                        ..Problem::new(ProblemKind::Trigger, false)
                    });
                }
                triggers.push(trigger);
            }
            // The target of a dynamic call is only known at run time.
            Fact::Dependency(link)
                if checked
                    && link.status != DependencyStatus::Dynamic
                    && link.status.issue(link.relation) =>
            {
                problems.push(dependency_problem(&row.definition, link));
            }
            _ => {}
        }
    }
    problems.sort_by_key(|problem| problem.warning);
    let state = match problems.first() {
        Some(problem) if problem.warning => State::Warning,
        Some(_) => State::Failing,
        None if checked => State::Healthy,
        None => State::Inactive,
    };
    problems.truncate(MAX_ITEMS);
    triggers.truncate(MAX_ITEMS);
    Entry {
        id: row.id,
        name: label(&row.name),
        version: row.version,
        active: row.active,
        state,
        problems,
        triggers,
        activity: run.activity,
        last_start_at: row.last_run_at.max(row.last_start_at),
    }
}

fn node_name(definition: &FlowDefinition, id: &str) -> Option<String> {
    definition
        .nodes
        .iter()
        .find(|node| node.id == id)
        .map(|node| label(&node.name))
}

fn execution_problem(
    definition: &FlowDefinition,
    version: i64,
    streak: u32,
    failure: store::Failure,
) -> Problem {
    // A fixed version stays a warning until one of its executions has finished.
    let current = failure.version.is_none_or(|failed| failed == version);
    let kind = if streak > 0 {
        ProblemKind::ExecutionsFailing
    } else {
        ProblemKind::ExecutionsRecovered
    };
    let error = failure.error.unwrap_or_default();
    let (node, message) = failed_node(&error);
    Problem {
        node_id: node.map(label),
        node_name: node.and_then(|id| node_name(definition, id)),
        run_id: Some(failure.id),
        version: failure.version,
        message: Some(shorten(message)).filter(|message| !message.is_empty()),
        at: Some(failure.created_at),
        failures: streak,
        ..Problem::new(kind, streak == 0 || !current)
    }
}

fn dependency_problem(definition: &FlowDefinition, link: Dependency) -> Problem {
    Problem {
        node_name: link
            .node_id
            .as_deref()
            .and_then(|id| node_name(definition, id)),
        node_id: link.node_id,
        relation: Some(link.relation),
        dependency_status: Some(link.status),
        target_id: link.target_id,
        target_name: link.target_name,
        // The flow itself still works; only its failures go unnoticed.
        ..Problem::new(
            ProblemKind::Dependency,
            link.relation == Relation::ErrorFlow && link.status == DependencyStatus::Inactive,
        )
    }
}

/// Splits the engine's "node `id` failed: reason".
fn failed_node(error: &str) -> (Option<&str>, &str) {
    error
        .strip_prefix("node `")
        .and_then(|rest| rest.split_once("` failed: "))
        .map_or((None, error), |(id, reason)| (Some(id), reason))
}

fn shorten(message: &str) -> String {
    let line = message.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= MAX_MESSAGE {
        return line;
    }
    line.chars()
        .take(MAX_MESSAGE)
        .chain(std::iter::once('…'))
        .collect()
}

#[test]
fn errors_name_the_failed_node_and_stay_short() {
    assert_eq!(
        failed_node("node `api1` failed: error 404"),
        (Some("api1"), "error 404")
    );
    assert_eq!(failed_node("timed out"), (None, "timed out"));
    assert_eq!(shorten(" a\n  b "), "a b");
    assert_eq!(shorten(&"é".repeat(400)).chars().count(), MAX_MESSAGE + 1);
}
