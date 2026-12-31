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
    // The endpoint is public connection data. The callback path and token are not.
    assert_eq!(
        visible.flows[0].contacts[1].endpoint,
        "https://private.invalid"
    );
    let rest = raw.replace("https://private.invalid", "");
    assert!(!rest.contains(&address.credential.to_string()) && !rest.contains("private"));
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

async fn credential(
    pool: &PgPool,
    tenant: Uuid,
    name: &str,
    kind: &str,
    public: serde_json::Value,
) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO credentials (id,tenant_id,name,type,sealed_fields,key_id,public_meta)
         VALUES ($1,$2,$3,$4,'{}','fixture',$5)",
    )
    .bind(id)
    .bind(tenant)
    .bind(name)
    .bind(kind)
    .bind(public)
    .execute(pool)
    .await
    .unwrap();
    id
}

/// One flow with every node reachable from a manual start.
async fn publish(pool: &PgPool, name: &str, nodes: serde_json::Value) {
    let mut list = vec![json!({"id":"start","type":"trigger.start"})];
    let mut edges = Vec::new();
    for node in nodes.as_array().unwrap() {
        edges.push(json!({"from":"start","to":node["id"]}));
        list.push(node.clone());
    }
    let def = serde_json::from_value(json!({"nodes":list,"edges":edges})).unwrap();
    save(pool, name, &def, None).await;
}

struct Seen(map::Page);

impl Seen {
    async fn load(pool: &PgPool, query: Query) -> Self {
        let mut registry = Registry::with_builtins(&Default::default());
        wormation_integrations::register(
            &mut registry,
            pool.clone(),
            wormation_integrations::SshCommands::default(),
            &Default::default(),
        );
        Self(map::get(pool, &registry, TENANT, query).await.unwrap())
    }

    fn at(&self, flow: &str, node: &str) -> &map::Contact {
        self.0
            .flows
            .iter()
            .find(|f| f.name == flow)
            .and_then(|f| f.contacts.iter().find(|c| c.node_id == node))
            .unwrap_or_else(|| panic!("{flow}.{node}"))
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn flows_share_a_system_by_its_endpoint_and_name_the_resource(pool: PgPool) {
    let pg = |host: &str, port: &str, database: &str| json!({"host":host,"port":port,"database":database,"username":"SECRET-user"});
    let first = credential(
        &pool,
        TENANT,
        "Warehouse",
        "postgres",
        pg("DB.test", "", "shop"),
    )
    .await;
    let second = credential(
        &pool,
        TENANT,
        "Reports",
        "postgres",
        pg("db.test.", "5432", "shop"),
    )
    .await;
    let archive = credential(
        &pool,
        TENANT,
        "Archive",
        "postgres",
        pg("db.test", "", "old"),
    )
    .await;
    let mysql = credential(&pool, TENANT, "Store", "mysql", pg("db.test", "", "shop")).await;
    let table = Uuid::new_v4();
    sqlx::query("INSERT INTO internal_tables (tenant_id,id,name) VALUES ($1,$2,'Price list')")
        .bind(TENANT)
        .bind(table)
        .execute(&pool)
        .await
        .unwrap();
    let node = |id: &str, kind: &str, config| json!({"id":id,"type":kind,"config":config});
    publish(&pool, "Import", json!([
        node("orders", "integration.postgres", json!({"credential":first,"operation":"insert","namespace":"public","relation":"orders"})),
        node("old", "integration.postgres", json!({"credential":archive,"operation":"insert","namespace":"public","relation":"orders"})),
        node("my", "integration.mysql", json!({"credential":mysql,"operation":"select","relation":"items"})),
        node("prices", "core.internal_table", json!({"tableId":table,"operation":"upsert"})),
        node("vectors", "ai.vectorStore", json!({"collection":"manuals","operation":"upsert"})),
    ])).await;
    publish(&pool, "Export", json!([
        node("orders", "integration.postgres", json!({"credential":second,"operation":"select","table":"public.orders"})),
        node("customers", "integration.postgres", json!({"credential":first,"operation":"select","namespace":"public","relation":"customers"})),
        node("sql", "integration.postgres", json!({"credential":first,"operation":"query","sql":"SELECT 'SECRET-sql'"})),
        node("dynamic", "integration.postgres", json!({"credential":first,"operation":"select","relation":"{{ $json.SECRET }}"})),
        node("chosen", "integration.postgres", json!({"credential":first,"operation":"select","relation":"orders","$expressions":{"credential":"{{ $json.SECRET }}"}})),
        node("maria", "integration.mariadb", json!({"credential":mysql,"operation":"select","relation":"items"})),
        node("prices", "core.internal_table", json!({"tableId":table})),
        node("vectors", "ai.vectorStore", json!({"collection":"manuals"})),
    ])).await;

    let seen = Seen::load(
        &pool,
        Query {
            include_connections: true,
            table_names: true,
            ..Default::default()
        },
    )
    .await;
    let orders = seen.at("Import", "orders");
    for id in ["orders", "customers", "sql", "dynamic"] {
        assert_eq!(seen.at("Export", id).system_key, orders.system_key, "{id}");
    }
    assert_eq!(orders.basis, "endpoint");
    assert_eq!(orders.endpoint, "db.test:5432/shop");
    assert_ne!(seen.at("Import", "old").system_key, orders.system_key);
    assert_ne!(seen.at("Import", "my").system_key, orders.system_key);
    assert_eq!(
        seen.at("Import", "my").system_key,
        seen.at("Export", "maria").system_key
    );
    // Two logins, one database: both stay visible.
    assert_ne!(
        seen.at("Export", "orders").connection_key,
        orders.connection_key
    );
    assert_eq!(seen.at("Export", "orders").connection_name, "Reports");
    assert_eq!(
        seen.at("Export", "orders").resource_key,
        orders.resource_key
    );
    assert_eq!(orders.resource_name, "public.orders");
    assert_ne!(
        seen.at("Export", "customers").resource_key,
        orders.resource_key
    );
    assert_ne!(seen.at("Import", "old").resource_key, orders.resource_key);
    for (id, note) in [
        ("sql", "SQL query · table not known"),
        ("dynamic", "Set at run time"),
    ] {
        assert!(seen.at("Export", id).resource_key.is_empty());
        assert_eq!(seen.at("Export", id).resource_name, note);
    }
    assert_eq!(seen.at("Export", "chosen").basis, "unresolved");
    assert_eq!(
        seen.at("Import", "prices").system_key,
        seen.at("Export", "prices").system_key
    );
    assert_eq!(
        seen.at("Import", "prices").system_name,
        "Internal Table · Price list"
    );
    assert_eq!(
        (
            seen.at("Import", "prices").role,
            seen.at("Export", "prices").role
        ),
        ("write", "read")
    );
    assert_eq!(
        seen.at("Import", "vectors").system_key,
        seen.at("Export", "vectors").system_key
    );
    let raw = serde_json::to_string(&seen.0).unwrap();
    assert!(!raw.contains("SECRET"));
    assert!(!raw.contains(&first.to_string()) && !raw.contains(&table.to_string()));

    // Without permissions, internal storage still groups but nothing is named.
    let hidden = Seen::load(&pool, Query::default()).await;
    assert_ne!(
        hidden.at("Import", "orders").system_key,
        hidden.at("Export", "customers").system_key
    );
    assert_eq!(
        hidden.at("Import", "prices").system_key,
        hidden.at("Export", "prices").system_key
    );
    let raw = serde_json::to_string(&hidden.0).unwrap();
    for name in [
        "Warehouse",
        "Reports",
        "Price list",
        "manuals",
        "db.test",
        "public.orders",
        "SECRET",
        "connection_key",
    ] {
        assert!(!raw.contains(name), "{name}");
    }
    for (search, include, flows) in [
        ("reports", true, 1),
        ("public.orders", true, 2),
        ("reports", false, 0),
        ("table not known", true, 0),
    ] {
        let found = Seen::load(
            &pool,
            Query {
                search: search.into(),
                include_connections: include,
                ..Default::default()
            },
        )
        .await;
        assert_eq!(found.0.flows.len(), flows, "{search}");
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn origins_group_across_node_types_and_agent_tools_stay_out_of_routes(pool: PgPool) {
    let token = credential(
        &pool,
        TENANT,
        "Shop token",
        "httpBearer",
        json!({"origin":"https://shop.test"}),
    )
    .await;
    let mcp = credential(
        &pool,
        TENANT,
        "Catalog",
        "mcpServer",
        json!({"baseUrl":"https://mcp.test/SECRET/one"}),
    )
    .await;
    let twin = credential(
        &pool,
        TENANT,
        "Catalog two",
        "mcpServer",
        json!({"baseUrl":"https://mcp.test/SECRET/two"}),
    )
    .await;
    let ai = credential(&pool, TENANT, "Models", "opperApi", json!({"model":"m"})).await;
    let node = |id: &str, kind: &str, config| json!({"id":id,"type":kind,"config":config});
    let dynamic = json!({"url":"https://{{ $json.host }}/x"});
    let signed =
        json!({"url":"https://{{ $json.host }}/x","authMode":"credential","credential":token});
    publish(
        &pool,
        "One",
        json!([
            node(
                "rest",
                "core.http",
                json!({"url":"https://shop.test/SECRET"})
            ),
            node(
                "graph",
                "integration.graphql",
                json!({"url":"https://SHOP.test/graphql","query":"{SECRET}"})
            ),
            node("signed", "core.http", signed.clone()),
            node("open", "core.http", dynamic.clone()),
            node(
                "wrong",
                "core.http",
                json!({"url":"https://other.test","authMode":"credential","credential":token})
            ),
            node(
                "agent",
                "ai.agent",
                json!({"credential":ai,"prompt":"SECRET","tools":[
            {"kind":"mcp","name":"find","credential":mcp,"remoteTool":"find"},
            {"kind":"mcp","name":"get","credential":mcp,"remoteTool":"get"},
            {"kind":"http","name":"stock","url":"https://shop.test/stock"}]})
            ),
        ]),
    )
    .await;
    publish(
        &pool,
        "Two",
        json!([
            node("signed", "core.http", signed),
            node("open", "core.http", dynamic),
            node("tool", "integration.mcpTool", json!({"credential":mcp})),
            node("twin", "integration.mcpTool", json!({"credential":twin})),
            node("chat", "ai.chat", json!({"credential":ai})),
        ]),
    )
    .await;
    let seen = Seen::load(
        &pool,
        Query {
            include_connections: true,
            include_routes: true,
            ..Default::default()
        },
    )
    .await;
    let shop = &seen.at("One", "rest").system_key;
    for (flow, id) in [("One", "graph"), ("One", "signed"), ("Two", "signed")] {
        assert_eq!(&seen.at(flow, id).system_key, shop, "{flow}.{id}");
    }
    assert_eq!(seen.at("Two", "signed").connection_name, "Shop token");
    assert_ne!(
        seen.at("One", "open").system_key,
        seen.at("Two", "open").system_key
    );
    assert_eq!(seen.at("One", "wrong").endpoint, "https://other.test");
    assert_eq!(
        seen.at("One", "wrong").status,
        "Credential does not allow this origin"
    );
    assert_eq!(
        seen.at("One", "agent").system_key,
        seen.at("Two", "chat").system_key
    );
    assert_eq!(seen.at("One", "agent").category, "ai");
    let one = seen.0.flows.iter().find(|f| f.name == "One").unwrap();
    let tools: Vec<_> = one.contacts.iter().filter(|c| c.role == "tool").collect();
    assert_eq!(tools.len(), 2);
    assert_eq!(tools[0].system_key, seen.at("Two", "tool").system_key);
    assert_ne!(tools[0].system_key, seen.at("Two", "twin").system_key);
    assert_eq!(&tools[1].system_key, shop);
    assert!(
        seen.0
            .flows
            .iter()
            .flat_map(|f| &f.routes)
            .all(|r| r.from_role != "tool" && r.to_role != "tool")
    );
    let raw = serde_json::to_string(&seen.0).unwrap();
    assert!(!raw.contains("SECRET"));
    let focus = Seen::load(
        &pool,
        Query {
            include_connections: true,
            include_routes: true,
            system_key: tools[0].system_key.clone(),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(focus.0.flows.len(), 2);
    assert_eq!(focus.at("One", "agent").role, "tool");
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn a_fixed_origin_plugin_groups_by_account_and_service(pool: PgPool) {
    let mut kinds = Vec::new();
    for (package, byte) in [("sheets", 1_u8), ("calendar", 2)] {
        let kind = format!("tenantpkg.{package}.run@1.0.0:{}", hex::encode([byte; 32]));
        sqlx::query(
            "INSERT INTO plugin_versions
            (tenant_id,package,version,digest,kinds,requested_hosts,enabled,component,
             approved_hosts,credential_recipes,approved_types)
            VALUES ($1,$2,'1.0.0',$3,$4,ARRAY['api.test'],true,$5,ARRAY['api.test'],$6,ARRAY['plugin:google'])",
        )
        .bind(TENANT)
        .bind(package)
        .bind(vec![byte; 32])
        .bind([&kind].as_slice())
        .bind(vec![1_u8])
        .bind(json!({"plugin:google":{"definition":{"origin":"https://api.test","auth":{"kind":"bearer","token":"token"}},
            "bindings":[{"type":"google","kinds":["run"]}]}}))
        .execute(&pool)
        .await
        .unwrap();
        kinds.push(kind);
    }
    let mut accounts = Vec::new();
    for name in ["Office", "Private"] {
        let id = credential(&pool, TENANT, name, "plugin:google", json!({})).await;
        for package in ["sheets", "calendar"] {
            sqlx::query("INSERT INTO plugin_credential_links (tenant_id,credential_id,installation,recipe)
                 SELECT tenant_id,$2,installation,'plugin:google' FROM plugin_versions WHERE tenant_id=$1 AND package=$3")
                .bind(TENANT).bind(id).bind(package).execute(&pool).await.unwrap();
        }
        accounts.push(id);
    }
    let node = |id: &str, kind: &str, account: Uuid| json!({"id":id,"type":kind,"config":{"credential":account}});
    publish(
        &pool,
        "One",
        json!([
            node("sheet", &kinds[0], accounts[0]),
            node("day", &kinds[1], accounts[0])
        ]),
    )
    .await;
    publish(
        &pool,
        "Two",
        json!([
            node("sheet", &kinds[0], accounts[0]),
            node("other", &kinds[0], accounts[1])
        ]),
    )
    .await;
    let seen = Seen::load(
        &pool,
        Query {
            include_connections: true,
            ..Default::default()
        },
    )
    .await;
    let sheet = seen.at("One", "sheet");
    assert_eq!(
        (sheet.basis, sheet.endpoint.as_str()),
        ("account", "https://api.test")
    );
    assert_eq!(sheet.system_key, seen.at("Two", "sheet").system_key);
    assert_ne!(sheet.system_key, seen.at("Two", "other").system_key);
    assert_ne!(sheet.system_key, seen.at("One", "day").system_key);
    assert_eq!(sheet.connection_key, seen.at("One", "day").connection_key);
}
