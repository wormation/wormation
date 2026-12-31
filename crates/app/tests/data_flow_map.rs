use serde_json::json;
use wormation_app::{
    Error,
    data_flow_map::{self as map, Query},
};
use wormation_db::{DEFAULT_TENANT_ID as TENANT, PgPool, Uuid, flows, team, users, versions};
use wormation_engine::FlowDefinition;
use wormation_nodes::Registry;

async fn save(pool: &PgPool, name: &str, def: &FlowDefinition, id: Option<Uuid>) -> Uuid {
    flows::save(
        pool,
        TENANT,
        flows::Save {
            id,
            name,
            definition: def,
            enabled: true,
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

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn published_routes_redact_secrets_and_respect_bypass(pool: PgPool) {
    let registry = Registry::with_builtins(&Default::default());
    let def = serde_json::from_value(json!({
        "nodes":[
            {"id":"start","type":"trigger.start"},
            {"id":"if","type":"core.if","disabled":true},
            {"id":"yes","type":"core.http","config":{"url":"https://shop.test/SECRET?key=SECRET"}},
            {"id":"no","type":"core.http","config":{"url":"https://never.test"}},
            {"id":"dead","type":"core.http","config":{"url":"https://unreachable.test"}},
            {"id":"hook","type":"trigger.webhook","config":{"path":"SECRET"}},
            {"id":"dynamic","type":"core.http","config":{"url":"https://{{SECRET}}"}},
            {"id":"override","type":"core.http","config":{"url":"https://SECRET.test","$expressions":{"url":"{{ $json.SECRET }}"}}},
            {"id":"pinned","type":"core.set","pinData":{"main":[{"token":"SECRET"}]}}
        ],
        "edges":[
            {"from":"start","to":"if"},{"from":"if","from_port":"true","to":"yes"},
            {"from":"if","from_port":"false","to":"no"},{"from":"hook","to":"dynamic"},
            {"from":"dynamic","to":"override"},{"from":"override","to":"pinned"}
        ]
    }))
    .unwrap();
    let id = save(&pool, "Published", &def, None).await;
    save(
        &pool,
        "SECRET draft",
        &wormation_app::flows::default_definition(),
        Some(id),
    )
    .await;
    let query = || Query {
        flow_id: id.to_string(),
        include_routes: true,
        ..Default::default()
    };
    let page = map::get(&pool, &registry, TENANT, query()).await.unwrap();
    let graph = &page.flows[0];
    assert_eq!(graph.name, "Published");
    assert!(page.routes_included);
    assert_eq!(graph.routes.len(), 2);
    assert!(graph.routes.iter().all(|r| r.directed));
    assert!(graph.routes.iter().any(|r| r.from_node_id == "dynamic"
        && r.from_role == "response"
        && r.to_node_id == "override"
        && r.to_role == "request"));
    assert_ne!(graph.version, graph.draft_version);
    assert_eq!(graph.wires.len(), 5);
    assert!(graph.wires.iter().all(|w| w.from_port != "false"));
    assert_eq!(graph.steps.iter().filter(|n| n.trigger).count(), 2);
    assert!(graph.steps.iter().any(|n| n.id == "dead" && !n.reachable));
    assert!(
        graph
            .contacts
            .iter()
            .any(|c| c.system_name == "https://shop.test" && c.role == "request")
    );
    assert!(
        graph
            .contacts
            .iter()
            .any(|c| c.node_id == "dynamic" && !c.status.is_empty())
    );
    assert!(
        graph
            .contacts
            .iter()
            .all(|c| c.node_id != "dead" && c.node_id != "no")
    );
    let serialized = serde_json::to_string(&page).unwrap();
    assert!(!serialized.to_uppercase().contains("SECRET"));
    let hidden = map::get(
        &pool,
        &registry,
        TENANT,
        Query {
            search: "secret".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(hidden.flows.is_empty());
    assert!(matches!(
        map::get(&pool, &registry, Uuid::new_v4(), query()).await,
        Err(Error::NotFound(_))
    ));
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn routes_span_pages_without_crossing_hidden_systems(pool: PgPool) {
    let registry = Registry::with_builtins(&Default::default());
    let mut nodes = vec![
        json!({"id":"start","type":"trigger.start"}),
        json!({"id":"join","type":"core.merge"}),
        json!({"id":"set","type":"core.set"}),
        json!({"id":"dedup","type":"core.deduplicate"}),
        json!({"id":"branch","type":"core.if"}),
        json!({"id":"end","type":"core.http","config":{"url":"https://visible-end.test"}}),
    ];
    let mut edges = vec![
        json!({"from":"join","to":"branch"}),
        json!({"from":"branch","from_port":"true","to":"set"}),
        json!({"from":"branch","from_port":"false","to":"dedup"}),
        json!({"from":"b0","to":"end"}),
    ];
    for i in 0..15 {
        let a = format!("a{i}");
        let b = format!("b{i}");
        nodes.push(
            json!({"id":a,"type":"core.http","config":{"url":format!("https://visible-{a}.test")}}),
        );
        nodes.push(json!({"id":b,"type":"core.http","config":{"url":format!("https://{b}.test")}}));
        edges.extend([
            json!({"from":"start","to":a}),
            json!({"from":a,"to":"join"}),
            json!({"from":"set","to":b}),
            json!({"from":"dedup","to":b}),
        ]);
    }
    let def = serde_json::from_value(json!({"nodes":nodes, "edges":edges})).unwrap();
    save(&pool, "Fan out", &def, None).await;
    let query = || Query {
        include_routes: true,
        search: "Fan out".into(),
        ..Default::default()
    };
    let mut cursor = String::new();
    let mut pairs = std::collections::HashSet::new();
    let mut key = String::new();
    loop {
        let page = map::get(&pool, &registry, TENANT, Query { cursor, ..query() })
            .await
            .unwrap();
        let row = &page.flows[0];
        assert!(row.wires.is_empty() && row.steps.is_empty());
        assert!(row.contacts.len() + row.routes.len() <= 100);
        if let Some(c) = row.contacts.iter().find(|c| c.node_id == "a0") {
            key.clone_from(&c.system_key);
        }
        for r in &row.routes {
            assert!(pairs.insert((r.from_node_id.clone(), r.to_node_id.clone())));
        }
        cursor = page.next_cursor;
        if cursor.is_empty() {
            break;
        }
        assert!(
            map::get(
                &pool,
                &registry,
                TENANT,
                Query {
                    cursor: cursor.clone(),
                    include_routes: false,
                    ..query()
                }
            )
            .await
            .is_err()
        );
    }
    assert_eq!(pairs.len(), 226);
    let page = map::get(
        &pool,
        &registry,
        TENANT,
        Query {
            system_key: key,
            ..query()
        },
    )
    .await
    .unwrap();
    assert_eq!(page.flows[0].routes.len(), 15);
    assert_eq!(page.flows[0].contacts.len(), 32);
    let page = map::get(
        &pool,
        &registry,
        TENANT,
        Query {
            search: "visible".into(),
            ..query()
        },
    )
    .await
    .unwrap();
    assert!(page.flows[0].routes.is_empty());
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn bounded_search_and_graph_continuations(pool: PgPool) {
    let registry = Registry::with_builtins(&Default::default());
    let mut ids = Vec::new();
    for i in 0..13 {
        let name = format!("Fixture {i}.");
        ids.push((
            save(
                &pool,
                &name,
                &wormation_app::flows::default_definition(),
                None,
            )
            .await,
            name,
        ));
    }
    ids.sort();
    let query = || Query {
        search: ids[12].1.clone(),
        limit: 12,
        ..Default::default()
    };
    let first = map::get(&pool, &registry, TENANT, query()).await.unwrap();
    assert!(first.flows.is_empty() && !first.next_cursor.is_empty());
    let second = map::get(
        &pool,
        &registry,
        TENANT,
        Query {
            cursor: first.next_cursor.clone(),
            ..query()
        },
    )
    .await
    .unwrap();
    assert_eq!(second.flows[0].id, ids[12].0.to_string());
    assert!(
        map::get(
            &pool,
            &registry,
            TENANT,
            Query {
                cursor: first.next_cursor,
                active_only: true,
                ..query()
            }
        )
        .await
        .is_err()
    );

    let mut nodes = vec![json!({"id":"0","type":"trigger.start"})];
    let mut edges = Vec::new();
    for i in 1..=105 {
        nodes.push(json!({"id":i.to_string(),"type":"core.noop"}));
        edges.push(json!({"from":(i-1).to_string(),"to":i.to_string()}));
    }
    let def = serde_json::from_value(json!({"nodes":nodes, "edges":edges})).unwrap();
    let id = save(&pool, "Long", &def, None).await;
    let mut cursor = String::new();
    let mut total = (0, 0);
    loop {
        let page = map::get(
            &pool,
            &registry,
            TENANT,
            Query {
                flow_id: id.to_string(),
                cursor,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let row = &page.flows[0];
        assert!(row.steps.len() + row.wires.len() <= 100);
        total.0 += row.steps.len();
        total.1 += row.wires.len();
        cursor = page.next_cursor;
        if cursor.is_empty() {
            break;
        }
    }
    assert_eq!(total, (106, 105));

    let request = || Query {
        flow_id: id.to_string(),
        ..Default::default()
    };
    let before = map::get(&pool, &registry, TENANT, request()).await.unwrap();
    save(
        &pool,
        "Short",
        &wormation_app::flows::default_definition(),
        Some(id),
    )
    .await;
    let published = versions::publish(
        &pool,
        TENANT,
        versions::Publish {
            flow: id,
            draft_version: 2,
            published_version: Some(1),
            actor: None,
            registrations: &[],
            credentials: &[],
            table_authority: Default::default(),
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert!(matches!(
        map::get(
            &pool,
            &registry,
            TENANT,
            Query {
                cursor: before.next_cursor,
                ..request()
            }
        )
        .await,
        Err(Error::Conflict(_))
    ));
    versions::set_active(&pool, &published, None, false, &[])
        .await
        .unwrap()
        .unwrap();
    assert!(
        !map::get(&pool, &registry, TENANT, request())
            .await
            .unwrap()
            .flows[0]
            .active
    );
    assert!(
        map::get(
            &pool,
            &registry,
            TENANT,
            Query {
                active_only: true,
                ..request()
            }
        )
        .await
        .is_err()
    );
    wormation_app::workflow_archive::set_archived(&pool, TENANT, id, None, true)
        .await
        .unwrap();
    assert!(matches!(
        map::get(&pool, &registry, TENANT, request()).await,
        Err(Error::NotFound(_))
    ));
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn identical_origins_and_names_stay_in_their_tenant(pool: PgPool) {
    let registry = Registry::with_builtins(&Default::default());
    let owner = users::create(&pool, TENANT, "owner@example.test", "Owner", "fixture")
        .await
        .unwrap()
        .id;
    let other = team::create_tenant(&pool, owner, "map-other", "Other")
        .await
        .unwrap()
        .unwrap();
    let auth = Uuid::new_v4();
    let def = serde_json::from_value(json!({
        "nodes":[{"id":"start","type":"trigger.start"},
            {"id":"call","type":"core.http","config":{"url":"https://shop.test/one","authMode":"credential","credential":auth}},
            {"id":"second","type":"core.http","config":{"url":"https://shop.test/two","authMode":"credential","credential":auth}},
            {"id":"other","type":"core.http","config":{"url":"https://other.test","authMode":"credential","credential":auth}}],
        "edges":[{"from":"start","to":"call"},{"from":"call","to":"second"},{"from":"second","to":"other"}]
    })).unwrap();
    let id = save(&pool, "Orders", &def, None).await;
    flows::save(
        &pool,
        other,
        flows::Save {
            id: None,
            name: "Orders",
            definition: &def,
            enabled: true,
            settings: None,
            credentials: &[],
            registrations: &[],
        },
    )
    .await
    .unwrap()
    .unwrap();
    let first = map::get(
        &pool,
        &registry,
        TENANT,
        Query {
            include_connections: true,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(
        !serde_json::to_string(&first)
            .unwrap()
            .contains(&auth.to_string())
    );
    let contacts = &first.flows[0].contacts;
    assert_eq!(contacts[0].system_key, contacts[2].system_key);
    assert_ne!(contacts[0].system_key, contacts[4].system_key);
    let focus = || Query {
        system_key: contacts[0].system_key.clone(),
        ..Default::default()
    };
    assert_eq!(
        map::get(&pool, &registry, TENANT, focus())
            .await
            .unwrap()
            .flows[0]
            .contacts
            .len(),
        4
    );
    assert!(
        map::get(&pool, &registry, other, focus())
            .await
            .unwrap()
            .flows
            .is_empty()
    );
    assert!(matches!(
        map::get(
            &pool,
            &registry,
            other,
            Query {
                flow_id: id.to_string(),
                ..Default::default()
            }
        )
        .await,
        Err(Error::NotFound(_))
    ));
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn development_exports_follow_the_host_gate_and_survive_unlink(pool: PgPool) {
    use wormation_db::{plugins, plugins_dev as dev};
    let registry = Registry::with_builtins(&Default::default());
    let kind = "devlink.shop.orders.get";
    let build = dev::Build {
        upload: plugins::Upload {
            package: "shop",
            version: "dev",
            digest: &[1; 32],
            kinds: &[kind.to_string()],
            hosts: &[],
            tenant_hosts: false,
            hosts_from_credentials: false,
            credential: false,
            component: b"invalid",
            icon: "",
            icons: json!({}),
            recipes: Default::default(),
        },
        manifest: json!({"id":"shop","hosts":[]}),
        root: "/private",
        path: "/private/shop",
        component_path: "private.wasm",
        extra_hosts: &[],
        actor: None,
        policy: None,
        callback_triggers: Default::default(),
        lookups: json!({}),
    };
    dev::configure(&pool, true).await.unwrap();
    assert!(dev::publish(&pool, TENANT, build, None).await.unwrap());
    let def = serde_json::from_value(json!({
        "nodes":[{"id":"start","type":"trigger.start"},{"id":"read","type":kind},
            {"id":"unused","type":kind},{"id":"off","type":kind,"disabled":true}],
        "edges":[{"from":"start","to":"read"},{"from":"read","to":"off"}]
    }))
    .unwrap();
    let id = save(&pool, "Shop", &def, None).await;
    for status in ["available", "disabled", "missing"] {
        if status == "disabled" {
            dev::configure(&pool, false).await.unwrap();
        } else if status == "missing" {
            assert!(dev::unlink(&pool, TENANT, "shop").await.unwrap());
        }
        let page = map::get(
            &pool,
            &registry,
            TENANT,
            Query {
                flow_id: id.to_string(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let graph = &page.flows[0];
        assert_eq!(graph.contacts.len(), 1);
        assert_eq!(graph.contacts[0].node_id, "read");
        assert!(!graph.steps[2].reachable && graph.steps[3].disabled);
        for step in &graph.steps[1..] {
            let plugin = step.plugin.as_ref().unwrap();
            assert_eq!(plugin.source, "development");
            assert_eq!(plugin.status, status);
            assert_eq!(plugin.package, "shop");
            assert_eq!(plugin.export_name, "orders.get");
            assert!(plugin.version.is_empty());
        }
        assert!(!serde_json::to_string(graph).unwrap().contains("private"));
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn installed_callback_and_action_are_read_from_metadata_only(pool: PgPool) {
    use wormation_credentials::{Address, OpenKey, SecretFields};
    use wormation_db::credentials;
    let registry = Registry::with_builtins(&Default::default());
    let kind = |name| format!("tenantpkg.shop.{name}@1.0.0:{}", "ab".repeat(32));
    let event = kind("events");
    let action = kind("action");
    // An invalid WASM byte catches accidental guest loading during inspection.
    sqlx::query(
        "INSERT INTO plugin_versions
        (tenant_id,package,version,digest,kinds,requested_hosts,enabled,component,callback_triggers,
         approved_hosts,credential_recipes,approved_types)
        VALUES ($1,'shop','1.0.0',$2,$3,ARRAY['private.invalid'],true,$4,$5,
                ARRAY['private.invalid'],$6,ARRAY['plugin:shop'])",
    )
    .bind(TENANT)
    .bind(vec![0xab_u8; 32])
    .bind([&event, &action].as_slice())
    .bind(vec![1_u8])
    .bind(json!({(event.clone()):{"path":"private"}}))
    .bind(json!({"plugin:shop":{
        "definition":{"id":"token","label":"Shop token","fields":[{"name":"token","label":"Token","secret":true}],
            "auth":{"kind":"bearer","token":"token"}},
        "bindings":[{"type":"token","kinds":["action"]}]
    }}))
    .execute(&pool)
    .await
    .unwrap();
    let owner = users::create(&pool, TENANT, "owner@example.test", "Owner", "fixture")
        .await
        .unwrap()
        .id;
    let address = Address {
        tenant: TENANT,
        credential: Uuid::new_v4(),
    };
    let key = OpenKey::generate().public();
    let sealed = key
        .seal_fields(
            address,
            &SecretFields::from_strings([("token".into(), "private".into())].into()),
        )
        .unwrap();
    credentials::create(
        &pool,
        credentials::Create {
            address,
            owner,
            name: "Warehouse",
            kind: "plugin:shop",
            key_id: &key.id(),
            sealed_fields: &sealed,
            public_meta: &[("origin".into(), "https://private.invalid".into())].into(),
            inbound_verifier: None,
        },
    )
    .await
    .unwrap();
    let def = serde_json::from_value(json!({
        "nodes":[{"id":"event","type":event,"config":{"credential":address.credential}},
            {"id":"act","type":action,"config":{"operation":"insert","credential":address.credential}}],
        "edges":[{"from":"event","to":"act"}]
    })).unwrap();
    let id = save(&pool, "Shop", &def, None).await;
    let page = map::get(
        &pool,
        &registry,
        TENANT,
        Query {
            flow_id: id.to_string(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let graph = &page.flows[0];
    assert_eq!(graph.wires.len(), 1);
    assert_eq!(graph.contacts[0].role, "event");
    assert_eq!(graph.contacts[1].role, "unknown");
    assert!(graph.warning.is_empty());
    assert!(!serde_json::to_string(graph).unwrap().contains("private"));
    let plugin = graph.steps[1].plugin.as_ref().unwrap();
    assert_eq!(plugin.package, "shop");
    assert_eq!(plugin.version, "1.0.0");
    assert_eq!(plugin.export_name, "action");
    assert_eq!(plugin.status, "available");
    let visible = map::get(
        &pool,
        &registry,
        TENANT,
        Query {
            flow_id: id.to_string(),
            include_connections: true,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(
        !visible.flows[0].contacts[0]
            .system_name
            .contains("Warehouse")
    );
    assert!(
        visible.flows[0].contacts[1]
            .system_name
            .contains("Warehouse")
    );
    assert!(!serde_json::to_string(graph).unwrap().contains("Warehouse"));
    let raw = serde_json::to_string(&visible).unwrap();
    assert!(!raw.contains(&address.credential.to_string()) && !raw.contains("private"));
    assert!(
        !serde_json::to_string(graph)
            .unwrap()
            .contains(&"ab".repeat(32))
    );
    save(
        &pool,
        "Other",
        &wormation_app::flows::default_definition(),
        None,
    )
    .await;
    for (search, count) in [("", 2), ("shop", 2), ("ACTION", 1)] {
        let page = map::get(
            &pool,
            &registry,
            TENANT,
            Query {
                plugins_only: true,
                search: search.into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(page.flows.len(), 1);
        assert_eq!(page.flows[0].contacts.len(), count);
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn dynamic_dependencies_stop_at_each_published_boundary(pool: PgPool) {
    let registry = Registry::with_builtins(&Default::default());
    let child =
        serde_json::from_value(json!({"nodes":[{"id":"start","type":"trigger.subflow"}]})).unwrap();
    let id = save(&pool, "Child", &child, None).await;
    let missing = Uuid::new_v4();
    let caller = serde_json::from_value(json!({
        "nodes":[{"id":"start","type":"trigger.start"},
            {"id":"call","type":"core.executeFlow","config":{"mode":"dynamic","selector":"{{ $json.private }}",
              "targets":[{"name":"live","value":id},{"name":"lost","value":missing}]}},
            {"id":"off","type":"core.executeFlow","disabled":true,"config":{"flowId":id}}],
        "edges":[{"from":"start","to":"call"},{"from":"call","to":"off"}]
    })).unwrap();
    let parent = save(&pool, "Caller", &caller, None).await;
    let page = map::get(
        &pool,
        &registry,
        TENANT,
        Query {
            flow_id: parent.to_string(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let graph = &page.flows[0];
    assert_eq!(graph.steps.len(), 3);
    assert_eq!(graph.wires.len(), 2);
    assert_eq!(graph.contacts.len(), 2);
    assert!(
        graph.contacts.iter().all(|c| c.role == "dependency"
            && c.operation == "Possible call"
            && c.node_id == "call")
    );
    assert!(
        graph
            .contacts
            .iter()
            .any(|c| c.system_name == "Child" && c.target_flow_id == id.to_string())
    );
    assert!(
        graph
            .contacts
            .iter()
            .any(|c| c.status == "Missing" && c.target_flow_id.is_empty())
    );
    let raw = serde_json::to_string(graph).unwrap();
    assert!(!raw.contains(&missing.to_string()) && !raw.contains("private"));

    // Closing a cycle must not recursively pull the caller into the child's graph.
    let back = serde_json::from_value(json!({
        "nodes":[{"id":"start","type":"trigger.subflow"},
            {"id":"back","type":"core.executeFlow","config":{"flowId":parent}}],
        "edges":[{"from":"start","to":"back"}]
    }))
    .unwrap();
    save(&pool, "Child", &back, Some(id)).await;
    versions::publish(
        &pool,
        TENANT,
        versions::Publish {
            flow: id,
            draft_version: 2,
            published_version: Some(1),
            actor: None,
            registrations: &[],
            credentials: &[],
            table_authority: Default::default(),
        },
    )
    .await
    .unwrap()
    .unwrap();
    let page = map::get(
        &pool,
        &registry,
        TENANT,
        Query {
            flow_id: id.to_string(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let graph = &page.flows[0];
    assert_eq!(graph.steps.len(), 2);
    assert_eq!(graph.contacts.len(), 1);
    assert_eq!(graph.contacts[0].target_flow_id, parent.to_string());
    assert_eq!(graph.contacts[0].status, "Missing trigger");
}
