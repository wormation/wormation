use serde_json::{Value, json};
use sqlx::PgPool;
use wormation_app::{flows, runs};
use wormation_db::{
    DEFAULT_TENANT_ID as TENANT, RunStatus, Uuid,
    internal_tables::{
        self as tables, Access, Authority, CellPatch, ColumnSpec, Kind, RowEdit, Schema, SchemaEdit,
    },
    queue,
    retention::{DataPolicy, FlowSettings},
    triggers, versions,
};
use wormation_engine::{Edge, FlowDefinition, internal_table::KIND};
use wormation_nodes::{BuiltinOptions, MAIN, Registry};

use super::{LIMITS, Outcome, execute_parallel, node};

const WRITER: Authority = Authority {
    access: Access::Write,
    actor: None,
};

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn row_exists_routes_original_items_and_linked_indexes_atomically(pool: PgPool) {
    let pool = super::mapping::versioned_pool(pool).await;
    let schema = column(
        &pool,
        &table(&pool, "Customers").await,
        "Email",
        Kind::Text,
        None,
    )
    .await;
    let schema = column(&pool, &schema, "Active", Kind::Boolean, None).await;
    let schema = column(&pool, &schema, "Score", Kind::Int, None).await;
    let schema = column(&pool, &schema, "Created", Kind::Date, None).await;
    let id = schema.table.id;
    let email = schema.columns[0].id;
    let active = schema.columns[1].id;
    let score = schema.columns[2].id;
    let created = schema.columns[3].id;
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    registry.enable_versioned_writes();
    let worker = Uuid::new_v4();
    wormation_db::workers::heartbeat(&pool, worker, "exists", "test", None, "test", None)
        .await
        .unwrap();
    assert!(
        !wormation_db::workers::supports(&pool, "core.internal_table@3")
            .await
            .unwrap()
    );
    wormation_db::workers::report_capabilities(&pool, worker, &registry.capabilities())
        .await
        .unwrap();
    assert!(
        wormation_db::workers::supports(&pool, "core.internal_table@3")
            .await
            .unwrap()
    );
    let mut definition = FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", json!({})),
            node("check", KIND, json!({"operation":"exists","tableId":id})),
        ],
        edges: vec![Edge::new("start", "check")],
    };
    for version in [None, Some(1), Some(2)] {
        definition.nodes[1].behavior_version = version;
        assert!(flows::validate(&registry, &definition).is_err());
    }
    definition.nodes[1].behavior_version = Some(3);
    for branch in ["true", "false"] {
        let next = format!("next-{branch}");
        definition.nodes.push(node(
            &next,
            "core.set",
            json!({"assignments":[{"name":"origin","value":"{{ $('start').linked().id }}"}]}),
        ));
        let mut edge = Edge::new("check", &next);
        edge.from_port = branch.into();
        definition.edges.push(edge);
    }
    flows::validate(&registry, &definition).unwrap();
    for port in ["main", "page"] {
        let mut invalid = definition.clone();
        invalid.edges[1].from_port = port.into();
        assert!(flows::validate(&registry, &invalid).is_err());
    }
    let flow = super::save_subflow_test(&pool, &definition).await;
    let execute = async |filters: Value, input: Value, access: Access| {
        let mut draft = definition.clone();
        draft.nodes[1].config = json!({"operation":"exists","tableId":id,"filters":filters,
            "cursor":"{{ 1 + }}","limit":"{{ 1 + }}","pagination":true});
        let run = queue::enqueue(
            &pool,
            TENANT,
            flow,
            queue::Start {
                table_authority: Authority {
                    access,
                    actor: None,
                },
                ..queue::Start::new("manual", queue::RunMode::Manual)
            },
            &input,
            Some(&draft),
        )
        .await
        .unwrap()
        .unwrap();
        let claim = queue::claim_next(&pool, "exists").await.unwrap().unwrap();
        assert_eq!(claim.id, run);
        (run, execute_parallel(&pool, claim).await)
    };
    let output = async |run, port| {
        queue::port_items(&pool, TENANT, run, "check", port)
            .await
            .unwrap()
    };
    let (empty, result) = execute(json!([]), json!({"id":"empty"}), Access::Read).await;
    assert_eq!(result, Outcome::Succeeded);
    assert_eq!(output(empty, "false").await, [json!({"id":"empty"})]);
    assert!(
        queue::node_states(&pool, TENANT, empty)
            .await
            .unwrap()
            .iter()
            .any(|node| node.node_id == "next-true" && node.status == RunStatus::Skipped)
    );
    let (none, result) = execute(json!([]), json!([]), Access::Read).await;
    assert_eq!(result, Outcome::Succeeded);
    assert!(output(none, "false").await.is_empty() && output(none, "true").await.is_empty());
    for (address, enabled) in [("X", true), ("Y", false), ("X", true)] {
        wormation_app::internal_tables::edit(
            &pool,
            TENANT,
            None,
            id,
            RowEdit::Create {
                cells: CellPatch {
                    values: [
                        (email, json!(address)),
                        (active, json!(enabled)),
                        (score, json!(7)),
                        (created, json!("2020-01-01")),
                    ]
                    .into(),
                    ..Default::default()
                },
            },
        )
        .await
        .unwrap();
    }
    let filter = json!({"combinator":"and","children":[
        {"column":email,"operator":"equal","value":"{{ $json.email }}"},
        {"column":created,"operator":"less","value":"{{ $now }}"},
        {"combinator":"or","children":[{"column":active,"operator":"is_true"},{"column":score,"operator":"greater","value":10}]}
    ]});
    let items = json!([{"id":"A","email":"X","revision":4,"count":3,"exists":false,"nested":{"a":[1,2]}},
        {"id":"B","email":"Y"},{"id":"C","email":"X"}]);
    let (run, result) = execute(filter.clone(), items.clone(), Access::Read).await;
    assert_eq!(result, Outcome::Succeeded);
    assert_eq!(
        output(run, "true").await,
        [items[0].clone(), items[2].clone()]
    );
    assert_eq!(output(run, "false").await, [items[1].clone()]);
    let mut tx = pool.begin().await.unwrap();
    for (address, expected) in [("X", 2), ("Y", 1), ("Z", 0)] {
        let query = tables::RowQuery {
            filters: serde_json::from_value(
                json!([{"column":email,"operator":"equal","value":address}]),
            )
            .unwrap(),
            ..Default::default()
        };
        let rows = tables::list_rows(&mut tx, TENANT, &schema, &query, tables::PAGE_BYTES)
            .await
            .unwrap();
        assert_eq!(rows.rows.len(), expected);
        assert_eq!(
            tables::row_exists(&mut tx, TENANT, &schema, &query.filters)
                .await
                .unwrap(),
            !rows.rows.is_empty()
        );
        assert!(
            !tables::row_exists(&mut tx, Uuid::new_v4(), &schema, &query.filters)
                .await
                .unwrap()
        );
    }
    assert!(
        tables::row_schema(&mut tx, Uuid::new_v4(), id, false)
            .await
            .is_err()
    );
    tx.rollback().await.unwrap();
    for port in ["main", "page"] {
        assert!(output(run, port).await.is_empty());
    }
    for (node, expected) in [("next-true", vec!["A", "C"]), ("next-false", vec!["B"])] {
        let linked = queue::port_items(&pool, TENANT, run, node, MAIN)
            .await
            .unwrap();
        assert_eq!(
            linked
                .iter()
                .map(|row| row["origin"].as_str().unwrap())
                .collect::<Vec<_>>(),
            expected
        );
    }
    let counts:Vec<(String,i32)>=sqlx::query_as("SELECT port,item_count::int FROM node_run_outputs WHERE tenant_id=$1 AND run_id=$2 AND node_id='check' ORDER BY port")
        .bind(TENANT).bind(run).fetch_all(&pool).await.unwrap();
    assert_eq!(counts, [("false".into(), 1), ("true".into(), 2)]);
    let range = json!([{"column":score,"operator":"range","value":"{{ $json.low }}","upper":"{{ $json.high }}"}]);
    let (run, result) = execute(
        range.clone(),
        json!([{"id":"yes","low":5,"high":7},{"id":"no","low":8,"high":10}]),
        Access::Read,
    )
    .await;
    assert_eq!(result, Outcome::Succeeded);
    assert_eq!(output(run, "true").await[0]["id"], "yes");
    assert_eq!(output(run, "false").await[0]["id"], "no");
    let (run, result) = execute(json!([]), json!(vec![items[0].clone(); 100]), Access::Read).await;
    assert_eq!(result, Outcome::Succeeded);
    assert_eq!(output(run, "true").await.len(), 100);
    for (filters, input, access, reason) in [
        (
            range,
            json!([{"id":"yes","low":5,"high":7},{"low":1,"high":"bad"}]),
            Access::Read,
            "item 1",
        ),
        (filter, json!([items[0], {}]), Access::Read, "item 1"),
        (
            json!([]),
            json!(vec![items[0].clone(); 101]),
            Access::Read,
            "100",
        ),
        (json!([]), items, Access::None, "tables:read"),
        (
            json!([{"column":Uuid::new_v4(),"operator":"empty"}]),
            json!({}),
            Access::Read,
            "filters.1",
        ),
    ] {
        let (run, result) = execute(filters, input, access).await;
        assert!(
            matches!(&result,Outcome::Failed(error) if error.contains(reason)),
            "{result:?}"
        );
        for port in ["true", "false"] {
            assert!(output(run, port).await.is_empty());
        }
    }
}

/// `imported` has the emails X and Z. Orders use `email`.
async fn imported(pool: &PgPool) -> (Uuid, Value) {
    let schema = column(
        pool,
        &table(pool, "Imported").await,
        "Email",
        Kind::Text,
        None,
    )
    .await;
    let (id, email) = (schema.table.id, schema.columns[0].id);
    for address in ["X", "X", "Z"] {
        wormation_app::internal_tables::edit(
            pool,
            TENANT,
            None,
            id,
            RowEdit::Create {
                cells: CellPatch {
                    values: [(email, json!(address))].into(),
                    ..Default::default()
                },
            },
        )
        .await
        .unwrap();
    }
    let filters = json!([{"column":email,"operator":"equal","value":"{{ $json.email }}"}]);
    (id, filters)
}

fn exists_filter(id: &str, table: Uuid, filters: &Value, pass: &str) -> wormation_engine::Node {
    let mut check = node(
        id,
        KIND,
        json!({"operation":"exists","tableId":table,"filters":filters,
            "existsOutput":"filter","passWhen":pass}),
    );
    check.behavior_version = Some(4);
    check
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn row_exists_filters_items_on_main(pool: PgPool) {
    use wormation_engine::OnError;
    let pool = super::mapping::versioned_pool(pool).await;
    let (table, filters) = imported(&pool).await;
    let orders = json!([{"id":"A","email":"X"},{"id":"B","email":"Y"},{"id":"C","email":"X"}]);
    let missing = json!([{"id":"A","email":"X"},{"id":"B"}]);
    let nothing = json!([{"column":Uuid::new_v4(),"operator":"empty"}]);
    let run = async |pass: &str, filters: &Value, input: &Value, on_error, emit| {
        let mut check = exists_filter("check", table, filters, pass);
        check.settings.on_error = on_error;
        check.settings.emit_empty_success = emit;
        let definition = FlowDefinition {
            nodes: vec![
                node("start", "trigger.start", json!({})),
                check,
                // Inputs of a failed batch are forwarded without their link.
                if on_error == OnError::Stop && !emit {
                    node(
                        "next",
                        "core.set",
                        json!({"assignments":[{"name":"origin","value":"{{ $('start').linked().id }}"}]}),
                    )
                } else {
                    node("next", "core.noop", json!({}))
                },
            ],
            edges: vec![Edge::new("start", "check"), Edge::new("check", "next")],
        };
        let flow = super::save_subflow_test(&pool, &definition).await;
        let run = queue::enqueue(
            &pool,
            TENANT,
            flow,
            queue::Start {
                table_authority: Authority {
                    access: Access::Read,
                    actor: None,
                },
                ..queue::Start::new("manual", queue::RunMode::Manual)
            },
            input,
            None,
        )
        .await
        .unwrap()
        .unwrap();
        let claim = queue::claim_next(&pool, "filter").await.unwrap().unwrap();
        let outcome = execute_parallel(&pool, claim).await;
        let items = async |node, port| {
            queue::port_items(&pool, TENANT, run, node, port)
                .await
                .unwrap()
        };
        (
            outcome,
            items("check", MAIN).await,
            items("check", "error").await,
            items("next", MAIN).await,
        )
    };
    for (pass, passed) in [("exists", vec![0, 2]), ("notExists", vec![1])] {
        let expected: Vec<_> = passed.iter().map(|&i: &usize| orders[i].clone()).collect();
        let (outcome, main, _, next) = run(pass, &filters, &orders, OnError::Stop, false).await;
        assert_eq!(outcome, Outcome::Succeeded);
        assert_eq!(main, expected);
        let origins: Vec<_> = next.iter().map(|item| item["origin"].clone()).collect();
        let ids: Vec<_> = expected.iter().map(|item| item["id"].clone()).collect();
        assert_eq!(origins, ids);

        // A failed check stops, forwards or reports the input. It never means "no row".
        let (outcome, main, ..) = run(pass, &filters, &missing, OnError::Stop, false).await;
        assert!(matches!(outcome, Outcome::Failed(_)), "{outcome:?}");
        assert!(main.is_empty());
        let (outcome, main, ..) = run(pass, &nothing, &orders, OnError::Stop, false).await;
        assert!(matches!(outcome, Outcome::Failed(_)), "{outcome:?}");
        assert!(main.is_empty());
        let (outcome, main, ..) = run(pass, &filters, &missing, OnError::Continue, false).await;
        assert_eq!(outcome, Outcome::Succeeded);
        assert_eq!(json!(main), missing);
        let (outcome, main, errors, _) =
            run(pass, &filters, &missing, OnError::ErrorOutput, false).await;
        assert_eq!(outcome, Outcome::Succeeded);
        assert!(main.is_empty());
        assert_eq!(errors.len(), 2);
    }
    // The table has rows, so without conditions nothing passes "no row".
    let (outcome, main, _, next) =
        run("notExists", &json!([]), &orders, OnError::Stop, false).await;
    assert_eq!(outcome, Outcome::Succeeded);
    assert!(main.is_empty() && next.is_empty());
    let (outcome, main, ..) = run("notExists", &json!([]), &orders, OnError::Stop, true).await;
    assert_eq!(outcome, Outcome::Succeeded);
    assert_eq!(main, [json!({})]);
    let (_, main, ..) = run("exists", &json!([]), &orders, OnError::Stop, true).await;
    assert_eq!(json!(main), orders);
}

/// Runs the children of `parent` and the resumed parent, which share a queue.
async fn drain(pool: &PgPool, parent: Uuid) -> Outcome {
    for _ in 0..30 {
        let claim = queue::claim_next(pool, "loop")
            .await
            .unwrap()
            .expect("the parent is still unfinished");
        let (id, fence) = (claim.id, claim.claim());
        let outcome = execute_parallel(pool, claim).await;
        let (status, error) = match &outcome {
            Outcome::Suspended => continue,
            Outcome::Succeeded => (RunStatus::Succeeded, None),
            Outcome::Failed(error) => (RunStatus::Failed, Some(error.as_str())),
            other => panic!("{other:?}"),
        };
        queue::finish(pool, fence, status, error).await.unwrap();
        if id == parent {
            return outcome;
        }
    }
    panic!("the loop did not finish");
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn row_exists_filter_can_drop_a_page_but_not_the_result_of_a_condition(pool: PgPool) {
    let pool = super::mapping::versioned_pool(pool).await;
    let (table, filters) = imported(&pool).await;
    let start = async |control: Value, steps: Vec<wormation_engine::Node>| {
        let mut container = node("loop", "core.loop", control);
        container.behavior_version = Some(2);
        let mut edges = vec![
            Edge::new("start", "loop"),
            Edge::new("loop", &steps[0].id).ports("body", "main"),
        ];
        for pair in steps.windows(2) {
            edges.push(Edge::new(&pair[0].id, &pair[1].id));
        }
        let mut nodes = vec![node("start", "trigger.start", json!({})), container];
        nodes.extend(steps);
        let definition = FlowDefinition { nodes, edges };
        let flow = super::save_subflow_test(&pool, &definition).await;
        let run = queue::enqueue(
            &pool,
            TENANT,
            flow,
            queue::Start {
                table_authority: Authority {
                    access: Access::Read,
                    actor: None,
                },
                ..queue::Start::new("manual", queue::RunMode::Manual)
            },
            &json!({"email":"X"}),
            None,
        )
        .await
        .unwrap()
        .unwrap();
        (run, drain(&pool, run).await)
    };
    let mut tx = pool.begin().await.unwrap();
    let schema = tables::row_schema(&mut tx, TENANT, table, false)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    let mut same_row = filters.clone();
    same_row[0]["value"] = json!(format!("{{{{ $json.{} }}}}", schema.columns[0].key));
    // Every row is in the table, so no page has an item that passes.
    let mut read = node(
        "read",
        KIND,
        json!({"operation":"list","tableId":table,"limit":1,"pagination":true}),
    );
    read.behavior_version = Some(4);
    let (run, outcome) = start(
        json!({"mode":"pagination","source":"read","port":"page","target":"cursor",
            "condition":"{{ $json.hasMore }}","nextValue":"{{ $json.nextCursor }}"}),
        vec![
            read,
            exists_filter("check", table, &same_row, "notExists"),
            node("next", "core.noop", json!({})),
        ],
    )
    .await;
    assert_eq!(outcome, Outcome::Succeeded);
    let summary = queue::port_items(&pool, TENANT, run, "loop", MAIN)
        .await
        .unwrap();
    assert_eq!(summary[0]["iterations"], 3);
    assert_eq!(summary[0]["itemsProcessed"], 3);

    let until = json!({"mode":"condition","check":"until","condition":"{{ $json.email == 'X' }}"});
    for (pass, succeeds) in [("exists", true), ("notExists", false)] {
        let check = exists_filter("check", table, &filters, pass);
        let (_, outcome) = start(until.clone(), vec![check]).await;
        assert_eq!(outcome == Outcome::Succeeded, succeeds);
        if !succeeds {
            assert!(
                matches!(&outcome, Outcome::Failed(error) if error.contains("expected exactly one")),
                "{outcome:?}"
            );
        }
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn row_exists_filter_runs_at_any_position_in_a_loop(pool: PgPool) {
    let pool = super::mapping::versioned_pool(pool).await;
    let (table, filters) = imported(&pool).await;
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let orders: Vec<Value> = ["X", "Y", "Z", "W", "X"]
        .iter()
        .enumerate()
        .map(|(id, email)| json!({"id":id,"email":email}))
        .collect();
    let expected = [orders[1].clone(), orders[3].clone()];
    let start = async |flow, input: &Value| {
        let options = queue::Start {
            table_authority: Authority {
                access: Access::Read,
                actor: None,
            },
            ..queue::Start::new("manual", queue::RunMode::Manual)
        };
        queue::enqueue(&pool, TENANT, flow, options, input, None)
            .await
            .unwrap()
            .unwrap()
    };
    for position in 0..3 {
        for config in [
            json!({"batchSize":1}),
            json!({"batchSize":10}),
            json!({"batchSize":1,"execution":"parallel","concurrency":2}),
        ] {
            let mut steps = vec![
                node("one", "core.noop", json!({})),
                node("two", "core.noop", json!({})),
            ];
            steps.insert(
                position,
                exists_filter("check", table, &filters, "notExists"),
            );
            let mut edges = vec![
                Edge::new("start", "loop"),
                Edge::new("loop", &steps[0].id).ports("body", "main"),
            ];
            for pair in steps.windows(2) {
                edges.push(Edge::new(&pair[0].id, &pair[1].id));
            }
            let mut nodes = vec![
                node("start", "trigger.start", json!({})),
                node("loop", "core.loop", config.clone()),
            ];
            nodes.extend(steps);
            let mut definition = FlowDefinition { nodes, edges };
            registry.enable_versioned_writes();
            flows::validate(&registry, &definition).unwrap();
            let flow = super::save_subflow_test(&pool, &definition).await;
            let run = start(flow, &json!(orders)).await;
            assert_eq!(
                drain(&pool, run).await,
                Outcome::Succeeded,
                "{config} at {position}"
            );
            let done = queue::port_items(&pool, TENANT, run, "loop", MAIN)
                .await
                .unwrap();
            assert_eq!(done, expected, "{config} at {position}");

            // An item without the compared value stops the loop. It is not "no row".
            let run = start(flow, &json!([orders[1], {"id":9}])).await;
            let outcome = drain(&pool, run).await;
            assert!(matches!(outcome, Outcome::Failed(_)), "{outcome:?}");

            definition
                .nodes
                .iter_mut()
                .find(|node| node.id == "check")
                .unwrap()
                .config["existsOutput"] = json!("branches");
            let error = flows::validate(&registry, &definition).unwrap_err();
            assert!(
                error.to_string().contains("Set Output to Filter"),
                "{error}"
            );
        }
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn contact_fields_round_trip_and_unique_batch_failure(pool: PgPool) {
    let mut s = table(&pool, "Contacts").await;
    let fields = [
        (Kind::Url, "https://Example.org/A%20B?q=1#fragment"),
        (Kind::Email, "User+tag@Example.org"),
        (Kind::Phone, "+49 (030) 01"),
        (Kind::ExternalId, "00001"),
        (Kind::Uuid, "01603e0b-9b6a-4b6a-a3ad-e01b551cecd8"),
        (Kind::IpAddress, "2001:db8::1"),
        (Kind::Decimal, "123456789012345.6789"),
        (Kind::Percentage, "-12.500000"),
        (Kind::Duration, "90061005"),
    ];
    for (kind, _) in fields {
        s = column(&pool, &s, &format!("{kind:?}"), kind, None).await;
    }
    let table = s.table.id;
    tables::update_schema(
        &pool,
        TENANT,
        None,
        Some(table),
        Some(s.table.revision),
        SchemaEdit::SetColumnIndex {
            column_id: s.columns[1].id,
            mode: tables::IndexMode::Unique,
        },
    )
    .await
    .unwrap();
    let mut values = json!({});
    for (col, (_, value)) in s.columns.iter().zip(fields) {
        values[col.id.to_string()] = json!(value);
    }
    values[s.columns[1].id.to_string()] = json!("{{ $json.email }}");
    for (col, key) in s.columns[6..].iter().zip(["quantity", "rate", "ms"]) {
        values[col.id.to_string()] = json!(format!("{{{{ $json.{key} }}}}"));
    }
    let graph = FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", json!({})),
            node(
                "write",
                KIND,
                json!({"operation":"create","tableId":table,"values":values}),
            ),
        ],
        edges: vec![Edge::new("start", "write")],
    };
    let flow = super::save_subflow_test(&pool, &graph).await;
    let run = async |input: Value| {
        let id = queue::enqueue(
            &pool,
            TENANT,
            flow,
            queue::Start {
                table_authority: WRITER,
                ..queue::Start::new("manual", queue::RunMode::Manual)
            },
            &input,
            Some(&graph),
        )
        .await
        .unwrap()
        .unwrap();
        let claim = queue::claim_next(&pool, "contact-worker")
            .await
            .unwrap()
            .unwrap();
        let result = execute_parallel(&pool, claim).await;
        (
            result,
            queue::port_items(&pool, TENANT, id, "write", MAIN)
                .await
                .unwrap(),
        )
    };
    let input =
        |email: &str| json!({"email":email,"quantity":fields[6].1,"rate":"-12.5","ms":"090061005"});
    let (result, rows) = run(input(fields[1].1)).await;
    assert_eq!(result, Outcome::Succeeded);
    for (col, (_, value)) in s.columns.iter().zip(fields) {
        assert_eq!(rows[0][&col.key], value);
    }
    let (result, rows) = run(json!([
        input("new@example.org"),
        input("user+TAG@example.org")
    ]))
    .await;
    assert!(matches!(result, Outcome::Failed(_)));
    assert!(rows.is_empty());
    assert_eq!(count(&pool, table).await, 1);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn temporal_table_writes_and_relative_range(pool: PgPool) {
    let schema = column(
        &pool,
        &table(&pool, "Events").await,
        "Event",
        Kind::Int,
        None,
    )
    .await;
    let schema = column(&pool, &schema, "created_at", Kind::Timestamp, None).await;
    let schema = column(&pool, &schema, "a_date_with_time", Kind::Datetime, None).await;
    let schema = column(&pool, &schema, "day", Kind::Date, None).await;
    let schema = column(&pool, &schema, "time", Kind::Time, None).await;
    let schema = column(&pool, &schema, "note", Kind::Text, None).await;
    let schema = column(&pool, &schema, "payload", Kind::Json, None).await;
    let schema = column(&pool, &schema, "raw_clock", Kind::Text, None).await;
    let table = schema.table.id;
    let key = schema.columns[0].id;
    let stamp = schema.columns[1].id;
    let field = &schema.columns[1].key;
    let local = schema.columns[2].id;
    let day = schema.columns[3].id;
    let time = schema.columns[4].id;
    let note = schema.columns[5].id;
    let payload = schema.columns[6].id;
    let raw_clock = schema.columns[7].id;
    let zone: wormation_expr::Tz = "Asia/Kathmandu".parse().unwrap();
    let check_clocks = |row: &Value| {
        let value = |index: usize| row[&schema.columns[index].key].as_str().unwrap();
        assert!(value(1).ends_with('Z'));
        // PostgreSQL trims trailing zeroes in fractional seconds.
        let wall_time = value(1)
            .parse::<chrono::DateTime<chrono::Utc>>()
            .unwrap()
            .with_timezone(&zone)
            .naive_local();
        assert_eq!(
            value(2).parse::<chrono::NaiveDateTime>().unwrap(),
            wall_time
        );
        assert_eq!(
            value(3).parse::<chrono::NaiveDate>().unwrap(),
            wall_time.date()
        );
        assert_eq!(
            value(4).parse::<chrono::NaiveTime>().unwrap(),
            wall_time.time()
        );
        assert_eq!(value(5), "$now");
        assert_eq!(value(6), "{{ $now }}");
        assert!(value(7).ends_with("+05:45"));
        assert_eq!(
            value(7).parse::<chrono::DateTime<chrono::Utc>>().unwrap(),
            value(1).parse::<chrono::DateTime<chrono::Utc>>().unwrap()
        );
    };
    let graph = |config| FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", json!({})),
            node("events", KIND, config),
        ],
        edges: vec![Edge::new("start", "events")],
    };
    let flow = super::save_subflow_test(&pool, &graph(json!({"tableId":table}))).await;
    let settings = FlowSettings {
        timezone: Some(wormation_db::retention::FlowTimezone::Fixed(zone)),
        ..Default::default()
    };
    let run = async |config: Value, input: Value| {
        let id = queue::enqueue(
            &pool,
            TENANT,
            flow,
            queue::Start {
                settings: Some(&settings),
                table_authority: WRITER,
                ..queue::Start::new("manual", queue::RunMode::Manual)
            },
            &input,
            Some(&graph(config)),
        )
        .await
        .unwrap()
        .unwrap();
        let claim = queue::claim_next(&pool, "time-worker")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(claim.id, id);
        let outcome = execute_parallel(&pool, claim).await;
        let rows = queue::port_items(&pool, TENANT, id, "events", MAIN)
            .await
            .unwrap();
        (outcome, rows)
    };
    let clocks = json!({
        (key.to_string()):1, (stamp.to_string()):"{{ $now }}",
        (local.to_string()):"{{ $now }}", (day.to_string()):"$now", (time.to_string()):"{{ now() }}",
        (note.to_string()):"$now", (payload.to_string()):"{{ $json.literal }}",
        (raw_clock.to_string()):"{{ $now }}"
    });
    let (outcome, created) = run(
        json!({"operation":"create","tableId":table, "values":clocks}),
        json!({"literal":"{{ $now }}"}),
    )
    .await;
    assert_eq!(outcome, Outcome::Succeeded);
    check_clocks(&created[0]);
    let (outcome, changed) = run(
        json!({"operation":"update","tableId":table, "rowId":created[0]["id"],
            "revision":created[0]["revision"], "values":clocks}),
        json!({"literal":"{{ $now }}"}),
    )
    .await;
    assert_eq!(outcome, Outcome::Succeeded);
    check_clocks(&changed[0]);
    let (outcome, merged) = run(
        json!({"operation":"upsert","tableId":table, "keys":[key], "values":clocks}),
        json!({"literal":"{{ $now }}"}),
    )
    .await;
    assert_eq!(outcome, Outcome::Succeeded);
    check_clocks(&merged[0]);
    assert_eq!(merged[0]["id"], created[0]["id"]);
    assert_ne!(merged[0][field], created[0][field]);

    // Both range endpoints can use a clock, even on repeated columns in
    // different branches. The two ranges cover the whole day across midnight.
    let (outcome, selected) = run(
        json!({"tableId":table, "filters":{"combinator":"and", "children":[
            {"column":note,"operator":"equal","value":"$now"},
            {"column":local,"operator":"range","value":"2000-01-01T00:00:00","upper":"{{ $now }}"},
            {"column":day,"operator":"range","value":"2000-01-01","upper":"$now"},
            {"combinator":"or","children":[
                {"column":time,"operator":"range","value":"00:00:00","upper":"{{ now() }}"},
                {"column":time,"operator":"range","value":"$now","upper":"23:59:59.999999"}
            ]}
        ]}}),
        json!({}),
    )
    .await;
    assert_eq!(outcome, Outcome::Succeeded);
    assert_eq!(selected, merged);
    let (outcome, selected) = run(
        json!({"tableId":table,"filters":[
            {"column":local,"operator":"less","value":"$now"},
            {"column":day,"operator":"range","value":"2000-01-01","upper":"{{ $now }}"}
        ]}),
        json!({}),
    )
    .await;
    assert_eq!(outcome, Outcome::Succeeded);
    assert_eq!(selected, merged);

    for (source, input) in [
        (
            r#"{{ formatDate($now, "%Y-%m-%dT%H:%M:%S%.6fZ", "UTC") }}"#,
            json!({}),
        ),
        ("{{ $json.date }}", json!({"date":merged[0][field]})),
        ("{{ $json.date }}", json!({"date":"$now"})),
        ("{{ $json.date }}", json!({"date":"{{ $now }}"})),
        ("{{ '$now' }}", json!({})),
        ("2026-12-18T12:00:00+01:00", json!({})),
    ] {
        let (outcome, _) = run(
            json!({"operation":"create","tableId":table,"values":{(local.to_string()):source}}),
            input,
        )
        .await;
        assert!(
            matches!(&outcome, Outcome::Failed(message) if message.contains("without an offset")),
            "{source}: {outcome:?}"
        );
    }
    assert_eq!(count(&pool, table).await, 1);
    let (outcome, updated) = run(
        json!({"operation":"update","tableId":table,
        "rowId":"{{ $json.id }}","revision":"{{ $json.revision }}",
        "values":{(stamp.to_string()):"{{ $now.sub(5, 'minutes') }}"}}),
        merged[0].clone(),
    )
    .await;
    assert_eq!(outcome, Outcome::Succeeded);
    assert_ne!(created[0][field], updated[0][field]);
    let upsert = json!({"operation":"upsert","tableId":table,"keys":[key],
    "values":{
        (key.to_string()):"{{ $json.number }}",
        (stamp.to_string()):"{{ $json.stamp }}",
        (local.to_string()):"{{ $json.stamp.toDateTimeString('America/New_York') }}",
        (day.to_string()):"{{ toDateString($json.stamp, 'America/New_York') }}",
        (time.to_string()):"{{ $json.stamp.toTimeString('America/New_York') }}"
    }});
    let (outcome, rows) = run(
        upsert.clone(),
        json!([
            {"number":2,"stamp":"2001-01-01T01:00:00+01:00"},
            {"number":3,"stamp":"2999-01-01T01:00:00+01:00"},
            {"number":1,"stamp":updated[0][field]},
        ]),
    )
    .await;
    assert_eq!(outcome, Outcome::Succeeded);
    assert_eq!(rows[0][field], "2001-01-01T00:00:00Z");
    assert_eq!(rows[0][&schema.columns[2].key], "2000-12-31T19:00:00");
    assert_eq!(rows[0][&schema.columns[3].key], "2000-12-31");
    assert_eq!(rows[0][&schema.columns[4].key], "19:00:00");
    assert_eq!(rows[2]["id"], created[0]["id"]);
    let (outcome, _) = run(
        upsert,
        json!([
            {"number":1,"stamp":"2001-01-01T00:00:00Z"},
            {"number":4,"stamp":"2026-03-05T13:08:09.123456789Z"}
        ]),
    )
    .await;
    assert!(matches!(outcome, Outcome::Failed(message) if message.contains("six fractional")));
    assert_eq!(count(&pool, table).await, 3);
    let (outcome,selected) = run(json!({"tableId":table,"operation":"list","filters":[
        {"column":stamp,"operator":"range","value":"{{ $now.sub(15, 'minutes') }}","upper":"{{ now() }}"}
    ]}),json!({})).await;
    assert_eq!(outcome, Outcome::Succeeded);
    assert_eq!(selected, [rows[2].clone()]);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn controlled_table_pages_resume_without_repeating_rows(pool: PgPool) {
    let pool = super::mapping::versioned_pool(pool).await;
    let schema = column(
        &pool,
        &table(&pool, "Pages").await,
        "Number",
        Kind::Int,
        None,
    )
    .await;
    let mut tx = pool.begin().await.unwrap();
    // Run this test in separate processes with different row counts for RSS comparisons.
    let count: usize =
        std::env::var("WORMATION_TEST_LOOP_ROWS").map_or(250, |v| v.parse().unwrap());
    for start in (0..count).step_by(100) {
        let batch: Vec<_> = (start..count.min(start + 100))
            .map(|i| RowEdit::Create {
                cells: CellPatch {
                    values: [(schema.columns[0].id, json!(i))].into(),
                    ..Default::default()
                },
            })
            .collect();
        tables::edit_rows(&mut tx, TENANT, None, &schema, &batch)
            .await
            .unwrap();
    }
    tx.commit().await.unwrap();
    let mut definition = FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", json!({})),
            node(
                "batches",
                "core.loop",
                json!({"mode":"pagination","source":"read","port":"page",
                "target":"cursor","condition":"{{ $json.hasMore }}","nextValue":"{{ $json.nextCursor }}"}),
            ),
            node(
                "read",
                KIND,
                json!({"tableId":schema.table.id,"pagination":true,"limit":100}),
            ),
            node("consume", "core.noop", json!({})),
        ],
        edges: vec![
            Edge::new("start", "batches"),
            Edge::new("batches", "read").ports("body", "main"),
            Edge::new("read", "consume"),
        ],
    };
    definition.nodes[1].behavior_version = Some(2);
    definition.nodes[2].behavior_version = Some(2);
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    definition.validate(&registry).unwrap();
    for (field, value) in [
        ("source", "consume"),
        ("source", "missing"),
        ("target", "credential"),
        ("port", "main"),
    ] {
        let mut bad = definition.clone();
        bad.nodes[1].config[field] = json!(value);
        assert!(bad.validate(&registry).is_err());
    }
    let flow = super::save_subflow_test(&pool, &definition).await;
    let parent = queue::enqueue(
        &pool,
        TENANT,
        flow,
        queue::Start {
            table_authority: WRITER,
            trace_detail: false,
            ..queue::Start::new("manual", queue::RunMode::Manual)
        },
        &json!({"seed":"preserved"}),
        None,
    )
    .await
    .unwrap()
    .unwrap();
    let claim = async || {
        queue::claim_next(&pool, "replacement")
            .await
            .unwrap()
            .unwrap()
    };
    let mut seen = std::collections::HashSet::new();
    let pages = count.div_ceil(100).max(1);
    for i in 0..pages {
        let len = (count - i * 100).min(100);
        let mut run = claim().await;
        assert_eq!(run.id, parent);
        if i == 1 {
            assert!(
                wormation_db::subflows::iteration(&pool, Uuid::new_v4(), parent, "batches", 1)
                    .await
                    .is_err()
            );
            super::serial_batches::abandon_parent(&pool, run.claim(), 10).await;
            run = claim().await;
        }
        assert_eq!(super::execute(&pool, run).await, Outcome::Suspended);
        let mut child = claim().await;
        let id = child.id;
        if i == 0 {
            super::serial_batches::abandon_parent(&pool, child.claim(), 10).await;
            child = claim().await;
            assert_eq!(child.id, id);
        }
        assert_eq!(child.input.0, json!([{"seed":"preserved"}]));
        let fence = child.claim();
        assert_eq!(super::execute(&pool, child).await, Outcome::Succeeded);
        let rows = queue::port_items(&pool, TENANT, id, "consume", MAIN)
            .await
            .unwrap();
        assert_eq!(rows.len(), len);
        for item in rows {
            assert!(seen.insert(item["id"].clone()));
        }
        queue::finish(&pool, fence, RunStatus::Succeeded, None)
            .await
            .unwrap();
    }
    assert_eq!(seen.len(), count);
    let mut last = claim().await;
    if pages >= 3 {
        // Normal resumes must not exhaust the stale-claim retry budget.
        super::serial_batches::abandon_parent(&pool, last.claim(), 3).await;
        last = claim().await;
        assert_eq!(last.id, parent);
    }
    assert_eq!(super::execute(&pool, last).await, Outcome::Succeeded);
    assert_eq!(
        queue::port_items(&pool, TENANT, parent, "batches", MAIN)
            .await
            .unwrap(),
        [json!({"iterations":pages,"completed":true,"itemsProcessed":count})]
    );
    let ledger: (i64,i64,i64) = sqlx::query_as("SELECT count(*),count(loop_control),count(output) FROM subflow_calls WHERE tenant_id=$1 AND parent_run_id=$2")
        .bind(TENANT).bind(parent).fetch_one(&pool).await.unwrap();
    assert_eq!(ledger, (pages as i64, 0, 0));
    if count == 250 {
        // The byte budget, rather than the configured row limit, ends each page.
        let wide = column(
            &pool,
            &table(&pool, "Wide pages").await,
            "Description",
            Kind::Text,
            None,
        )
        .await;
        let mut tx = pool.begin().await.unwrap();
        let changes: Vec<_> = (0..100)
            .map(|_| RowEdit::Create {
                cells: CellPatch {
                    values: [(wide.columns[0].id, json!("x".repeat(16384)))].into(),
                    ..Default::default()
                },
            })
            .collect();
        let created = tables::edit_rows(&mut tx, TENANT, None, &wide, &changes)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let mut remaining: std::collections::HashSet<_> =
            created.into_iter().map(|r| json!(r.id)).collect();
        definition.nodes[2].config["tableId"] = json!(wide.table.id);
        let flow = super::save_subflow_test(&pool, &definition).await;
        let id = queue::enqueue(
            &pool,
            TENANT,
            flow,
            queue::Start {
                table_authority: WRITER,
                ..queue::Start::new("manual", queue::RunMode::Manual)
            },
            &json!({}),
            None,
        )
        .await
        .unwrap()
        .unwrap();
        let limits = crate::executor::Limits {
            max_node_output_bytes: 2 * tables::PAGE_BYTES,
            ..LIMITS
        };
        let mut children = 0;
        loop {
            let run = claim().await;
            assert_eq!(run.id, id);
            match super::run_once(&pool, &registry, limits.clone(), run).await {
                Outcome::Succeeded => break,
                Outcome::Suspended => {}
                outcome => panic!("{outcome:?}"),
            }
            children += 1;
            let child = claim().await;
            let fence = child.claim();
            assert_eq!(
                super::run_once(&pool, &registry, limits.clone(), child).await,
                Outcome::Succeeded
            );
            let rows = queue::port_items(&pool, TENANT, fence.id, "consume", MAIN)
                .await
                .unwrap();
            assert!(!rows.is_empty() && rows.len() < 100);
            for item in rows {
                assert!(remaining.remove(&item["id"]));
            }
            queue::finish(&pool, fence, RunStatus::Succeeded, None)
                .await
                .unwrap();
        }
        assert_eq!(children, 2);
        assert!(remaining.is_empty());
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn configured_table_fields_execute_literal_and_expression_writes_and_grouped_pages(
    pool: PgPool,
) {
    let pool = super::mapping::versioned_pool(pool).await;
    let mut table = table(&pool, "Feedback workflow").await;
    for (name, kind, settings) in [
        ("Score", Kind::Rating, Value::Null),
        ("Color", Kind::Color, Value::Null),
        ("Reviewed", Kind::Boolean, json!({"type":"checkbox"})),
        ("Labels", Kind::Tags, Value::Null),
        (
            "Categories",
            Kind::MultiSelect,
            json!({"type":"multi_select","options":[{"key":"hot","label":"Hot"},{"key":"new","label":"New"}]}),
        ),
        (
            "Status",
            Kind::SingleSelect,
            json!({"type":"single_select","options":[
                {"key":"needs_review","label":"Needs review"},{"key":"ready","label":"Ready"}
            ]}),
        ),
    ] {
        table = tables::update_schema(
            &pool,
            TENANT,
            None,
            Some(table.table.id),
            Some(table.table.revision),
            SchemaEdit::AddColumn {
                column: ColumnSpec {
                    name: name.into(),
                    kind,
                    settings: serde_json::from_value(settings).unwrap(),
                    length: None,
                    target_table: None,
                    label_column: None,
                },
                index_mode: None,
            },
        )
        .await
        .unwrap()
        .unwrap();
    }
    let [score, color, reviewed, tags, categories, status] = <[Uuid; 6]>::try_from(
        table
            .columns
            .iter()
            .map(|column| column.id)
            .collect::<Vec<_>>(),
    )
    .unwrap();
    let id = table.table.id;
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    registry.enable_versioned_writes();
    let instance = Uuid::new_v4();
    wormation_db::workers::heartbeat(
        &pool,
        instance,
        "configured-table",
        "test",
        None,
        "test",
        None,
    )
    .await
    .unwrap();
    assert!(
        !wormation_db::workers::supports(&pool, "core.mapFields@2")
            .await
            .unwrap()
    );
    wormation_db::workers::report_capabilities(&pool, instance, &registry.capabilities())
        .await
        .unwrap();
    let graph = |config| FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", Value::Null),
            node("sheet", KIND, config),
        ],
        edges: vec![Edge::new("start", "sheet")],
    };
    let create = graph(json!({"tableId":id,"operation":"create","values":{
        (score.to_string()):"{{ $json.rating }}",
        (color.to_string()):"{{ $json.accent }}",
        (reviewed.to_string()):false,
        (tags.to_string()):[" a,b ","urgent"],
        (categories.to_string()):"{{ $json.categories }}",
        (status.to_string()):"needs_review"
    }}));
    let flow = flows::save_version(
        &pool,
        &registry,
        TENANT,
        flows::Save {
            id: None,
            name: "Configured fields",
            definition: &create,
            enabled: false,
            settings: None,
            expected_updated_at: None,
        },
        versions::Edit {
            table_authority: WRITER,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let execute = async |draft: &FlowDefinition, input: Value| {
        let run = runs::start_authorized(
            &pool,
            &registry,
            TENANT,
            runs::Start {
                flow: flow.id,
                draft: Some(draft),
                trace_detail: false,
                trigger_node: None,
                target_node: None,
                stop_before_target: false,
                pinned_input: false,
                reuse_run: None,
                historical: None,
                breakpoint_nodes: &[],
                settings: None,
                input: &input,
            },
            WRITER,
        )
        .await
        .unwrap();
        let claim = queue::claim_next(&pool, "configured-table")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(claim.id, run);
        (run, execute_parallel(&pool, claim).await)
    };
    let run = async |draft: &FlowDefinition, input: Value| {
        let (run, outcome) = execute(draft, input).await;
        assert_eq!(outcome, Outcome::Succeeded);
        run
    };
    let made = run(&create, json!([
        {"rating":4,"accent":"1166aa","categories":["hot","new"]},{"rating":3,"accent":"#1166AA","categories":["hot","new"]},{"rating":1,"accent":"1166aa","categories":["hot","new"]}
    ])).await;
    let output = queue::port_items(&pool, TENANT, made, "sheet", MAIN)
        .await
        .unwrap();
    assert_eq!(output.len(), 3);
    let values = |record: &Value| {
        table
            .columns
            .iter()
            .map(|column| record[&column.key].clone())
            .collect::<Vec<_>>()
    };
    for (record, score) in output.iter().zip([4, 3, 1]) {
        assert_eq!(
            values(record),
            [
                json!(score),
                json!("#1166AA"),
                json!(false),
                json!(["a,b", "urgent"]),
                json!(["hot", "new"]),
                json!("needs_review")
            ]
        );
    }
    let copy = column(
        &pool,
        &self::table(&pool, "Destination").await,
        "Approved",
        Kind::Boolean,
        None,
    )
    .await;
    let approved = &copy.columns[0];
    let mut migration = FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", json!({})),
            node("source", KIND, json!({"tableId":id,"operation":"list"})),
            node(
                "map",
                "core.mapFields",
                json!({"version":2,"rules":[{"from":[table.columns[2].key],"to":[approved.key],"transforms":["{{ $value == false }}"]}]}),
            ),
            node(
                "destination",
                KIND,
                json!({"tableId":copy.table.id,"operation":"create","values":{
                    (approved.id.to_string()): format!("{{{{ $json.{} }}}}", approved.key)
                }}),
            ),
        ],
        edges: vec![
            Edge::new("start", "source"),
            Edge::new("source", "map"),
            Edge::new("map", "destination"),
        ],
    };
    migration.nodes[2].behavior_version = Some(2);
    let copied = run(&migration, json!({})).await;
    let rows = queue::port_items(&pool, TENANT, copied, "destination", MAIN)
        .await
        .unwrap();
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|row| row[&approved.key] == true));
    let list = graph(
        json!({"tableId":id,"limit":1,"cursor":"{{ $json.cursor }}","filters":{
            "combinator":"and", "children":[
                {"column":score,"operator":"range","value":"{{ $json.minimum }}","upper":10},
                {"combinator":"or","children":[
                    {"column":color,"operator":"equal","value":"1166aa"},
                    {"column":status,"operator":"equal","value":"ready"}
                ]},
                {"column":reviewed,"operator":"is_false"},
                {"combinator":"and","children":[
                    {"column":categories,"operator":"contains_all","value":"{{ $json.selected }}"},
                    {"column":tags,"operator":"contains_any","value":["a,b"]},
                    {"column":tags,"operator":"contains_none","value":["ignored"]}
                ]}
            ]
        }}),
    );
    let mut cursor = Value::Null;
    for expected in &output[..2] {
        let page = run(
            &list,
            json!({"minimum":2,"cursor":cursor,"selected":["new","hot"]}),
        )
        .await;
        assert_eq!(
            queue::port_items(&pool, TENANT, page, "sheet", MAIN)
                .await
                .unwrap()
                .as_slice(),
            std::slice::from_ref(expected)
        );
        cursor = queue::port_items(&pool, TENANT, page, "sheet", "page")
            .await
            .unwrap()[0]["nextCursor"]
            .clone();
    }
    assert!(cursor.is_null());

    let upsert = graph(
        json!({"tableId":id,"operation":"upsert","keys":[score,color],
        "values":{(score.to_string()):"{{ $json.rating }}",
                  (color.to_string()):"1166aa",(reviewed.to_string()):true,(tags.to_string()):[]}}),
    );
    let saved = run(&upsert, json!([{"rating":4},{"rating":2},{"rating":2}])).await;
    let rows = queue::port_items(&pool, TENANT, saved, "sheet", MAIN)
        .await
        .unwrap();
    assert_eq!(count(&pool, id).await, 4);
    assert_eq!(rows[0]["id"], output[0]["id"]);
    assert_eq!(
        values(&rows[0]),
        [
            json!(4),
            json!("#1166AA"),
            json!(true),
            json!([]),
            json!(["hot", "new"]),
            json!("needs_review")
        ]
    );
    assert_eq!(rows[1]["id"], rows[2]["id"]);
    assert_eq!(rows[2]["revision"], 2);

    // The first insert must roll back when the next input matches several rows.
    let ambiguous = graph(json!({"tableId":id,"operation":"upsert","keys":[color],
        "values":{(color.to_string()):"{{ $json.accent }}"}}));
    let (_, outcome) = execute(&ambiguous, json!([{"accent":"ffffff"},{"accent":"1166aa"}])).await;
    assert!(matches!(outcome, Outcome::Failed(error) if error.contains("multiple rows")));
    let (_, outcome) = execute(&ambiguous, json!({"accent":null})).await;
    assert!(matches!(outcome, Outcome::Failed(error) if error.contains("cannot be null")));
    assert_eq!(count(&pool, id).await, 4);

    run(
        &create,
        json!(vec![
            json!({"rating":3,"accent":"1166aa","categories":[]});
            47
        ]),
    )
    .await;
    let mut read = graph(json!({"tableId":id,"cursor":"{{ 1 + }}"}));
    read.nodes[1].behavior_version = Some(2);
    let mut wired = read.clone();
    wired.nodes.push(node("next", "core.noop", json!({})));
    let mut edge = Edge::new("sheet", "next");
    edge.from_port = "page".into();
    wired.edges.push(edge);
    assert!(flows::validate(&registry, &wired).is_err());
    wired.nodes[1].config = json!({"tableId":id});
    for version in [None, Some(1), Some(2)] {
        wired.nodes[1].behavior_version = version;
        if version == Some(2) {
            wired.nodes[1].config["pagination"] = json!(true);
        }
        let page = run(&wired, json!({})).await;
        assert_eq!(
            queue::port_items(&pool, TENANT, page, "next", MAIN)
                .await
                .unwrap()[0]["hasMore"],
            true
        );
    }
    let items = async |run, port| {
        queue::port_items(&pool, TENANT, run, "sheet", port)
            .await
            .unwrap()
    };
    let first = run(&read, json!({})).await;
    assert_eq!(items(first, MAIN).await.len(), 50);
    assert!(items(first, "page").await.is_empty());
    read.nodes[1].config = json!({"tableId":id,"pagination":true});
    let first = run(&read, json!({})).await;
    assert_eq!(items(first, MAIN).await.len(), 50);
    let metadata = items(first, "page").await;
    assert_eq!(metadata.len(), 1);
    assert_eq!(metadata[0]["hasMore"], true);
    read.nodes[1].config["cursor"] = metadata[0]["nextCursor"].clone();
    for version in [None, Some(1), Some(2)] {
        read.nodes[1].behavior_version = version;
        let last = run(&read, json!({})).await;
        assert_eq!(items(last, MAIN).await.len(), 1);
        assert_eq!(
            items(last, "page").await,
            [json!({"rowsReturned":1,"hasMore":false,"nextCursor":null})]
        );
    }
    read.nodes[1].config["cursor"] = json!("invalid");
    assert!(matches!(
        execute(&read, json!({})).await.1,
        Outcome::Failed(_)
    ));
    read.nodes[1].config = json!({"tableId":id,"limit":"{{ $json.size }}","pagination":true});
    let small = run(&read, json!({"size":2})).await;
    assert_eq!(items(small, MAIN).await.len(), 2);
    read.nodes[1].config["filters"] = json!([{"column":score,"operator":"equal","value":5}]);
    let empty = run(&read, json!({"size":2})).await;
    assert_eq!(
        items(empty, "page").await,
        [json!({"rowsReturned":0,"hasMore":false,"nextCursor":null})]
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn pages_grouped_table_filters_with_resolved_operands(pool: PgPool) {
    let table = column(
        &pool,
        &table(&pool, "Filter pages").await,
        "Status",
        Kind::Text,
        None,
    )
    .await;
    let table = column(&pool, &table, "Priority", Kind::Int, None).await;
    let status = table.columns[0].id;
    let priority = table.columns[1].id;
    let mut ids = Vec::new();
    for (text, number) in [
        ("Open #1", 3),
        ("Open low", 1),
        ("Needs review", 5),
        ("Closed", 8),
    ] {
        let row = wormation_app::internal_tables::edit(
            &pool,
            TENANT,
            None,
            table.table.id,
            RowEdit::Create {
                cells: CellPatch {
                    values: [(status, json!(text)), (priority, json!(number))].into(),
                    ..Default::default()
                },
            },
        )
        .await
        .unwrap();
        ids.push(row.data.id);
    }
    let definition = FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", Value::Null),
            node(
                "list",
                KIND,
                json!({
                    "tableId": table.table.id,
                    "limit": 1,
                    "cursor": "{{ $json.cursor }}",
                    "filters": {"combinator":"and","children":[
                        {"column":priority,"operator":"greater","value":2},
                        {"combinator":"or","children":[
                            {"column":status,"operator":"starts_with","value":"{{ $json.prefix }}"},
                            {"column":status,"operator":"ends_with","value":"review"}
                        ]}
                    ]},
                }),
            ),
        ],
        edges: vec![Edge::new("start", "list")],
    };
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let flow = flows::save_version(
        &pool,
        &registry,
        TENANT,
        flows::Save {
            id: None,
            name: "Read filtered pages",
            enabled: false,
            definition: &definition,
            settings: Some(&FlowSettings {
                data_policy: Some(DataPolicy::Full),
                ..Default::default()
            }),
            expected_updated_at: None,
        },
        versions::Edit {
            table_authority: WRITER,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let run = async |input: Value, draft: &FlowDefinition| {
        let id = runs::start_authorized(
            &pool,
            &registry,
            TENANT,
            runs::Start {
                flow: flow.id,
                draft: Some(draft),
                trace_detail: false,
                trigger_node: None,
                target_node: None,
                stop_before_target: false,
                pinned_input: false,
                reuse_run: None,
                historical: None,
                breakpoint_nodes: &[],
                settings: Some(&FlowSettings {
                    data_policy: Some(DataPolicy::Full),
                    ..Default::default()
                }),
                input: &input,
            },
            WRITER,
        )
        .await
        .unwrap();
        let claim = queue::claim_next(&pool, "grouped-filter")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(claim.id, id);
        (id, execute_parallel(&pool, claim).await)
    };
    let first = run(json!({"prefix":"open"}), &definition).await;
    assert_eq!(first.1, Outcome::Succeeded);
    let output = queue::port_items(&pool, TENANT, first.0, "list", MAIN)
        .await
        .unwrap();
    assert_eq!(output[0]["id"], json!(ids[0]));
    let metadata = queue::port_items(&pool, TENANT, first.0, "list", "page")
        .await
        .unwrap();
    let cursor = metadata[0]["nextCursor"].as_str().unwrap();
    assert_eq!(
        metadata,
        [json!({"rowsReturned":1,"hasMore":true,"nextCursor":cursor})]
    );
    let second = run(json!({"prefix":"open", "cursor":cursor}), &definition).await;
    assert_eq!(second.1, Outcome::Succeeded);
    let output = queue::port_items(&pool, TENANT, second.0, "list", MAIN)
        .await
        .unwrap();
    assert_eq!(output[0]["id"], json!(ids[2]));
    assert_eq!(
        queue::port_items(&pool, TENANT, second.0, "list", "page")
            .await
            .unwrap(),
        [json!({"rowsReturned":1,"hasMore":false,"nextCursor":null})]
    );
    let mut changed = definition.clone();
    changed.nodes[1].config["filters"]["children"][1]["combinator"] = json!("and");
    for (input, draft) in [
        (json!({"prefix":"closed","cursor":cursor}), &definition),
        (json!({"prefix":"open","cursor":cursor}), &changed),
    ] {
        let (_, outcome) = run(input, draft).await;
        assert!(
            matches!(&outcome, Outcome::Failed(error) if error.contains("restart paging")),
            "{outcome:?}"
        );
    }
    for (input, message) in [
        (json!({}), "returned no value"),
        (json!({"prefix":"x".repeat(64 * 1024)}), "64 KiB"),
    ] {
        let (_, outcome) = run(input, &definition).await;
        assert!(
            matches!(&outcome, Outcome::Failed(error) if error.contains("filters.2.1") && error.contains(message)),
            "{outcome:?}"
        );
    }
    let mut repeated = definition;
    repeated.nodes[1].config["filters"]["children"][1]["children"][0]["value"] =
        json!(["{{ $json.prefix }}", "{{ $json.prefix }}"]);
    let (_, outcome) = run(json!({"prefix": "x".repeat(40 * 1024)}), &repeated).await;
    assert!(
        matches!(&outcome, Outcome::Failed(error) if error.contains("filters.2.1") && error.contains("64 KiB")),
        "{outcome:?}"
    );
}

async fn table(pool: &PgPool, name: &str) -> Schema {
    tables::update_schema(
        pool,
        TENANT,
        None,
        None,
        None,
        SchemaEdit::CreateTable {
            name: name.into(),
            folder_id: None,
        },
    )
    .await
    .unwrap()
    .unwrap()
}

async fn column(
    pool: &PgPool,
    table: &Schema,
    name: &str,
    kind: Kind,
    target: Option<Uuid>,
) -> Schema {
    tables::update_schema(
        pool,
        TENANT,
        None,
        Some(table.table.id),
        Some(table.table.revision),
        SchemaEdit::AddColumn {
            column: ColumnSpec {
                name: name.into(),
                kind,
                length: None,
                target_table: target,
                label_column: None,
                settings: None,
            },
            index_mode: None,
        },
    )
    .await
    .unwrap()
    .unwrap()
}

async fn count(pool: &PgPool, table: Uuid) -> i32 {
    sqlx::query_scalar("SELECT row_count FROM internal_tables WHERE tenant_id = $1 AND id = $2")
        .bind(TENANT)
        .bind(table)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn publishes_linked_table_workflow_and_checkpoints_writes_once(pool: PgPool) {
    let customers = column(
        &pool,
        &table(&pool, "Customers").await,
        "Name",
        Kind::Text,
        None,
    )
    .await;
    let name = &customers.columns[0];
    let saved = wormation_app::internal_tables::edit(
        &pool,
        TENANT,
        None,
        customers.table.id,
        RowEdit::Create {
            cells: CellPatch {
                values: [(name.id, json!("Münch"))].into(),
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    let customer = saved.data.id;
    let requests = column(
        &pool,
        &table(&pool, "Requests").await,
        "Customer",
        Kind::Link,
        Some(customers.table.id),
    )
    .await;
    let requests = column(&pool, &requests, "Subject", Kind::Text, None).await;
    let link = &requests.columns[0];
    let subject = &requests.columns[1];
    let definition = FlowDefinition {
        nodes: vec![
            node("hook", "trigger.webhook", json!({"path":"request-entry"})),
            node(
                "lookup",
                KIND,
                json!({
                    "tableId": customers.table.id, "operation": "list", "limit": 1,
                    "filters": [{"column": name.id, "operator": "equal", "value": "{{ $json.customer }}"}],
                }),
            ),
            node(
                "record",
                KIND,
                json!({
                    "tableId": requests.table.id, "operation": "create",
                    "values": {
                        (link.id.to_string()): "{{ $json.id }}",
                        (subject.id.to_string()): format!("Request for {{{{ $json.{} }}}}", name.key),
                    },
                }),
            ),
        ],
        edges: vec![Edge::new("hook", "lookup"), Edge::new("lookup", "record")],
    };
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let flow = flows::save_version(
        &pool,
        &registry,
        TENANT,
        flows::Save {
            id: None,
            name: "Register request",
            enabled: false,
            definition: &definition,
            settings: Some(&FlowSettings {
                data_policy: Some(DataPolicy::Full),
                parallel_nodes: true,
                ..Default::default()
            }),
            expected_updated_at: None,
        },
        versions::Edit {
            table_authority: WRITER,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let read_only = Authority {
        access: Access::Read,
        ..WRITER
    };
    assert!(matches!(
        flows::publish(&pool, &registry, &flow, read_only).await,
        Err(wormation_app::Error::Permission(_))
    ));
    let published = flows::publish(&pool, &registry, &flow, WRITER)
        .await
        .unwrap();
    assert!(matches!(
        flows::set_active(&pool, &registry, &published, read_only, true).await,
        Err(wormation_app::Error::Permission(_))
    ));
    assert!(
        flows::set_active(&pool, &registry, &published, WRITER, true)
            .await
            .unwrap()
            .enabled
    );
    let manual = runs::Start {
        flow: flow.id,
        draft: None,
        trace_detail: false,
        trigger_node: None,
        target_node: None,
        stop_before_target: false,
        pinned_input: false,
        reuse_run: None,
        historical: None,
        breakpoint_nodes: &[],
        settings: None,
        input: &Value::Null,
    };
    assert!(matches!(
        runs::start_authorized(&pool, &registry, TENANT, manual, read_only).await,
        Err(wormation_app::Error::Permission(_))
    ));

    let slug = triggers::tenant_slug(&pool, TENANT).await.unwrap().unwrap();
    let route = triggers::lookup_webhook(&pool, &slug, "request-entry")
        .await
        .unwrap()
        .unwrap();
    let run = triggers::enqueue_webhook(&pool, &route, &json!({"customer": "MÜNCH"}))
        .await
        .unwrap()
        .unwrap();
    let claim = queue::claim_next(&pool, "first").await.unwrap().unwrap();
    assert_eq!(claim.id, run);
    assert_eq!(execute_parallel(&pool, claim).await, Outcome::Succeeded);
    assert_eq!(
        queue::port_items(&pool, TENANT, run, "lookup", MAIN)
            .await
            .unwrap(),
        [json!({"id": customer, "revision": 1, (name.key.clone()): "Münch"})]
    );
    assert_eq!(
        queue::port_items(&pool, TENANT, run, "lookup", "page")
            .await
            .unwrap(),
        [json!({"rowsReturned":1,"hasMore":false,"nextCursor":null})]
    );
    let output = queue::port_items(&pool, TENANT, run, "record", MAIN)
        .await
        .unwrap();
    assert_eq!(
        output,
        [json!({
            "id": output[0]["id"], "revision": 1,
            (link.key.clone()): customer, (subject.key.clone()): "Request for Münch",
        })]
    );
    assert_eq!(count(&pool, requests.table.id).await, 1);
    sqlx::query("UPDATE runs SET heartbeat_at = now() - interval '1 minute' WHERE tenant_id = $1 AND id = $2")
        .bind(TENANT).bind(run).execute(&pool).await.unwrap();
    assert_eq!(queue::requeue_stale(&pool, 30, 5).await.unwrap(), 1);
    let reclaimed = queue::claim_next(&pool, "replacement")
        .await
        .unwrap()
        .unwrap();
    let token = reclaimed.claim();
    assert_eq!(reclaimed.id, run);
    assert_eq!(execute_parallel(&pool, reclaimed).await, Outcome::Succeeded);
    queue::finish(&pool, token, RunStatus::Succeeded, None)
        .await
        .unwrap();
    assert_eq!(count(&pool, requests.table.id).await, 1);

    let mut oversized = definition;
    oversized.nodes[0] = node("hook", "trigger.start", Value::Null);
    oversized.nodes[1].config["filters"] = json!([]);
    oversized.nodes[2].config["values"][subject.id.to_string()] = json!("x".repeat(4096));
    let run = queue::enqueue(
        &pool,
        TENANT,
        flow.id,
        queue::Start {
            table_authority: WRITER,
            ..queue::Start::new("fixture", queue::RunMode::Manual)
        },
        &json!({}),
        Some(&oversized),
    )
    .await
    .unwrap()
    .unwrap();
    let claimed = queue::claim_next(&pool, "rollback").await.unwrap().unwrap();
    assert_eq!(claimed.id, run);
    let token = claimed.claim();
    let limits = crate::executor::Limits {
        max_node_output_bytes: 1024,
        ..LIMITS
    };
    let result = crate::executor::run(
        &pool,
        &registry,
        limits,
        claimed,
        &wormation_credentials::NoCredentials,
    )
    .await
    .unwrap();
    assert!(matches!(result, Outcome::Failed(_)), "{result:?}");
    assert_eq!(
        count(&pool, requests.table.id).await,
        1,
        "failed output rolls back the write"
    );
    queue::finish(
        &pool,
        token,
        RunStatus::Failed,
        Some("fixture output limit"),
    )
    .await
    .unwrap();

    let row_id = &output[0]["id"];
    let edit = FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", Value::Null),
            node(
                "get",
                KIND,
                json!({"tableId": requests.table.id, "operation": "get", "rowId": "{{ $json.id }}"}),
            ),
            node(
                "update",
                KIND,
                json!({
                    "tableId": requests.table.id, "operation": "update", "rowId": "{{ $json.id }}",
                    "revision": "{{ $json.revision }}", "values": {(subject.id.to_string()): "Updated"},
                }),
            ),
            node(
                "delete",
                KIND,
                json!({
                    "tableId": requests.table.id, "operation": "delete", "rowId": "{{ $json.id }}",
                    "revision": "{{ $json.revision }}",
                }),
            ),
        ],
        edges: vec![
            Edge::new("start", "get"),
            Edge::new("get", "update"),
            Edge::new("update", "delete"),
        ],
    };
    let run = runs::start_authorized(
        &pool,
        &registry,
        TENANT,
        runs::Start {
            flow: flow.id,
            draft: Some(&edit),
            trace_detail: false,
            trigger_node: None,
            target_node: None,
            stop_before_target: false,
            pinned_input: false,
            reuse_run: None,
            historical: None,
            breakpoint_nodes: &[],
            settings: None,
            input: &json!({"id": row_id}),
        },
        WRITER,
    )
    .await
    .unwrap();
    let claimed = queue::claim_next(&pool, "crud").await.unwrap().unwrap();
    assert_eq!(run, claimed.id);
    assert_eq!(execute_parallel(&pool, claimed).await, Outcome::Succeeded);
    assert_eq!(
        queue::port_items(&pool, TENANT, run, "get", MAIN)
            .await
            .unwrap(),
        output
    );
    let updated = queue::port_items(&pool, TENANT, run, "update", MAIN)
        .await
        .unwrap();
    assert_eq!(
        updated,
        [json!({
            "id": row_id, "revision": 2,
            (link.key.clone()): customer, (subject.key.clone()): "Updated",
        })]
    );
    let deleted = queue::port_items(&pool, TENANT, run, "delete", MAIN)
        .await
        .unwrap();
    assert_eq!(deleted, [json!({"id": row_id})]);
    assert_eq!(count(&pool, requests.table.id).await, 0);
}
