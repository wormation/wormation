use super::*;
use wormation_db::plugins;
use wormation_plugin_host::{installer::Package, tenant::Catalog};

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres and both Rust template components"]
async fn pinned_runs_survive_plugin_upgrade_and_draft_rollback(pool: PgPool) {
    let Some(dir) = std::env::var_os("WORMATION_RUST_TEMPLATE") else {
        return;
    };
    let dir = std::path::Path::new(&dir);
    let pool = wormation_db::pool_options(4)
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    let tenant = DEFAULT_TENANT_ID;
    sqlx::query("SELECT activate_node_behavior_versions()")
        .execute(&pool)
        .await
        .unwrap();
    let install = async |component: &str, manifest: Value| {
        let package = Package::prepare(
            &Catalog::default(),
            serde_json::from_value(manifest).unwrap(),
            std::fs::read(dir.join(component)).unwrap(),
        )
        .await
        .unwrap();
        package.check_protocol(&pool).await.unwrap();
        let plugins::UploadResult::Installed(version) =
            plugins::upload(&pool, tenant, package.upload())
                .await
                .unwrap()
        else {
            panic!()
        };
        plugins::activate(
            &pool,
            tenant,
            plugins::Activation {
                package: "pilot",
                version: &version.version,
                enabled: true,
                hosts: &[],
                credential: false,
                approved_types: &[],
            },
        )
        .await
        .unwrap()
        .unwrap();
        version.kinds[0].clone()
    };
    let save = async |id: Option<Uuid>, kind: &str| {
        let definition = FlowDefinition {
            nodes: vec![
                node("start", "trigger.start", Value::Null),
                node("step", kind, json!({})),
            ],
            edges: vec![Edge::new("start", "step")],
        };
        flows::save(
            &pool,
            tenant,
            flows::Save {
                id,
                name: "upgrade",
                definition: &definition,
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
    };
    let legacy = install(
        "plugin.wasm",
        json!({"id":"pilot","version":"1.0.0","kinds":["example.hello-rust"],
            "icons":{"hello":std::fs::read_to_string(dir.join("assets/hello.svg")).unwrap()}}),
    )
    .await;
    let flow = save(None, &legacy).await;
    let enqueue = async || {
        queue::enqueue(
            &pool,
            tenant,
            flow,
            queue::Start::new("manual", queue::RunMode::Manual),
            &json!([{"name":"Ada"}]),
            None,
        )
        .await
        .unwrap()
        .unwrap()
    };
    let before = enqueue().await;
    sqlx::query("SELECT activate_plugin_protocol_v3()")
        .execute(&pool)
        .await
        .unwrap();
    let extended = install(
        "clock.wasm",
        json!({"id":"pilot","version":"2.0.0","protocol":"0.3.0","kinds":["example.clock"],
        "execution":{"example.clock":{"automatic_retry":false,"requires":["clock"]}}}),
    )
    .await;
    save(Some(flow), &extended).await;
    let during = enqueue().await;
    save(Some(flow), &legacy).await;
    let after = enqueue().await;
    let removal = plugins::inspect_removal(
        &mut pool.acquire().await.unwrap(),
        tenant,
        "pilot",
        "2.0.0",
        false,
    )
    .await
    .unwrap()
    .unwrap();
    assert!(removal.blocked() && removal.pending_nodes > 0);
    for id in [before, during, after] {
        let mut tx = pool.begin().await.unwrap();
        let run = queue::claim_by_id(&mut tx, "upgraded", tenant, id)
            .await
            .unwrap()
            .unwrap();
        tx.commit().await.unwrap();
        // A fresh worker must resolve the snapshot without a warm catalog.
        let registry = Catalog::default()
            .for_claim(run.claim())
            .registry(
                &pool,
                tenant,
                &Registry::with_builtins(&BuiltinOptions::default()),
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            super::super::run(&pool, &registry, LIMITS, run, &UnexpectedCredential)
                .await
                .unwrap(),
            Outcome::Succeeded
        );
        let rows = queue::port_items(&pool, tenant, id, "step", "main")
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        if id == during {
            assert!(rows[0]["ms"].is_number() && rows[0].get("message").is_none());
        } else {
            assert_eq!(rows[0]["message"], "Hello Ada");
        }
    }
}

/// Set WORMATION_CLOCK_WASM to the component built from the SDK's
/// fixtures/v3/guest.rs to run the cross-repository gate.
#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres and the SDK clock fixture"]
async fn installed_plugin_protocol(pool: PgPool) {
    let Some(path) = std::env::var_os("WORMATION_CLOCK_WASM") else {
        return;
    };
    let pool = wormation_db::pool_options(4)
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    let catalog = Catalog::default();
    let manifest = serde_json::from_value(json!({
        "id":"clock","version":"1.0.0","protocol":"0.3.0","kinds":["example.clock"],
        "execution":{"example.clock":{"automatic_retry":false,"requires":["clock","expressions","batch"]}}
    }))
    .unwrap();
    let package = Package::prepare(&catalog, manifest, std::fs::read(path).unwrap())
        .await
        .unwrap();
    assert!(package.check_protocol(&pool).await.is_err());
    for sql in [
        "SELECT activate_node_behavior_versions()",
        "SELECT activate_plugin_protocol_v3()",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    package.check_protocol(&pool).await.unwrap();
    let tenant = DEFAULT_TENANT_ID;
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO tenants(slug,name) VALUES ('other-clock','Other') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let kind = &package.prepared.qualified_kinds[0];
    assert!(
        matches!(plugins::upload(&pool,tenant,package.upload()).await.unwrap(),plugins::UploadResult::Installed(v) if !v.enabled)
    );
    let activate = |enabled| {
        plugins::activate(
            &pool,
            tenant,
            plugins::Activation {
                enabled,
                package: "clock",
                version: "1.0.0",
                hosts: &[],
                credential: false,
                approved_types: &[],
            },
        )
    };
    let version = activate(true).await.unwrap().unwrap();
    let base = Registry::with_builtins(&BuiltinOptions::default());
    let registry = catalog.registry(&pool, tenant, &base, None).await.unwrap();
    assert!(!registry.get(kind).unwrap().allows_automatic_retry());
    assert!(
        catalog
            .registry(&pool, other, &base, None)
            .await
            .unwrap()
            .get(kind)
            .is_none()
    );
    let flow = |config, policy| {
        let mut clock = node("clock", kind, config);
        clock.settings.on_error = policy;
        FlowDefinition {
            nodes: vec![node("start", "trigger.start", Value::Null), clock],
            edges: vec![Edge::new("start", "clock")],
        }
    };
    let execute = async |run: queue::ClaimedRun| {
        let registry = catalog
            .for_claim(run.claim())
            .registry(&pool, tenant, &base, None)
            .await
            .unwrap();
        super::super::run(&pool, &registry, LIMITS, run, &UnexpectedCredential).await
    };
    let input = json!([{"value":7},{"value":null},{"value":false}]);
    let run = start(&pool, flow(json!({}), OnError::ErrorOutput), input.clone()).await;
    let id = run.id;
    assert_eq!(execute(run).await.unwrap(), Outcome::Succeeded);
    let main = queue::port_items(&pool, tenant, id, "clock", "main")
        .await
        .unwrap();
    assert_eq!(main.len(), 2);
    assert_eq!(main[0]["value"], 7);
    assert_eq!(main[1]["value"], false);
    let errors = queue::port_items(&pool, tenant, id, "clock", "error")
        .await
        .unwrap();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0]["item"], input[1]);
    assert_eq!(errors[0]["error"], "item 1: missing value");
    for (expression, expected) in [
        ("{{ $itemIndex }}", json!([0, 1, 2])),
        ("", json!(["", "", ""])),
    ] {
        let run = start(
            &pool,
            flow(json!({"value":expression}), OnError::Stop),
            input.clone(),
        )
        .await;
        let id = run.id;
        assert_eq!(execute(run).await.unwrap(), Outcome::Succeeded);
        let rows = queue::port_items(&pool, tenant, id, "clock", "main")
            .await
            .unwrap();
        assert_eq!(
            Value::Array(rows.into_iter().map(|row| row["value"].clone()).collect()),
            expected
        );
    }
    let run = start(&pool, flow(json!({}), OnError::Stop), input.clone()).await;
    assert!(matches!(execute(run).await.unwrap(),Outcome::Failed(e) if e.contains("item 1")));
    let mut invalid = flow(json!({}), OnError::Stop);
    for count in [1, 10, 15, 16, 31, 1024, 1025] {
        let run = start(
            &pool,
            flow(json!({"value":"{{ $itemIndex }}"}), OnError::Stop),
            Value::Array(vec![json!({}); count]),
        )
        .await;
        let id = run.id;
        let outcome = execute(run).await.unwrap();
        if count > 1024 {
            assert!(matches!(outcome,Outcome::Failed(e) if e.contains("1024")));
        } else {
            assert_eq!(outcome, Outcome::Succeeded);
            let rows = queue::port_items(&pool, tenant, id, "clock", "main")
                .await
                .unwrap();
            assert_eq!(rows.len(), count);
            assert!(
                rows.iter()
                    .enumerate()
                    .all(|(index, row)| row["value"] == index)
            );
        }
    }
    invalid.nodes[1].settings.retry = Some(Retry {
        max_attempts: 2,
        ..Default::default()
    });
    let run = start(&pool, invalid, input.clone()).await;
    assert!(
        matches!(execute(run).await.unwrap(),Outcome::Failed(e) if e.contains("Retry on failure"))
    );
    // Simulate process loss after the durable start marker but before the
    // worker has persisted a reply. A replay would succeed on this input.
    let lost = start(&pool, flow(json!({}), OnError::Stop), json!([{"value":7}])).await;
    queue::node_started(&pool, lost.claim(), "start")
        .await
        .unwrap();
    queue::node_succeeded(
        &pool,
        lost.claim(),
        "start",
        queue::NodeCompletion {
            outputs: &[queue::PortOutput {
                port: "main",
                items_json: r#"[{"value":7}]"#,
                item_count: 1,
                lineage_json: None,
            }],
            ..Default::default()
        },
    )
    .await
    .unwrap();
    queue::node_started(&pool, lost.claim(), "clock")
        .await
        .unwrap();
    sqlx::query("UPDATE runs SET heartbeat_at=now()-interval '2 minutes' WHERE id=$1")
        .bind(lost.id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(queue::requeue_stale(&pool, 60, 3).await.unwrap(), 1);
    let replacement = queue::claim_next(&pool, "replacement")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(replacement.id, lost.id);
    let outcome = execute(replacement).await.unwrap();
    assert!(
        matches!(&outcome,Outcome::Failed(e) if e.contains("unknown") && e.contains("not repeated")),
        "{outcome:?}"
    );
    let run = start(&pool, flow(json!({}), OnError::Stop), input).await;
    let claim = run.claim();
    let granted = |owner, attempt, operation| {
        wormation_db::plugin_network::active_invocation(
            &pool,
            owner,
            version.installation,
            queue::Claim { attempt, ..claim },
            kind,
            operation,
        )
    };
    assert!(granted(tenant, claim.attempt, None).await.unwrap());
    assert!(!granted(other, claim.attempt, None).await.unwrap());
    assert!(!granted(tenant, claim.attempt + 1, None).await.unwrap());
    assert!(
        !granted(tenant, claim.attempt, Some("binary-upload"))
            .await
            .unwrap()
    );
    let snapshot = catalog
        .for_claim(claim)
        .registry(&pool, tenant, &base, None)
        .await
        .unwrap();
    activate(false).await.unwrap().unwrap();
    assert!(
        matches!(super::super::run(&pool,&snapshot,LIMITS,run,&UnexpectedCredential).await.unwrap(),Outcome::Failed(e) if e.contains("no longer active"))
    );
    pool.close().await;
}
