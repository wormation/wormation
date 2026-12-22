use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};
use wormation_app::{Error, bundles, published_fleet as fleet};
use wormation_credentials::{Address, OpenKey, SecretFields};
use wormation_db::{
    DEFAULT_TENANT_ID as TENANT, PgPool, Uuid, credentials, event_triggers, flows, queue, team,
    users, versions,
};
use wormation_engine::FlowDefinition;
use wormation_nodes::{BuiltinOptions, Registry};

fn graph(nodes: Value, edges: Value) -> FlowDefinition {
    serde_json::from_value(json!({"nodes":nodes, "edges":edges})).unwrap()
}

async fn save(
    pool: &PgPool,
    name: &str,
    definition: &FlowDefinition,
    enabled: bool,
) -> flows::FlowRow {
    flows::save(
        pool,
        TENANT,
        flows::Save {
            id: None,
            name,
            definition,
            enabled,
            settings: None,
            credentials: &[],
            registrations: &wormation_triggers::registrations(definition).unwrap(),
        },
    )
    .await
    .unwrap()
    .unwrap()
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn workflow_archive_preserves_history_and_rechecks_purge_candidates(pool: PgPool) {
    use wormation_app::workflow_archive::{Outcome, preview, purge, set_archived};
    use wormation_db::{RunStatus, runs, triggers};

    let hooks = graph(
        json!([{"id":"hook","type":"trigger.webhook","config":{"path":"archive-fixture"}}]),
        json!([]),
    );
    let target = save(&pool, "Retiring webhook", &hooks, true).await;
    let restored = save(
        &pool,
        "Restore after preview",
        &wormation_app::flows::default_definition(),
        true,
    )
    .await;
    let slug = triggers::tenant_slug(&pool, TENANT).await.unwrap().unwrap();
    let route = triggers::lookup_webhook(&pool, &slug, "archive-fixture")
        .await
        .unwrap()
        .unwrap();
    let history = triggers::enqueue_webhook(&pool, &route, &json!({}))
        .await
        .unwrap()
        .unwrap();
    let claim = queue::claim_next(&pool, "archive-fixture")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claim.id, history);
    queue::finish(&pool, claim.claim(), RunStatus::Succeeded, None)
        .await
        .unwrap();

    for id in [target.id, restored.id] {
        set_archived(&pool, TENANT, id, None, true).await.unwrap();
    }
    assert!(
        flows::list_page(&pool, TENANT, 0, 10)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        triggers::list(&pool, TENANT, target.id)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        triggers::enqueue_webhook(&pool, &route, &json!({}))
            .await
            .unwrap()
            .is_none()
    );
    for mode in [queue::RunMode::Trigger, queue::RunMode::Manual] {
        assert!(
            queue::enqueue(
                &pool,
                TENANT,
                target.id,
                queue::Start::new("fixture", mode),
                &json!({}),
                None,
            )
            .await
            .unwrap()
            .is_none()
        );
    }
    assert!(runs::get(&pool, TENANT, history).await.unwrap().is_some());
    assert!(
        versions::get(&pool, TENANT, target.id, 1)
            .await
            .unwrap()
            .is_some()
    );

    let before = preview(&pool, TENANT, None, None).await.unwrap();
    assert_eq!(before.flows.len(), 2);
    assert!(before.flows.iter().all(|row| row.dependencies.count == 0));
    let selected: Vec<_> = before
        .flows
        .into_iter()
        .map(|row| (row.flow.id, row.flow.archive_id))
        .collect();
    assert!(
        flows::get(&pool, TENANT, target.id)
            .await
            .unwrap()
            .unwrap()
            .archived_at
            .is_some()
    );
    set_archived(&pool, TENANT, restored.id, None, false)
        .await
        .unwrap();
    let row = flows::get(&pool, TENANT, restored.id)
        .await
        .unwrap()
        .unwrap();
    assert!(!row.enabled);
    assert!(row.archived_at.is_none());
    assert_eq!(row.published_version, Some(1));

    let caller = save(&pool, "New published caller", &graph(json!([
        {"id":"start","type":"trigger.start"},
        {"id":"allowed","type":"core.executeFlow","config":{"mode":"dynamic","selector":"retiring",
            "targets":[{"name":"retiring","value":target.id}]}},
        {"id":"dynamic","type":"core.executeFlow","config":{"flowId":"{{ $vars.FLOW_ID }}"}},
    ]), json!([
        {"from":"start","to":"allowed"},{"from":"start","to":"dynamic"},
    ])), true).await;
    let after = preview(&pool, TENANT, None, None).await.unwrap();
    assert_eq!(after.dynamic_references, 1);
    assert_eq!(after.flows[0].dependencies.count, 1);
    assert_eq!(
        after.flows[0].dependencies.examples,
        ["New published caller"]
    );
    let outcomes: BTreeMap<_, _> = purge(&pool, TENANT, None, selected.clone())
        .await
        .unwrap()
        .into_iter()
        .collect();
    assert_eq!(outcomes[&target.id], Outcome::HasDependencies);
    assert_eq!(outcomes[&restored.id], Outcome::ArchiveChanged);
    assert!(runs::get(&pool, TENANT, history).await.unwrap().is_some());

    assert!(flows::delete(&pool, TENANT, caller.id).await.unwrap());
    set_archived(&pool, TENANT, target.id, None, false)
        .await
        .unwrap();
    assert!(runs::get(&pool, TENANT, history).await.unwrap().is_some());
    assert!(
        versions::get(&pool, TENANT, target.id, 1)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        triggers::list(&pool, TENANT, target.id)
            .await
            .unwrap()
            .is_empty()
    );
    set_archived(&pool, TENANT, target.id, None, true)
        .await
        .unwrap();
    let old_generation: BTreeMap<_, _> = purge(&pool, TENANT, None, selected)
        .await
        .unwrap()
        .into_iter()
        .collect();
    assert_eq!(old_generation[&target.id], Outcome::ArchiveChanged);
    let new = preview(&pool, TENANT, None, None).await.unwrap();
    assert_eq!(
        purge(
            &pool,
            TENANT,
            None,
            vec![(target.id, new.flows[0].flow.archive_id)]
        )
        .await
        .unwrap(),
        [(target.id, Outcome::Purged)]
    );
    assert!(runs::get(&pool, TENANT, history).await.unwrap().is_none());
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn fleet_reports_published_facts_poll_failure_and_production_activity(pool: PgPool) {
    use fleet::{DependencyStatus, Fact, Query, Relation, TriggerStatus};

    let child = save(
        &pool,
        "Inactive target",
        &graph(
            json!([
                {"id":"start","type":"trigger.subflow"},
            ]),
            json!([]),
        ),
        true,
    )
    .await;
    sqlx::query("UPDATE flows SET enabled = false WHERE tenant_id = $1 AND id = $2")
        .bind(TENANT)
        .bind(child.id)
        .execute(&pool)
        .await
        .unwrap();
    let unknown = Uuid::new_v4();
    let draft_only = save(
        &pool,
        "Private draft",
        &graph(
            json!([
                {"id":"start","type":"trigger.start"},
            ]),
            json!([]),
        ),
        false,
    )
    .await;
    let published = save(&pool, "Feed monitor", &graph(json!([
        {"id":"rss","type":"trigger.rss","config":{"url":"https://news.example.test/private-path"}},
        {"id":"unknown","type":"core.executeFlow","config":{"flowId":unknown}},
        {"id":"dynamic","type":"core.executeFlow","config":{"flowId":"{{ $vars.PRIVATE_CONFIG }}"}},
        {"id":"agent","type":"ai.agent","config":{"model":"published-model","tools":json!([{"kind":"flow","flowId":child.id}]).to_string()}},
        {"id":"integration","type":"integration.slack"},
    ]), json!([
        {"from":"rss","to":"unknown"},{"from":"rss","to":"dynamic"},{"from":"rss","to":"agent"},
        {"from":"rss","to":"integration"},
    ])), true).await;
    let claim = event_triggers::claim(&pool).await.unwrap().unwrap();
    assert_eq!(claim.flow_id, published.id);
    event_triggers::finish(&pool, &claim, event_triggers::PollResult::SourceError)
        .await
        .unwrap();

    flows::save(
        &pool,
        TENANT,
        flows::Save {
            id: Some(published.id),
            name: "Unpublished edit",
            definition: &graph(
                json!([
                    {"id":"start","type":"trigger.start"},
                    {"id":"agent","type":"ai.agent","config":{"model":"draft-model"}},
                ]),
                json!([{"from":"start","to":"agent"}]),
            ),
            enabled: true,
            settings: None,
            credentials: &[],
            registrations: &[],
        },
    )
    .await
    .unwrap()
    .unwrap();

    let enqueue = async |mode| {
        queue::enqueue(
            &pool,
            TENANT,
            published.id,
            queue::Start::new("fixture", mode),
            &json!({"notForInventory":true}),
            None,
        )
        .await
        .unwrap()
        .unwrap()
    };
    let production = enqueue(queue::RunMode::Trigger).await;
    let manual = enqueue(queue::RunMode::Manual).await;
    let page = fleet::list(
        &pool,
        TENANT,
        Query {
            flow: Some(published.id),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let row = &page.flows[0];
    assert_eq!(row.name, "Feed monitor");
    assert_eq!(row.version, 1);
    assert_eq!(row.last_run.as_ref().unwrap().id, production);
    assert_ne!(row.last_run.as_ref().unwrap().id, manual);
    assert!(row.recent_activity);
    assert_eq!(row.trigger_issues, 1);
    assert_eq!(row.dependency_issues, 2);
    assert!(row.facts.iter().any(
        |fact| matches!(fact, Fact::Trigger(trigger) if trigger.status == TriggerStatus::Failed)
    ));
    assert!(row.facts.iter().any(|fact| matches!(fact, Fact::Dependency(link) if link.status == DependencyStatus::Missing && link.target_id == Some(unknown))));
    assert!(row.facts.iter().any(|fact| matches!(fact, Fact::Dependency(link) if link.status == DependencyStatus::Dynamic && link.target_id.is_none())));
    assert!(row.facts.iter().any(|fact| matches!(fact, Fact::Dependency(link) if link.status == DependencyStatus::Inactive && link.relation == Relation::AgentTool)));
    assert!(row.facts.iter().any(|fact| matches!(fact, Fact::Model(model) if model.model.as_deref() == Some("published-model"))));
    assert!(row.facts.iter().any(|fact| matches!(fact, Fact::NodeType(node) if node.integration && node.node_type == "integration.slack")));
    let wire = serde_json::to_string(&page).unwrap();
    for private in [
        "Unpublished edit",
        "draft-model",
        "notForInventory",
        "PRIVATE_CONFIG",
        "private-path",
    ] {
        assert!(!wire.contains(private));
    }

    let child_page = fleet::list(
        &pool,
        TENANT,
        Query {
            flow: Some(child.id),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(!child_page.flows[0].recent_activity);
    assert!(child_page.flows[0].last_run.is_none());
    assert!(matches!(
        fleet::list(
            &pool,
            TENANT,
            Query {
                flow: Some(draft_only.id),
                ..Default::default()
            }
        )
        .await,
        Err(Error::NotFound(_))
    ));
    let first = fleet::list(
        &pool,
        TENANT,
        Query {
            limit: Some(1),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let second = fleet::list(
        &pool,
        TENANT,
        Query {
            after: first.next_after,
            limit: Some(1),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        BTreeSet::from([first.flows[0].id, second.flows[0].id]),
        BTreeSet::from([child.id, published.id])
    );
    assert!(second.next_after.is_none());
}

async fn provision_credential(pool: &PgPool, tenant: Uuid, owner: Uuid) -> (Uuid, String) {
    let id = Uuid::new_v4();
    let address = Address {
        tenant,
        credential: id,
    };
    let public = OpenKey::generate().public();
    let sealed = public
        .seal_fields(
            address,
            &SecretFields::from_strings([("token".into(), "fixture-fleet-token".into())].into()),
        )
        .unwrap();
    let row = credentials::create(
        pool,
        credentials::Create {
            address,
            owner,
            name: "API service",
            kind: "httpBearer",
            key_id: &public.id(),
            sealed_fields: &sealed,
            public_meta: &[("origin".into(), "https://api.example.test".into())].into(),
            inbound_verifier: None,
        },
    )
    .await
    .unwrap();
    (row.id, sealed["token"].clone())
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn fleet_bundle_restores_133_graphs_with_cross_batch_links_and_credential_references(
    pool: PgPool,
) {
    let owner = users::create(
        &pool,
        TENANT,
        "operator@example.test",
        "Operator",
        "fixture",
    )
    .await
    .unwrap()
    .id;
    let target_tenant = team::create_tenant(&pool, owner, "fleet-restore", "Fleet restore")
        .await
        .unwrap()
        .unwrap();
    let (source_credential, ciphertext) = provision_credential(&pool, TENANT, owner).await;
    let (target_credential, _) = provision_credential(&pool, target_tenant, owner).await;
    let mut tx = pool.begin().await.unwrap();
    let final_id = Uuid::new_v4();
    let penultimate_id = Uuid::new_v4();
    let caller_id = Uuid::new_v4();
    for ordinal in 1..=133 {
        let definition = match ordinal {
            1 => graph(
                json!([
                    {"id":"start","type":"trigger.start"},
                    {"id":"call","type":"core.executeFlow","config":{"mode":"dynamic","selector":"{{ $json.route }}",
                        "targets":[{"name":"first","value":penultimate_id},{"name":"second","value":final_id}]
                    }},
                    {"id":"api","type":"core.http","config":{
                        "url":"https://api.example.test","authMode":"credential","credential":source_credential,
                    }},
                ]),
                json!([{"from":"start","to":"call"},{"from":"call","to":"api"}]),
            ),
            132 | 133 => graph(json!([{"id":"start","type":"trigger.subflow"}]), json!([])),
            _ => graph(json!([{"id":"start","type":"trigger.start"}]), json!([])),
        };
        let id = match ordinal {
            1 => caller_id,
            132 => penultimate_id,
            133 => final_id,
            _ => Uuid::new_v4(),
        };
        flows::save_in(
            &mut tx,
            TENANT,
            flows::Save {
                id: None,
                name: &format!("Flow {ordinal:03}"),
                definition: &definition,
                enabled: true,
                settings: None,
                credentials: &[],
                registrations: &[],
            },
            &Default::default(),
            Some((id, Uuid::from_u128(ordinal))),
        )
        .await
        .unwrap()
        .unwrap();
    }
    tx.commit().await.unwrap();

    let inventory = fleet::list(
        &pool,
        TENANT,
        fleet::Query {
            flow: Some(caller_id),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let targets: BTreeSet<_> = inventory.flows[0]
        .facts
        .iter()
        .filter_map(|fact| match fact {
            fleet::Fact::Dependency(link) => link.target_id,
            _ => None,
        })
        .collect();
    assert_eq!(targets, BTreeSet::from([penultimate_id, final_id]));
    let calls = wormation_db::flow_directory::subflows(&pool, TENANT, caller_id, true, 0, 10)
        .await
        .unwrap();
    assert_eq!(
        calls
            .iter()
            .filter_map(|call| call.id)
            .collect::<BTreeSet<_>>(),
        targets
    );

    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let metadata = credentials::list(&pool, TENANT).await.unwrap();
    let rows = async || {
        versions::portable(&pool, TENANT, None, true, 201)
            .await
            .unwrap()
    };
    assert!(bundles::export_workflows(rows().await, &metadata, &registry).is_err());
    let json = bundles::export_fleet(&pool, TENANT, rows().await, &metadata, &registry)
        .await
        .unwrap();
    assert_eq!(
        bundles::export_fleet(&pool, TENANT, rows().await, &metadata, &registry)
            .await
            .unwrap(),
        json
    );
    let encoded: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(
        encoded["batches"]
            .as_array()
            .unwrap()
            .iter()
            .map(|batch| batch.as_array().unwrap().len())
            .collect::<Vec<_>>(),
        [50, 50, 33]
    );
    assert!(json.contains("rustmation:credential:0"));
    assert!(!json.contains("fixture-fleet-token") && !json.contains(&ciphertext));
    assert!(
        !json.contains(&source_credential.to_string()) && !json.contains(&final_id.to_string())
    );

    let bundle = bundles::decode(&json).unwrap();
    let imports = bundles::prepare_import(
        bundle.flows,
        None,
        &BTreeMap::new(),
        &credentials::list(&pool, target_tenant).await.unwrap(),
        &registry,
    )
    .unwrap();
    let mut tx = pool.begin().await.unwrap();
    let saved = bundles::write(
        &mut tx,
        target_tenant,
        &imports,
        Some(owner),
        "Restore fleet fixture",
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(saved.len(), 133);
    let target = flows::get(&pool, target_tenant, saved[0].1)
        .await
        .unwrap()
        .unwrap();
    assert!(!target.enabled && target.published_version.is_none());
    assert_eq!(
        target.definition.nodes[1].config["targets"],
        json!([{"name":"first","value":saved[131].1}, {"name":"second","value":saved[132].1}])
    );
    assert_eq!(
        target.definition.nodes[2].config["credential"],
        target_credential.to_string()
    );
    assert!(
        versions::portable(&pool, target_tenant, None, false, 201)
            .await
            .unwrap()
            .len()
            == 133
    );
    println!(
        "Restored 133 inactive draft graphs in batches of 50, 50 and 33; remapped both alias targets and substituted the destination credential."
    );
}
