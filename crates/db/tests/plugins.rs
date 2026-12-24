use wormation_db::{DEFAULT_TENANT_ID, PgPool, Uuid, plugins};

#[sqlx::test(migrations = false)]
#[ignore = "needs Postgres (just test-db)"]
async fn marketplace_upgrade_keeps_search_only(pool: PgPool) {
    use wormation_db::{MIGRATOR, marketplace::github};
    MIGRATOR.run_to(20261220193623, &pool).await.unwrap();
    let tenant = DEFAULT_TENANT_ID;
    let actor: Uuid = sqlx::query_scalar(
        "INSERT INTO users(tenant_id,email,password_hash) VALUES($1,'admin@test.invalid','unused') RETURNING id",
    ).bind(tenant).fetch_one(&pool).await.unwrap();
    let credential = |kind: &'static str, root: &'static str| {
        sqlx::query_scalar::<_, Uuid>(
            "INSERT INTO credentials (id,tenant_id,name,type,sealed_fields,key_id,public_meta)
             VALUES(gen_random_uuid(),$1,$2||$3,$2,'{}','test',jsonb_build_object('baseUrl',$3::text)) RETURNING id",
        ).bind(tenant).bind(kind).bind(root).fetch_one(&pool)
    };
    let search = credential("githubApi", "https://api.github.com")
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO github_search_settings(tenant_id,credential_id,revision) VALUES($1,$2,7)",
    )
    .bind(tenant)
    .bind(search)
    .execute(&pool)
    .await
    .unwrap();
    MIGRATOR.run(&pool).await.unwrap();
    assert_eq!(
        github::binding(&pool, tenant).await.unwrap(),
        (Some(search), 7)
    );
    assert_eq!(github::releases(&pool, tenant).await.unwrap(), (None, 0));
    for rejected in [
        credential("githubApi", "https://example.test")
            .await
            .unwrap(),
        credential("httpBasic", "https://api.github.com")
            .await
            .unwrap(),
    ] {
        assert_eq!(
            github::bind_releases(&pool, tenant, actor, Some(rejected), 0)
                .await
                .unwrap(),
            None
        );
    }
    assert_eq!(
        github::bind_releases(&pool, tenant, actor, Some(search), 0)
            .await
            .unwrap(),
        Some(1)
    );
    assert_eq!(
        github::bind(&pool, tenant, actor, None, 6).await.unwrap(),
        None
    );
    assert_eq!(
        github::bind(&pool, tenant, actor, None, 7).await.unwrap(),
        Some(8)
    );
    assert_eq!(
        github::releases(&pool, tenant).await.unwrap(),
        (Some(search), 1)
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn network_access_is_tenant_owned_without_any_installations(pool: PgPool) {
    use wormation_db::plugin_network::{self as network, Change, Rule};
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO tenants (slug,name) VALUES ('network-other','Other') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let tenant = DEFAULT_TENANT_ID;
    let actor: Uuid = sqlx::query_scalar(
        "INSERT INTO users(tenant_id,email,password_hash) VALUES($1,'network@test.invalid','unused') RETURNING id",
    ).bind(tenant).fetch_one(&pool).await.unwrap();
    let mut rule = Rule {
        cidr: "192.168.110.0/24".into(),
        description: "Internal services".into(),
        enabled: true,
        revision: Uuid::nil(),
    };
    assert!(network::enabled(&pool, tenant).await.unwrap().is_empty());
    let Change::Saved(created) = network::change(&pool, tenant, actor, None, Some(&rule))
        .await
        .unwrap()
    else {
        panic!("create failed")
    };
    assert_eq!(
        network::enabled(&pool, tenant).await.unwrap(),
        [rule.cidr.clone()]
    );
    assert!(network::enabled(&pool, other).await.unwrap().is_empty());
    assert!(matches!(
        network::change(&pool, other, actor, Some(created.revision), None)
            .await
            .unwrap(),
        Change::Conflict
    ));
    assert!(matches!(
        network::change(&pool, tenant, actor, None, Some(&rule))
            .await
            .unwrap(),
        Change::Conflict
    ));
    rule.enabled = false;
    rule.cidr = "192.168.110.26/32".into();
    let Change::Saved(edited) =
        network::change(&pool, tenant, actor, Some(created.revision), Some(&rule))
            .await
            .unwrap()
    else {
        panic!("edit failed")
    };
    assert_eq!(edited.cidr, rule.cidr);
    assert!(network::enabled(&pool, tenant).await.unwrap().is_empty());
    assert!(matches!(
        network::change(&pool, tenant, actor, Some(created.revision), Some(&rule))
            .await
            .unwrap(),
        Change::Conflict
    ));
    assert!(matches!(
        network::change(&pool, tenant, actor, Some(edited.revision), None)
            .await
            .unwrap(),
        Change::Saved(_)
    ));
    assert!(network::list(&pool, tenant).await.unwrap().is_empty());
    let count:i64=sqlx::query_scalar("SELECT count(*) FROM audit_events WHERE tenant_id=$1 AND actor_id=$2 AND action LIKE 'plugin.network.%'")
        .bind(tenant).bind(actor).fetch_one(&pool).await.unwrap();
    assert_eq!(count, 3);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn removal_pages_match_the_locked_check(pool: PgPool) {
    let tenant = DEFAULT_TENANT_ID;
    let install = async |version: &str, secret: bool| {
        let recipe = serde_json::from_value(serde_json::json!({
            "definition":{"id":"token","label":"Token","fields":[{"name":"token","label":"Token","secret":secret}],
                "auth":{"kind":"bearer","token":"token"}},
            "bindings":[{"type":"token","kinds":["shop.api"]}]
        })).unwrap();
        let plugins::UploadResult::Installed(v) = plugins::upload(
            &pool,
            tenant,
            plugins::Upload {
                package: "shop",
                version,
                digest: &[4; 32],
                kinds: &["shop.api".into()],
                hosts: &[],
                tenant_hosts: false,
                hosts_from_credentials: true,
                credential: false,
                component: b"fixture",
                icon: "",
                icons: serde_json::json!({}),
                recipes: [(format!("plugin:shop:{version}"), recipe)].into(),
            },
        )
        .await
        .unwrap() else {
            panic!("installation failed")
        };
        v
    };
    let old = install("1.0.0", true).await;
    let target = install("2.0.0", true).await;
    let incompatible = install("3.0.0", false).await;
    let pin = (old.installation, old.digest.as_slice());
    let page = async |tenant, reuse, pin, after| {
        plugins::removal_credentials(&pool, tenant, "shop", "1.0.0", reuse, pin, after)
            .await
            .unwrap()
    };
    let summary = async |reuse| {
        plugins::inspect_removal(
            &mut pool.acquire().await.unwrap(),
            tenant,
            "shop",
            "1.0.0",
            reuse,
        )
        .await
        .unwrap()
        .unwrap()
    };
    assert!(!summary(true).await.blocked());
    sqlx::query("INSERT INTO credentials (id,tenant_id,name,type,sealed_fields,key_id,public_meta)
        SELECT gen_random_uuid(),$1,'Store '||i,'plugin:shop:1.0.0','{}','test','{\"origin\":\"https://shop.example.com\"}'
        FROM generate_series(1,27) i").bind(tenant).execute(&pool).await.unwrap();
    assert!(
        !plugins::remove(
            &pool,
            tenant,
            "shop",
            "1.0.0",
            Some(old.installation),
            true,
            0
        )
        .await
        .unwrap()
    );
    assert_eq!(summary(true).await.dependent_credentials, 27);
    assert!(page(Uuid::new_v4(), true, pin, None).await.is_none());
    let (first, _) = page(tenant, true, pin, None).await.unwrap();
    assert_eq!(first.len(), 26);
    assert_eq!(first[0].guidance(&target), Some((false, true, false)));
    assert!(first[0].guidance(&incompatible).is_none());
    let cursor = Some(first[24].id);
    let (last, _) = page(tenant, true, pin, cursor).await.unwrap();
    assert_eq!(last.len(), 2);
    assert_eq!(last[0].id, first[25].id);
    assert!(
        page(tenant, true, (Uuid::new_v4(), pin.1), cursor)
            .await
            .is_none()
    );
    sqlx::query(
        "UPDATE plugin_versions SET enabled=true,approved_types=ARRAY['plugin:shop:2.0.0']
        WHERE tenant_id=$1 AND installation=$2",
    )
    .bind(tenant)
    .bind(target.installation)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO plugin_credential_links(tenant_id,credential_id,installation,recipe)
        SELECT tenant_id,id,$2,'plugin:shop:2.0.0' FROM credentials WHERE tenant_id=$1 AND type='plugin:shop:1.0.0'")
        .bind(tenant).bind(target.installation).execute(&pool).await.unwrap();
    assert!(!summary(true).await.blocked());
    assert!(page(tenant, true, pin, None).await.unwrap().0.is_empty());
    assert_eq!(summary(false).await.dependent_credentials, 27);
    assert_eq!(page(tenant, false, pin, None).await.unwrap().0.len(), 26);
    let worker = Uuid::new_v4();
    use wormation_db::workers;
    workers::heartbeat(&pool, worker, "reuse", "test", None, "test", None)
        .await
        .unwrap();
    workers::report_capabilities(&pool, worker, &[workers::PLUGIN_REUSE.into()])
        .await
        .unwrap();
    assert!(
        plugins::remove(
            &pool,
            tenant,
            "shop",
            "1.0.0",
            Some(old.installation),
            true,
            0
        )
        .await
        .unwrap()
    );
    let shared: i64 = sqlx::query_scalar(
        "SELECT count(DISTINCT id) FROM active_plugin_credentials WHERE tenant_id=$1 AND installation=$2",
    ).bind(tenant).bind(target.installation).fetch_one(&pool).await.unwrap();
    assert_eq!(shared, 27);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn provider_dependencies_pin_contract_and_signer(pool: PgPool) {
    use plugins::{Provider, UploadResult};
    let tenant = DEFAULT_TENANT_ID;
    let pin = "accounts@1.0.0#contract";
    let install = async |package: &str, signer: Option<&str>, provider: Provider<'_>| {
        let data_only = matches!(provider, Provider::Contract(_));
        let mut tx = pool.begin().await.unwrap();
        let kinds = [format!("{package}.list")];
        let result = plugins::install(
            &mut tx,
            tenant,
            plugins::Upload {
                package,
                version: "1.0.0",
                digest: &[5; 32],
                kinds: if data_only { &[] } else { &kinds },
                hosts: &[],
                tenant_hosts: false,
                hosts_from_credentials: true,
                credential: false,
                component: if data_only { b"" } else { b"fixture" },
                icon: "",
                icons: serde_json::json!({}),
                recipes: Default::default(),
            },
            &[0; 32],
            None,
            signer,
            provider,
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        result
    };
    let signer = Some("verified");
    assert!(matches!(
        install("accounts", signer, Provider::Contract(pin)).await,
        UploadResult::Installed(_)
    ));
    for (identity, reference) in [
        (None, pin),
        (Some("other"), pin),
        (signer, "accounts@1.0.0#different"),
        (signer, "accounts@2.0.0#contract"),
    ] {
        assert!(matches!(
            install("orders", identity, Provider::Consumer(reference)).await,
            UploadResult::MissingProvider
        ));
    }
    assert!(matches!(
        install("orders", signer, Provider::Consumer(pin)).await,
        UploadResult::Installed(_)
    ));
    assert!(
        !plugins::delete(&pool, tenant, "accounts", "1.0.0")
            .await
            .unwrap()
    );
    assert!(
        plugins::delete(&pool, tenant, "orders", "1.0.0")
            .await
            .unwrap()
    );
    assert!(
        plugins::delete(&pool, tenant, "accounts", "1.0.0")
            .await
            .unwrap()
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn dev_links_have_no_count_limit(pool: PgPool) {
    use wormation_db::plugins_dev as dev;
    for i in 0..12 {
        let package = format!("pkg{i}");
        let kinds = [format!("devlink.{package}.demo.api")];
        let path = format!("/plugins/{package}");
        let linked = dev::publish(
            &pool,
            DEFAULT_TENANT_ID,
            dev::Build {
                callback_triggers: Default::default(),
                upload: plugins::Upload {
                    recipes: Default::default(),
                    package: &package,
                    version: "dev",
                    digest: &[1; 32],
                    kinds: &kinds,
                    hosts: &[],
                    tenant_hosts: false,
                    hosts_from_credentials: false,
                    credential: false,
                    component: b"wasm",
                    icon: "",
                    icons: serde_json::json!({}),
                },
                manifest: serde_json::json!({"id": package, "hosts": []}),
                root: &path,
                path: &path,
                component_path: "plugin.wasm",
                extra_hosts: &[],
                actor: None,
                policy: None,
                revision: None,
            },
            None,
        )
        .await
        .unwrap();
        assert!(linked, "link {i} was refused");
    }
    assert_eq!(dev::list(&pool, DEFAULT_TENANT_ID).await.unwrap().len(), 12);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn dev_links_fence_tenants_stale_builds_and_disabled_workers(pool: PgPool) {
    use wormation_db::plugins_dev as dev;
    let tenant = DEFAULT_TENANT_ID;
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO tenants(slug,name) VALUES ('dev-other','Other') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let kinds = ["devlink.shop.shop.api".to_string()];
    let build = || dev::Build {
        callback_triggers: Default::default(),
        upload: plugins::Upload {
            recipes: Default::default(),
            package: "shop",
            version: "dev",
            digest: &[1; 32],
            kinds: &kinds,
            hosts: &[],
            tenant_hosts: false,
            hosts_from_credentials: false,
            credential: false,
            component: b"wasm",
            icon: "",
            icons: serde_json::json!({}),
        },
        manifest: serde_json::json!({"id":"shop","hosts":[]}),
        root: "/plugins/shop",
        path: "/plugins/shop",
        component_path: "plugin.wasm",
        extra_hosts: &[],
        actor: None,
        policy: None,
        revision: None,
    };
    assert!(dev::publish(&pool, tenant, build(), None).await.unwrap());
    assert!(!dev::publish(&pool, tenant, build(), None).await.unwrap());
    assert!(plugins::list(&pool, tenant).await.unwrap().is_empty());
    assert!(
        dev::runtime_versions(&pool, tenant)
            .await
            .unwrap()
            .is_empty()
    );
    dev::configure(&pool, true).await.unwrap();
    let old = dev::list(&pool, tenant).await.unwrap().remove(0);
    assert!(dev::list(&pool, other).await.unwrap().is_empty());
    assert!(!dev::unlink(&pool, other, "shop").await.unwrap());
    assert!(
        dev::component(&pool, other, old.installation, &old.digest)
            .await
            .unwrap()
            .is_none()
    );
    dev::checked(&pool, tenant, &old, Some("invalid export"), Some(&[2; 32]))
        .await
        .unwrap();
    let failed = dev::list(&pool, tenant).await.unwrap().remove(0);
    assert_eq!(failed.failed_digest, Some(vec![2; 32]));
    assert_eq!(
        dev::runtime_versions(&pool, tenant).await.unwrap()[0].digest,
        old.digest
    );
    assert!(
        !dev::publish(&pool, tenant, build(), Some(&old))
            .await
            .unwrap()
    );
    dev::configure(&pool, false).await.unwrap();
    assert!(
        dev::component(&pool, tenant, old.installation, &old.digest)
            .await
            .unwrap()
            .is_none()
    );
    assert!(dev::unlink(&pool, tenant, "shop").await.unwrap());
    assert!(
        !dev::publish(&pool, tenant, build(), Some(&failed))
            .await
            .unwrap()
    );
    assert!(dev::list(&pool, tenant).await.unwrap().is_empty());
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn upgrade_inventory_is_scoped_to_the_installation_and_pages_exports(pool: PgPool) {
    use wormation_db::flows;
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO tenants(slug, name) VALUES ('another','Another') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    for (tenant, foreign, count) in [
        (DEFAULT_TENANT_ID, other, 101),
        (other, DEFAULT_TENANT_ID, 2),
    ] {
        let mut nodes = Vec::new();
        for (version, byte) in [("1.0.0", 1u8), ("2.0.0", 2)] {
            let digest = [byte; 32];
            let hex = format!("{byte:02x}").repeat(32);
            let kinds = ["lookup", "create"]
                .map(|export| format!("tenantpkg.demo.demo.{export}@{version}:{hex}"));
            plugins::upload(
                &pool,
                tenant,
                plugins::Upload {
                    package: "demo",
                    version,
                    digest: &digest,
                    kinds: &kinds,
                    hosts: &[],
                    recipes: Default::default(),
                    tenant_hosts: false,
                    hosts_from_credentials: false,
                    credential: false,
                    component: b"fixture",
                    icon: "",
                    icons: serde_json::json!({}),
                },
            )
            .await
            .unwrap();
            let size = if byte == 1 { count } else { 1 };
            for i in 0..size {
                nodes.push(serde_json::json!({"id":format!("{byte}-{i:03}"),"type":kinds[i%2],"disabled":true}));
            }
        }
        let definition = serde_json::from_value(serde_json::json!({"nodes":nodes})).unwrap();
        let row = flows::save(
            &pool,
            tenant,
            flows::Save {
                id: None,
                name: "Inventory",
                definition: &definition,
                enabled: false,
                settings: None,
                credentials: &[],
                registrations: &[],
            },
        )
        .await
        .unwrap()
        .unwrap();
        let id = plugins::installation_for_pin(&pool, tenant, "demo", "1.0.0", &"01".repeat(32))
            .await
            .unwrap()
            .unwrap();
        assert!(
            plugins::installation_for_pin(&pool, tenant, "demo", "1.0.0", &"02".repeat(32))
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            plugins::upgrade_flows(&pool, foreign, id, Default::default())
                .await
                .unwrap()
                .is_none()
        );
        let totals = plugins::usage(&pool, tenant).await.unwrap();
        assert_eq!(totals[&id], (count as i64, 1));
        for offset in [0, 100] {
            let page = plugins::upgrade_flows(
                &pool,
                tenant,
                id,
                plugins::UpgradeQuery {
                    flow: Some(row.id),
                    node_offset: offset,
                    ..Default::default()
                },
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!((page.total_nodes, page.total_flows), totals[&id]);
            let placements = &page.flows[0].nodes;
            assert_eq!(
                placements.len(),
                count.saturating_sub(offset as usize).min(100)
            );
            for (i, node) in placements.iter().enumerate() {
                assert_eq!(node.id, format!("1-{:03}", offset as usize + i));
                assert!(node.disabled && node.draft && !node.published);
            }
        }
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn retirement_rechecks_exact_pins_and_preserves_history(pool: PgPool) {
    use wormation_db::flows;
    let tenant = DEFAULT_TENANT_ID;
    let kind = "tenantpkg.demo.demo.node@1.0.0:fixture";
    let other_kind = "tenantpkg.demo.demo.other@1.0.0:fixture";
    plugins::upload(
        &pool,
        tenant,
        plugins::Upload {
            package: "demo",
            version: "1.0.0",
            digest: &[1; 32],
            kinds: &[kind.into(), other_kind.into()],
            hosts: &[],
            recipes: Default::default(),
            tenant_hosts: false,
            hosts_from_credentials: false,
            credential: false,
            component: b"demo",
            icon: "",
            icons: serde_json::json!({}),
        },
    )
    .await
    .unwrap();
    let v = plugins::activate(
        &pool,
        tenant,
        plugins::Activation {
            package: "demo",
            version: "1.0.0",
            enabled: true,
            hosts: &[],
            credential: false,
            approved_types: &[],
        },
    )
    .await
    .unwrap()
    .unwrap();
    let pinned = serde_json::from_value(serde_json::json!({"nodes":[
        {"id":"a","type":kind,"name":"Lookup","disabled":true},{"id":"b","type":other_kind}
    ]}))
    .unwrap();
    let empty = serde_json::from_value(serde_json::json!({"nodes":[]})).unwrap();
    let save = async |id, definition: &wormation_engine::FlowDefinition, enabled| {
        flows::save(
            &pool,
            tenant,
            flows::Save {
                id,
                name: "Plugin usage",
                definition,
                enabled,
                settings: None,
                credentials: &[],
                registrations: &[],
            },
        )
        .await
    };
    let remove = |id, ack| plugins::remove(&pool, tenant, "demo", "1.0.0", Some(id), ack, 0);
    let force = |id, ack, count| plugins::remove(&pool, tenant, "demo", "1.0.0", id, ack, count);
    let row = save(None, &pinned, true).await.unwrap().unwrap();
    let detail = async || {
        plugins::upgrade_flows(
            &pool,
            tenant,
            v.installation,
            plugins::UpgradeQuery {
                flow: Some(row.id),
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .unwrap()
    };
    let page = detail().await;
    assert_eq!(
        (page.total_nodes, page.total_flows, page.published_flows),
        (2, 1, 1)
    );
    let node = &page.flows[0].nodes[0];
    assert!(node.draft && node.published && node.disabled && node.published_disabled);
    assert_eq!(node.name, "Lookup");
    assert_eq!(page.flows[0].nodes[1].source, other_kind);
    assert!(
        plugins::upgrade_flows(&pool, Uuid::new_v4(), v.installation, Default::default())
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        !force(Some(v.installation), true, 2).await.unwrap(),
        "published"
    );
    assert_eq!(
        plugins::usage(&pool, tenant).await.unwrap()[&v.installation],
        (2, 1)
    );
    save(Some(row.id), &empty, false).await.unwrap().unwrap();
    let page = detail().await;
    assert_eq!(page.flows[0].draft_nodes, 0);
    assert!(page.flows[0].nodes.iter().all(|n| !n.draft && n.published));
    assert_eq!(
        plugins::usage(&pool, tenant).await.unwrap()[&v.installation],
        (2, 1)
    );
    assert!(
        !remove(v.installation, true).await.unwrap(),
        "published nodes still pin it"
    );
    sqlx::query("UPDATE flows SET published_version=draft_version WHERE tenant_id=$1 AND id=$2")
        .bind(tenant)
        .bind(row.id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(plugins::usage(&pool, tenant).await.unwrap().is_empty());
    assert!(
        !remove(v.installation, false).await.unwrap(),
        "history requires review"
    );
    assert!(!remove(Uuid::new_v4(), true).await.unwrap(), "stale review");
    // Only the immutable package artifact still references this version.
    let release: Uuid = sqlx::query_scalar(
        "INSERT INTO flow_package_releases
           (tenant_id,name,version,digest,major,minor,patch,summary,artifact,environment,variables)
         VALUES ($1,'demo','1.0.0','fixture',1,0,0,'{}',$2,'default','{}') RETURNING id",
    )
    .bind(tenant)
    .bind(serde_json::json!({"members":[{"definition":pinned}]}).to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(!remove(v.installation, true).await.unwrap());
    sqlx::query("DELETE FROM flow_package_releases WHERE tenant_id=$1 AND id=$2")
        .bind(tenant)
        .bind(release)
        .execute(&pool)
        .await
        .unwrap();
    save(Some(row.id), &pinned, false).await.unwrap().unwrap();
    let mut additional = Vec::new();
    for _ in 0..25 {
        additional.push(save(None, &pinned, false).await.unwrap().unwrap().id);
    }
    let first = plugins::upgrade_flows(
        &pool,
        tenant,
        v.installation,
        plugins::UpgradeQuery {
            search: "pLuGin".into(),
            filter: "draft".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        (first.flows.len(), first.total_flows, first.total_nodes),
        (25, 26, 52)
    );
    assert!(first.flows.iter().all(|f| f.nodes.is_empty()));
    let last = plugins::upgrade_flows(
        &pool,
        tenant,
        v.installation,
        plugins::UpgradeQuery {
            after: first.next,
            ..Default::default()
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(last.flows.len(), 1);
    assert!(last.flows[0].id > first.next.unwrap());
    let filtered = plugins::upgrade_flows(
        &pool,
        tenant,
        v.installation,
        plugins::UpgradeQuery {
            filter: "published".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert!(filtered.flows.is_empty());
    assert_eq!(filtered.total_flows, 26);
    for id in additional {
        save(Some(id), &empty, false).await.unwrap().unwrap();
    }
    assert!(!remove(v.installation, true).await.unwrap());
    assert!(!force(None, true, 2).await.unwrap());
    assert!(!force(Some(v.installation), false, 2).await.unwrap());
    assert!(!force(Some(v.installation), true, 1).await.unwrap());
    assert!(!force(Some(Uuid::new_v4()), true, 2).await.unwrap());
    assert!(force(Some(v.installation), true, 2).await.unwrap());
    assert_eq!(
        sqlx::query_scalar::<_, serde_json::Value>(
            "SELECT definition FROM flows WHERE tenant_id=$1 AND id=$2"
        )
        .bind(tenant)
        .bind(row.id)
        .fetch_one(&pool)
        .await
        .unwrap(),
        serde_json::to_value(&pinned).unwrap()
    );
    assert!(
        save(Some(row.id), &pinned, false).await.is_err(),
        "restore requires reinstall"
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM flow_versions WHERE tenant_id=$1 AND flow_id=$2"
        )
        .bind(tenant)
        .bind(row.id)
        .fetch_one(&pool)
        .await
        .unwrap(),
        3
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn plugin_activation_requires_compatible_live_workers(pool: PgPool) {
    use wormation_db::workers;
    assert!(!workers::supports_plugin_credentials(&pool).await.unwrap());
    for (name, compatible) in [("new", true), ("old", false)] {
        let id = Uuid::new_v4();
        workers::heartbeat(&pool, id, name, "test", None, "", None)
            .await
            .unwrap();
        assert!(!workers::supports_plugin_credentials(&pool).await.unwrap());
        let keys = if compatible {
            vec![workers::PLUGIN_CREDENTIALS.to_owned()]
        } else {
            vec![]
        };
        workers::report_capabilities(&pool, id, &keys)
            .await
            .unwrap();
        assert_eq!(
            workers::supports_plugin_credentials(&pool).await.unwrap(),
            compatible
        );
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn marketplace_instance_revisions_isolate_jobs(pool: PgPool) {
    use serde_json::json;
    use wormation_db::marketplace::*;
    let t: Uuid =
        sqlx::query_scalar("INSERT INTO tenants(slug,name) VALUES('forges','Forges') RETURNING id")
            .fetch_one(&pool)
            .await
            .unwrap();
    let actor:Uuid=sqlx::query_scalar("INSERT INTO users(tenant_id,email,password_hash) VALUES($1,'admin@test.invalid','unused') RETURNING id").bind(t).fetch_one(&pool).await.unwrap();
    sqlx::query("INSERT INTO memberships(tenant_id,user_id,role) VALUES($1,$2,'admin') ON CONFLICT(tenant_id,user_id) DO UPDATE SET role='admin'")
        .bind(t).bind(actor).execute(&pool).await.unwrap();
    for provider in ["forgejo", "gitlab"] {
        for n in 1..=2 {
            let mut item = Instance {
                id: Uuid::nil(),
                provider: provider.into(),
                base_url: format!("https://{provider}{n}.example.org"),
                name: format!("{provider}{n}"),
                revision: 0,
                credential_id: None,
                enabled: true,
            };
            item.id = save_instance(&pool, t, actor, &item)
                .await
                .unwrap()
                .unwrap();
            assert!(
                save_instance(&pool, t, actor, &item)
                    .await
                    .unwrap_err()
                    .is_unique_violation()
            );
            assert!(
                instance(&pool, DEFAULT_TENANT_ID, item.id, 1)
                    .await
                    .unwrap()
                    .is_none()
            );
            let enqueue_job =
                || enqueue(&pool, t, actor, None, Some((item.id, 1)), None, json!({}));
            let id = enqueue_job().await.unwrap().unwrap();
            let c = claim(&pool).await.unwrap().unwrap();
            assert_eq!(c.instance_id, Some(item.id));
            item.revision = 1;
            item.enabled = false;
            let (a, b) = tokio::join!(
                save_instance(&pool, t, actor, &item),
                save_instance(&pool, t, actor, &item)
            );
            assert_ne!(a.unwrap(), b.unwrap());
            assert!(
                !finish(&pool, &c, Some(json!({})), Some(b"bundle"), None)
                    .await
                    .unwrap()
            );
            assert!(job(&pool, t, actor, id).await.unwrap().is_none());
            assert!(enqueue_job().await.unwrap().is_none());
            assert!(!remove_instance(&pool, t, actor, item.id, 1).await.unwrap());
        }
    }
    assert_eq!(instances(&pool, t).await.unwrap().len(), 4);
    assert!(
        instances(&pool, DEFAULT_TENANT_ID)
            .await
            .unwrap()
            .is_empty()
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn marketplace_browse_jobs_recheck_instance_state(pool: PgPool) {
    use serde_json::json;
    use wormation_db::marketplace::*;
    let t: Uuid =
        sqlx::query_scalar("INSERT INTO tenants(slug,name) VALUES('browse','Browse') RETURNING id")
            .fetch_one(&pool)
            .await
            .unwrap();
    let actor:Uuid=sqlx::query_scalar("INSERT INTO users(tenant_id,email,password_hash) VALUES($1,'admin@test.invalid','unused') RETURNING id").bind(t).fetch_one(&pool).await.unwrap();
    sqlx::query("INSERT INTO memberships(tenant_id,user_id,role) VALUES($1,$2,'admin') ON CONFLICT(tenant_id,user_id) DO UPDATE SET role='admin'")
        .bind(t).bind(actor).execute(&pool).await.unwrap();
    let mut item = Instance {
        id: Uuid::nil(),
        provider: "forgejo".into(),
        base_url: "https://browse.example.org".into(),
        name: "Browse".into(),
        revision: 0,
        credential_id: None,
        enabled: true,
    };
    item.id = save_instance(&pool, t, actor, &item)
        .await
        .unwrap()
        .unwrap();
    let id = enqueue(
        &pool,
        t,
        actor,
        None,
        Some((item.id, 1)),
        None,
        json!({"Browse":{"page":0}}),
    )
    .await
    .unwrap()
    .unwrap();
    let claimed = claim(&pool).await.unwrap().unwrap();
    let pending = job(&pool, t, actor, id).await.unwrap().unwrap();
    assert!(pending.browse_request);
    sqlx::query(
        "UPDATE plugin_marketplace_instances SET enabled=false WHERE tenant_id=$1 AND id=$2",
    )
    .bind(t)
    .bind(item.id)
    .execute(&pool)
    .await
    .unwrap();
    assert!(
        !finish(&pool, &claimed, Some(json!({"search":{}})), None, None)
            .await
            .unwrap()
    );
    assert!(
        job(&pool, t, actor, id)
            .await
            .unwrap()
            .unwrap()
            .result
            .is_none()
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn marketplace_serializes_duplicates_and_last_slot(pool: PgPool) {
    let t = DEFAULT_TENANT_ID;
    let kinds = vec!["tenantpkg.demo.example@1.0.0:fixture".into()];
    let upload = |package| {
        plugins::upload(
            &pool,
            t,
            plugins::Upload {
                recipes: Default::default(),
                package,
                version: "1.0.0",
                digest: &[1; 32],
                kinds: &kinds,
                hosts: &[],
                tenant_hosts: false,
                hosts_from_credentials: false,
                credential: false,
                component: b"bytes",
                icon: "",
                icons: serde_json::json!({}),
            },
        )
    };
    let (a, b) = tokio::join!(upload("same"), upload("same"));
    use plugins::UploadResult::{Conflict, Installed, Limit};
    assert!(matches!(
        (a.unwrap(), b.unwrap()),
        (Installed(_), Conflict) | (Conflict, Installed(_))
    ));
    for package in [
        "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n",
    ] {
        assert!(matches!(upload(package).await.unwrap(), Installed(_)));
    }
    let (a, b) = tokio::join!(upload("one"), upload("two"));
    assert!(matches!(
        (a.unwrap(), b.unwrap()),
        (Installed(_), Limit) | (Limit, Installed(_))
    ));
    let versions = plugins::list(&pool, t).await.unwrap();
    assert_eq!(versions.len(), 16);
    assert!(
        versions
            .iter()
            .all(|v| !v.enabled && !v.allow_credential && v.approved_hosts.is_empty())
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn marketplace_fences_leases_previews_and_rotation(pool: PgPool) {
    use serde_json::json;
    use wormation_db::marketplace::*;
    let t: Uuid =
        sqlx::query_scalar("INSERT INTO tenants(slug,name) VALUES('remote','Remote') RETURNING id")
            .fetch_one(&pool)
            .await
            .unwrap();
    let actor:Uuid=sqlx::query_scalar("INSERT INTO users(tenant_id,email,password_hash) VALUES($1,'admin@test.invalid','unused') RETURNING id").bind(t).fetch_one(&pool).await.unwrap();
    sqlx::query("INSERT INTO memberships(tenant_id,user_id,role) VALUES($1,$2,'admin') ON CONFLICT(tenant_id,user_id) DO UPDATE SET role='admin'")
        .bind(t).bind(actor).execute(&pool).await.unwrap();
    let mut source = Source {
        id: Uuid::nil(),
        name: "Example".into(),
        repository: "https://example.org/a".into(),
        package: "format".into(),
        credential_id: None,
        revision: 0,
    };
    source.id = save(&pool, t, actor, &source).await.unwrap().unwrap();
    source.revision = 1;
    assert!(sources(&pool, DEFAULT_TENANT_ID).await.unwrap().is_empty());
    assert!(
        !remove(&pool, DEFAULT_TENANT_ID, actor, source.id)
            .await
            .unwrap()
    );
    for _ in 0..6 {
        enqueue(&pool, t, actor, Some((source.id, 1)), None, None, json!({}))
            .await
            .unwrap()
            .unwrap();
    }
    let a = claim(&pool).await.unwrap().unwrap();
    let b = claim(&pool).await.unwrap().unwrap();
    assert!(claim(&pool).await.unwrap().is_none());
    sqlx::query("UPDATE plugin_fetches SET lease_until=now() WHERE tenant_id=$1 AND id=$2")
        .bind(t)
        .bind(a.id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(!renew_validation(&pool, &a, &[]).await.unwrap());
    let current = claim(&pool).await.unwrap().unwrap();
    assert_eq!(a.id, current.id);
    assert!(!renew_validation(&pool, &a, &[]).await.unwrap());
    let download = job(&pool, t, actor, a.id).await.unwrap().unwrap();
    assert!(download.running && !download.validating);
    let log = ["Compiling".to_owned()];
    assert!(renew_validation(&pool, &current, &log).await.unwrap());
    assert!(!renew_validation(&pool, &a, &[]).await.unwrap());
    let progress = job(&pool, t, actor, a.id).await.unwrap().unwrap();
    assert!(progress.validating);
    assert_eq!(progress.validation_log, log);
    assert!(!finish(&pool, &a, None, None, Some("stale")).await.unwrap());
    for c in [current, b] {
        assert!(
            finish(&pool, &c, Some(json!({"ok":true})), Some(b"abc"), None)
                .await
                .unwrap()
        );
    }
    assert!(
        staged(&pool, t, Uuid::new_v4(), a.id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        staged(&pool, DEFAULT_TENANT_ID, actor, a.id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(staged(&pool, t, actor, a.id).await.unwrap().is_some());
    for i in 3..=5 {
        let c = claim(&pool).await.unwrap().unwrap();
        finish(&pool, &c, Some(json!({})), Some(b"abc"), None)
            .await
            .unwrap();
        assert_eq!(
            job(&pool, t, actor, c.id)
                .await
                .unwrap()
                .unwrap()
                .error
                .is_some(),
            i == 5
        );
    }
    let mut tx = pool.begin().await.unwrap();
    assert!(
        !consume(&mut tx, t, actor, a.id, &json!({"ok":true}), &[0; 32])
            .await
            .unwrap()
    );
    tx.rollback().await.unwrap();
    sqlx::query("UPDATE plugin_fetches SET expires_at=now() WHERE tenant_id=$1 AND id=$2")
        .bind(t)
        .bind(a.id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(staged(&pool, t, actor, a.id).await.unwrap().is_none());
    let pending = claim(&pool).await.unwrap().unwrap();
    assert!(save(&pool, t, actor, &source).await.unwrap().is_some());
    assert!(
        !finish(&pool, &pending, None, None, Some("late"))
            .await
            .unwrap()
    );
    assert!(save(&pool, t, actor, &source).await.unwrap().is_none());
    assert!(remove(&pool, t, actor, source.id).await.unwrap());
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn plugin_versions_and_grants_are_tenant_scoped(pool: PgPool) {
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO tenants (slug, name) VALUES ('plugin-other', 'Other') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let tenant = DEFAULT_TENANT_ID;
    let digest = [7; 32];
    let kinds = ["tenantpkg.test.example.hello@1.0.0:fixture".to_owned()];
    let hosts = ["example.invalid".to_owned()];
    let upload = || {
        plugins::Upload {
        recipes: std::collections::BTreeMap::from([("plugin:account".into(),serde_json::from_value(serde_json::json!({
            "definition":{"id":"account","label":"Account","origin":"https://example.invalid",
                "fields":[{"name":"key","label":"Secret","secret":true}],"auth":{"kind":"bearer","token":"key"}},
            "bindings":[{"type":"account","kinds":["example.hello"]}]
        })).unwrap())]),
        package: "test",
        version: "1.0.0",
        digest: &digest,
        kinds: &kinds,
        hosts: &hosts,
        tenant_hosts: false,
                hosts_from_credentials: false,
        credential: false,
        component: b"fixture",
        icon: "",
        icons: serde_json::json!({}),
    }
    };
    assert!(matches!(
        plugins::upload(&pool, tenant, upload()).await.unwrap(),
        plugins::UploadResult::Installed(version) if !version.enabled
    ));
    assert!(matches!(
        plugins::upload(&pool, tenant, upload()).await.unwrap(),
        plugins::UploadResult::Conflict
    ));
    assert!(plugins::list(&pool, other).await.unwrap().is_empty());
    let approve = |ids: Vec<String>, approved_hosts: Vec<String>| {
        let pool = pool.clone();
        async move {
            plugins::activate(
                &pool,
                tenant,
                plugins::Activation {
                    package: "test",
                    version: "1.0.0",
                    enabled: true,
                    hosts: &approved_hosts,
                    credential: false,
                    approved_types: &ids,
                },
            )
            .await
            .unwrap()
        }
    };
    assert!(
        approve(vec!["plugin:account".into()], vec![])
            .await
            .is_none()
    );
    assert!(
        approve(vec!["plugin:other".into()], hosts.to_vec())
            .await
            .is_none()
    );
    assert!(
        approve(vec!["plugin:account".into()], hosts.to_vec())
            .await
            .is_some()
    );
    let installation = plugins::list(&pool, tenant).await.unwrap()[0].installation;
    let check = |owner, credential| {
        wormation_db::plugin_network::for_request(
            &pool,
            owner,
            installation,
            credential,
            credential.map(|_| "plugin:account"),
            None,
        )
    };
    assert_eq!(check(tenant, None).await.unwrap().unwrap().0, hosts);
    assert!(check(other, None).await.unwrap().is_none());
    assert!(check(tenant, Some(Uuid::new_v4())).await.unwrap().is_none());
    assert!(
        plugins::granted_recipe(&pool, tenant, "plugin:account")
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        plugins::granted_recipe(&pool, other, "plugin:account")
            .await
            .unwrap()
            .is_none()
    );
    approve(vec![], hosts.to_vec()).await.unwrap();
    assert!(
        plugins::granted_recipe(&pool, tenant, "plugin:account")
            .await
            .unwrap()
            .is_none()
    );
    for (actor, allow_credential, allowed_hosts) in [
        (other, false, hosts.to_vec()),
        (tenant, true, hosts.to_vec()),
        (tenant, false, vec!["other.invalid".into()]),
    ] {
        assert!(
            plugins::activate(
                &pool,
                actor,
                plugins::Activation {
                    approved_types: &[],
                    package: "test",
                    version: "1.0.0",
                    enabled: true,
                    hosts: &allowed_hosts,
                    credential: allow_credential,
                }
            )
            .await
            .unwrap()
            .is_none()
        );
    }
    plugins::activate(
        &pool,
        tenant,
        plugins::Activation {
            approved_types: &[],
            package: "test",
            version: "1.0.0",
            enabled: true,
            hosts: &hosts,
            credential: false,
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert!(
        plugins::component(&pool, other, "test", "1.0.0", &digest)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        plugins::component(&pool, tenant, "test", "1.0.0", &digest)
            .await
            .unwrap()
            .unwrap(),
        b"fixture",
    );
    assert!(
        !plugins::delete(&pool, tenant, "test", "1.0.0")
            .await
            .unwrap()
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn tenant_hosts_and_credential_supplied_origins(pool: PgPool) {
    let tenant = DEFAULT_TENANT_ID;
    let kinds = ["tenantpkg.shop.shop.api@1.0.0:fixture".to_owned()];
    let recipe = |origin: Option<&str>| {
        let mut definition = serde_json::json!({"id":"token","label":"Shop token",
            "fields":[{"name":"token","label":"Token","secret":true}],"auth":{"kind":"bearer","token":"token"}});
        if let Some(origin) = origin {
            definition["origin"] = origin.into();
        }
        serde_json::from_value(serde_json::json!({
            "definition": definition, "bindings":[{"type":"token","kinds":["shop.api"]}]
        }))
        .unwrap()
    };
    let install = |package: &'static str,
                   tenant_hosts: bool,
                   requested: Vec<String>,
                   origin: Option<&'static str>| {
        let pool = pool.clone();
        let kinds = kinds.clone();
        async move {
            plugins::upload(
                &pool,
                tenant,
                plugins::Upload {
                    recipes: std::collections::BTreeMap::from([(
                        format!("plugin:{package}"),
                        recipe(origin),
                    )]),
                    package,
                    version: "1.0.0",
                    digest: &[3; 32],
                    kinds: &kinds,
                    hosts: &requested,
                    tenant_hosts,
                    hosts_from_credentials: false,
                    credential: false,
                    component: b"fixture",
                    icon: "",
                    icons: serde_json::json!({}),
                },
            )
            .await
            .unwrap()
        }
    };
    let activate = |package: &'static str, hosts: Vec<String>, types: Vec<String>| {
        let pool = pool.clone();
        async move {
            plugins::activate(
                &pool,
                tenant,
                plugins::Activation {
                    package,
                    version: "1.0.0",
                    enabled: true,
                    hosts: &hosts,
                    credential: false,
                    approved_types: &types,
                },
            )
            .await
            .unwrap()
        }
    };
    let hosts = |names: &[&str]| names.iter().map(|h| h.to_string()).collect::<Vec<_>>();

    // A package with tenant_hosts accepts administrator hosts and a credential-supplied origin.
    assert!(
        matches!(install("open", true, vec![], None).await, plugins::UploadResult::Installed(v) if v.tenant_hosts)
    );
    assert!(
        activate("open", vec![], vec!["plugin:open".into()])
            .await
            .is_none(),
        "needs a host"
    );
    let too_many: Vec<String> = (0..33).map(|i| format!("h{i}.example")).collect();
    assert!(activate("open", too_many, vec![]).await.is_none());
    let version = activate(
        "open",
        hosts(&["a.example", "b.example"]),
        vec!["plugin:open".into()],
    )
    .await
    .unwrap();
    assert_eq!(version.approved_hosts, hosts(&["a.example", "b.example"]));
    let grant = plugins::granted_recipe(&pool, tenant, "plugin:open")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(grant.approved_hosts, hosts(&["a.example", "b.example"]));
    assert!(grant.recipe.definition.origin.is_none());
    // Without approved hosts the type is not granted.
    activate("open", vec![], vec![]).await.unwrap();
    assert!(
        plugins::granted_recipe(&pool, tenant, "plugin:open")
            .await
            .unwrap()
            .is_none()
    );

    // Without tenant_hosts approved hosts stay a subset of requested hosts,
    // also when the database is written directly.
    install("closed", false, hosts(&["a.example"]), None).await;
    assert!(
        activate("closed", hosts(&["b.example"]), vec![])
            .await
            .is_none()
    );
    assert!(
        activate(
            "closed",
            hosts(&["a.example"]),
            vec!["plugin:closed".into()]
        )
        .await
        .is_some()
    );
    assert!(
        sqlx::query(
            "UPDATE plugin_versions SET approved_hosts = '{b.example}' WHERE package = 'closed'"
        )
        .execute(&pool)
        .await
        .is_err()
    );

    // hosts_from_credentials: an origin-less type is granted without any host.
    plugins::upload(
        &pool,
        tenant,
        plugins::Upload {
            recipes: std::collections::BTreeMap::from([("plugin:any".to_owned(), recipe(None))]),
            package: "any",
            version: "1.0.0",
            digest: &[3; 32],
            kinds: &kinds,
            hosts: &[],
            tenant_hosts: false,
            hosts_from_credentials: true,
            credential: false,
            component: b"fixture",
            icon: "",
            icons: serde_json::json!({}),
        },
    )
    .await
    .unwrap();
    assert!(
        activate("any", hosts(&["a.example"]), vec![])
            .await
            .is_none(),
        "no host list"
    );
    activate("any", vec![], vec!["plugin:any".into()])
        .await
        .unwrap();
    let grant = plugins::granted_recipe(&pool, tenant, "plugin:any")
        .await
        .unwrap()
        .unwrap();
    assert!(grant.hosts_from_credentials && grant.approved_hosts.is_empty());
    activate("any", vec![], vec![]).await.unwrap();
    assert!(
        plugins::granted_recipe(&pool, tenant, "plugin:any")
            .await
            .unwrap()
            .is_none()
    );

    // A fixed origin still needs its exact host, even with tenant_hosts.
    install(
        "fixed",
        true,
        hosts(&["a.example"]),
        Some("https://a.example"),
    )
    .await;
    assert!(
        activate("fixed", hosts(&["b.example"]), vec!["plugin:fixed".into()])
            .await
            .is_none()
    );
    assert!(
        activate(
            "fixed",
            hosts(&["a.example", "b.example"]),
            vec!["plugin:fixed".into()]
        )
        .await
        .is_some()
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn package_icons_round_trip(pool: PgPool) {
    let t = DEFAULT_TENANT_ID;
    let icons = serde_json::json!({
        "vash": {"viewBox": "0 0 64 64", "children": [{"tag": "circle", "attrs": {"r": "5"}}]}
    });
    let installed = plugins::upload(
        &pool,
        t,
        plugins::Upload {
            recipes: Default::default(),
            package: "vash",
            version: "1.0.0",
            digest: &[2; 32],
            kinds: &["tenantpkg.vash.app@1.0.0:fixture".into()],
            hosts: &[],
            tenant_hosts: false,
            hosts_from_credentials: false,
            credential: false,
            component: b"bytes",
            icon: "plugin:vash",
            icons: icons.clone(),
        },
    )
    .await
    .unwrap();
    let plugins::UploadResult::Installed(row) = installed else {
        panic!("not installed");
    };
    assert_eq!((row.icon.as_str(), &row.icons), ("plugin:vash", &icons));
    let listed = plugins::list(&pool, t).await.unwrap();
    assert_eq!(listed[0].icon, "plugin:vash");
    assert_eq!(listed[0].icons, icons);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn reviewed_dev_builds_bind_runs_and_fence_changes(pool: PgPool) {
    use serde_json::json;
    use wormation_db::{flows, plugins_dev as dev, plugins_dev::Authority, queue};
    let options = (*pool.connect_options()).clone();
    let pool = wormation_db::pool_options(4)
        .connect_with(options.clone())
        .await
        .unwrap();
    let tenant = DEFAULT_TENANT_ID;
    sqlx::query("SELECT activate_node_behavior_versions()")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("SELECT activate_plugin_protocol_v3()")
        .execute(&pool)
        .await
        .unwrap();
    dev::configure(&pool, true).await.unwrap();
    let kinds = ["devlink.shop.shop.api".to_string()];
    let hosts = ["api.example.com".to_string()];
    let policy = json!({"protocol":"0.3.0","kinds":{"shop.api":{"automatic_retry":false,"requires":["http"]}}});
    let build =
        |digest: &'static [u8; 32], policy: Option<&'static serde_json::Value>| dev::Build {
            callback_triggers: Default::default(),
            upload: plugins::Upload {
                recipes: Default::default(),
                package: "shop",
                version: "dev",
                digest,
                kinds: &kinds,
                hosts: &hosts,
                tenant_hosts: false,
                hosts_from_credentials: false,
                credential: false,
                component: b"wasm",
                icon: "",
                icons: json!({}),
            },
            manifest: json!({"id":"shop","protocol":"0.3.0","hosts":hosts}),
            root: "/plugins/shop",
            path: "/plugins/shop",
            component_path: "plugin.wasm",
            extra_hosts: &[],
            actor: None,
            policy,
            revision: None,
        };
    let policy: &'static serde_json::Value = Box::leak(Box::new(policy));
    // A 0.3 link can never be stored without a reviewed policy.
    assert!(
        dev::publish(&pool, tenant, build(&[1; 32], None), None)
            .await
            .is_err()
    );
    assert!(
        dev::publish(&pool, tenant, build(&[1; 32], Some(policy)), None)
            .await
            .unwrap()
    );
    let first = dev::list(&pool, tenant).await.unwrap().remove(0);
    assert_eq!(first.protocol(), Some("0.3.0"));
    let versions = dev::runtime_versions(&pool, tenant).await.unwrap();
    assert_eq!(versions[0].dev_revision, Some(first.revision));

    let flow = flows::save(
        &pool,
        tenant,
        flows::Save {
            id: None,
            name: "dev",
            definition: &Default::default(),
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
    let definition = serde_json::from_value(json!({"nodes":[
        {"id":"start","type":"trigger.start"},{"id":"step","type":"devlink.shop.shop.api"}]}))
    .unwrap();
    let enqueue = async || {
        queue::enqueue(
            &pool,
            tenant,
            flow,
            queue::Start::new("manual", queue::RunMode::Manual),
            &json!([]),
            Some(&definition),
        )
        .await
        .unwrap()
        .unwrap()
    };
    let bound = async |run: Uuid| -> serde_json::Value {
        sqlx::query_scalar("SELECT dev_builds FROM runs WHERE tenant_id=$1 AND id=$2")
            .bind(tenant)
            .bind(run)
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    let stale = enqueue().await;
    let binding = bound(stale).await;
    assert_eq!(
        binding[first.installation.to_string()]["revision"],
        first.revision.to_string()
    );
    assert_eq!(
        binding[first.installation.to_string()]["digest"],
        "01".repeat(32)
    );
    // Callers cannot rebind a run, and runs without dev kinds stay unbound.
    assert!(
        sqlx::query("UPDATE runs SET dev_builds='{}' WHERE tenant_id=$1 AND id=$2")
            .bind(tenant)
            .bind(stale)
            .execute(&pool)
            .await
            .is_err()
    );

    // A replica without plan 313 checks cannot claim bound work on any path.
    {
        use sqlx::Connection;
        let mut old = sqlx::PgConnection::connect_with(&options).await.unwrap();
        for set in [
            "SET wormation.behavior_epoch = '1'",
            "SET wormation.plugin_protocol = '0.3.0'",
        ] {
            sqlx::query(set).execute(&mut old).await.unwrap();
        }
        let error = sqlx::query("UPDATE runs SET status='running' WHERE tenant_id=$1 AND id=$2")
            .bind(tenant)
            .bind(stale)
            .execute(&mut old)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("upgraded Wormation worker"), "{error}");
    }

    // A rebuild rotates the revision. Queued work admitted before it stops.
    assert!(
        dev::publish(&pool, tenant, build(&[2; 32], Some(policy)), Some(&first))
            .await
            .unwrap()
    );
    let second = dev::list(&pool, tenant).await.unwrap().remove(0);
    assert_ne!(second.revision, first.revision);
    let claim = async |run: Uuid| {
        let mut tx = pool.begin().await.unwrap();
        let claimed = queue::claim_by_id(&mut tx, "w", tenant, run)
            .await
            .unwrap()
            .unwrap();
        tx.commit().await.unwrap();
        claimed.claim()
    };
    let old_claim = claim(stale).await;
    let check = async |claim, revision, digest: &[u8]| {
        dev::authority(
            &pool,
            tenant,
            second.installation,
            revision,
            digest,
            claim,
            "devlink.shop.shop.api",
        )
        .await
        .unwrap()
    };
    assert_eq!(
        check(old_claim, first.revision, &[1; 32]).await,
        Authority::Changed
    );
    assert_eq!(
        check(old_claim, second.revision, &[2; 32]).await,
        Authority::Changed
    );
    let fresh = enqueue().await;
    let fresh_claim = claim(fresh).await;
    assert_eq!(
        check(fresh_claim, second.revision, &[2; 32]).await,
        Authority::Active
    );
    assert_eq!(
        check(fresh_claim, second.revision, &[1; 32]).await,
        Authority::Changed
    );
    let lost = queue::Claim {
        id: fresh,
        attempt: fresh_claim.attempt + 1,
    };
    assert_eq!(
        check(lost, second.revision, &[2; 32]).await,
        Authority::Claim
    );
    assert!(
        dev::for_request(
            &pool,
            tenant,
            second.installation,
            second.revision,
            None,
            None
        )
        .await
        .unwrap()
        .is_some_and(|(hosts, _)| hosts == ["api.example.com"])
    );
    assert!(
        dev::for_request(
            &pool,
            tenant,
            second.installation,
            first.revision,
            None,
            None
        )
        .await
        .unwrap()
        .is_none()
    );

    // A policy change waits for review without replacing the active build.
    let changes = ["Host added: other.example".to_string()];
    let pending = dev::Pending {
        digest: &[3; 32],
        policy: &json!({}),
        changes: &changes,
        token: "token-a",
    };
    assert!(dev::pending(&pool, tenant, &second, pending).await.unwrap());
    assert!(
        !dev::decline(&pool, tenant, "shop", "token-b")
            .await
            .unwrap()
    );
    assert!(
        dev::decline(&pool, tenant, "shop", "token-a")
            .await
            .unwrap()
    );
    let reviewed = dev::list(&pool, tenant).await.unwrap().remove(0);
    assert_eq!(reviewed.revision, second.revision);
    assert_eq!(reviewed.digest, vec![2; 32]);
    assert!(reviewed.pending_declined && reviewed.pending_changes == changes);
    // Approving against a stale revision is refused.
    let mut approve = build(&[3; 32], Some(policy));
    approve.revision = Some(first.revision);
    assert!(
        !dev::publish(&pool, tenant, approve, Some(&reviewed))
            .await
            .unwrap()
    );
    assert_eq!(
        check(fresh_claim, second.revision, &[2; 32]).await,
        Authority::Active
    );

    // Reverting to the active files clears the review without a new revision.
    let reviewed = dev::list(&pool, tenant).await.unwrap().remove(0);
    assert!(dev::settled(&pool, tenant, &reviewed).await.unwrap());
    let settled = dev::list(&pool, tenant).await.unwrap().remove(0);
    assert_eq!(settled.revision, second.revision);
    assert!(settled.pending_token.is_none() && !settled.pending_declined);
    assert!(!dev::settled(&pool, tenant, &reviewed).await.unwrap());
    // Unlink and relink of identical bytes is a different build identity.
    assert!(dev::unlink(&pool, tenant, "shop").await.unwrap());
    assert_eq!(
        check(fresh_claim, second.revision, &[2; 32]).await,
        Authority::Changed
    );
    assert!(
        dev::publish(&pool, tenant, build(&[2; 32], Some(policy)), None)
            .await
            .unwrap()
    );
    let relinked = dev::list(&pool, tenant).await.unwrap().remove(0);
    assert_eq!(
        dev::authority(
            &pool,
            tenant,
            relinked.installation,
            relinked.revision,
            &[2; 32],
            fresh_claim,
            "devlink.shop.shop.api",
        )
        .await
        .unwrap(),
        Authority::Changed
    );
    // Disabling links withdraws access immediately.
    let last = enqueue().await;
    let last_claim = claim(last).await;
    let authority = async || {
        dev::authority(
            &pool,
            tenant,
            relinked.installation,
            relinked.revision,
            &[2; 32],
            last_claim,
            "devlink.shop.shop.api",
        )
        .await
        .unwrap()
    };
    assert_eq!(authority().await, Authority::Active);
    dev::configure(&pool, false).await.unwrap();
    assert_eq!(authority().await, Authority::Changed);
}
