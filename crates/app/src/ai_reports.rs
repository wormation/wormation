//! Shared AI reporting for gRPC and management MCP.
use crate::{Error, Result, ai_usage};
use chrono::{Datelike, Months, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use wormation_ai::inventory::{self, Notice};
use wormation_db::{
    PgPool, Uuid,
    ai_reports::{self as store, Binding, Period},
    assistant,
};

#[derive(Default, Deserialize, schemars::JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Query {
    /// Inclusive UTC dates (YYYY-MM-DD), at most 93 days; omit both for this month.
    pub start: String,
    pub end: String,
    pub provider: String,
    pub model: String,
    pub credential_id: String,
    pub flow_id: String,
    /// published, draft, preview or assistant
    pub source: String,
    pub search: String,
    /// Deprecated, Retired, Unknown or warning
    pub lifecycle: String,
    /// draft, published, assistant, history, unresolved or configured
    pub state: String,
    /// Usage: model, credential, flow, source or day. References: credential or node.
    pub group_by: String,
    /// requests, tokens, cost or last
    pub sort: String,
    pub offset: u32,
    pub limit: u32,
    pub archived: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum View {
    Models,
    References,
    Usage,
    Overview,
}

#[derive(Default, Serialize)]
pub struct Totals {
    pub requests: i64,
    pub priced: i64,
    pub reported: i64,
    pub estimated: i64,
    #[serde(serialize_with = "serialize_micros")]
    pub reported_micros: u128,
    #[serde(serialize_with = "serialize_micros")]
    pub estimated_micros: u128,
    #[serde(serialize_with = "counter")]
    pub input_tokens: u128,
    #[serde(serialize_with = "counter")]
    pub output_tokens: u128,
    #[serde(serialize_with = "counter")]
    pub cost_micros: u128,
    pub last_used: String,
}

// Preserve existing MCP numeric fields where JSON clients can represent them exactly.
fn counter<S: serde::Serializer>(value: &u128, s: S) -> std::result::Result<S::Ok, S::Error> {
    if *value < (1 << 53) {
        s.serialize_u128(*value)
    } else {
        s.collect_str(value)
    }
}

fn serialize_micros<S: serde::Serializer>(
    value: &u128,
    s: S,
) -> std::result::Result<S::Ok, S::Error> {
    s.collect_str(value)
}

impl Totals {
    fn add(&mut self, other: &Self) {
        self.requests += other.requests;
        self.priced += other.priced;
        self.reported += other.reported;
        self.estimated += other.estimated;
        self.reported_micros += other.reported_micros;
        self.estimated_micros += other.estimated_micros;
        self.input_tokens += other.input_tokens;
        self.output_tokens += other.output_tokens;
        self.cost_micros += other.cost_micros;
        if self.last_used < other.last_used {
            self.last_used.clone_from(&other.last_used);
        }
    }
}

#[derive(Default, Serialize)]
pub struct Row {
    pub provider: String,
    pub model: String,
    pub credential_id: String,
    pub credential_name: String,
    pub credential_type: String,
    pub flow_id: String,
    pub flow_name: String,
    pub source: String,
    pub day: String,
    pub totals: Totals,
    pub notice: Option<Notice>,
    pub flows: u32,
    pub node_id: String,
    pub node_name: String,
    pub origin: String,
    pub draft: bool,
    pub published: i64,
    pub disabled: bool,
    pub inactive: bool,
    pub archived: bool,
    pub package: String,
    pub history_only: bool,
    pub unresolved: bool,
}

#[derive(Default, Serialize)]
pub struct Page {
    pub rows: Vec<Row>,
    pub totals: Totals,
    pub count: u32,
    pub coverage_start: String,
    pub partial: bool,
    pub unavailable: bool,
}

#[derive(Default, Serialize)]
pub struct Overview {
    pub activity: Page,
    pub models: u32,
    pub credentials: u32,
    pub used_credentials: u32,
    pub flows: u32,
    pub skills: u32,
    pub servers: u32,
    pub assistant_model: String,
    pub warnings: u32,
    pub affected_flows: u32,
    pub unresolved: u32,
    pub budget: Option<i64>,
    #[serde(serialize_with = "usd_limit")]
    pub usd_limit_micros: Option<i64>,
    pub month: Option<ai_usage::Month>,
}

fn usd_limit<S: serde::Serializer>(
    value: &Option<i64>,
    s: S,
) -> std::result::Result<S::Ok, S::Error> {
    value.map(|amount| amount.to_string()).serialize(s)
}

#[derive(sqlx::FromRow)]
struct Credential {
    id: Uuid,
    name: String,
    kind: String,
    base: String,
    model: String,
}

impl Credential {
    fn family(&self) -> &'static str {
        inventory::provider(&self.kind, &self.base)
    }
}

impl Query {
    fn period(&self, today: NaiveDate, view: View) -> Result<Period> {
        let invalid = || Error::Invalid("Choose up to 93 UTC days in YYYY-MM-DD format".into());
        let (start, end) = if self.start.is_empty() && self.end.is_empty() {
            (today.with_day(1).unwrap(), today)
        } else {
            (
                self.start.parse().map_err(|_| invalid())?,
                self.end.parse().map_err(|_| invalid())?,
            )
        };
        if !(0..93).contains(&(end - start).num_days()) || start.year() < 1 || end.year() > 9999 {
            return Err(invalid());
        }
        let id = |s: &str| {
            (!s.is_empty())
                .then(|| s.parse::<Uuid>())
                .transpose()
                .map_err(|_| Error::Invalid("Invalid report resource ID".into()))
        };
        if self.limit > 100
            || self.search.len() > 200
            || self.model.len() > 200
            || self.provider.len() > 80
            || !matches!(
                self.source.as_str(),
                "" | "published" | "draft" | "preview" | "assistant"
            )
            || !matches!(
                self.lifecycle.as_str(),
                "" | "Deprecated" | "Retired" | "Unknown" | "warning"
            )
            || !matches!(
                self.state.as_str(),
                "" | "draft" | "published" | "history" | "assistant" | "unresolved" | "configured"
            )
            || !matches!(
                self.sort.as_str(),
                "" | "requests" | "tokens" | "cost" | "last"
            )
            || !match view {
                View::References => {
                    !self.provider.is_empty()
                        && !self.model.is_empty()
                        && matches!(self.group_by.as_str(), "" | "credential" | "node")
                }
                View::Usage => matches!(
                    self.group_by.as_str(),
                    "" | "model" | "credential" | "flow" | "source" | "day"
                ),
                _ => self.group_by.is_empty(),
            }
        {
            return Err(Error::Invalid(
                "Invalid AI report filter, grouping or page size".into(),
            ));
        }
        Ok(Period {
            start,
            until: end.succ_opt().ok_or_else(invalid)?,
            credential: id(&self.credential_id)?,
            flow: id(&self.flow_id)?,
        })
    }
}

#[derive(Default, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    provider: String,
    model: String,
    credential: Option<Uuid>,
    flow: Option<Uuid>,
    source: String,
    day: String,
}

#[derive(Default)]
struct Group {
    row: Row,
    flows: HashSet<Uuid>,
    references: BTreeMap<(Option<Uuid>, String), Row>,
    matching_nodes: HashSet<(Option<Uuid>, String)>,
    calls: BTreeMap<(Option<Uuid>, String), Row>,
    configured: bool,
    matched: bool,
}

struct Report<'a> {
    q: &'a Query,
    view: View,
    today: String,
    search: String,
    credentials: HashMap<Uuid, Credential>,
    groups: BTreeMap<Key, Group>,
    used: HashSet<Uuid>,
    flows: HashSet<Uuid>,
    affected: HashSet<Uuid>,
}

// Keep custom endpoints isolated even if two keys use the same local model ID.
fn family(provider: &str, credential: Option<Uuid>) -> String {
    match (provider, credential) {
        ("Custom" | "Ollama", Some(id)) => format!("{provider} · {id}"),
        _ => provider.to_owned(),
    }
}

fn model_name(value: &str) -> &str {
    if inventory::safe_model(value) {
        value
    } else {
        "Unresolved"
    }
}

impl Report<'_> {
    fn key(&self, provider: &str, model: &str, credential: Option<Uuid>) -> Option<Key> {
        let matches_family = self.q.provider.eq_ignore_ascii_case(provider);
        let provider = family(provider, credential);
        let model = model_name(model);
        if (!self.q.provider.is_empty() && !matches_family && self.q.provider != provider)
            || (!self.q.model.is_empty() && self.q.model != model)
        {
            return None;
        }
        Some(Key {
            provider,
            model: model.into(),
            credential: if self.view == View::References {
                credential
            } else {
                None
            },
            ..Default::default()
        })
    }

    fn binding(&mut self, b: Binding, is_assistant: bool, period: &Period) {
        if period.credential.is_some() && period.credential != b.credential
            || period.flow.is_some_and(|id| is_assistant || id != b.flow)
        {
            return;
        }
        let credential = b.credential.and_then(|id| self.credentials.get(&id));
        let supported = match b.kind.as_str() {
            "ai.yesNo" | "ai.decide" => wormation_ai::DECISION_CREDENTIALS,
            "ai.embed" => wormation_ai::EMBEDDING_CREDENTIALS,
            _ => wormation_ai::CHAT_CREDENTIALS,
        };
        let incompatible = credential.is_some_and(|c| !supported.contains(&c.kind.as_str()));
        let (model, origin) = if is_assistant {
            (b.model.trim(), "Assistant setting")
        } else if !b.model.trim().is_empty() {
            (b.model.trim(), "Node override")
        } else if matches!(b.kind.as_str(), "ai.yesNo" | "ai.decide") {
            ("", "Missing model")
        } else if let Some(c) = credential
            && !c.model.is_empty()
        {
            (c.model.as_str(), "Credential default")
        } else if let Some(model) = credential.and_then(|c| inventory::fallback(&c.kind, &b.kind)) {
            (model, "Built-in default")
        } else {
            ("", "Missing model")
        };
        let provider = if incompatible {
            "Incompatible credential"
        } else {
            credential.map_or("Missing credential", Credential::family)
        };
        let Some(key) = self.key(provider, model, b.credential) else {
            return;
        };
        let unresolved = incompatible || credential.is_none() || !inventory::safe_model(model);
        let matching = self.search.is_empty()
            || [
                key.provider.as_str(),
                key.model.as_str(),
                &b.name,
                &b.label,
                &b.node,
                credential.map_or("", |c| c.name.as_str()),
            ]
            .iter()
            .any(|s| s.to_lowercase().contains(&self.search));
        let group = self.groups.entry(key).or_default();
        group.configured = true;
        let included = matching
            && match self.q.state.as_str() {
                "draft" => b.draft,
                "published" => b.published > 0,
                "assistant" => is_assistant,
                "unresolved" => unresolved,
                "history" => false,
                _ => true,
            };
        if included {
            group.matched = true;
            group.row.unresolved |= unresolved;
            if let Some(c) = credential {
                self.used.insert(c.id);
            }
            if !is_assistant {
                group.flows.insert(b.flow);
                self.flows.insert(b.flow);
                if b.published > 0 && inventory::notice(provider, model, &self.today).is_some() {
                    self.affected.insert(b.flow);
                }
            }
        }
        if self.q.group_by != "node" {
            return;
        }
        let flow = (!is_assistant).then_some(b.flow);
        // A state or name filter selects the binding. Keep its other version
        // so a matching draft still gets a deep link under Published.
        if included {
            group.matching_nodes.insert((flow, b.node.clone()));
        }
        let row = group
            .references
            .entry((flow, b.node.clone()))
            .or_insert_with(|| Row {
                flow_id: flow.map(|id| id.to_string()).unwrap_or_default(),
                flow_name: b.name,
                node_id: b.node,
                node_name: b.label,
                origin: origin.into(),
                disabled: b.disabled,
                inactive: !b.active,
                archived: b.archived,
                package: b.package,
                unresolved,
                source: if is_assistant {
                    "assistant".into()
                } else {
                    String::new()
                },
                ..Default::default()
            });
        row.draft |= b.draft;
        row.published = row.published.max(b.published);
    }

    fn activity(&mut self, a: store::Activity) -> wormation_db::Result<()> {
        let Some(mut key) = self.key(&a.provider, &a.model, Some(a.credential_id)) else {
            return Ok(());
        };
        match self.q.group_by.as_str() {
            "credential" if self.view == View::Usage => {
                key = Key {
                    credential: Some(a.credential_id),
                    ..Default::default()
                }
            }
            "flow" => {
                key = Key {
                    flow: a.flow_id,
                    source: if a.flow_id.is_none() {
                        a.source.clone()
                    } else {
                        String::new()
                    },
                    ..Default::default()
                }
            }
            "source" => {
                key = Key {
                    source: a.source.clone(),
                    ..Default::default()
                }
            }
            "day" => {
                key = Key {
                    day: a.day.to_string(),
                    ..Default::default()
                }
            }
            _ => {}
        }
        let group = self.groups.entry(key).or_default();
        let amount = |s: &str| {
            s.parse::<u128>()
                .map_err(|e| sqlx::Error::Decode(Box::new(e)))
        };
        let stats = Totals {
            requests: a.requests,
            priced: a.priced,
            reported: a.reported,
            estimated: a.estimated,
            reported_micros: amount(&a.reported_micros)?,
            estimated_micros: amount(&a.estimated_micros)?,
            input_tokens: amount(&a.input_tokens)?,
            output_tokens: amount(&a.output_tokens)?,
            cost_micros: amount(&a.cost_micros)?,
            last_used: a
                .last_used
                .to_rfc3339_opts(chrono::SecondsFormat::Micros, true),
        };
        group.row.totals.add(&stats);
        if self.q.group_by == "flow" || self.q.group_by == "node" {
            let row = if self.q.group_by == "flow" {
                &mut group.row
            } else {
                let source = if a.flow_id.is_none() {
                    a.source.clone()
                } else {
                    String::new()
                };
                let row = group.calls.entry((a.flow_id, source)).or_default();
                row.totals.add(&stats);
                row.history_only = true;
                row
            };
            if let Some(id) = a.flow_id {
                row.archived = a.archived;
                if let Some(name) = a.flow_name {
                    row.flow_id = id.to_string();
                    row.flow_name = name;
                } else {
                    row.flow_name = "Unavailable flow".into();
                }
            } else {
                row.source = a.source;
            }
        }
        Ok(())
    }

    fn finish(self, result: &mut Overview) {
        result.flows = self.flows.len() as u32;
        result.used_credentials = self.used.len() as u32;
        result.affected_flows = self.affected.len() as u32;
        let page = &mut result.activity;
        for (key, mut group) in self.groups {
            let row = &mut group.row;
            row.provider = key.provider;
            row.model = key.model;
            row.day = key.day;
            row.source = key.source;
            row.flows = group.flows.len() as u32;
            row.history_only = !group.configured && self.view != View::Usage;
            if let Some(id) = key.credential {
                row.credential_id = id.to_string();
                if let Some(c) = self.credentials.get(&id) {
                    row.credential_name = c.name.clone();
                    row.credential_type = c.kind.clone();
                } else {
                    row.credential_name = "Unavailable credential".into();
                }
            }
            row.notice = inventory::notice(&row.provider, &row.model, &self.today);
            if group.configured {
                result.models += u32::from(!row.unresolved);
                result.warnings += u32::from(row.notice.is_some());
                result.unresolved += u32::from(row.unresolved);
            }
            if self.view == View::Overview && row.totals.requests == 0 {
                continue;
            }
            if matches!(self.view, View::Models | View::References) {
                if group.configured && !group.matched {
                    continue;
                }
                if !group.configured
                    && (!matches!(self.q.state.as_str(), "" | "history")
                        || ![&row.provider, &row.model, &row.credential_name]
                            .iter()
                            .any(|s| s.to_lowercase().contains(&self.search)))
                {
                    continue;
                }
                if !match self.q.lifecycle.as_str() {
                    "" => true,
                    "warning" => row.notice.is_some(),
                    status => row.notice.as_ref().map_or("Unknown", |n| n.status) == status,
                } {
                    continue;
                }
            }
            page.totals.add(&row.totals);
            if self.q.group_by == "node" {
                // Attach a flow's recorded total only to its first matching node.
                for (id, mut reference) in group.references {
                    let flow = id.0;
                    if !group.matching_nodes.contains(&id) {
                        continue;
                    }
                    if let Some(calls) = group.calls.remove(&(flow, reference.source.clone())) {
                        reference.totals = calls.totals;
                    }
                    page.rows.push(reference);
                }
                if matches!(self.q.state.as_str(), "" | "history") {
                    page.rows.extend(
                        group
                            .calls
                            .into_values()
                            .filter(|r| self.q.archived || !r.archived),
                    );
                }
            } else {
                page.rows.push(group.row);
            }
        }
        if self.q.group_by != "node" && self.q.group_by != "day" {
            page.rows.sort_by(|a, b| {
                let (a, b) = (&a.totals, &b.totals);
                match self.q.sort.as_str() {
                    "tokens" => {
                        (b.input_tokens + b.output_tokens).cmp(&(a.input_tokens + a.output_tokens))
                    }
                    "cost" => b.cost_micros.cmp(&a.cost_micros),
                    "last" => b.last_used.cmp(&a.last_used),
                    _ => b.requests.cmp(&a.requests),
                }
            });
        }
        page.count = page.rows.len() as u32;
        let limit = match (self.view, self.q.limit) {
            (View::Overview, _) => 5,
            (_, 0) => 50,
            (_, n) => n,
        };
        page.rows = std::mem::take(&mut page.rows)
            .into_iter()
            .skip(self.q.offset as usize)
            .take(limit as usize)
            .collect();
    }
}

pub async fn read(pool: &PgPool, tenant: Uuid, view: View, q: Query) -> Result<Overview> {
    let today = Utc::now().date_naive();
    let mut period = q.period(today, view)?;
    let mut result = Overview::default();
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let (first,gap):(Option<NaiveDate>,bool)=sqlx::query_as(
        "SELECT (least(min(detail_since),(SELECT started_at FROM ai_reporting_cutover)) AT TIME ZONE 'UTC')::date,
           coalesce(bool_or(detail_gap) FILTER(WHERE month<$3 AND month>=date_trunc('month',$2::date)::date),false)
         FROM ai_usage_monthly WHERE tenant_id=$1")
        .bind(tenant).bind(period.start).bind(period.until).fetch_one(&mut *tx).await?;
    let retained = today.with_day(1).unwrap() - Months::new(12);
    let start = first.map(|d| d.max(retained));
    result.activity.coverage_start = start.map(|d| d.to_string()).unwrap_or_default();
    result.activity.unavailable = start.is_none_or(|d| period.until <= d);
    result.activity.partial = gap || start.is_some_and(|d| period.start < d);
    period.start = period.start.max(retained);
    let credentials: Vec<Credential> = sqlx::query_as(
        "SELECT id,name,type AS kind,coalesce(public_meta->>'baseUrl','') AS base,
         coalesce(public_meta->>'model','') AS model FROM credentials
         WHERE tenant_id=$1 AND type=ANY($2)",
    )
    .bind(tenant)
    .bind(wormation_ai::CHAT_CREDENTIALS)
    .fetch_all(&mut *tx)
    .await?;
    result.credentials = credentials.len() as u32;
    let mut report = Report {
        q: &q,
        view,
        today: today.to_string(),
        search: q.search.to_lowercase(),
        credentials: credentials.into_iter().map(|c| (c.id, c)).collect(),
        groups: Default::default(),
        used: Default::default(),
        flows: Default::default(),
        affected: Default::default(),
    };
    if view != View::Usage {
        store::bindings(&mut tx, tenant, q.archived, period.credential, |b| {
            report.binding(b, false, &period)
        })
        .await?;
        let settings:Option<assistant::Settings>=sqlx::query_as(
            "SELECT credential_id,model,enabled,include_run_data FROM assistant_settings WHERE tenant_id=$1")
            .bind(tenant).fetch_optional(&mut *tx).await?;
        if let Some(settings) = settings
            && settings.enabled_credential().is_some()
        {
            result.assistant_model = model_name(&settings.model).to_owned();
            report.binding(
                Binding {
                    flow: Uuid::nil(),
                    name: "Flow assistant".into(),
                    active: true,
                    archived: false,
                    package: String::new(),
                    draft: false,
                    published: 0,
                    node: String::new(),
                    label: String::new(),
                    kind: String::new(),
                    disabled: false,
                    credential: settings.credential_id,
                    model: settings.model,
                },
                true,
                &period,
            );
        }
    }
    if view == View::Overview {
        let (skills,servers):(i64,i64)=sqlx::query_as(
            "SELECT (SELECT count(*) FROM agent_skills WHERE tenant_id=$1 AND revision=0 AND NOT archived),
                    (SELECT count(*) FROM credentials WHERE tenant_id=$1 AND type='mcpServer')")
            .bind(tenant).fetch_one(&mut *tx).await?;
        result.skills = skills as u32;
        result.servers = servers as u32;
        let usage = ai_usage::on_connection(&mut tx, tenant, 0).await?;
        result.budget = usage.budget;
        result.usd_limit_micros = usage.usd_limit_micros;
        result.month = usage.months.into_iter().next();
    }
    store::activity(&mut tx, tenant, &period, &q.source, |a| report.activity(a)).await?;
    tx.commit().await?;
    report.finish(&mut result);
    Ok(result)
}
