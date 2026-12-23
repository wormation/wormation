use std::sync::{Arc, Mutex};

use bytes::Bytes;
use futures_util::stream;
use mail_parser::{MessageParser, MimeHeaders};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};
use wormation_credentials::{CredentialResolver, ResolveError, Resolved};
use wormation_db::DEFAULT_TENANT_ID;
use wormation_nodes::{ItemError, RunInfo};

use super::*;

struct NoCredentials;

#[async_trait]
impl CredentialResolver for NoCredentials {
    async fn resolve(&self, _: Uuid) -> Result<Resolved, ResolveError> {
        Err(ResolveError::NotFound)
    }
}

#[derive(Debug, Clone, Default)]
struct Received {
    recipients: Vec<String>,
    raw: String,
}

/// Accepts mail on loopback and rejects recipients containing `reject`.
async fn sink() -> (u16, Arc<Mutex<Vec<Received>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let received = Arc::new(Mutex::new(Vec::new()));
    let store = received.clone();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let store = store.clone();
            tokio::spawn(async move {
                let (read, mut write) = stream.into_split();
                let mut lines = BufReader::new(read).lines();
                let mut mail = Received::default();
                let mut data = false;
                write.write_all(b"220 sink\r\n").await.unwrap();
                while let Ok(Some(line)) = lines.next_line().await {
                    let reply = if data {
                        if line != "." {
                            mail.raw.push_str(line.strip_prefix('.').unwrap_or(&line));
                            mail.raw.push_str("\r\n");
                            continue;
                        }
                        data = false;
                        store.lock().unwrap().push(std::mem::take(&mut mail));
                        "250 stored"
                    } else if line.starts_with("RCPT") {
                        if line.contains("reject") {
                            "550 unknown recipient reject@example.invalid"
                        } else {
                            mail.recipients.push(line);
                            "250 ok"
                        }
                    } else if line == "DATA" {
                        data = true;
                        "354 go"
                    } else {
                        if line.starts_with("MAIL") {
                            mail = Received::default();
                        }
                        "250 ok"
                    };
                    write
                        .write_all(format!("{reply}\r\n").as_bytes())
                        .await
                        .unwrap();
                }
            });
        }
    });
    (port, received)
}

fn base(extra: Value) -> Value {
    let mut config = json!({
        "from":"Shop <shop@example.invalid>","to":"zoe@example.invalid",
        "subject":"Grüße","text":"Hello {{ $json.name }}",
    });
    for (key, value) in extra.as_object().unwrap() {
        config[key] = value.clone();
    }
    config
}

async fn deliver(
    pool: PgPool,
    port: u16,
    config: &Value,
    items: Vec<Value>,
    collect: bool,
) -> Result<(Vec<Value>, Vec<ItemError>), NodeError> {
    let smtp = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous("127.0.0.1")
        .port(port)
        .build();
    let mut ctx = NodeContext {
        node_id: "mail",
        config,
        inputs: PortItems::from([("main".into(), items)]),
        run: RunInfo {
            timezone: Default::default(),
            run_id: "run",
            tenant_id: Some(DEFAULT_TENANT_ID),
            manual: true,
            input: &Value::Null,
            variables: &Value::Null,
        },
        resumed: false,
        credentials: &NoCredentials,
        collect_item_errors: collect,
        cancellation: Default::default(),
        node_outputs: None,
        lineage: None,
        ai: None,
    };
    Smtp { pool }.deliver(&mut ctx, &smtp).await
}

fn no_database() -> PgPool {
    PgPool::connect_lazy("postgres://127.0.0.1:1/none").unwrap()
}

async fn send_one(config: Value, item: Value) -> (Value, Received) {
    let (port, received) = sink().await;
    let (output, _) = deliver(no_database(), port, &config, vec![item], false)
        .await
        .unwrap();
    let mail = received.lock().unwrap().remove(0);
    (output[0].clone(), mail)
}

fn draft_error(config: Value, item: Value) -> String {
    let scope = Scope::bare("run", &Value::Null);
    let items = [item];
    Draft::new(&config, &scope.item(&items[0], &items, 0))
        .err()
        .expect("invalid message")
}

#[tokio::test]
async fn sends_every_format_as_utf8() {
    let long = format!("Zoë 👋 {}", "x".repeat(3000));
    let html = format!("<p>Hi <b>{{{{ escapeHtml($json.name) }}}}</b></p>\n<p>{long}</p>");
    for (format, kind) in [
        ("text", "text/plain"),
        ("html", "text/html"),
        ("both", "multipart/alternative"),
    ] {
        let config = base(json!({"format":format,"html":html}));
        let (output, mail) = send_one(config, json!({"name":long})).await;
        let message = MessageParser::default().parse(&mail.raw).unwrap();
        let root = message.content_type().unwrap();
        assert_eq!(format!("{}/{}", root.c_type, root.subtype().unwrap()), kind);
        assert_eq!(message.subject(), Some("Grüße"));
        assert_eq!(output["code"], 250);
        let id = output["messageId"].as_str().unwrap();
        assert!(id.starts_with('<') && id.ends_with("@example.invalid>"));
        assert_eq!(message.message_id(), Some(&id[1..id.len() - 1]));
        let part = |subtype: &str| {
            message
                .parts
                .iter()
                .find(|part| part.is_content_type("text", subtype))
        };
        assert_eq!(part("plain").is_some(), format != "html");
        assert_eq!(part("html").is_some(), format != "text");
        if let Some(part) = part("plain") {
            // SMTP terminates the last line of a message.
            assert_eq!(
                part.text_contents().unwrap().trim_end(),
                format!("Hello {long}")
            );
            assert_eq!(
                part.content_type().unwrap().attribute("charset"),
                Some("utf-8")
            );
        }
        if let Some(part) = part("html") {
            assert_eq!(
                part.text_contents()
                    .unwrap()
                    .trim_end()
                    .replace("\r\n", "\n"),
                format!("<p>Hi <b>{long}</b></p>\n<p>{long}</p>")
            );
            assert_eq!(
                part.content_type().unwrap().attribute("charset"),
                Some("utf-8")
            );
        }
        if format == "both" {
            assert!(message.parts[1].is_content_type("text", "plain"));
        }
    }
}

#[tokio::test]
async fn copies_reach_the_envelope_and_bcc_stays_hidden() {
    let config = base(json!({
        "to":"\"Doe, Jane\" <jane@example.invalid>, bob@example.invalid",
        "cc":"cc@example.invalid","bcc":"hidden@example.invalid",
        "replyTo":"help@example.invalid, Team <team@example.invalid>",
        "inReplyTo":"{{ $json.headers.messageId }}",
    }));
    let item = json!({"name":"Zoë","headers":{"messageId":"first@example.invalid"}});
    let (_, mail) = send_one(config.clone(), item.clone()).await;
    assert_eq!(mail.recipients.len(), 4);
    assert!(mail.recipients.concat().contains("hidden@example.invalid"));
    assert!(!mail.raw.contains("hidden@") && !mail.raw.contains("Bcc"));
    let message = MessageParser::default().parse(&mail.raw).unwrap();
    let to = message.to().unwrap();
    assert_eq!(to.first().unwrap().name(), Some("Doe, Jane"));
    assert_eq!(to.iter().count(), 2);
    assert_eq!(message.reply_to().unwrap().iter().count(), 2);
    assert_eq!(
        message.in_reply_to().as_text(),
        Some("first@example.invalid")
    );
    assert_eq!(
        message.references().as_text(),
        Some("first@example.invalid")
    );

    let mut threaded = config;
    threaded["references"] = json!("<root@example.invalid> first@example.invalid");
    let (_, mail) = send_one(threaded, item).await;
    let message = MessageParser::default().parse(&mail.raw).unwrap();
    assert_eq!(
        message.references().as_text_list().unwrap(),
        ["root@example.invalid", "first@example.invalid"]
    );
}

#[tokio::test]
async fn item_errors_keep_their_order_and_hide_recipients() {
    let config = base(json!({
        "format":"html","html":"{{ $json.html }}","to":"{{ $json.to }}",
    }));
    let good = json!({"html":"<p>ok</p>","to":"a@example.invalid"});
    let items = vec![
        good.clone(),
        json!({"html":" ","to":"a@example.invalid"}),
        json!({"html":"x".repeat(MAX_BODY_BYTES + 1),"to":"a@example.invalid"}),
        json!({"html":"<p>no</p>","to":"ok@example.invalid, reject@example.invalid"}),
        good.clone(),
    ];
    let (port, received) = sink().await;
    let (output, errors) = deliver(no_database(), port, &config, items.clone(), true)
        .await
        .unwrap();
    assert_eq!(output.len(), 2);
    assert_eq!(received.lock().unwrap().len(), 2);
    assert_eq!(
        errors
            .iter()
            .map(|e| e.origin.unwrap().1)
            .collect::<Vec<_>>(),
        [1, 2, 3]
    );
    assert!(errors[2].error.contains("550"), "{}", errors[2].error);
    assert!(errors.iter().all(|e| !e.error.contains("example.invalid")));

    let (port, received) = sink().await;
    let error = deliver(no_database(), port, &config, items, false)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("item 1"));
    assert_eq!(received.lock().unwrap().len(), 1);

    let config = base(json!({"text":"{{ parseJson($json.name) }}"}));
    assert!(!draft_error(config, json!({"name":"{"})).is_empty());
}

#[test]
fn addresses_and_headers_are_strict() {
    for to in [
        "",
        "a@example.invalid b@example.invalid",
        "a@example.invalid <b@example.invalid>",
        "a@example.invalid; b@example.invalid",
        "a@example.invalid,",
        "Jane <jane@example.invalid> extra",
        "\"Open, jane@example.invalid",
        "a@example.invalid\r\nBcc: b@example.invalid",
    ] {
        draft_error(base(json!({"to":to})), json!({}));
    }
    for key in [
        "from",
        "to",
        "cc",
        "bcc",
        "replyTo",
        "subject",
        "inReplyTo",
        "references",
    ] {
        let error = draft_error(
            base(json!({key:"{{ $json.value }}"})),
            json!({"value":"a@example.invalid\nX-Evil: 1"}),
        );
        assert!(error.contains("line breaks"), "{key}: {error}");
        let error = draft_error(
            base(json!({key:"x".repeat(MAX_HEADER_BYTES + 1)})),
            json!({}),
        );
        assert!(error.contains("16 KiB"), "{key}: {error}");
    }
    draft_error(base(json!({"inReplyTo":"a@b c@d"})), json!({}));
    draft_error(base(json!({"references":"<a@b"})), json!({}));

    let list = |count| vec!["a@example.invalid"; count].join(",");
    let scope = Scope::bare("run", &Value::Null);
    assert!(
        Draft::new(
            &base(json!({"to":list(50),"cc":list(25),"bcc":list(25)})),
            &scope
        )
        .is_ok()
    );
    let error = draft_error(base(json!({"to":list(50),"cc":list(51)})), json!({}));
    assert!(error.contains("at most 100"));
    assert!(Draft::new(&base(json!({"text":"{{ '' }}"})), &scope).is_ok());
}

#[test]
fn file_entries_are_checked_before_loading() {
    let id = Uuid::nil();
    let parse = |attachments: Value, format| {
        let item = json!({ "files": attachments });
        let items = [item];
        let scope = Scope::bare("run", &Value::Null);
        files(
            &json!({"attachments":"{{ $json.files }}"}),
            &scope.item(&items[0], &items, 0),
            format,
        )
    };
    let file = json!({"binary":{"id":id}});
    for none in [Value::Null, json!(""), json!([])] {
        assert_eq!(parse(none, Format::Text).unwrap(), []);
    }
    let one = parse(file.clone(), Format::Text).unwrap();
    assert_eq!(one[0].name, "attachment-1");
    assert_eq!(one[0].content_type, "application/octet-stream");
    let eml = json!({"filename":"a.eml","contentType":"message/rfc822","contentId":"x","binary":{"id":id}});
    let received = parse(json!([eml]), Format::Text).unwrap();
    assert_eq!(received[0].content_type, "application/octet-stream");
    assert_eq!(received[0].content_id, None);

    let inline = json!({"inline":true,"contentId":"<logo>","binary":{"id":id}});
    let parsed = parse(json!([inline]), Format::Html).unwrap();
    assert_eq!(parsed[0].content_id.as_deref(), Some("logo"));
    for (attachments, format) in [
        (json!([inline]), Format::Text),
        (json!([inline, inline]), Format::Both),
        (json!([{"inline":true,"binary":{"id":id}}]), Format::Html),
        (json!([{"inline":"yes","binary":{"id":id}}]), Format::Html),
        (json!([{"filename":"a"}]), Format::Text),
        (json!([{"binary":{"id":"nope"}}]), Format::Text),
        (
            json!([{"filename":"../a","binary":{"id":id}}]),
            Format::Text,
        ),
        (
            json!([{"filename":"a\r\nb","binary":{"id":id}}]),
            Format::Text,
        ),
        (
            json!([{"contentType":"a","binary":{"id":id}}]),
            Format::Text,
        ),
        (
            json!([{"contentType":"text/plain\r\nX: 1","binary":{"id":id}}]),
            Format::Text,
        ),
        (json!("https://example.invalid/a.pdf"), Format::Text),
        (json!(vec![file.clone(); MAX_FILES + 1]), Format::Text),
    ] {
        assert!(parse(attachments.clone(), format).is_err(), "{attachments}");
    }
    assert_eq!(
        parse(json!(vec![file; MAX_FILES]), Format::Text)
            .unwrap()
            .len(),
        MAX_FILES
    );
}

#[test]
fn versions_keep_their_own_contract() {
    let mut registry = wormation_nodes::Registry::default();
    super::super::register(
        &mut registry,
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(async { no_database() }),
    );
    let old = registry.lookup("integration.smtp", None).unwrap();
    let new = registry.lookup("integration.smtp", Some(2)).unwrap();
    let fields = old.descriptor().config_schema["fields"].clone();
    assert_eq!(fields.as_array().unwrap().len(), 5);
    let stray = json!({"format":7,"html":"<p>"});
    assert!(old.check_config(&stray).is_ok());
    assert!(old.check_editor_config(&stray).unwrap_err().contains("v2"));
    assert!(old.check_editor_config(&base(json!({}))).is_ok());
    assert!(new.check_config(&stray).is_err());
    assert!(new.check_config(&json!({"format":"mjml"})).is_err());
    assert!(new.check_config(&json!({})).is_ok());
    assert!(
        new.check_editor_config(&json!({"format":"both","html":"x"}))
            .is_err()
    );
    assert!(
        new.check_editor_config(&json!({"format":"html","html":"x"}))
            .is_ok()
    );
}

async fn store(pool: &PgPool, run: Uuid, bytes: Vec<u8>) -> Uuid {
    binary::write(
        pool,
        DEFAULT_TENANT_ID,
        run,
        stream::iter([Ok(Bytes::from(bytes))]),
    )
    .await
    .unwrap()
    .id
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn attaches_stored_files_within_the_tenant(pool: PgPool) {
    let run = crate::imap::claim_run(&pool).await;
    // Bare LF, NUL and a leading dot must survive transport unchanged.
    let report = b"a\nb\r\n.\r\n\0\xff".to_vec();
    let logo = vec![0x89, b'P', b'N', b'G', 0, 1, 2];
    let report_id = store(&pool, run, report.clone()).await;
    let logo_id = store(&pool, run, logo.clone()).await;
    let config = base(json!({
        "format":"both","html":"<img src=\"cid:logo\">","attachments":"{{ $json.attachments }}",
    }));
    let item = json!({"name":"Zoë","attachments":[
        {"filename":"Übersicht.bin","contentType":"application/pdf","binary":{"id":report_id}},
        {"filename":"logo.png","contentType":"image/png","contentId":"logo","inline":true,"binary":{"id":logo_id}},
    ]});
    let (port, received) = sink().await;
    deliver(pool.clone(), port, &config, vec![item.clone()], false)
        .await
        .unwrap();
    let raw = received.lock().unwrap().remove(0).raw;
    let message = MessageParser::default().parse(&raw).unwrap();
    let kinds: Vec<_> = message
        .parts
        .iter()
        .map(|part| {
            let kind = part.content_type().unwrap();
            format!("{}/{}", kind.c_type, kind.subtype().unwrap())
        })
        .collect();
    assert_eq!(
        kinds,
        [
            "multipart/mixed",
            "multipart/alternative",
            "text/plain",
            "multipart/related",
            "text/html",
            "image/png",
            "application/pdf",
        ]
    );
    assert_eq!(message.parts[5].contents(), logo);
    assert_eq!(message.parts[5].content_id(), Some("logo"));
    assert_eq!(message.parts[6].contents(), report);
    assert_eq!(message.parts[6].attachment_name(), Some("Übersicht.bin"));

    let half = usize::try_from(MAX_FILE_BYTES / 2).unwrap();
    let large = store(&pool, run, vec![7; half]).await;
    let extra = store(&pool, run, vec![7]).await;
    let entry = |id: Uuid| json!({"binary":{"id":id}});
    let fits = json!({"attachments":[entry(large), entry(large)]});
    let over = json!({"attachments":[entry(large), entry(large), entry(extra)]});
    let missing = json!({"attachments":[entry(Uuid::new_v4())]});
    let (port, received) = sink().await;
    let (sent, errors) = deliver(pool.clone(), port, &config, vec![fits, over, missing], true)
        .await
        .unwrap();
    assert_eq!((sent.len(), errors.len()), (1, 2));
    assert_eq!(received.lock().unwrap().len(), 1);
    assert!(errors[0].error.contains("10 MiB"), "{}", errors[0].error);
    assert!(errors[1].error.contains("not found"));

    let file = |id| File {
        id,
        name: "a".into(),
        content_type: "text/plain".into(),
        content_id: None,
    };
    let foreign = load(vec![file(report_id)], &pool, Some(Uuid::new_v4())).await;
    let absent = load(vec![file(Uuid::new_v4())], &pool, Some(DEFAULT_TENANT_ID)).await;
    assert_eq!(foreign.err(), absent.err());
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn replies_to_and_forwards_a_fetched_message(pool: PgPool) {
    let fetched = crate::imap::stored_message(&pool).await;
    let id: Uuid = fetched["attachments"][0]["binary"]["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let original: Vec<Bytes> = binary::chunks(&pool, DEFAULT_TENANT_ID, id)
        .try_collect()
        .await
        .unwrap();
    let config = base(json!({
        "to":"{{ $json.headers.from[0].address }}","subject":"Re: {{ $json.headers.subject }}",
        "inReplyTo":"{{ $json.headers.messageId }}","attachments":"{{ $json.attachments }}",
    }));
    let (port, received) = sink().await;
    deliver(pool, port, &config, vec![fetched], false)
        .await
        .unwrap();
    let mail = received.lock().unwrap().remove(0);
    assert_eq!(mail.recipients, ["RCPT TO:<sender@example.test>"]);
    let message = MessageParser::default().parse(&mail.raw).unwrap();
    assert_eq!(message.subject(), Some("Re: Käse"));
    assert_eq!(message.in_reply_to().as_text(), Some("pilot@example.test"));
    let file = message.attachments().next().unwrap();
    assert_eq!(file.attachment_name(), Some("Käse.bin"));
    assert_eq!(file.contents(), original.concat());
}

#[test]
fn v1_message_bytes_are_unchanged() {
    let config = base(json!({"format":"html","html":"<p>","cc":"cc@example.invalid"}));
    let item = [json!({"name":"Zoë"})];
    let scope = Scope::bare("run", &Value::Null);
    let raw = super::super::message(&config, &scope.item(&item[0], &item, 0))
        .unwrap()
        .formatted();
    let raw = String::from_utf8(raw).unwrap();
    let (headers, body) = raw.split_once("\r\n\r\n").unwrap();
    let names: Vec<_> = headers
        .lines()
        .map(|line| line.split(':').next().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "From",
            "Subject",
            "To",
            "Content-Transfer-Encoding",
            "MIME-Version",
            "Date"
        ]
    );
    assert!(body.starts_with("Hello Zo"));
}
