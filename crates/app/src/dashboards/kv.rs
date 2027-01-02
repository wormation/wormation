use super::{
    DashboardAppError as Error, PanelPermissions, PanelQueryOutcome as Outcome, get,
    resolve_panel_range,
};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use wormation_dashboards::{
    ChartConfig, DashboardPanel, MAX_PANELS_PER_DASHBOARD, MAX_RESULT_BYTES, Panel, PanelErrorKind,
    PanelSource, QueryResult, ResultColumn, ResultColumnRole, check_result_budget,
    kv::{Reading, Selection, State},
};
use wormation_db::{
    PgPool, Uuid,
    kv::{Entry, dashboard_entries},
};

pub async fn query_kv_panels(
    pool: &PgPool,
    tenant: Uuid,
    dashboard_id: Uuid,
    revision: i32,
    ids: &[Uuid],
    perms: &PanelPermissions,
) -> Result<Vec<Outcome>, Error> {
    if !perms.kv_read {
        return Err(Error::Permission("kv:read required".into()));
    }
    if !(1..=MAX_PANELS_PER_DASHBOARD).contains(&ids.len())
        || ids.iter().collect::<BTreeSet<_>>().len() != ids.len()
    {
        return Err(Error::Invalid("Supply 1–24 different KV panel IDs".into()));
    }
    let record = get(pool, tenant, dashboard_id).await?;
    if record.revision != revision {
        return Err(Error::Conflict(
            "Dashboard changed; reload before refreshing",
        ));
    }
    let def = record.definition.0;
    let panels = ids
        .iter()
        .map(|id| {
            def.panels
                .iter()
                .filter_map(DashboardPanel::data)
                .find(|p| p.layout.id == *id && p.source.is_kv())
                .ok_or(Error::NotFound("Saved KV panel not found"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let (zone, _) =
        resolve_panel_range(pool, tenant, def.time_zone.as_deref(), None, false).await?;
    read(pool, tenant, &panels, &zone, perms).await
}

pub(super) async fn read(
    pool: &PgPool,
    tenant: Uuid,
    panels: &[&Panel],
    zone: &str,
    perms: &PanelPermissions,
) -> Result<Vec<Outcome>, Error> {
    if !perms.kv_read {
        return Err(Error::Permission("kv:read required".into()));
    }
    let mut keys = BTreeSet::new();
    for panel in panels {
        let PanelSource::KvStore { selections } = &panel.source else {
            return Err(Error::Invalid("Expected a KV panel".into()));
        };
        keys.extend(selections.iter().map(|selection| selection.key.as_str()));
    }
    let (now, entries) = dashboard_entries(pool, tenant, keys).await?;
    let mut total = 0;
    let mut results = Vec::with_capacity(panels.len());
    for panel in panels {
        let PanelSource::KvStore { selections } = &panel.source else {
            unreachable!()
        };
        let result = project(&panel.chart, selections, &entries, now, zone);
        let bytes = serde_json::to_vec(&result)
            .map_err(|_| Error::Invalid("Invalid KV result".into()))?
            .len();
        if let Err(e) = check_result_budget(result.rows.len(), result.columns.len(), bytes) {
            results.push(Outcome::Failed {
                kind: PanelErrorKind::LimitExceeded,
                message: e.to_string(),
            });
            continue;
        }
        total += bytes;
        if total > MAX_RESULT_BYTES {
            return Err(Error::Limit(
                "KV results exceed 1 MiB; split the panel IDs into smaller batches".into(),
            ));
        }
        results.push(Outcome::Ready(Box::new(result)));
    }
    Ok(results)
}

fn column(key: &str, label: &str, kind: &str) -> ResultColumn {
    ResultColumn {
        key: key.into(),
        label: label.into(),
        kind: kind.into(),
        role: ResultColumnRole::Column,
        source_column: None,
        currency: None,
        decimals: None,
    }
}

fn project(
    chart: &ChartConfig,
    selections: &[Selection],
    entries: &BTreeMap<String, Entry>,
    now: DateTime<Utc>,
    zone: &str,
) -> QueryResult {
    let table = matches!(chart, ChartConfig::Table { .. });
    let mut columns = if table {
        vec![
            column("key", "Key", "text"),
            column("property", "Property", "text"),
            column("kind", "Type", "text"),
            column("value", "Value", "json"),
            column("state", "State", "text"),
            column("updated_at", "Last update", "timestamp"),
            column("expires_at", "Expiry", "timestamp"),
        ]
    } else {
        vec![]
    };
    let mut rows = vec![];
    let mut kv = vec![];
    for s in selections {
        let entry = entries.get(&s.key);
        let (state, mut value) = match entry {
            None => (State::Missing, Value::Null),
            Some(e) => s
                .project(&e.value, chart)
                .unwrap_or((State::TypeMismatch, Value::Null)),
        };
        let kind = match &value {
            Value::Number(_) => "number",
            Value::String(_) if s.path.is_none() => {
                entry.map_or("string", |e| e.metadata.kind.as_str())
            }
            Value::String(_) => "string",
            Value::Bool(_) => "boolean",
            Value::Array(_) => "array",
            Value::Object(_) => "object",
            Value::Null if state == State::Null => "null",
            Value::Null => "",
        }
        .to_owned();
        // Keep integers exact at the JavaScript boundary, including those
        // nested in JSON cells. The reading retains its projected kind.
        if value.is_number() || value.is_object() || value.is_array() {
            value = Value::String(value.to_string());
        }
        let reading = Reading {
            state,
            source_kind: entry.map(|e| e.metadata.kind.clone()),
            kind: kind.clone(),
            updated_at: entry.map(|e| e.metadata.updated_at),
            expires_at: entry.and_then(|e| e.metadata.expires_at),
        };
        if table {
            rows.push(vec![
                json!(s.key),
                json!(s.property()),
                json!(kind),
                value,
                json!(state),
                json!(reading.updated_at),
                json!(reading.expires_at),
            ]);
        } else {
            let label = if s.property().is_empty() {
                s.key.clone()
            } else {
                format!("{} · {}", s.key, s.property())
            };
            let mut col = column(
                "value",
                &label,
                if kind == "number" { "decimal" } else { &kind },
            );
            col.role = ResultColumnRole::Measure;
            columns.push(col);
            rows.push(vec![value]);
        }
        kv.push(reading);
    }
    QueryResult {
        kv,
        columns,
        total_rows: rows.len() as i64,
        rows,
        series: vec![],
        bucket_bounds: vec![],
        resolved_range: None,
        bucket: None,
        time_zone: zone.into(),
        not_filtered_by_time: true,
        has_more: false,
        truncated: false,
        notice: None,
        link_labels: Default::default(),
        option_meta: Default::default(),
        query_id: None,
        executed_at: now,
    }
}
