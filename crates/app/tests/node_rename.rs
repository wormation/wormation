use serde_json::json;
use wormation_app::{
    Error,
    flows::{self as application, Patch},
    node_rename,
};
use wormation_db::{DEFAULT_TENANT_ID as TENANT, PgPool, Uuid, flows, internal_tables, versions};
use wormation_engine::FlowDefinition;
use wormation_nodes::{BuiltinOptions, Registry};

fn definition() -> FlowDefinition {
    serde_json::from_value(json!({
        "nodes": [
            {"id": "hook", "type": "trigger.webhook", "config": {"path": "rename-fixture"}},
            {"id": "tick", "type": "trigger.cron", "config": {"expression": "0 6 * * *"}},
            {"id": "feed", "type": "trigger.start"},
            {"id": "seen", "type": "core.deduplicate", "config": {
                "scope": "acrossRuns", "key": "{{ $json.id }}", "ttlSeconds": 60}},
            {"id": "local", "type": "core.deduplicate", "config": {"scope": "currentRun"}},
            {"id": "chat", "type": "ai.agent", "config": {"sessionKey": "{{ $json.user }}"}},
            {"id": "once", "type": "ai.agent", "config": {}}
        ],
        "edges": [
            {"from": "hook", "to": "seen"}, {"from": "tick", "to": "seen"},
            {"from": "seen", "to": "local"}, {"from": "local", "to": "chat"},
            {"from": "chat", "to": "once"}
        ]
    }))
    .unwrap()
}

async fn save(pool: &PgPool, definition: &FlowDefinition) -> flows::FlowRow {
    flows::save(
        pool,
        TENANT,
        flows::Save {
            id: None,
            name: "Rename fixture",
            definition,
            enabled: true,
            settings: None,
            credentials: &[],
            registrations: &[],
        },
    )
    .await
    .unwrap()
    .unwrap()
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn review_warns_about_published_state_and_external_references(pool: PgPool) {
    let definition = definition();
    let flow = save(&pool, &definition).await;
    // Forget any initial publication, so the first review has nothing to reset.
    sqlx::query("UPDATE flows SET published_version = NULL WHERE id = $1")
        .bind(flow.id)
        .execute(&pool)
        .await
        .unwrap();
    let warnings = async |node: &str| {
        let mut draft = definition.clone();
        let result = node_rename::review(&pool, TENANT, flow.id, &mut draft, node, "renamed")
            .await
            .unwrap();
        assert!(draft.node("renamed").is_some());
        result.warnings.join("\n")
    };
    for node in ["hook", "tick", "seen", "chat"] {
        assert_eq!(warnings(node).await, "");
    }

    let published = versions::publish(
        &pool,
        TENANT,
        versions::Publish {
            flow: flow.id,
            draft_version: flow.draft_version,
            published_version: None,
            actor: None,
            registrations: &wormation_triggers::registrations(&definition).unwrap(),
            credentials: &[],
            table_authority: Default::default(),
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert!(published.published_version.is_some());
    sqlx::query(
        "INSERT INTO trigger_registrations (tenant_id, flow_id, node_id, kind, key, config, next_fire_at)
         VALUES ($1, $2, 'feed', 'poll', 'feed', '{\"source\":\"rss\"}', now())",
    )
    .bind(TENANT)
    .bind(flow.id)
    .execute(&pool)
    .await
    .unwrap();
    for (node, expected) in [
        ("hook", "webhook URL stays the same"),
        ("tick", "next scheduled run"),
        ("feed", "without its saved position"),
        ("seen", "without its stored keys"),
        ("chat", "without its saved memory"),
    ] {
        let text = warnings(node).await;
        assert!(text.contains(expected), "{node}: {text}");
    }
    for node in ["local", "once"] {
        assert_eq!(warnings(node).await, "");
    }

    sqlx::query(
        "INSERT INTO mcp_workflow_endpoints (tenant_id, name, tools) VALUES ($1, 'Tools', $2)",
    )
    .bind(TENANT)
    .bind(json!([
        {"name": "ask", "flow": flow.id, "trigger_node": "hook", "result_node": "once"},
        {"name": "other", "flow": Uuid::new_v4(), "trigger_node": "once", "result_node": "once"}
    ]))
    .execute(&pool)
    .await
    .unwrap();
    let text = warnings("once").await;
    assert!(
        text.contains("MCP tools") && text.ends_with(": ask."),
        "{text}"
    );

    let member = Uuid::new_v4();
    sqlx::query("INSERT INTO flow_packages (tenant_id, name, draft) VALUES ($1, 'orders', $2)")
        .bind(TENANT)
        .bind(json!({"entries": {
            "main": {"title": "Import orders", "member": member, "trigger_node": "feed", "result_node": "local"},
            "else": {"title": "Elsewhere", "member": Uuid::new_v4(), "trigger_node": "local", "result_node": "local"}
        }}))
        .execute(&pool)
        .await
        .unwrap();
    // Package members are neither active nor published on their own.
    sqlx::query(
        "UPDATE flows SET package_name = 'orders', package_member_key = $2,
             enabled = false, published_version = NULL WHERE id = $1",
    )
    .bind(flow.id)
    .bind(member)
    .execute(&pool)
    .await
    .unwrap();
    let text = warnings("local").await;
    assert!(
        text.contains("package entries") && text.ends_with(": Import orders."),
        "{text}"
    );

    // Another tenant learns nothing about the flow.
    let result = node_rename::review(
        &pool,
        Uuid::new_v4(),
        flow.id,
        &mut definition.clone(),
        "hook",
        "renamed",
    )
    .await;
    assert!(matches!(result, Err(Error::NotFound("flow"))));
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn patch_renames_nodes_in_one_revision(pool: PgPool) {
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let definition: FlowDefinition = serde_json::from_value(json!({
        "nodes": [
            {"id": "start", "type": "trigger.start"},
            {"id": "set1", "type": "core.set"},
            {"id": "set2", "type": "core.set", "config": {"assignments": [
                {"name": "copy", "value": "{{ $('set1').item.id }}"}]}}
        ],
        "edges": [{"from": "start", "to": "set1"}, {"from": "set1", "to": "set2"}]
    }))
    .unwrap();
    let flow = save(&pool, &definition).await;
    let patch = async |version: i64, operations: serde_json::Value| {
        let updates: Vec<Patch> = serde_json::from_value(operations).unwrap();
        application::patch(
            &pool,
            &registry,
            TENANT,
            (flow.id, Some(version)),
            updates,
            None,
            internal_tables::Authority::default(),
        )
        .await
    };
    let (saved, renames) = patch(
        flow.draft_version,
        json!([
            {"op": "set_node_id", "node": "set1", "id": "prepareOrder"},
            {"op": "set_node_name", "node": "prepareOrder", "name": "Prepare order"}
        ]),
    )
    .await
    .unwrap();
    let node = saved.definition.0.node("prepareOrder").unwrap();
    assert_eq!(node.name, "Prepare order");
    assert_eq!(
        saved.definition.0.node("set2").unwrap().config["assignments"][0]["value"],
        "{{ $('prepareOrder').item.id }}"
    );
    assert_eq!(renames.len(), 1);
    assert_eq!((renames[0].connections, renames[0].updated.len()), (2, 1));

    for (version, operations) in [
        (
            flow.draft_version,
            json!([{"op": "set_node_id", "node": "prepareOrder", "id": "late"}]),
        ),
        (
            saved.draft_version,
            json!([{"op": "set_node_id", "node": "set1", "id": "gone"}]),
        ),
        (
            saved.draft_version,
            json!([{"op": "set_node_id", "node": "set2", "id": "start"}]),
        ),
        (
            saved.draft_version,
            json!([{"op": "set_node_name", "node": "set2", "name": "x".repeat(121)}]),
        ),
    ] {
        assert!(patch(version, operations).await.is_err());
    }
    let current = application::get(&pool, TENANT, flow.id).await.unwrap();
    assert_eq!(current.draft_version, saved.draft_version);
    assert_eq!(current.definition.0, saved.definition.0);
}
