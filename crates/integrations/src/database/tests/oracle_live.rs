use super::*;
use std::time::Duration;

#[test]
fn oracle_validation() {
    let node = extended::Extended(Database::Oracle, true);
    for (field, bad) in [
        ("host", "a)(PORT=12"),
        ("serviceName", "x)(SID=y"),
        ("username", "user[proxy]"),
        ("tls", "require"),
    ] {
        let mut fields = TestCredential {
            db: Database::Oracle,
            port: "1521".into(),
        }
        .resolved()
        .public;
        fields.remove("database");
        fields.insert("password".into(), "hidden".into());
        fields.insert(field.into(), bad.into());
        assert!(
            wormation_credentials::descriptor::by_id("oracle")
                .unwrap()
                .split(fields, true)
                .is_err()
        );
    }
    assert!(Database::Oracle.quote(&"é".repeat(64)).is_ok());
    assert!(Database::Oracle.quote(&"é".repeat(65)).is_err());
    assert!(
        node.check_config(
            &json!({"operation":"procedure","routineNamespace":"X","routine":"PKG.x\";--"})
        )
        .is_err()
    );
    assert!(node.check_config(&json!({"operation":"select","namespace":"X","relation":"Y","filters":[{"column":"x\";--","operator":"eq","value":1}]})).is_err());
    assert!(
        node.check_config(&json!({"sql":"begin null; end;\n / "}))
            .is_err()
    );
    assert_eq!(
        oracle::sql("-- comment\nbegin null; end;").unwrap(),
        "-- comment\nbegin null; end;"
    );
    let descriptor = node.descriptor();
    assert!(!descriptor.config_schema.to_string().contains("sqlVersion"));
    for cfg in descriptor.config_schema["examples"].as_array().unwrap() {
        node.check_config(cfg).unwrap();
    }
}

#[tokio::test]
async fn oracle_silent_login_is_killed() {
    use tokio::{io::AsyncReadExt, net::TcpListener, time::timeout};
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let f = TestCredential {
        db: Database::Oracle,
        port: listener.local_addr().unwrap().port().to_string(),
    };
    for tls in ["disable", "verify-full", "disable"] {
        let mut credential = f.resolved();
        credential.public.insert("tls".into(), tls.into());
        let task = tokio::spawn(async move { test(&credential).await });
        let (mut socket, _) = timeout(Duration::from_secs(5), listener.accept())
            .await
            .unwrap()
            .unwrap();
        let mut data = [0; 4096];
        assert!(
            timeout(Duration::from_secs(5), socket.read(&mut data))
                .await
                .unwrap()
                .unwrap()
                > 0
        );
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        let mut rest = Vec::new();
        let _ = timeout(Duration::from_secs(3), socket.read_to_end(&mut rest))
            .await
            .expect("child kept the socket open");
    }
}

#[tokio::test]
async fn oracle_tls() {
    let Ok(port) = std::env::var("WORMATION_TEST_ORACLE_TLS_PORT") else {
        return;
    };
    let mut c = TestCredential {
        db: Database::Oracle,
        port,
    }
    .resolved();
    c.public.remove("tls");
    c.public.insert("host".into(), "localhost".into());
    assert!(test(&c).await.is_err());
    c.public.insert(
        "testCA".into(),
        std::env::var("WORMATION_TEST_ORACLE_CA").unwrap(),
    );
    test(&c).await.unwrap();
    c.public.insert("host".into(), "127.0.0.1".into());
    assert!(test(&c).await.is_err());
}

#[tokio::test]
async fn oracle_routines() {
    let Some(f) = fixture() else { return };
    f.sql("execute", "CREATE TABLE IF NOT EXISTS wm_effect (n NUMBER)")
        .await;
    f.sql("execute", "DELETE FROM wm_effect").await;
    f.sql("execute","CREATE OR REPLACE PACKAGE wm_routines AS
        FUNCTION plus_one(i NUMBER) RETURN NUMBER;
        FUNCTION list_rows RETURN SYS_REFCURSOR;
        FUNCTION piped RETURN SYS.ODCINUMBERLIST PIPELINED;
        PROCEDURE change_it(i IN OUT NUMBER, s OUT VARCHAR2, a OUT SYS_REFCURSOR, b OUT SYS_REFCURSOR);
        PROCEDURE overloaded(i NUMBER); PROCEDURE overloaded(i VARCHAR2);
        END;").await;
    f.sql("execute","CREATE OR REPLACE PACKAGE BODY wm_routines AS
        FUNCTION plus_one(i NUMBER) RETURN NUMBER IS BEGIN INSERT INTO wm_effect VALUES(i); RETURN i+1; END;
        FUNCTION list_rows RETURN SYS_REFCURSOR IS c SYS_REFCURSOR; BEGIN OPEN c FOR SELECT 5 n FROM dual; RETURN c; END;
        FUNCTION piped RETURN SYS.ODCINUMBERLIST PIPELINED IS BEGIN PIPE ROW(6); RETURN; END;
        PROCEDURE change_it(i IN OUT NUMBER, s OUT VARCHAR2, a OUT SYS_REFCURSOR, b OUT SYS_REFCURSOR) IS BEGIN
        i:=i+1; s:='done'; OPEN a FOR SELECT 1 n FROM dual; OPEN b FOR SELECT 2 n FROM dual; END;
        PROCEDURE overloaded(i NUMBER) IS BEGIN NULL; END; PROCEDURE overloaded(i VARCHAR2) IS BEGIN NULL; END;
        END;").await;
    let mut cfg = json!({"operation":"function","routineNamespace":"WORMTEST","routine":"WM_ROUTINES.PLUS_ONE","arguments":[{"literal":2}]});
    assert_eq!(
        run(&f, cfg.clone(), vec![json!({})]).await.unwrap()["main"],
        [json!({"result":3})]
    );
    assert_eq!(
        f.sql("query", "SELECT * FROM wm_effect").await["main"],
        [json!({"N":2})]
    );
    cfg["returns"] = json!("rows");
    cfg["arguments"] = json!([]);
    cfg["routine"] = json!("WM_ROUTINES.LIST_ROWS");
    assert_eq!(
        run(&f, cfg.clone(), vec![json!({})]).await.unwrap()["main"],
        [json!({"N":5})]
    );
    cfg["routine"] = json!("WM_ROUTINES.PIPED");
    assert_eq!(
        run(&f, cfg.clone(), vec![json!({})]).await.unwrap()["main"],
        [json!({"COLUMN_VALUE":6})]
    );
    cfg["operation"] = json!("procedure");
    cfg["routine"] = json!("WM_ROUTINES.CHANGE_IT");
    cfg["arguments"] =
        json!([{"mode":"inout","literal":4},{"mode":"out"},{"mode":"out"},{"mode":"out"}]);
    assert_eq!(
        run(&f, cfg.clone(), vec![json!({})]).await.unwrap()["main"],
        [json!({"out":{"I":5,"S":"done"},"resultSets":[[{"N":1}],[{"N":2}]]})]
    );
    cfg["routine"] = json!("WM_ROUTINES.OVERLOADED");
    cfg["arguments"] = json!([{"literal":2}]);
    assert!(
        run(&f, cfg, vec![json!({})])
            .await
            .unwrap_err()
            .contains("ambiguous")
    );
}

#[tokio::test]
async fn oracle_mapped_conversions_and_concurrent_upsert() {
    let Some(f) = fixture() else { return };
    f.sql("execute","CREATE TABLE IF NOT EXISTS wm_types (id NUMBER PRIMARY KEY,d DATE,t TIMESTAMP WITH TIME ZONE,c CHAR(10),flag NUMBER,b BOOLEAN,txt VARCHAR2(50))").await;
    f.sql("execute", "DELETE FROM wm_types").await;
    f.sql("execute","CREATE OR REPLACE TRIGGER wm_trg BEFORE INSERT ON wm_types FOR EACH ROW BEGIN :new.id := :new.id; END;").await;
    let mut cfg = json!({"operation":"upsert","namespace":"WORMTEST","relation":"WM_TYPES","keys":"ID","values":"{{ $json }}"});
    let input = vec![
        json!({"ID":1,"D":"2026-04-03","T":"2026-04-03T02:00:00+02:00","C":"key","FLAG":true,"B":false,"TXT":""}),
    ];
    let (a, b) = tokio::join!(
        run(&f, cfg.clone(), input.clone()),
        run(&f, cfg.clone(), input)
    );
    a.unwrap();
    b.unwrap();
    assert!(run(&f, cfg.clone(), vec![json!({"ID":""})]).await.is_err());
    cfg["operation"] = json!("select");
    cfg["filters"] = json!([{"column":"C","operator":"eq","value":"key"},{"column":"D","operator":"eq","value":"2026-04-03"},{"column":"FLAG","operator":"eq","value":true},{"column":"ID","operator":"in","value":(1..=1001).collect::<Vec<_>>()}]);
    let rows = run(&f, cfg, vec![json!({})]).await.unwrap();
    assert_eq!(
        rows["main"],
        [
            json!({"ID":1,"D":"2026-04-03T00:00:00","T":"2026-04-03T00:00:00Z","C":"key       ","FLAG":1,"B":false,"TXT":null})
        ]
    );
}

#[tokio::test]
async fn oracle_lobs_and_limits() {
    let Some(f) = fixture() else { return };
    f.sql(
        "execute",
        "CREATE TABLE IF NOT EXISTS wm_lobs (c CLOB,b BLOB,j JSON)",
    )
    .await;
    f.sql("execute", "DELETE FROM wm_lobs").await;
    f.sql("execute",r#"DECLARE c CLOB; b BLOB; BEGIN INSERT INTO wm_lobs VALUES(empty_clob(),empty_blob(),JSON('{"x":[1,true,1.25]}')) RETURNING c,b INTO c,b;
        FOR i IN 1..40 LOOP dbms_lob.writeappend(c,1000,rpad('a',1000,'a')); dbms_lob.writeappend(b,1000,utl_raw.cast_to_raw(rpad('b',1000,'b'))); END LOOP; END;"#).await;
    let rows = f.sql("query", "SELECT * FROM wm_lobs").await;
    assert_eq!(rows["main"][0]["C"], "a".repeat(40000));
    assert_eq!(rows["main"][0]["B"], binary_value(&vec![b'b'; 40000]));
    assert_eq!(rows["main"][0]["J"], json!({"x":[1,true,1.25]}));
    f.sql("execute","DECLARE c CLOB; BEGIN SELECT c INTO c FROM wm_lobs FOR UPDATE; FOR i IN 1..900 LOOP dbms_lob.writeappend(c,10000,rpad('a',10000,'a')); END LOOP; END;").await;
    for sql in [
        "SELECT c FROM wm_lobs",
        "SELECT level FROM dual CONNECT BY level<=10001",
    ] {
        assert!(
            run(&f, json!({"sql":sql}), vec![json!({})])
                .await
                .unwrap_err()
                .contains("8 MiB")
        );
    }
}

#[tokio::test]
async fn oracle_rollback_after_error_stop_and_timeout() {
    let Some(f) = fixture() else { return };
    f.sql(
        "execute",
        "CREATE TABLE IF NOT EXISTS wm_rollback(n NUMBER PRIMARY KEY)",
    )
    .await;
    f.sql("execute", "DELETE FROM wm_rollback").await;
    f.sql("execute", "INSERT INTO wm_rollback VALUES(1)").await;
    let cfg = json!({"operation":"execute","sqlMode":"each",
        "sql":"INSERT INTO wm_rollback VALUES(:1)","parameters":["{{ $json.n }}"]});
    let err = run(&f, cfg, vec![json!({"n":2}), json!({"n":1})])
        .await
        .unwrap_err();
    assert!(err.contains("ORA-00001"), "{err}");
    let error = run(
        &f,
        json!({"operation":"execute",
        "sql":"BEGIN raise_application_error(-20001, :1); END;",
        "parameters":["WormationTest366 sensitive-bind"]}),
        vec![json!({})],
    )
    .await
    .unwrap_err();
    assert!(
        error.contains("ORA-20001")
            && !error.contains("WormationTest366")
            && !error.contains("sensitive-bind")
    );

    // Exercise both an uninterruptible sleep and active SQL. Oracle may keep
    // sleeping after disconnect, so separately check eventual rollback there.
    for (stop, sql, wait) in [
        (
            true,
            "BEGIN UPDATE wm_rollback SET n=10; dbms_session.sleep(3); END;",
            6,
        ),
        (
            false,
            "BEGIN UPDATE wm_rollback SET n=10; dbms_session.sleep(34); END;",
            10,
        ),
        (
            false,
            "DECLARE v NUMBER; start_time NUMBER := dbms_utility.get_time;
            BEGIN UPDATE wm_rollback SET n=10;
            WHILE dbms_utility.get_time - start_time < 4500 LOOP
              SELECT sum(level) INTO v FROM dual CONNECT BY level <= 100000;
              dbms_session.sleep(0.05);
            END LOOP; END;",
            3,
        ),
    ] {
        let token = tokio_util::sync::CancellationToken::new();
        let cfg = json!({"credential":Uuid::nil(),"operation":"execute","sql":sql});
        let node = extended::Extended(Database::Oracle, true);
        let task = f.run_cancellable(&node, cfg, vec![json!({})], token.clone());
        tokio::pin!(task);
        let start = Instant::now();
        // Confirm that Oracle holds the lock before triggering Stop.
        let lock = json!({"sql":"SELECT n FROM wm_rollback FOR UPDATE NOWAIT"});
        tokio::select! {
            outcome = &mut task => panic!("unexpected early result: {outcome:?}"),
            _ = async {
                loop {
                    if let Err(e) = run(&f, lock.clone(),vec![json!({})]).await {
                        assert!(e.contains("ORA-00054"),"{e}");
                        break;
                    }
                    assert!(start.elapsed() < Duration::from_secs(8));
                }
            } => {}
        }
        if stop {
            token.cancel();
        }
        let error = task.await.unwrap_err().to_string();
        assert!(
            error.contains(if stop { "cancelled" } else { "timed out" }),
            "{error}"
        );
        assert!(start.elapsed() < crate::TIMEOUT + Duration::from_secs(2));
        // A disconnected session can finish its current call before Oracle
        // observes EOF. Require the lock to clear and the original row to remain.
        let rows = f
            .sql(
                "query",
                &format!("SELECT n FROM wm_rollback FOR UPDATE WAIT {wait}"),
            )
            .await;
        assert_eq!(rows["main"], [json!({"N":1})]);
    }
}

#[tokio::test]
async fn oracle_silent_query_and_close() {
    use tokio::{
        io::{AsyncReadExt, copy_bidirectional},
        net::{TcpListener, TcpStream},
        time::timeout,
    };
    let Some(f) = fixture() else { return };
    for query in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut credential = f.resolved();
        credential.public.insert(
            "port".into(),
            listener.local_addr().unwrap().port().to_string(),
        );
        let login = oracle::connect(&credential);
        tokio::pin!(login);
        let mut client = tokio::select! {
            _ = &mut login => panic!("expected a connection to the relay"),
            socket = listener.accept() => socket.unwrap().0,
        };
        let mut server = TcpStream::connect(format!("127.0.0.1:{}", f.port))
            .await
            .unwrap();
        let mut conn = tokio::select! {
            result = &mut login => result.unwrap(),
            _ = copy_bidirectional(&mut client, &mut server) => panic!("login failed"),
        };
        // Stop forwarding packets after the session is established.
        if query {
            let mut buf = [0; 1024];
            tokio::select! {
                _ = conn.primary_key("WORMTEST", "WM_TYPES") => panic!("expected blocked query"),
                read = client.read(&mut buf) => assert!(read.unwrap()>0),
            }
        } else {
            // Acknowledge a commit before the driver enters its blocking Drop.
            tokio::select! {
                result = conn.commit() => result.unwrap(),
                _ = copy_bidirectional(&mut client,&mut server) => panic!("commit failed"),
            }
        }
        drop(conn);
        let _ = timeout(Duration::from_secs(3), client.read_to_end(&mut Vec::new()))
            .await
            .expect("Oracle child remained blocked");
    }
}

#[tokio::test]
async fn oracle_catalog_and_unsupported_columns() {
    let Some(f) = fixture() else { return };
    f.sql(
        "execute",
        "CREATE TABLE IF NOT EXISTS wm_generated(
        id NUMBER GENERATED ALWAYS AS IDENTITY, n NUMBER, doubled AS (n*2), old_text LONG)",
    )
    .await;
    let mut request = DatabaseCatalogRequest {
        namespace: None,
        relation: None,
        search: String::new(),
        offset: 0,
        limit: 50,
    };
    let schemas = browse(&f.resolved(), &request).await.unwrap();
    assert_eq!(schemas.names[0], "WORMTEST");
    assert!(
        !schemas
            .names
            .iter()
            .any(|name| name == "SYS" || name == "SYSTEM")
    );
    request.namespace = Some("WORMTEST".into());
    request.relation = Some("WM_GENERATED".into());
    let columns = browse(&f.resolved(), &request).await.unwrap().columns;
    assert_eq!(
        columns
            .iter()
            .filter(|c| c.generated)
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>(),
        ["DOUBLED", "ID"]
    );
    let error = run(
        &f,
        json!({"sql":"SELECT old_text FROM wm_generated WHERE 1=0"}),
        vec![json!({})],
    )
    .await
    .unwrap_err();
    assert!(error.contains("convert LONG"), "{error}");
}

#[tokio::test]
async fn oracle_database_nodes() {
    live(Database::Oracle, "WORMATION_TEST_DATABASE_ORACLE_PORT").await;
}

fn fixture() -> Option<TestCredential> {
    Some(TestCredential {
        db: Database::Oracle,
        port: std::env::var("WORMATION_TEST_DATABASE_ORACLE_PORT").ok()?,
    })
}

async fn run(
    f: &TestCredential,
    mut config: Value,
    items: Vec<Value>,
) -> Result<PortItems, String> {
    config["credential"] = json!(Uuid::nil());
    f.run_node(&extended::Extended(Database::Oracle, true), config, items)
        .await
        .map_err(|e| e.to_string())
}

#[tokio::test]
async fn oracle_values() {
    let Some(f) = fixture() else { return };
    test(&f.resolved()).await.unwrap();
    let rows=run(&f,json!({"operation":"query","sql":"SELECT :1+:1 n, :2 txt, 9007199254740992 big, 1.25 d, date '2026-01-02' dt, hextoraw('0001') rawval, null missing FROM dual;","parameters":[3,"München 😀"]}),vec![json!({})]).await.unwrap();
    assert_eq!(
        rows["main"][0],
        json!({"N":6,"TXT":"München 😀","BIG":"9007199254740992","D":"1.25","DT":"2026-01-02T00:00:00","RAWVAL":{"base64":"AAE="},"MISSING":null})
    );
}
