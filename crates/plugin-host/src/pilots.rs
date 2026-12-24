//! Exercise real installed pilot components. Only the final HTTP transport
//! is replaced; the origin, grants, request and credential are host-generated.
use super::*;
use serde_json::json;
use std::sync::Mutex;
use wormation_credentials::{Address, CredentialResolver, ResolveError, SecretFields};
use wormation_db::{
    DEFAULT_TENANT_ID as TENANT, PgPool, Uuid, credentials, flows, plugins, queue, users,
};
use wormation_nodes::RunInfo;

const SPACE: &str = "ac7abb59-b1fd-4102-b549-78e5443610ac";
pub(super) const TOKEN: &str = "pilot-secret-sentinel";
#[derive(Default)]
struct Trace {
    mode: &'static str,
    reads: usize,
    writes: Vec<Value>,
}
static TRACE: Mutex<Option<Trace>> = Mutex::new(None);

pub(super) fn tls_client(url: &mut reqwest::Url) -> Option<reqwest::Client> {
    let address = std::env::var("WORMATION_PILOT_TLS").ok()?;
    if url.origin().ascii_serialization() != format!("https://{address}") {
        return None;
    }
    if std::env::var("WORMATION_PILOT_BIND").as_deref() == Ok("127.0.0.1") {
        url.set_host(Some("127.0.0.1")).unwrap();
    }
    let pem = std::fs::read(std::env::var_os("WORMATION_PILOT_CERT").unwrap()).unwrap();
    Some(
        reqwest::Client::builder()
            .tls_certs_only([reqwest::Certificate::from_pem(&pem).unwrap()])
            .timeout(std::time::Duration::from_secs(5))
            .no_proxy()
            .retry(reqwest::retry::never())
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap(),
    )
}

pub(super) static SCOPED: Mutex<Vec<Value>> = Mutex::new(Vec::new());
/// Tests that read `SCOPED` must not overlap.
pub(super) static SCOPED_TEST: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(super) async fn scoped_request(mut req: reqwest::Request) -> Result<reqwest::Response, String> {
    use http_body_util::BodyExt;
    let data = [0xff, 0x00, 0x81, 0xa7];
    let payload = match (req.method().as_str(), req.url().path()) {
        ("GET", "/api/admin/entries") => {
            assert_eq!(req.headers()["authorization"], format!("Bearer {TOKEN}"));
            assert_eq!(
                req.url().query(),
                Some("group_translations=true&query=Docker&page=1&page_size=25")
            );
            SCOPED.lock().unwrap().push(json!("entries"));
            br#"{"entries":[{"title":"Docker notes","entry_id":"00000000-0000-0000-0000-000000000001","locale":"en"}]}"#.to_vec()
        }
        ("GET", "/api/admin/shortlinks") => {
            assert_eq!(req.headers()["authorization"], format!("Bearer {TOKEN}"));
            SCOPED.lock().unwrap().push(json!("shortlinks"));
            br#"{"shortlinks":[{"slug":"notes","id":"00000000-0000-0000-0000-000000000006"}]}"#
                .to_vec()
        }
        ("GET", "/space/structures") => {
            assert_eq!(req.headers()["authorization"], format!("Bearer {TOKEN}"));
            SCOPED.lock().unwrap().push(json!("structures"));
            br#"{"structures":[{"title":"Book","id":"book","propertyDefinitions":[{"id":"author","name":"Author","type":"text"}]}]}"#.to_vec()
        }
        ("GET", "/file") => {
            SCOPED.lock().unwrap().push(json!("download"));
            data.to_vec()
        }
        // The GitLab plugin from its own project directory.
        ("GET", "/api/v4/projects/42/repository/files/docs%2Fa.bin/raw") => {
            assert_eq!(req.headers()["authorization"], format!("Bearer {TOKEN}"));
            SCOPED.lock().unwrap().push(json!("gitlab"));
            data.to_vec()
        }
        // The Google Sheets plugin with either kind of account.
        ("GET", "/v4/spreadsheets/book/values/A1") => {
            assert_eq!(req.headers()["authorization"], format!("Bearer {TOKEN}"));
            SCOPED.lock().unwrap().push(json!("sheets"));
            br#"{"values":[["ok"]]}"#.to_vec()
        }
        ("POST", "/file") => {
            assert!(
                req.headers()["content-type"]
                    .to_str()
                    .unwrap()
                    .starts_with("multipart/related;")
            );
            let body = req
                .body_mut()
                .take()
                .unwrap()
                .collect()
                .await
                .unwrap()
                .to_bytes();
            assert!(body.windows(data.len()).any(|bytes| bytes == data));
            SCOPED.lock().unwrap().push(json!("upload"));
            vec![]
        }
        // The Discord plugin from its own project directory.
        ("POST", "/api/v10/channels/123/messages") => {
            let auth = req.headers()["authorization"].to_str().unwrap().to_owned();
            let body: Value =
                serde_json::from_slice(req.body().unwrap().as_bytes().unwrap()).unwrap();
            SCOPED
                .lock()
                .unwrap()
                .push(json!({"auth":auth,"body":body}));
            br#"{"id":"900"}"#.to_vec()
        }
        ("POST", "/channels/123/messages") => {
            assert_eq!(req.headers()["authorization"], TOKEN);
            let body = serde_json::from_slice(req.body().unwrap().as_bytes().unwrap()).unwrap();
            SCOPED.lock().unwrap().push(body);
            TOKEN.as_bytes().to_vec()
        }
        // The protected and choices fixtures as linked projects.
        ("GET", "/api/v1/user") => {
            assert_eq!(req.headers()["authorization"], format!("token {TOKEN}"));
            SCOPED.lock().unwrap().push(json!("verify"));
            br#"{"id":7,"login":"fixture"}"#.to_vec()
        }
        ("GET", "/sub/api/v1/count") => {
            assert_eq!(req.headers()["authorization"], format!("token {TOKEN}"));
            SCOPED.lock().unwrap().push(json!("forge"));
            br#"[{"count":2}]"#.to_vec()
        }
        ("GET", "/sub/api/v1/repos/search") => {
            assert_eq!(req.headers()["authorization"], format!("token {TOKEN}"));
            SCOPED.lock().unwrap().push(json!("lookup"));
            br#"{"data":[{"full_name":"team/tools"}]}"#.to_vec()
        }
        _ => panic!("unexpected scoped request"),
    };
    Ok(::http::Response::new(payload).into())
}

pub(super) fn intercept(req: &reqwest::Request) -> Option<Result<reqwest::Response, String>> {
    let capacities = match req.url().host_str()? {
        "api.capacities.io" => true,
        "postiz.example" => false,
        _ => return None,
    };
    let mut trace = TRACE.lock().unwrap();
    let Some(t) = trace.as_mut() else {
        return Some(Err("no fixture".into()));
    };
    assert_eq!(req.url().scheme(), "https");
    if capacities {
        assert_eq!(req.headers()["authorization"], format!("Bearer {TOKEN}"));
        assert_eq!(req.headers()["x-capacities-api-version"], "1.0.0");
    } else {
        assert_eq!(req.headers()["authorization"], TOKEN);
        assert_eq!(req.url().port(), Some(9443));
    }
    let body = if req.method() == "GET" {
        t.reads += 1;
        if t.mode == "oversize" {
            vec![b'a'; 524289]
        } else if capacities {
            assert_eq!(req.url().path(), "/space");
            json!({"id":if t.mode=="wrong"{"bad"}else{SPACE}})
                .to_string()
                .into_bytes()
        } else {
            assert_eq!(req.url().path(), "/team/api/integrations");
            json!([{"id":"channel-a","identifier":"example","disabled":t.mode=="wrong"}])
                .to_string()
                .into_bytes()
        }
    } else {
        assert_eq!(req.method(), "POST");
        t.writes
            .push(serde_json::from_slice(req.body().unwrap().as_bytes().unwrap()).unwrap());
        if t.mode == "lost" {
            return Some(Err("interrupted".into()));
        }
        if capacities {
            assert_eq!(req.url().path(), "/blocks/daily-note/append");
            vec![0xff; 524289] // acknowledgement only
        } else {
            assert_eq!(req.url().path(), "/team/api/posts");
            json!([{"postId":"post-example","integration":"channel-a"}])
                .to_string()
                .into_bytes()
        }
    };
    Some(Ok(reqwest::Response::from(::http::Response::new(body))))
}

pub(super) struct Account {
    pub id: Uuid,
    pub kind: String,
    pub public: BTreeMap<String, String>,
    pub field: &'static str,
}
#[async_trait]
impl CredentialResolver for Account {
    async fn resolve(&self, id: Uuid) -> Result<Resolved, ResolveError> {
        assert_eq!(id, self.id);
        Ok(Resolved {
            kind: self.kind.clone(),
            public: self.public.clone(),
            secrets: SecretFields::from_strings(
                [
                    (self.field.into(), TOKEN.into()),
                    // Delegated accounts store the scope that was granted.
                    (
                        "grantedScope".into(),
                        self.public.get("scope").cloned().unwrap_or_default(),
                    ),
                ]
                .into(),
            ),
        })
    }

    async fn protected(&self, _binding: Uuid, id: Uuid) -> Result<Resolved, ResolveError> {
        self.resolve(id).await
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres and WORMATION_SCOPED_WASM"]
async fn installed_operations_use_the_claim_and_resume_once(pool: PgPool) {
    use wormation_db::approvals::{self, Decision, DecisionResult};
    use wormation_triggers::discord_approval::parse_button_id;
    let Some(path) = std::env::var_os("WORMATION_SCOPED_WASM") else {
        return;
    };
    let _serial = SCOPED_TEST.lock().await;
    let pool = wormation_db::pool_options(5)
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    for sql in [
        "SELECT activate_node_behavior_versions()",
        "SELECT activate_plugin_protocol_v3()",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    let email = "reviewer@example.test";
    let owner = users::create(&pool, TENANT, email, "Reviewer", "fixture")
        .await
        .unwrap()
        .id;
    assert!(
        approvals::discord_link(&pool, TENANT, "111", email, "222")
            .await
            .unwrap()
    );
    let catalog = tenant::Catalog::default();
    let manifest = toml::from_str(include_str!("../fixtures/scoped/manifest.toml")).unwrap();
    let package = installer::Package::prepare(&catalog, manifest, std::fs::read(path).unwrap())
        .await
        .unwrap();
    package.check_protocol(&pool).await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    let mut result = plugins::install(
        &mut tx,
        TENANT,
        package.upload(),
        &package.manifest_hash,
        None,
        None,
        package.provider(),
    )
    .await
    .unwrap();
    plugins::record_operations(&mut tx, TENANT, &mut result, package.operations())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let plugins::UploadResult::Installed(v) = result else {
        panic!()
    };
    assert_eq!(v.operation_requests.len(), 3);
    let upload_kind = v.kinds.iter().find(|k| k.contains("test.upload")).unwrap();
    assert_eq!(v.operation_requests[upload_kind].len(), 3);
    let recipe = v.credential_recipes.keys().next().unwrap();
    plugins::activate(
        &pool,
        TENANT,
        plugins::Activation {
            package: "scoped",
            version: &v.version,
            enabled: true,
            hosts: &v.requested_hosts,
            credential: false,
            approved_types: std::slice::from_ref(recipe),
        },
    )
    .await
    .unwrap()
    .unwrap();
    let account = Account {
        id: Uuid::new_v4(),
        kind: recipe.clone(),
        public: Default::default(),
        field: "key",
    };
    credentials::create(
        &pool,
        credentials::Create {
            address: Address {
                tenant: TENANT,
                credential: account.id,
            },
            owner,
            name: "Scoped",
            kind: recipe,
            key_id: "fixture",
            sealed_fields: &Default::default(),
            public_meta: &account.public,
            inbound_verifier: None,
        },
    )
    .await
    .unwrap();
    let definition=serde_json::from_value(json!({"nodes":[{"id":"start","type":"trigger.start"},{"id":"review","type":"core.approval"}],
        "edges":[{"from":"start","to":"review"}]})).unwrap();
    let flow = flows::save(
        &pool,
        TENANT,
        flows::Save {
            id: None,
            name: "Scoped",
            definition: &definition,
            enabled: true,
            settings: None,
            credentials: &[],
            registrations: &[],
        },
    )
    .await
    .unwrap()
    .unwrap();
    let run = queue::enqueue(
        &pool,
        TENANT,
        flow.id,
        queue::Start::new("start", queue::RunMode::Manual),
        &Value::Null,
        None,
    )
    .await
    .unwrap()
    .unwrap();
    let claim = queue::claim_next(&pool, "scoped")
        .await
        .unwrap()
        .unwrap()
        .claim();
    let registry = catalog
        .for_claim(claim)
        .registry(&pool, TENANT, &Registry::default(), None)
        .await
        .unwrap();
    let invoke = async |kind: &str, input: Value, config: Value| {
        let name = v.kinds.iter().find(|k| k.contains(kind)).unwrap();
        registry
            .get(name)
            .unwrap()
            .execute(NodeContext {
                node_id: "operation",
                config: &config,
                inputs: [("main".into(), vec![input])].into(),
                run: RunInfo {
                    timezone: Default::default(),
                    run_id: &run.to_string(),
                    tenant_id: Some(TENANT),
                    manual: true,
                    input: &Value::Null,
                    variables: &Value::Null,
                },
                resumed: false,
                credentials: &account,
                collect_item_errors: false,
                cancellation: Default::default(),
                node_outputs: None,
                lineage: None,
                ai: None,
            })
            .await
    };
    let notify = json!({"approvalNodeId":"review","channelId":"123","credential":account.id});
    assert!(
        invoke("test.notify", json!({}), notify.clone())
            .await
            .is_err()
    );
    assert!(invoke("test.download", json!({}), json!({})).await.is_err());
    assert!(SCOPED.lock().unwrap().is_empty());
    sqlx::query(
        "UPDATE plugin_versions SET operation_grants=operation_requests WHERE installation=$1",
    )
    .bind(v.installation)
    .execute(&pool)
    .await
    .unwrap();
    let NodeResult::Output(files) = invoke("test.download", json!({}), json!({})).await.unwrap()
    else {
        panic!()
    };
    let file = &files["main"][0];
    assert_eq!(file["binary"]["size"], 4);
    invoke("test.upload", file.clone(), json!({}))
        .await
        .unwrap();
    let grants = async |attempt, operation| {
        wormation_db::plugin_network::active_invocation(
            &pool,
            TENANT,
            v.installation,
            queue::Claim { attempt, ..claim },
            upload_kind,
            Some(operation),
        )
        .await
        .unwrap()
    };
    assert!(grants(claim.attempt, "binary-upload-raw").await);
    assert!(!grants(claim.attempt + 1, "binary-upload-raw").await);
    for grant in [
        "binary-upload",
        "binary-upload-raw",
        "binary-upload-form-data",
    ] {
        sqlx::query("UPDATE plugin_versions SET operation_grants=jsonb_set(operation_requests, ARRAY[$3::text], (operation_requests -> $3::text) - $4::text) WHERE tenant_id=$1 AND installation=$2")
            .bind(TENANT).bind(v.installation).bind(upload_kind).bind(grant).execute(&pool).await.unwrap();
        assert!(
            !grants(
                claim.attempt,
                if grant == "binary-upload" {
                    "binary-upload-raw"
                } else {
                    grant
                }
            )
            .await
        );
        assert!(
            invoke("test.upload", file.clone(), json!({"mode":"raw"}))
                .await
                .is_err()
        );
    }
    sqlx::query("UPDATE plugin_versions SET operation_grants=operation_requests WHERE tenant_id=$1 AND installation=$2")
        .bind(TENANT).bind(v.installation).execute(&pool).await.unwrap();
    let mut invalid = notify.clone();
    invalid["approvalNodeId"] = json!("start");
    assert!(invoke("test.notify", json!({}), invalid).await.is_err());
    let NodeResult::Output(reply) = invoke("test.notify", json!({}), notify).await.unwrap() else {
        panic!()
    };
    assert_eq!(reply["main"], [json!({"status":200})]);
    // The provider echoed the authorization value. Check the actual metrics
    // exposition and the package metadata returned to administrators.
    use http_body_util::BodyExt;
    let metrics = wormation_observability::metrics::render(&pool, None, true)
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes();
    let metrics = std::str::from_utf8(&metrics).unwrap();
    assert!(metrics.contains("wormation_plugin_work_total{"));
    let summary = package.summary().to_string();
    for surface in [metrics, &summary] {
        assert!(!surface.contains(TOKEN));
        assert!(!surface.contains(&account.id.to_string()));
    }
    let trace = std::mem::take(&mut *SCOPED.lock().unwrap());
    assert_eq!(trace.len(), 3);
    let (tenant, button, approve) =
        parse_button_id(trace[2]["actions"][0].as_str().unwrap()).unwrap();
    assert!(approve && tenant == TENANT);
    assert!(!metrics.contains(&button.to_string()));
    assert!(!summary.contains(&button.to_string()));
    assert_eq!(
        parse_button_id(trace[2]["actions"][1].as_str().unwrap()),
        Some((tenant, button, false))
    );
    let decide = |tenant, user| {
        approvals::decide_from_discord(&pool, tenant, "111", user, button, Decision::Approve)
    };
    assert_ne!(
        decide(TENANT, "222").await.unwrap(),
        DecisionResult::Recorded
    );
    assert_eq!(
        approvals::advance(
            &pool,
            TENANT,
            claim,
            "review",
            approvals::Request {
                approver_email: email,
                prompt: "Approve?",
                timeout_seconds: 90
            },
            None
        )
        .await
        .unwrap(),
        approvals::Advance::Parked
    );
    assert_ne!(
        decide(Uuid::new_v4(), "222").await.unwrap(),
        DecisionResult::Recorded
    );
    assert_ne!(
        decide(TENANT, "333").await.unwrap(),
        DecisionResult::Recorded
    );
    assert_eq!(
        decide(TENANT, "222").await.unwrap(),
        DecisionResult::Recorded
    );
    assert_ne!(
        decide(TENANT, "222").await.unwrap(),
        DecisionResult::Recorded
    );
    assert_eq!(
        queue::claim_next(&pool, "resume")
            .await
            .unwrap()
            .unwrap()
            .id,
        run
    );
    assert!(
        queue::claim_next(&pool, "duplicate")
            .await
            .unwrap()
            .is_none()
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres and WORMATION_PILOT_DIR with built plugin checkouts"]
async fn installed_pilot_requests(pool: PgPool) {
    let Some(root) = std::env::var_os("WORMATION_PILOT_DIR") else {
        return;
    };
    let pool = wormation_db::pool_options(5)
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    for sql in [
        "SELECT activate_node_behavior_versions()",
        "SELECT activate_plugin_protocol_v3()",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    let owner = users::create(&pool, TENANT, "pilot@example.invalid", "Pilot", "fixture")
        .await
        .unwrap()
        .id;
    let flow = flows::save(
        &pool,
        TENANT,
        flows::Save {
            id: None,
            name: "pilot",
            definition: &Default::default(),
            enabled: false,
            settings: None,
            credentials: &[],
            registrations: &[],
        },
    )
    .await
    .unwrap()
    .unwrap();
    let catalog = tenant::Catalog::default();
    for name in ["capacities", "postiz"] {
        let capacities = name == "capacities";
        let dir = Path::new(&root).join(format!("plugin-{name}"));
        let manifest =
            toml::from_str(&std::fs::read_to_string(dir.join("manifest.toml")).unwrap()).unwrap();
        let package = installer::Package::prepare(
            &catalog,
            manifest,
            std::fs::read(dir.join("plugin.wasm")).unwrap(),
        )
        .await
        .unwrap();
        package.check_protocol(&pool).await.unwrap();
        let plugins::UploadResult::Installed(v) = plugins::upload(&pool, TENANT, package.upload())
            .await
            .unwrap()
        else {
            panic!()
        };
        let kind = &v.kinds[0];
        let recipe = v.credential_recipes.keys().next().unwrap();
        let tls = std::env::var("WORMATION_PILOT_TLS")
            .ok()
            .filter(|_| !capacities);
        let host = if capacities {
            "api.capacities.io"
        } else {
            tls.as_deref().unwrap_or("postiz.example:9443")
        };
        let activate = async |grant: bool| {
            let types: Vec<_> = grant.then(|| recipe.clone()).into_iter().collect();
            plugins::activate(
                &pool,
                TENANT,
                plugins::Activation {
                    package: name,
                    version: &v.version,
                    enabled: true,
                    hosts: &[host.into()],
                    credential: false,
                    approved_types: &types,
                },
            )
            .await
            .unwrap()
            .unwrap();
        };
        activate(true).await;
        let account = Account {
            id: Uuid::new_v4(),
            kind: recipe.clone(),
            public: if capacities {
                Default::default()
            } else {
                [
                    ("origin".into(), format!("https://{host}")),
                    ("service_path".into(), "/team/api".into()),
                ]
                .into()
            },
            field: if capacities { "token" } else { "api_key" },
        };
        credentials::create(
            &pool,
            credentials::Create {
                address: Address {
                    tenant: TENANT,
                    credential: account.id,
                },
                owner,
                name,
                kind: recipe,
                key_id: "fixture",
                sealed_fields: &Default::default(),
                public_meta: &account.public,
                inbound_verifier: None,
            },
        )
        .await
        .unwrap();
        let mut cases = vec![
            (0, "ok"),
            (1, "ok"),
            (15, "ok"),
            (16, "ok"),
            (1, "wrong"),
            (1, "oversize"),
            (1, "lost"),
            (16, "mixed"),
            (16, "stop"),
            (1, "cancelled"),
            (1, "revoked"),
        ];
        if capacities {
            cases.splice(
                1..1,
                [(16, "input-limit"), (1024, "ok"), (1025, "batch-limit")],
            );
        } else {
            cases.splice(1..1, [(1, "equal"), (1, "past")]);
        }
        if tls.is_some() {
            cases = vec![
                (1, "denied"),
                (1, "ok"),
                (1, "lost"),
                (1, "redirect"),
                (1, "cancelled"),
                (1, "revoked"),
            ];
        }
        for (n, mode) in cases {
            if let Some(address) = &tls
                && mode == "ok"
            {
                use wormation_db::plugin_network::{self, Change, Rule};
                let ip = address
                    .parse::<std::net::SocketAddrV4>()
                    .unwrap()
                    .ip()
                    .to_owned();
                assert!(ip.is_private());
                let rule = Rule {
                    cidr: format!("{ip}/32"),
                    description: "TLS fixture".into(),
                    enabled: true,
                    revision: Uuid::new_v4(),
                };
                assert!(matches!(
                    plugin_network::change(&pool, TENANT, owner, None, Some(&rule))
                        .await
                        .unwrap(),
                    Change::Saved(_)
                ));
            }
            let run = queue::enqueue(
                &pool,
                TENANT,
                flow.id,
                queue::Start::new("manual", queue::RunMode::Manual),
                &json!({}),
                None,
            )
            .await
            .unwrap()
            .unwrap();
            let claim = queue::claim_next(&pool, "pilot")
                .await
                .unwrap()
                .unwrap()
                .claim();
            let registry = catalog
                .for_claim(claim)
                .registry(&pool, TENANT, &Registry::default(), None)
                .await
                .unwrap();
            if mode == "revoked" {
                activate(false).await
            }
            let node = registry.get(kind).unwrap();
            assert!(!node.allows_automatic_retry());
            let config = if capacities {
                json!({"credential":account.id,"spaceId":SPACE,"markdown":"{{ $json.note }}"})
            } else {
                json!({"credential":account.id,"accountId":"channel-a"})
            };
            let mut items: Vec<Value>=(0..n).map(|i|json!({
                "note":if matches!(mode,"mixed"|"stop") && i==1{String::new()}else{format!("note {i}")},
                "text":"Scheduled","scheduledAt":"2099-12-13T11:00:00+01:00"
            })).collect();
            if mode == "input-limit" {
                // Each window fits, but the second puts the entire invocation
                // over budget. Even the first preflight must not escape.
                for item in &mut items {
                    item["padding"] = Value::String("x".repeat(2 * 1024 * 1024));
                }
            }
            *TRACE.lock().unwrap() = Some(Trace {
                mode,
                ..Default::default()
            });
            let cancellation = tokio_util::sync::CancellationToken::new();
            if mode == "cancelled" {
                cancellation.cancel();
            }
            let scheduled = chrono::DateTime::parse_from_rfc3339("2099-12-13T10:00:00Z")
                .unwrap()
                .timestamp_millis();
            let now = match mode {
                "equal" => scheduled,
                "past" => scheduled + 1,
                _ => scheduled - 1,
            };
            let result = extended::TEST_CLOCK_MS
                .scope(
                    now,
                    node.execute(NodeContext {
                        node_id: "write",
                        config: &config,
                        inputs: [("main".into(), items)].into(),
                        run: RunInfo {
                            timezone: Default::default(),
                            run_id: &run.to_string(),
                            tenant_id: Some(TENANT),
                            manual: true,
                            input: &Value::Null,
                            variables: &Value::Null,
                        },
                        resumed: false,
                        credentials: &account,
                        collect_item_errors: mode == "mixed",
                        cancellation,
                        node_outputs: None,
                        lineage: None,
                        ai: None,
                    }),
                )
                .await;
            let trace = TRACE.lock().unwrap().take().unwrap();
            // The independent TLS server asserts its own request counts.
            let expected = if tls.is_some()
                || matches!(
                    mode,
                    "revoked" | "cancelled" | "equal" | "past" | "input-limit" | "batch-limit"
                )
                || (!capacities && n != 1)
            {
                (0, 0)
            } else if matches!(mode, "wrong" | "oversize") {
                (1, 0)
            } else if mode == "stop" {
                (1, 1)
            } else {
                (1, n - usize::from(mode == "mixed"))
            };
            let error = result.as_ref().err().map(ToString::to_string);
            if mode == "input-limit" {
                assert!(error.as_deref().unwrap().contains("32 MiB"));
            } else if mode == "batch-limit" {
                assert!(error.as_deref().unwrap().contains("1024"));
            }
            assert_eq!(
                (trace.reads, trace.writes.len()),
                expected,
                "{name} {n} {mode}: {error:?}"
            );
            assert_eq!(
                result.is_ok(),
                (capacities || n == 1) && matches!(mode, "ok" | "mixed"),
                "{name} {mode}: {error:?}"
            );
            if let Ok(NodeResult::Output(ports)) = &result {
                assert_eq!(ports["main"].len(), n);
                assert!(!json!(ports).to_string().contains(TOKEN));
                if !capacities {
                    assert_eq!(ports["main"][0]["scheduledAt"], "2099-12-13T10:00:00.000Z")
                }
            }
            if capacities && mode == "mixed" {
                assert!(matches!(result, Ok(NodeResult::OutputWithErrors { .. })));
                assert_eq!(trace.writes.last().unwrap()["markdown"], "note 15");
            }
            assert!(!error.unwrap_or_default().contains(TOKEN));
        }
    }
}
