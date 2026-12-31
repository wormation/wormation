//! Tenant schedule inventory shared by management MCP and FlowService.
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, Datelike, Duration, TimeZone, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use wormation_db::{PgPool, Uuid, schedules as store};
use wormation_triggers::{Cron, Missed};

use crate::{Error, Result, published_fleet::SCHEDULE_GRACE};

type Instant = DateTime<Utc>;
type Position = (String, Uuid, String);

#[derive(Default, Deserialize, schemars::JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Query {
    pub search: String,
    /// active (scheduled or overdue), scheduled, overdue, inactive, unregistered, exhausted or unavailable.
    pub state: String,
    pub flow_id: String,
    pub node_id: String,
    pub cursor: String,
    /// Default 25, maximum 50.
    pub limit: u32,
    /// Inclusive RFC 3339 instant. Omit both endpoints for inventory only.
    pub from: String,
    /// Exclusive RFC 3339 instant, at most 42 local days after from.
    pub to: String,
    /// IANA display zone for calendar boundaries. Defaults to UTC.
    pub timezone: String,
    /// timeline (up to 24h), day, week, month or exact (requires flow_id and node_id).
    pub granularity: String,
    /// Empty for projections. all, executed, or runs (one trigger). Requires runs:read.
    pub activity: String,
    /// Optional run status in executed or runs mode.
    pub outcome: String,
}

#[derive(Serialize, Default)]
pub struct Page {
    pub schedules: Vec<Schedule>,
    pub next_cursor: String,
    pub server_time: String,
    pub incomplete: bool,
    pub history_available: bool,
    pub history_expired: bool,
    pub incomplete_intervals: Vec<String>,
    pub executions: Vec<Run>,
}

#[derive(Serialize)]
pub struct Run {
    pub id: String,
    pub created_at: String,
    pub status: String,
    pub elapsed_seconds: Option<f64>,
    pub node_name: String,
}

#[derive(Serialize, Default)]
pub struct Schedule {
    pub flow_id: String,
    pub flow_name: String,
    pub version: i64,
    pub draft_version: i64,
    pub in_draft: bool,
    pub node_id: String,
    pub node_name: String,
    pub expression: String,
    pub timezone: String,
    pub inherited: bool,
    pub missed: &'static str,
    pub state: &'static str,
    pub next_fire_at: String,
    pub starts: Vec<Bucket>,
    pub next_from: String,
    pub runs: Vec<Bucket>,
}

#[derive(Serialize)]
pub struct Bucket {
    pub first_at: String,
    pub until: String,
    pub count: u32,
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    pub outcomes: HashMap<String, u32>,
}

fn invalid() -> Error {
    Error::Invalid("Invalid schedule filter, time window or cursor".into())
}

struct Window {
    from: Instant,
    to: Instant,
    ends: Vec<Instant>,
    exact: bool,
}

impl Query {
    fn window(&self) -> Result<Option<Window>> {
        let zone: Tz = if self.timezone.is_empty() {
            Tz::UTC
        } else {
            self.timezone.parse().map_err(|_| invalid())?
        };
        if self.from.is_empty() && self.to.is_empty() && self.granularity.is_empty() {
            return Ok(None);
        }
        let parse = |s: &str| {
            s.parse::<Instant>()
                .ok()
                .filter(|d| (1970..=9999).contains(&d.year()))
                .ok_or_else(invalid)
        };
        let from = parse(&self.from)?;
        let to = parse(&self.to)?;
        let elapsed = to - from;
        let local = to.with_timezone(&zone).naive_local() - from.with_timezone(&zone).naive_local();
        if from >= to || local > Duration::days(42) {
            return Err(invalid());
        }
        let exact = self.granularity == "exact";
        let step = match self.granularity.as_str() {
            "exact" if !self.flow_id.is_empty() && !self.node_id.is_empty() => Some(elapsed),
            "timeline" if elapsed <= Duration::hours(24) => {
                // Align groups to the timeline's grid, e.g. half hours at 12h.
                Some(Duration::seconds((elapsed.num_seconds() / 24).max(1)))
            }
            "day" if local <= Duration::days(1) => Some(Duration::minutes(15)),
            "week" if local <= Duration::days(7) => Some(Duration::hours(1)),
            "month" | "" => None,
            _ => return Err(invalid()),
        };
        let mut ends = Vec::new();
        let mut at = from;
        while at < to {
            let end = if let Some(step) = step {
                at + step
            } else {
                // Midnight may be skipped or repeated. Choose the first valid
                // local minute of the next date, even across a skipped date.
                let midnight = at
                    .with_timezone(&zone)
                    .date_naive()
                    .succ_opt()
                    .and_then(|d| d.and_hms_opt(0, 0, 0))
                    .ok_or_else(invalid)?;
                (0..=1440)
                    .find_map(|m| {
                        zone.from_local_datetime(&(midnight + Duration::minutes(m)))
                            .earliest()
                            .map(|d| d.to_utc())
                    })
                    .ok_or_else(invalid)?
            };
            if end <= at || ends.len() >= 200 {
                return Err(invalid());
            }
            at = end.min(to);
            ends.push(at);
        }
        Ok(Some(Window {
            from,
            to,
            ends,
            exact,
        }))
    }

    fn cursor(&self, tenant: Uuid, pos: &Position) -> String {
        let data = serde_json::to_vec(pos).expect("schedule position");
        let mut scope = serde_json::to_vec(&(
            tenant,
            &self.search,
            &self.state,
            &self.flow_id,
            &self.node_id,
            pos,
        ))
        .expect("schedule filters");
        if !self.activity.is_empty() {
            let bounds = (self.activity == "runs").then_some((&self.from, &self.to));
            scope.extend(
                serde_json::to_vec(&(&self.activity, &self.outcome, bounds)).expect("activity"),
            );
        }
        format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(data),
            hex::encode(Sha256::digest(scope))
        )
    }

    fn position(&self, tenant: Uuid) -> Result<Option<Position>> {
        if self.cursor.is_empty() {
            return Ok(None);
        }
        let (body, _) = self.cursor.split_once('.').ok_or_else(invalid)?;
        let pos = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(body).map_err(|_| invalid())?)
            .map_err(|_| invalid())?;
        if self.cursor != self.cursor(tenant, &pos) {
            return Err(invalid());
        }
        Ok(Some(pos))
    }
}

impl Window {
    fn project(&self, cron: &Cron, due: Instant, now: Instant, row: &mut Schedule) -> Result<()> {
        let next = cron.occurrences().map_err(|_| invalid())?;
        // The persisted tick wins. After downtime the scheduler advances
        // from now, never replaying an interval of missed ticks.
        let seek = |start: Instant| {
            if due > now && due >= start {
                return Some(due);
            }
            let before = (start - Duration::nanoseconds(1)).max(now);
            next(before).filter(|at| *at >= start && *at > now)
        };
        let mut candidate = seek(self.from);
        for &until in &self.ends {
            let Some(first) = candidate else { break };
            if first >= self.to {
                break;
            }
            if first >= until {
                continue;
            }
            let mut count = 0;
            while let Some(at) = candidate.filter(|t| *t < until) {
                if self.exact {
                    row.starts.push(Bucket {
                        first_at: at.to_rfc3339(),
                        until: until.to_rfc3339(),
                        count: 1,
                        outcomes: HashMap::new(),
                    });
                }
                count += 1;
                if count == 100 && !self.exact {
                    candidate = seek(until);
                    break;
                }
                candidate = next(at).filter(|t| *t > at);
                if count == 100 {
                    if let Some(more) = candidate.filter(|t| *t < until) {
                        row.next_from = more.to_rfc3339();
                    }
                    break;
                }
            }
            if !self.exact {
                row.starts.push(Bucket {
                    first_at: first.to_rfc3339(),
                    until: until.to_rfc3339(),
                    count,
                    outcomes: HashMap::new(),
                });
            }
        }
        Ok(())
    }
}

fn rule(row: &store::Row) -> Option<(Cron, bool)> {
    if !row.supported {
        return None;
    }
    let mut published = Cron::parse(&row.config).ok()?;
    let inherited = published.timezone.is_none();
    published.timezone.get_or_insert_with(|| row.zone.clone());
    if row.active
        && let Some(live) = &row.registration
    {
        if live.get("kind")?.as_str()? != "cron" {
            return None;
        }
        published = Cron::parse(live).ok()?;
    }
    published.timezone.as_deref()?.parse::<Tz>().ok()?;
    Some((published, inherited))
}

fn state(row: &store::Row, now: Instant) -> &'static str {
    if !row.active {
        return "inactive";
    }
    if row.registration.is_none() {
        return "unregistered";
    }
    match row.next_fire_at {
        None => "exhausted",
        Some(at) if now - at > SCHEDULE_GRACE => "overdue",
        Some(_) => "scheduled",
    }
}

pub async fn list(pool: &PgPool, tenant: Uuid, q: Query) -> Result<Page> {
    if q.search.chars().count() > 200
        || q.cursor.len() > 16384
        || q.node_id.len() > 4096
        || !matches!(q.activity.as_str(), "" | "all" | "executed" | "runs")
        || (!q.outcome.is_empty()
            && (!matches!(q.activity.as_str(), "executed" | "runs")
                || !matches!(
                    q.outcome.as_str(),
                    "queued" | "running" | "waiting" | "succeeded" | "failed" | "cancelled"
                )))
        || !matches!(
            q.state.as_str(),
            "" | "active"
                | "scheduled"
                | "overdue"
                | "inactive"
                | "unregistered"
                | "exhausted"
                | "unavailable"
        )
    {
        return Err(invalid());
    }
    let flow = (!q.flow_id.is_empty())
        .then(|| q.flow_id.parse::<Uuid>())
        .transpose()
        .map_err(|_| invalid())?;
    let window = q.window()?;
    let limit = if q.limit == 0 {
        25
    } else {
        q.limit.min(50) as usize
    };
    let search = q.search.trim().to_lowercase();
    let mut after = q.position(tenant)?;
    let now = Utc::now();
    let history = if q.activity.is_empty() {
        None
    } else {
        let w = window.as_ref().filter(|w| !w.exact).ok_or_else(invalid)?;
        Some(store::History {
            from: w.from,
            to: w.to.min(now),
            outcome: &q.outcome,
            executed_only: q.activity == "executed",
        })
    };
    let mut page = Page {
        server_time: now.to_rfc3339(),
        history_available: history.is_some(),
        ..Page::default()
    };
    if let Some(h) = &history {
        if h.from < h.to
            && let Some(w) = &window
        {
            let slots = store::incomplete_intervals(pool, tenant, h, flow, &w.ends).await?;
            page.history_expired = !slots.is_empty();
            page.incomplete_intervals = slots
                .into_iter()
                .map(|slot| {
                    let start = if slot == 0 {
                        w.from
                    } else {
                        w.ends[slot as usize - 1]
                    };
                    start.to_rfc3339()
                })
                .collect();
        }
        if q.activity == "runs" {
            let before = after
                .map(|(at, id, _)| at.parse::<Instant>().map(|at| (at, id)))
                .transpose()
                .map_err(|_| invalid())?;
            let mut rows = store::executions(
                pool,
                tenant,
                h,
                flow.ok_or_else(invalid)?,
                &q.node_id,
                before,
                limit as i64 + 1,
            )
            .await?;
            if rows.len() > limit {
                rows.pop();
                let last = rows.last().ok_or_else(invalid)?;
                page.next_cursor = q.cursor(
                    tenant,
                    &(last.created_at.to_rfc3339(), last.id, String::new()),
                );
            }
            page.executions = rows
                .into_iter()
                .map(|r| Run {
                    id: r.id.to_string(),
                    created_at: r.created_at.to_rfc3339(),
                    status: r.status,
                    elapsed_seconds: r.elapsed_seconds,
                    node_name: r.node_name,
                })
                .collect();
            return Ok(page);
        }
    }
    let mut ids = Vec::new();
    'pages: loop {
        let batch = store::page(
            pool,
            tenant,
            flow,
            &q.node_id,
            &search,
            after.as_ref(),
            history.as_ref(),
        )
        .await?;
        let end = batch.len() < store::BATCH as usize;
        for r in batch {
            let previous = after.replace((r.flow_name.clone(), r.flow_id, r.node_id.clone()));
            if r.node_id.is_empty() && r.version != 0 {
                page.incomplete = true;
                continue;
            }
            let status = if r.version == 0 {
                "historical"
            } else {
                state(&r, now)
            };
            let parsed = rule(&r);
            let state = if parsed.is_some() || r.version == 0 {
                status
            } else {
                "unavailable"
            };
            let id = r.flow_id.to_string();
            let expression = parsed.as_ref().map_or("", |(c, _)| c.expression.as_str());
            let matches_state = match q.state.as_str() {
                "" => true,
                "active" => matches!(state, "scheduled" | "overdue"),
                other => other == state,
            };
            if !matches_state
                || ![&r.flow_name, &id, &r.node_id, &r.node_name, expression]
                    .iter()
                    .any(|v| v.to_lowercase().contains(&search))
            {
                continue;
            }
            if page.schedules.len() == limit {
                page.next_cursor = q.cursor(tenant, &previous.ok_or_else(invalid)?);
                break 'pages;
            }
            let mut row = Schedule {
                flow_id: id,
                flow_name: r.flow_name,
                version: r.version,
                draft_version: r.draft_version,
                in_draft: r.in_draft,
                node_id: r.node_id,
                node_name: r.node_name,
                state,
                ..Schedule::default()
            };
            if let Some((cron, inherited)) = parsed {
                if let Some(due) = r.next_fire_at.filter(|_| r.active) {
                    row.next_fire_at = due.to_rfc3339();
                    if let Some(w) = window.as_ref().filter(|_| q.activity != "executed") {
                        // Cron evaluation is CPU-bound. Let other requests and
                        // cancellation run between rules on a dense page.
                        tokio::task::yield_now().await;
                        w.project(&cron, due, now, &mut row)?;
                    }
                }
                row.expression = cron.expression;
                row.timezone = cron.timezone.unwrap_or_default();
                row.inherited = inherited;
                row.missed = match cron.missed {
                    Missed::Skip => "skip",
                    Missed::CatchUpOnce => "catchUpOnce",
                };
            }
            ids.push(r.flow_id);
            page.schedules.push(row);
        }
        if end {
            break;
        }
    }
    if let (Some(h), Some(w)) = (history, window)
        && h.from < h.to
        && !ids.is_empty()
    {
        let nodes: Vec<_> = page.schedules.iter().map(|r| r.node_id.as_str()).collect();
        let counts = store::counts(pool, tenant, &h, &w.ends, &ids, &nodes).await?;
        for item in counts {
            let row = &mut page.schedules[item.idx as usize - 1];
            let until = w.ends[item.slot as usize].min(h.to).to_rfc3339();
            if row.runs.last().is_none_or(|b| b.until != until) {
                row.runs.push(Bucket {
                    first_at: item.first_at.to_rfc3339(),
                    until,
                    count: 0,
                    outcomes: HashMap::new(),
                });
            }
            let bucket = row.runs.last_mut().ok_or_else(invalid)?;
            let count = u32::try_from(item.count).map_err(|_| invalid())?;
            bucket.count = bucket.count.checked_add(count).ok_or_else(invalid)?;
            bucket.outcomes.insert(item.status, count);
        }
    }
    Ok(page)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(from: &str, to: &str, scale: &str) -> Query {
        Query {
            from: from.into(),
            to: to.into(),
            granularity: scale.into(),
            timezone: "Europe/Berlin".into(),
            flow_id: Uuid::nil().to_string(),
            node_id: "clock".into(),
            ..Query::default()
        }
    }

    #[test]
    fn grouped_seconds_are_bounded_and_exact_pages_do_not_repeat() {
        let cron = Cron {
            expression: "* * * * * *".into(),
            ..Cron::default()
        };
        let mut q = query("2026-12-01T00:00:00Z", "2027-01-01T00:00:00Z", "month");
        q.timezone = "UTC".into();
        let w = q.window().unwrap().unwrap();
        let now = w.from - Duration::minutes(1);
        let mut row = Schedule::default();
        w.project(&cron, w.from, now, &mut row).unwrap();
        assert_eq!(row.starts.len(), 31);
        assert!(row.starts.iter().all(|b| b.count == 100));
        assert_eq!(row.starts[30].first_at, "2026-12-31T00:00:00+00:00");
        q.granularity = "exact".into();
        let mut row = Schedule::default();
        q.window()
            .unwrap()
            .unwrap()
            .project(&cron, w.from, now, &mut row)
            .unwrap();
        assert_eq!(row.starts.len(), 100);
        assert_eq!(row.next_from, "2026-12-01T00:01:40+00:00");
        q.from = row.next_from;
        q.to = "2026-12-01T00:01:41Z".into();
        let mut row = Schedule::default();
        q.window()
            .unwrap()
            .unwrap()
            .project(&cron, w.from, now, &mut row)
            .unwrap();
        assert_eq!(row.starts.len(), 1);
        assert_eq!(row.starts[0].first_at, "2026-12-01T00:01:40+00:00");
    }

    #[test]
    fn berlin_days_follow_the_scheduler_and_skip_missed_ticks() {
        let cron = Cron {
            expression: "0 9 * * *".into(),
            timezone: Some("Europe/Berlin".into()),
            ..Cron::default()
        };
        for (start, end, hours, expected) in [
            (
                "2027-03-27T23:00:00Z",
                "2027-03-28T22:00:00Z",
                23,
                "2027-03-28T07:00:00+00:00",
            ),
            (
                "2027-10-30T22:00:00Z",
                "2027-10-31T23:00:00Z",
                25,
                "2027-10-31T08:00:00+00:00",
            ),
        ] {
            let w = query(start, end, "day").window().unwrap().unwrap();
            assert_eq!(w.ends.len(), hours * 4);
            let mut row = Schedule::default();
            w.project(&cron, w.from - Duration::days(5), w.from, &mut row)
                .unwrap();
            assert_eq!(row.starts.len(), 1);
            assert_eq!(row.starts[0].first_at, expected);
            assert_eq!(
                cron.next_after(w.from).unwrap().unwrap().to_rfc3339(),
                expected
            );
        }
    }

    #[test]
    fn reject_invalid_windows() {
        let mut q = query("2027-01-01T00:00:00Z", "2027-02-13T00:00:00Z", "month");
        assert!(q.window().is_err());
        q.to = "2026-12-31T00:00:00Z".into();
        assert!(q.window().is_err());
        q.to = "2027-01-02T00:00:00Z".into();
        q.timezone = "nowhere".into();
        assert!(q.window().is_err());
    }
}
