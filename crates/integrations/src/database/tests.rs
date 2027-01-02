use std::{collections::BTreeMap, time::Instant};

use wormation_credentials::{CredentialResolver, ResolveError, SecretFields};
use wormation_db::{Uuid, credential_jobs::DatabaseCatalogRequest};
use wormation_nodes::{NodeContext, PortItems, RunInfo, execute_with_parameters};

use super::*;

#[path = "../../../dashboards/tests/support/group_parity.rs"]
mod group_parity;
mod mssql_live;
mod oracle_live;

#[tokio::test]
async fn postgres_tls_never_falls_back_to_plaintext() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut credential = TestCredential {
        db: Database::Postgres,
        port: listener.local_addr().unwrap().port().to_string(),
    }
    .resolved();
    for mode in [None, Some("verify-full"), Some("require")] {
        credential.public.remove("tls");
        if let Some(mode) = mode {
            credential.public.insert("tls".into(), mode.into());
        }
        let server = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            assert_eq!(socket.read_u32().await.unwrap(), 8);
            assert_eq!(socket.read_u32().await.unwrap(), 80877103);
            socket.write_all(b"N").await.unwrap();
            assert_eq!(socket.read(&mut [0]).await.unwrap(), 0);
        };
        let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(test(&credential), server)
        })
        .await
        .unwrap();
        assert!(result.unwrap_err().contains("server does not support TLS"));
    }
}

struct TestCredential {
    db: Database,
    port: String,
}

impl TestCredential {
    fn resolved(&self) -> Resolved {
        Resolved {
            kind: self.db.credential_kind().into(),
            public: BTreeMap::from([
                ("host".into(), "127.0.0.1".into()),
                ("port".into(), self.port.clone()),
                (
                    "username".into(),
                    match self.db {
                        Database::Postgres => "postgres".into(),
                        Database::Mssql => "sa".into(),
                        Database::Oracle => "wormtest".into(),
                        _ => "root".into(),
                    },
                ),
                ("database".into(), "wormation_test".into()),
                ("serviceName".into(), "FREEPDB1".into()),
                (
                    "tls".into(),
                    if matches!(self.db, Database::Mssql) {
                        "require".into()
                    } else {
                        "disable".into()
                    },
                ),
            ]),
            secrets: SecretFields::from_strings(BTreeMap::from([(
                "password".into(),
                // SQL Server requires a digit and an uppercase letter.
                if matches!(self.db, Database::Oracle) {
                    "WormationTest366".into()
                } else if matches!(self.db, Database::Mssql) {
                    "Wormation-test1".into()
                } else {
                    "wormation-test".into()
                },
            )])),
        }
    }

    async fn execute(&self, mut config: Value, input: Vec<Value>) -> Result<PortItems, NodeError> {
        config["credential"] = json!(Uuid::nil());
        self.run_node(&self.db, config, input).await
    }

    async fn run_node(
        &self,
        node: &dyn Node,
        config: Value,
        input: Vec<Value>,
    ) -> Result<PortItems, NodeError> {
        self.run_cancellable(node, config, input, Default::default())
            .await
    }

    async fn run_cancellable(
        &self,
        node: &dyn Node,
        config: Value,
        input: Vec<Value>,
        cancellation: tokio_util::sync::CancellationToken,
    ) -> Result<PortItems, NodeError> {
        match execute_with_parameters(
            node,
            NodeContext {
                node_id: "database",
                config: &config,
                inputs: BTreeMap::from([("main".into(), input)]),
                run: RunInfo {
                    timezone: Default::default(),
                    run_id: "test",
                    tenant_id: None,
                    manual: true,
                    input: &Value::Null,
                    variables: &Value::Null,
                },
                resumed: false,
                credentials: self,
                collect_item_errors: false,
                cancellation,
                node_outputs: None,
                lineage: None,
                ai: None,
            },
        )
        .await?
        {
            NodeResult::Output(ports) => Ok(ports),
            _ => panic!("expected database output"),
        }
    }

    async fn sql(&self, operation: &str, sql: &str) -> PortItems {
        if matches!(self.db, Database::Mysql)
            && [
                "CREATE PROCEDURE",
                "DROP PROCEDURE",
                "CREATE FUNCTION",
                "DROP FUNCTION",
            ]
            .iter()
            .any(|prefix| sql.starts_with(prefix))
        {
            let DbConnection::Mysql(mut conn) = self.db.connect(&self.resolved()).await.unwrap()
            else {
                unreachable!()
            };
            sqlx::raw_sql(AssertSqlSafe(sql))
                .execute(&mut conn)
                .await
                .unwrap();
            return PortItems::new();
        }
        self.execute(
            json!({"operation": operation, "sql": sql, "sqlVersion": 1}),
            vec![json!({})],
        )
        .await
        .unwrap()
    }
}

#[async_trait]
impl CredentialResolver for TestCredential {
    async fn resolve(&self, _: Uuid) -> Result<Resolved, ResolveError> {
        Ok(self.resolved())
    }
}

#[tokio::test]
async fn live_mysql_to_postgres_mapping() {
    let (Ok(mysql), Ok(pg)) = (
        std::env::var("WORMATION_TEST_DATABASE_MYSQL_PORT"),
        std::env::var("WORMATION_TEST_DATABASE_POSTGRES_PORT"),
    ) else {
        return;
    };
    let source = TestCredential {
        db: Database::Mysql,
        port: mysql,
    };
    let target = TestCredential {
        db: Database::Postgres,
        port: pg,
    };
    let table = format!("map_{}", Uuid::new_v4().simple());
    source.sql("execute",&format!("CREATE TABLE {table} (customer_id VARCHAR(8), email VARCHAR(50), given_name VARCHAR(50), family_name VARCHAR(50))")).await;
    source
        .sql(
            "execute",
            &format!("INSERT INTO {table} VALUES ('007',' A@B.test ','Ada','L.')"),
        )
        .await;
    target.sql("execute",&format!("CREATE TABLE {table} (\"customerId\" text PRIMARY KEY, email text NOT NULL, full_name text NOT NULL, created_at timestamptz NOT NULL DEFAULT now(), sequence_number bigint GENERATED ALWAYS AS IDENTITY)")).await;
    let page = browse(
        &target.resolved(),
        &DatabaseCatalogRequest {
            namespace: Some("public".into()),
            relation: Some(table.clone()),
            search: String::new(),
            offset: 0,
            limit: 50,
        },
    )
    .await
    .unwrap();
    assert!(
        page.columns
            .iter()
            .any(|c| c.name == "created_at" && c.has_default)
    );
    assert!(
        page.columns
            .iter()
            .any(|c| c.name == "sequence_number" && c.generated)
    );
    let rows = source
        .execute(
            json!({"operation":"select","namespace":"wormation_test","relation":table}),
            vec![json!({})],
        )
        .await
        .unwrap()
        .remove("main")
        .unwrap();
    let config = json!({"version":2,"rules":[{"from":["customer_id"],"to":["customerId"]},{"from":["email"],"to":["email"],"transforms":["{{ trim($value) }}","{{ lower($value) }}"]},{"expr":"{{ $json.given_name + ' ' + $json.family_name }}","to":["full_name"]}]});
    let preview = wormation_nodes::preview_mapping(&config, &rows).unwrap();
    assert!(target.sql("query", &format!("SELECT * FROM {table}")).await["main"].is_empty());
    let registry = Registry::with_builtins(&wormation_nodes::BuiltinOptions::default());
    let mapper = registry.lookup("core.mapFields", Some(2)).unwrap();
    let mapped = source
        .run_node(mapper.as_ref(), config, rows)
        .await
        .unwrap()
        .remove("main")
        .unwrap();
    assert_eq!(preview[0]["value"], mapped[0]);
    for _ in 0..2 {
        target.execute(json!({"operation":"upsert","namespace":"public","relation":table,"keys":"customerId","values":"{{ $json }}"}),mapped.clone()).await.unwrap();
    }
    let persisted = target
        .sql(
            "query",
            &format!(
                "SELECT \"customerId\",email,full_name FROM {table} WHERE created_at IS NOT NULL"
            ),
        )
        .await;
    assert_eq!(
        persisted["main"],
        vec![json!({"customerId":"007","email":"a@b.test","full_name":"Ada L."})]
    );
    for db in [&source, &target] {
        db.sql("execute", &format!("DROP TABLE {table}")).await;
    }
}

#[tokio::test]
async fn live_postgres_database_nodes() {
    live(Database::Postgres, "WORMATION_TEST_DATABASE_POSTGRES_PORT").await;
}

#[tokio::test]
async fn live_postgres_expression_clock_in_zoned_columns() {
    let Ok(port) = std::env::var("WORMATION_TEST_DATABASE_POSTGRES_PORT") else {
        return;
    };
    let pg = TestCredential {
        db: Database::Postgres,
        port,
    };
    let table = format!("clock_{}", Uuid::new_v4().simple());
    pg.sql(
        "execute",
        &format!("CREATE TABLE {table} (id int PRIMARY KEY, created_at timestamptz NOT NULL)"),
    )
    .await;
    for (op, expr) in [
        ("insert", "{{ $now }}"),
        ("upsert", "{{ $now.sub(15, 'minutes') }}"),
    ] {
        let mut config = json!({"operation":op,"relation":table,"writeFields":[
            {"column":"id","literal":1},{"column":"created_at","expression":expr}
        ]});
        if op == "upsert" {
            config["keys"] = json!("id");
        }
        pg.execute(config, vec![json!({})]).await.unwrap();
        let rows = pg.sql("query",&format!("SELECT created_at, created_at < now() - interval '10 minutes' AS past FROM {table}")).await;
        assert_eq!(rows["main"].len(), 1);
        assert!(
            rows["main"][0]["created_at"]
                .as_str()
                .unwrap()
                .ends_with('Z')
        );
        assert_eq!(rows["main"][0]["past"], op == "upsert");
    }
    pg.sql("execute", &format!("DROP TABLE {table}")).await;
}

#[tokio::test]
async fn live_postgres_writes_coerce_mapped_column_types() {
    let Ok(port) = std::env::var("WORMATION_TEST_DATABASE_POSTGRES_PORT") else {
        return;
    };
    let pg = TestCredential {
        db: Database::Postgres,
        port,
    };
    let table = format!("typed_writes_{}", Uuid::new_v4().simple());
    pg.sql(
        "execute",
        &format!(
            "CREATE TABLE {table} (
                id integer PRIMARY KEY,
                flag boolean,
                tiny smallint,
                medium integer,
                big bigint,
                single real,
                double double precision,
                amount numeric(20, 2),
                amount_text numeric(30, 2),
                label varchar(64),
                note text,
                code char(5),
                uid uuid,
                day date,
                clock time,
                local_stamp timestamp without time zone,
                zoned_stamp timestamptz,
                document json,
                payload jsonb,
                raw bytea,
                flags boolean[],
                tinies smallint[],
                mediums integer[],
                bigs bigint[],
                labels text[],
                codes varchar(8)[],
                letters char(3)[]
            )"
        ),
    )
    .await;
    let row = json!({
        "id": 1,
        "flag": true,
        "tiny": -12,
        "medium": 34567,
        "big": i64::MAX,
        "single": 1.5,
        "double": 2.25,
        "amount": 123.45,
        "amount_text": "98765432101234567890.12",
        "label": "varchar",
        "note": "Käse O'Reilly \"quoted\"\nline",
        "code": "ab",
        "uid": "00000000-0000-4000-8000-000000000001",
        "day": "2026-12-15",
        "clock": "10:11:12.123456",
        "local_stamp": "2026-12-15T10:11:12.123456",
        "zoned_stamp": "2026-12-15T12:11:12+02:00",
        "document": {"kind": "json", "n": 1},
        "payload": {"kind": "jsonb", "items": [1, "two", true, null]},
        "raw": "\\xdeadbeef",
        "flags": [true, false],
        "tinies": [-1, 2],
        "mediums": [3, -4],
        "bigs": [i64::MAX, i64::MIN],
        "labels": ["a", "O'Reilly", "line\nbreak", "Käse"],
        "codes": ["ab", "cd"],
        "letters": ["ab", "cd"]
    });
    let mut expected = row.clone();
    expected["amount"] = json!("123.45");
    expected["code"] = json!("ab   ");
    expected["letters"] = json!(["ab ", "cd "]);
    expected["zoned_stamp"] = json!("2026-12-15T10:11:12Z");
    expected["raw"] = json!({"base64": "3q2+7w=="});
    let fields: Vec<Value> = row
        .as_object()
        .unwrap()
        .keys()
        .map(|column| json!({"column": column, "expression": format!("{{{{ $json.{column} }}}}" )}))
        .collect();
    let insert = json!({
        "operation": "insert",
        "relation": table,
        "writeFields": fields
    });
    let inserted = pg.execute(insert.clone(), vec![row.clone()]).await.unwrap();
    assert_eq!(inserted["main"], [json!({"rowsAffected": 1})]);

    let mut null_row = serde_json::Map::new();
    null_row.insert("id".into(), json!(2));
    for column in row
        .as_object()
        .unwrap()
        .keys()
        .filter(|column| *column != "id")
    {
        null_row.insert(column.clone(), Value::Null);
    }
    let null_row = Value::Object(null_row);
    let inserted = pg.execute(insert, vec![null_row.clone()]).await.unwrap();
    assert_eq!(inserted["main"], [json!({"rowsAffected": 1})]);

    let select = format!("SELECT * FROM {table} ORDER BY id");
    let rows = pg.sql("query", &select).await;
    assert_eq!(rows["main"], [expected.clone(), null_row.clone()]);

    let mut updated = row.clone();
    updated["flag"] = json!(false);
    updated["tiny"] = json!(7);
    updated["medium"] = json!(-8);
    updated["big"] = json!(-42);
    updated["single"] = json!(-1.5);
    updated["double"] = json!(-2.25);
    updated["amount"] = json!(0.5);
    updated["amount_text"] = json!("2.50");
    updated["label"] = json!("changed");
    updated["note"] = json!("updated note");
    updated["code"] = json!("xy");
    updated["uid"] = json!("00000000-0000-4000-8000-000000000002");
    updated["day"] = json!("2027-01-02");
    updated["clock"] = json!("23:59:58.654321");
    updated["local_stamp"] = json!("2027-01-02T23:59:58.654321");
    updated["zoned_stamp"] = json!("2027-01-02T23:59:58Z");
    updated["document"] = json!({"kind": "json", "n": 2});
    updated["payload"] = json!({"kind": "jsonb", "items": [3, "four"]});
    updated["raw"] = json!("\\x00ff10");
    updated["flags"] = json!([false, true]);
    updated["tinies"] = json!([7]);
    updated["mediums"] = json!([-8]);
    updated["bigs"] = json!([i64::MIN, i64::MAX]);
    updated["labels"] = json!(["changed"]);
    updated["codes"] = json!(["xy"]);
    updated["letters"] = json!(["ef"]);
    let mut expected_updated = updated.clone();
    expected_updated["amount"] = json!("0.5");
    expected_updated["code"] = json!("xy   ");
    expected_updated["letters"] = json!(["ef "]);
    expected_updated["amount_text"] = json!("2.5");
    expected_updated["raw"] = json!({"base64": "AP8Q"});
    let upserted = pg
        .execute(
            json!({
                "operation": "upsert",
                "relation": table,
                "keys": "id",
                "values": "{{ $json }}"
            }),
            vec![updated],
        )
        .await
        .unwrap();
    assert_eq!(upserted["main"], [json!({"rowsAffected": 1})]);
    let rows = pg.sql("query", &select).await;
    assert_eq!(rows["main"], [expected_updated, null_row]);
    pg.sql("execute", &format!("DROP TABLE {table}")).await;
}

#[tokio::test]
async fn live_postgres_writes_coerce_domains_and_enums() {
    let Ok(port) = std::env::var("WORMATION_TEST_DATABASE_POSTGRES_PORT") else {
        return;
    };
    let pg = TestCredential {
        db: Database::Postgres,
        port,
    };
    let table = format!("typed_custom_{}", Uuid::new_v4().simple());
    let email_domain = format!("{table}_email");
    let positive_domain = format!("{table}_positive");
    let status_enum = format!("{table}_status");
    pg.sql(
        "execute",
        &format!("CREATE DOMAIN {email_domain} AS text CHECK (VALUE LIKE '%@%')"),
    )
    .await;
    pg.sql(
        "execute",
        &format!("CREATE DOMAIN {positive_domain} AS integer CHECK (VALUE > 0)"),
    )
    .await;
    pg.sql(
        "execute",
        &format!("CREATE TYPE {status_enum} AS ENUM ('new', 'done')"),
    )
    .await;
    pg.sql(
        "execute",
        &format!(
            "CREATE TABLE {table} (id integer PRIMARY KEY, email {email_domain}, positive {positive_domain}, status {status_enum})"
        ),
    )
    .await;
    let fields = ["id", "email", "positive", "status"]
        .into_iter()
        .map(|column| json!({"column": column, "expression": format!("{{{{ $json.{column} }}}}" )}))
        .collect::<Vec<_>>();
    let inserted = pg
        .execute(
            json!({
                "operation": "insert",
                "relation": table,
                "writeFields": fields
            }),
            vec![json!({
                "id": 1,
                "email": "ada@example.test",
                "positive": 3,
                "status": "new"
            })],
        )
        .await
        .unwrap();
    assert_eq!(inserted["main"], [json!({"rowsAffected": 1})]);
    let select = format!(
        "SELECT id, email::text AS email, positive::integer AS positive, status::text AS status FROM {table}"
    );
    let rows = pg.sql("query", &select).await;
    assert_eq!(
        rows["main"],
        [json!({
            "id": 1,
            "email": "ada@example.test",
            "positive": 3,
            "status": "new"
        })]
    );
    let upserted = pg
        .execute(
            json!({
                "operation": "upsert",
                "relation": table,
                "keys": "id",
                "values": "{{ $json }}"
            }),
            vec![json!({
                "id": 1,
                "email": "grace@example.test",
                "positive": 5,
                "status": "done"
            })],
        )
        .await
        .unwrap();
    assert_eq!(upserted["main"], [json!({"rowsAffected": 1})]);
    let rows = pg.sql("query", &select).await;
    assert_eq!(
        rows["main"],
        [json!({
            "id": 1,
            "email": "grace@example.test",
            "positive": 5,
            "status": "done"
        })]
    );
    pg.sql("execute", &format!("DROP TABLE {table}")).await;
    pg.sql("execute", &format!("DROP DOMAIN {email_domain}"))
        .await;
    pg.sql("execute", &format!("DROP DOMAIN {positive_domain}"))
        .await;
    pg.sql("execute", &format!("DROP TYPE {status_enum}")).await;
}

#[tokio::test]
async fn live_dashboard_stat_area_and_zoom_including_mssql() {
    use wormation_dashboards::{ChartConfig, Panel, TimeRange, parse_timezone, resolve_range};

    for (db, engine, timestamp) in [
        (Database::Postgres, "POSTGRES", "TIMESTAMPTZ"),
        (Database::Mysql, "MYSQL", "DATETIME(6)"),
        (Database::Mariadb, "MARIADB", "DATETIME(6)"),
        (Database::Mssql, "MSSQL", "DATETIME2"),
    ] {
        let Ok(port) = std::env::var(format!("WORMATION_TEST_DATABASE_{engine}_PORT")) else {
            continue;
        };
        let fixture = TestCredential { db, port };
        let table = format!("orders_{}", Uuid::new_v4().simple());
        let payload = match db {
            Database::Mssql => "NVARCHAR(MAX)",
            Database::Postgres => "JSONB",
            _ => "JSON",
        };
        fixture
            .sql(
                "execute",
                &format!("CREATE TABLE {table} (placed {timestamp}, amount DECIMAL(25,3), customer VARCHAR(20), channel VARCHAR(20), payload {payload})"),
            )
            .await;
        fixture
            .sql(
                "execute",
                &format!(
                    r#"INSERT INTO {table} VALUES
            ('2026-06-01 09:59:00', NULL, 'b', 'web', '{{}}'),
            ('2026-06-01 10:00:00', 9007199254740993.125, 'a', 'web', '{{"items":2}}'),
            ('2026-06-01 11:59:00', -1.125, 'a', 'store', '{{"items":3}}'),
            ('2026-06-01 12:00:00', 0, 'c', 'store', '{{}}')"#
                ),
            )
            .await;
        let mut panel: Panel = serde_json::from_value(json!({
            "id": Uuid::new_v4(), "title": "Orders",
            "source": {"kind":"database", "credential_id":Uuid::new_v4(), "schema":"", "table":table},
            "chart":{"kind":"area"},
            "query":{"dimensions":[{"kind":"time_bucket","column":"placed"}],
                     "time_column":"placed","bucket":"hour","measures":[{"op":"count_rows"}]}
        })).unwrap();
        let range = resolve_range(
            &TimeRange::Custom {
                start: "2026-06-01T10:00:00Z".parse().unwrap(),
                end: "2026-06-01T12:00:00Z".parse().unwrap(),
            },
            parse_timezone(Some("UTC")).unwrap(),
            chrono::Utc::now(),
            false,
        )
        .unwrap();
        let credential = fixture.resolved();
        let query = async |p: &Panel| {
            wormation_dashboards::validate_panel(p).unwrap();
            dashboard::run_dashboard_query(&credential, p, Some(&range), "UTC", 0)
                .await
                .unwrap_or_else(|e| panic!("{engine}: {e}"))
        };
        let area = query(&panel).await;
        assert_eq!(area.bucket_bounds.len(), 2, "{engine}");
        assert_eq!(area.rows[0][1], json!("1"), "{engine}");
        assert_eq!(area.rows[1][1], json!("1"), "{engine}");
        let mut page = panel.clone();
        page.chart = ChartConfig::Table { page_size: 1 };
        page.query = serde_json::from_value(json!({
            "columns":["channel"], "sort":[{"field":"placed","direction":"asc"}],
            "time_column":"placed"
        }))
        .unwrap();
        let first = query(&page).await;
        assert_eq!(first.rows, vec![vec![json!("web")]], "{engine}");
        assert!(first.has_more);
        let second = dashboard::run_dashboard_query(&credential, &page, Some(&range), "UTC", 1)
            .await
            .unwrap();
        assert_eq!(second.rows, vec![vec![json!("store")]], "{engine}");
        assert!(!second.has_more);
        page.query = serde_json::from_value(json!({
            "dimensions":[{"column":"channel","kind":"category"}],
            "measures":[{"op":"count_rows"}], "time_column":"placed"
        }))
        .unwrap();
        let grouped = query(&page).await;
        assert_eq!(
            grouped.rows,
            vec![vec![json!("store"), json!("1")]],
            "{engine}"
        );
        assert!(grouped.has_more);
        assert_eq!(grouped.total_rows, 2);
        let second = dashboard::run_dashboard_query(&credential, &page, Some(&range), "UTC", 1)
            .await
            .unwrap();
        assert_eq!(
            second.rows,
            vec![vec![json!("web"), json!("1")]],
            "{engine}"
        );
        assert!(!second.has_more);
        panel.chart = ChartConfig::Line {
            show_points: true,
            connect_gaps: false,
        };
        assert_eq!(area.rows, query(&panel).await.rows);
        panel.query.split_by = Some("channel".into());
        let split = query(&panel).await;
        panel.chart = ChartConfig::Area {
            show_points: false,
            connect_gaps: true,
        };
        assert_eq!(split.rows, query(&panel).await.rows);
        assert_eq!(split.bucket_bounds, area.bucket_bounds);
        assert_eq!(split.rows[0][1..], [json!("0"), json!("1")], "{engine}");
        assert_eq!(split.rows[1][1..], [json!("1"), json!("0")], "{engine}");
        panel.query.split_by = None;
        panel.chart = ChartConfig::Stat;
        panel.query.dimensions.clear();
        assert_eq!(query(&panel).await.rows, vec![vec![json!("2")]], "{engine}");
        let mut last = panel.clone();
        last.query = serde_json::from_value(json!({
            "time_column":"placed", "measures":[{"op":"last","column":"amount"}]
        }))
        .unwrap();
        let reading = query(&last).await;
        assert_eq!(reading.columns[0].kind, "decimal", "{engine}");
        assert_eq!(reading.rows, vec![vec![json!("-1.125")]], "{engine}");
        last.query.sort = serde_json::from_value(json!([{"field":"customer"}])).unwrap();
        let error = dashboard::run_dashboard_query(&credential, &last, Some(&range), "UTC", 0)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("tie-breaker"), "{engine}");
        last.query.sort = serde_json::from_value(json!([
            {"field":"customer"}, {"field":"placed"}
        ]))
        .unwrap();
        last.query.measures[0].column = Some("channel".into());
        let reading = query(&last).await;
        assert_eq!(reading.columns[0].kind, "text");
        assert_eq!(reading.rows, vec![vec![json!("store")]], "{engine}");
        last.query.measures[0].column = Some("payload".into());
        last.query.measures[0].json_path = Some("items".into());
        assert_eq!(query(&last).await.rows, vec![vec![json!("3")]], "{engine}");
        last.query = serde_json::from_value(json!({
            "measures":[{"op":"last","column":"amount"}],
            "sort":[{"field":"placed"}]
        }))
        .unwrap();
        for (customer, expected) in [
            ("a", json!("-1.125")),
            ("b", json!(null)),
            ("missing", json!(null)),
        ] {
            last.query.filters = serde_json::from_value(json!({
                "combinator":"and",
                "children":[{"column":"customer","operator":"equal","value":customer}]
            }))
            .unwrap();
            assert_eq!(query(&last).await.rows, [[expected]], "{engine}");
        }
        last.query.filters = None;
        last.query.sort = serde_json::from_value(json!([
            {"field":"channel"}, {"field":"amount"}
        ]))
        .unwrap();
        assert_eq!(
            query(&last).await.rows,
            [[json!("9007199254740993.125")]],
            "{engine}"
        );
        last.query =
            serde_json::from_value(json!({"measures":[{"op":"max","column":"placed"}]})).unwrap();
        last.display.stat =
            Some(serde_json::from_value(json!({"date_format":"relative"})).unwrap());
        let reading = query(&last).await;
        assert_eq!(
            reading.columns[0].kind,
            if matches!(db, Database::Postgres) {
                "timestamp"
            } else {
                "datetime"
            }
        );
        assert!(
            reading.rows[0][0]
                .as_str()
                .unwrap()
                .replace(' ', "T")
                .starts_with("2026-06-01T12:00:00")
        );
        let text = match db {
            Database::Mysql | Database::Mariadb => "CHAR",
            _ => "VARCHAR(64)",
        };
        let sql = format!(
            "SELECT CAST(COUNT(DISTINCT customer) AS {text}) AS customers,
                    CAST(SUM(amount) AS {text}) AS total FROM {table}
             WHERE placed >= '2026-06-01 10:00:00' AND placed < '2026-06-01 12:00:00'"
        );
        let direct = fixture.sql("query", &sql).await;
        let expected = &direct["main"][0];
        for (measure, column) in [
            (
                json!({"op":"count_distinct","column":"customer"}),
                "customers",
            ),
            (json!({"op":"sum","column":"amount"}), "total"),
        ] {
            panel.query.measures = vec![serde_json::from_value(measure).unwrap()];
            let result = query(&panel).await;
            assert_eq!(result.rows[0][0], expected[column], "{engine}");
            panel.chart = ChartConfig::Gauge {
                min: 0.0,
                max: 100.0,
            };
            assert_eq!(query(&panel).await.rows, result.rows);
            panel.chart = ChartConfig::Stat;
        }
        panel.query.measures = vec![
            serde_json::from_value(json!({
                "op":"sum","column":"payload","json_path":"items"
            }))
            .unwrap(),
        ];
        let items = query(&panel).await;
        assert!(
            matches!(items.rows[0][0].as_str(), Some("5" | "5.0000000000")),
            "{engine}: {:?}",
            items.rows
        );
        for (kind, dimensions, measures) in [
            ("funnel", 1, 1),
            ("tree", 2, 1),
            ("treemap", 2, 1),
            ("parallel", 1, 2),
            ("radar", 1, 3),
        ] {
            panel.chart = serde_json::from_value(json!({"kind":kind})).unwrap();
            panel.query.dimensions = ["channel", "customer"][..dimensions]
                .iter()
                .map(|column| {
                    serde_json::from_value(json!({"kind":"category","column":column})).unwrap()
                })
                .collect();
            panel.query.measures = [
                json!({"op":"count_rows"}),
                json!({"op":"sum","column":"amount"}),
                json!({"op":"count_distinct","column":"customer"}),
            ][..measures]
                .iter()
                .map(|m| serde_json::from_value(m.clone()).unwrap())
                .collect();
            let grouped = query(&panel).await;
            assert_eq!(grouped.rows.len(), 2, "{engine} {kind}");
            assert!(
                grouped
                    .rows
                    .iter()
                    .all(|row| row.len() == dimensions + measures && row[dimensions] == "1")
            );
        }
        fixture.sql("execute", &format!("DROP TABLE {table}")).await;
    }
}

/// Databases with a port in the environment, their column types for an instant
/// and for a local time, and the environment name.
fn dashboard_databases() -> Vec<(TestCredential, &'static str, &'static str, &'static str)> {
    [
        (Database::Postgres, "POSTGRES", "TIMESTAMPTZ", "TIMESTAMP"),
        (Database::Mysql, "MYSQL", "TIMESTAMP NULL", "DATETIME(6)"),
        (
            Database::Mariadb,
            "MARIADB",
            "TIMESTAMP NULL",
            "DATETIME(6)",
        ),
        (Database::Mssql, "MSSQL", "DATETIMEOFFSET", "DATETIME2"),
    ]
    .into_iter()
    .filter_map(|(db, engine, instant, local)| {
        let port = std::env::var(format!("WORMATION_TEST_DATABASE_{engine}_PORT")).ok()?;
        Some((TestCredential { db, port }, engine, instant, local))
    })
    .collect()
}

fn dashboard_range(start: &str, end: &str, tz: &str) -> wormation_dashboards::ResolvedRange {
    wormation_dashboards::resolve_range(
        &wormation_dashboards::TimeRange::Custom {
            start: start.parse().unwrap(),
            end: end.parse().unwrap(),
        },
        wormation_dashboards::parse_timezone(Some(tz)).unwrap(),
        chrono::Utc::now(),
        false,
    )
    .unwrap()
}

#[tokio::test]
async fn live_dashboard_columns_without_an_offset_use_the_source_time_zone_including_mssql() {
    for (fixture, engine, instant, local) in dashboard_databases() {
        let table = format!("zones_{}", Uuid::new_v4().simple());
        fixture
            .sql(
                "execute",
                &format!("CREATE TABLE {table} (happened {instant}, placed {local}, day DATE)"),
            )
            .await;
        let utc = if matches!(fixture.db, Database::Mssql | Database::Postgres) {
            "+00:00"
        } else {
            ""
        };
        // The same moments, once as instants and once as Berlin local time.
        let rows = [
            ("2026-06-01 06:59:59", "2026-06-01 08:59:59"),
            ("2026-06-01 07:30:00", "2026-06-01 09:30:00"),
            ("2026-06-01 08:15:00", "2026-06-01 10:15:00"),
            ("2026-06-01 09:00:00", "2026-06-01 11:00:00"),
        ]
        .map(|(a, b)| format!("('{a}{utc}', '{b}', '2026-06-01')"))
        .join(", ");
        fixture
            .sql("execute", &format!("INSERT INTO {table} VALUES {rows}"))
            .await;
        let credential = fixture.resolved();
        let range = dashboard_range(
            "2026-06-01T07:00:00Z",
            "2026-06-01T09:00:00Z",
            "Europe/Berlin",
        );
        for column in ["happened", "placed"] {
            let panel: wormation_dashboards::Panel = serde_json::from_value(json!({
                "id": Uuid::new_v4(), "title": "Zones",
                "source": {"kind":"database", "credential_id":Uuid::new_v4(), "schema":"", "table":table},
                "chart":{"kind":"line"},
                "query":{"dimensions":[{"kind":"time_bucket","column":column}],
                         "time_column":column,"bucket":"hour","measures":[{"op":"count_rows"}]}
            }))
            .unwrap();
            let result = dashboard::run_dashboard_query(
                &credential,
                &panel,
                Some(&range),
                "Europe/Berlin",
                0,
            )
            .await
            .unwrap_or_else(|e| panic!("{engine} {column}: {e}"));
            assert_eq!(
                result.rows,
                vec![
                    vec![json!("2026-06-01 09:00"), json!("1")],
                    vec![json!("2026-06-01 10:00"), json!("1")],
                ],
                "{engine} {column}"
            );
        }
        // A date belongs to every range that touches it.
        let panel: wormation_dashboards::Panel = serde_json::from_value(json!({
            "id": Uuid::new_v4(), "title": "Days",
            "source": {"kind":"database", "credential_id":Uuid::new_v4(), "schema":"", "table":table},
            "chart":{"kind":"line"},
            "query":{"dimensions":[{"kind":"time_bucket","column":"day"}],
                     "time_column":"day","bucket":"day","measures":[{"op":"count_rows"}]}
        }))
        .unwrap();
        let result =
            dashboard::run_dashboard_query(&credential, &panel, Some(&range), "Europe/Berlin", 0)
                .await
                .unwrap_or_else(|e| panic!("{engine} day: {e}"));
        assert_eq!(
            result.rows,
            vec![vec![json!("2026-06-01"), json!("4")]],
            "{engine} day"
        );
        fixture.sql("execute", &format!("DROP TABLE {table}")).await;
    }
}

fn expression_panel(table: &str, chart: Value, expression: &str) -> wormation_dashboards::Panel {
    serde_json::from_value(json!({
        "id": Uuid::new_v4(), "title": "Groups",
        "source": {"kind":"database", "credential_id":Uuid::new_v4(), "schema":"", "table":table},
        "chart": chart,
        "query":{"dimensions":[{"kind":"expression","expression":expression}],
                 "measures":[{"op":"count_rows"}]}
    }))
    .unwrap()
}

#[tokio::test]
async fn live_dashboard_expressions_match_the_evaluator_including_mssql() {
    use group_parity::{GROUP_EXPRESSIONS, actual_groups, expected_groups, group_rows};
    for (fixture, engine, instant, local) in dashboard_databases() {
        let table = format!("groups_{}", Uuid::new_v4().simple());
        let (text, json_type, flag, utc) = match fixture.db {
            Database::Mssql => ("NVARCHAR(100)", "NVARCHAR(MAX)", "BIT", "+00:00"),
            Database::Postgres => ("TEXT", "JSONB", "BOOLEAN", "+00:00"),
            _ => ("VARCHAR(100) CHARACTER SET utf8mb4", "JSON", "BOOLEAN", ""),
        };
        fixture
            .sql(
                "execute",
                &format!("CREATE TABLE {table} (name {text}, total DECIMAL(12,2), qty INT, paid {flag}, created {instant}, placed {local}, day DATE, payload {json_type})"),
            )
            .await;
        for row in group_rows() {
            let quoted = |value: &Value| match value {
                Value::Null => "NULL".to_owned(),
                Value::Bool(b) if matches!(fixture.db, Database::Mssql) => u8::from(*b).to_string(),
                Value::String(s) => {
                    let mut s = s.replace('\'', "''");
                    if matches!(fixture.db, Database::Mysql | Database::Mariadb) {
                        s = s.replace('\\', "\\\\");
                    }
                    let prefix = if matches!(fixture.db, Database::Mssql) {
                        "N"
                    } else {
                        ""
                    };
                    format!("{prefix}'{s}'")
                }
                other => other.to_string(),
            };
            let created = row["created"]
                .as_str()
                .map(|s| json!(s.replace('T', " ").replace('Z', utc)))
                .unwrap_or_default();
            let values = [
                &row["name"],
                &row["total"],
                &row["qty"],
                &row["paid"],
                &created,
                &row["placed"],
                &row["day"],
                &json!(row["payload"].to_string()),
            ]
            .map(quoted)
            .join(", ");
            fixture
                .sql("execute", &format!("INSERT INTO {table} VALUES ({values})"))
                .await;
        }
        let credential = fixture.resolved();
        let mut failures = Vec::new();
        for zone in ["Europe/Berlin", "America/New_York"] {
            let tz = wormation_dashboards::parse_timezone(Some(zone)).unwrap();
            for expression in GROUP_EXPRESSIONS {
                let panel =
                    expression_panel(&table, json!({"kind":"table","page_size":100}), expression);
                if let Err(e) = wormation_dashboards::validate_panel(&panel) {
                    failures.push(format!("{expression}: {e}"));
                    continue;
                }
                let expected = expected_groups(expression, tz);
                match dashboard::run_dashboard_query(&credential, &panel, None, zone, 0).await {
                    Ok(result) if actual_groups(&result) == expected => {}
                    Ok(result) => failures.push(format!(
                        "{expression} in {zone}\n  expected {expected:?}\n  actual   {:?}",
                        actual_groups(&result)
                    )),
                    Err(e) => failures.push(format!("{expression} in {zone}: {e}")),
                }
            }
        }
        fixture.sql("execute", &format!("DROP TABLE {table}")).await;
        assert!(failures.is_empty(), "{engine}\n{}", failures.join("\n"));
    }
}

#[tokio::test]
async fn live_dashboard_hour_of_day_including_mssql() {
    const HOUR: &str = "{{ $json.placed.formatDate(\"%H\") }}";
    for (fixture, engine, instant, local) in dashboard_databases() {
        let table = format!("hours_{}", Uuid::new_v4().simple());
        let json_type = match fixture.db {
            Database::Mssql => "NVARCHAR(MAX)",
            Database::Postgres => "JSONB",
            _ => "JSON",
        };
        fixture
            .sql(
                "execute",
                &format!("CREATE TABLE {table} (placed {instant}, placed_local {local}, channel VARCHAR(20), payload {json_type})"),
            )
            .await;
        let utc = match fixture.db {
            Database::Mssql | Database::Postgres => "+00:00",
            _ => "",
        };
        // Monday 09:15 and 14:30, Tuesday 14:45, then both 02:30 of the autumn change.
        let rows = [
            ("2026-06-01 07:15:00", "2026-06-01 09:15:00", "web"),
            ("2026-06-01 12:30:00", "2026-06-01 14:30:00", "web"),
            ("2026-06-02 12:45:00", "2026-06-02 14:45:00", "store"),
            ("2026-10-25 00:30:00", "2026-10-25 02:30:00", "web"),
            ("2026-10-25 01:30:00", "2026-10-25 02:30:00", "web"),
        ]
        .map(|(a, b, c)| format!("('{a}{utc}', '{b}', '{c}', '{{\"items\":2,\"kind\":\"x\"}}')"))
        .join(", ");
        fixture
            .sql("execute", &format!("INSERT INTO {table} VALUES {rows}"))
            .await;
        let credential = fixture.resolved();
        let zone = "Europe/Berlin";
        let june = dashboard_range("2026-05-31T22:00:00Z", "2026-06-30T22:00:00Z", zone);
        let run = async |panel: &wormation_dashboards::Panel, range| {
            wormation_dashboards::validate_panel(panel).unwrap();
            dashboard::run_dashboard_query(&credential, panel, range, zone, 0).await
        };
        let expected =
            [("02", "2"), ("09", "1"), ("14", "2")].map(|(h, n)| vec![json!(h), json!(n)]);
        for column in ["placed", "placed_local"] {
            let bar = expression_panel(
                &table,
                json!({"kind":"bar"}),
                &HOUR.replace("placed", column),
            );
            let result = run(&bar, None)
                .await
                .unwrap_or_else(|e| panic!("{engine}: {e}"));
            assert_eq!(result.rows.len(), 24, "{engine} {column}");
            for row in &expected {
                assert!(
                    result.rows.contains(row),
                    "{engine} {column}: {:?}",
                    result.rows
                );
            }
            assert_eq!(result.rows[0], [json!("00"), json!("0")]);

            // With a time filter the offsets come from the range.
            let mut filtered = bar.clone();
            filtered.query.time_column = Some(column.into());
            let result = run(&filtered, Some(&june)).await.unwrap();
            assert_eq!(result.rows[2][1], "0", "{engine} {column}");
            assert_eq!(result.rows[14][1], "2", "{engine} {column}");
        }

        let mut split = expression_panel(&table, json!({"kind":"bar"}), HOUR);
        split.query.split_by = Some("channel".into());
        let result = run(&split, None)
            .await
            .unwrap_or_else(|e| panic!("{engine}: {e}"));
        assert_eq!(result.rows.len(), 24, "{engine}");
        let store = result
            .columns
            .iter()
            .position(|c| c.label == "store")
            .unwrap();
        assert_eq!(result.rows[14][store], "1", "{engine}");

        // Mixed groupings, JSON measures and filters keep their parameters in order.
        let mut mixed = expression_panel(&table, json!({"kind":"table","page_size":10}), HOUR);
        mixed.query = serde_json::from_value(json!({
            "dimensions": [
                {"kind":"category","column":"payload","json_path":"kind"},
                {"kind":"expression","expression":HOUR,"label":"Hour"},
                {"kind":"category","column":"channel"}
            ],
            "measures": [{"op":"sum","column":"payload","json_path":"items"},{"op":"count_rows"}],
            "filters": {"combinator":"and","children":[{"column":"channel","operator":"equal","value":"web"}]},
            "sort": [{"field":"d1","direction":"desc"}]
        }))
        .unwrap();
        let result = run(&mixed, None)
            .await
            .unwrap_or_else(|e| panic!("{engine}: {e}"));
        assert_eq!(result.columns[1].label, "Hour");
        let cells: Vec<_> = result
            .rows
            .iter()
            .map(|r| {
                let sum: f64 = r[3].as_str().unwrap().parse().unwrap();
                (r[0].clone(), r[1].clone(), r[2].clone(), sum, r[4].clone())
            })
            .collect();
        assert_eq!(
            cells,
            [("14", 2.0, "1"), ("09", 2.0, "1"), ("02", 4.0, "2")].map(|(h, sum, n)| (
                json!("x"),
                json!(h),
                json!("web"),
                sum,
                json!(n)
            )),
            "{engine}"
        );

        // Negated filters include rows without a value. The earlier `ne` does not.
        fixture
            .sql(
                "execute",
                &format!("INSERT INTO {table} (channel) VALUES (NULL)"),
            )
            .await;
        for (operator, value, count) in [
            ("equal", "web", "4"),
            ("ne", "web", "1"),
            ("not_equal", "web", "2"),
            ("not_contains", "TOR", "5"),
            ("not_starts_with", "we", "2"),
            ("not_ends_with", "ore", "5"),
        ] {
            let mut stat = mixed.clone();
            stat.chart = wormation_dashboards::ChartConfig::Stat;
            stat.query = serde_json::from_value(json!({
                "measures": [{"op":"count_rows"}],
                "filters": {"combinator":"and","children":[{"column":"channel","operator":operator,"value":value}]}
            }))
            .unwrap();
            let result = run(&stat, None)
                .await
                .unwrap_or_else(|e| panic!("{engine}: {e}"));
            assert_eq!(result.rows, [[json!(count)]], "{engine} {operator}");
        }

        let gone = expression_panel(&table, json!({"kind":"bar"}), "{{ $json.gone.upper() }}");
        let error = run(&gone, None).await.unwrap_err();
        assert_eq!(
            error.kind,
            wormation_dashboards::PanelErrorKind::MissingColumn,
            "{engine}"
        );
        let missing = expression_panel("no_such_table", json!({"kind":"bar"}), HOUR);
        let error = run(&missing, None).await.unwrap_err();
        assert_eq!(
            error.kind,
            wormation_dashboards::PanelErrorKind::MissingSource,
            "{engine}"
        );

        // Two centuries of clock changes need a time filter where offsets are bound.
        if !matches!(fixture.db, Database::Postgres) {
            let (first, last) = match fixture.db {
                Database::Mssql => ("1850-01-01 00:00:00+00:00", "2100-01-01 00:00:00+00:00"),
                _ => ("1970-01-02 00:00:00", "2038-01-01 00:00:00"),
            };
            fixture
                .sql(
                    "execute",
                    &format!("INSERT INTO {table} (placed) VALUES ('{first}'), ('{last}')"),
                )
                .await;
            let result = run(&expression_panel(&table, json!({"kind":"bar"}), HOUR), None).await;
            if matches!(fixture.db, Database::Mssql) {
                assert!(
                    result.unwrap_err().message.contains("time filter"),
                    "{engine}"
                );
            } else {
                assert_eq!(result.unwrap().rows[14][1], "2", "{engine}");
            }
        }
        fixture.sql("execute", &format!("DROP TABLE {table}")).await;
    }
}

#[tokio::test]
async fn live_mysql_database_nodes() {
    live(Database::Mysql, "WORMATION_TEST_DATABASE_MYSQL_PORT").await;
}

#[tokio::test]
async fn live_mariadb_database_nodes() {
    live(Database::Mariadb, "WORMATION_TEST_DATABASE_MARIADB_PORT").await;
}

struct CacheRedis(String);

#[async_trait]
impl CredentialResolver for CacheRedis {
    async fn resolve(&self, _: Uuid) -> Result<Resolved, ResolveError> {
        Ok(Resolved {
            kind: "redis".into(),
            public: BTreeMap::from([
                ("host".into(), "127.0.0.1".into()),
                ("port".into(), self.0.clone()),
                ("tls".into(), "disable".into()),
            ]),
            secrets: SecretFields::from_strings(BTreeMap::new()),
        })
    }
}

#[tokio::test]
async fn live_content_cache_pilot_matches_redis_and_postgres() {
    let (Ok(pg_port), Ok(redis_port)) = (
        std::env::var("WORMATION_TEST_DATABASE_POSTGRES_PORT"),
        std::env::var("WORMATION_TEST_VALKEY_PORT"),
    ) else {
        eprintln!(
            "Skipping: set WORMATION_TEST_DATABASE_POSTGRES_PORT and WORMATION_TEST_VALKEY_PORT"
        );
        return;
    };
    let pg = TestCredential {
        db: Database::Postgres,
        port: pg_port,
    };
    let credentials = CacheRedis(redis_port);
    let mut registry = wormation_nodes::Registry::with_builtins(&Default::default());
    crate::kv::register(&mut registry);
    let redis = registry.get("integration.redis").unwrap();
    let id = Uuid::new_v4().simple().to_string();
    let relation = format!("cache_pilot_{id}");
    let key = format!("https://example.test/articles/{id}");
    pg.sql("execute", &format!(
        "CREATE TABLE {relation} (url text PRIMARY KEY, content jsonb NOT NULL, expires_at timestamptz NOT NULL)"
    )).await;

    let redis_call = async |operation: &str, ttl: u32, document: &Value| {
        let config = json!({
            "credential": Uuid::nil(), "operation": operation, "key": "{{ $json.url }}",
            "value": "{{ $json.document }}", "expires": ttl,
        });
        let output = redis
            .execute(NodeContext {
                node_id: "redis",
                config: &config,
                inputs: PortItems::from([(
                    "main".into(),
                    vec![json!({"url": key, "document": document.to_string()})],
                )]),
                run: RunInfo {
                    timezone: Default::default(),
                    run_id: "cache-pilot",
                    tenant_id: None,
                    manual: true,
                    input: &Value::Null,
                    variables: &Value::Null,
                },
                resumed: false,
                credentials: &credentials,
                collect_item_errors: false,
                cancellation: Default::default(),
                node_outputs: None,
                lineage: None,
                ai: None,
            })
            .await
            .unwrap();
        let NodeResult::Output(ports) = output else {
            panic!("expected Redis output")
        };
        ports["main"][0].clone()
    };
    let lookup = json!({
        "operation": "query", "sqlVersion": 1,
        "sql": format!("SELECT content FROM {relation} WHERE url = $1 AND expires_at > now()"),
        "parameters": ["{{ $json.url }}"],
    });
    let input =
        |doc: &Value, ttl| vec![json!({"url": key, "document": doc.to_string(), "ttl": ttl})];
    let upsert = json!({
        "operation": "execute", "sqlVersion": 1,
        "sql": format!("INSERT INTO {relation} (url, content, expires_at)
            VALUES ($1, $2::text::jsonb, now() + make_interval(secs => $3::bigint::float8))
            ON CONFLICT (url) DO UPDATE SET content = EXCLUDED.content, expires_at = EXCLUDED.expires_at"),
        "parameters": ["{{ $json.url }}", "{{ $json.document }}", "{{ $json.ttl }}"],
    });
    assert!(redis_call("get", 0, &Value::Null).await["value"].is_null());
    assert!(
        pg.execute(lookup.clone(), input(&Value::Null, 0))
            .await
            .unwrap()["main"]
            .is_empty()
    );

    let current = json!({"title":"Käse & Kaffee","body":"Corrected article","revision":2});
    for doc in [
        json!({"title":"Käse & Kaffee","body":"Original article","revision":1}),
        current.clone(),
    ] {
        assert_eq!(redis_call("set", 30, &doc).await["stored"], true);
        assert_eq!(
            pg.execute(upsert.clone(), input(&doc, 30)).await.unwrap()["main"][0]["rowsAffected"],
            1
        );
        let redis_hit = redis_call("get", 0, &Value::Null).await;
        assert_eq!(
            serde_json::from_str::<Value>(redis_hit["value"].as_str().unwrap()).unwrap(),
            doc
        );
        assert_eq!(
            pg.execute(lookup.clone(), input(&Value::Null, 0))
                .await
                .unwrap()["main"][0]["content"],
            doc
        );
    }
    let mut redis_ms = Vec::new();
    let mut pg_ms = Vec::new();
    for _ in 0..30 {
        let start = Instant::now();
        let redis_hit = redis_call("get", 0, &Value::Null).await;
        redis_ms.push(start.elapsed());
        assert_eq!(
            serde_json::from_str::<Value>(redis_hit["value"].as_str().unwrap()).unwrap(),
            current
        );
        let start = Instant::now();
        let pg_hit = pg
            .execute(lookup.clone(), input(&Value::Null, 0))
            .await
            .unwrap();
        pg_ms.push(start.elapsed());
        assert_eq!(pg_hit["main"][0]["content"], current);
    }
    redis_ms.sort();
    pg_ms.sort();
    println!(
        "30 verified content hits per node, p50/p95 including connection: Redis {:.3}/{:.3} ms; PostgreSQL {:.3}/{:.3} ms",
        redis_ms[14].as_secs_f64() * 1000.0,
        redis_ms[28].as_secs_f64() * 1000.0,
        pg_ms[14].as_secs_f64() * 1000.0,
        pg_ms[28].as_secs_f64() * 1000.0,
    );

    redis_call("set", 1, &current).await;
    pg.execute(upsert, input(&current, 1)).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    assert!(redis_call("get", 0, &Value::Null).await["value"].is_null());
    assert!(pg.execute(lookup, input(&Value::Null, 0)).await.unwrap()["main"].is_empty());
    pg.sql("execute", &format!("DROP TABLE {relation}")).await;
    println!("Both caches verified cold miss, initial fill, overwrite by key, and expiry miss.");
}

#[test]
fn probe_is_bounded_and_versioned() {
    let mut registry = Registry::default();
    register(&mut registry);
    for db in [Database::Postgres, Database::Mysql, Database::Mariadb] {
        let config = json!({"operation":"exists","namespace":"db","relation":"orders","pagination":true,"limit":0,"sort":"ignored"});
        let kind = format!("integration.{}", db.kind());
        for version in [None, Some(1)] {
            assert_eq!(
                registry
                    .lookup(&kind, version)
                    .unwrap()
                    .output_ports(&config),
                ["main"]
            );
        }
        assert_eq!(
            registry
                .lookup(&kind, Some(2))
                .unwrap()
                .output_ports(&config),
            ["true", "false"]
        );
        filter_output_needs_version(&registry, &kind, config.clone(), 3);
        let probe = select::Selection::target(db, &config)
            .unwrap()
            .probe(&Scope::bare("", &Value::Null))
            .unwrap();
        assert_eq!(
            probe.sql,
            format!(
                "SELECT 1 FROM {}.{} LIMIT 1",
                db.quote("db").unwrap(),
                db.quote("orders").unwrap()
            )
        );
    }
}

fn filter_output_needs_version(registry: &Registry, kind: &str, mut config: Value, version: u32) {
    let [old, new] = [version - 1, version].map(|v| registry.lookup(kind, Some(v)).unwrap());
    let field = |node: &Arc<dyn Node>, name: &str| {
        node.descriptor().config_schema["fields"]
            .as_array()
            .unwrap()
            .iter()
            .any(|field| field["name"] == name)
    };
    assert_eq!(new.output_ports(&config), ["true", "false"]);
    config["existsOutput"] = json!("filter");
    for name in ["existsOutput", "passWhen"] {
        assert!(field(&new, name) && !field(&old, name));
    }
    assert_eq!(old.output_ports(&config), ["true", "false"]);
    let error = old.check_config(&config).unwrap_err();
    assert!(error.contains(&format!("v{version}")), "{error}");
    assert_eq!(new.output_ports(&config), ["main"]);
    new.check_config(&config).unwrap();
    config["passWhen"] = json!("never");
    assert!(new.check_config(&config).is_err());
}

#[test]
fn filter_output_is_versioned_on_sql_server_and_oracle() {
    let mut registry = Registry::default();
    register(&mut registry);
    for kind in ["integration.mssql", "integration.oracle"] {
        let config = json!({"operation":"exists","namespace":"SHOP","relation":"ORDERS"});
        filter_output_needs_version(&registry, kind, config, 2);
    }
}

impl TestCredential {
    async fn v2(&self, mut config: Value, input: Vec<Value>) -> Result<PortItems, NodeError> {
        config["credential"] = json!(Uuid::nil());
        self.run_node(&extended::Extended(self.db, true), config, input)
            .await
    }
}

#[test]
fn guarded_writes_and_routine_modes() {
    for db in [Database::Postgres, Database::Mysql, Database::Mariadb] {
        let node = extended::Extended(db, true);
        for op in ["update", "delete"] {
            let mut cfg = json!({"operation":op,"namespace":"test","relation":"orders","writeFields":[{"column":"name","literal":"O'Reilly"}]});
            assert!(node.check_config(&cfg).is_err());
            for bad in [
                json!([]),
                json!({"combinator":"and","children":[]}),
                json!([{"column":"id","operator":"eq","value":null}]),
                json!([{"column":"id","operator":"in","value":[]}]),
                json!([{"column":"id","operator":"eq","value":"{{"}]),
            ] {
                cfg["filters"] = bad;
                assert!(node.check_config(&cfg).is_err());
            }
            cfg["filters"] = json!([{"column":"id","operator":"eq","value":42}]);
            let query = select::Selection::target(db, &cfg)
                .unwrap()
                .action(&cfg, &Scope::bare("", &Value::Null))
                .unwrap();
            assert!(!query.sql.contains("O'Reilly"));
            if op == "update" {
                if matches!(db, Database::Postgres) {
                    assert!(query.sql.find("$1").unwrap() < query.sql.find("$2").unwrap());
                    assert_eq!(query.params, [json!({"name":"O'Reilly"}), json!({"id":42})]);
                } else {
                    assert_eq!(query.params, [json!("O'Reilly"), json!(42)])
                }
            }
        }
        for cfg in [
            json!({"operation":"procedure","routineNamespace":"db","routine":"x","arguments":[{"mode":"out"}]}),
            json!({"operation":"function","routineNamespace":"db","routine":"x","returns":"rows"}),
        ] {
            assert_eq!(
                node.check_config(&cfg).is_ok(),
                matches!(db, Database::Postgres)
            );
        }
    }
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL and the full 30-second operation deadline"]
async fn live_routine_deadline_and_redaction() {
    let Ok(port) = std::env::var("WORMATION_TEST_DATABASE_POSTGRES_PORT") else {
        return;
    };
    let f = TestCredential {
        db: Database::Postgres,
        port,
    };
    let name = format!("timeout_{}", Uuid::new_v4().simple());
    f.sql("execute",&format!("CREATE FUNCTION {name}(x bigint) RETURNS bigint LANGUAGE plpgsql AS $$ BEGIN IF x=0 THEN RAISE EXCEPTION 'wormation-test'; END IF; PERFORM pg_sleep(40); RETURN x; END $$")).await;
    let cfg = json!({"operation":"function","routineNamespace":"public","routine":name,"arguments":[{"expression":"{{ $json.id }}"}]});
    let error = f
        .v2(cfg.clone(), vec![json!({"id":0})])
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("item 0") && !error.contains("wormation-test"));
    let error = f
        .v2(cfg, vec![json!({"id":1})])
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("timed out"));
    f.sql("execute", &format!("DROP FUNCTION {name}")).await;
}

async fn live_actions(f: &TestCredential, ns: &str, relation: &str, table: &str) {
    let pg = matches!(f.db, Database::Postgres);
    let mssql = matches!(f.db, Database::Mssql);
    let id = f.db.quote("id").unwrap();
    let col = f.db.quote("name").unwrap();
    let n = f.db.quote("n").unwrap();
    let mut cfg = json!({"operation":"count","namespace":ns,"relation":relation,"limit":1,"pagination":true,"filters":[{"column":"sort group","operator":"eq","value":"{{ $json.id }}"}]});
    let input = vec![json!({"id":7}), json!({"id":9})];
    assert_eq!(
        f.v2(cfg.clone(), input.clone()).await.unwrap()["main"],
        [json!({"count":2}), json!({"count":0})]
    );
    cfg["operation"] = json!("update");
    cfg["writeFields"] = json!([{"column":"name","literal":"O'Reilly"}]);
    assert!(
        f.v2(cfg.clone(), vec![json!({"id":7}), json!({})])
            .await
            .is_err()
    );
    assert_eq!(
        f.sql(
            "query",
            &format!("SELECT COUNT(*) AS {n} FROM {table} WHERE {col} IS NULL")
        )
        .await["main"],
        [json!({"n":2})]
    );
    assert_eq!(
        f.v2(cfg.clone(), input.clone()).await.unwrap()["main"],
        [json!({"rowsAffected":2}), json!({"rowsAffected":0})]
    );
    cfg["writeFields"][0]["literal"] = Value::Null;
    cfg["filters"][0]["column"] = json!("id");
    f.v2(cfg.clone(), vec![json!({"id":17})]).await.unwrap();
    assert_eq!(
        f.sql("query", &format!("SELECT {col} FROM {table} ORDER BY {id}"))
            .await["main"],
        [json!({"name":null}), json!({"name":"O'Reilly"})]
    );
    cfg["operation"] = json!("delete");
    assert_eq!(
        f.v2(cfg.clone(), vec![json!({"id":17}); 2]).await.unwrap()["main"],
        [json!({"rowsAffected":1}), json!({"rowsAffected":0})]
    );
    cfg["$expressions"] = json!({"filters":"{{ $json.filters }}"});
    assert!(f.v2(cfg, vec![json!({"filters":[]})]).await.is_err());
    let bulk = (100..1101)
        .map(|id| format!("({id})"))
        .collect::<Vec<_>>()
        .join(",");
    f.sql(
        "execute",
        &if mssql {
            format!("INSERT INTO {table} (id) SELECT id FROM (VALUES {bulk}) v(id)")
        } else if matches!(f.db, Database::Oracle) {
            format!("INSERT INTO {table} ({id}) SELECT level+99 FROM dual CONNECT BY level<=1001")
        } else {
            format!("INSERT INTO {table} (id) VALUES {bulk}")
        },
    )
    .await;
    let count = json!({"operation":"count","namespace":ns,"relation":relation});
    assert_eq!(
        f.v2(count, vec![json!({})]).await.unwrap()["main"],
        [json!({"count":1002})]
    );
    f.sql("execute", &format!("DELETE FROM {table} WHERE {id} >= 100"))
        .await;
    if matches!(f.db, Database::Oracle) {
        return; // PL/SQL signatures and results are covered in oracle_live.
    }
    let name = format!("r{}", Uuid::new_v4().simple());
    let mut call = json!({"operation":"function","routineNamespace":ns,"routine":name,"arguments":[{"expression":"{{ $json.id }}"}]});
    // SQL Server needs `@` and a schema for functions.
    let (x, function) = if mssql {
        ("@x", format!("{ns}.{name}"))
    } else {
        ("x", name.clone())
    };
    let body = if pg {
        "RETURNS bigint LANGUAGE sql AS 'SELECT NULLIF(x,9)'"
    } else if mssql {
        "RETURNS bigint AS BEGIN RETURN NULLIF(@x,9) END"
    } else {
        "RETURNS bigint DETERMINISTIC RETURN NULLIF(x,9)"
    };
    f.sql(
        "execute",
        &format!("CREATE FUNCTION {function}({x} bigint) {body}"),
    )
    .await;
    assert_eq!(
        f.v2(call.clone(), input.clone()).await.unwrap()["main"],
        [json!({"result":7})]
    );
    call["routineMode"] = json!("each");
    assert_eq!(
        f.v2(call.clone(), input.clone()).await.unwrap()["main"],
        [json!({"result":7}), json!({"result":null})]
    );
    f.sql("execute", &format!("DROP FUNCTION {function}")).await;
    if pg || mssql {
        let body = if pg {
            "RETURNS TABLE(n bigint) LANGUAGE sql AS 'SELECT generate_series(x,8)'"
        } else {
            "RETURNS TABLE AS RETURN SELECT n FROM (VALUES (@x), (8)) t(n) WHERE n BETWEEN @x AND 8"
        };
        f.sql(
            "execute",
            &format!("CREATE FUNCTION {function}({x} bigint) {body}"),
        )
        .await;
        call["returns"] = json!("rows");
        assert_eq!(
            f.v2(call.clone(), input.clone()).await.unwrap()["main"],
            [json!({"n":7}), json!({"n":8})]
        );
        f.sql("execute", &format!("DROP FUNCTION {function}")).await;
    }
    call["operation"] = json!("procedure");
    let insert = format!("INSERT INTO {table} (id) VALUES ({x})");
    let input_mode = if mssql { "" } else { "IN " };
    let body = if pg {
        format!("LANGUAGE plpgsql AS $$ BEGIN {insert}; END $$")
    } else if mssql {
        format!("AS {insert}")
    } else {
        insert
    };
    f.sql(
        "execute",
        &format!("CREATE PROCEDURE {name}({input_mode}{x} bigint) {body}"),
    )
    .await;
    assert!(f.v2(call.clone(), vec![json!({"id":7}); 2]).await.is_err());
    assert_eq!(
        f.sql("query", &format!("SELECT id FROM {table}")).await["main"],
        [json!({"id":18})]
    );
    let empty = json!({"out":{},"resultSets":[]});
    assert_eq!(
        f.v2(call.clone(), input.clone()).await.unwrap()["main"],
        [empty.clone(), empty]
    );
    f.sql("execute", &format!("DROP PROCEDURE {name}")).await;
    if pg {
        f.sql("execute",&format!("CREATE PROCEDURE {name}(INOUT x bigint, OUT y bigint) LANGUAGE plpgsql AS $$ BEGIN y:=x; x:=x+1; END $$")).await;
        call["arguments"] = json!([{"mode":"inout","literal":7},{"mode":"out"}]);
        assert_eq!(
            f.v2(call, vec![json!({})]).await.unwrap()["main"],
            [json!({"out":{"x":8,"y":7},"resultSets":[]})]
        );
    } else {
        let body = if mssql {
            "AS BEGIN SELECT @x AS n; SELECT 1 AS z WHERE 1 = 0; SELECT 2 AS z; IF @x=10 THROW 50000, 'late failure', 1; END"
        } else {
            "BEGIN SELECT x AS n; SELECT 1 WHERE FALSE; SELECT 2 AS z; IF x=10 THEN SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT='late failure'; END IF; END"
        };
        f.sql(
            "execute",
            &format!("CREATE PROCEDURE {name}({input_mode}{x} bigint) {body}"),
        )
        .await;
        let result = f.v2(call.clone(), input).await.unwrap();
        assert_eq!(
            result["main"],
            [7, 9].map(|n| json!({"out":{},"resultSets":[[{"n":n}],[],[{"z":2}]]}))
        );
        assert!(
            f.v2(call, vec![json!({"id":7}), json!({"id":10})])
                .await
                .is_err()
        );
    }
    f.sql("execute", &format!("DROP PROCEDURE {name}")).await;
}

async fn live(db: Database, port_var: &str) {
    let Ok(port) = std::env::var(port_var) else {
        eprintln!("Skipping: {port_var} is not set");
        return;
    };
    let fixture = TestCredential { db, port };
    let mssql = matches!(db, Database::Mssql);
    let oracle = matches!(db, Database::Oracle);
    let [id, name, amount, created] =
        ["id", "name", "amount", "created_at"].map(|v| db.quote(v).unwrap());
    let namespace = match db {
        Database::Postgres => "public",
        Database::Mssql => "dbo",
        Database::Oracle => "WORMTEST",
        _ => "wormation_test",
    };
    let relation = format!("order rows {}", &Uuid::new_v4().simple().to_string()[..12]);
    let table = format!(
        "{}.{}",
        db.quote(namespace).unwrap(),
        db.quote(&relation).unwrap()
    );
    let sort_column = db.quote("sort group").unwrap();
    let identity = match db {
        Database::Postgres => "GENERATED BY DEFAULT AS IDENTITY",
        Database::Mysql | Database::Mariadb => "AUTO_INCREMENT",
        // An IDENTITY column refuses the explicit IDs used below.
        Database::Mssql | Database::Oracle => "DEFAULT 0",
    };
    fixture
        .sql(
            "execute",
            &format!("CREATE TABLE {table} ({id} INTEGER {identity} PRIMARY KEY, {sort_column} INTEGER, {name} VARCHAR(64), {amount} DECIMAL(20, 2))"),
        )
        .await;
    let mut probe = json!({"operation":"exists","namespace":namespace,"relation":relation});
    let abc = vec![
        json!({"id":7,"tag":"A"}),
        json!({"id":9,"tag":"B"}),
        json!({"id":7,"tag":"C"}),
    ];
    assert_eq!(
        fixture.v2(probe.clone(), abc.clone()).await.unwrap()["false"],
        abc
    );
    assert!(
        fixture
            .v2(probe.clone(), vec![])
            .await
            .unwrap()
            .values()
            .all(Vec::is_empty)
    );
    fixture
        .sql(
            "execute",
            &format!("INSERT INTO {table} ({id},{sort_column}) VALUES (17,7),(18,7)"),
        )
        .await;
    assert_eq!(
        fixture.v2(probe.clone(), abc.clone()).await.unwrap()["true"],
        abc
    );
    probe["filters"] = json!({"combinator":"and","children":[{"column":"sort group","operator":"eq","value":"{{ $json.id }}"},{"combinator":"or","children":[{"column":"amount","operator":"isNull"}]}]});
    let result = fixture.v2(probe.clone(), abc.clone()).await.unwrap();
    assert_eq!(result["true"], [&abc[0], &abc[2]].map(Clone::clone));
    assert_eq!(result["false"], [abc[1].clone()]);
    for (pass, expected) in [
        ("exists", vec![abc[0].clone(), abc[2].clone()]),
        ("notExists", vec![abc[1].clone()]),
    ] {
        let mut filter = probe.clone();
        filter["existsOutput"] = json!("filter");
        filter["passWhen"] = json!(pass);
        let result = fixture.v2(filter.clone(), abc.clone()).await.unwrap();
        assert_eq!(result, PortItems::from([("main".into(), expected)]));
        // A failed check is an error, not a missing row.
        assert!(
            fixture
                .v2(filter.clone(), vec![abc[1].clone(), json!({})])
                .await
                .is_err()
        );
        filter["relation"] = json!("no such table");
        assert!(fixture.v2(filter, abc.clone()).await.is_err());
    }
    assert!(
        fixture
            .v2(probe, vec![abc[0].clone(), json!({})])
            .await
            .is_err()
    );
    live_actions(&fixture, namespace, &relation, &table).await;
    fixture
        .sql("execute", &format!("DELETE FROM {table}"))
        .await;
    let inserted = fixture
        .execute(
            json!({"operation":"insert", "namespace": namespace, "relation": relation,
                   "values": r#"{"id": 2, "sort group": 1, "name": "O'Reilly"}"#}),
            vec![json!({})],
        )
        .await
        .unwrap();
    assert_eq!(inserted["main"], vec![json!({"rowsAffected": 1})]);
    fixture
        .sql(
            "execute",
            &format!(
                "INSERT INTO {table} VALUES (1, 1, 'first', 123456789012345.67), (3, 2, 'third', NULL), (4, NULL, 'ignored', NULL)"
            ),
        )
        .await;
    fixture
        .execute(
            json!({"operation":"upsert", "namespace":namespace, "relation":relation,
                   "keys":"id", "values": r#"{"id": 3, "sort group": 2, "name": "updated"}"#}),
            vec![json!({})],
        )
        .await
        .unwrap();

    let mut request = DatabaseCatalogRequest {
        namespace: None,
        relation: None,
        search: namespace.into(),
        offset: 0,
        limit: 50,
    };
    let connection = Instant::now();
    test(&fixture.resolved()).await.unwrap();
    let connect_elapsed = connection.elapsed();
    let page = browse(&fixture.resolved(), &request).await.unwrap();
    assert!(page.names.iter().any(|name| name == namespace));
    request.search = relation.clone();
    request.namespace = Some(namespace.into());
    assert_eq!(
        browse(&fixture.resolved(), &request).await.unwrap().names,
        [relation.as_str()]
    );
    request.search.clear();
    request.relation = Some(relation.clone());
    request.limit = 2;
    let page = browse(&fixture.resolved(), &request).await.unwrap();
    assert_eq!(page.names, ["amount", "id"]);
    assert_eq!(page.columns.len(), 2);
    assert_eq!(page.columns[1].name, "id");
    assert!(!page.columns[1].nullable);
    assert!(page.columns[1].has_default);
    assert!(!page.columns[1].generated);
    assert!(!page.columns[0].native_type.is_empty());
    request.offset = page.next_offset.unwrap();
    let last = browse(&fixture.resolved(), &request).await.unwrap();
    assert_eq!(last.names, ["name", "sort group"]);
    assert_eq!(last.next_offset, None);

    let mut config = json!({
        "operation": "select", "namespace": namespace, "relation": relation,
        "columns": ["id", "name"],
        "filters": [
            {"column": "sort group", "operator": "isNotNull"},
            {"column": "id", "operator": "in", "value": "{{ $json.ids }}"}
        ],
        "sort": [{"column": "sort group", "direction": "asc"}],
        "limit": 2, "pagination": true, "offset": "{{ $json.offset }}"
    });
    let start = Instant::now();
    let first = fixture
        .execute(config.clone(), vec![json!({"ids":[1,2,3,4], "offset":0})])
        .await
        .unwrap();
    let built_elapsed = start.elapsed();
    assert_eq!(
        first["main"],
        [
            json!({"id":1,"name":"first"}),
            json!({"id":2,"name":"O'Reilly"})
        ]
    );
    assert_eq!(
        first["page"],
        [json!({"rowsReturned":2,"hasMore":true,"nextOffset":2})]
    );
    let raw = Instant::now();
    let equivalent = fixture.sql("query", &format!("SELECT {id}, {name} FROM {table} WHERE {sort_column} IS NOT NULL AND {id} IN (1,2,3,4) ORDER BY {sort_column}, {id} {}", if mssql || oracle { "OFFSET 0 ROWS FETCH NEXT 2 ROWS ONLY" } else { "LIMIT 2" })).await;
    eprintln!(
        "{} smoke timing: connect={connect_elapsed:?} select_rows={built_elapsed:?} raw_sql={:?}",
        db.kind(),
        raw.elapsed()
    );
    assert_eq!(first["main"], equivalent["main"]);
    let last = fixture
        .execute(config.clone(), vec![json!({"ids":[1,2,3,4], "offset":2})])
        .await
        .unwrap();
    assert_eq!(last["main"], [json!({"id":3,"name":"updated"})]);
    let empty = fixture
        .execute(config.clone(), vec![json!({"ids":[1,2,3,4], "offset":8})])
        .await
        .unwrap();
    assert!(empty["main"].is_empty());
    assert_eq!(
        empty["page"],
        [json!({"rowsReturned":0,"hasMore":false,"nextOffset":null})]
    );
    let mut grouped = config.clone();
    grouped["filters"] = json!({
        "combinator": "and",
        "children": [
            {"combinator": "or", "children": [
                {"column": "name", "operator": "eq", "value": "{{ $json.name }}"},
                {"column": "id", "operator": "in", "value": [1, 3]}
            ]},
            {"column": "sort group", "operator": "isNotNull"}
        ]
    });
    for (offset, rows, has_more, next_offset) in [
        (0, 2, true, json!(2)),
        (2, 1, false, Value::Null),
        (4, 0, false, Value::Null),
    ] {
        let output = fixture
            .execute(
                grouped.clone(),
                vec![json!({"name":"O'Reilly", "offset":offset})],
            )
            .await
            .unwrap();
        let bind = db.marker(1);
        let page = if mssql || oracle {
            format!("OFFSET {offset} ROWS FETCH NEXT 2 ROWS ONLY")
        } else {
            format!("LIMIT 2 OFFSET {offset}")
        };
        let expected = fixture.execute(json!({
            "operation":"query", "sqlVersion":1, "sql":format!(
                "SELECT {id}, {name} FROM {table} WHERE ({name} = {bind} OR {id} IN (1, 3)) AND {sort_column} IS NOT NULL ORDER BY {sort_column}, {id} {page}"
            ),
            "parameters": ["O'Reilly"]
        }), vec![json!({})]).await.unwrap();
        assert_eq!(output["main"], expected["main"]);
        assert_eq!(
            output["page"],
            [json!({
                "rowsReturned":rows, "hasMore":has_more, "nextOffset":next_offset
            })]
        );
    }
    let mut precedence = grouped.clone();
    precedence["filters"]["children"][0]["children"][1]["value"] = json!([1, 3, 4]);
    precedence["pagination"] = json!(false);
    precedence["limit"] = json!(10);
    let output = fixture
        .execute(precedence, vec![json!({"name":"O'Reilly"})])
        .await
        .unwrap();
    assert_eq!(
        output["main"].len(),
        3,
        "the null condition applies to both OR branches"
    );
    let mut invalid = grouped.clone();
    invalid["filters"]["children"][0]["children"] = json!([]);
    assert!(db.check_config(&invalid).unwrap_err().contains("filters.1"));
    invalid["filters"]["children"] =
        json!(vec![json!({"column":"id","operator":"eq","value":1}); 65]);
    assert!(
        db.check_config(&invalid)
            .unwrap_err()
            .contains("filters.65")
    );
    assert!(serde_json::from_value::<Vec<Value>>(grouped["filters"].clone()).is_err());
    let mut bound = grouped.clone();
    bound["pagination"] = json!(false);
    bound["$expressions"] = json!({
        "filters": "{{ $json.conditions }}",
        "filterMatch": "{{ $json.match }}"
    });
    let result = fixture
        .execute(
            bound,
            vec![json!({
                "conditions": [
                    {"column":"id","operator":"eq","value":2},
                    {"column":"id","operator":"eq","value":3}
                ],
                "match": "any"
            })],
        )
        .await
        .unwrap();
    assert_eq!(
        result["main"],
        [
            json!({"id":2,"name":"O'Reilly"}),
            json!({"id":3,"name":"updated"})
        ]
    );
    let mut grouped_with_match = grouped;
    grouped_with_match["filterMatch"] = json!("all");
    assert!(db.check_config(&grouped_with_match).is_err());

    config["pagination"] = json!(false);
    config["filters"] = json!([{"column":"name","operator":"eq","value":"O'Reilly"}]);
    let filtered = fixture.execute(config, vec![json!({})]).await.unwrap();
    assert_eq!(filtered["main"], [json!({"id":2,"name":"O'Reilly"})]);
    assert!(!filtered.contains_key("page"));

    let amount = fixture
        .sql(
            "query",
            &format!("SELECT {amount} FROM {table} WHERE {id} = 1;"),
        )
        .await;
    assert_eq!(amount["main"][0]["amount"], "123456789012345.67");
    let show = match db {
        Database::Postgres => "SHOW server_version",
        Database::Mssql => "SELECT name FROM sys.tables",
        Database::Oracle => "SELECT table_name FROM user_tables",
        _ => "SHOW TABLES",
    };
    assert!(!fixture.sql("query", show).await["main"].is_empty());
    if matches!(db, Database::Postgres) {
        let changed = fixture
            .sql(
                "query",
                &format!("UPDATE {table} SET name = 'new' WHERE id = 1 RETURNING id"),
            )
            .await;
        assert_eq!(changed["main"], [json!({"id":1})]);
    }

    if mssql {
        let sql = format!(
            "UPDATE {table} SET name = 'new' OUTPUT INSERTED.id, INSERTED.name WHERE id = 1"
        );
        assert_eq!(
            fixture.sql("query", &sql).await["main"],
            [json!({"id":1,"name":"new"})]
        );
    }

    let sql = match db {
        Database::Postgres => "SELECT $1::text AS name",
        Database::Mssql => "SELECT @P1 AS name",
        Database::Oracle => "SELECT :1 AS \"name\" FROM dual",
        _ => "SELECT ? AS name",
    };
    for (options, expected) in [
        (json!({}), if mssql || oracle { 1 } else { 2 }),
        (json!({"sqlVersion":1}), 1),
        (json!({"sqlVersion":1,"sqlMode":"each"}), 2),
    ] {
        let mut config = options;
        config["sql"] = json!(sql);
        config["parameters"] = json!(r#"["{{ $json.name }}"]"#);
        let rows = fixture
            .execute(
                config,
                vec![json!({"name":"first"}), json!({"name":"second"})],
            )
            .await
            .unwrap();
        assert_eq!(rows["main"].len(), expected);
        assert_eq!(rows["main"][0]["name"], "first");
    }

    assert!(
        fixture
            .execute(
                json!({"sqlVersion":1,"sql":"SELECT 1; SELECT 2"}),
                vec![json!({})]
            )
            .await
            .is_err()
    );
    fixture.sql("execute", &format!("DROP TABLE {table}")).await;
    fixture.sql("execute", &format!("CREATE TABLE {table} ({id} INTEGER PRIMARY KEY, {name} VARCHAR(64), {created} {} DEFAULT CURRENT_TIMESTAMP)", if mssql { "DATETIME2" } else { "TIMESTAMP" })).await;
    for fields in [true, false] {
        let mut config = json!({"operation":"insert","namespace":namespace,"relation":relation});
        if fields {
            config["writeFields"] = json!([
                {"column":"id","expression":"{{ $json.id }}"},
                {"column":"name","expression":"{{ $json.name }}"}
            ]);
        } else {
            config["values"] = json!("{{ $json }}");
        }
        let inserted = fixture
            .execute(
                config.clone(),
                vec![json!({"id":1,"name":"one"}), json!({"id":2,"name":"two"})],
            )
            .await
            .unwrap();
        assert_eq!(inserted["main"], vec![json!({"rowsAffected":1}); 2]);
        let sql = format!("SELECT {id}, {name}, {created} FROM {table} ORDER BY {id}");
        let before = fixture.sql("query", &sql).await;
        assert!(!before["main"][0]["created_at"].is_null());
        config["operation"] = json!("upsert");
        config["keys"] = json!("id");
        for name in ["changed", "O'Reilly \"test\"\nnext"] {
            let result = fixture
                .execute(config.clone(), vec![json!({"id":1,"name":name})])
                .await
                .unwrap();
            let affected = if mssql || oracle || matches!(db, Database::Postgres) {
                1
            } else {
                2
            };
            assert_eq!(result["main"][0]["rowsAffected"], affected);
            let after = fixture.sql("query", &sql).await;
            assert_eq!(after["main"].len(), 2);
            assert_eq!(after["main"][0]["name"], name);
            assert_eq!(
                after["main"][0]["created_at"],
                before["main"][0]["created_at"]
            );
            assert_eq!(after["main"][1], before["main"][1]);
        }
        fixture
            .sql("execute", &format!("DELETE FROM {table}"))
            .await;
    }
    fixture.sql("execute", &format!("DROP TABLE {table}")).await;
}

#[test]
fn typed_writes_share_json_sql_and_keep_literals() {
    let items = [json!({"id":1}), json!({"id":2})];
    for db in [Database::Postgres, Database::Mysql, Database::Mariadb] {
        for (index, item) in items.iter().enumerate() {
            let scope = Scope::bare("test", &Value::Null).item(item, &items, index);
            let mut config = json!({"operation":"upsert","relation":"customers","keys":"id,code","writeFields":[
                {"column":"id","expression":"{{ $json.id }}"},{"column":"code","literal":"007"},
                {"column":"empty","literal":null},{"column":"active","literal":false},{"column":"total","literal":0}
            ]});
            db.check_config(&config).unwrap();
            let typed = Statement::new(db, &config, &scope).unwrap();
            config.as_object_mut().unwrap().remove("writeFields");
            config["values"] = json!(
                json!({"id":item["id"],"code":"007","empty":null,"active":false,"total":0})
                    .to_string()
            );
            let legacy = Statement::new(db, &config, &scope).unwrap();
            assert_eq!(typed.sql, legacy.sql);
            assert_eq!(typed.params, legacy.params);
            let literal = json!({"operation":"insert","relation":"t","writeFields":[{"column":"name","literal":"{{ $json.id }}"}]});
            let statement = Statement::new(db, &literal, &scope).unwrap();
            let expected = if matches!(db, Database::Postgres) {
                vec![json!({"name":"{{ $json.id }}"})]
            } else {
                vec![json!("{{ $json.id }}")]
            };
            assert_eq!(statement.params, expected);
        }
    }
}

#[test]
fn write_statements_cover_every_json_value_type() {
    let values = json!({
        "b": true,
        "f": 1.5,
        "i": -42,
        "n": null,
        "o": {"a": [1, 2], "b": null},
        "s": "007 O'Reilly \"quoted\"\nKäse",
        "t": [1, "two", true, null, {"nested": 3}]
    });
    let items = [values.clone()];
    let scope = Scope::bare("test", &Value::Null).item(&items[0], &items, 0);
    let fields: Vec<_> = values
        .as_object()
        .unwrap()
        .keys()
        .map(|column| json!({"column": column, "expression": format!("{{{{ $json.{column} }}}}" )}))
        .collect();
    for db in [Database::Postgres, Database::Mysql, Database::Mariadb] {
        let insert_typed = Statement::new(
            db,
            &json!({"operation": "insert", "relation": "t", "writeFields": fields}),
            &scope,
        )
        .unwrap();
        let insert_legacy = Statement::new(
            db,
            &json!({"operation": "insert", "relation": "t", "values": "{{ $json }}"}),
            &scope,
        )
        .unwrap();
        let upsert_typed = Statement::new(
            db,
            &json!({
                "operation": "upsert",
                "relation": "t",
                "keys": "i",
                "writeFields": fields
            }),
            &scope,
        )
        .unwrap();
        let upsert_legacy = Statement::new(
            db,
            &json!({
                "operation": "upsert",
                "relation": "t",
                "keys": "i",
                "values": "{{ $json }}"
            }),
            &scope,
        )
        .unwrap();
        assert_eq!(insert_typed.sql, insert_legacy.sql);
        assert_eq!(insert_typed.params, insert_legacy.params);
        assert_eq!(upsert_typed.sql, upsert_legacy.sql);
        assert_eq!(upsert_typed.params, upsert_legacy.params);
        assert!(upsert_typed.sql.starts_with(&insert_typed.sql));
        match db {
            Database::Postgres => {
                assert_eq!(
                    insert_typed.sql,
                    r#"INSERT INTO "t" ("b", "f", "i", "n", "o", "s", "t") SELECT "b", "f", "i", "n", "o", "s", "t" FROM jsonb_populate_record(NULL::"t", $1::jsonb)"#
                );
                assert!(
                    upsert_typed
                        .sql
                        .contains(r#"ON CONFLICT ("i") DO UPDATE SET"#)
                );
                assert_eq!(insert_typed.params, vec![values.clone()]);
            }
            Database::Mysql | Database::Mariadb => {
                assert_eq!(
                    insert_typed.sql,
                    "INSERT INTO `t` (`b`, `f`, `i`, `n`, `o`, `s`, `t`) VALUES (?, ?, ?, ?, ?, ?, ?)"
                );
                assert!(upsert_typed.sql.contains("ON DUPLICATE KEY UPDATE"));
                let expected: Vec<_> = values.as_object().unwrap().values().cloned().collect();
                assert_eq!(insert_typed.params, expected);
            }
            Database::Mssql | Database::Oracle => unreachable!("covered by driver-specific tests"),
        }
    }
    let unsigned = json!({"operation": "insert", "relation": "t", "writeFields": [
        {"column": "u", "literal": u64::MAX}
    ]});
    assert!(Database::Postgres.check_config(&unsigned).is_err());
    for db in [Database::Mysql, Database::Mariadb] {
        assert!(db.check_config(&unsigned).is_ok());
        assert_eq!(
            Statement::new(db, &unsigned, &scope).unwrap().params,
            [json!(u64::MAX)]
        );
    }
}

#[test]
fn invalid_write_fields_fail_before_sql() {
    let db = Database::Postgres;
    let scope = Scope::bare("test", &Value::Null);
    let mut config = json!({"operation":"insert","relation":"t"});
    for fields in [
        json!([]),
        json!([{"column":"a","literal":null},{"column":"a","literal":1}]),
        json!([{"column":"a","expression":"{{ }}"}]),
        json!([{"column":"a","expression":"{{ $json. }}"}]),
        json!([{"column":"a","expression":"{{ $json }}","literal":false}]),
        json!([{"column":"","literal":0}]),
    ] {
        config["writeFields"] = fields;
        assert!(db.check_config(&config).is_err());
        assert!(Statement::new(db, &config, &scope).is_err());
    }
    for count in [128, 129] {
        config["writeFields"] = Value::Array(
            (0..count)
                .map(|i| json!({"column":format!("c{i}"),"literal":i}))
                .collect(),
        );
        assert_eq!(db.check_config(&config).is_ok(), count == 128);
    }
    config["writeFields"] = json!([{"column":"a","literal":1}]);
    config["operation"] = json!("upsert");
    assert!(db.check_config(&config).is_err());
    config["keys"] = json!("a");
    config["values"] = json!("{}");
    assert!(db.check_config(&config).is_err());
}

#[test]
fn database_fields_use_the_editor_visibility_contract() {
    for db in [
        Database::Postgres,
        Database::Mysql,
        Database::Mariadb,
        Database::Mssql,
    ] {
        let schema = db.descriptor().config_schema;
        let fields = schema["fields"].as_array().unwrap();
        let sql = fields.iter().find(|field| field["name"] == "sql").unwrap();
        assert_eq!(sql["showIf"], json!({"operation":["query","execute"]}));
        assert_eq!(
            db.output_ports(&json!({"operation":"select","pagination":true})),
            ["main", "page"]
        );
        assert_eq!(
            db.output_ports(&json!({"operation":"query","pagination":true})),
            ["main"]
        );
    }
}

#[test]
fn mssql_writes_quote_names_and_bind_values() {
    let scope = Scope::bare("test", &Value::Null);
    let mut config = json!({"operation":"insert","namespace":"dbo","relation":"a]b","writeFields":[
        {"column":"id","literal":1},{"column":"x]","literal":null},{"column":"n","literal":"'; --"}
    ]});
    let insert = Statement::new(Database::Mssql, &config, &scope).unwrap();
    assert_eq!(
        insert.sql,
        "INSERT INTO [dbo].[a]]b] ([id], [n], [x]]]) VALUES (@P1, @P2, NULL)"
    );
    assert_eq!(insert.params, [json!(1), json!("'; --")]);
    config["operation"] = json!("upsert");
    config["keys"] = json!("id");
    let upsert = Statement::new(Database::Mssql, &config, &scope).unwrap();
    assert_eq!(
        upsert.sql,
        "UPDATE [dbo].[a]]b] WITH (UPDLOCK, HOLDLOCK) SET [n] = @P2, [x]]] = NULL WHERE [id] = @P1; \
         IF @@ROWCOUNT = 0 INSERT INTO [dbo].[a]]b] ([id], [n], [x]]]) VALUES (@P1, @P2, NULL)"
    );
    config["relation"] = json!("n".repeat(129));
    assert!(Statement::new(Database::Mssql, &config, &scope).is_err());
}
