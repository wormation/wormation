//! Needs SQL Server: `just test-mssql`, which asks you to accept Microsoft's licence terms.
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::*;

const PORT: &str = "WORMATION_TEST_DATABASE_MSSQL_PORT";

async fn fixture() -> Option<TestCredential> {
    let Ok(port) = std::env::var(PORT) else {
        eprintln!("Skipping: {PORT} is not set");
        return None;
    };
    let fixture = TestCredential {
        db: Database::Mssql,
        port,
    };
    Some(fixture)
}

async fn query(f: &TestCredential, sql: &str, parameters: Value) -> Result<Vec<Value>, String> {
    f.v2(
        json!({"operation":"query","sql":sql,"parameters":parameters}),
        vec![json!({})],
    )
    .await
    .map(|mut ports| ports.remove("main").unwrap())
    .map_err(|error| error.to_string())
}

struct Table<'a> {
    f: &'a TestCredential,
    name: String,
}

impl<'a> Table<'a> {
    async fn new(f: &'a TestCredential, name: &str, columns: &str) -> Self {
        let name = format!("{name} {}", Uuid::new_v4().simple());
        let quoted = Database::Mssql.quote(&name).unwrap();
        f.sql("execute", &format!("CREATE TABLE dbo.{quoted} ({columns})"))
            .await;
        Self { f, name }
    }

    fn quoted(&self) -> String {
        format!("dbo.{}", Database::Mssql.quote(&self.name).unwrap())
    }

    async fn run(&self, mut config: Value, input: Vec<Value>) -> Result<PortItems, String> {
        config["namespace"] = json!("dbo");
        config["relation"] = json!(self.name);
        self.f
            .v2(config, input)
            .await
            .map_err(|error| error.to_string())
    }

    async fn rows(&self) -> Vec<Value> {
        query(
            self.f,
            &format!("SELECT * FROM {} ORDER BY 1", self.quoted()),
            json!([]),
        )
        .await
        .unwrap()
    }

    async fn drop(self) {
        self.f
            .sql("execute", &format!("DROP TABLE {}", self.quoted()))
            .await;
    }
}

#[tokio::test]
async fn live_mssql_database_nodes() {
    live(Database::Mssql, PORT).await;
}

#[tokio::test]
async fn live_mssql_types() {
    let Some(f) = fixture().await else { return };
    for (sql, expected) in [
        ("CAST(NULL AS int)", Value::Null),
        ("CAST(NULL AS hierarchyid)", Value::Null),
        ("CAST(1 AS bit)", json!(true)),
        ("CAST(255 AS tinyint)", json!(255)),
        ("CAST(-32768 AS smallint)", json!(-32768)),
        (
            "CAST(9007199254740991 AS bigint)",
            json!(9_007_199_254_740_991_i64),
        ),
        (
            "CAST(-9223372036854775808 AS bigint)",
            json!("-9223372036854775808"),
        ),
        ("CAST(1.5 AS real)", json!(1.5)),
        ("CAST(0.1 AS float)", json!(0.1)),
        (
            "CAST(-12345678901234567890.1234567890 AS decimal(38,10))",
            json!("-12345678901234567890.123456789"),
        ),
        ("CAST(12345.6700 AS money)", json!("12345.67")),
        (
            "CAST(-899999999999.9999 AS money)",
            json!("-899999999999.9999"),
        ),
        ("CAST(-0.0001 AS smallmoney)", json!("-0.0001")),
        ("CAST('0001-01-01' AS date)", json!("0001-01-01")),
        (
            "CAST('23:59:59.1234567' AS time)",
            json!("23:59:59.123456700"),
        ),
        (
            "CAST('9999-12-31T23:59:59.997' AS datetime)",
            json!("9999-12-31T23:59:59.997"),
        ),
        (
            "CAST('2024-02-29T12:34:00' AS smalldatetime)",
            json!("2024-02-29T12:34:00"),
        ),
        (
            "CAST('2024-02-29T12:34:56.5' AS datetime2)",
            json!("2024-02-29T12:34:56.500"),
        ),
        (
            "CAST('2024-02-29T12:34:56+05:30' AS datetimeoffset)",
            json!("2024-02-29T12:34:56+05:30"),
        ),
        (
            "CAST('6F9619FF-8B86-D011-B42D-00C04FC964FF' AS uniqueidentifier)",
            json!("6f9619ff-8b86-d011-b42d-00c04fc964ff"),
        ),
        ("CAST(0x00FF AS varbinary(max))", json!({"base64":"AP8="})),
        ("CAST(N'Zoë 🎉' AS nvarchar(max))", json!("Zoë 🎉")),
        ("CAST('abc' AS char(5))", json!("abc  ")),
        ("CAST(N'<a>1</a>' AS xml)", json!("<a>1</a>")),
        ("CAST(5 AS sql_variant)", json!(5)),
        // An unpaired surrogate must not hide the other rows.
        ("CAST(0x410000D8 AS nvarchar(5))", json!("A\u{fffd}")),
    ] {
        let rows = query(&f, &format!("SELECT {sql} AS v"), json!([])).await;
        assert_eq!(rows.unwrap(), [json!({"v":expected})], "{sql}");
    }
    for (sql, expected) in [
        (
            "SELECT CAST(922337203685477.5807 AS money) AS v",
            "decimal(19,4)",
        ),
        ("SELECT geometry::Point(1,2,0) AS v", ".ToString()"),
        (
            "SELECT COUNT(*) FROM sys.tables",
            "give result column 1 a name",
        ),
        ("SELECT 1 AS a, 2 AS a", "unique SQL alias"),
        ("SELECT 1 AS a; SELECT 2 AS a", "more than one result set"),
        ("SELECT 1 AS a\nGO", "remove GO"),
        (
            "SELECT 1/0 AS v",
            "SQL Server error 8134 on line 1: Divide by zero",
        ),
    ] {
        let error = query(&f, sql, json!([])).await.unwrap_err();
        assert!(error.contains(expected), "{error}");
    }

    let name = format!("dbo.p{}", Uuid::new_v4().simple());
    let create = format!("CREATE PROCEDURE {name} @a int, @b int OUTPUT AS SET @b = @a + 1");
    f.sql("execute", &create).await;
    let call = format!("DECLARE @b int; EXEC {name} @P1, @b OUTPUT; SELECT @b AS b");
    assert_eq!(
        query(&f, &call, json!([1])).await.unwrap(),
        [json!({"b":2})]
    );
    f.sql("execute", &format!("DROP PROCEDURE {name}")).await;

    // Parameters, and the same values through a table.
    let values = json!([
        "Zoë 🎉 ]'; --",
        7,
        18_446_744_073_709_551_615_u64,
        0.5,
        true,
        null,
        {"a":[1]}
    ]);
    let sql = "SELECT @P1 AS a, @P2 AS b, @P3 AS c, @P4 AS d, @P5 AS e, @P6 AS f, @P7 AS g";
    assert_eq!(
        query(&f, sql, values).await.unwrap(),
        [
            json!({"a":"Zoë 🎉 ]'; --","b":7,"c":"18446744073709551615","d":0.5,"e":true,"f":null,"g":"{\"a\":[1]}"})
        ]
    );
    let table = Table::new(
        &f,
        "types",
        "id int PRIMARY KEY, amount decimal(20,2), at datetimeoffset, day date, code uniqueidentifier,
         raw varbinary(10), big bigint, note varchar(50) COLLATE Latin1_General_100_CI_AS_SC_UTF8",
    )
    .await;
    let full = json!({"id":1,"amount":"123456789012345678.91","at":"2024-02-29T12:34:56Z","day":"2024-02-29",
        "code":"6f9619ff-8b86-d011-b42d-00c04fc964ff","raw":null,"big":"9223372036854775807","note":"Zoë 🎉"});
    let empty = json!({"id":2,"amount":null,"at":null,"day":null,"code":null,"raw":null,"big":null,"note":null});
    let insert = json!({"operation":"insert","values":"{{ $json }}"});
    table
        .run(insert, vec![full.clone(), empty.clone()])
        .await
        .unwrap();
    assert_eq!(table.rows().await, [full, empty.clone()]);
    for name in ["amount", "at", "day", "code", "raw", "big", "note"] {
        let clear = json!({"operation":"update","writeFields":[{"column":name,"literal":null}],
            "filters":[{"column":"id","operator":"eq","value":1}]});
        table.run(clear, vec![json!({})]).await.unwrap();
    }
    let mut cleared = empty.clone();
    cleared["id"] = json!(1);
    assert_eq!(table.rows().await, [cleared, empty]);
    table.drop().await;
}

#[tokio::test]
async fn live_mssql_identifiers_limits_and_rollback() {
    let Some(f) = fixture().await else { return };
    let table = Table::new(
        &f,
        "a]b; DROP",
        "[id] int IDENTITY PRIMARY KEY, [x]]y'z] nvarchar(max), total AS (id * 2), [ver] rowversion, d decimal(5,1) DEFAULT 1",
    )
    .await;
    let column = "x]y'z";
    let attack = "'] ; DROP TABLE x; --";
    let insert = json!({"operation":"insert","writeFields":[{"column":column,"expression":"{{ $json.v }}"}]});
    let items = vec![json!({"v":attack}), json!({"v":"b"})];
    let result = table.run(insert.clone(), items).await.unwrap();
    assert_eq!(result["main"], vec![json!({"rowsAffected":1}); 2]);
    let select = json!({"operation":"select","columns":["id",column,"total"],
        "filters":[{"column":column,"operator":"eq","value":"{{ $json.v }}"}]});
    let result = table.run(select, vec![json!({"v":attack})]).await.unwrap();
    assert_eq!(result["main"], [json!({"id":1,column:attack,"total":2})]);
    // Paging sorts by the primary key.
    let page = json!({"operation":"select","columns":["id"],"limit":1,"pagination":true});
    let result = table.run(page, vec![json!({})]).await.unwrap();
    assert_eq!(result["main"], [json!({"id":1})]);
    assert_eq!(result["page"][0]["hasMore"], true);
    let heap = Table::new(&f, "heap", "id int").await;
    let error = heap
        .run(
            json!({"operation":"select","pagination":true}),
            vec![json!({})],
        )
        .await
        .unwrap_err();
    assert!(error.contains("primary key"), "{error}");
    heap.drop().await;

    let mut request = DatabaseCatalogRequest {
        namespace: Some("dbo".into()),
        relation: Some(table.name.clone()),
        search: String::new(),
        offset: 0,
        limit: 50,
    };
    let page = browse(&f.resolved(), &request).await.unwrap();
    let columns: Vec<_> = page
        .columns
        .iter()
        .map(|c| {
            (
                c.name.as_str(),
                c.native_type.as_str(),
                c.has_default,
                c.generated,
            )
        })
        .collect();
    assert_eq!(
        columns,
        [
            ("d", "decimal(5,1)", true, false),
            ("id", "int", false, true),
            ("total", "int", false, true),
            ("ver", "timestamp", false, true),
            (column, "nvarchar(max)", false, false),
        ]
    );
    request.namespace = None;
    request.relation = None;
    let schemas = browse(&f.resolved(), &request).await.unwrap().names;
    assert!(schemas.contains(&"dbo".to_owned()) && !schemas.contains(&"db_owner".to_owned()));

    // The second item fails, so the first one is not kept either.
    let bad =
        json!({"operation":"insert","writeFields":[{"column":"d","expression":"{{ $json.v }}"}]});
    let error = table
        .run(bad, vec![json!({"v":1}), json!({"v":"no number"})])
        .await
        .unwrap_err();
    assert!(error.contains("SQL Server error 8114"), "{error}");
    assert_eq!(table.rows().await.len(), 2);

    for (sql, expected) in [
        (
            "SELECT TOP (10001) 1 AS n FROM sys.all_columns a CROSS JOIN sys.all_columns b",
            "10,000 rows or 8 MiB",
        ),
        (
            "SELECT REPLICATE(CAST('x' AS varchar(max)), 9000000) AS v",
            "8 MiB",
        ),
        (
            "SELECT REPLICATE(CAST('x' AS varchar(max)), 200000000) AS v",
            "exceeds 8 MiB",
        ),
    ] {
        let error = query(&f, sql, json!([])).await.unwrap_err();
        assert!(error.contains(expected), "{error}");
    }
    let many = |count: usize| {
        let list = (1..=count).map(|n| format!("@P{n}")).collect::<Vec<_>>();
        let sql = format!(
            "SELECT COUNT(*) AS n FROM (VALUES ({})) t(v)",
            list.join("),(")
        );
        (sql, json!(vec![1; count]))
    };
    let (sql, parameters) = many(1_000);
    assert_eq!(
        query(&f, &sql, parameters).await.unwrap(),
        [json!({"n":1000})]
    );
    let list = (1..=2_098).map(|n| format!("@P{n}")).collect::<Vec<_>>();
    let sql = format!("SELECT IIF(1 IN ({}), 1, 0) AS n", list.join(","));
    let found = query(&f, &sql, json!(vec![1; 2_098])).await.unwrap();
    assert_eq!(found, [json!({"n":1})]);
    let error = query(&f, "SELECT 1 AS n", json!(vec![1; 2_099]))
        .await
        .unwrap_err();
    assert!(error.contains("up to 2098 parameters"), "{error}");
    table.drop().await;
}

#[tokio::test]
async fn live_mssql_concurrent_upserts_create_one_row() {
    let Some(f) = fixture().await else { return };
    let table = Table::new(&f, "upsert", "id int PRIMARY KEY, hits int").await;
    let config = json!({"operation":"upsert","keys":"id","values":"{{ $json }}"});
    for id in 0..10 {
        let writers = (0..8).map(|hits| {
            table.run(
                config.clone(),
                vec![json!({"id":id,"hits":hits}), json!({"id":id,"hits":hits})],
            )
        });
        for result in futures_util::future::join_all(writers).await {
            assert_eq!(result.unwrap()["main"], vec![json!({"rowsAffected":1}); 2]);
        }
    }
    assert_eq!(table.rows().await.len(), 10);
    // Without other columns there is nothing to update.
    let keys = json!({"operation":"upsert","keys":"id","writeFields":[{"column":"id","expression":"{{ $json.id }}"}]});
    let result = table
        .run(keys, vec![json!({"id":9}), json!({"id":10})])
        .await;
    assert_eq!(
        result.unwrap()["main"],
        [json!({"rowsAffected":0}), json!({"rowsAffected":1})]
    );
    table.drop().await;
}

#[tokio::test]
#[ignore = "needs SQL Server and the full 30-second operation deadline"]
async fn live_mssql_timeout_stops_the_statement_and_rolls_back() {
    let Some(f) = fixture().await else { return };
    let table = Table::new(&f, "timeout", "id int").await;
    let marker = Uuid::new_v4();
    let sql = format!(
        "/* {marker} */ INSERT INTO {} VALUES (1); WAITFOR DELAY '00:01:30'",
        table.quoted()
    );
    let error = f
        .v2(json!({"operation":"execute","sql":sql}), vec![json!({})])
        .await
        .unwrap_err();
    assert!(error.to_string().contains("timed out"), "{error}");
    tokio::time::sleep(Duration::from_secs(3)).await;
    let running = "SELECT COUNT(*) AS n FROM sys.dm_exec_requests WHERE wait_type = 'WAITFOR'
                   AND session_id <> @@SPID AND database_id = DB_ID()";
    assert_eq!(
        query(&f, running, json!([])).await.unwrap(),
        [json!({"n":0})]
    );
    assert!(table.rows().await.is_empty());
    table.drop().await;
}

/// Set `WORMATION_TEST_DATABASE_MSSQL_TRUSTED` if the server has a certificate for `localhost`
/// from an authority in `SSL_CERT_FILE`. By default, SQL Server creates a self-signed one.
#[tokio::test]
async fn live_mssql_verifies_certificates() {
    let Some(f) = fixture().await else { return };
    let mut credential = f.resolved();
    for mode in ["", "verify-full"] {
        credential.public.insert("tls".into(), mode.into());
        let error = test(&credential).await.unwrap_err();
        assert!(error.contains("certificate"), "{error}");
        assert!(!error.contains("Config::"), "{error}");
        assert!(!error.contains("Wormation-test1"), "{error}");
    }
    if std::env::var("WORMATION_TEST_DATABASE_MSSQL_TRUSTED").is_ok() {
        credential.public.insert("host".into(), "localhost".into());
        test(&credential).await.unwrap();
    }
    credential.public.insert("tls".into(), "disable".into());
    assert!(test(&credential).await.unwrap_err().contains("verify-full"));
    let mut credential = f.resolved();
    credential.secrets =
        SecretFields::from_strings([("password".into(), "Wrong-pass1".into())].into());
    let error = test(&credential).await.unwrap_err();
    assert!(error.contains("SQL Server error 18456"), "{error}");
    assert!(!error.contains("Wrong-pass1"), "{error}");
}

/// A server that declines encryption never sees the user name or password.
#[tokio::test]
async fn mssql_never_signs_in_without_encryption() {
    for answer in [0_u8, 2] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let credential = TestCredential {
            db: Database::Mssql,
            port: listener.local_addr().unwrap().port().to_string(),
        }
        .resolved();
        let server = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut header = [0; 8];
            socket.read_exact(&mut header).await.unwrap();
            assert_eq!(header[0], 0x12, "pre-login");
            let mut body = vec![0; usize::from(u16::from_be_bytes([header[2], header[3]])) - 8];
            socket.read_exact(&mut body).await.unwrap();
            // VERSION and ENCRYPTION options, then their values.
            let mut reply = vec![
                0, 0, 11, 0, 6, 1, 0, 17, 0, 1, 0xff, 16, 0, 0, 0, 0, 0, answer,
            ];
            let mut packet = vec![4, 1, 0, 8 + reply.len() as u8, 0, 0, 1, 0];
            packet.append(&mut reply);
            socket.write_all(&packet).await.unwrap();
            let mut rest = Vec::new();
            let _ =
                tokio::time::timeout(Duration::from_secs(1), socket.read_to_end(&mut rest)).await;
            rest
        };
        let (result, rest) = tokio::join!(test(&credential), server);
        result.unwrap_err();
        // Anything sent afterwards is at most the start of a TLS handshake, never a sign-in.
        assert!(!rest.starts_with(&[0x10]), "{rest:?}");
        assert!(!rest.windows(4).any(|bytes| bytes == [b's', 0, b'a', 0]));
    }
}
