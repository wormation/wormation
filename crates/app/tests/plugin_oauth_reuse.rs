//! Plan 507: one saved OAuth account across releases with different routes.
use serde_json::{Value, json};
use wormation_app::plugin_credentials::{Change, Page, Preview, Review, apply, preview};
use wormation_credentials::{Address, PublicMeta};
use wormation_db::{
    DEFAULT_TENANT_ID, PgPool, Uuid,
    plugin_links::{self, Candidate, Compatibility},
    plugins::{self, Activation, Operations, Provider, Upload, UploadResult, Version},
    workers,
};

const HOSTS: [&str; 3] = [
    "accounts.google.com",
    "oauth2.googleapis.com",
    "www.googleapis.com",
];
const OLD: [&str; 3] = ["GET", "POST", "PATCH"];
const NEW: [&str; 4] = ["GET", "POST", "PATCH", "DELETE"];

struct Fixture {
    pool: PgPool,
    worker: Uuid,
}

fn definition(edit: &[&str]) -> Value {
    let routes: Vec<_> = edit
        .iter()
        .map(|method| json!({"method":method,"path":"/calendar/v3/calendars"}))
        .collect();
    json!({
        "id":"calendar","label":"Calendar","origin":"https://www.googleapis.com",
        "fields":[
            {"name":"access","label":"Access","secret":false,"default":"read","options":[
                {"value":"read","label":"Read only"},{"value":"edit","label":"Read and write"}]},
            {"name":"client_id","label":"Client ID","secret":false},
            {"name":"client_secret","label":"Client secret","secret":true}],
        "auth":{"kind":"oauth2_authorization_code","client_id":"client_id","client_secret":"client_secret",
            "authorization_url":"https://accounts.google.com/o/oauth2/v2/auth",
            "token_url":"https://oauth2.googleapis.com/token","offline":true,
            "permissions":[
                {"value":"read","scope":"events.readonly","routes":[routes[0]]},
                {"value":"edit","scope":"events","routes":routes}]}
    })
}

impl Fixture {
    async fn new(pool: PgPool) -> Self {
        let worker = Uuid::new_v4();
        workers::heartbeat(&pool, worker, "reuse", "test", None, "", None)
            .await
            .unwrap();
        let fixture = Self { pool, worker };
        fixture
            .capabilities(&[workers::PLUGIN_ROUTE_REUSE.into()])
            .await;
        fixture
    }

    async fn capabilities(&self, extra: &[String]) {
        let mut all = vec![
            workers::PLUGIN_REUSE.to_owned(),
            workers::PLUGIN_CREDENTIALS.into(),
            workers::OAUTH_PERMISSIONS.into(),
        ];
        all.extend_from_slice(extra);
        sqlx::query("UPDATE worker_registrations SET node_capabilities=$2 WHERE instance_id=$1")
            .bind(self.worker)
            .bind(all)
            .execute(&self.pool)
            .await
            .unwrap();
    }

    async fn install(&self, version: &str, definition: Value, signer: &str) -> Version {
        let recipe = serde_json::from_value(json!({
            "definition":definition,"bindings":[{"type":"calendar","kinds":["calendar.events"]}]
        }))
        .unwrap();
        let hosts = HOSTS.map(String::from);
        let mut tx = self.pool.begin().await.unwrap();
        let installed = plugins::install(
            &mut tx,
            DEFAULT_TENANT_ID,
            Upload {
                package: "calendar",
                version,
                digest: &[7; 32],
                kinds: &[format!("tenantpkg.calendar.events@{version}:fixture")],
                hosts: &hosts,
                tenant_hosts: false,
                hosts_from_credentials: false,
                credential: false,
                component: b"fixture",
                icon: "",
                icons: json!({}),
                recipes: [(format!("plugin:{version}"), recipe)].into(),
            },
            &[1; 32],
            None,
            Some(signer),
            Provider::Standalone,
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let UploadResult::Installed(version) = installed else {
            panic!("installation failed")
        };
        self.enable(&version.version, true).await;
        *version
    }

    async fn enable(&self, version: &str, enabled: bool) {
        plugins::activate(
            &self.pool,
            DEFAULT_TENANT_ID,
            Activation {
                package: "calendar",
                version,
                enabled,
                hosts: &HOSTS.map(String::from),
                credential: false,
                approved_types: &[format!("plugin:{version}")],
            },
        )
        .await
        .unwrap()
        .unwrap();
    }

    async fn account(&self, name: &str, public: Value) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO credentials (id,tenant_id,name,type,sealed_fields,key_id,public_meta,oauth_authorized_at)
             VALUES ($1,$2,$3,'plugin:0.2.0',$4,'test',$5,now())",
        )
        .bind(id)
        .bind(DEFAULT_TENANT_ID)
        .bind(name)
        .bind(json!({"client_secret":"sentinel-secret","accessToken":"sentinel-token"}))
        .bind(public)
        .execute(&self.pool)
        .await
        .unwrap();
        id
    }

    async fn preview(&self, version: &str) -> Page {
        let input = Preview {
            package: "calendar".into(),
            version: version.into(),
            after: None,
        };
        preview(&self.pool, DEFAULT_TENANT_ID, input).await.unwrap()
    }

    /// The same path as MCP: capabilities are approved already.
    async fn change(
        &self,
        page: &Page,
        account: Uuid,
        grant: bool,
        review: Option<&str>,
    ) -> Result<(), String> {
        self.review(page, account, grant, review, false).await
    }

    async fn move_to(
        &self,
        version: &str,
        account: Uuid,
        review: Option<&str>,
    ) -> Result<(), String> {
        let page = self.preview(version).await;
        self.review(&page, account, true, review, true).await
    }

    async fn home(&self, account: Uuid) -> (String, String) {
        sqlx::query_as("SELECT type,plugin_contract->>'version' FROM credentials WHERE id=$1")
            .bind(account)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    async fn review(
        &self,
        page: &Page,
        account: Uuid,
        grant: bool,
        review: Option<&str>,
        move_here: bool,
    ) -> Result<(), String> {
        let candidate = find(page, account);
        apply(
            &self.pool,
            DEFAULT_TENANT_ID,
            None,
            Review {
                installation: page.installation.to_string(),
                acknowledge_unsigned: false,
                changes: vec![Change {
                    id: account.to_string(),
                    target_type: candidate.target_type.clone(),
                    grant,
                    revision: candidate.revision.clone(),
                    route_review: review.map(Into::into),
                    move_here,
                }],
            },
            None,
        )
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
    }

    async fn allowed(&self, account: Uuid, version: &str) -> bool {
        plugin_links::allowed(
            &self.pool,
            DEFAULT_TENANT_ID,
            account,
            &format!("plugin:{version}"),
        )
        .await
        .unwrap()
    }

    async fn incompatible(&self, account: Uuid, access: &str, selected: &str) -> Option<String> {
        let public = PublicMeta::from([("access".into(), access.into())]);
        plugin_links::incompatible_edit(
            &mut self.pool.acquire().await.unwrap(),
            Address {
                tenant: DEFAULT_TENANT_ID,
                credential: account,
            },
            selected,
            &public,
        )
        .await
        .unwrap()
    }
}

fn find(page: &Page, account: Uuid) -> &Candidate {
    page.candidates.iter().find(|c| c.id == account).unwrap()
}

fn review_id(page: &Page, account: Uuid) -> String {
    find(page, account).routes.as_ref().unwrap().id.clone()
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn added_routes_need_an_exact_acknowledgement(pool: PgPool) {
    let f = Fixture::new(pool).await;
    f.install("0.2.0", definition(&OLD), "publisher").await;
    let read = f.account("Read", json!({"access":"read"})).await;
    let edit = f.account("Edit", json!({"access":"edit"})).await;
    let other = f.account("Other", json!({"access":"edit"})).await;
    let unknown = f.account("Unknown", json!({})).await;
    f.install("0.3.0", definition(&NEW), "publisher").await;

    let page = f.preview("0.3.0").await;
    let routes = find(&page, read).routes.as_ref().unwrap();
    assert_eq!(routes.routes.access_label, "Read only");
    assert!(routes.routes.added.is_empty() && routes.routes.removed.is_empty());
    let routes = find(&page, edit).routes.as_ref().unwrap();
    assert_eq!(find(&page, edit).compatibility, Compatibility::Routes);
    assert_eq!(
        json!(routes.routes.added),
        json!([{"method":"DELETE","path":"/calendar/v3/calendars"}])
    );
    let blocked = find(&page, unknown);
    assert_eq!(blocked.compatibility, Compatibility::Blocked);
    assert!(blocked.reason.contains("access level is missing"));
    assert!(blocked.routes.is_none());
    assert!(f.change(&page, unknown, true, None).await.is_err());
    assert!(!serde_json::to_string(&page).unwrap().contains("sentinel"));

    // Read access gains nothing. Older workers still block the new comparison.
    f.capabilities(&[]).await;
    let error = f.change(&page, read, true, None).await.unwrap_err();
    assert!(error.contains("upgrade all live workers"), "{error}");
    f.capabilities(&[workers::PLUGIN_ROUTE_REUSE.into()]).await;
    f.change(&page, read, true, None).await.unwrap();
    assert!(f.allowed(read, "0.3.0").await);

    let id = review_id(&page, edit);
    for review in [
        None,
        Some(""),
        Some("yes"),
        Some(review_id(&page, other).as_str()),
    ] {
        let error = f.change(&page, edit, true, review).await.unwrap_err();
        assert!(error.contains("HTTP access"), "{review:?}: {error}");
    }
    assert!(!f.allowed(edit, "0.3.0").await);
    f.change(&page, edit, true, Some(&id)).await.unwrap();
    assert!(f.allowed(edit, "0.3.0").await);
    assert!(f.allowed(edit, "0.2.0").await);
    assert!(
        !f.allowed(other, "0.3.0").await,
        "approval covers one account"
    );

    // Evidence is stored with the link and audited without secrets.
    let stored: Value = sqlx::query_scalar(
        "SELECT route_review FROM plugin_credential_links WHERE credential_id=$1",
    )
    .bind(edit)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(stored["id"], id.as_str());
    assert_eq!(stored["access"], "edit");
    assert_eq!(stored["source_version"], "0.2.0");
    assert_eq!(stored["added"][0]["method"], "DELETE");
    let audit: Value = sqlx::query_scalar(
        "SELECT jsonb_agg(to_jsonb(a)) FROM audit_events a WHERE a.action='plugin.credential.grant'",
    )
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert!(audit.to_string().contains(&id) && !audit.to_string().contains("sentinel"));

    // The link never outlives the access choice it was reviewed for.
    assert_eq!(f.incompatible(edit, "edit", "plugin:0.3.0").await, None);
    assert!(f.incompatible(edit, "read", "plugin:0.3.0").await.is_some());
    sqlx::query("UPDATE credentials SET public_meta='{\"access\":\"edit\"}' WHERE id=$1")
        .bind(read)
        .execute(&f.pool)
        .await
        .unwrap();
    assert!(!f.allowed(read, "0.3.0").await);

    // Revocation needs no acknowledgement and a later grant needs a new one.
    let linked = f.preview("0.3.0").await;
    f.change(&linked, edit, false, None).await.unwrap();
    assert!(!f.allowed(edit, "0.3.0").await);
    assert!(f.allowed(edit, "0.2.0").await);
    assert!(f.change(&page, edit, true, Some(&id)).await.is_err());
    let again = f.preview("0.3.0").await;
    assert_ne!(review_id(&again, edit), id);
    assert!(f.change(&again, edit, true, Some(&id)).await.is_err());
    // So does any edit between the review and the grant.
    sqlx::query("UPDATE credentials SET updated_at=clock_timestamp() WHERE id=$1")
        .bind(edit)
        .execute(&f.pool)
        .await
        .unwrap();
    assert!(
        f.change(&again, edit, true, Some(&review_id(&again, edit)))
            .await
            .is_err()
    );
    let fresh = f.preview("0.3.0").await;
    f.change(&fresh, edit, true, Some(&review_id(&fresh, edit)))
        .await
        .unwrap();

    // A different tenant sees neither the plugin nor the accounts.
    let foreign = Preview {
        package: "calendar".into(),
        version: "0.3.0".into(),
        after: None,
    };
    assert!(preview(&f.pool, Uuid::new_v4(), foreign).await.is_err());
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn protected_changes_and_reinstalls_stay_blocked(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let source = f.install("0.2.0", definition(&OLD), "publisher").await;
    let edit = f.account("Edit", json!({"access":"edit"})).await;

    // An identical contract needs no review and stores no evidence.
    f.install("0.2.1", definition(&OLD), "publisher").await;
    let exact = f.preview("0.2.1").await;
    assert_eq!(find(&exact, edit).compatibility, Compatibility::Exact);
    f.capabilities(&[]).await;
    f.change(&exact, edit, true, None).await.unwrap();
    f.capabilities(&[workers::PLUGIN_ROUTE_REUSE.into()]).await;
    let stored: Option<Value> = sqlx::query_scalar(
        "SELECT route_review FROM plugin_credential_links WHERE credential_id=$1",
    )
    .bind(edit)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(stored, None);

    let mut scope = definition(&NEW);
    scope["auth"]["permissions"][1]["scope"] = json!("events.all");
    f.install("0.4.0", scope, "publisher").await;
    f.install("0.5.0", definition(&NEW), "someone-else").await;
    for (version, reason) in [
        ("0.4.0", "OAuth scopes changed"),
        ("0.5.0", "signing identity"),
    ] {
        let page = f.preview(version).await;
        let candidate = find(&page, edit);
        assert!(candidate.reason.contains(reason), "{}", candidate.reason);
        assert!(candidate.routes.is_none());
        assert!(f.change(&page, edit, true, Some("accepted")).await.is_err());
    }

    // Narrower routes are shown as restrictions and need no acknowledgement.
    f.install("0.1.0", definition(&["GET"]), "publisher").await;
    let page = f.preview("0.1.0").await;
    let routes = find(&page, edit).routes.as_ref().unwrap();
    assert!(routes.routes.added.is_empty());
    assert_eq!(routes.routes.removed.len(), 2);
    f.change(&page, edit, true, None).await.unwrap();

    // The baseline is the original contract, whatever else is linked.
    f.install("0.3.0", definition(&NEW), "publisher").await;
    let page = f.preview("0.3.0").await;
    assert_eq!(
        find(&page, edit)
            .routes
            .as_ref()
            .unwrap()
            .routes
            .added
            .len(),
        1
    );
    let id = review_id(&page, edit);

    // Removal guidance points to the release and names the missing review.
    let (blocking, versions) = plugins::removal_credentials(
        &f.pool,
        DEFAULT_TENANT_ID,
        "calendar",
        "0.2.0",
        false,
        (source.installation, &source.digest),
        None,
    )
    .await
    .unwrap()
    .unwrap();
    let guidance = |version: &str| {
        let target = versions.iter().find(|v| v.version == version).unwrap();
        blocking[0].guidance(target)
    };
    assert!(guidance("0.3.0").unwrap().route_review);
    assert!(!guidance("0.1.0").unwrap().route_review);
    assert!(guidance("0.4.0").is_none());

    // A link without evidence is never treated as a reviewed expansion.
    f.change(&page, edit, true, Some(&id)).await.unwrap();
    assert_eq!(f.incompatible(edit, "edit", "plugin:0.3.0").await, None);
    let bare = "UPDATE plugin_credential_links SET route_review=$2 WHERE credential_id=$1 AND recipe='plugin:0.3.0'";
    let evidence: Value = sqlx::query_scalar(
        "SELECT route_review FROM plugin_credential_links WHERE credential_id=$1 AND recipe='plugin:0.3.0'",
    )
    .bind(edit)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    for (value, compatible) in [(None, false), (Some(evidence), true)] {
        sqlx::query(bare)
            .bind(edit)
            .bind(value)
            .execute(&f.pool)
            .await
            .unwrap();
        assert_eq!(
            f.incompatible(edit, "edit", "plugin:0.3.0").await.is_none(),
            compatible
        );
    }
    assert!(
        sqlx::query(bare)
            .bind(edit)
            .bind(json!({"access":"edit"}))
            .execute(&f.pool)
            .await
            .is_err(),
        "incomplete evidence cannot be stored"
    );

    // The account survives removal of its source, then a reinstall starts over.
    f.enable("0.2.0", false).await;
    assert!(
        plugins::delete(&f.pool, DEFAULT_TENANT_ID, "calendar", "0.2.0")
            .await
            .unwrap()
    );
    assert!(f.allowed(edit, "0.3.0").await);
    f.enable("0.3.0", false).await;
    assert!(!f.allowed(edit, "0.3.0").await);
    assert!(
        plugins::delete(&f.pool, DEFAULT_TENANT_ID, "calendar", "0.3.0")
            .await
            .unwrap()
    );
    f.install("0.3.0", definition(&NEW), "publisher").await;
    assert!(!f.allowed(edit, "0.3.0").await);
    assert!(f.change(&page, edit, true, Some(&id)).await.is_err());
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn a_rejected_review_rolls_back_the_activation(pool: PgPool) {
    let f = Fixture::new(pool).await;
    f.install("0.2.0", definition(&OLD), "publisher").await;
    let edit = f.account("Edit", json!({"access":"edit"})).await;
    f.install("0.3.0", definition(&NEW), "publisher").await;
    f.enable("0.3.0", false).await;
    let page = f.preview("0.3.0").await;
    let hosts = HOSTS.map(String::from);
    let types = ["plugin:0.3.0".to_owned()];
    for (review, accepted) in [(None, false), (Some(review_id(&page, edit)), true)] {
        let result = apply(
            &f.pool,
            DEFAULT_TENANT_ID,
            None,
            Review {
                installation: page.installation.to_string(),
                acknowledge_unsigned: false,
                changes: vec![Change {
                    id: edit.to_string(),
                    target_type: types[0].clone(),
                    grant: true,
                    revision: find(&page, edit).revision.clone(),
                    route_review: review,
                    move_here: false,
                }],
            },
            Some((
                Activation {
                    package: "calendar",
                    version: "0.3.0",
                    enabled: true,
                    hosts: &hosts,
                    credential: false,
                    approved_types: &types,
                },
                Operations::new(),
            )),
        )
        .await;
        assert_eq!(result.is_ok(), accepted);
        assert_eq!(f.allowed(edit, "0.3.0").await, accepted);
        let enabled = plugins::list(&f.pool, DEFAULT_TENANT_ID)
            .await
            .unwrap()
            .into_iter()
            .any(|v| v.version == "0.3.0" && v.enabled);
        assert_eq!(enabled, accepted);
    }
}

/// Plan 514: the account changes owner, everything else stays as it was.
#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn an_account_moves_between_linked_versions(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let old = f.install("0.2.0", definition(&OLD), "publisher").await;
    let edit = f.account("Edit", json!({"access":"edit"})).await;
    f.install("0.3.0", definition(&NEW), "publisher").await;
    let secrets = async || -> (Value, Value, Value) {
        sqlx::query_as(
            "SELECT sealed_fields,public_meta,to_jsonb(oauth_authorized_at) FROM credentials WHERE id=$1",
        )
        .bind(edit)
        .fetch_one(&f.pool)
        .await
        .unwrap()
    };
    let before = secrets().await;
    let home = |version: &str| (format!("plugin:{version}"), version.to_owned());

    // Without the link's own approval nothing moves and nothing is granted.
    let page = f.preview("0.3.0").await;
    let error = f.move_to("0.3.0", edit, None).await.unwrap_err();
    assert!(error.contains("additional HTTP access"), "{error}");
    assert!(
        f.review(&page, edit, false, None, true).await.is_err(),
        "a revocation cannot move"
    );
    assert_eq!(f.home(edit).await, home("0.2.0"));
    assert!(!f.allowed(edit, "0.3.0").await);

    // Granting and moving together is one decision.
    let id = review_id(&page, edit);
    f.move_to("0.3.0", edit, Some(&id)).await.unwrap();
    assert_eq!(f.home(edit).await, home("0.3.0"));
    assert_eq!(secrets().await, before);
    assert!(f.allowed(edit, "0.3.0").await && f.allowed(edit, "0.2.0").await);
    for version in ["0.2.0", "0.3.0"] {
        let recipe = format!("plugin:{version}");
        assert_eq!(f.incompatible(edit, "edit", &recipe).await, None);
    }
    assert!(
        f.review(&page, edit, true, Some(&id), true).await.is_err(),
        "the reviewed revision is used up"
    );
    let moved: Value = sqlx::query_scalar(
        "SELECT details FROM audit_events WHERE action='plugin.credential.move'",
    )
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(moved["from_version"], "0.2.0");
    assert_eq!(moved["version"], "0.3.0");
    assert!(!moved.to_string().contains("sentinel"));

    // The accepted routes are part of the baseline now.
    f.install("0.3.1", definition(&NEW), "publisher").await;
    let page = f.preview("0.3.1").await;
    assert_eq!(find(&page, edit).compatibility, Compatibility::Exact);
    f.change(&page, edit, true, None).await.unwrap();

    // Going back would leave 0.3.1 with access that nobody reviewed for it.
    let error = f.move_to("0.2.0", edit, None).await.unwrap_err();
    assert!(error.contains("calendar 0.3.1"), "{error}");
    assert_eq!(f.home(edit).await, home("0.3.0"));
    assert!(f.allowed(edit, "0.3.1").await && f.allowed(edit, "0.3.0").await);
    let page = f.preview("0.3.1").await;
    f.change(&page, edit, false, None).await.unwrap();
    f.move_to("0.2.0", edit, None).await.unwrap();
    assert_eq!(f.home(edit).await, home("0.2.0"));
    assert!(
        f.allowed(edit, "0.3.0").await,
        "flows on the previous version keep working"
    );
    assert_eq!(f.incompatible(edit, "edit", "plugin:0.3.0").await, None);
    let page = f.preview("0.3.1").await;
    assert_eq!(
        find(&page, edit)
            .routes
            .as_ref()
            .unwrap()
            .routes
            .added
            .len(),
        1,
        "later versions are compared with 0.2.0 again"
    );

    // A disabled version cannot take the account, even if it is linked.
    f.enable("0.3.0", false).await;
    assert!(f.move_to("0.3.0", edit, None).await.is_err());
    f.enable("0.3.0", true).await;
    f.move_to("0.3.0", edit, None).await.unwrap();

    // Removal no longer counts the account against the version it left.
    f.enable("0.2.0", false).await;
    let check = plugins::inspect_removal(
        &mut f.pool.acquire().await.unwrap(),
        DEFAULT_TENANT_ID,
        "calendar",
        "0.2.0",
        false,
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(check.installation, old.installation);
    assert!(!check.blocked());
    assert!(
        plugins::delete(&f.pool, DEFAULT_TENANT_ID, "calendar", "0.2.0")
            .await
            .unwrap()
    );
    assert!(f.allowed(edit, "0.3.0").await);
    assert_eq!(secrets().await, before);
}
