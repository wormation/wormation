use serde_json::json;
use wormation_app::{Error, flows};
use wormation_db::{
    DEFAULT_TENANT_ID as TENANT, PgPool, Uuid, flows as store,
    retention::{DataPolicy, FlowSettings},
};
use wormation_engine::FlowDefinition;

async fn save(pool: &PgPool, tenant: Uuid, definition: FlowDefinition) -> Uuid {
    store::save(
        pool,
        tenant,
        store::Save {
            id: None,
            name: "Dedup cleanup fixture",
            definition: &definition,
            enabled: true,
            settings: Some(&FlowSettings {
                data_policy: Some(DataPolicy::None),
                ..Default::default()
            }),
            credentials: &[],
            registrations: &[],
        },
    )
    .await
    .unwrap()
    .unwrap()
    .id
}

fn definition() -> FlowDefinition {
    serde_json::from_value(json!({
        "nodes": [
            {"id": "start", "type": "trigger.start"},
            {"id": "suppress", "type": "core.deduplicate", "config": {
                "scope": "acrossRuns", "key": "{{ $json.alert }}",
                "ttlSeconds": 3600, "stateGeneration": 1
            }},
            {"id": "rename", "type": "core.set", "config": {"keepOnlySet": true}}
        ],
        "edges": [
            {"from": "start", "to": "suppress"},
            {"from": "suppress", "to": "rename"}
        ]
    }))
    .unwrap()
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn dedup_clear_counts_live_keys_deletes_all_scopes_and_rejects_invalid_targets(pool: PgPool) {
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO tenants (slug, name) VALUES ('dedup-other', 'Other') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let flow = save(&pool, TENANT, definition()).await;
    let other_tenant_flow = save(&pool, other, definition()).await;
    let sibling_flow = save(&pool, TENANT, definition()).await;

    // Two live generations in both execution modes, one expired generation,
    // and unrelated keys that must survive the clear.
    sqlx::query(
        "INSERT INTO workflow_dedup_keys
             (tenant_id, flow_id, node_id, manual, generation, digest, expires_at)
         VALUES
             ($1, $2, 'suppress', true, 1, sha256(convert_to('manual-1', 'UTF8')), now() + interval '1 hour'),
             ($1, $2, 'suppress', false, 1, sha256(convert_to('trigger-1', 'UTF8')), now() + interval '1 hour'),
             ($1, $2, 'suppress', true, 2, sha256(convert_to('manual-2', 'UTF8')), now() + interval '1 hour'),
             ($1, $2, 'suppress', false, 2, sha256(convert_to('trigger-2', 'UTF8')), now() + interval '1 hour'),
             ($1, $2, 'suppress', false, 1, sha256(convert_to('expired', 'UTF8')), now() - interval '1 second'),
             ($1, $2, 'rename', false, 1, sha256(convert_to('sibling-node', 'UTF8')), now() + interval '1 hour'),
             ($1, $3, 'suppress', false, 1, sha256(convert_to('sibling-flow', 'UTF8')), now() + interval '1 hour'),
             ($4, $5, 'suppress', false, 1, sha256(convert_to('other-tenant', 'UTF8')), now() + interval '1 hour')",
    )
    .bind(TENANT)
    .bind(flow)
    .bind(sibling_flow)
    .bind(other)
    .bind(other_tenant_flow)
    .execute(&pool)
    .await
    .unwrap();

    assert_eq!(
        flows::count_node_dedup_data(&pool, TENANT, flow, "suppress")
            .await
            .unwrap(),
        4
    );
    assert_eq!(
        flows::clear_node_dedup_data(&pool, TENANT, flow, "suppress")
            .await
            .unwrap(),
        5
    );
    assert_eq!(
        flows::count_node_dedup_data(&pool, TENANT, flow, "suppress")
            .await
            .unwrap(),
        0
    );
    let remaining: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM workflow_dedup_keys
         WHERE (tenant_id = $1 AND flow_id = $2 AND node_id = 'rename')
             OR (tenant_id = $1 AND flow_id = $3 AND node_id = 'suppress')
             OR (tenant_id = $4 AND flow_id = $5 AND node_id = 'suppress')",
    )
    .bind(TENANT)
    .bind(flow)
    .bind(sibling_flow)
    .bind(other)
    .bind(other_tenant_flow)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(remaining, 3);

    for call in [
        flows::count_node_dedup_data(&pool, TENANT, Uuid::new_v4(), "suppress").await,
        flows::clear_node_dedup_data(&pool, TENANT, Uuid::new_v4(), "suppress").await,
        flows::count_node_dedup_data(&pool, TENANT, flow, "missing").await,
        flows::clear_node_dedup_data(&pool, TENANT, flow, "missing").await,
        flows::clear_node_dedup_data(&pool, TENANT, flow, "rename").await,
        flows::count_node_dedup_data(&pool, TENANT, flow, "rename").await,
    ] {
        assert!(matches!(
            call,
            Err(Error::Invalid(_) | Error::NotFound("flow"))
        ));
    }
    for call in [
        flows::count_node_dedup_data(&pool, other, flow, "suppress").await,
        flows::clear_node_dedup_data(&pool, other, flow, "suppress").await,
    ] {
        assert!(matches!(call, Err(Error::NotFound("flow"))));
    }

    sqlx::query(
        "INSERT INTO workflow_dedup_keys
             (tenant_id, flow_id, node_id, manual, generation, digest, expires_at)
         VALUES ($1, $2, 'suppress', false, 1, sha256(convert_to('cross-tenant', 'UTF8')), now() + interval '1 hour')",
    )
    .bind(TENANT)
    .bind(flow)
    .execute(&pool)
    .await
    .unwrap();
    assert!(matches!(
        flows::clear_node_dedup_data(&pool, other, flow, "suppress").await,
        Err(Error::NotFound("flow"))
    ));
    assert_eq!(
        flows::count_node_dedup_data(&pool, TENANT, flow, "suppress")
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        flows::clear_node_dedup_data(&pool, TENANT, flow, "suppress")
            .await
            .unwrap(),
        1
    );
}
