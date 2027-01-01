use serde_json::{Value, json};
use wormation_app::{
    builtin_upgrade::{self as builtin, Apply, Request, Selection},
    node_updates::{self as updates, Counts, Page, Query, Source, State},
    plugin_upgrade,
};
use wormation_db::{DEFAULT_TENANT_ID as TENANT, PgPool, Uuid, flows, plugins, versions, workers};
use wormation_engine::FlowDefinition;
use wormation_nodes::{
    BuiltinOptions, Node, NodeContext, NodeDescriptor, NodeError, NodeResult, Registry,
};

fn definition(nodes: Value) -> FlowDefinition {
    serde_json::from_value(json!({"nodes": nodes})).unwrap()
}

async fn save(
    pool: &PgPool,
    tenant: Uuid,
    id: Option<Uuid>,
    name: &str,
    nodes: Value,
    enabled: bool,
) -> Uuid {
    flows::save(
        pool,
        tenant,
        flows::Save {
            id,
            name,
            definition: &definition(nodes),
            enabled,
            settings: None,
            credentials: &[],
            registrations: &[],
        },
    )
    .await
    .unwrap()
    .unwrap()
    .id
}

fn registry() -> Registry {
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    registry.enable_versioned_writes();
    registry
}

async fn worker(pool: &PgPool, capabilities: &[String]) -> Uuid {
    let id = Uuid::new_v4();
    workers::heartbeat(pool, id, "worker", "test", None, "", None)
        .await
        .unwrap();
    workers::report_capabilities(pool, id, capabilities)
        .await
        .unwrap();
    id
}

async fn install(pool: &PgPool, version: &str, exports: &[&str], enabled: bool) -> Vec<String> {
    let digest = [version.len() as u8 + version.as_bytes()[0]; 32];
    let kinds: Vec<String> = exports
        .iter()
        .map(|export| format!("tenantpkg.shop.{export}@{version}:{}", hex::encode(digest)))
        .collect();
    plugins::upload(
        pool,
        TENANT,
        plugins::Upload {
            package: "shop",
            version,
            kinds: &kinds,
            digest: &digest,
            component: &[1],
            hosts: &[],
            credential: false,
            tenant_hosts: false,
            hosts_from_credentials: false,
            recipes: Default::default(),
            icon: "",
            icons: json!({}),
        },
    )
    .await
    .unwrap();
    plugins::activate(
        pool,
        TENANT,
        plugins::Activation {
            approved_types: &[],
            package: "shop",
            version,
            enabled,
            hosts: &[],
            credential: false,
        },
    )
    .await
    .unwrap()
    .unwrap();
    kinds
}

async fn list(pool: &PgPool, registry: &Registry, query: Query) -> Page {
    updates::list(pool, registry, TENANT, query).await.unwrap()
}

/// Flow name, node ID, state, versions and whether production is affected.
fn rows(page: &Page) -> Vec<(&str, &str, State, &str, &str, bool)> {
    page.flows
        .iter()
        .flat_map(|flow| {
            flow.nodes.iter().map(|node| {
                (
                    flow.name.as_str(),
                    node.id.as_str(),
                    node.state,
                    node.current_version.as_str(),
                    node.available_version.as_str(),
                    node.published,
                )
            })
        })
        .collect()
}

use State::{PublishToApply, UpdateAvailable};

#[test]
fn configuration_migrations_preserve_bindings_and_skip_intermediate_versions() {
    let mut table =
        json!({"$expressions":{"cursor":"{{ $json.next }}","limit":"{{ $json.size }}"}});
    let change = builtin::migrate("core.internal_table", 1, 4, &mut table).unwrap();
    assert!(change.contains("Paginate") && change.contains("Row Exists"));
    assert_eq!(
        table,
        json!({"cursor":"{{ $json.next }}","pagination":true,"$expressions":{"limit":"{{ $json.size }}"}})
    );
    let mut log = json!({"includeItems":true,"$expressions":{"includeItems":"{{ false }}"}});
    builtin::migrate("core.log", 1, 3, &mut log).unwrap();
    assert_eq!(log, json!({}));
    let mut map = json!({"version":1,"rules":[{"from":["key"],"to":["value"]}]});
    builtin::migrate("core.mapFields", 1, 2, &mut map).unwrap();
    assert_eq!(
        map,
        json!({"version":2,"rules":[{"from":["key"],"to":["value"]}]})
    );
    let mut http = json!({"url":"{{ $json.url }}"});
    builtin::migrate("core.http", 1, 2, &mut http).unwrap();
    assert_eq!(http, json!({"url":"{{ $json.url }}","useRawData":false}));
    assert!(builtin::migrate("core.http", 2, 1, &mut http).is_err());
}

#[sqlx::test(migrations = false)]
#[ignore = "needs Postgres (just test-db)"]
async fn fresh_db_built_in_review_is_bound_to_the_saved_selection_and_worker_fleet(pool: PgPool) {
    wormation_db::migrate(&pool, wormation_db::MigrationMode::Bootstrap)
        .await
        .unwrap();
    let options = (*pool.connect_options()).clone().options([
        ("wormation.behavior_epoch", "1"),
        ("wormation.plugin_protocol", "0.3.0"),
    ]);
    let pool = PgPool::connect_with(options).await.unwrap();
    let registry = registry();
    let original: FlowDefinition = serde_json::from_value(json!({
        "nodes":[
            {"id":"start","type":"trigger.start"},
            {"id":"a","type":"core.log","name":"Before","config":{"includeItems":true,"message":"private-value"}},
            {"id":"b","type":"core.log","behaviorVersion":2,"disabled":true,"config":{"includeItems":false}},
            {"id":"c","type":"core.set","behaviorVersion":1,"config":{}}
        ],
        "edges":[{"from":"start","to":"a"},{"from":"a","to":"b"},{"from":"b","to":"c"}]
    })).unwrap();
    let id = flows::save(
        &pool,
        TENANT,
        flows::Save {
            id: None,
            name: "Upgrade",
            definition: &original,
            enabled: true,
            settings: None,
            credentials: &[],
            registrations: &[],
        },
    )
    .await
    .unwrap()
    .unwrap()
    .id;
    let request = || Request {
        flow_id: id.to_string(),
        draft_version: 1,
        selection: vec![
            Selection {
                node_id: "a".into(),
                source: 1,
                target: 3,
            },
            Selection {
                node_id: "b".into(),
                source: 2,
                target: 3,
            },
        ],
    };
    assert!(
        builtin::review(&pool, &registry, TENANT, request())
            .await
            .is_err()
    );
    worker(&pool, &registry.capabilities()).await;
    assert!(
        builtin::review(&pool, &registry, Uuid::new_v4(), request())
            .await
            .is_err()
    );
    let mut wrong = request();
    wrong.selection[0].target = 2;
    assert!(
        builtin::review(&pool, &registry, TENANT, wrong)
            .await
            .is_err()
    );
    let preview = builtin::review(&pool, &registry, TENANT, request())
        .await
        .unwrap();
    assert_eq!(preview.changes.len(), 2);
    assert!(!json!(preview).to_string().contains("private-value"));
    let apply = |request| {
        builtin::apply(
            &pool,
            &registry,
            TENANT,
            Apply {
                request,
                review: preview.review.clone(),
            },
            Default::default(),
        )
    };
    let mut partial = request();
    partial.selection.pop();
    assert!(apply(partial).await.is_err());
    let old = worker(&pool, &[]).await;
    assert!(apply(request()).await.is_err());
    workers::stop(&pool, old).await.unwrap();
    let user = wormation_db::users::create(&pool, TENANT, "author@example.org", "Editor", "unused")
        .await
        .unwrap();
    let viewer = wormation_db::flow_watch::Viewer {
        tenant: TENANT,
        flow: id,
        user: Some(user.id),
        stream: Uuid::new_v4(),
    };
    viewer.renew(&pool).await.unwrap();
    assert!(apply(request()).await.is_err());
    viewer.leave(&pool).await.unwrap();
    assert_eq!(
        flows::get(&pool, TENANT, id)
            .await
            .unwrap()
            .unwrap()
            .draft_version,
        1
    );
    assert_eq!(apply(request()).await.unwrap(), 2);
    assert!(apply(request()).await.is_err());
    let saved = flows::get(&pool, TENANT, id).await.unwrap().unwrap();
    assert_eq!(saved.published_version, Some(1));
    assert!(saved.enabled);
    let published = versions::get(&pool, TENANT, id, 1).await.unwrap().unwrap();
    assert_eq!(json!(published.definition.0), json!(original));
    let mut expected = original;
    for node in &mut expected.nodes[1..3] {
        node.behavior_version = Some(3);
        node.config.as_object_mut().unwrap().remove("includeItems");
    }
    assert_eq!(json!(saved.definition.0), json!(expected));
}

#[sqlx::test(migrations = false)]
#[ignore = "needs Postgres (just test-db)"]
async fn fresh_db_built_in_updates_cover_drafts_and_published_versions(pool: PgPool) {
    wormation_db::migrate(&pool, wormation_db::MigrationMode::Bootstrap)
        .await
        .unwrap();
    // Sessions must declare support for versioned nodes.
    let options = (*pool.connect_options()).clone().options([
        ("wormation.behavior_epoch", "1"),
        ("wormation.plugin_protocol", "0.3.0"),
    ]);
    let pool = PgPool::connect_with(options).await.unwrap();
    let registry = registry();
    let http = |version: Value| {
        let mut node = json!({"id":"http","name":"Fetch orders","type":"core.http",
            "config":{"url":"https://private.example"}});
        if !version.is_null() {
            node["behaviorVersion"] = version;
        }
        json!([{"id":"start","type":"trigger.start"}, node])
    };
    let both = save(&pool, TENANT, None, "Both", http(Value::Null), true).await;
    let updated = save(&pool, TENANT, None, "Updated", http(json!(1)), true).await;
    save(
        &pool,
        TENANT,
        Some(updated),
        "Updated",
        http(json!(2)),
        true,
    )
    .await;
    let removed = save(&pool, TENANT, None, "Removed", http(json!(1)), true).await;
    let start = json!([{"id":"start","type":"trigger.start"}]);
    save(&pool, TENANT, Some(removed), "Removed", start.clone(), true).await;
    let reverted = save(&pool, TENANT, None, "Draft only", http(json!(2)), true).await;
    save(
        &pool,
        TENANT,
        Some(reverted),
        "Draft only",
        http(json!(1)),
        true,
    )
    .await;
    save(&pool, TENANT, None, "Current", http(json!(2)), true).await;
    save(&pool, TENANT, None, "Unknown", http(json!(9)), true).await;
    let mut disabled = http(json!(1));
    disabled[1]["disabled"] = json!(true);
    save(&pool, TENANT, None, "Unpublished", disabled, false).await;
    let inactive = save(&pool, TENANT, None, "Inactive", http(json!(1)), true).await;
    let row = flows::get(&pool, TENANT, inactive).await.unwrap().unwrap();
    versions::set_active(&pool, &row, None, false, &[])
        .await
        .unwrap()
        .unwrap();
    let archived = save(&pool, TENANT, None, "Archived", http(json!(1)), false).await;
    wormation_db::workflow_archive::set_archived(&pool, TENANT, archived, None, true)
        .await
        .unwrap();
    let package = save(&pool, TENANT, None, "Package draft", http(json!(1)), false).await;
    sqlx::query("UPDATE flows SET package_name='acme/orders', package_member_key=gen_random_uuid() WHERE id=$1")
        .bind(package)
        .execute(&pool)
        .await
        .unwrap();
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO tenants (slug, name) VALUES ('other', 'Other') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    save(&pool, other, None, "Foreign", http(json!(1)), true).await;

    // Without a worker nobody could run the new version.
    assert!(
        list(&pool, &registry, Query::default())
            .await
            .flows
            .is_empty()
    );
    worker(&pool, &registry.capabilities()).await;
    let page = list(&pool, &registry, Query::default()).await;
    assert_eq!(
        rows(&page),
        [
            ("Both", "http", UpdateAvailable, "1", "2", true),
            ("Draft only", "http", UpdateAvailable, "1", "2", false),
            ("Inactive", "http", UpdateAvailable, "1", "2", true),
            ("Unpublished", "http", UpdateAvailable, "1", "2", false),
            ("Removed", "http", PublishToApply, "1", "2", true),
            ("Updated", "http", PublishToApply, "1", "2", true),
        ]
    );
    let counts = Counts {
        flows: 6,
        update_available: 4,
        publish_to_apply: 2,
    };
    assert_eq!(page.counts, counts);
    assert!(!page.flows[2].active);
    assert_eq!(page.flows[3].published_version, None);
    assert!(page.flows[3].nodes[0].disabled);
    assert!(!serde_json::to_string(&page).unwrap().contains("private"));

    // Filters keep the tenant-wide counts.
    let page = list(
        &pool,
        &registry,
        Query {
            state: Some(PublishToApply),
            limit: Some(1),
            offset: 1,
            ..Default::default()
        },
    )
    .await;
    assert_eq!(rows(&page)[0].0, "Updated");
    assert_eq!((page.flows.len(), page.next_offset), (1, None));
    assert_eq!(page.counts, counts);
    let search = async |text: &str| {
        let query = Query {
            search: text.into(),
            ..Default::default()
        };
        list(&pool, &registry, query).await.flows.len()
    };
    assert_eq!(search(" BOTH ").await, 1);
    assert_eq!(search("fetch orders").await, 6);
    assert_eq!(search("http request").await, 6);
    assert_eq!(search("nothing").await, 0);
    let plugin = Query {
        source: Some(Source::Plugin),
        ..Default::default()
    };
    assert!(list(&pool, &registry, plugin).await.flows.is_empty());
    let one = Query {
        flow: Some(both),
        ..Default::default()
    };
    assert_eq!(rows(&list(&pool, &registry, one).await).len(), 1);

    // An older worker could still claim the run.
    let older: Vec<_> = registry
        .capabilities()
        .into_iter()
        .filter(|key| key != "core.http@2")
        .collect();
    let older = worker(&pool, &older).await;
    assert!(
        list(&pool, &registry, Query::default())
            .await
            .flows
            .is_empty()
    );
    sqlx::query("UPDATE worker_registrations SET stopped=true WHERE instance_id=$1")
        .bind(older)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        list(&pool, &registry, Query::default()).await.flows.len(),
        6
    );

    // Nor can the editor save a new version before the cutover.
    let legacy = Registry::with_builtins(&BuiltinOptions::default());
    assert!(
        list(&pool, &legacy, Query::default())
            .await
            .flows
            .is_empty()
    );
}

struct Export(String);

#[async_trait::async_trait]
impl Node for Export {
    fn descriptor(&self) -> NodeDescriptor {
        NodeDescriptor {
            kind: self.0.clone().into(),
            ..Registry::with_builtins(&BuiltinOptions::default())
                .get("core.noop")
                .unwrap()
                .descriptor()
        }
    }

    async fn execute(&self, _: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        unreachable!()
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn plugin_updates_match_the_editor_review(pool: PgPool) {
    let old = install(&pool, "1.0.0", &["order", "refund"], true).await;
    let current = install(&pool, "2.0.0", &["order"], true).await;
    install(&pool, "3.0.0-beta.1", &["order"], true).await;
    install(&pool, "4.0.0", &["order", "refund"], false).await;
    let nodes = json!([
        {"id":"start","type":"trigger.start"},
        {"id":"old","name":"Load order","type":old[0]},
        // 2.0.0 no longer exports this node, and 4.0.0 is not enabled.
        {"id":"gone","type":old[1]},
        {"id":"current","type":current[0]},
    ]);
    let flow = save(&pool, TENANT, None, "Orders", nodes, true).await;
    let base = registry();
    let page = list(&pool, &base, Query::default()).await;
    assert_eq!(
        rows(&page),
        [("Orders", "old", UpdateAvailable, "1.0.0", "2.0.0", true)]
    );
    let node = &page.flows[0].nodes[0];
    assert_eq!(node.package.as_deref(), Some("shop"));
    assert_eq!(
        (node.type_name.as_str(), node.source),
        ("order", Source::Plugin)
    );

    let mut tenant = registry();
    let installed = plugins::list(&pool, TENANT).await.unwrap();
    let exports = installed
        .iter()
        .filter(|version| version.enabled)
        .flat_map(|version| &version.kinds)
        .map(|kind| std::sync::Arc::new(Export(kind.clone())) as _)
        .collect();
    tenant.register_all(exports).unwrap();
    let request = plugin_upgrade::Request {
        flow_id: flow.to_string(),
        draft_version: 1,
        selection: vec![],
    };
    let review = plugin_upgrade::review(&pool, &tenant, TENANT, request, None, None)
        .await
        .unwrap();
    let recommended: Vec<_> = review
        .candidates
        .iter()
        .filter(|candidate| candidate.recommended)
        .map(|candidate| {
            (
                candidate.node_id.as_str(),
                candidate.target_version.as_str(),
            )
        })
        .collect();
    assert_eq!(recommended, [("old", "2.0.0")]);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn large_flows_page_their_nodes(pool: PgPool) {
    let registry = registry();
    worker(&pool, &registry.capabilities()).await;
    let nodes: Vec<_> = (0..120)
        .map(|index| json!({"id":format!("n{index:03}"),"name":format!("Step {index:03}"),"type":"core.http"}))
        .collect();
    let flow = save(&pool, TENANT, None, "Large", json!(nodes), false).await;
    // More flows than one internal batch.
    for index in 0..55 {
        let nodes = json!([{"id":"http","type":"core.http"}]);
        save(
            &pool,
            TENANT,
            None,
            &format!("Small {index:02}"),
            nodes,
            false,
        )
        .await;
    }
    let page = list(&pool, &registry, Query::default()).await;
    assert_eq!((page.flows.len(), page.next_offset), (50, Some(50)));
    assert_eq!(page.counts.flows, 56);
    let large = &page.flows[0];
    assert_eq!((large.node_count, large.nodes.len()), (120, 100));
    let rest = Query {
        flow: Some(flow),
        node_offset: 100,
        ..Default::default()
    };
    let rest = list(&pool, &registry, rest).await;
    assert_eq!(rest.flows[0].nodes.len(), 20);
    assert_eq!(rest.flows[0].nodes[0].id, "n100");
    let invalid = Query {
        node_offset: 1,
        ..Default::default()
    };
    assert!(
        updates::list(&pool, &registry, TENANT, invalid)
            .await
            .is_err()
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn object_split_waits_for_every_worker(pool: PgPool) {
    use wormation_app::flows::{require_capabilities, supports_current};
    let current = registry().capabilities();
    let older: Vec<_> = current
        .iter()
        .filter(|key| *key != "core.splitOut@2")
        .cloned()
        .collect();
    let split = |version: u32| {
        definition(json!([
            {"id": "start", "type": "trigger.start"},
            {"id": "split", "type": "core.splitOut", "behaviorVersion": version, "config": {"mode": "object"}}
        ]))
    };
    worker(&pool, &current).await;
    let older = worker(&pool, &older).await;
    assert!(!supports_current(&pool, "core.splitOut").await.unwrap());
    assert!(require_capabilities(&pool, &split(2)).await.is_err());
    require_capabilities(&pool, &split(1)).await.unwrap();
    workers::stop(&pool, older).await.unwrap();
    assert!(supports_current(&pool, "core.splitOut").await.unwrap());
    require_capabilities(&pool, &split(2)).await.unwrap();
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn row_exists_filter_waits_for_every_worker(pool: PgPool) {
    use wormation_app::flows::{Patch, apply_for_workers, require_capabilities, supports_current};
    let registry = registry();
    let kinds = [
        ("core.internal_table", 4),
        ("integration.postgres", 3),
        ("integration.mysql", 3),
        ("integration.mariadb", 3),
        ("integration.mssql", 2),
        ("integration.oracle", 2),
    ];
    // The database nodes are registered by the binaries, not in this crate.
    let mut current = registry.capabilities();
    for (kind, version) in &kinds[1..] {
        current.extend((1..=*version).map(|version| format!("{kind}@{version}")));
    }
    let older: Vec<_> = current
        .iter()
        .filter(|key| {
            !kinds
                .iter()
                .any(|(kind, version)| **key == format!("{kind}@{version}"))
        })
        .cloned()
        .collect();
    assert_eq!(current.len() - older.len(), kinds.len());
    worker(&pool, &current).await;
    let older = worker(&pool, &older).await;
    let inserted = async |kind: &str| {
        let mut draft = definition(json!([{"id": "start", "type": "trigger.start"}]));
        let add: Patch =
            serde_json::from_value(json!({"op": "add_node", "type": kind, "id": "check"})).unwrap();
        apply_for_workers(&pool, &registry, &mut "Flow".into(), &mut draft, vec![add])
            .await
            .unwrap();
        draft.node("check").unwrap().behavior_version
    };
    let node = |kind: &str, version: u32| {
        definition(json!([{"id": "check", "type": kind, "behaviorVersion": version}]))
    };
    for (kind, version) in kinds {
        assert!(!supports_current(&pool, kind).await.unwrap(), "{kind}");
        let latest = require_capabilities(&pool, &node(kind, version)).await;
        assert!(latest.is_err(), "{kind}");
        require_capabilities(&pool, &node(kind, version - 1))
            .await
            .unwrap();
    }
    assert_eq!(inserted("core.internal_table").await, Some(3));
    workers::stop(&pool, older).await.unwrap();
    for (kind, version) in kinds {
        require_capabilities(&pool, &node(kind, version))
            .await
            .unwrap();
    }
    assert_eq!(inserted("core.internal_table").await, Some(4));
}
