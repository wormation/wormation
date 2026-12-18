use std::sync::atomic::{AtomicUsize, Ordering};

use axum::{
    Json, Router,
    extract::Path,
    http::HeaderMap,
    response::{IntoResponse, Redirect},
    routing::get,
};
use tokio::net::TcpListener;
use wormation_credentials::{CredentialResolver, ResolveError, SecretFields};
use wormation_db::Uuid;
use wormation_nodes::{RunInfo, execute_with_parameters};

use super::*;

const TOKEN: &str = "home-assistant-fixture-token";

struct TestCredential(String);

#[async_trait]
impl CredentialResolver for TestCredential {
    async fn resolve(&self, id: Uuid) -> Result<Resolved, ResolveError> {
        assert_eq!(id, Uuid::nil());
        Ok(Resolved {
            kind: "httpBearer".into(),
            public: [("origin".into(), self.0.clone())].into(),
            secrets: SecretFields::from_strings([("token".into(), TOKEN.into())].into()),
        })
    }
}

async fn run(
    node: &dyn Node,
    origin: &str,
    credential: &TestCredential,
    entity_ids: &[&str],
    collect_item_errors: bool,
) -> Result<NodeResult, NodeError> {
    let config = json!({"baseUrl":origin, "credential":Uuid::nil()});
    let items = entity_ids.iter().map(|id| json!({"entityId":id})).collect();
    execute_with_parameters(
        node,
        NodeContext {
            node_id: "get-state",
            config: &config,
            inputs: PortItems::from([(MAIN.into(), items)]),
            run: RunInfo {
                timezone: Default::default(),
                run_id: "fixture-run",
                tenant_id: None,
                manual: true,
                input: &Value::Null,
                variables: &Value::Null,
            },
            resumed: false,
            credentials: credential,
            collect_item_errors,
            cancellation: Default::default(),
            node_outputs: None,
            lineage: None,
            ai: None,
        },
    )
    .await
}

#[tokio::test]
async fn reads_entity_states_and_sends_the_token_only_to_the_allowed_origin() {
    let external_hits = Arc::new(AtomicUsize::new(0));
    let external = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let external_origin = format!("http://{}", external.local_addr().unwrap());
    let fallback = Router::new().fallback({
        let hits = external_hits.clone();
        move || {
            hits.fetch_add(1, Ordering::SeqCst);
            async { StatusCode::OK }
        }
    });
    let external = tokio::spawn(async move { axum::serve(external, fallback).await.unwrap() });

    let changed = "2026-03-01T10:00:00.001234+00:00";
    let updated = "2026-03-01T10:00:23.005678+00:00";
    let reported = "2026-03-01T10:00:24.009012+00:00";
    let allowed_hits = Arc::new(AtomicUsize::new(0));
    let app = Router::new().route(
        "/api/states/{id}",
        get({
            let hits = allowed_hits.clone();
            let redirect = format!("{external_origin}/outside");
            move |Path(id): Path<String>, headers: HeaderMap| {
                let redirect = redirect.clone();
                hits.fetch_add(1, Ordering::SeqCst);
                async move {
                    assert_eq!(headers["authorization"], format!("Bearer {TOKEN}"));
                    let (state, attributes) = match id.as_str() {
                        "sensor.temperature" => {
                            ("25.5", json!({"unit_of_measurement":"°C","echo":TOKEN}))
                        }
                        "binary_sensor.window" => ("on", json!({"device_class":"window"})),
                        "switch.offline" => {
                            ("unavailable", json!({"friendly_name":"Offline switch"}))
                        }
                        "sensor.pending" => ("unknown", json!({})),
                        "sensor.missing" => return StatusCode::NOT_FOUND.into_response(),
                        "sensor.redirect" => return Redirect::temporary(&redirect).into_response(),
                        _ => panic!("unexpected entity: {id}"),
                    };
                    let mut value = json!({
                        "entity_id":id, "state":state, "attributes":attributes,
                        "last_changed":changed, "last_updated":updated, "context":{"id":"fixture"}
                    });
                    if id == "sensor.temperature" {
                        value["last_reported"] = json!(reported);
                    }
                    Json(value).into_response()
                }
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let fixture = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let credential = TestCredential(origin.clone());
    let mut registry = Registry::with_builtins(&Default::default());
    register(&mut registry, &HttpOptions::default());
    let implementation = registry.get(KIND).unwrap();
    let node = implementation.as_ref();
    let batch = run(
        node,
        &origin,
        &credential,
        &[
            "sensor.temperature",
            "sensor.missing",
            "binary_sensor.window",
            "switch.offline",
            "sensor.pending",
            "sensor.window/../lights",
        ],
        true,
    )
    .await
    .unwrap();
    let NodeResult::OutputWithErrors { output, errors } = batch else {
        panic!("expected state outputs and item errors")
    };
    let states = &output[MAIN];
    assert_eq!(
        states[0],
        json!({"entity_id":"sensor.temperature","state":"25.5",
            "attributes":{"unit_of_measurement":"°C","echo":"[redacted]"},
            "last_changed":changed,"last_updated":updated,"last_reported":reported})
    );
    assert_eq!(states[1]["state"], "on");
    assert_eq!(states[1]["attributes"]["device_class"], "window");
    assert!(states[1].get("last_reported").is_none());
    assert_eq!(states[2]["state"], "unavailable");
    assert_eq!(states[3]["state"], "unknown");
    assert_eq!(states.len(), 4);
    assert_eq!(errors.len(), 2);
    assert!(errors[0].error.contains("sensor.missing was not found"));
    assert!(errors[1].error.contains(INVALID_ENTITY));
    assert_eq!(allowed_hits.load(Ordering::SeqCst), 5);

    let redirected = run(node, &origin, &credential, &["sensor.redirect"], false)
        .await
        .unwrap_err();
    assert!(redirected.to_string().contains("redirected the request"));
    let mismatch = run(
        node,
        &external_origin,
        &credential,
        &["sensor.temperature"],
        false,
    )
    .await
    .unwrap_err();
    assert!(mismatch.to_string().contains("exact origin"));
    let restricted = HomeAssistant(Client::new(&HttpOptions {
        deny_private_networks: true,
    }));
    let blocked = run(
        &restricted,
        &origin,
        &credential,
        &["sensor.temperature"],
        false,
    )
    .await
    .unwrap_err();
    assert!(
        blocked
            .to_string()
            .contains("blocked by the HTTP network policy")
    );
    assert_eq!(allowed_hits.load(Ordering::SeqCst), 6);
    assert_eq!(external_hits.load(Ordering::SeqCst), 0);
    fixture.abort();
    external.abort();
}
