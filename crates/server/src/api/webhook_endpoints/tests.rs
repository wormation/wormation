use std::{collections::BTreeMap, sync::Arc};

use axum::{Router, http::StatusCode, routing::any};
use hmac::{Hmac, KeyInit, Mac};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use wormation_auth::{Role, Scope};
use wormation_credentials::{Address, OpenKey, Reference};
use wormation_db::{
    DEFAULT_TENANT_ID as TENANT, PgPool, credentials, flows, triggers, users, webhook_verifiers,
};
use wormation_engine::FlowDefinition;

use super::*;
use crate::{
    github_webhooks::SigningKeys,
    webhooks::{legacy, tests as fixtures, webhook},
};

const SECRET: &str = "webhook-list-secret";
const GITHUB_KEY: &str = "github-signing-key-fixture";

fn caller(tenant: Uuid, role: Role) -> Principal {
    Principal {
        user_id: None,
        tenant_id: tenant,
        email: String::new(),
        display_name: String::new(),
        api_token: None,
        role,
        super_admin: false,
    }
}

async fn save(
    pool: &PgPool,
    tenant: Uuid,
    name: &str,
    node: Value,
    credential: Option<Uuid>,
) -> flows::FlowRow {
    let definition: FlowDefinition = serde_json::from_value(json!({"nodes": [node]})).unwrap();
    flows::save(
        pool,
        tenant,
        flows::Save {
            id: None,
            name,
            definition: &definition,
            enabled: true,
            settings: None,
            credentials: &credential
                .map(|id| Reference {
                    id,
                    allowed_types: wormation_triggers::WEBHOOK_CREDENTIAL_TYPES
                        .iter()
                        .map(|kind| (*kind).into())
                        .collect(),
                })
                .into_iter()
                .collect::<Vec<_>>(),
            registrations: &wormation_triggers::registrations(&definition).unwrap(),
        },
    )
    .await
    .unwrap()
    .unwrap()
}

fn hook(path: &str, credential: Option<Uuid>) -> Value {
    let mut config = json!({"path": path});
    if let Some(id) = credential {
        config["auth"] = json!("credential");
        config["credential"] = json!(id);
    }
    json!({"id": "web", "name": "Incoming", "type": "trigger.webhook", "config": config})
}

fn signing_keys(entries: Value) -> SigningKeys {
    let path = std::env::temp_dir().join(format!("wormation-keys-{}.json", Uuid::new_v4()));
    std::fs::write(&path, entries.to_string()).unwrap();
    let keys = SigningKeys::load(Some(&path));
    std::fs::remove_file(&path).unwrap();
    keys.unwrap()
}

async fn page(
    state: &AppState,
    principal: &Principal,
    input: pb::ListWebhookEndpointsRequest,
) -> pb::ListWebhookEndpointsResponse {
    list(state, principal, input).await.unwrap()
}

fn path_of(row: &pb::WebhookEndpoint) -> &str {
    row.url.rsplit('/').next().unwrap()
}

/// Every listed state must match what a request to the listed URL gets.
#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn listed_protection_matches_request_handling(pool: PgPool) {
    let owner = users::create(&pool, TENANT, "list@example.invalid", "List", "unused")
        .await
        .unwrap();
    let hash = wormation_auth::hash_password(SECRET).unwrap();
    let sealed = OpenKey::generate().public().id();
    let credential = async |name: &str, kind: &str, meta: BTreeMap<String, String>, hash| {
        let address = Address {
            tenant: TENANT,
            credential: Uuid::new_v4(),
        };
        credentials::create(
            &pool,
            credentials::Create {
                address,
                owner: owner.id,
                name,
                kind,
                key_id: &sealed,
                sealed_fields: &Default::default(),
                public_meta: &meta,
                inbound_verifier: hash,
            },
        )
        .await
        .unwrap();
        address
    };
    let bearer = credential("CRM key", "webhookBearer", [].into(), Some(&*hash)).await;
    let basic_meta = [("username".into(), "private-user".into())].into();
    let basic = credential("Basic key", "webhookBasic", basic_meta, Some(&*hash)).await;
    let header_meta = [("header".into(), "X-Private-Name".into())].into();
    let header = credential("Header key", "webhookHeader", header_meta, Some(&*hash)).await;
    let unusable = credential("No hash", "webhookBearer", [].into(), None).await;
    let deleted = credential("Deleted", "webhookBearer", [].into(), Some(&*hash)).await;

    save(&pool, TENANT, "Public", hook("open", None), None).await;
    let mut off = hook("disabled", None);
    off["disabled"] = json!(true);
    save(&pool, TENANT, "Disabled node", off, None).await;
    let mut restricted = hook("restricted", None);
    restricted["config"]["allowedIps"] = json!("198.51.100.0/24, 203.0.113.10");
    save(&pool, TENANT, "Restricted", restricted, None).await;
    let mut both = hook("both", Some(bearer.credential));
    both["config"]["allowedIps"] = json!(["127.0.0.1", "::1"]);
    save(&pool, TENANT, "Both", both, Some(bearer.credential)).await;
    for (path, address) in [
        ("bearer", bearer),
        ("basic", basic),
        ("header", header),
        ("unusable", unusable),
        ("deleted", deleted),
    ] {
        let id = Some(address.credential);
        save(&pool, TENANT, path, hook(path, id), id).await;
    }
    credentials::delete(&pool, deleted, true).await.unwrap();
    for path in ["signed", "unsigned"] {
        let node = json!({"id":"issues","type":"trigger.githubIssues","config":{
            "path":path,"repositories":["acme/shop"],"actions":["opened"]}});
        save(&pool, TENANT, path, node, None).await;
    }
    let old = json!({"id":"start","type":"trigger.start"});
    let old = save(&pool, TENANT, "Old caller", old, None).await;
    triggers::rotate_legacy_secret(&pool, TENANT, old.id, &Sha256::digest(SECRET))
        .await
        .unwrap();
    let (managed, reference) = fixtures::managed_webhook_flow(&pool).await;
    assert!(
        webhook_verifiers::record_failure(
            &pool,
            TENANT,
            managed,
            "webhookBearer",
            "token",
            reference,
            "secret manager is unavailable"
        )
        .await
        .unwrap()
    );
    let jobs = async || -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM credential_jobs")
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    let queued = jobs().await;

    let mut state = fixtures::state(&pool);
    state.github_signing_keys = Arc::new(signing_keys(
        json!([{"tenantId": TENANT, "path": "signed", "secret": GITHUB_KEY}]),
    ));
    let app = Router::new()
        .route("/hooks/{flow_id}", axum::routing::post(legacy))
        .route("/webhook/{tenant}/{*path}", any(webhook))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = app.into_make_service_with_connect_info::<std::net::SocketAddr>();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let editor = caller(TENANT, Role::Editor);
    let listed = page(&state, &editor, Default::default()).await;
    assert_eq!(jobs().await, queued, "listing must not check a secret");
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let body = json!({"action":"opened","repository":{"id":1,"full_name":"acme/shop"},"issue":{}})
        .to_string();
    let mut mac = Hmac::<Sha256>::new_from_slice(GITHUB_KEY.as_bytes()).unwrap();
    mac.update(body.as_bytes());
    let signature = format!("sha256={}", hex::encode(mac.finalize().into_bytes()));
    let send = |url: &str, secret: bool| {
        let mut request = client
            .post(format!("{base}{url}"))
            .header("content-type", "application/json")
            .header("x-github-event", "issues")
            .header("x-github-delivery", Uuid::new_v4().to_string())
            .body(body.clone());
        if secret {
            request = request
                .header("x-hub-signature-256", &signature)
                .header("X-Private-Name", SECRET);
            request = if url.ends_with("/basic") {
                request.basic_auth("private-user", Some(SECRET))
            } else {
                request.bearer_auth(SECRET)
            };
        }
        request.send()
    };
    let mut states = BTreeMap::new();
    for row in &listed.endpoints {
        let without = send(&row.url, false).await.unwrap().status();
        let with = send(&row.url, true).await.unwrap().status();
        let name = if row.node_id.is_empty() {
            "legacy"
        } else {
            path_of(row)
        };
        match row.protection() {
            pb::WebhookProtection::Open => {
                assert_eq!(
                    (without, with),
                    (StatusCode::ACCEPTED, StatusCode::ACCEPTED)
                );
            }
            pb::WebhookProtection::Protected if name == "restricted" => {
                assert_eq!(row.allowed_ips, ["198.51.100.0/24", "203.0.113.10"]);
                assert_eq!(
                    (without, with),
                    (StatusCode::FORBIDDEN, StatusCode::FORBIDDEN)
                );
            }
            pb::WebhookProtection::Protected if name == "managed" => {
                assert!(without.is_client_error());
                assert_eq!(with, StatusCode::SERVICE_UNAVAILABLE);
            }
            pb::WebhookProtection::Protected => {
                assert_eq!(without, StatusCode::UNAUTHORIZED, "{name}");
                assert_eq!(with, StatusCode::ACCEPTED, "{name}");
            }
            _ => assert!(!without.is_success() && !with.is_success(), "{name}"),
        }
        states.insert(name, (row.protection(), row.authentication(), row.reason()));
    }
    server.abort();
    use pb::{WebhookAuthentication as Auth, WebhookProtection::*, WebhookProtectionReason as Why};
    assert_eq!(
        states,
        [
            ("open", (Open, Auth::None, Why::Unspecified)),
            ("disabled", (Open, Auth::None, Why::Unspecified)),
            ("restricted", (Protected, Auth::None, Why::Unspecified)),
            ("both", (Protected, Auth::Bearer, Why::Unspecified)),
            ("bearer", (Protected, Auth::Bearer, Why::Unspecified)),
            ("basic", (Protected, Auth::Basic, Why::Unspecified)),
            ("header", (Protected, Auth::Header, Why::Unspecified)),
            ("managed", (Protected, Auth::Bearer, Why::SecretCheckFailed)),
            ("legacy", (Protected, Auth::Legacy, Why::Unspecified)),
            (
                "signed",
                (Protected, Auth::GithubSignature, Why::Unspecified)
            ),
            (
                "unsigned",
                (Unavailable, Auth::GithubSignature, Why::SigningKeyMissing)
            ),
            (
                "deleted",
                (Unavailable, Auth::Unspecified, Why::CredentialMissing)
            ),
            (
                "unusable",
                (Unavailable, Auth::Unspecified, Why::CredentialUnusable)
            ),
        ]
        .into()
    );
    assert_eq!(listed.open_count, 2);

    // Credential names follow the credential scope; secrets never appear.
    let text = format!("{listed:?}");
    assert!(text.contains("CRM key"));
    for secret in [SECRET, GITHUB_KEY, "private-user", "X-Private-Name", &hash] {
        assert!(!text.contains(secret));
    }
    assert!(!text.contains(&reference.to_string()));
    for role in [Role::Viewer, Role::Operator] {
        let limited = page(&state, &caller(TENANT, role), Default::default()).await;
        assert_eq!(limited.endpoints.len(), listed.endpoints.len());
        assert!(
            limited
                .endpoints
                .iter()
                .all(|row| row.credential_id.is_empty() && row.credential_name.is_empty())
        );
    }

    state.public_url = Some("https://hooks.example".parse().unwrap());
    let absolute = page(&state, &editor, Default::default()).await;
    assert!(
        absolute
            .endpoints
            .iter()
            .any(|row| row.url == "https://hooks.example/webhook/default/open")
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn webhook_list_is_scoped_filtered_and_follows_publication(pool: PgPool) {
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO tenants (slug, name) VALUES ('other', 'Other') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    save(&pool, other, "Foreign", hook("orders", None), None).await;
    let orders = save(&pool, TENANT, "Import orders", hook("orders", None), None).await;
    for index in 0..4 {
        let path = format!("batch-{index}");
        save(&pool, TENANT, "Batch", hook(&path, None), None).await;
    }
    let state = fixtures::state(&pool);
    let viewer = caller(TENANT, Role::Viewer);

    let mut paths = Vec::new();
    let mut cursor = String::new();
    loop {
        let input = pb::ListWebhookEndpointsRequest {
            cursor,
            limit: 2,
            ..Default::default()
        };
        let part = page(&state, &viewer, input).await;
        assert_eq!(part.open_count, 5);
        assert!(part.endpoints.iter().all(|row| row.flow_name != "Foreign"));
        paths.extend(part.endpoints.iter().map(|row| path_of(row).to_owned()));
        cursor = part.next_cursor;
        if cursor.is_empty() {
            break;
        }
    }
    assert_eq!(
        paths,
        ["batch-0", "batch-1", "batch-2", "batch-3", "orders"]
    );
    for (search, count) in [("ORDERS", 1), ("batch", 4), ("%", 0)] {
        let input = pb::ListWebhookEndpointsRequest {
            search: search.into(),
            ..Default::default()
        };
        assert_eq!(page(&state, &viewer, input).await.endpoints.len(), count);
    }
    let input = pb::ListWebhookEndpointsRequest {
        protection: pb::WebhookProtection::Protected as i32,
        ..Default::default()
    };
    let none = page(&state, &viewer, input).await;
    assert_eq!((none.endpoints.len(), none.open_count), (0, 5));
    let input = pb::ListWebhookEndpointsRequest {
        cursor: "broken".into(),
        ..Default::default()
    };
    assert_eq!(
        list(&state, &viewer, input).await.unwrap_err().code(),
        tonic::Code::InvalidArgument
    );
    let input = pb::ListWebhookEndpointsRequest {
        flow_id: orders.id.to_string(),
        ..Default::default()
    };
    let one = page(&state, &viewer, input.clone()).await.endpoints;
    assert_eq!(one[0].node_name, "Incoming");
    assert_eq!(one, for_flow(&state, &viewer, orders.id).await.unwrap());

    // Only publishing changes the live endpoint.
    let owner = users::create(&pool, TENANT, "draft@example.invalid", "Draft", "unused")
        .await
        .unwrap();
    let hash = wormation_auth::hash_password(SECRET).unwrap();
    let key = Address {
        tenant: TENANT,
        credential: Uuid::new_v4(),
    };
    credentials::create(
        &pool,
        credentials::Create {
            address: key,
            owner: owner.id,
            name: "Order key",
            kind: "webhookBearer",
            key_id: &OpenKey::generate().public().id(),
            sealed_fields: &Default::default(),
            public_meta: &Default::default(),
            inbound_verifier: Some(&hash),
        },
    )
    .await
    .unwrap();
    let definition: FlowDefinition =
        serde_json::from_value(json!({"nodes": [hook("orders", Some(key.credential))]})).unwrap();
    let references = [Reference {
        id: key.credential,
        allowed_types: vec!["webhookBearer".into()],
    }];
    let registrations = wormation_triggers::registrations(&definition).unwrap();
    let draft = flows::save(
        &pool,
        TENANT,
        flows::Save {
            id: Some(orders.id),
            name: &orders.name,
            definition: &definition,
            enabled: true,
            settings: None,
            credentials: &references,
            registrations: &registrations,
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(page(&state, &viewer, input.clone()).await.endpoints, one);
    wormation_db::versions::publish(
        &pool,
        TENANT,
        wormation_db::versions::Publish {
            flow: orders.id,
            draft_version: draft.draft_version,
            published_version: draft.published_version,
            actor: Some(owner.id),
            registrations: &registrations,
            credentials: &references,
            table_authority: Default::default(),
        },
    )
    .await
    .unwrap()
    .unwrap();
    let live = page(&state, &viewer, input.clone()).await;
    assert_eq!(live.open_count, 4);
    assert_eq!(
        live.endpoints[0].protection(),
        pb::WebhookProtection::Protected
    );

    // A token sees the credential only with its own scope.
    for (scopes, name) in [
        (vec![Scope::FlowsRead], ""),
        (vec![Scope::FlowsRead, Scope::CredentialsRead], "Order key"),
    ] {
        let mut token = caller(TENANT, Role::Editor);
        token.api_token = Some(wormation_auth::ApiToken {
            id: Uuid::new_v4(),
            scopes: scopes.into_iter().collect(),
        });
        let row = page(&state, &token, input.clone())
            .await
            .endpoints
            .remove(0);
        assert_eq!(row.credential_name, name);
        assert_eq!(row.credential_id.is_empty(), name.is_empty());
    }

    let current = flows::get(&pool, TENANT, orders.id).await.unwrap().unwrap();
    wormation_db::versions::set_active(&pool, &current, None, false, &[])
        .await
        .unwrap()
        .unwrap();
    assert!(page(&state, &viewer, input).await.endpoints.is_empty());

    let batch = pb::ListWebhookEndpointsRequest {
        search: "batch-0".into(),
        ..Default::default()
    };
    let flow = page(&state, &viewer, batch.clone()).await.endpoints[0]
        .flow_id
        .parse()
        .unwrap();
    assert!(
        wormation_db::workflow_archive::set_archived(&pool, TENANT, flow, Some(owner.id), true)
            .await
            .unwrap()
    );
    assert!(page(&state, &viewer, batch).await.endpoints.is_empty());
}
