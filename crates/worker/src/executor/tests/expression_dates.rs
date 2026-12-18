use super::*;

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn resumed_dates_keep_the_zone_captured_before_the_wait(pool: PgPool) {
    use wormation_db::retention::{FlowSettings, FlowTimezone};
    let definition = FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", Value::Null),
            node("wait", "core.wait", json!({"amount":5,"unit":"minutes"})),
            node("local", "core.dateTime", json!({"outputField":"local"})),
            node(
                "utc",
                "core.dateTime",
                json!({"timezone":"UTC","outputField":"utc"}),
            ),
            node(
                "message",
                "core.set",
                json!({"assignments":[
                    {"name":"calendar","value":"{{ $json.date.toDateString() }}"},
                    {"name":"clock","value":"{{ $now }}"}
                ]}),
            ),
        ],
        edges: vec![
            Edge::new("start", "wait"),
            Edge::new("wait", "local"),
            Edge::new("local", "utc"),
            Edge::new("utc", "message"),
        ],
    };
    sqlx::query("UPDATE tenants SET timezone='Europe/Berlin' WHERE id=$1")
        .bind(DEFAULT_TENANT_ID)
        .execute(&pool)
        .await
        .unwrap();
    let settings = FlowSettings {
        timezone: Some(FlowTimezone::Tenant),
        ..Default::default()
    };
    let run = start_with_settings(
        &pool,
        definition,
        json!({"date":"2026-07-01T22:30:45Z"}),
        Some(&settings),
    )
    .await;
    let id = run.id;
    assert_eq!(execute(&pool, run).await, Outcome::Suspended);
    sqlx::query("UPDATE tenants SET timezone='America/New_York' WHERE id=$1")
        .bind(DEFAULT_TENANT_ID)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE runs SET run_after=now() WHERE tenant_id=$1 AND id=$2")
        .bind(DEFAULT_TENANT_ID)
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    let resumed = queue::claim_next(&pool, "another-worker")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resumed.id, id);
    let resumed_zone = resumed.settings.run_timezone().unwrap();
    assert_eq!(resumed_zone.name(), "Europe/Berlin");
    assert_eq!(execute(&pool, resumed).await, Outcome::Succeeded);
    for (node, field, expected) in [
        ("local", "local", "2026-07-02"),
        ("utc", "utc", "2026-07-01"),
        ("message", "calendar", "2026-07-02"),
    ] {
        let items = queue::port_items(&pool, DEFAULT_TENANT_ID, id, node, MAIN)
            .await
            .unwrap();
        assert_eq!(items[0][field], expected);
        if node == "message" {
            let clock = items[0]["clock"].as_str().unwrap();
            let instant = clock.parse::<chrono::DateTime<chrono::Utc>>().unwrap();
            assert_eq!(clock, instant.with_timezone(&resumed_zone).to_rfc3339());
        }
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn date_condition_and_template_match_preview(pool: PgPool) {
    let template = "Cutoff: {{ $json.date.add(-15, 'minutes') }}";
    let input = json!({"date":"2026-01-01T00:05:00Z"});
    let preview = wormation_expr::render(
        template,
        &wormation_expr::Scope::bare("", &input).item(&input, std::slice::from_ref(&input), 0),
    )
    .unwrap();
    assert_eq!(preview, "Cutoff: 2025-12-31T23:50:00+00:00");
    let definition = FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", Value::Null),
            node(
                "filter",
                "core.filter",
                json!({"conditions":{"conditions":[{"left":"{{ $json.date.startOf('day').toUnix() }}","operator":"gt","right":"0"}]}}),
            ),
            node(
                "message",
                "core.set",
                json!({"assignments":[{"name":"label","value":template}]}),
            ),
        ],
        edges: vec![Edge::new("start", "filter"), Edge::new("filter", "message")],
    };
    let run = start(&pool, definition, input).await;
    let id = run.id;
    assert_eq!(execute(&pool, run).await, Outcome::Succeeded);
    let rows = queue::port_items(&pool, DEFAULT_TENANT_ID, id, "message", MAIN)
        .await
        .unwrap();
    assert_eq!(rows[0]["label"], preview);
}
