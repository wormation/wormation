use super::{LIMITS, Outcome, execute_parallel, node, run_once};
use serde_json::{Value, json};
use sqlx::PgPool;
use wormation_db::workflow_variables::{self as state, Owner};
use wormation_db::{
    DEFAULT_TENANT_ID, RunStatus, Uuid, flows,
    queue::{self, RunMode, Start},
    retention::{DataPolicy, FlowSettings},
    runs, workflow_state,
};
use wormation_engine::state::{Condition, DedupPolicy, Operation, Stack, Variable};
use wormation_engine::{Edge, FlowDefinition, Node};
use wormation_nodes::{BuiltinOptions, MAIN, Registry};

#[sqlx::test(migrations = false)]
#[ignore = "needs Postgres (just test-db)"]
async fn fresh_db_v085_kv_runs_resume_on_shared_values(pool: PgPool) {
    use wormation_db::internal_tables::{Access, Authority};
    wormation_db::MIGRATOR
        .run_to(20270101140000, &pool)
        .await
        .unwrap();
    let tenant = DEFAULT_TENANT_ID;
    sqlx::query(
        "INSERT INTO kv_entries(tenant_id,manual,key,value,bytes,writer) VALUES
        ($1,true,'both','1',1,'user'),($1,false,'both','2',1,'workflow')",
    )
    .bind(tenant)
    .execute(&pool)
    .await
    .unwrap();
    let mut definition = alert_flow(1);
    definition.nodes[1] = node(
        "suppress",
        "core.kvStore",
        json!({"operation":"get","key":"both"}),
    );
    let flow = save(&pool, tenant, &definition).await;
    let mut ids = Vec::new();
    for _ in 0..3 {
        let start = Start {
            table_authority: Authority {
                access: Access::KvRead,
                actor: None,
            },
            ..Start::new("manual", RunMode::Manual)
        };
        ids.push(
            queue::enqueue(&pool, tenant, flow, start, &json!({}), None)
                .await
                .unwrap()
                .unwrap(),
        );
    }
    let interrupted = queue::claim_next(&pool, "v085").await.unwrap().unwrap();
    sqlx::query(
        "UPDATE runs SET heartbeat_at=now()-interval '100 sec' WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant)
    .bind(interrupted.id)
    .execute(&pool)
    .await
    .unwrap();
    let waiting = ids.iter().find(|id| **id != interrupted.id).unwrap();
    sqlx::query("UPDATE runs SET status='waiting',run_after=now() WHERE tenant_id=$1 AND id=$2")
        .bind(tenant)
        .bind(waiting)
        .execute(&pool)
        .await
        .unwrap();
    wormation_db::migrate(&pool, wormation_db::MigrationMode::Bootstrap)
        .await
        .unwrap();
    let upgraded = wormation_db::pool_options(5)
        .connect_with(pool.connect_options().as_ref().clone())
        .await
        .unwrap();
    assert_eq!(queue::requeue_stale(&upgraded, 60, 10).await.unwrap(), 1);
    let error = queue::claim_next(&pool, "v085").await.unwrap_err();
    assert!(error.to_string().contains("requires an upgraded worker"));
    for _ in 0..3 {
        let run = queue::claim_next(&upgraded, "new").await.unwrap().unwrap();
        let index = ids.iter().position(|id| *id == run.id).unwrap();
        ids.swap_remove(index);
        let items = finish(&upgraded, run).await;
        assert_eq!(items[0]["kv"]["value"], 2);
    }
    assert!(ids.is_empty());
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn kv_smoke_flow_runs_with_revision_checked_delete(pool: PgPool) {
    use wormation_app::bundles;
    use wormation_db::internal_tables::{Access, Authority};
    let pool = super::mapping::versioned_pool(pool).await;
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    registry.enable_versioned_writes();
    let bundle = bundles::decode(include_str!(
        "../../../../../examples/node-smoke-tests/79-kv-store.json"
    ))
    .unwrap();
    bundles::prepare_draft_import(bundle.flows.clone(), None, &[], &registry).unwrap();
    let tenant = DEFAULT_TENANT_ID;
    let flow = save(&pool, tenant, &bundle.flows[0].definition).await;
    let start = Start {
        table_authority: Authority {
            access: Access::KvWrite,
            actor: None,
        },
        ..Start::new("manual", RunMode::Manual)
    };
    let id = queue::enqueue(&pool, tenant, flow, start, &json!({}), None)
        .await
        .unwrap()
        .unwrap();
    let run = queue::claim_next(&pool, "kv-smoke").await.unwrap().unwrap();
    assert_eq!(
        run_once(&pool, &registry, LIMITS, run).await,
        Outcome::Succeeded
    );
    let output = async |node: &str| {
        queue::port_items(&pool, tenant, id, node, MAIN)
            .await
            .unwrap()
    };
    let written = output("write").await;
    let read = output("read").await;
    let removed = output("remove").await;
    assert!(written[0]["kv"].get("value").is_none());
    assert_eq!(read[0]["kv"]["revision"], written[0]["kv"]["revision"]);
    assert_eq!(read[0]["kv"]["value"], 50);
    assert_eq!(removed[0]["kv"], json!({"key":"smoke.79","deleted":true}));
    assert!(
        wormation_db::kv::get(&pool, tenant, "smoke.79")
            .await
            .unwrap()
            .is_none()
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn kv_exists_routes_unchanged_items_and_preserves_links(pool: PgPool) {
    let pool = wormation_db::pool_options(5)
        .connect_with(pool.connect_options().as_ref().clone())
        .await
        .unwrap();
    use wormation_db::internal_tables::{Access, Authority};
    use wormation_engine::state::{KV_KIND, KvAction, KvRequest};

    let tenant = DEFAULT_TENANT_ID;
    for (key, value) in [
        ("a", Value::Null),
        ("b", json!(false)),
        ("expired", json!(1)),
        ("live", json!(0)),
    ] {
        let request = KvRequest {
            key: key.into(),
            action: KvAction::Set {
                value_type: wormation_engine::state::KvType::Auto,
                value,
                ttl: None,
                preserve_expiry: false,
                condition: Condition::Always,
            },
        };
        wormation_db::kv::manage(&pool, tenant, request)
            .await
            .unwrap();
    }
    sqlx::query("UPDATE kv_entries SET expires_at=now() WHERE tenant_id=$1 AND key='expired'")
        .bind(tenant)
        .execute(&pool)
        .await
        .unwrap();
    let input = json!([
        {"id":"A","key":"a","kv":{"keep":true}}, {"id":"B","key":"absent"},
        {"id":"C","key":"a"}, {"id":"D","key":"expired"},
        {"id":"E","key":"b"}, {"id":"F","key":"live"}
    ]);
    let hits = [
        input[0].clone(),
        input[2].clone(),
        input[4].clone(),
        input[5].clone(),
    ];
    let misses = [input[1].clone(), input[3].clone()];
    for (mode, pass, expected) in [
        (
            "branches",
            "exists",
            vec![("true", &hits[..]), ("false", &misses[..])],
        ),
        ("filter", "exists", vec![(MAIN, &hits[..])]),
        ("filter", "notExists", vec![(MAIN, &misses[..])]),
    ] {
        let mut definition = FlowDefinition {
            nodes: vec![
                node("start", "trigger.start", json!({})),
                node(
                    "check",
                    KV_KIND,
                    json!({
                        "operation":"exists","key":"{{ $json.key }}","existsOutput":mode,"passWhen":pass
                    }),
                ),
            ],
            edges: vec![Edge::new("start", "check")],
        };
        for (port, _) in &expected {
            let next = format!("next-{port}");
            definition.nodes.push(node(
                &next,
                "core.set",
                json!({
                    "assignments":[{"name":"origin","value":"{{ $('start').linked().id }}"}]
                }),
            ));
            definition
                .edges
                .push(Edge::new("check", &next).ports(port, MAIN));
        }
        assert!(wormation_app::internal_tables::require_author(&definition, Access::Read).is_err());
        let flow = save(&pool, tenant, &definition).await;
        let start = Start {
            table_authority: Authority {
                access: Access::KvRead,
                actor: None,
            },
            ..Start::new("manual", RunMode::Manual)
        };
        let id = queue::enqueue(&pool, tenant, flow, start, &input, None)
            .await
            .unwrap()
            .unwrap();
        let run = queue::claim_next(&pool, "kv-exists")
            .await
            .unwrap()
            .unwrap();
        let token = run.claim();
        assert_eq!(execute_parallel(&pool, run).await, Outcome::Succeeded);
        for (port, items) in expected {
            let output = queue::port_items(&pool, tenant, id, "check", port)
                .await
                .unwrap();
            assert_eq!(output.as_slice(), items);
            let linked = queue::port_items(&pool, tenant, id, &format!("next-{port}"), MAIN)
                .await
                .unwrap();
            assert_eq!(linked.len(), items.len());
            for (row, original) in linked.iter().zip(items) {
                assert_eq!(row["origin"], original["id"]);
            }
        }
        queue::finish(&pool, token, RunStatus::Succeeded, None)
            .await
            .unwrap();
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn kv_get_value_only_preserves_items_and_native_values(pool: PgPool) {
    use wormation_db::internal_tables::{Access, Authority};
    use wormation_engine::state::{KV_KIND, KvAction, KvRequest, KvType};
    let pool = super::mapping::versioned_pool(pool).await;
    let tenant = DEFAULT_TENANT_ID;
    let mut input = Vec::new();
    let mut expected = Vec::new();
    for (key, kind, value) in [
        ("text", KvType::Text, json!("00123")),
        ("flag", KvType::Boolean, json!(false)),
        ("count", KvType::Number, json!(0)),
        ("empty", KvType::Null, Value::Null),
        ("array", KvType::Array, json!([1, null, false])),
        ("object", KvType::Object, json!({"value":3,"found":false})),
        ("day", KvType::Date, json!("2028-02-29")),
        (
            "time",
            KvType::Datetime,
            json!("2028-02-29T10:00:00.123456"),
        ),
        ("expired", KvType::Text, json!("old")),
    ] {
        let request = KvRequest {
            key: key.into(),
            action: KvAction::Set {
                value: value.clone(),
                value_type: kind,
                ttl: None,
                preserve_expiry: false,
                condition: Condition::Always,
            },
        };
        wormation_db::kv::manage(&pool, tenant, request)
            .await
            .unwrap();
        input.push(json!({"key":key,"kv":"keep","result":"stale"}));
        let result = if key == "expired" { Value::Null } else { value };
        expected.push(json!({"key":key,"kv":"keep","result":result}));
    }
    sqlx::query("UPDATE kv_entries SET expires_at=now() WHERE tenant_id=$1 AND key='expired'")
        .bind(tenant)
        .execute(&pool)
        .await
        .unwrap();
    input.push(json!({"key":"missing"}));
    expected.push(json!({"key":"missing","result":null}));
    input.push(json!({"key":"flag"}));
    expected.push(json!({"key":"flag","result":false}));
    let mut definition = alert_flow(1);
    definition.nodes[1] = node(
        "suppress",
        KV_KIND,
        json!({
            "operation":"get", "key":"{{ $json.key }}", "getOutput":"value", "resultField":"result"
        }),
    );
    let flow = save(&pool, tenant, &definition).await;
    let start = Start {
        table_authority: Authority {
            access: Access::KvRead,
            actor: None,
        },
        ..Start::new("manual", RunMode::Manual)
    };
    queue::enqueue(&pool, tenant, flow, start, &Value::Array(input), None)
        .await
        .unwrap()
        .unwrap();
    let run = queue::claim_next(&pool, "kv-value").await.unwrap().unwrap();
    assert_eq!(finish(&pool, run).await, expected);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn kv_get_default_waits_for_value_only_workers(pool: PgPool) {
    use wormation_app::flows::{apply_for_workers, require_capabilities};
    use wormation_db::workers;
    use wormation_engine::state::{KV_KIND, KV_VALUE_ONLY_CAPABILITY};
    let pool = super::mapping::versioned_pool(pool).await;
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    registry.enable_versioned_writes();
    let old = Uuid::new_v4();
    for id in [old, Uuid::new_v4()] {
        let mut capabilities = registry.capabilities();
        if id == old {
            capabilities.retain(|c| c != KV_VALUE_ONLY_CAPABILITY);
        }
        workers::heartbeat(&pool, id, "test", "1", None, "", None)
            .await
            .unwrap();
        workers::report_capabilities(&pool, id, &capabilities)
            .await
            .unwrap();
    }
    let mut definition = alert_flow(1);
    definition.nodes[1] = node("suppress", KV_KIND, json!({"key":"foo"}));
    require_capabilities(&pool, &definition).await.unwrap();
    definition.nodes[1].config["getOutput"] = json!("value");
    assert!(require_capabilities(&pool, &definition).await.is_err());
    workers::stop(&pool, old).await.unwrap();
    require_capabilities(&pool, &definition).await.unwrap();
    let patch = serde_json::from_value(json!([
        {"op":"add_node","type":KV_KIND,"after":"suppress","config":{"key":"foo"}},
        {"op":"add_node","type":KV_KIND,"config":{"key":"foo","getOutput":"full"}}
    ]))
    .unwrap();
    apply_for_workers(&pool, &registry, &mut String::new(), &mut definition, patch)
        .await
        .unwrap();
    assert_eq!(definition.nodes[2].config["getOutput"], "value");
    assert_eq!(definition.nodes[3].config["getOutput"], "full");
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn kv_workers_share_typed_values_and_fence_access(pool: PgPool) {
    let legacy = pool;
    let pool = wormation_db::pool_options(5)
        .connect_with(legacy.connect_options().as_ref().clone())
        .await
        .unwrap();
    use wormation_db::internal_tables::{Access, Authority};
    let tenant = DEFAULT_TENANT_ID;
    let mut definition = alert_flow(1);
    definition.nodes[1] = node(
        "suppress",
        "core.kvStore",
        json!({
            "operation":"set","key":"product:{{ $json.id }}","value":"{{ $json.price }}","ttlSeconds":"3600"
        }),
    );
    let writer = save(&pool, tenant, &definition).await;
    let enqueue_kv = async |flow, access, input: Value| {
        let start = Start {
            table_authority: Authority {
                access,
                actor: None,
            },
            ..Start::new("manual", RunMode::Manual)
        };
        queue::enqueue(&pool, tenant, flow, start, &input, None)
            .await
            .unwrap()
            .unwrap()
    };
    enqueue_kv(
        writer,
        Access::KvWrite,
        json!([{"id":1,"price":false},{"id":2,"price":{"n":0}}]),
    )
    .await;
    assert!(queue::claim_next(&legacy, "old-kv").await.is_err());
    let first = queue::claim_next(&pool, "kv-a").await.unwrap().unwrap();
    let saved = finish(&pool, first).await;
    assert_eq!(saved[0]["kv"]["key"], "product:1");
    definition.nodes[1].config = json!({"operation":"get","key":"product:{{ $json.id }}"});
    let reader = save(&pool, tenant, &definition).await;
    sqlx::query(
        "UPDATE flow_versions SET internal_table_access=$3 WHERE tenant_id=$1 AND flow_id=$2",
    )
    .bind(tenant)
    .bind(reader)
    .bind(Access::KvRead.code())
    .execute(&pool)
    .await
    .unwrap();
    enqueue(
        &pool,
        tenant,
        reader,
        RunMode::Trigger,
        &json!([{"id":2},{"id":1},{"id":3,"kv":{"found":true,"value":"stale"}}]),
    )
    .await;
    let second = queue::claim_next(&pool, "kv-b").await.unwrap().unwrap();
    let values = finish(&pool, second).await;
    assert_eq!(values[0]["kv"]["value"], json!({"n":0}));
    assert_eq!(values[1]["kv"]["value"], false);
    assert_eq!(values[2]["kv"]["found"], false);
    assert_eq!(values[2]["kv"]["value"], Value::Null);
    assert_eq!(values[2]["id"], 3);
    definition.nodes[1] = node(
        "suppress",
        "core.set",
        json!({"assignments":[
            {"name":"result","value":"{{ kv('product:2').n ?? 99 }}","type":"number"},
            {"name":"again","value":"{{ kv('product:2').n }}","type":"number"},
            {"name":"flag","value":"{{ kv('product:1') }}","type":"boolean"}
        ]}),
    );
    assert!(wormation_app::internal_tables::require_author(&definition, Access::Write).is_err());
    let inline = save(&pool, tenant, &definition).await;
    enqueue_kv(inline, Access::KvRead, Value::Array(vec![json!({}); 100])).await;
    let third = queue::claim_next(&pool, "kv-a").await.unwrap().unwrap();
    // PostgreSQL reports plan executions per connection. Use a fresh pool
    // and hold every connection while summing so none gets counted twice.
    let measured = sqlx::postgres::PgPoolOptions::new()
        .max_connections(4)
        .connect_with(pool.connect_options().as_ref().clone())
        .await
        .unwrap();
    let results = finish(&measured, third).await;
    assert_eq!(results.len(), 100);
    for row in results {
        assert_eq!(row["result"].as_f64(), Some(0.0));
        assert_eq!(row["result"], row["again"]);
        assert_eq!(row["flag"], false);
    }
    let mut connections = Vec::new();
    let mut reads = 0;
    for _ in 0..4 {
        let mut connection = measured.acquire().await.unwrap();
        reads += sqlx::query_scalar::<_, i64>(
            "SELECT coalesce(sum(generic_plans+custom_plans),0)::bigint
            FROM pg_prepared_statements WHERE statement LIKE 'SELECT key,value FROM kv_entries%'",
        )
        .fetch_one(&mut *connection)
        .await
        .unwrap();
        connections.push(connection);
    }
    assert_eq!(reads, 1);
    drop(connections);
    measured.close().await;

    // Both the trigger and the pinned step must run without touching KV.
    definition.nodes[1]
        .pin_data
        .insert(MAIN.into(), vec![json!({"result":"pinned"})]);
    let pinned = save(&pool, tenant, &definition).await;
    enqueue_kv(pinned, Access::KvRead, json!({})).await;
    let run = queue::claim_next(&pool, "kv-a").await.unwrap().unwrap();
    let mut lock = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE kv_entries IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .unwrap();
    assert_eq!(finish(&pool, run).await[0]["result"], "pinned");
    lock.rollback().await.unwrap();

    // A conflict on the second key must also roll back the first write.
    definition.nodes[1] = node(
        "suppress",
        "core.kvStore",
        json!({
            "operation":"set","condition":"absent","key":"product:{{ $json.id }}","value":"1"
        }),
    );
    let create = save(&pool, tenant, &definition).await;
    enqueue_kv(create, Access::KvWrite, json!([{"id":3},{"id":1}])).await;
    let run = queue::claim_next(&pool, "kv-a").await.unwrap().unwrap();
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let token = run.claim();
    let result = run_once(&pool, &registry, LIMITS, run).await;
    assert!(
        matches!(&result,Outcome::Failed(e) if e.contains("kv.conflict")),
        "{result:?}"
    );
    queue::finish(&pool, token, RunStatus::Failed, None)
        .await
        .unwrap();
    let product = || wormation_db::kv::get(&pool, tenant, "product:3");
    assert!(product().await.unwrap().is_none());

    let id = enqueue_kv(create, Access::KvWrite, json!({"id":3})).await;
    let cancelled = queue::claim_next(&pool, "kv-a").await.unwrap().unwrap();
    runs::request_cancel(&pool, tenant, id).await.unwrap();
    let token = cancelled.claim();
    assert_eq!(
        run_once(&pool, &registry, LIMITS, cancelled).await,
        Outcome::Cancelled
    );
    queue::finish(&pool, token, RunStatus::Cancelled, None)
        .await
        .unwrap();
    assert!(product().await.unwrap().is_none());

    // Make the result exceed the checkpoint budget after staging the write.
    enqueue_kv(create, Access::KvWrite, json!({"id":3})).await;
    let run = queue::claim_next(&pool, "kv-a").await.unwrap().unwrap();
    let token = run.claim();
    let limits = super::Limits {
        max_node_output_bytes: 30,
        ..LIMITS
    };
    let result = run_once(&pool, &registry, limits, run).await;
    assert!(
        matches!(&result,Outcome::Failed(e) if e.contains("state.quota")),
        "{result:?}"
    );
    queue::finish(&pool, token, RunStatus::Failed, None)
        .await
        .unwrap();
    assert!(product().await.unwrap().is_none());

    let id = enqueue_kv(create, Access::KvWrite, json!({"id":3})).await;
    let run = queue::claim_next(&pool, "kv-a").await.unwrap().unwrap();
    assert_eq!(execute_parallel(&pool, run).await, Outcome::Succeeded);
    let revision = product().await.unwrap().unwrap().metadata.revision;
    sqlx::query(
        "UPDATE runs SET heartbeat_at=now()-interval '100 sec' WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant)
    .bind(id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(queue::requeue_stale(&pool, 60, 10).await.unwrap(), 1);
    let resumed = queue::claim_next(&pool, "kv-b").await.unwrap().unwrap();
    assert_eq!(
        finish(&pool, resumed).await[0]["kv"]["revision"],
        revision.to_string()
    );

    let mut definition = alert_flow(1);
    definition.nodes[1] = node(
        "suppress",
        "core.kvStore",
        json!({
            "operation":"delete","condition":"revision","key":"product:3","revision":revision
        }),
    );
    let delete = save(&pool, tenant, &definition).await;
    enqueue_kv(delete, Access::KvWrite, json!({})).await;
    let run = queue::claim_next(&pool, "kv-a").await.unwrap().unwrap();
    assert_eq!(finish(&pool, run).await[0]["kv"]["deleted"], true);
    assert!(product().await.unwrap().is_none());
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn manual_and_triggered_kv_writes_compete_for_one_revision(pool: PgPool) {
    use wormation_db::internal_tables::{Access, Authority};
    let pool = wormation_db::pool_options(6)
        .connect_with(pool.connect_options().as_ref().clone())
        .await
        .unwrap();
    let tenant = DEFAULT_TENANT_ID;
    let access = Access::KvWrite;
    let mut definition = alert_flow(1);
    let mut config = json!({"operation":"set","condition":"absent","key":"race","valueType":"text","value":"{{ $json.writer }}"});
    for _ in 0..2 {
        definition.nodes[1] = node("suppress", "core.kvStore", config.clone());
        let flow = save(&pool, tenant, &definition).await;
        sqlx::query(
            "UPDATE flow_versions SET internal_table_access=$3 WHERE tenant_id=$1 AND flow_id=$2",
        )
        .bind(tenant)
        .bind(flow)
        .bind(access.code())
        .execute(&pool)
        .await
        .unwrap();
        let manual = Start {
            table_authority: Authority {
                access,
                actor: None,
            },
            ..Start::new("manual", RunMode::Manual)
        };
        queue::enqueue(
            &pool,
            tenant,
            flow,
            manual,
            &json!({"writer":"manual"}),
            None,
        )
        .await
        .unwrap()
        .unwrap();
        enqueue(
            &pool,
            tenant,
            flow,
            RunMode::Trigger,
            &json!({"writer":"trigger"}),
        )
        .await;
        let a = queue::claim_next(&pool, "a").await.unwrap().unwrap();
        let b = queue::claim_next(&pool, "b").await.unwrap().unwrap();
        let claims = [a.claim(), b.claim()];
        // Race two workers, each using the serial executor so both return their
        // outcome to this caller for the usual queue::finish step.
        let outcomes = tokio::join!(super::execute(&pool, a), super::execute(&pool, b));
        let entry = wormation_db::kv::get(&pool, tenant, "race")
            .await
            .unwrap()
            .unwrap();
        let winner = match outcomes {
            (Outcome::Succeeded, Outcome::Failed(e)) if e.contains("kv.conflict") => 0,
            (Outcome::Failed(e), Outcome::Succeeded) if e.contains("kv.conflict") => 1,
            other => panic!("unexpected write outcomes: {other:?}"),
        };
        assert_eq!(entry.value, ["manual", "trigger"][winner]);
        queue::finish(&pool, claims[winner], RunStatus::Succeeded, None)
            .await
            .unwrap();
        queue::finish(&pool, claims[1 - winner], RunStatus::Failed, None)
            .await
            .unwrap();
        config["condition"] = json!("revision");
        config["revision"] = json!(entry.metadata.revision);
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn triggered_child_reads_and_deletes_manual_kv_write(pool: PgPool) {
    use wormation_db::internal_tables::{Access, Authority};
    let pool = wormation_db::pool_options(5)
        .connect_with(pool.connect_options().as_ref().clone())
        .await
        .unwrap();
    let tenant = DEFAULT_TENANT_ID;
    let mut definition = alert_flow(1);
    let key = "orders.pageSize";
    let manual = async |config: Value| {
        let mut flow = alert_flow(1);
        flow.nodes[1] = node("suppress", "core.kvStore", config);
        let id = save(&pool, tenant, &flow).await;
        let start = Start {
            table_authority: Authority {
                access: Access::KvWrite,
                actor: None,
            },
            ..Start::new("manual", RunMode::Manual)
        };
        queue::enqueue(&pool, tenant, id, start, &json!({}), None)
            .await
            .unwrap()
            .unwrap();
        finish(
            &pool,
            queue::claim_next(&pool, "manual").await.unwrap().unwrap(),
        )
        .await
    };
    for (kind, input) in [
        ("date", "2028-02-29"),
        ("datetime", "2028-02-29T09:30:00.123456"),
    ] {
        manual(json!({"operation":"set","key":key,"valueType":kind,"value":input})).await;
        let entry = wormation_db::kv::get(&pool, tenant, key)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(entry.metadata.kind, kind);
        assert_eq!(entry.value, input);
    }
    manual(json!({"operation":"set","key":key,"valueType":"null"})).await;
    let read = json!({"operation":"get","key":key});
    let stored_null = manual(read.clone()).await;
    assert_eq!(stored_null[0]["kv"]["found"], true);
    assert!(stored_null[0]["kv"]["value"].is_null());
    manual(json!({"operation":"set","key":key,"valueType":"number","value":"75"})).await;

    definition.nodes[0] = node("start", "trigger.subflow", json!({}));
    definition.nodes[1] = node("suppress", "core.kvStore", read.clone());
    definition.nodes.push(node("remove","core.kvStore",json!({
        "operation":"delete","key":key,"condition":"revision","revision":"{{ $json.kv.revision }}","resultField":"removed"
    })));
    definition.edges.push(Edge::new("suppress", "remove"));
    let child = save(&pool, tenant, &definition).await;
    sqlx::query(
        "UPDATE flow_versions SET internal_table_access=$3 WHERE tenant_id=$1 AND flow_id=$2",
    )
    .bind(tenant)
    .bind(child)
    .bind(Access::KvWrite.code())
    .execute(&pool)
    .await
    .unwrap();
    let parent = super::save_subflow_test(&pool, &super::call_definition(child, true)).await;
    enqueue(
        &pool,
        tenant,
        parent,
        RunMode::Trigger,
        &json!([{"number":1}]),
    )
    .await;
    let run = queue::claim_next(&pool, "parent").await.unwrap().unwrap();
    assert_eq!(super::execute(&pool, run).await, Outcome::Suspended);
    let run = queue::claim_next(&pool, "child").await.unwrap().unwrap();
    assert_eq!(run.flow_id, child);
    let claim = run.claim();
    assert_eq!(super::execute(&pool, run).await, Outcome::Succeeded);
    queue::finish(&pool, claim, RunStatus::Succeeded, None)
        .await
        .unwrap();
    let run = queue::claim_next(&pool, "parent").await.unwrap().unwrap();
    let claim = run.claim();
    assert_eq!(super::execute(&pool, run).await, Outcome::Succeeded);
    let output = queue::port_items(&pool, tenant, claim.id, "call", MAIN)
        .await
        .unwrap();
    assert_eq!(output[0]["kv"]["value"], 75);
    assert_eq!(output[0]["removed"]["deleted"], true);
    queue::finish(&pool, claim, RunStatus::Succeeded, None)
        .await
        .unwrap();
    assert_eq!(manual(read).await[0]["kv"]["found"], false);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn variable_workers_increment_once_per_batch(pool: PgPool) {
    let tenant = DEFAULT_TENANT_ID;
    let mut definition = alert_flow(1);
    definition.nodes[1] = node(
        "suppress",
        "core.variable",
        json!({"name":"counter","scope":"tenant","operation":"increment"}),
    );
    let flow = save(&pool, tenant, &definition).await;
    for _ in 0..100 {
        enqueue(
            &pool,
            tenant,
            flow,
            RunMode::Manual,
            &json!([{"id":1},{"id":2}]),
        )
        .await;
    }
    let worker = |worker: &'static str| {
        let pool = pool.clone();
        async move {
            let mut numbers = Vec::new();
            while let Some(run) = queue::claim_next(&pool, worker).await.unwrap() {
                let rows = finish(&pool, run).await;
                assert_eq!(rows.len(), 2);
                assert_eq!(rows[0]["variable"], rows[1]["variable"]);
                numbers.push(rows[0]["variable"]["value"].as_i64().unwrap());
            }
            numbers
        }
    };
    let (mut a, b) = tokio::join!(worker("a"), worker("b"));
    a.extend(b);
    a.sort_unstable();
    assert_eq!(a, (1..=100).collect::<Vec<_>>());
    let owner = Owner {
        tenant,
        flow: None,
        manual: true,
    };
    for other in [
        Owner {
            manual: false,
            ..owner
        },
        Owner {
            flow: Some(flow),
            ..owner
        },
    ] {
        assert_eq!(
            state::manage(&pool, other, "counter", Variable::Get)
                .await
                .unwrap()["found"],
            false
        );
    }
    let stale = state::manage(&pool, owner, "counter", Variable::Delete(Condition::Always))
        .await
        .unwrap();
    let now = state::manage(
        &pool,
        owner,
        "counter",
        Variable::Set(Value::Null, Condition::Absent),
    )
    .await
    .unwrap();
    assert_eq!(now["found"], true);
    assert_eq!(now["value"], Value::Null);
    assert!(matches!(
        state::manage(
            &pool,
            owner,
            "counter",
            Variable::Delete(Condition::Revision(
                stale["revision"].as_str().unwrap().into()
            ))
        )
        .await,
        Err(state::Error::Conflict)
    ));
    assert!(matches!(
        state::manage(&pool, owner, "counter", Variable::Increment(1)).await,
        Err(state::Error::Type)
    ));
    assert!(
        state::manage(
            &pool,
            owner,
            "huge",
            Variable::Set(json!("é".repeat(8192)), Condition::Always)
        )
        .await
        .is_err()
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn variable_stack_fences_and_terminal_cleanup(pool: PgPool) {
    let tenant = DEFAULT_TENANT_ID;
    let flow = save(&pool, tenant, &alert_flow(1)).await;
    for status in [
        RunStatus::Succeeded,
        RunStatus::Failed,
        RunStatus::Cancelled,
    ] {
        let id = enqueue(&pool, tenant, flow, RunMode::Manual, &json!({})).await;
        let claim = queue::claim_next(&pool, "a")
            .await
            .unwrap()
            .unwrap()
            .claim();
        let apply = |action: Stack| {
            let pool = pool.clone();
            async move {
                let mut tx = pool.begin().await.unwrap();
                let result = state::execute(
                    &mut tx,
                    tenant,
                    flow,
                    claim,
                    "main",
                    Operation::Stack(action),
                )
                .await
                .unwrap();
                tx.commit().await.unwrap();
                result
            }
        };
        assert_eq!(apply(Stack::Push(json!("A"))).await["depth"], 1);
        assert_eq!(apply(Stack::Push(Value::Null)).await["depth"], 2);
        let mut tx = pool.begin().await.unwrap();
        state::execute(
            &mut tx,
            tenant,
            flow,
            claim,
            "main",
            Operation::Stack(Stack::Pop),
        )
        .await
        .unwrap();
        state::execute(
            &mut tx,
            tenant,
            flow,
            claim,
            "counter",
            Operation::Variable {
                tenant: false,
                action: Variable::Increment(1),
            },
        )
        .await
        .unwrap();
        tx.rollback().await.unwrap();
        assert_eq!(
            state::manage(
                &pool,
                Owner {
                    tenant,
                    flow: Some(flow),
                    manual: true
                },
                "counter",
                Variable::Get
            )
            .await
            .unwrap()["found"],
            false
        );
        for _ in 0..2 {
            assert_eq!(
                apply(Stack::Peek).await,
                json!({"found":true,"value":null,"depth":2})
            );
        }
        assert_eq!(
            apply(Stack::Pop).await,
            json!({"found":true,"value":null,"depth":1})
        );
        let (a, b) = tokio::join!(apply(Stack::Pop), apply(Stack::Pop));
        assert_ne!(a["found"], b["found"]);
        assert_eq!(if a["found"] == true { a } else { b }["value"], "A");
        apply(Stack::Push(json!([1, 2]))).await;
        assert_eq!(apply(Stack::Size).await["depth"], 1);
        assert_eq!(apply(Stack::Clear).await["depth"], 0);
        apply(Stack::Push(json!(1))).await;
        queue::finish(&pool, claim, status, None).await.unwrap();
        let left: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM stack_entries WHERE tenant_id=$1 AND run_id=$2",
        )
        .bind(tenant)
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(left, 0);
        let mut tx = pool.begin().await.unwrap();
        assert!(matches!(
            state::execute(
                &mut tx,
                tenant,
                flow,
                claim,
                "main",
                Operation::Stack(Stack::Pop)
            )
            .await,
            Err(state::Error::Lost)
        ));
    }
}

fn dedup(id: &str, generation: i32) -> Node {
    node(
        id,
        "core.deduplicate",
        json!({
            "scope": "acrossRuns",
            "key": "{{ $json.alert }}",
            "ttlSeconds": 3600,
            "stateGeneration": generation,
        }),
    )
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn variable_checkpoint_reclaim_and_quota(pool: PgPool) {
    let tenant = DEFAULT_TENANT_ID;
    let mut definition = alert_flow(1);
    definition.nodes[1] = node(
        "suppress",
        "core.variable",
        json!({"name":"cursor","operation":"increment"}),
    );
    let flow = save(&pool, tenant, &definition).await;
    let owner = Owner {
        tenant,
        flow: Some(flow),
        manual: true,
    };
    let first = enqueue(&pool, tenant, flow, RunMode::Manual, &json!({})).await;
    let run = queue::claim_next(&pool, "a").await.unwrap().unwrap();
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let token = run.claim();
    let outcome = run_once(
        &pool,
        &registry,
        super::Limits {
            max_node_output_bytes: 30,
            ..LIMITS
        },
        run,
    )
    .await;
    assert!(matches!(outcome, Outcome::Failed(_)));
    assert_eq!(
        state::manage(&pool, owner, "cursor", Variable::Get)
            .await
            .unwrap()["found"],
        false
    );
    queue::finish(&pool, token, RunStatus::Failed, None)
        .await
        .unwrap();
    let id = enqueue(&pool, tenant, flow, RunMode::Manual, &json!({})).await;
    let run = queue::claim_next(&pool, "a").await.unwrap().unwrap();
    assert_eq!(execute_parallel(&pool, run).await, Outcome::Succeeded);
    sqlx::query(
        "UPDATE runs SET heartbeat_at=now()-interval '100 sec' WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant)
    .bind(id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(queue::requeue_stale(&pool, 60, 10).await.unwrap(), 1);
    let resumed = queue::claim_next(&pool, "b").await.unwrap().unwrap();
    assert_eq!(finish(&pool, resumed).await[0]["variable"]["value"], 1);
    sqlx::query("DELETE FROM runs WHERE tenant_id=$1 AND id=ANY($2)")
        .bind(tenant)
        .bind(vec![first, id])
        .execute(&pool)
        .await
        .unwrap();
    let input = Value::Array(vec![json!({}); 1000]);
    let result = run_on(&pool, "c", tenant, flow, RunMode::Manual, &input).await;
    assert_eq!(result.len(), 1000);
    assert!(result.iter().all(|row| row["variable"]["value"] == 2));
    sqlx::query("INSERT INTO workflow_variables(tenant_id,flow_id,manual,name,value,bytes,writer) SELECT $1,$2,false,'k'||i,'1',1,'user' FROM generate_series(1,254) i")
        .bind(tenant).bind(flow).execute(&pool).await.unwrap();
    let (a, b) = tokio::join!(
        state::manage(&pool, owner, "x", Variable::Increment(1)),
        state::manage(&pool, owner, "y", Variable::Increment(1))
    );
    assert_ne!(a.is_ok(), b.is_ok());
    assert_eq!(
        state::manage(&pool, owner, "cursor", Variable::Increment(1))
            .await
            .unwrap()["value"],
        3
    );
    let foreign: Uuid = sqlx::query_scalar(
        "INSERT INTO tenants(slug,name) VALUES ('other-state','Other') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(matches!(
        state::manage(
            &pool,
            Owner {
                tenant: foreign,
                ..owner
            },
            "cursor",
            Variable::Get
        )
        .await,
        Err(state::Error::Missing)
    ));
    let isolated = Owner {
        tenant: foreign,
        flow: None,
        manual: true,
    };
    assert_eq!(
        state::manage(&pool, isolated, "cursor", Variable::Increment(1))
            .await
            .unwrap()["value"],
        1
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn variable_stack_reclaim_wait_cancel_and_quotas(pool: PgPool) {
    let tenant = DEFAULT_TENANT_ID;
    let mut definition = alert_flow(1);
    definition.nodes[1] = node(
        "suppress",
        "core.stack",
        json!({"operation":"push","value":"{{ $json.id }}"}),
    );
    let flow = save(&pool, tenant, &definition).await;
    let id = enqueue(&pool, tenant, flow, RunMode::Manual, &json!({"id":"A"})).await;
    let run = queue::claim_next(&pool, "worker").await.unwrap().unwrap();
    let old = run.claim();
    assert_eq!(execute_parallel(&pool, run).await, Outcome::Succeeded);
    sqlx::query(
        "UPDATE runs SET heartbeat_at=now()-interval '100 sec' WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant)
    .bind(id)
    .execute(&pool)
    .await
    .unwrap();
    queue::requeue_stale(&pool, 60, 10).await.unwrap();
    let next = queue::claim_next(&pool, "replacement")
        .await
        .unwrap()
        .unwrap();
    let claim = next.claim();
    assert_eq!(execute_parallel(&pool, next).await, Outcome::Succeeded);
    let mut tx = pool.begin().await.unwrap();
    assert!(matches!(
        state::execute(
            &mut tx,
            tenant,
            flow,
            old,
            "main",
            Operation::Stack(Stack::Clear)
        )
        .await,
        Err(state::Error::Lost)
    ));
    let top = state::execute(
        &mut tx,
        tenant,
        flow,
        claim,
        "main",
        Operation::Stack(Stack::Peek),
    )
    .await
    .unwrap();
    assert_eq!(top, json!({"found":true,"value":"A","depth":1}));
    for i in 1..32 {
        state::execute(
            &mut tx,
            tenant,
            flow,
            claim,
            &format!("n{i}"),
            Operation::Stack(Stack::Push(Value::Null)),
        )
        .await
        .unwrap();
    }
    let push = Operation::Stack(Stack::Push(json!(1)));
    assert!(matches!(
        state::execute(&mut tx, tenant, flow, claim, "extra", push.clone()).await,
        Err(state::Error::Quota)
    ));
    state::execute(
        &mut tx,
        tenant,
        flow,
        claim,
        "n1",
        Operation::Stack(Stack::Clear),
    )
    .await
    .unwrap();
    state::execute(&mut tx, tenant, flow, claim, "extra", push)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    sqlx::query("UPDATE runs SET status='waiting' WHERE tenant_id=$1 AND id=$2")
        .bind(tenant)
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    runs::request_cancel(&pool, tenant, id).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM run_stacks WHERE tenant_id=$1 AND run_id=$2"
        )
        .bind(tenant)
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap(),
        0
    );
}

fn alert_flow(generation: i32) -> FlowDefinition {
    FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", Value::Null),
            dedup("suppress", generation),
        ],
        edges: vec![Edge::new("start", "suppress")],
    }
}

fn change_flow(forward_first: bool) -> FlowDefinition {
    let mut definition = alert_flow(1);
    definition.nodes[1].config["scope"] = json!("valueChanges");
    definition.nodes[1].config["forwardFirst"] = json!(forward_first);
    definition
}

#[test]
fn change_detection_requires_stop_on_error() {
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let mut definition = change_flow(false);
    definition.nodes[1].settings.on_error = wormation_engine::OnError::Continue;
    assert!(definition.validate(&registry).is_err());
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn dedup_never_expires_and_changes_track_an_independent_last_value(pool: PgPool) {
    let tenant = DEFAULT_TENANT_ID;
    let mut definition = alert_flow(1);
    definition.nodes[1].config["ttlSeconds"] = json!(0);
    let flow = save(&pool, tenant, &definition).await;
    let a = json!({"alert":"A"});
    let b = json!({"alert":"B"});
    let input = json!([a, a, b, b, a]);
    let live = RunMode::Trigger;
    assert_eq!(
        run_on(&pool, "worker", tenant, flow, live, &input).await,
        [a.clone(), b.clone()]
    );
    let permanent: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM workflow_dedup_keys WHERE tenant_id=$1 AND flow_id=$2
         AND expires_at='infinity'",
    )
    .bind(tenant)
    .bind(flow)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(permanent, 2);
    assert_eq!(workflow_state::prune_expired(&pool, 100).await.unwrap(), 0);

    // Same flow and node, different scope. The first A establishes the baseline.
    let changes = change_flow(false);
    for (mode, batch, expected) in [
        (live, input.clone(), vec![b.clone(), a.clone()]),
        (live, json!([a]), vec![]),
        (RunMode::Manual, json!([b]), vec![]),
        (live, json!([b, b]), vec![b.clone()]),
        (live, json!([b, a]), vec![a.clone()]),
    ] {
        queue::enqueue(
            &pool,
            tenant,
            flow,
            Start::new("alert", mode),
            &batch,
            Some(&changes),
        )
        .await
        .unwrap()
        .unwrap();
        let run = queue::claim_next(&pool, "worker").await.unwrap().unwrap();
        assert_eq!(finish(&pool, run).await, expected);
    }
    assert!(
        run_on(&pool, "worker", tenant, flow, live, &input)
            .await
            .is_empty()
    );
    assert_eq!(
        workflow_state::count_keys(&pool, tenant, flow, "suppress")
            .await
            .unwrap(),
        4
    );
    assert_eq!(
        workflow_state::clear_keys(&pool, tenant, flow, "suppress")
            .await
            .unwrap(),
        4
    );
    assert_eq!(
        workflow_state::count_keys(&pool, tenant, flow, "suppress")
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        run_on(&pool, "worker", tenant, flow, live, &input).await,
        [a, b]
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn dedup_changes_forward_first_once_across_workers_and_reset_on_clear(pool: PgPool) {
    let tenant = DEFAULT_TENANT_ID;
    let flow = save(&pool, tenant, &change_flow(true)).await;
    let input = json!([{"alert":1},{"alert":1}]);
    for _ in 0..2 {
        enqueue(&pool, tenant, flow, RunMode::Trigger, &input).await;
    }
    let a = queue::claim_next(&pool, "a").await.unwrap().unwrap();
    let b = queue::claim_next(&pool, "b").await.unwrap().unwrap();
    let (a, b) = tokio::join!(finish(&pool, a), finish(&pool, b));
    assert_eq!([a, b].concat(), [input[0].clone()]);
    assert_eq!(
        wormation_app::flows::clear_node_dedup_data(&pool, tenant, flow, "suppress")
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        run_on(&pool, "c", tenant, flow, RunMode::Trigger, &input).await,
        [input[0].clone()]
    );
}

async fn save(pool: &PgPool, tenant: Uuid, definition: &FlowDefinition) -> Uuid {
    let settings = FlowSettings {
        data_policy: Some(DataPolicy::None),
        parallel_nodes: true,
        ..Default::default()
    };
    definition
        .validate(&Registry::with_builtins(&BuiltinOptions::default()))
        .unwrap();
    flows::save(
        pool,
        tenant,
        flows::Save {
            id: None,
            name: "Alert suppression",
            definition,
            enabled: true,
            settings: Some(&settings),
            credentials: &[],
            registrations: &[],
        },
    )
    .await
    .unwrap()
    .unwrap()
    .id
}

async fn enqueue(pool: &PgPool, tenant: Uuid, flow: Uuid, mode: RunMode, input: &Value) -> Uuid {
    queue::enqueue(pool, tenant, flow, Start::new("alert", mode), input, None)
        .await
        .unwrap()
        .unwrap()
}

async fn run_on(
    pool: &PgPool,
    worker: &str,
    tenant: Uuid,
    flow: Uuid,
    mode: RunMode,
    input: &Value,
) -> Vec<Value> {
    let id = enqueue(pool, tenant, flow, mode, input).await;
    let run = queue::claim_next(pool, worker).await.unwrap().unwrap();
    assert_eq!(run.id, id);
    finish(pool, run).await
}

async fn finish(pool: &PgPool, run: queue::ClaimedRun) -> Vec<Value> {
    let id = run.id;
    let tenant = run.tenant_id;
    let token = run.claim();
    assert_eq!(execute_parallel(pool, run).await, Outcome::Succeeded);
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT parallel_nodes FROM runs WHERE tenant_id = $1 AND id = $2"
        )
        .bind(tenant)
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
    );
    let rows = queue::port_items(pool, tenant, id, "suppress", MAIN)
        .await
        .unwrap();
    queue::finish(pool, token, RunStatus::Succeeded, None)
        .await
        .unwrap();
    rows
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn parallel_alert_runs_claim_once_and_keep_state_after_history_is_deleted(pool: PgPool) {
    let tenant = DEFAULT_TENANT_ID;
    let flow = save(&pool, tenant, &alert_flow(1)).await;
    let input = json!([
        {"alert": "disk", "seq": 1}, {"alert": "disk", "seq": 2},
        {"alert": 7}, {"alert": "7"},
    ]);
    let first = enqueue(&pool, tenant, flow, RunMode::Trigger, &input).await;
    let second = enqueue(&pool, tenant, flow, RunMode::Trigger, &input).await;
    let a = queue::claim_next(&pool, "worker-a").await.unwrap().unwrap();
    let b = queue::claim_next(&pool, "worker-b").await.unwrap().unwrap();
    assert_ne!(a.id, b.id);
    let (a, b) = tokio::join!(finish(&pool, a), finish(&pool, b));
    let expected = vec![input[0].clone(), input[2].clone(), input[3].clone()];
    assert!((a == expected && b.is_empty()) || (b == expected && a.is_empty()));
    let before: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
        "SELECT max(expires_at) FROM workflow_dedup_keys WHERE tenant_id = $1 AND flow_id = $2",
    )
    .bind(tenant)
    .bind(flow)
    .fetch_one(&pool)
    .await
    .unwrap();
    for id in [first, second] {
        assert!(
            queue::port_items(&pool, tenant, id, "suppress", MAIN)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(runs::delete(&pool, tenant, id).await.unwrap());
    }
    assert!(
        run_on(&pool, "worker-c", tenant, flow, RunMode::Trigger, &input)
            .await
            .is_empty()
    );
    let after: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
        "SELECT max(expires_at) FROM workflow_dedup_keys WHERE tenant_id = $1 AND flow_id = $2",
    )
    .bind(tenant)
    .bind(flow)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(before, after, "a duplicate must not extend expiry");
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn dedup_state_isolated_by_tenant_flow_node_mode_and_generation_and_expires(pool: PgPool) {
    let tenant = DEFAULT_TENANT_ID;
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO tenants (slug, name) VALUES ('independent-alerts', 'Independent alerts') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let flow = save(&pool, tenant, &alert_flow(1)).await;
    let other_flow = save(&pool, other, &alert_flow(1)).await;
    let same_tenant_flow = save(&pool, tenant, &alert_flow(1)).await;
    let item = json!({"alert": "same"});
    let input = json!([item]);
    for (owner, selected, mode) in [
        (tenant, flow, RunMode::Manual),
        (tenant, flow, RunMode::Trigger),
        (other, other_flow, RunMode::Trigger),
        (tenant, same_tenant_flow, RunMode::Trigger),
    ] {
        assert_eq!(
            run_on(&pool, "worker", owner, selected, mode, &input)
                .await
                .as_slice(),
            std::slice::from_ref(&item)
        );
        assert!(
            run_on(&pool, "worker", owner, selected, mode, &input)
                .await
                .is_empty()
        );
    }
    let renamed = FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", Value::Null),
            dedup("renamed", 1),
        ],
        edges: vec![Edge::new("start", "renamed")],
    };
    let id = queue::enqueue(
        &pool,
        tenant,
        flow,
        Start::new("alert", RunMode::Trigger),
        &input,
        Some(&renamed),
    )
    .await
    .unwrap()
    .unwrap();
    let run = queue::claim_next(&pool, "worker").await.unwrap().unwrap();
    assert_eq!(run.id, id);
    let token = run.claim();
    assert_eq!(execute_parallel(&pool, run).await, Outcome::Succeeded);
    assert_eq!(
        queue::port_items(&pool, tenant, id, "renamed", MAIN)
            .await
            .unwrap()
            .as_slice(),
        std::slice::from_ref(&item)
    );
    queue::finish(&pool, token, RunStatus::Succeeded, None)
        .await
        .unwrap();

    let generation_two = alert_flow(2);
    let id = queue::enqueue(
        &pool,
        tenant,
        flow,
        Start::new("alert", RunMode::Trigger),
        &input,
        Some(&generation_two),
    )
    .await
    .unwrap()
    .unwrap();
    let run = queue::claim_next(&pool, "worker").await.unwrap().unwrap();
    assert_eq!(run.id, id);
    assert_eq!(
        finish(&pool, run).await.as_slice(),
        std::slice::from_ref(&item)
    );
    assert!(
        run_on(&pool, "worker", tenant, flow, RunMode::Trigger, &input)
            .await
            .is_empty()
    );

    sqlx::query(
        "UPDATE workflow_dedup_keys SET expires_at = now() - interval '1 second'
         WHERE tenant_id = $1 AND flow_id = $2 AND node_id = 'suppress' AND NOT manual AND generation = 1",
    )
    .bind(tenant)
    .bind(flow)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        run_on(&pool, "worker", tenant, flow, RunMode::Trigger, &input).await,
        [item]
    );
    assert!(
        run_on(&pool, "worker", other, other_flow, RunMode::Trigger, &input)
            .await
            .is_empty()
    );
    sqlx::query("UPDATE workflow_dedup_keys SET expires_at = now() WHERE tenant_id = $1")
        .bind(other)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(workflow_state::prune_expired(&pool, 1000).await.unwrap(), 1);
    assert_eq!(
        run_on(&pool, "worker", other, other_flow, RunMode::Trigger, &input).await,
        [json!({"alert": "same"})]
    );

    let id = enqueue(&pool, tenant, flow, RunMode::Trigger, &input).await;
    let original = queue::claim_next(&pool, "worker").await.unwrap().unwrap();
    assert_eq!(original.id, id);
    let mut tx = pool.begin().await.unwrap();
    assert!(matches!(
        workflow_state::claim_keys(
            &mut tx,
            workflow_state::DedupScope {
                tenant: other,
                flow: other_flow,
                claim: original.claim(),
                node: "suppress",
                generation: 1,
            },
            DedupPolicy::AcrossRuns { ttl_seconds: 3600 },
            &["\"forged\"".into()],
        )
        .await
        .unwrap(),
        workflow_state::DedupClaim::LostClaim
    ));
    tx.commit().await.unwrap();
    assert_eq!(
        run_on(
            &pool,
            "worker",
            other,
            other_flow,
            RunMode::Trigger,
            &json!([{"alert": "forged"}]),
        )
        .await,
        [json!({"alert": "forged"})]
    );
    queue::finish(&pool, original.claim(), RunStatus::Cancelled, None)
        .await
        .unwrap();
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn dedup_quotas_fail_a_claim_without_evicting_active_keys(pool: PgPool) {
    let tenant = DEFAULT_TENANT_ID;
    let flow = save(&pool, tenant, &alert_flow(1)).await;
    // One slot in the same generation belongs to the last-value baseline.
    sqlx::query(
        "INSERT INTO workflow_dedup_baselines (tenant_id,flow_id,node_id,manual,generation,digest)
         VALUES ($1,$2,'suppress',false,1,sha256('old'::bytea))",
    )
    .bind(tenant)
    .bind(flow)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO workflow_dedup_keys (tenant_id, flow_id, node_id, manual, generation, digest, expires_at)
         SELECT $1, $2, 'suppress', false, 1, sha256(convert_to(i::text, 'UTF8')), now() + interval '1 hour'
         FROM generate_series(1::bigint, $3) i",
    )
    .bind(tenant)
    .bind(flow)
    .bind(workflow_state::NODE_KEY_LIMIT - 1)
    .execute(&pool)
    .await
    .unwrap();
    assert!(
        run_on(
            &pool,
            "worker",
            tenant,
            flow,
            RunMode::Trigger,
            &json!([{"alert": 1}])
        )
        .await
        .is_empty()
    );
    enqueue(
        &pool,
        tenant,
        flow,
        RunMode::Trigger,
        &json!([{"alert": "new"}]),
    )
    .await;
    let first = queue::claim_next(&pool, "worker").await.unwrap().unwrap();
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    assert!(matches!(
        run_once(&pool, &registry, LIMITS, first).await,
        Outcome::Failed(error) if error.contains("10000 keys for this node")
    ));

    sqlx::query(
        "INSERT INTO workflow_dedup_keys (tenant_id, flow_id, node_id, manual, generation, digest, expires_at)
         SELECT $1, $2, 'other-' || (i / 10000), false, 1,
                sha256(convert_to(i::text, 'UTF8')), now() + interval '1 hour'
         FROM generate_series(1::bigint, $3) i",
    )
    .bind(tenant)
    .bind(flow)
    .bind(workflow_state::TENANT_KEY_LIMIT - workflow_state::NODE_KEY_LIMIT)
    .execute(&pool)
    .await
    .unwrap();
    queue::enqueue(
        &pool,
        tenant,
        flow,
        Start::new("alert", RunMode::Trigger),
        &json!([{"alert": "new"}]),
        Some(&alert_flow(2)),
    )
    .await
    .unwrap()
    .unwrap();
    let second = queue::claim_next(&pool, "worker").await.unwrap().unwrap();
    assert!(matches!(
        run_once(&pool, &registry, LIMITS, second).await,
        Outcome::Failed(error) if error.contains("tenant limit of 100000 keys")
    ));
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM workflow_dedup_keys WHERE tenant_id = $1")
            .bind(tenant)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(count, workflow_state::TENANT_KEY_LIMIT - 1);

    // At capacity, replacing the existing baseline still works, while
    // a new generation would consume another slot.
    for generation in [1, 2] {
        let mut changes = change_flow(false);
        changes.nodes[1].config["stateGeneration"] = json!(generation);
        let item = json!({"alert":"changed"});
        queue::enqueue(
            &pool,
            tenant,
            flow,
            Start::new("alert", RunMode::Trigger),
            &json!([item]),
            Some(&changes),
        )
        .await
        .unwrap()
        .unwrap();
        let run = queue::claim_next(&pool, "worker").await.unwrap().unwrap();
        if generation == 1 {
            assert_eq!(finish(&pool, run).await, [item]);
        } else {
            assert!(matches!(
                run_once(&pool, &registry, LIMITS, run).await,
                Outcome::Failed(error) if error.contains("tenant limit of 100000 keys")
            ));
        }
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn dedup_clear_resets_runs_across_modes_and_generations(pool: PgPool) {
    let tenant = DEFAULT_TENANT_ID;
    let flow = save(&pool, tenant, &alert_flow(1)).await;
    let input = json!([{"alert": "same"}]);
    let item = json!({"alert": "same"});
    for mode in [RunMode::Trigger, RunMode::Manual] {
        assert_eq!(
            run_on(&pool, "worker", tenant, flow, mode, &input)
                .await
                .as_slice(),
            std::slice::from_ref(&item)
        );
        assert!(
            run_on(&pool, "worker", tenant, flow, mode, &input)
                .await
                .is_empty()
        );
    }
    sqlx::query(
        "INSERT INTO workflow_dedup_keys
             (tenant_id, flow_id, node_id, manual, generation, digest, expires_at)
         VALUES
             ($1, $2, 'suppress', false, 2, sha256(convert_to('second-generation', 'UTF8')), now() + interval '1 hour'),
             ($1, $2, 'suppress', true, 1, sha256(convert_to('expired', 'UTF8')), now() - interval '1 second')",
    )
    .bind(tenant)
    .bind(flow)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        wormation_app::flows::count_node_dedup_data(&pool, tenant, flow, "suppress")
            .await
            .unwrap(),
        3
    );
    assert_eq!(
        wormation_app::flows::clear_node_dedup_data(&pool, tenant, flow, "suppress")
            .await
            .unwrap(),
        4
    );
    assert_eq!(
        wormation_app::flows::count_node_dedup_data(&pool, tenant, flow, "suppress")
            .await
            .unwrap(),
        0
    );
    let rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM workflow_dedup_keys WHERE tenant_id = $1 AND flow_id = $2",
    )
    .bind(tenant)
    .bind(flow)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(rows, 0);
    for mode in [RunMode::Trigger, RunMode::Manual] {
        assert_eq!(
            run_on(&pool, "worker", tenant, flow, mode, &input)
                .await
                .as_slice(),
            std::slice::from_ref(&item)
        );
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn dedup_clear_frees_node_quota(pool: PgPool) {
    let tenant = DEFAULT_TENANT_ID;
    let flow = save(&pool, tenant, &alert_flow(1)).await;
    sqlx::query(
        "INSERT INTO workflow_dedup_keys (tenant_id, flow_id, node_id, manual, generation, digest, expires_at)
         SELECT $1, $2, 'suppress', false, 1, sha256(convert_to(i::text, 'UTF8')), now() + interval '1 hour'
         FROM generate_series(1::bigint, $3) i",
    )
    .bind(tenant)
    .bind(flow)
    .bind(workflow_state::NODE_KEY_LIMIT)
    .execute(&pool)
    .await
    .unwrap();
    enqueue(
        &pool,
        tenant,
        flow,
        RunMode::Trigger,
        &json!([{"alert": "blocked"}]),
    )
    .await;
    let first = queue::claim_next(&pool, "worker").await.unwrap().unwrap();
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    assert!(matches!(
        run_once(&pool, &registry, LIMITS, first).await,
        Outcome::Failed(error) if error.contains("10000 keys for this node")
    ));

    assert_eq!(
        wormation_app::flows::clear_node_dedup_data(&pool, tenant, flow, "suppress")
            .await
            .unwrap(),
        workflow_state::NODE_KEY_LIMIT as u64
    );
    let accepted = run_on(
        &pool,
        "worker",
        tenant,
        flow,
        RunMode::Trigger,
        &json!([{"alert": "new"}]),
    )
    .await;
    assert_eq!(accepted, [json!({"alert": "new"})]);
    assert_eq!(
        wormation_app::flows::count_node_dedup_data(&pool, tenant, flow, "suppress")
            .await
            .unwrap(),
        1
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn dedup_clear_serializes_with_in_flight_claim(pool: PgPool) {
    let tenant = DEFAULT_TENANT_ID;
    let flow = save(&pool, tenant, &alert_flow(1)).await;
    let id = enqueue(&pool, tenant, flow, RunMode::Trigger, &json!({})).await;
    let run = queue::claim_next(&pool, "worker").await.unwrap().unwrap();
    assert_eq!(run.id, id);
    let claim = run.claim();
    let mut tx = pool.begin().await.unwrap();
    assert!(matches!(
        workflow_state::claim_keys(
            &mut tx,
            workflow_state::DedupScope {
                tenant,
                flow,
                claim,
                node: "suppress",
                generation: 1,
            },
            DedupPolicy::AcrossRuns { ttl_seconds: 3600 },
            &["\"locked\"".into()],
        )
        .await
        .unwrap(),
        workflow_state::DedupClaim::Accepted(positions) if positions == [0]
    ));
    let mut clearing = tokio::spawn({
        let pool = pool.clone();
        async move { wormation_db::workflow_state::clear_keys(&pool, tenant, flow, "suppress").await }
    });
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(200), &mut clearing)
            .await
            .is_err(),
        "the clear must wait for the claim transaction's advisory lock"
    );
    tx.commit().await.unwrap();
    let deleted = tokio::time::timeout(std::time::Duration::from_secs(5), clearing)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(deleted, 1);
    let remaining: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM workflow_dedup_keys WHERE tenant_id = $1 AND flow_id = $2",
    )
    .bind(tenant)
    .bind(flow)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(remaining, 0);
    queue::finish(&pool, claim, RunStatus::Cancelled, None)
        .await
        .unwrap();
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn failed_output_checkpoint_rolls_back_accepted_keys(pool: PgPool) {
    for definition in [alert_flow(1), change_flow(true)] {
        assert_checkpoint_rollback(&pool, definition).await;
    }
}

async fn assert_checkpoint_rollback(pool: &PgPool, mut definition: FlowDefinition) {
    let tenant = DEFAULT_TENANT_ID;
    definition.edges.clear();
    for id in ["first", "second"] {
        definition.nodes.push(node(
            id,
            "core.set",
            json!({"assignments": [
                {"name": "alert", "type": "string", "value": id},
                {"name": "payload", "type": "string", "value": "x".repeat(80)}
            ]}),
        ));
        definition.edges.push(Edge::new("start", id));
        definition.edges.push(Edge::new(id, "suppress"));
    }
    let flow = save(pool, tenant, &definition).await;
    let id = enqueue(pool, tenant, flow, RunMode::Trigger, &json!({})).await;
    let run = queue::claim_next(pool, "worker").await.unwrap().unwrap();
    assert_eq!(run.id, id);
    let token = run.claim();
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let tiny = super::Limits {
        max_node_output_bytes: 150,
        ..LIMITS
    };
    let Outcome::Failed(error) = run_once(pool, &registry, tiny, run).await else {
        panic!("expected failed output checkpoint");
    };
    assert!(
        error.contains("`suppress`") && error.contains("larger than the limit"),
        "{error}"
    );
    let keys = workflow_state::count_keys(pool, tenant, flow, "suppress")
        .await
        .unwrap();
    assert_eq!(keys, 0);
    queue::finish(pool, token, RunStatus::Failed, Some(&error))
        .await
        .unwrap();
    let recovered = run_on(pool, "worker", tenant, flow, RunMode::Trigger, &json!({})).await;
    assert_eq!(
        recovered
            .iter()
            .map(|row| row["alert"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["first", "second"]
    );
}
