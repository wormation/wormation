use serde_json::{Value, json};
use tonic::Status;
use wormation_db::{
    PgPool, Uuid,
    internal_tables::{Kind, validate_temporal},
    queue, runs,
};
use wormation_expr::{
    FUNCTIONS, Scope, date_formats, is_direct_clock, is_template, node_references,
};

use super::{db_err, parse_id, pb};

pub fn catalog() -> pb::ListExpressionFunctionsResponse {
    static CATALOG: std::sync::LazyLock<pb::ListExpressionFunctionsResponse> =
        std::sync::LazyLock::new(build_catalog);
    CATALOG.clone()
}

fn build_catalog() -> pb::ListExpressionFunctionsResponse {
    pb::ListExpressionFunctionsResponse {
        date_formats: date_formats::FORMATS
            .iter()
            .map(|f| pb::DateFormat {
                code: f.code.into(),
                meaning: f.meaning.into(),
                example: f.example.clone(),
                pattern: f.pattern,
                parse_only: f.parse_only,
                format_only: f.format_only,
            })
            .collect(),
        functions: FUNCTIONS
            .iter()
            .map(|function| pb::ExpressionFunction {
                name: function.name.into(),
                signature: function.signature.into(),
                description: function.description.into(),
                group: function.group.into(),
                method_signature: function.method_signature().unwrap_or_default(),
                result_type: function.result_type().into(),
                parameters: function
                    .parameters()
                    .map(|(label, choices)| pb::ExpressionParameter {
                        label: label.into(),
                        choices: choices.iter().map(|s| s.to_string()).collect(),
                    })
                    .collect(),
                example: function.example(),
                example_result: function.example_result(),
            })
            .chain(std::iter::once(pb::ExpressionFunction {
                name: "kv".into(),
                signature: "kv(key)".into(),
                group: "Data".into(),
                description: "Read a literal key. Preview reads the current shared value. A missing or expired key returns null.".into(),
                result_type: "any".into(),
                example: "kv('orders.pageSize') ?? 25".into(),
                example_result: "25".into(),
                parameters: vec![pb::ExpressionParameter {
                    label: "key".into(),
                    choices: vec![],
                }],
                ..Default::default()
            }))
            .collect(),
    }
}

pub async fn draft_timezone(
    pool: &PgPool,
    tenant: Uuid,
    preference: Option<&str>,
) -> Result<wormation_expr::Tz, Status> {
    let zone = preference
        .unwrap_or("UTC")
        .parse::<wormation_db::retention::FlowTimezone>()
        .map_err(Status::invalid_argument)?;
    zone.resolve(pool, tenant).await.map_err(db_err)
}

pub async fn preview(
    pool: &PgPool,
    tenant: Uuid,
    kv_allowed: bool,
    request: pb::PreviewExpressionRequest,
) -> Result<pb::PreviewExpressionResponse, Status> {
    if request.expression.len() > 16_384 {
        return Err(Status::invalid_argument("expression exceeds 16 KiB"));
    }
    let mut run_input = Value::Null;
    let mut run_zone = None;
    let mut sample = json!({});
    let mut batch = None;
    let needs_batch = request.expression.contains("$input");
    let mut has_sample = !request.draft_item_json.is_empty();
    if !request.draft_item_json.is_empty() {
        if request.draft_item_json.len() > 1024 * 1024
            || !request.run_id.is_empty()
            || request.sample.is_some()
        {
            return Err(Status::invalid_argument(
                "Provide one local draft item up to 1 MiB without a run",
            ));
        }
        sample = serde_json::from_str::<Value>(&request.draft_item_json)
            .ok()
            .filter(Value::is_object)
            .ok_or_else(|| Status::invalid_argument("Expected a draft item object"))?;
    }
    let mut outputs = None;
    let mut origin = None;
    let mut linked = None;
    let mut index = 0;
    let variables;
    let templated = is_template(&request.expression);
    if request.sample.is_some() && request.run_id.is_empty() {
        return Err(Status::invalid_argument("an input sample requires a run"));
    }
    if !request.run_id.is_empty() {
        let id = parse_id(&request.run_id)?;
        let run = runs::get(pool, tenant, id)
            .await
            .map_err(db_err)?
            .ok_or_else(|| Status::not_found("run not found"))?;
        let definition = &run.definition.0;
        run_zone = Some(run.settings.run_timezone().map_err(db_err)?);
        variables = run.variables.0;
        let node = definition
            .node(&request.node_id)
            .ok_or_else(|| Status::not_found("node not found in this run"))?;
        let recorded = runs::preview_run_input(pool, tenant, id)
            .await
            .map_err(db_err)?;
        let has_event = recorded.is_some()
            && !run
                .summary
                .data_policy
                .outputs_discarded(run.summary.status);
        run_input = recorded.map_or(Value::Null, |value| value.0);
        if run.summary.trigger_node.as_deref() == Some(request.node_id.as_str()) {
            let selected = request.sample.as_ref();
            index = selected.map_or(0, |s| s.offset);
            if selected.is_some_and(|s| {
                s.source_node_id != request.node_id
                    || !matches!(s.source_port.as_str(), "input" | "event")
            }) {
                return Err(Status::invalid_argument("select a recorded trigger input"));
            }
            let mode = wormation_triggers::input::Input::for_node(node, run.legacy_webhook_input);
            let original = selected.is_some_and(|s| s.source_port == "event");
            let (_, _, mut page) = runs::trigger_input_page(
                pool,
                tenant,
                id,
                mode,
                original,
                runs::OutputPage {
                    offset: i64::from(index),
                    limit: 1,
                    max_item_bytes: Some(1024 * 1024),
                },
            )
            .await
            .map_err(db_err)?;
            if let Some(item) = page.as_array_mut().and_then(Vec::pop) {
                sample = item;
                has_sample = true;
            }
            if needs_batch && !original {
                if !has_event {
                    return Err(Status::failed_precondition(
                        "trigger input was discarded or exceeded 1 MiB",
                    ));
                }
                batch = Some(
                    mode.items(&run_input, 1024 * 1024)
                        .map_err(|_| Status::resource_exhausted("input preview exceeds 1 MiB"))?,
                );
            }
        } else if let Some(selected) = request.sample.as_ref() {
            let Some(edge) = definition.incoming(&request.node_id).find(|edge| {
                edge.from == selected.source_node_id && edge.from_port == selected.source_port
            }) else {
                return Err(Status::invalid_argument(
                    "sample must be from a connected input port",
                ));
            };
            if run
                .summary
                .data_policy
                .outputs_discarded(run.summary.status)
            {
                return Err(Status::failed_precondition("input data was discarded"));
            }
            let offset = i32::try_from(selected.offset)
                .map_err(|_| Status::invalid_argument("input sample offset is too large"))?;
            index = selected.offset;
            origin = Some((edge, offset));
            sample = runs::preview_item(
                pool,
                tenant,
                id,
                &selected.source_node_id,
                &selected.source_port,
                offset,
            )
            .await
            .map_err(db_err)?
            .ok_or_else(|| Status::not_found("input sample was missing or exceeded 1 MiB"))?
            .0;
            has_sample = true;
        } else {
            for edge in definition.incoming(&request.node_id) {
                if let Some(item) =
                    runs::preview_item(pool, tenant, id, &edge.from, &edge.from_port, 0)
                        .await
                        .map_err(db_err)?
                {
                    sample = item.0;
                    origin = Some((edge, 0));
                    has_sample = true;
                    break;
                }
            }
        }
        if let Some((target, _)) = origin {
            // A source offset is local to that edge. At execution other
            // incoming edges on this same port precede it in graph order.
            let edges: Vec<_> = definition
                .incoming(&request.node_id)
                .filter(|edge| edge.to_port == target.to_port)
                .collect();
            let preceding = edges
                .iter()
                .take_while(|edge| edge.from != target.from || edge.from_port != target.from_port)
                .count();
            if preceding > 0 {
                let states = queue::node_states(pool, tenant, id).await.map_err(db_err)?;
                for edge in &edges[..preceding] {
                    if let Some(state) = states.iter().find(|state| state.node_id == edge.from) {
                        index = index.saturating_add(state.count(&edge.from_port) as u32);
                    }
                }
            }
            if needs_batch {
                let input = queue::input_batch(
                    pool,
                    tenant,
                    id,
                    &edges,
                    queue::BatchWindow {
                        offset: 0,
                        limit: 10_000,
                        byte_limit: 1024 * 1024,
                    },
                )
                .await
                .map_err(db_err)?;
                batch = Some(
                    input
                        .items
                        .filter(|items| items.len() as i64 == input.total)
                        .ok_or_else(|| {
                            Status::resource_exhausted(
                                "input preview exceeds 1 MiB or 10,000 items",
                            )
                        })?,
                );
            }
        }
        let source = if templated {
            request.expression.clone()
        } else {
            format!("{{{{ {} }}}}", request.expression)
        };
        let references = node_references(&Value::String(source));
        if !references.linked.is_empty()
            && let Some((edge, offset)) = origin
        {
            let row = wormation_db::lineage::preview_row(
                pool,
                tenant,
                id,
                &edge.from,
                &edge.from_port,
                offset,
            )
            .await
            .map_err(db_err)?;
            let ports = row
                .iter()
                .filter_map(|(node, origin)| {
                    let origin = origin.as_ref()?;
                    references
                        .linked
                        .contains(node)
                        .then_some((node.as_str(), origin.0.as_str()))
                })
                .collect();
            let values = wormation_db::lineage::outputs(pool, tenant, id, ports)
                .await
                .map_err(db_err)?;
            linked = Some(([row], values));
        }
        outputs = Some(
            runs::expression_outputs(pool, tenant, id, references.positional)
                .await
                .map_err(db_err)?,
        );
    } else {
        variables = wormation_app::environments::values(
            pool,
            tenant,
            (!request.environment.is_empty()).then_some(request.environment.as_str()),
        )
        .await
        .map_err(super::app_err)?;
    }
    let items = batch
        .as_deref()
        .unwrap_or_else(|| std::slice::from_ref(&sample));
    let keys = wormation_expr::kv_references("", &Value::String(request.expression.clone()))
        .map_err(|e| Status::invalid_argument(e.to_string()))?;
    if !keys.is_empty() && !kv_allowed {
        return Err(Status::permission_denied("kv:read required"));
    }
    if keys.iter().any(|k| !wormation_engine::state::valid_key(k)) {
        return Err(Status::invalid_argument("Invalid KV Store key"));
    }
    let kv = wormation_db::kv::snapshot(pool, tenant, &keys)
        .await
        .map_err(|_| Status::unavailable("KV storage unavailable"))?;
    let mut scope = Scope::bare(&request.run_id, &run_input).item(&sample, items, index as usize);
    scope.kv = Some(&kv);
    scope.lineage_offset = scope.item_index;
    scope.linked_items = linked
        .as_ref()
        .map(|(lineage, outputs)| wormation_expr::LinkedItems { lineage, outputs });
    scope.node_outputs = outputs.as_ref();
    scope.variables = &variables;
    scope.timezone = match (request.timezone.as_deref(), run_zone) {
        (None, Some(zone)) => zone,
        (preference, _) => draft_timezone(pool, tenant, preference).await?,
    };
    evaluate_preview(&request, &scope, has_sample)
}

fn evaluate_preview(
    request: &pb::PreviewExpressionRequest,
    scope: &Scope,
    has_sample: bool,
) -> Result<pb::PreviewExpressionResponse, Status> {
    let mut advice =
        date_formats::inspect_in_zone(&request.expression, scope.timezone).unwrap_or_default();
    let result = date_formats::preview(&request.expression, scope, &mut advice);
    let missing_sample =
        (!has_sample && advice.needs_sample) || (scope.run_id.is_empty() && advice.needs_run);
    let mut response = preview_result(request, result, missing_sample, scope.timezone)?;
    response.effective_timezone = scope.timezone.name().into();
    response.format_warning = advice.warning.unwrap_or_default();
    response.missing_sample = missing_sample;
    Ok(response)
}

fn preview_result(
    request: &pb::PreviewExpressionRequest,
    result: Result<Value, wormation_expr::ExprError>,
    missing_sample: bool,
    timezone: wormation_expr::Tz,
) -> Result<pb::PreviewExpressionResponse, Status> {
    let mut result = match result {
        Ok(v) => v,
        Err(e) if request.diagnostics => {
            let range = wormation_expr::syntax_range(&request.expression, &e);
            return Ok(pb::PreviewExpressionResponse {
                diagnostic: Some(pb::ExpressionDiagnostic {
                    message: e.to_string(),
                    start: range.map(|r| r.0),
                    end: range.map(|r| r.1),
                }),
                ..Default::default()
            });
        }
        Err(error) => return Err(Status::invalid_argument(error.to_string())),
    };
    let temporal_error = if request.temporal_kind == 0 || missing_sample {
        None
    } else {
        let kind = super::table::kind(request.temporal_kind)?;
        if !matches!(
            kind,
            Kind::Time | Kind::Date | Kind::Datetime | Kind::Timestamp
        ) {
            return Err(Status::invalid_argument("expected a temporal column kind"));
        }
        if is_direct_clock(&request.expression)
            && let Some(instant) = result.as_str().and_then(|s| s.parse().ok())
            && let Some(value) = kind.clock_value(instant, timezone)
        {
            result = value;
        }
        Some(
            validate_temporal(kind, &result)
                .err()
                .unwrap_or_default()
                .into(),
        )
    };
    let result_json = result.to_string();
    if result_json.len() > 1024 * 1024 {
        return Err(Status::resource_exhausted("preview result exceeds 1 MiB"));
    }
    Ok(pb::PreviewExpressionResponse {
        result_json,
        temporal_error,
        ..Default::default()
    })
}

#[test]
fn preview_diagnostics_are_opt_in_and_count_utf16() {
    let mut req = pb::PreviewExpressionRequest {
        expression: "🍐 {{ 1 }} {{ 2 + }}".into(),
        ..Default::default()
    };
    let scope = Scope::bare("", &Value::Null);
    assert_eq!(
        evaluate_preview(&req, &scope, false).unwrap_err().code(),
        tonic::Code::InvalidArgument
    );
    req.diagnostics = true;
    let d = evaluate_preview(&req, &scope, false)
        .unwrap()
        .diagnostic
        .unwrap();
    assert_eq!((d.start, d.end), (Some(14), Some(17)));
}

#[test]
fn local_preview_uses_the_draft_zone_for_date_advice_and_typed_clocks() {
    let mut scope = Scope::bare("", &Value::Null);
    scope.timezone = "Europe/Berlin".parse().unwrap();
    let mut req = pb::PreviewExpressionRequest {
        expression: "toDateString('2026-07-01T22:30:45Z')".into(),
        ..Default::default()
    };
    let result = evaluate_preview(&req, &scope, false).unwrap();
    assert_eq!(result.effective_timezone, "Europe/Berlin");
    assert_eq!(result.result_json, "\"2026-07-02\"");
    req.expression = "formatDate($now,'%FT%TZ')".into();
    assert!(
        evaluate_preview(&req, &scope, false)
            .unwrap()
            .format_warning
            .contains("UTC")
    );
    req.expression = "formatDate($now,'%FT%TZ','UTC')".into();
    assert!(
        evaluate_preview(&req, &scope, false)
            .unwrap()
            .format_warning
            .is_empty()
    );
    req.expression = "$now".into();
    let result = evaluate_preview(&req, &scope, false).unwrap();
    let clock: String = serde_json::from_str(&result.result_json).unwrap();
    let instant = clock.parse::<chrono::DateTime<chrono::Utc>>().unwrap();
    assert_eq!(clock, instant.with_timezone(&scope.timezone).to_rfc3339());
    req.temporal_kind = pb::InternalColumnKind::Datetime as i32;
    let value = preview_result(
        &req,
        Ok(Value::from("2026-07-02T00:30:45.123456+02:00")),
        false,
        scope.timezone,
    )
    .unwrap();
    assert_eq!(value.result_json, "\"2026-07-02T00:30:45.123456\"");
}

#[test]
fn temporal_previews_keep_the_result_separate_from_advice() {
    use pb::InternalColumnKind::*;
    let check = |expression: &str, kind: pb::InternalColumnKind| {
        evaluate_preview(
            &pb::PreviewExpressionRequest {
                expression: expression.into(),
                temporal_kind: kind as i32,
                diagnostics: true,
                ..Default::default()
            },
            &Scope::bare("", &Value::Null),
            false,
        )
        .unwrap()
    };
    for (kind, expression) in [
        (Timestamp, "{{ $now }}"),
        (Date, "today('Europe/Berlin')"),
        (Datetime, "formatDate($now, '%FT%T', 'Europe/Berlin')"),
        (Time, "formatDate($now, '%T', 'Europe/Berlin')"),
        (Date, "{{ $now.toDateString() }}"),
        (Time, "toTimeString(now(), 'Europe/Berlin')"),
        (Datetime, "$now.toDateTimeString('Europe/Berlin')"),
    ] {
        assert_eq!(check(expression, kind).temporal_error.as_deref(), Some(""));
    }
    let wrong = check("formatDate($now, 'YYYY-MM-DD')", Date);
    assert_eq!(wrong.result_json, "\"YYYY-MM-DD\"");
    assert!(wrong.format_warning.contains("%Y-%m-%d"));
    assert!(wrong.temporal_error.unwrap().contains("ISO date"));
    for source in ["$now", "{{ $now }}", "{{now()}}"] {
        for kind in [Timestamp, Datetime, Date, Time] {
            let response = check(source, kind);
            assert_eq!(response.temporal_error.as_deref(), Some(""));
            let result: Value = serde_json::from_str(&response.result_json).unwrap();
            let text = result.as_str().unwrap();
            assert_eq!(text.contains('T'), matches!(kind, Timestamp | Datetime));
            assert_eq!(text.ends_with("+00:00"), kind == Timestamp);
            assert_eq!(text.contains('-'), kind != Time);
        }
    }
    let explicit = check(
        r#"{{ formatDate($now, "%Y-%m-%dT%H:%M:%S%.6fZ", "UTC") }}"#,
        Datetime,
    );
    assert!(explicit.result_json.ends_with("Z\""));
    assert!(
        explicit
            .temporal_error
            .unwrap()
            .contains("without an offset")
    );
    assert_eq!(
        check(
            r#"{{ formatDate($now, "%Y-%m-%dT%H:%M:%S%.6f", "UTC") }}"#,
            Datetime
        )
        .temporal_error
        .as_deref(),
        Some("")
    );
    assert!(check("$now", Unspecified).temporal_error.is_none());
    let absent = check("{{ $json.date }}", Timestamp);
    assert!(absent.missing_sample && absent.temporal_error.is_none());
    let local = check("{{ $now.toDateTimeString() }}", Timestamp);
    assert!(local.temporal_error.unwrap().contains("Include Z"));
    let absent = check("$json.created_at.toDateString('Bad/Zone')", Date);
    assert!(absent.missing_sample && absent.format_warning.contains("IANA"));
    let invalid = check("{{ formatDate($json.date, '%Q') }}", Date);
    assert!(invalid.diagnostic.is_some() && invalid.format_warning.contains("%Q"));
}
