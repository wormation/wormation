//! Plan 371: privileged operations and providers of development links, from the
//! project directory to the run. Only the final HTTP transport is replaced.
use super::*;
use crate::pilots::{Account, SCOPED, SCOPED_TEST};
use serde_json::json;
use wormation_credentials::Address;
use wormation_db::{
    DEFAULT_TENANT_ID as TENANT, PgPool, Uuid, binary, credentials, flows, plugins_dev, queue,
    queue::Claim, users,
};
use wormation_nodes::RunInfo;

const PROJECT: &str = r#"
id = "files"
version = "1.0.0"
protocol = "0.3.0"
kinds = ["test.download", "test.upload"]
hosts = ["scoped.example"]
[execution."test.download"]
automatic_retry = true
requires = ["binary-download"]
[execution."test.upload"]
automatic_retry = false
requires = ["binary-upload", "binary-upload-form-data", "binary-upload-raw"]
"#;
const DOWNLOAD: &str = "devlink.files.test.download";
const UPLOAD: &str = "devlink.files.test.upload";

async fn invoke(
    registry: &Registry,
    run: Uuid,
    kind: &str,
    config: Value,
    input: Value,
    account: &Account,
) -> Result<Value, String> {
    match execute(registry, run, kind, config, input, account).await? {
        NodeResult::Output(items) => Ok(items["main"][0].clone()),
        _ => Err("expected output".into()),
    }
}

async fn execute(
    registry: &Registry,
    run: Uuid,
    kind: &str,
    config: Value,
    input: Value,
    account: &Account,
) -> Result<NodeResult, String> {
    registry
        .get(kind)
        .unwrap()
        .execute(NodeContext {
            node_id: "file",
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
            credentials: account,
            collect_item_errors: false,
            cancellation: Default::default(),
            node_outputs: None,
            lineage: None,
            ai: None,
        })
        .await
        .map_err(|e| e.to_string())
}

async fn account(
    pool: &PgPool,
    recipe: &str,
    public: BTreeMap<String, String>,
    field: &'static str,
) -> Account {
    let account = Account {
        id: Uuid::new_v4(),
        kind: recipe.into(),
        public,
        field,
    };
    let email = format!("{}@example.test", account.id);
    let owner = users::create(pool, TENANT, &email, "Developer", "fixture")
        .await
        .unwrap()
        .id;
    credentials::create(
        pool,
        credentials::Create {
            address: Address {
                tenant: TENANT,
                credential: account.id,
            },
            owner,
            name: &email,
            kind: recipe,
            key_id: "fixture",
            sealed_fields: &Default::default(),
            public_meta: &account.public,
            inbound_verifier: None,
        },
    )
    .await
    .unwrap();
    account
}

fn requests() -> Vec<Value> {
    std::mem::take(&mut *SCOPED.lock().unwrap())
}

/// The session settings of current replicas, protocol 0.3.0 and links enabled.
async fn database(pool: &PgPool) -> PgPool {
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
    plugins_dev::configure(&pool, true).await.unwrap();
    pool
}

fn source(project: &std::path::Path, hosts: &[&str]) -> dev::Source {
    dev::Source {
        path: project.to_str().unwrap().into(),
        component: String::new(),
        hosts: hosts.iter().map(|h| h.to_string()).collect(),
        actor: None,
    }
}

async fn save(pool: &PgPool, kinds: &[&str]) -> Uuid {
    let mut nodes = vec![json!({"id":"start","type":"trigger.start"})];
    nodes.extend(kinds.iter().map(|kind| json!({"id":kind,"type":kind})));
    let definition = serde_json::from_value(json!({"nodes":nodes,"edges":[]})).unwrap();
    flows::save(
        pool,
        TENANT,
        flows::Save {
            id: None,
            name: "Files",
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
}

async fn enqueue(pool: &PgPool, flow: Uuid) -> Uuid {
    queue::enqueue(
        pool,
        TENANT,
        flow,
        queue::Start::new("start", queue::RunMode::Manual),
        &Value::Null,
        None,
    )
    .await
    .unwrap()
    .unwrap()
}

async fn start(catalog: &tenant::Catalog, pool: &PgPool, run: Uuid) -> (Claim, Registry) {
    let claim = queue::claim_next(pool, "files")
        .await
        .unwrap()
        .unwrap()
        .claim();
    assert_eq!(claim.id, run);
    let registry = catalog
        .for_claim(claim)
        .registry(pool, TENANT, &Registry::default(), None)
        .await
        .unwrap();
    (claim, registry)
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres and WORMATION_SCOPED_FILES_WASM"]
async fn linked_projects_transfer_files_within_the_linked_build(pool: PgPool) {
    let Some(component) = std::env::var_os("WORMATION_SCOPED_FILES_WASM") else {
        return;
    };
    let _serial = SCOPED_TEST.lock().await;
    let options = (*pool.connect_options()).clone();
    let pool = database(&pool).await;
    let project = std::env::temp_dir().join(format!("wormation-files-{}", Uuid::new_v4()));
    std::fs::create_dir(&project).unwrap();
    std::fs::copy(component, project.join("plugin.wasm")).unwrap();
    std::fs::write(project.join("manifest.toml"), PROJECT).unwrap();
    let catalog = tenant::Catalog::default();
    // Linking grants what the manifest declares, without a confirmation.
    dev::link(&catalog, &pool, TENANT, source(&project, &[]))
        .await
        .unwrap();

    let flow = save(&pool, &[DOWNLOAD, UPLOAD]).await;
    // The fixture nodes use no credential.
    let account = Account {
        id: Uuid::nil(),
        kind: String::new(),
        public: Default::default(),
        field: "",
    };
    let invoke = async |registry: &Registry, run: Uuid, kind: &str, input: Value| {
        invoke(registry, run, kind, json!({}), input, &account).await
    };
    requests();

    let run = enqueue(&pool, flow).await;
    // A replica that only knows plan 313 must not claim file transfers.
    {
        use sqlx::Connection;
        let mut old = sqlx::PgConnection::connect_with(&options).await.unwrap();
        for set in [
            "SET wormation.behavior_epoch = '1'",
            "SET wormation.plugin_protocol = '0.3.0'",
            "SET wormation.plugin_dev_builds = '1'",
        ] {
            sqlx::query(set).execute(&mut old).await.unwrap();
        }
        let error = sqlx::query("UPDATE runs SET status='running' WHERE tenant_id=$1 AND id=$2")
            .bind(TENANT)
            .bind(run)
            .execute(&mut old)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("upgraded Wormation worker"), "{error}");
    }
    let (claim, registry) = start(&catalog, &pool, run).await;
    let file = invoke(&registry, run, DOWNLOAD, json!({})).await.unwrap();
    assert_eq!(file["binary"]["size"], 4);
    let id = file["binary"]["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(binary::size(&pool, TENANT, id).await.unwrap(), Some(4));
    invoke(&registry, run, UPLOAD, file.clone()).await.unwrap();
    assert_eq!(requests(), ["download", "upload"]);

    // Only the approved operations of each kind, for the live claim.
    let link = plugins_dev::list(&pool, TENANT).await.unwrap().remove(0);
    let digest: [u8; 32] = link.digest.clone().try_into().unwrap();
    let check = async |claim: Claim, kind: &str, operation: &str| {
        plugins_dev::authority(
            &pool,
            TENANT,
            link.installation,
            (link.revision, &digest),
            claim,
            kind,
            Some(operation),
        )
        .await
        .unwrap()
    };
    use plugins_dev::Authority;
    for (kind, operation, expected) in [
        (DOWNLOAD, "binary-download", Authority::Active),
        (UPLOAD, transfer::FORM, Authority::Active),
        (UPLOAD, transfer::RAW, Authority::Active),
        (DOWNLOAD, "binary-upload", Authority::Denied),
        (UPLOAD, "binary-download", Authority::Denied),
        (DOWNLOAD, "approval", Authority::Denied),
    ] {
        assert_eq!(check(claim, kind, operation).await, expected, "{operation}");
    }
    let lost = Claim {
        attempt: claim.attempt + 1,
        ..claim
    };
    assert_eq!(
        check(lost, DOWNLOAD, "binary-download").await,
        Authority::Claim
    );

    // A rebuild while a file is staged discards it and stops the old run.
    let mut staged = transfer::Pending::default();
    let reference: Value = serde_json::from_str(
        &staged
            .download(
                &pool,
                TENANT,
                run,
                ::http::Response::new(vec![7]).into(),
                1,
                vec![],
            )
            .await
            .unwrap(),
    )
    .unwrap();
    let staged_id = reference["id"].as_str().unwrap().parse().unwrap();
    std::fs::write(
        project.join("manifest.toml"),
        PROJECT.replace("1.0.0", "1.0.1"),
    )
    .unwrap();
    dev::reload(&catalog, &pool, TENANT, "files").await.unwrap();
    let rebuilt = plugins_dev::list(&pool, TENANT).await.unwrap().remove(0);
    assert_ne!(rebuilt.revision, link.revision);
    let error = staged
        .finish(
            &NodeResult::Output([("main".into(), vec![json!({"binary":reference})])].into()),
            Some(transfer::Fence {
                tenant: TENANT,
                installation: link.installation,
                dev: Some((link.revision, digest)),
                claim,
                kind: DOWNLOAD,
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(error, wormation_nodes::DEV_BUILD_CHANGED);
    assert_eq!(binary::size(&pool, TENANT, staged_id).await.unwrap(), None);
    for (kind, input) in [(DOWNLOAD, json!({})), (UPLOAD, file)] {
        let error = invoke(&registry, run, kind, input).await.unwrap_err();
        assert!(
            error.contains(wormation_nodes::DEV_BUILD_CHANGED),
            "{error}"
        );
    }
    assert!(requests().is_empty());

    // The rebuilt project works in a new run.
    let run = enqueue(&pool, flow).await;
    let (_, registry) = start(&catalog, &pool, run).await;
    invoke(&registry, run, DOWNLOAD, json!({})).await.unwrap();
    assert_eq!(requests(), ["download"]);
    std::fs::remove_dir_all(project).unwrap();
}

/// The real project directory, as a developer links it.
#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres and WORMATION_PILOT_DIR with a built plugin-gitlab"]
async fn linked_gitlab_project_downloads_a_file(pool: PgPool) {
    let Some(project) = std::env::var_os("WORMATION_PILOT_DIR")
        .map(|dir| std::path::Path::new(&dir).join("plugin-gitlab"))
        .filter(|dir| dir.join("plugin.wasm").is_file())
    else {
        return;
    };
    let _serial = SCOPED_TEST.lock().await;
    let pool = database(&pool).await;
    let catalog = tenant::Catalog::default();
    let hosts = ["scoped.example"];
    dev::link(&catalog, &pool, TENANT, source(&project, &hosts))
        .await
        .unwrap();

    let versions = plugins_dev::runtime_versions(&pool, TENANT).await.unwrap();
    let recipe = versions[0].credential_recipes.keys().next().unwrap();
    let public = [("origin".to_owned(), "https://scoped.example".to_owned())].into();
    let account = account(&pool, recipe, public, "token").await;

    let kind = "devlink.gitlab.gitlab.download";
    let flow = save(&pool, &[kind, "devlink.gitlab.gitlab.api"]).await;
    let run = enqueue(&pool, flow).await;
    let (_, registry) = start(&catalog, &pool, run).await;
    assert!(registry.get("devlink.gitlab.gitlab.api").is_some());
    requests();
    let config = json!({"credential":account.id,"resource":"files","operation":"rawFile",
        "project":"42","filePath":"docs/a.bin"});
    let item = invoke(&registry, run, kind, config, json!({}), &account)
        .await
        .unwrap();
    assert_eq!(item["status"], 200);
    assert_eq!(item["binary"]["size"], 4);
    let id = item["binary"]["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(binary::size(&pool, TENANT, id).await.unwrap(), Some(4));
    assert_eq!(requests(), ["gitlab"]);
}

/// Approval buttons and a signed response belong to the run, so a linked
/// build can start both. A rebuild stops the waiting run.
#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres, WORMATION_PILOT_DIR and WORMATION_DISCORD_APPLICATION_ID"]
async fn linked_discord_project_asks_and_waits(pool: PgPool) {
    let Ok(application) = std::env::var("WORMATION_DISCORD_APPLICATION_ID") else {
        return;
    };
    let Some(origin) = std::env::var_os("WORMATION_PILOT_DIR")
        .map(|dir| std::path::Path::new(&dir).join("plugin-discord"))
        .filter(|dir| dir.join("plugin.wasm").is_file())
    else {
        return;
    };
    let _serial = SCOPED_TEST.lock().await;
    let pool = database(&pool).await;
    // A copy, because the test rebuilds the project.
    let project = std::env::temp_dir().join(format!("wormation-discord-{}", Uuid::new_v4()));
    std::fs::create_dir(&project).unwrap();
    for file in ["manifest.toml", "plugin.wasm"] {
        std::fs::copy(origin.join(file), project.join(file)).unwrap();
    }
    let catalog = tenant::Catalog::default();
    dev::link(&catalog, &pool, TENANT, source(&project, &[]))
        .await
        .unwrap();
    let versions = plugins_dev::runtime_versions(&pool, TENANT).await.unwrap();
    let recipe = |id: &str| {
        versions[0]
            .credential_recipes
            .keys()
            .find(|key| key.contains(&format!(".{id}:")))
            .unwrap()
            .clone()
    };
    let approver = account(&pool, &recipe("approval"), Default::default(), "value").await;
    let bot = account(&pool, &recipe("bot"), Default::default(), "token").await;

    let ask = "devlink.discord.discord.approval";
    let wait = "devlink.discord.discord.bot";
    let flow = save(&pool, &["core.approval", ask, wait]).await;
    let run = enqueue(&pool, flow).await;
    let level: i32 = sqlx::query_scalar(
        "SELECT (value->>'level')::integer FROM runs, jsonb_each(dev_builds) WHERE id=$1",
    )
    .bind(run)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(level, 3);
    let (_, registry) = start(&catalog, &pool, run).await;
    requests();
    let config = json!({"credential":approver.id,"approvalNodeId":"core.approval",
        "channelId":"123","message":"Release?"});
    invoke(&registry, run, ask, config, json!({}), &approver)
        .await
        .unwrap();
    let sent = requests();
    assert_eq!(sent.len(), 1);
    let button: Uuid =
        sqlx::query_scalar("SELECT id FROM discord_approval_buttons WHERE run_id=$1")
            .bind(run)
            .fetch_one(&pool)
            .await
            .unwrap();
    for approve in [true, false] {
        let id = wormation_triggers::discord_approval::button_id(TENANT, button, approve);
        assert!(sent[0]["body"].to_string().contains(&id));
    }

    let config = json!({"credential":bot.id,"resource":"message","operation":"wait",
        "channelId":"123","responderId":"4","content":"Answer?"});
    let ask_bot = async || execute(&registry, run, wait, config.clone(), json!({}), &bot).await;
    assert!(matches!(
        ask_bot().await.unwrap(),
        NodeResult::Suspend { .. }
    ));
    let sent = requests();
    assert_eq!(sent.len(), 1);
    assert!(sent[0]["auth"].as_str().unwrap().starts_with("Bot "));
    // Resuming before an answer never sends the prompt again.
    assert!(matches!(
        ask_bot().await.unwrap(),
        NodeResult::Suspend { .. }
    ));
    assert!(requests().is_empty());
    let reference: Uuid = sqlx::query_scalar("SELECT reference FROM discord_waits WHERE run_id=$1")
        .bind(run)
        .fetch_one(&pool)
        .await
        .unwrap();
    use wormation_db::discord_waits::{Interaction, interact};
    let answer = Interaction {
        application: &application,
        channel: "123",
        message: "900",
        user: "4",
        answer: Some(json!(true)),
    };
    assert!(interact(&pool, TENANT, reference, answer).await.unwrap());
    let NodeResult::Output(items) = ask_bot().await.unwrap() else {
        panic!("expected the answer")
    };
    assert_eq!(items["main"][0]["status"], "answered");

    let manifest = std::fs::read_to_string(project.join("manifest.toml")).unwrap();
    let rebuilt = manifest.replacen("version = \"", "version = \"9", 1);
    std::fs::write(project.join("manifest.toml"), rebuilt).unwrap();
    dev::reload(&catalog, &pool, TENANT, "discord")
        .await
        .unwrap();
    let error = ask_bot().await.err().unwrap();
    assert!(
        error.contains(wormation_nodes::DEV_BUILD_CHANGED),
        "{error}"
    );
    assert!(requests().is_empty());
    std::fs::remove_dir_all(project).unwrap();
}

async fn link(catalog: &tenant::Catalog, pool: &PgPool, project: &std::path::Path) -> dev::Preview {
    let preview = dev::preview(catalog, pool, TENANT, source(project, &[]))
        .await
        .unwrap();
    dev::link(catalog, pool, TENANT, source(project, &[]))
        .await
        .unwrap();
    preview
}

/// The unchanged Google projects: a data-only provider and its consumers
/// share accounts, and each consumer keeps its own reviewed access.
#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres and WORMATION_PILOT_DIR"]
async fn linked_google_projects_share_provider_accounts(pool: PgPool) {
    let Some(plugins) = std::env::var_os("WORMATION_PILOT_DIR")
        .map(std::path::PathBuf::from)
        .filter(|dir| dir.join("plugin-google-sheets/plugin.wasm").is_file())
    else {
        return;
    };
    let _serial = SCOPED_TEST.lock().await;
    let pool = database(&pool).await;
    let catalog = tenant::Catalog::default();
    let project = std::env::temp_dir().join(format!("wormation-sheets-{}", Uuid::new_v4()));
    std::fs::create_dir(&project).unwrap();
    for file in ["manifest.toml", "plugin.wasm"] {
        let from = plugins.join("plugin-google-sheets").join(file);
        std::fs::copy(from, project.join(file)).unwrap();
    }

    // Without provider.toml the project needs a linked provider.
    let missing = dev::preview(&catalog, &pool, TENANT, source(&project, &[]))
        .await
        .unwrap_err()
        .to_string();
    assert!(
        missing.contains("google@0.1.0") && missing.contains("provider.toml"),
        "{missing}"
    );

    let provider = link(&catalog, &pool, &plugins.join("credential-provider-google")).await;
    assert!(provider.kinds.is_empty());
    assert_eq!(provider.credentials.len(), 8);
    // A provider has no nodes or component, so it never waits for a compiler.
    assert!(
        plugins_dev::revisions(&pool, TENANT)
            .await
            .unwrap()
            .is_empty()
    );

    let sheets = link(&catalog, &pool, &project).await;
    let mut types = sheets
        .credentials
        .iter()
        .map(|c| &*c.id)
        .collect::<Vec<_>>();
    types.sort_unstable();
    assert_eq!(types, ["sheets", "sheets_read"]);
    // The other consumers bring their own provider.toml.
    for name in ["google-drive", "google-calendar", "gmail", "youtube"] {
        link(&catalog, &pool, &plugins.join(format!("plugin-{name}"))).await;
    }

    let versions = plugins_dev::runtime_versions(&pool, TENANT).await.unwrap();
    let version = |package: &str| versions.iter().find(|v| v.package == package).unwrap();
    let recipe = |package: &str, id: &str| {
        version(package)
            .credential_recipes
            .keys()
            .find(|key| key.starts_with(&format!("plugin:devlink.google.{id}:")))
            .cloned()
    };
    let read = recipe("google-sheets", "sheets_read").unwrap();
    assert_eq!(recipe("google", "sheets_read").as_ref(), Some(&read));
    assert!(recipe("google-drive", "sheets_read").is_none());
    let scope = "https://www.googleapis.com/auth/spreadsheets.readonly";
    let granted = [("scope".into(), scope.into())].into();
    let oauth = account(&pool, &read, granted, "accessToken").await;
    let origin = [("origin".into(), "https://sheets.googleapis.com".into())].into();
    let http = account(&pool, "httpBearer", origin, "token").await;
    let elsewhere = [("origin".into(), "https://elsewhere.example".into())].into();
    let other = account(&pool, "httpBearer", elsewhere, "token").await;

    let kind = "devlink.google-sheets.sheets.values";
    let flow = save(&pool, &[kind]).await;
    let run = enqueue(&pool, flow).await;
    let level: i32 = sqlx::query_scalar(
        "SELECT max((value->>'level')::integer) FROM runs, jsonb_each(dev_builds) WHERE id=$1",
    )
    .bind(run)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(level, 4);
    let (_, registry) = start(&catalog, &pool, run).await;
    let config = |id: Uuid| json!({"credential":id,"spreadsheet":"book","range":"A1"});
    requests();
    for account in [&oauth, &http] {
        let item = invoke(&registry, run, kind, config(account.id), json!({}), account)
            .await
            .unwrap();
        assert_eq!(item["values"][0][0], "ok");
    }
    assert_eq!(requests(), ["sheets", "sheets"]);
    // An HTTP credential must match the origin, and only the reviewed kind of
    // the reviewed link may use one.
    invoke(&registry, run, kind, config(other.id), json!({}), &other)
        .await
        .unwrap_err();
    assert!(requests().is_empty());
    let drive = version("google-drive");
    let denied = plugins_dev::for_request(
        &pool,
        TENANT,
        drive.installation,
        drive.dev_revision.unwrap(),
        Some(http.id),
        None,
        Some(&drive.kinds[0]),
    );
    assert!(denied.await.unwrap().is_none());

    // The reviewed consumer contains the contract and works without the
    // linked provider. A different contract never replaces it.
    assert!(plugins_dev::unlink(&pool, TENANT, "google").await.unwrap());
    invoke(&registry, run, kind, config(oauth.id), json!({}), &oauth)
        .await
        .unwrap();
    let contract =
        std::fs::read_to_string(plugins.join("credential-provider-google/manifest.toml")).unwrap();
    let changed = contract.replacen("\"accounts.google.com\", ", "", 1);
    assert_ne!(contract, changed);
    std::fs::write(project.join("provider.toml"), changed).unwrap();
    let error = dev::reload(&catalog, &pool, TENANT, "google-sheets")
        .await
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("but provider.toml is `google@0.1.0#"),
        "{error}"
    );
    invoke(&registry, run, kind, config(oauth.id), json!({}), &oauth)
        .await
        .unwrap();
    // The matching contract is the same build, so the run continues.
    std::fs::write(project.join("provider.toml"), contract).unwrap();
    dev::reload(&catalog, &pool, TENANT, "google-sheets")
        .await
        .unwrap();
    invoke(&registry, run, kind, config(oauth.id), json!({}), &oauth)
        .await
        .unwrap();

    assert_eq!(requests(), ["sheets"; 3]);

    // Without any link that approves the type, the account is unavailable.
    assert!(
        wormation_db::plugin_links::management_allowed(&pool, TENANT, oauth.id, &read)
            .await
            .unwrap()
    );
    plugins_dev::unlink(&pool, TENANT, "google-sheets")
        .await
        .unwrap();
    assert!(
        !wormation_db::plugin_links::management_allowed(&pool, TENANT, oauth.id, &read)
            .await
            .unwrap()
    );
    std::fs::remove_dir_all(project).unwrap();
}

/// Every built plugin and provider checkout passes the checks for linking.
#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres and WORMATION_PILOT_DIR"]
async fn all_plugin_checkouts_can_be_linked(pool: PgPool) {
    let Some(plugins) = std::env::var_os("WORMATION_PILOT_DIR") else {
        return;
    };
    let pool = database(&pool).await;
    let catalog = tenant::Catalog::default();
    let mut checked = 0;
    let mut failed = Vec::new();
    for entry in std::fs::read_dir(plugins).unwrap() {
        let project = entry.unwrap().path();
        let Ok(manifest) = std::fs::read_to_string(project.join("manifest.toml")) else {
            continue;
        };
        if !project.join("plugin.wasm").is_file()
            && !manifest.contains("credential_provider = true")
        {
            eprintln!("not built: {}", project.display());
            continue;
        }
        checked += 1;
        if let Err(error) = dev::preview(&catalog, &pool, TENANT, source(&project, &[])).await {
            failed.push(format!("{}: {error:#}", project.display()));
        }
    }
    eprintln!("checked {checked} projects");
    assert!(checked > 0 && failed.is_empty(), "{failed:#?}");
}

fn fixture(env: &str, name: &str) -> Option<std::path::PathBuf> {
    let component = std::env::var_os(env)?;
    let project = std::env::temp_dir().join(format!("wormation-{name}-{}", Uuid::new_v4()));
    std::fs::create_dir(&project).unwrap();
    std::fs::copy(component, project.join("plugin.wasm")).unwrap();
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join(name)
        .join("manifest.toml");
    std::fs::copy(manifest, project.join("manifest.toml")).unwrap();
    Some(project)
}

fn edit(project: &std::path::Path, from: &str, to: &str) {
    let path = project.join("manifest.toml");
    let manifest = std::fs::read_to_string(&path).unwrap();
    assert!(manifest.contains(from));
    std::fs::write(path, manifest.replacen(from, to, 1)).unwrap();
}

/// Bindings belong to the link and survive its rebuilds.
#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres and WORMATION_PROTECTED_WASM"]
async fn linked_project_uses_protected_bindings(pool: PgPool) {
    let Some(project) = fixture("WORMATION_PROTECTED_WASM", "protected") else {
        return;
    };
    let _serial = SCOPED_TEST.lock().await;
    let pool = database(&pool).await;
    let catalog = tenant::Catalog::default();
    dev::link(&catalog, &pool, TENANT, source(&project, &[]))
        .await
        .unwrap();
    let link = plugins_dev::list(&pool, TENANT).await.unwrap().remove(0);
    let public = [("baseUrl".to_owned(), "https://git.example".to_owned())].into();
    let account = account(&pool, "forgejoApi", public, "token").await;
    let actor: Uuid = sqlx::query_scalar("SELECT user_id FROM memberships WHERE tenant_id=$1")
        .bind(TENANT)
        .fetch_one(&pool)
        .await
        .unwrap();
    let kind = "devlink.protected.test.verify";
    let approve = async |kind: &str| {
        let review = protected::Review {
            installation: link.installation,
            kind: kind.into(),
            action: "verifyToken".into(),
            auth: account.id,
            source: None,
            target: serde_json::from_value(json!({"baseUrl":"https://git.example"})).unwrap(),
        };
        protected::approve(&pool, TENANT, actor, review).await
    };
    // A kind can only bind the operations that it declares.
    assert!(approve("devlink.protected.test.issue").await.is_err());
    let binding = approve(kind).await.unwrap();
    let config = json!({"credential":account.id,"binding":binding,"confirm":binding});
    let flow = save(&pool, &[kind]).await;
    requests();

    let run = enqueue(&pool, flow).await;
    let level: i32 = sqlx::query_scalar(
        "SELECT (value->>'level')::integer FROM runs, jsonb_each(dev_builds) WHERE id=$1",
    )
    .bind(run)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(level, 5);
    let (_, old) = start(&catalog, &pool, run).await;
    // A rebuild stops the running build before it sends anything.
    edit(&project, "version = \"1.0.0\"", "version = \"1.0.1\"");
    dev::reload(&catalog, &pool, TENANT, "protected")
        .await
        .unwrap();
    let error = execute(&old, run, kind, config.clone(), json!({}), &account)
        .await
        .err()
        .unwrap();
    assert!(
        error.contains(wormation_nodes::DEV_BUILD_CHANGED),
        "{error}"
    );
    assert!(requests().is_empty());

    // The new build uses the same binding.
    let run = enqueue(&pool, flow).await;
    let (_, registry) = start(&catalog, &pool, run).await;
    execute(&registry, run, kind, config, json!({}), &account)
        .await
        .unwrap();
    assert_eq!(requests(), ["verify"]);
    std::fs::remove_dir_all(project).unwrap();
}

/// Two development builds in separate directories. The build fixture swaps
/// the fixed API host for scoped.example so no external call can be made.
#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres and WORMATION_PICKER_PROJECTS"]
async fn declared_choices_on_linked_projects(pool: PgPool) {
    let Some(root) = std::env::var_os("WORMATION_PICKER_PROJECTS") else {
        return;
    };
    let _serial = SCOPED_TEST.lock().await;
    let pool = database(&pool).await;
    let catalog = tenant::Catalog::default();
    let worker = Uuid::new_v4();
    use wormation_db::{plugin_choices, workers};
    workers::heartbeat(&pool, worker, "picker", "test", None, "test", None)
        .await
        .unwrap();
    workers::report_capabilities(&pool, worker, &[workers::PLUGIN_CHOICES.into()])
        .await
        .unwrap();
    requests();
    for (folder, cases) in [
        (
            "site",
            [
                (
                    "entryId",
                    "Docker",
                    "Docker notes",
                    "00000000-0000-0000-0000-000000000001",
                ),
                (
                    "shortlinkId",
                    "",
                    "notes",
                    "00000000-0000-0000-0000-000000000006",
                ),
            ],
        ),
        (
            "space",
            [
                ("lookupStructure", "Book", "Book", "book"),
                ("propertyId", "", "Author", "author"),
            ],
        ),
    ] {
        let project = std::path::Path::new(&root).join(folder);
        dev::link(&catalog, &pool, TENANT, source(&project, &[]))
            .await
            .unwrap();
        let versions = plugins_dev::runtime_versions(&pool, TENANT).await.unwrap();
        let version = versions
            .iter()
            .find(|v| v.hosts_from_credentials == (folder == "site"))
            .unwrap();
        let kind = &version.kinds[0];
        let recipe = version.credential_recipes.keys().next().unwrap();
        let public = [("origin".to_owned(), "https://scoped.example".to_owned())].into();
        let account = account(&pool, recipe, public, "token").await;
        let flow = save(&pool, &[kind]).await;
        let user = sqlx::query_scalar("SELECT user_id FROM memberships WHERE tenant_id=$1")
            .bind(TENANT)
            .fetch_one(&pool)
            .await
            .unwrap();
        let caller = plugin_choices::Caller {
            tenant: TENANT,
            user,
            token: None,
        };
        let mut selected = String::new();
        for (field, search, label, expected) in cases {
            let mut request = lookups::Request {
                flow,
                kind: kind.clone(),
                field: field.into(),
                credential: Some(account.id),
                parents: Default::default(),
                search: search.into(),
                continuation: None,
            };
            if field == "propertyId" {
                request.parents.insert("lookupStructure".into(), selected);
            }
            let process = async {
                loop {
                    if let Some(job) = wormation_db::credential_jobs::claim(&pool).await.unwrap() {
                        return lookups::execute(&pool, &job, &account).await;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
            };
            let (page, done) = tokio::join!(
                lookups::lookup(&pool, caller, request),
                tokio::time::timeout(std::time::Duration::from_secs(8), process)
            );
            let page = page.unwrap();
            done.unwrap().unwrap();
            assert_eq!(page.choices[0].label, label);
            assert_eq!(page.choices[0].value, expected);
            selected = page.choices[0].value.clone();
        }
    }
    assert_eq!(
        requests(),
        ["entries", "shortlinks", "structures", "structures"]
    );
}

/// Forge accounts and field lookups, and access changes without a review.
#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres and WORMATION_CHOICES_WASM"]
async fn linked_project_uses_forge_accounts_and_lookups(pool: PgPool) {
    let Some(project) = fixture("WORMATION_CHOICES_WASM", "choices") else {
        return;
    };
    let _serial = SCOPED_TEST.lock().await;
    let pool = database(&pool).await;
    let catalog = tenant::Catalog::default();
    dev::link(&catalog, &pool, TENANT, source(&project, &[]))
        .await
        .unwrap();
    let public = [(
        "baseUrl".to_owned(),
        "https://choices.example/sub".to_owned(),
    )]
    .into();
    let account = account(&pool, "forgejoApi", public, "token").await;
    let kind = "devlink.choices.fixture.choices";
    let flow = save(&pool, &[kind]).await;
    requests();

    let run = enqueue(&pool, flow).await;
    let (_, registry) = start(&catalog, &pool, run).await;
    let config = json!({"credential":account.id,"resource":"issues","operation":"count",
        "repo":"team/tools","branch":"main"});
    let item = invoke(&registry, run, kind, config, json!({}), &account)
        .await
        .unwrap();
    assert_eq!(item["count"], 2);
    assert_eq!(requests(), ["forge"]);

    let user: Uuid = sqlx::query_scalar("SELECT user_id FROM memberships WHERE tenant_id=$1")
        .bind(TENANT)
        .fetch_one(&pool)
        .await
        .unwrap();
    let caller = wormation_db::plugin_choices::Caller {
        tenant: TENANT,
        user,
        token: None,
    };
    let request = || lookups::Request {
        flow,
        kind: kind.into(),
        field: "repo".into(),
        credential: Some(account.id),
        parents: Default::default(),
        search: "tools".into(),
        continuation: None,
    };
    let worker = async {
        loop {
            if let Some(job) = wormation_db::credential_jobs::claim(&pool).await.unwrap() {
                return lookups::execute(&pool, &job, &account).await;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    let (page, done) = tokio::join!(lookups::lookup(&pool, caller, request()), worker);
    done.unwrap();
    assert_eq!(page.unwrap().choices[0].value, "team/tools");
    assert_eq!(requests(), ["lookup"]);

    // A rebuild with other access is active at once.
    edit(&project, "\"projects.example\"", "\"added.example\"");
    dev::reload(&catalog, &pool, TENANT, "choices")
        .await
        .unwrap();
    let link = plugins_dev::list(&pool, TENANT).await.unwrap().remove(0);
    assert!(link.approved_hosts.contains(&"added.example".to_owned()));
    // Without the lookup host, the lookup is refused.
    edit(&project, "\"choices.example\", ", "");
    dev::reload(&catalog, &pool, TENANT, "choices")
        .await
        .unwrap();
    assert!(lookups::lookup(&pool, caller, request()).await.is_err());
    std::fs::remove_dir_all(project).unwrap();
}
