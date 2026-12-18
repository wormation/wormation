use std::collections::BTreeMap;

use wormation_credentials::{CredentialResolver, ResolveError, SecretFields};
use wormation_nodes::{BuiltinOptions, RunInfo};

use super::*;

struct LiveCredential(String, String);

#[async_trait]
impl CredentialResolver for LiveCredential {
    async fn resolve(&self, id: Uuid) -> Result<Resolved, ResolveError> {
        if !id.is_nil() {
            return Err(ResolveError::NotFound);
        }
        Ok(Resolved {
            kind: "imap".into(),
            public: BTreeMap::from([
                ("host".into(), "127.0.0.1".into()),
                ("port".into(), self.0.clone()),
                ("username".into(), self.1.clone()),
            ]),
            secrets: SecretFields::from_strings(BTreeMap::from([(
                "password".into(),
                "wormation-fixture-password".into(),
            )])),
        })
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db); WORMATION_TEST_IMAPS_PORT enables the live mailbox"]
async fn live_mailbox_pilot_classifies_moves_and_saves_exactly_one_draft(pool: PgPool) {
    let Ok(port) = std::env::var("WORMATION_TEST_IMAPS_PORT") else {
        return;
    };
    let credentials = LiveCredential(port, format!("pilot-{}@example.test", Uuid::new_v4()));
    let auth = credentials.resolve(Uuid::nil()).await.unwrap();
    let mut session = connect(&auth).await.unwrap();
    session.create("PilotJunk").await.unwrap();
    session.create("PilotDrafts").await.unwrap();
    let (events, state) = crate::imap::read(&auth, "INBOX", &Value::Null)
        .await
        .unwrap();
    assert!(events.is_empty());
    session
        .append("INBOX", None, None, MIME.as_bytes())
        .await
        .unwrap();
    let (events, _) = crate::imap::read(&auth, "INBOX", &state).await.unwrap();
    assert_eq!(events.len(), 1);
    let input = events[0].input.clone();
    assert!(input.get("text").is_none() && input.get("binary").is_none());
    let uid = input["uid"].as_u64().unwrap() as u32;
    session.examine("INBOX").await.unwrap();
    assert!(session.uid_search("UNSEEN").await.unwrap().contains(&uid));

    let run = claim_run(&pool).await.to_string();
    let mut registry = Registry::with_builtins(&BuiltinOptions::default());
    register(&mut registry, pool.clone());
    let invoke = async |kind: &str, mut config: Value, input: Value, port: &str| {
        if config["credential"].is_null() {
            config["credential"] = json!(Uuid::nil());
        }
        let outcome = registry
            .get(kind)
            .unwrap()
            .execute(NodeContext {
                node_id: "mail",
                config: &config,
                inputs: PortItems::from([(MAIN.into(), vec![input])]),
                run: RunInfo {
                    timezone: Default::default(),
                    run_id: &run,
                    tenant_id: Some(DEFAULT_TENANT_ID),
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
            .await?;
        let NodeResult::Output(mut ports) = outcome else {
            panic!("expected mailbox items")
        };
        Ok::<_, NodeError>(ports.remove(port).unwrap().remove(0))
    };
    let execute = async |config, input| invoke("integration.imap", config, input, MAIN).await;
    let fetch = execute(json!({"includeRaw":true}), input.clone())
        .await
        .unwrap();
    assert_eq!(fetch["headers"]["subject"], "Käse");
    assert_eq!(fetch["binary"]["size"], MIME.len());
    assert_eq!(fetch["attachments"][0]["filename"], "Käse.bin");
    assert!(session.uid_search("UNSEEN").await.unwrap().contains(&uid));
    let mut stale = input.clone();
    stale["uidValidity"] = json!(input["uidValidity"].as_u64().unwrap() + 1);
    let denied = execute(json!({"operation":"move","destination":"PilotJunk"}), stale)
        .await
        .unwrap_err();
    assert!(denied.to_string().contains("UID validity changed"));
    assert!(
        execute(json!({"credential":Uuid::new_v4()}), input.clone())
            .await
            .is_err()
    );

    let classified = invoke(
        "core.if",
        json!({"conditions":{"conditions":[
            {"left":"{{ $json.headers.subject }}","operator":"equals","right":"Käse"}
        ]}}),
        fetch.clone(),
        "true",
    )
    .await
    .unwrap();
    let move_config = json!({"operation":"move","destination":"PilotJunk"});
    let moved = execute(move_config.clone(), classified).await.unwrap();
    assert_eq!(moved["status"], "moved");
    let retry = execute(move_config, input).await.unwrap();
    assert_eq!(retry["status"], "source_missing");
    session.examine("INBOX").await.unwrap();
    assert!(session.uid_search("ALL").await.unwrap().is_empty());
    session.examine("PilotJunk").await.unwrap();
    assert_eq!(session.uid_search("UNSEEN").await.unwrap().len(), 1);
    let draft = json!({
        "operation":"draft","draftsMailbox":"PilotDrafts",
        "idempotencyKey":"{{ $json.mailbox }}:{{ $json.uidValidity }}:{{ $json.uid }}",
        "from":"reader@example.test","to":"{{ $json.headers.from[0].address }}","subject":"Re: {{ $json.headers.subject }}",
        "text":"Danke!","html":"<p>Danke!</p>",
    });
    let (first, second) =
        tokio::join!(execute(draft.clone(), fetch.clone()), execute(draft, fetch));
    let (first, second) = (first.unwrap(), second.unwrap());
    let statuses = [
        first["status"].as_str().unwrap(),
        second["status"].as_str().unwrap(),
    ];
    assert!(statuses.contains(&"appended") && statuses.contains(&"already_present"));
    assert_eq!(first["messageId"], second["messageId"]);
    session.examine("PilotDrafts").await.unwrap();
    let uids = session.uid_search("ALL").await.unwrap();
    assert_eq!(uids.len(), 1);
    let mut draft = session
        .uid_fetch(
            uids.iter().next().unwrap().to_string(),
            "(FLAGS BODY.PEEK[])",
        )
        .await
        .unwrap();
    let draft = draft.try_next().await.unwrap().unwrap();
    assert!(
        draft
            .flags()
            .any(|flag| flag == async_imap::types::Flag::Draft)
    );
    let parsed = MessageParser::default()
        .parse(draft.body().unwrap())
        .unwrap();
    assert_eq!(parsed.subject(), Some("Re: Käse"));
    assert!(parsed.body_text(0).unwrap().contains("Danke!"));
    assert!(parsed.body_html(0).unwrap().contains("<p>Danke!</p>"));
    println!(
        "Verified read-only trigger and fetch, staged original and attachment, one move and one draft across retries on a live TLS mailbox."
    );
}
