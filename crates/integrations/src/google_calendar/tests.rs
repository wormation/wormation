use std::{collections::BTreeMap, sync::Mutex};

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, patch},
};
use tokio::net::TcpListener;
use wormation_credentials::{CredentialResolver, ResolveError, SecretFields};
use wormation_db::{DEFAULT_TENANT_ID, PgPool, Uuid, flows, queue, subflows};
use wormation_nodes::{RunInfo, execute_with_parameters};
use wormation_triggers::subflow::Target;

use super::*;

const TOKEN: &str = "calendar-fixture-token";
const CALENDAR: &str = "team@example.test";
const WINDOW_START: &str = "2026-03-28T00:00:00+01:00";
const WINDOW_END: &str = "2026-03-31T00:00:00+02:00";

fn all_day() -> Value {
    json!({"id":"allday","start":{"date":"2026-03-29"},"end":{"date":"2026-03-30"}})
}

fn timed() -> Value {
    json!({"id":"timed","start":{"dateTime":"2026-03-29T01:30:00+01:00","timeZone":"Europe/Berlin"},
        "end":{"dateTime":"2026-03-29T03:30:00+02:00","timeZone":"Europe/Berlin"}})
}

#[derive(Default)]
struct Requests {
    reads: Vec<String>,
    writes: Vec<(Method, String, Value)>,
}

async fn list(
    State(requests): State<Arc<Mutex<Requests>>>,
    Path(calendar): Path<String>,
    Query(query): Query<BTreeMap<String, String>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    assert_eq!(headers["authorization"], format!("Bearer {TOKEN}"));
    requests.lock().unwrap().reads.push(calendar.clone());
    if calendar == "denied" {
        return (StatusCode::FORBIDDEN, TOKEN).into_response();
    }
    assert_eq!(calendar, CALENDAR);
    assert_eq!(query["timeMin"], WINDOW_START);
    assert_eq!(query["timeMax"], WINDOW_END);
    assert_eq!(query["singleEvents"], "true");
    assert_eq!(query["orderBy"], "startTime");
    assert_eq!(query["maxResults"], "100");
    let response = match query.get("pageToken").map(String::as_str) {
        None => json!({"timeZone":"Europe/Berlin","items":[all_day()],"nextPageToken":"a+/="}),
        Some("a+/=") => json!({"items":[timed()]}),
        Some("repeat") => json!({"items":[],"nextPageToken":"repeat"}),
        token => panic!("unexpected page token: {token:?}"),
    };
    Json(response).into_response()
}

async fn create(
    State(requests): State<Arc<Mutex<Requests>>>,
    Path(calendar): Path<String>,
    headers: HeaderMap,
    Json(mut event): Json<Value>,
) -> Json<Value> {
    assert_eq!(headers["authorization"], format!("Bearer {TOKEN}"));
    requests
        .lock()
        .unwrap()
        .writes
        .push((Method::POST, calendar, event.clone()));
    event["id"] = json!("provider-id");
    Json(event)
}

async fn update(
    State(requests): State<Arc<Mutex<Requests>>>,
    Path((calendar, event_id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(event): Json<Value>,
) -> Json<Value> {
    assert_eq!(headers["authorization"], format!("Bearer {TOKEN}"));
    requests
        .lock()
        .unwrap()
        .writes
        .push((Method::PATCH, calendar, event.clone()));
    assert_eq!(event_id, "provider-id");
    Json(json!({"id":event_id,"summary":event["summary"],"location":"original location"}))
}

struct TestCredential(String);

#[async_trait]
impl CredentialResolver for TestCredential {
    async fn resolve(&self, id: Uuid) -> Result<Resolved, ResolveError> {
        assert!(
            id.is_nil(),
            "the workflow did not use its fixed OAuth credential"
        );
        Ok(Resolved {
            kind: AUTHORIZATION_CODE.into(),
            public: BTreeMap::from([("origin".into(), self.0.clone())]),
            secrets: SecretFields::from_strings(BTreeMap::from([(
                "accessToken".into(),
                TOKEN.into(),
            )])),
        })
    }
}

async fn execute(
    node: &dyn Node,
    cfg: &Value,
    items: Vec<Value>,
    credentials: &TestCredential,
) -> Result<Vec<Value>, NodeError> {
    let result = execute_with_parameters(
        node,
        NodeContext {
            node_id: "fixture",
            config: cfg,
            inputs: PortItems::from([(MAIN.into(), items)]),
            run: RunInfo {
                timezone: Default::default(),
                tenant_id: Some(DEFAULT_TENANT_ID),
                run_id: "calendar-fixture",
                manual: false,
                input: &Value::Null,
                variables: &Value::Null,
            },
            resumed: false,
            credentials,
            collect_item_errors: false,
            cancellation: Default::default(),
            node_outputs: None,
            lineage: None,
            ai: None,
        },
    )
    .await?;
    let NodeResult::Output(mut ports) = result else {
        panic!("expected output")
    };
    Ok(ports.remove(MAIN).unwrap())
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn calendar_pages_preserves_event_times_and_keeps_the_published_tool_read_only(pool: PgPool) {
    let requests = Arc::new(Mutex::new(Requests::default()));
    let api = Router::new()
        .route(
            "/calendar/v3/calendars/{calendar}/events",
            get(list).post(create),
        )
        .route(
            "/calendar/v3/calendars/{calendar}/events/{event}",
            patch(update),
        )
        .with_state(requests.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, api).await.unwrap() });
    let oauth = TestCredential(origin.clone());
    let node = GoogleCalendar {
        client: Client::new(&HttpOptions::default()),
        base: Url::parse(&format!("{origin}/calendar/v3/calendars")).unwrap(),
    };
    let read = json!({
        "operation":"list", "credential":Uuid::nil(), "calendarId":CALENDAR,
        "timeMin":"{{ $json.from }}", "timeMax":"{{ $json.to }}"
    });
    let input = json!({"from":WINDOW_START,"to":WINDOW_END});
    let mut page = read.clone();
    page["maxPages"] = json!(1);
    let results = execute(&node, &page, vec![input.clone()], &oauth)
        .await
        .unwrap();
    assert_eq!(
        results[0],
        json!({"events":[all_day()],"nextPageToken":"a+/=","timeZone":"Europe/Berlin"})
    );
    page["pageToken"] = results[0]["nextPageToken"].clone();
    assert_eq!(
        execute(&node, &page, vec![input.clone()], &oauth)
            .await
            .unwrap()[0]["events"],
        json!([timed()])
    );
    page["pageToken"] = json!("repeat");
    assert!(
        execute(&node, &page, vec![input.clone()], &oauth)
            .await
            .unwrap_err()
            .to_string()
            .contains("repeated page token")
    );
    page["calendarId"] = json!("denied");
    let error = execute(&node, &page, vec![input.clone()], &oauth)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("403") && !error.contains(TOKEN));

    let mut write = json!({"operation":"create","calendarId":CALENDAR,"credential":Uuid::nil(),
        "summary":"Saisonstart","start":"2026-03-29","end":"2026-03-30"});
    let created = execute(&node, &write, vec![Value::Null], &oauth)
        .await
        .unwrap();
    assert_eq!(created[0]["start"], all_day()["start"]);
    assert_eq!(created[0]["end"], all_day()["end"]);
    write["start"] = timed()["start"]["dateTime"].clone();
    write["end"] = timed()["end"]["dateTime"].clone();
    write["timeZone"] = timed()["start"]["timeZone"].clone();
    let created = execute(&node, &write, vec![Value::Null], &oauth)
        .await
        .unwrap();
    assert_eq!(created[0]["start"], timed()["start"]);
    assert_eq!(created[0]["end"], timed()["end"]);
    write["start"] = json!("2026-03-29T01:30:00+02:00");
    assert!(
        execute(&node, &write, vec![Value::Null], &oauth)
            .await
            .unwrap_err()
            .to_string()
            .contains("offsets must match")
    );
    let edit = json!({"operation":"update","calendarId":CALENDAR,"credential":Uuid::nil(),
        "eventId":"{{ $json.id }}","summary":"Updated"});
    let updated = execute(&node, &edit, created, &oauth).await.unwrap();
    assert_eq!(
        updated[0],
        json!({"id":"provider-id","summary":"Updated","location":"original location"})
    );
    assert_eq!(
        requests.lock().unwrap().writes.last().unwrap(),
        &(Method::PATCH, CALENDAR.into(), json!({"summary":"Updated"}))
    );
    let mut reschedule = edit.clone();
    reschedule["start"] = json!("2026-03-29");
    reschedule["end"] = json!("2026-03-30");
    execute(&node, &reschedule, updated, &oauth).await.unwrap();
    assert_eq!(
        requests.lock().unwrap().writes.last().unwrap().2["start"],
        json!({"date":"2026-03-29","dateTime":null,"timeZone":null})
    );

    // The durable sub-flow tool reads its published definition; argument names
    // resembling settings and a later draft cannot grant write access.
    let contract = json!({"type":"object","properties":{"from":{"type":"string"},"to":{"type":"string"}},
        "required":["from","to"]});
    let tenant = DEFAULT_TENANT_ID;
    let save_tool = async |id, config| {
        let definition = serde_json::from_value(json!({
            "nodes":[{"id":"start","type":"trigger.subflow","config":{"inputSchema":contract}},
                {"id":"calendar","type":KIND,"config":config}],
            "edges":[{"from":"start","to":"calendar"}]
        }))
        .unwrap();
        flows::save(
            &pool,
            tenant,
            flows::Save {
                id,
                name: "Calendar tool",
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
    let target = save_tool(None, read.clone()).await;
    assert_eq!(save_tool(Some(target), edit).await, target);
    let parent = flows::save(
        &pool,
        tenant,
        flows::Save {
            id: None,
            name: "Calendar caller",
            definition: &serde_json::from_value(json!({
                "nodes":[{"id":"start","type":"trigger.start"}],"edges":[]
            }))
            .unwrap(),
            enabled: true,
            settings: None,
            credentials: &[],
            registrations: &[],
        },
    )
    .await
    .unwrap()
    .unwrap();
    queue::enqueue(
        &pool,
        tenant,
        parent.id,
        queue::Start::new("fixture", queue::RunMode::Trigger),
        &json!({}),
        None,
    )
    .await
    .unwrap()
    .unwrap();
    let parent = queue::claim_next(&pool, "calendar-caller")
        .await
        .unwrap()
        .unwrap();
    let mut supplied = input;
    supplied["operation"] = json!("create");
    supplied["calendarId"] = json!("private-calendar@example.test");
    supplied["credential"] = json!(Uuid::new_v4());
    let children = subflows::dispatch(
        &pool,
        subflows::Call {
            claim: parent.claim(),
            tenant,
            node: "call",
            key: "call",
            attempt: 1,
            target: &Target::Flow(target),
            inputs: &[supplied],
            wait: false,
            deadline: None,
            byte_limit: 16 * 1024,
        },
    )
    .await
    .unwrap();
    let subflows::Dispatch::ChildIds(children) = children else {
        panic!("expected child")
    };
    let child = queue::claim_next(&pool, "calendar-tool")
        .await
        .unwrap()
        .unwrap();
    assert_eq!([child.id], children.as_slice());
    let cfg = &child.definition.0.node("calendar").unwrap().config;
    assert_eq!(cfg, &read);
    let results = execute(&node, cfg, vec![child.input.0], &oauth)
        .await
        .unwrap();
    assert_eq!(results[0]["events"], json!([all_day(), timed()]));
    assert_eq!(requests.lock().unwrap().writes.len(), 4);

    for (name, expression) in [
        ("operation", "{{ $json.operation }}"),
        ("calendarId", "{{ $json.calendarId }}"),
        ("credential", "{{ $json.credential }}"),
    ] {
        let mut cfg = read.clone();
        cfg["$expressions"] = json!({ (name): expression });
        let error = execute(
            &node,
            &cfg,
            vec![json!({"from":WINDOW_START,"to":WINDOW_END})],
            &oauth,
        )
        .await
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("does not accept a runtime expression")
        );
    }
    server.abort();
}
