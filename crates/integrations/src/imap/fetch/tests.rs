use async_imap::Client;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, duplex};
use wormation_db::{DEFAULT_TENANT_ID, flows, queue};

use super::*;
use crate::imap::read_limit::ReadLimit;

mod live;

const MIME: &str = concat!(
    "From: =?UTF-8?B?S8Okc2U=?= <sender@example.test>\r\n",
    "To: reader@example.test\r\n",
    "Subject: =?UTF-8?B?S8Okc2U=?=\r\n",
    "Message-ID: <pilot@example.test>\r\n",
    "MIME-Version: 1.0\r\n",
    "Content-Type: multipart/mixed; boundary=outer\r\n\r\n",
    "--outer\r\nContent-Type: multipart/alternative; boundary=inner\r\n\r\n",
    "--inner\r\nContent-Type: text/plain; charset=iso-8859-1\r\n",
    "Content-Transfer-Encoding: quoted-printable\r\n\r\nGr=FC=DFe\r\n",
    "--inner\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<p>Käse &amp; Kaffee</p>\r\n",
    "--inner--\r\n",
    "--outer\r\nContent-Type: application/octet-stream\r\n",
    "Content-Disposition: attachment; filename*=utf-8''K%C3%A4se.bin\r\n",
    "Content-Transfer-Encoding: base64\r\nContent-ID: <fixture>\r\n\r\nAP8K\r\n",
    "--outer--\r\n",
);

fn locator() -> Locator {
    Locator {
        mailbox: "INBOX".into(),
        uid: 7,
        validity: 9,
    }
}

async fn session(
    validity: u32,
    size: usize,
    body: &'static [u8],
) -> (
    Session<ReadLimit<DuplexStream>>,
    tokio::task::JoinHandle<Vec<String>>,
) {
    let (client, server) = duplex(16 * 1024);
    let mut server = BufReader::new(server);
    let handle = tokio::spawn(async move {
        server
            .write_all(b"* OK IMAP fixture ready\r\n")
            .await
            .unwrap();
        let mut commands = Vec::new();
        loop {
            let mut line = String::new();
            if server.read_line(&mut line).await.unwrap() == 0 {
                break;
            }
            let (tag, command) = line.trim_end().split_once(' ').unwrap();
            let response = if command.starts_with("LOGIN ") {
                format!("{tag} OK authenticated\r\n").into_bytes()
            } else if command == "EXAMINE \"INBOX\"" {
                format!("* 1 EXISTS\r\n* OK [UIDVALIDITY {validity}] fixture\r\n{tag} OK [READ-ONLY] examined\r\n").into_bytes()
            } else if command == "UID FETCH 7 (UID RFC822.SIZE)" {
                format!("* 1 FETCH (UID 7 RFC822.SIZE {size})\r\n{tag} OK metadata\r\n")
                    .into_bytes()
            } else if command.starts_with("UID FETCH 7 (UID BODY.PEEK[]<0.") {
                let mut bytes =
                    format!("* 1 FETCH (UID 7 BODY[]<0> {{{}}}\r\n", body.len()).into_bytes();
                bytes.extend_from_slice(body);
                bytes.extend_from_slice(format!(")\r\n{tag} OK body\r\n").as_bytes());
                bytes
            } else {
                panic!("unexpected IMAP command: {command}");
            };
            commands.push(command.to_owned());
            server.write_all(&response).await.unwrap();
        }
        commands
    });
    let mut client = Client::new(ReadLimit::new(client, MAX_MESSAGE_BYTES + 128 * 1024));
    client.read_response().await.unwrap().unwrap();
    (client.login("fixture", "example").await.unwrap(), handle)
}

#[tokio::test]
async fn fetch_checks_uid_validity_size_and_exact_body_without_marking_read() {
    let (mut client, fixture) = session(9, MIME.len(), MIME.as_bytes()).await;
    let mut remaining = MIME.len();
    let actual = raw_message(&mut client, &locator(), &mut remaining)
        .await
        .unwrap();
    assert_eq!(remaining, 0);
    assert_eq!(actual, MIME.as_bytes());
    drop(client);
    let commands = fixture.await.unwrap();
    assert_eq!(
        &commands[1..3],
        ["EXAMINE \"INBOX\"", "UID FETCH 7 (UID RFC822.SIZE)"]
    );
    assert_eq!(
        commands[3],
        format!("UID FETCH 7 (UID BODY.PEEK[]<0.{}>)", MIME.len() + 1)
    );

    for (validity, size, bytes, mut budget, message, commands) in [
        (
            8,
            MIME.len(),
            MIME.as_bytes(),
            MAX_FETCHED_BYTES,
            "UID validity changed",
            2,
        ),
        (
            9,
            MAX_MESSAGE_BYTES + 1,
            MIME.as_bytes(),
            MAX_FETCHED_BYTES,
            "limited to 8 MiB",
            3,
        ),
        (
            9,
            MIME.len(),
            MIME.as_bytes(),
            MIME.len() - 1,
            "64 MiB message budget",
            3,
        ),
        (
            9,
            MIME.len(),
            &b"incomplete"[..],
            MAX_FETCHED_BYTES,
            "incomplete",
            4,
        ),
    ] {
        let (mut client, fixture) = session(validity, size, bytes).await;
        let denied = raw_message(&mut client, &locator(), &mut budget)
            .await
            .unwrap_err();
        assert!(denied.contains(message), "{denied}");
        drop(client);
        assert_eq!(fixture.await.unwrap().len(), commands);
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn stores_decoded_mime_attachments_and_original_as_binary_references(pool: PgPool) {
    let tenant = DEFAULT_TENANT_ID;
    let run = claim_run(&pool).await;
    check_decoded_message(&pool, tenant, run).await;

    let oversized = concat!(
        "From: sender@example.test\r\nMIME-Version: 1.0\r\n",
        "Content-Type: application/octet-stream\r\n",
        "Content-Disposition: attachment; filename=large.bin\r\n\r\n",
    )
    .to_owned()
        + &"x".repeat(MAX_ATTACHMENT_BYTES + 10);
    let error = store_message(&pool, tenant, run, &locator(), Bytes::from(oversized), true)
        .await
        .unwrap_err();
    assert!(error.contains("at most 4 MiB"));
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM binary_objects WHERE tenant_id = $1 AND run_id = $2",
    )
    .bind(tenant)
    .bind(run)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(count, 2, "oversized mail must not stage files");
}

/// The Fetch message output for `MIME`, for tests of downstream nodes.
pub(crate) async fn stored_message(pool: &PgPool) -> Value {
    let run = claim_run(pool).await;
    store_message(
        pool,
        DEFAULT_TENANT_ID,
        run,
        &locator(),
        Bytes::from_static(MIME.as_bytes()),
        false,
    )
    .await
    .unwrap()
}

pub(crate) async fn claim_run(pool: &PgPool) -> Uuid {
    let tenant = DEFAULT_TENANT_ID;
    let flow = flows::save(
        pool,
        tenant,
        flows::Save {
            id: None,
            name: "mail fixture",
            definition: &Default::default(),
            enabled: false,
            settings: None,
            credentials: &[],
            registrations: &[],
        },
    )
    .await
    .unwrap()
    .unwrap()
    .id;
    let run = queue::enqueue(
        pool,
        tenant,
        flow,
        queue::Start::new("manual", queue::RunMode::Manual),
        &json!({}),
        None,
    )
    .await
    .unwrap()
    .unwrap();
    queue::claim_next(pool, "mail-test").await.unwrap().unwrap();
    run
}

async fn check_decoded_message(pool: &PgPool, tenant: Uuid, run: Uuid) {
    let output = store_message(
        pool,
        tenant,
        run,
        &locator(),
        Bytes::from_static(MIME.as_bytes()),
        true,
    )
    .await
    .unwrap();
    assert_eq!(output["uidValidity"], 9);
    assert_eq!(output["headers"]["subject"], "Käse");
    assert_eq!(output["headers"]["from"][0]["name"], "Käse");
    assert_eq!(output["text"], "Grüße");
    assert_eq!(output["html"], "<p>Käse &amp; Kaffee</p>");
    assert_eq!(output["attachments"][0]["filename"], "Käse.bin");
    assert_eq!(output["attachments"][0]["binary"]["size"], 3);
    for (row, expected) in [
        (output["attachments"][0].clone(), &b"\0\xff\n"[..]),
        (output, MIME.as_bytes()),
    ] {
        let id = row["binary"]["id"].as_str().unwrap().parse().unwrap();
        let chunks: Vec<Bytes> = binary::chunks(pool, tenant, id)
            .try_collect()
            .await
            .unwrap();
        assert_eq!(chunks.concat(), expected);
        assert!(
            binary::size(pool, Uuid::new_v4(), id)
                .await
                .unwrap()
                .is_none()
        );
    }
}
