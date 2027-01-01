use super::{Outcome, execute, node, save_subflow_test};
use serde_json::{Value, json};
use sqlx::PgPool;
use wormation_app::{Error, flows, packages, runs};
use wormation_db::{DEFAULT_TENANT_ID as SOURCE, RunStatus, Uuid, queue, versions};
use wormation_engine::{Edge, FlowDefinition};
use wormation_nodes::{BuiltinOptions, Registry};
use wormation_triggers::package::Release;

const PACKAGE: &str = "acme/orders";
const ENTRY: &str = "validate-order";

fn bindings() -> packages::Bindings {
    packages::Bindings {
        skill_choices: Default::default(),
        environment: "default".into(),
        credentials: vec![],
    }
}

fn scope(name: &str, version: &str, digest: &str, entry: &str) -> Value {
    json!({ "target": { "release": { "package": name, "version": version, "digest": digest }, "entry": entry } })
}

fn caller(release: &Release) -> FlowDefinition {
    FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", Value::Null),
            node(
                "entry",
                "core.callPackageEntry",
                scope(&release.package, &release.version, &release.digest, ENTRY),
            ),
        ],
        edges: vec![Edge::new("start", "entry")],
    }
}

fn edit_field(value: &str) -> Value {
    json!({"assignments":[{"name":"valid","value":value}]})
}

async fn claim(pool: &PgPool) -> queue::ClaimedRun {
    queue::claim_next(pool, "package-test-worker")
        .await
        .unwrap()
        .unwrap()
}

async fn finish(pool: &PgPool, run: queue::ClaimedRun) {
    let claim = run.claim();
    assert_eq!(execute(pool, run).await, Outcome::Succeeded);
    queue::finish(pool, claim, RunStatus::Succeeded, None)
        .await
        .unwrap();
}

async fn new_tenant(pool: &PgPool) -> Uuid {
    sqlx::query_scalar("INSERT INTO tenants (slug, name) VALUES ('packages-test', 'Package receiver') RETURNING id")
        .fetch_one(pool).await.unwrap()
}

async fn author(pool: &PgPool, registry: &Registry) -> (packages::DraftState, Uuid) {
    let helper = save_subflow_test(
        pool,
        &FlowDefinition {
            nodes: vec![
                node("helper", "trigger.subflow", Value::Null),
                node("calculate", "core.set", edit_field("{{ true }}")),
            ],
            edges: vec![Edge::new("helper", "calculate")],
        },
    )
    .await;
    let public = save_subflow_test(pool, &FlowDefinition {
        nodes: vec![
            node("input", "trigger.subflow", json!({
                "inputSchema":{"type":"object", "properties":{"orderId":{"type":"integer"}}, "required":["orderId"]},
            })),
            node("result", "core.executeFlow", json!({"flowId":helper})),
            node("other", "core.set", edit_field("ignored terminal output")),
        ],
        edges: vec![Edge::new("input", "result"), Edge::new("result", "other")],
    }).await;
    let state = packages::save_draft(
        pool,
        SOURCE,
        PACKAGE,
        0,
        packages::Draft {
            title: "Orders".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let copied = packages::add_members(
        pool,
        registry,
        SOURCE,
        packages::AddMembers {
            table_access: Default::default(),
            package: PACKAGE,
            expected: state.revision,
            copy: &[public, helper],
            folder: &[],
            title: "",
            actor: None,
        },
    )
    .await
    .unwrap();
    let mut entry_member = Uuid::nil();
    let mut helper_id = Uuid::nil();
    let mut draft = copied.draft;
    draft.folders = [
        vec!["Public".into()],
        vec!["Internal".into()],
        vec!["Internal".into(), "Rules".into()],
        vec!["Empty".into()],
    ]
    .into();
    for member in copied.members {
        let flow = flows::get(pool, SOURCE, member.id).await.unwrap();
        if flow.definition.node("input").is_some() {
            entry_member = member.key;
            draft.placement.insert(member.key, vec!["Public".into()]);
        } else {
            helper_id = member.id;
            draft
                .placement
                .insert(member.key, vec!["Internal".into(), "Rules".into()]);
        }
    }
    assert!(!entry_member.is_nil() && !helper_id.is_nil());
    draft.entries.insert(ENTRY.into(), packages::Entry {
        title: "Validate order".into(), description: "Checks an order ID".into(), member: entry_member,
        trigger_node: "input".into(), result_node: "result".into(), result_port: "main".into(),
        output: serde_json::from_value(json!({"type":"object", "required":["valid"], "properties":{"valid":{"type":"boolean"}}})).unwrap(),
    });
    (
        packages::save_draft(pool, SOURCE, PACKAGE, copied.revision, draft)
            .await
            .unwrap(),
        helper_id,
    )
}

async fn publish(pool: &PgPool, registry: &Registry, version: &str) -> packages::Summary {
    let review = packages::review(pool, registry, SOURCE, PACKAGE, version)
        .await
        .unwrap();
    assert!(
        review.preview.problems.is_empty(),
        "{:?}",
        review.preview.problems
    );
    packages::publish(
        pool,
        registry,
        SOURCE,
        packages::Publish {
            table_access: Default::default(),
            package: PACKAGE,
            version,
            revision: &review.revision,
            bindings: bindings(),
            actor: None,
        },
    )
    .await
    .unwrap()
}

async fn set_helper(pool: &PgPool, registry: &Registry, helper: Uuid, value: &str) {
    let row = flows::get(pool, SOURCE, helper).await.unwrap();
    let mut definition = row.definition.0;
    definition.nodes[1].config = edit_field(value);
    flows::save_version(
        pool,
        registry,
        SOURCE,
        flows::Save {
            id: Some(helper),
            name: &row.name,
            enabled: false,
            definition: &definition,
            settings: None,
            expected_updated_at: None,
        },
        versions::Edit::default(),
    )
    .await
    .unwrap();
}

async fn execute_parent(
    pool: &PgPool,
    tenant: Uuid,
    release: &Release,
    input: Value,
    production: bool,
) -> Uuid {
    let definition = caller(release);
    let settings = wormation_db::retention::FlowSettings {
        data_policy: Some(wormation_db::retention::DataPolicy::Full),
        ..Default::default()
    };
    let flow = wormation_db::flows::save(
        pool,
        tenant,
        wormation_db::flows::Save {
            id: None,
            name: "Uses an order package",
            definition: &definition,
            enabled: production,
            settings: Some(&settings),
            credentials: &[],
            registrations: &[],
        },
    )
    .await
    .unwrap()
    .unwrap();
    let start = if production {
        queue::Start::new("webhook", queue::RunMode::Trigger)
    } else {
        queue::Start::new("manual", queue::RunMode::Manual)
    };
    queue::enqueue(pool, tenant, flow.id, start, &input, None)
        .await
        .unwrap()
        .unwrap()
}

async fn finish_nested(pool: &PgPool, parent: Uuid) -> Outcome {
    let outer = claim(pool).await;
    assert_eq!(outer.id, parent);
    assert_eq!(execute(pool, outer).await, Outcome::Suspended);
    resume_nested(pool, parent).await
}

async fn resume_nested(pool: &PgPool, parent: Uuid) -> Outcome {
    let child = claim(pool).await;
    assert_eq!(execute(pool, child).await, Outcome::Suspended);
    finish(pool, claim(pool).await).await;
    finish(pool, claim(pool).await).await;
    let outer = claim(pool).await;
    assert_eq!(outer.id, parent);
    let claim = outer.claim();
    let outcome = execute(pool, outer).await;
    let (status, error) = match &outcome {
        Outcome::Succeeded => (RunStatus::Succeeded, None),
        Outcome::Failed(error) => (RunStatus::Failed, Some(error.as_str())),
        _ => panic!("expected terminal caller, got {outcome:?}"),
    };
    queue::finish(pool, claim, status, error).await.unwrap();
    outcome
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn discard_preserves_deployments_and_other_tenants(pool: PgPool) {
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let (initial, helper) = author(&pool, &registry).await;
    let one = publish(&pool, &registry, "").await.release;
    let original = packages::export(&pool, SOURCE, PACKAGE, &one.version)
        .await
        .unwrap();
    let other = new_tenant(&pool).await;
    packages::install(&pool, &registry, other, &original, bindings(), None)
        .await
        .unwrap();
    let independent = packages::seed(&pool, &registry, other, PACKAGE, &one.version, None)
        .await
        .unwrap();
    let current = || packages::get_draft(&pool, SOURCE, PACKAGE);
    let base = current().await.unwrap();
    assert_ne!(base.discard_token, initial.discard_token);
    assert!(matches!(
        packages::discard_draft(&pool, other, PACKAGE, &base.discard_token).await,
        Err(Error::Conflict(_))
    ));
    set_helper(&pool, &registry, helper, "{{ false }}").await;
    assert!(matches!(
        packages::discard_draft(&pool, SOURCE, PACKAGE, &base.discard_token).await,
        Err(Error::Conflict(_))
    ));
    let target = || packages::Update {
        release: one.clone(),
        restore: 0,
        bindings: Some(bindings()),
    };
    let review = packages::review_update(&pool, &registry, SOURCE, target())
        .await
        .unwrap();
    packages::update(
        &pool,
        &registry,
        SOURCE,
        target(),
        &review.revision,
        Default::default(),
    )
    .await
    .unwrap();
    set_helper(&pool, &registry, helper, "{{ true }}").await;
    let two = publish(&pool, &registry, "").await.release;
    let second = packages::export(&pool, SOURCE, PACKAGE, &two.version)
        .await
        .unwrap();
    let state = current().await.unwrap();
    let discard = || packages::discard_draft(&pool, SOURCE, PACKAGE, &state.discard_token);
    // Simulate a protected reference. Even the unreferenced member and its
    // revision history must survive a failed delete.
    sqlx::query("CREATE TABLE protected_member (tenant_id uuid, id uuid, FOREIGN KEY (tenant_id,id) REFERENCES flows(tenant_id,id))")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO protected_member VALUES ($1,$2)")
        .bind(SOURCE)
        .bind(helper)
        .execute(&pool)
        .await
        .unwrap();
    assert!(discard().await.is_err());
    assert_eq!(current().await.unwrap().discard_token, state.discard_token);
    sqlx::query("DROP TABLE protected_member")
        .execute(&pool)
        .await
        .unwrap();
    assert!(discard().await.unwrap());
    for member in &state.members {
        assert!(matches!(
            flows::get(&pool, SOURCE, member.id).await,
            Err(Error::NotFound(_))
        ));
        assert!(
            !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM flow_versions WHERE tenant_id=$1 AND flow_id=$2)"
            )
            .bind(SOURCE)
            .bind(member.id)
            .fetch_one(&pool)
            .await
            .unwrap()
        );
    }
    let fresh = packages::seed(&pool, &registry, SOURCE, PACKAGE, &one.version, None)
        .await
        .unwrap();
    assert!(fresh.revision > state.revision);
    assert!(matches!(discard().await, Err(Error::Conflict(_))));
    assert!(matches!(
        packages::save_draft(&pool, SOURCE, PACKAGE, state.revision, state.draft).await,
        Err(Error::Conflict(_))
    ));
    let checked = packages::review_update(&pool, &registry, SOURCE, target())
        .await
        .unwrap();
    assert!(checked.base_matches && checked.unchanged);
    assert_eq!(
        packages::review(&pool, &registry, SOURCE, PACKAGE, "")
            .await
            .unwrap()
            .preview
            .summary
            .release
            .version,
        "3.0.0"
    );
    assert_eq!(
        packages::history(&pool, SOURCE, &one, 0)
            .await
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        packages::export(&pool, SOURCE, PACKAGE, &one.version)
            .await
            .unwrap(),
        original
    );
    assert_eq!(
        packages::export(&pool, SOURCE, PACKAGE, &two.version)
            .await
            .unwrap(),
        second
    );
    assert_eq!(
        packages::export(&pool, other, PACKAGE, &one.version)
            .await
            .unwrap(),
        original
    );
    assert_eq!(
        packages::get_draft(&pool, other, PACKAGE)
            .await
            .unwrap()
            .discard_token,
        independent.discard_token
    );
    for (pin, expected) in [(one, false), (two, true)] {
        let run = execute_parent(&pool, SOURCE, &pin, json!({"orderId": 15}), true).await;
        assert_eq!(finish_nested(&pool, run).await, Outcome::Succeeded);
        assert_eq!(
            queue::port_items(&pool, SOURCE, run, "entry", "main")
                .await
                .unwrap()[0]["valid"],
            expected
        );
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn discard_races_saved_member_publish_and_update(pool: PgPool) {
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let (_, helper) = author(&pool, &registry).await;
    let release = publish(&pool, &registry, "").await.release;
    let current = || packages::get_draft(&pool, SOURCE, PACKAGE);
    let target = || packages::Update {
        release: release.clone(),
        restore: 0,
        bindings: Some(bindings()),
    };
    let mut state = current().await.unwrap();
    let state_key = state.members.iter().find(|m| m.id == helper).unwrap().key;
    for operation in ["member", "update", "publish"] {
        let row = flows::get(
            &pool,
            SOURCE,
            state
                .members
                .iter()
                .find(|m| m.key == state_key)
                .unwrap()
                .id,
        )
        .await
        .unwrap();
        let mut graph = row.definition.0;
        graph.nodes[1].config = edit_field("{{ false }}");
        let mut manifest = state.draft.clone();
        manifest.description = operation.into();
        state = packages::save_draft(&pool, SOURCE, PACKAGE, state.revision, manifest)
            .await
            .unwrap();
        let review = packages::review(&pool, &registry, SOURCE, PACKAGE, "")
            .await
            .unwrap();
        let update = packages::review_update(&pool, &registry, SOURCE, target())
            .await
            .unwrap();
        let apply = || async {
            match operation {
                "member" => flows::save_version(
                    &pool,
                    &registry,
                    SOURCE,
                    flows::Save {
                        id: Some(row.id),
                        name: &row.name,
                        definition: &graph,
                        enabled: false,
                        settings: None,
                        expected_updated_at: None,
                    },
                    versions::Edit::default(),
                )
                .await
                .map(|_| ()),
                "update" => packages::update(
                    &pool,
                    &registry,
                    SOURCE,
                    target(),
                    &update.revision,
                    Default::default(),
                )
                .await
                .map(|_| ()),
                _ => packages::publish(
                    &pool,
                    &registry,
                    SOURCE,
                    packages::Publish {
                        package: PACKAGE,
                        version: "",
                        revision: &review.revision,
                        bindings: bindings(),
                        actor: None,
                        table_access: Default::default(),
                    },
                )
                .await
                .map(|_| ()),
            }
        };
        let (write, removed) = tokio::join!(
            apply(),
            packages::discard_draft(&pool, SOURCE, PACKAGE, &state.discard_token)
        );
        match (write, removed) {
            (Ok(()), Err(Error::Conflict(_))) => {
                let changed = current().await.unwrap();
                assert_ne!(changed.discard_token, state.discard_token);
                assert!(
                    packages::discard_draft(&pool, SOURCE, PACKAGE, &changed.discard_token)
                        .await
                        .unwrap()
                );
            }
            (Err(Error::NotFound(_)), Ok(true)) => (),
            _ => panic!("expected exactly one winner for {operation}"),
        }
        state = packages::seed(&pool, &registry, SOURCE, PACKAGE, &release.version, None)
            .await
            .unwrap();
        assert_eq!(state.members.len(), 2);
        assert!(apply().await.is_err());
        assert_eq!(current().await.unwrap().discard_token, state.discard_token);
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn update_keeps_dispatched_helpers_and_release_pins(pool: PgPool) {
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let (state, helper) = author(&pool, &registry).await;
    let release = publish(&pool, &registry, "").await.release;
    let original = packages::export(&pool, SOURCE, PACKAGE, &release.version)
        .await
        .unwrap();
    let request = |restore| packages::Update {
        release: release.clone(),
        restore,
        bindings: Some(bindings()),
    };
    let initial = packages::review_update(&pool, &registry, SOURCE, request(0))
        .await
        .unwrap();
    assert!(initial.unchanged && initial.base_matches);
    let old = execute_parent(&pool, SOURCE, &release, json!({"orderId":1}), true).await;
    let parent = claim(&pool).await;
    let flow = parent.flow_id;
    assert_eq!(execute(&pool, parent).await, Outcome::Suspended);
    // Lose the entry worker before it dispatches the private helper.
    let lost = claim(&pool).await;
    set_helper(&pool, &registry, helper, "{{ false }}").await;
    assert!(matches!(
        packages::update(
            &pool,
            &registry,
            SOURCE,
            request(0),
            &initial.revision,
            Default::default()
        )
        .await,
        Err(Error::Conflict(_))
    ));
    let review = packages::review_update(&pool, &registry, SOURCE, request(0))
        .await
        .unwrap();
    assert!(!review.unchanged && review.entry_changes.is_empty());
    let apply = || {
        packages::update(
            &pool,
            &registry,
            SOURCE,
            request(0),
            &review.revision,
            Default::default(),
        )
    };
    let (a, b) = tokio::join!(apply(), apply());
    assert_ne!(a.is_ok(), b.is_ok());
    assert_eq!(a.or(b).unwrap().number, 2);
    // Both the original artifact and the private snapshot must remain
    // inspectable by the native-node retirement inventory.
    let inventory = wormation_app::native_retirement::list(&pool, &registry, SOURCE, "")
        .await
        .unwrap();
    assert!(inventory.next_cursor.is_empty());
    assert!(!inventory.references.iter().any(|r| r.source == "package"));
    let reference = wormation_triggers::package::Reference {
        release: release.clone(),
        entry: ENTRY.into(),
    };
    let pinned =
        wormation_db::packages::resolve_call(&pool, SOURCE, &reference, Some((old, "entry")))
            .await
            .unwrap()
            .unwrap();
    assert_eq!(pinned.member, lost.flow_id);
    let live = wormation_db::packages::resolve(&pool, SOURCE, &reference)
        .await
        .unwrap()
        .unwrap();
    assert_ne!(pinned.member, live.member);
    sqlx::query(
        "UPDATE runs SET heartbeat_at=now()-interval '2 minutes' WHERE tenant_id=$1 AND id=$2",
    )
    .bind(SOURCE)
    .bind(lost.id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(queue::requeue_stale(&pool, 60, 10).await.unwrap(), 1);
    packages::install(&pool, &registry, SOURCE, &original, bindings(), None)
        .await
        .unwrap();
    let mut invalid = request(0);
    invalid.release.digest = "mismatched".into();
    assert!(
        packages::review_update(&pool, &registry, SOURCE, invalid)
            .await
            .is_err()
    );
    assert!(
        packages::review_update(&pool, &registry, new_tenant(&pool).await, request(0))
            .await
            .is_err()
    );
    assert_eq!(resume_nested(&pool, old).await, Outcome::Succeeded);
    let fresh = execute_parent(&pool, SOURCE, &release, json!({"orderId":2}), true).await;
    assert_eq!(finish_nested(&pool, fresh).await, Outcome::Succeeded);
    let runs = packages::review_dependencies(&pool, SOURCE, &release, "completed", 0)
        .await
        .unwrap();
    assert_eq!(runs.counts["callers"], 2);
    assert_eq!(runs.counts["completed"], 4);
    assert!(runs.items.iter().any(|r| r.parent_run_id == Some(fresh)
        && r.deployment_number == Some(2)
        && r.entry.as_deref() == Some(ENTRY)));
    // Test this node reuses the old input, but dispatches a new package call.
    let retest = runs::start(
        &pool,
        &registry,
        SOURCE,
        runs::Start {
            flow,
            draft: Some(&caller(&release)),
            historical: Some(runs::HistoricalSource {
                run: old,
                node: "entry",
                mode: runs::HistoricalMode::TestNode,
            }),
            trace_detail: false,
            trigger_node: None,
            target_node: None,
            stop_before_target: false,
            pinned_input: false,
            reuse_run: None,
            breakpoint_nodes: &[],
            settings: None,
            input: &Value::Null,
        },
    )
    .await
    .unwrap();
    assert_eq!(finish_nested(&pool, retest).await, Outcome::Succeeded);
    for (id, valid) in [(old, true), (fresh, false), (retest, false)] {
        let (children, _) = wormation_db::runs::children(&pool, SOURCE, id, "entry", 1, 0)
            .await
            .unwrap();
        let expected = format!("{PACKAGE}@1.0.0 · Deployment {}", if valid { 1 } else { 2 });
        assert_eq!(
            children[0].package_deployment.as_deref(),
            Some(expected.as_str())
        );
        assert_eq!(
            queue::port_items(&pool, SOURCE, id, "entry", "main")
                .await
                .unwrap()[0]["valid"],
            valid
        );
    }
    assert_eq!(
        packages::export(&pool, SOURCE, PACKAGE, &release.version)
            .await
            .unwrap(),
        original
    );
    assert_eq!(
        packages::catalog(&pool, SOURCE, "", 0).await.unwrap().len(),
        1
    );
    let restore = packages::review_update(&pool, &registry, SOURCE, request(1))
        .await
        .unwrap();
    let result = packages::update(
        &pool,
        &registry,
        SOURCE,
        request(1),
        &restore.revision,
        Default::default(),
    )
    .await
    .unwrap();
    assert_eq!(result.digest, release.digest);
    assert_eq!(
        packages::history(&pool, SOURCE, &release, 0)
            .await
            .unwrap()
            .len(),
        3
    );
    let before_publish = packages::review_update(&pool, &registry, SOURCE, request(0))
        .await
        .unwrap();
    assert!(!before_publish.base_matches);
    assert_eq!(publish(&pool, &registry, "").await.release.version, "2.0.0");
    assert!(matches!(
        packages::update(
            &pool,
            &registry,
            SOURCE,
            request(0),
            &before_publish.revision,
            Default::default()
        )
        .await,
        Err(Error::Conflict(_))
    ));
    let mut draft = state.draft;
    draft
        .entries
        .insert("added".into(), draft.entries[ENTRY].clone());
    packages::save_draft(&pool, SOURCE, PACKAGE, state.revision, draft)
        .await
        .unwrap();
    let blocked = packages::review_update(&pool, &registry, SOURCE, request(0))
        .await
        .unwrap();
    assert_eq!(blocked.entry_changes, ["Added added"]);
    assert!(
        packages::update(
            &pool,
            &registry,
            SOURCE,
            request(0),
            &blocked.revision,
            Default::default()
        )
        .await
        .is_err()
    );
    assert_eq!(publish(&pool, &registry, "").await.release.version, "3.0.0");
    let (visible, hidden) = packages::release_page(&pool, SOURCE, "", PACKAGE, 0, true, "")
        .await
        .unwrap();
    assert_eq!(hidden, 1);
    assert_eq!(visible.len(), 2);
    assert_eq!(visible[1].release, release);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn trigger_only_optional_input_requires_a_new_package_release(pool: PgPool) {
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let (state, _) = author(&pool, &registry).await;
    let release = publish(&pool, &registry, "").await.release;
    let public = state
        .members
        .iter()
        .find(|m| m.key == state.draft.entries[ENTRY].member)
        .unwrap();
    let mut row = flows::get(&pool, SOURCE, public.id).await.unwrap();
    row.definition
        .0
        .nodes
        .iter_mut()
        .find(|n| n.id == "input")
        .unwrap()
        .config["inputSchema"]["properties"]["currency"] = json!({"type":"string"});
    flows::save_version(
        &pool,
        &registry,
        SOURCE,
        flows::Save {
            id: Some(public.id),
            name: &row.name,
            definition: &row.definition,
            enabled: false,
            settings: None,
            expected_updated_at: None,
        },
        versions::Edit::default(),
    )
    .await
    .unwrap();
    let request = || packages::Update {
        release: release.clone(),
        restore: 0,
        bindings: Some(bindings()),
    };
    let checked = packages::review_update(&pool, &registry, SOURCE, request())
        .await
        .unwrap();
    assert_eq!(
        checked.entry_changes,
        ["validate-order: changed input schema"]
    );
    assert!(matches!(
        packages::update(
            &pool,
            &registry,
            SOURCE,
            request(),
            &checked.revision,
            Default::default()
        )
        .await,
        Err(Error::Invalid(_))
    ));
    assert_eq!(publish(&pool, &registry, "").await.release.version, "2.0.0");
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn deprecation_during_review_prevents_switch_and_keeps_draft(pool: PgPool) {
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let (_, helper) = author(&pool, &registry).await;
    let release = publish(&pool, &registry, "1.2.3").await.release;
    set_helper(&pool, &registry, helper, "{{ false }}").await;
    let target = || packages::Update {
        release: release.clone(),
        restore: 0,
        bindings: Some(bindings()),
    };
    let checked = packages::review_update(&pool, &registry, SOURCE, target())
        .await
        .unwrap();
    // Hold the same row lock as deprecate while the update starts.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("UPDATE flow_package_releases SET deprecated=true WHERE tenant_id=$1 AND name=$2 AND version=$3")
        .bind(SOURCE).bind(PACKAGE).bind(&release.version).execute(&mut *tx).await.unwrap();
    let (result, commit) = tokio::join!(
        packages::update(
            &pool,
            &registry,
            SOURCE,
            target(),
            &checked.revision,
            Default::default()
        ),
        tx.commit()
    );
    commit.unwrap();
    assert!(matches!(result, Err(Error::Conflict(_))));
    assert_eq!(
        packages::history(&pool, SOURCE, &release, 0)
            .await
            .unwrap()
            .len(),
        1
    );
    let next = publish(&pool, &registry, "").await.release;
    for (pin, valid) in [(&release, true), (&next, false)] {
        let parent = execute_parent(&pool, SOURCE, pin, json!({"orderId":7}), true).await;
        assert_eq!(finish_nested(&pool, parent).await, Outcome::Succeeded);
        assert_eq!(
            queue::port_items(&pool, SOURCE, parent, "entry", "main")
                .await
                .unwrap()[0]["valid"],
            valid
        );
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn deployments_share_member_dedup_keys_only_within_the_same_release(pool: PgPool) {
    use wormation_db::workflow_state::{DedupClaim, DedupScope, claim_keys};
    use wormation_engine::state::DedupPolicy;
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let (_, helper) = author(&pool, &registry).await;
    let one = publish(&pool, &registry, "").await.release;
    let two = publish(&pool, &registry, "").await.release;
    for (index, release) in [&one, &one, &two].into_iter().enumerate() {
        if index == 1 {
            set_helper(&pool, &registry, helper, "{{ false }}").await;
            let target = || packages::Update {
                release: one.clone(),
                restore: 0,
                bindings: Some(bindings()),
            };
            let review = packages::review_update(&pool, &registry, SOURCE, target())
                .await
                .unwrap();
            packages::update(
                &pool,
                &registry,
                SOURCE,
                target(),
                &review.revision,
                Default::default(),
            )
            .await
            .unwrap();
        }
        execute_parent(&pool, SOURCE, release, json!({"orderId":1}), true).await;
        assert_eq!(execute(&pool, claim(&pool).await).await, Outcome::Suspended);
        let entry = claim(&pool).await;
        let mut tx = pool.begin().await.unwrap();
        let result = claim_keys(
            &mut tx,
            DedupScope {
                tenant: SOURCE,
                flow: entry.flow_id,
                claim: entry.claim(),
                node: "input",
                generation: 1,
            },
            DedupPolicy::AcrossRuns { ttl_seconds: 3600 },
            &["order-1".into()],
        )
        .await
        .unwrap();
        assert!(
            matches!(result,DedupClaim::Accepted(positions) if positions.is_empty()==(index==1))
        );
        tx.commit().await.unwrap();
        assert_eq!(execute(&pool, entry).await, Outcome::Suspended);
        for _ in 0..3 {
            finish(&pool, claim(&pool).await).await;
        }
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn review_and_clean_up_package_history(pool: PgPool) {
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    author(&pool, &registry).await;
    let release = publish(&pool, &registry, "").await.release;
    let other = new_tenant(&pool).await;
    let parent = execute_parent(&pool, SOURCE, &release, json!({"orderId":1}), true).await;
    assert_eq!(execute(&pool, claim(&pool).await).await, Outcome::Suspended);
    let review = |group| packages::review_dependencies(&pool, SOURCE, &release, group, 0);
    let active = review("active").await.unwrap();
    assert_eq!(active.counts["drafts"], 1);
    assert_eq!(active.counts["revisions"], 1);
    assert_eq!(active.counts["callers"], 1);
    assert_eq!(active.counts["active"], 1);
    let child = active.items[0].run_id.unwrap();
    assert_eq!(active.items[0].parent_run_id, Some(parent));
    assert!(
        packages::review_dependencies(&pool, other, &release, "", 0)
            .await
            .is_err()
    );
    let cleanup = |tenant, run_ids, confirm| {
        packages::clean_up_package_executions(
            &pool,
            tenant,
            None,
            packages::CleanUpPackageExecutions {
                package: PACKAGE.into(),
                version: release.version.clone(),
                digest: release.digest.clone(),
                offset: 0,
                run_ids,
                confirm,
                ignore_retention: true,
            },
        )
    };
    assert!(cleanup(SOURCE, vec![child], true).await.is_err());
    assert_eq!(resume_nested(&pool, parent).await, Outcome::Succeeded);
    let completed = review("completed").await.unwrap();
    let ids: Vec<_> = completed.items.iter().map(|r| r.run_id.unwrap()).collect();
    assert_eq!(ids.len(), 2);
    assert!(cleanup(SOURCE, ids.clone(), false).await.is_err());
    // Both rejections must release the retention lock before the next request.
    assert!(matches!(
        cleanup(other, ids.clone(), true).await,
        Err(Error::NotFound("package release"))
    ));
    assert!(matches!(
        cleanup(SOURCE, vec![child, parent], true).await,
        Err(Error::Conflict(
            "Package history changed. Review the executions again."
        ))
    ));
    assert_eq!(cleanup(SOURCE, ids.clone(), true).await.unwrap(), 2);
    assert!(cleanup(SOURCE, ids.clone(), true).await.is_err());
    let callers = review("callers").await.unwrap();
    assert_eq!(callers.items[0].run_id, Some(parent));
    assert!(!callers.counts.contains_key("completed"));
    let stats: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM execution_facts WHERE tenant_id=$1 AND run_id=ANY($2)",
    )
    .bind(SOURCE)
    .bind(&ids)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stats, 2);
    // Review exactly one page; an old confirmation must not advance into another batch.
    sqlx::query(
        "INSERT INTO runs(tenant_id,flow_id,trigger,definition,status,created_at,finished_at)
        SELECT $1,$2,'subflow','{}','failed',now()-n*interval '1 minute',now()
        FROM generate_series(1,21) n",
    )
    .bind(SOURCE)
    .bind(active.items[0].flow_id.unwrap())
    .execute(&pool)
    .await
    .unwrap();
    let first = review("completed").await.unwrap();
    assert_eq!(first.next_offset, Some(20));
    let last = packages::review_dependencies(&pool, SOURCE, &release, "completed", 20)
        .await
        .unwrap();
    assert_eq!(last.items.len(), 1);
    assert_eq!(last.next_offset, None);
    let ids: Vec<_> = first.items.iter().map(|r| r.run_id.unwrap()).collect();
    assert_eq!(cleanup(SOURCE, ids.clone(), true).await.unwrap(), 20);
    assert!(cleanup(SOURCE, ids, true).await.is_err());
    assert_eq!(
        cleanup(SOURCE, vec![last.items[0].run_id.unwrap()], true)
            .await
            .unwrap(),
        1
    );
    let flow = callers.items[0].flow_id.unwrap();
    wormation_app::workflow_archive::set_archived(&pool, SOURCE, flow, None, true)
        .await
        .unwrap();
    let archived = wormation_app::workflow_archive::preview(&pool, SOURCE, None, None)
        .await
        .unwrap();
    wormation_app::workflow_archive::purge(
        &pool,
        SOURCE,
        None,
        vec![(flow, archived.flows[0].flow.archive_id)],
    )
    .await
    .unwrap();
    packages::deprecate(&pool, SOURCE, PACKAGE, &release.version, None)
        .await
        .unwrap();
    assert!(review("").await.unwrap().counts.is_empty());
    packages::delete_release(
        &pool,
        SOURCE,
        PACKAGE,
        &release.version,
        &release.digest,
        None,
    )
    .await
    .unwrap();
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn delete_only_unpinned_deprecated_releases_and_reserve_the_version(pool: PgPool) {
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let (_, helper) = author(&pool, &registry).await;
    let release = publish(&pool, &registry, "").await.release;
    set_helper(&pool, &registry, helper, "{{ false }}").await;
    let target = || packages::Update {
        release: release.clone(),
        restore: 0,
        bindings: Some(bindings()),
    };
    let checked = packages::review_update(&pool, &registry, SOURCE, target())
        .await
        .unwrap();
    packages::update(
        &pool,
        &registry,
        SOURCE,
        target(),
        &checked.revision,
        Default::default(),
    )
    .await
    .unwrap();
    let export = packages::export(&pool, SOURCE, PACKAGE, &release.version)
        .await
        .unwrap();
    let delete = |tenant| {
        packages::delete_release(
            &pool,
            tenant,
            PACKAGE,
            &release.version,
            &release.digest,
            None,
        )
    };
    assert!(matches!(delete(SOURCE).await, Err(Error::Conflict(_))));
    assert!(matches!(
        delete(new_tenant(&pool).await).await,
        Err(Error::NotFound(_))
    ));
    packages::deprecate(&pool, SOURCE, PACKAGE, &release.version, None)
        .await
        .unwrap();
    assert!(
        packages::review_update(&pool, &registry, SOURCE, target())
            .await
            .is_err()
    );

    let save = |id, definition| {
        flows::save_version(
            &pool,
            &registry,
            SOURCE,
            flows::Save {
                id,
                name: "Order caller",
                enabled: false,
                definition,
                settings: None,
                expected_updated_at: None,
            },
            versions::Edit::default(),
        )
    };
    let graph = caller(&release);
    let start = flows::default_definition();
    let flow = save(None, &graph).await.unwrap();
    assert!(
        delete(SOURCE)
            .await
            .unwrap_err()
            .to_string()
            .contains("draft of “Order caller”")
    );
    save(Some(flow.id), &start).await.unwrap();
    assert!(
        delete(SOURCE)
            .await
            .unwrap_err()
            .to_string()
            .contains("saved revision of “Order caller”")
    );

    use wormation_app::workflow_archive as archive;
    archive::set_archived(&pool, SOURCE, flow.id, None, true)
        .await
        .unwrap();
    let preview = archive::preview(&pool, SOURCE, None, None).await.unwrap();
    let selection = (flow.id, preview.flows[0].flow.archive_id);
    assert_eq!(
        archive::purge(&pool, SOURCE, None, vec![selection])
            .await
            .unwrap(),
        [(flow.id, archive::Outcome::Purged)]
    );
    let flow = save(None, &start).await.unwrap();
    let run = queue::enqueue(
        &pool,
        SOURCE,
        flow.id,
        queue::Start::new("manual", queue::RunMode::Manual),
        &json!({}),
        Some(&graph),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(
        delete(SOURCE)
            .await
            .unwrap_err()
            .to_string()
            .contains("retained execution history")
    );
    sqlx::query("DELETE FROM runs WHERE tenant_id = $1 AND id = $2")
        .bind(SOURCE)
        .bind(run)
        .execute(&pool)
        .await
        .unwrap();

    delete(SOURCE).await.unwrap();
    assert!(
        packages::catalog(&pool, SOURCE, PACKAGE, 0)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        packages::export(&pool, SOURCE, PACKAGE, &release.version)
            .await
            .is_err()
    );
    assert!(
        save(None, &graph)
            .await
            .unwrap_err()
            .to_string()
            .contains("was deleted")
    );
    let review = packages::review(&pool, &registry, SOURCE, PACKAGE, "")
        .await
        .unwrap();
    assert_eq!(review.preview.summary.release.version, "2.0.0");
    let mut different = packages::Artifact::decode(&export, &registry).unwrap();
    different.draft.title = "Different orders".into();
    assert!(matches!(
        packages::install(
            &pool,
            &registry,
            SOURCE,
            &different.canonical().unwrap(),
            bindings(),
            None
        )
        .await,
        Err(Error::AlreadyExists(_))
    ));
    let reinstalled = packages::install(&pool, &registry, SOURCE, &export, bindings(), None)
        .await
        .unwrap();
    assert_eq!(reinstalled.release, release);
    assert!(reinstalled.deprecated);
    let (saved, deleted) = tokio::join!(save(None, &graph), delete(SOURCE));
    match (saved, deleted) {
        (Ok(_), Err(Error::Invalid(reason))) => assert!(reason.contains("Pinned by the draft")),
        (Err(Error::Invalid(reason)), Ok(())) => assert!(reason.contains("was deleted")),
        _ => panic!("a new pin and deletion cannot both succeed"),
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn test_a_private_member_with_its_own_sub_flow_dependencies(pool: PgPool) {
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let (state, helper) = author(&pool, &registry).await;
    let root = state
        .members
        .iter()
        .find(|member| member.id != helper)
        .unwrap()
        .id;
    let mut draft = state.draft;
    draft.entries.clear();
    packages::save_draft(&pool, SOURCE, PACKAGE, state.revision, draft)
        .await
        .unwrap();
    let target = packages::MemberTest {
        flow_id: root,
        trigger_node: "input",
    };
    let review = packages::review_member_test(&pool, &registry, SOURCE, PACKAGE, target)
        .await
        .unwrap();
    assert_eq!(review.preview.summary.member_count, 2);
    let request = |revision| packages::Publish {
        table_access: Default::default(),
        package: PACKAGE,
        version: "",
        revision,
        bindings: bindings(),
        actor: None,
    };
    assert!(matches!(
        packages::test_member(
            &pool,
            &registry,
            SOURCE,
            request(&review.revision),
            target,
            vec![json!({})]
        )
        .await,
        Err(Error::Invalid(_))
    ));
    let snapshots: i64 =
        sqlx::query_scalar("SELECT count(*) FROM flow_package_releases WHERE tenant_id = $1")
            .bind(SOURCE)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(snapshots, 0);

    set_helper(&pool, &registry, helper, "{{ false }}").await;
    assert!(matches!(
        packages::test_member(
            &pool,
            &registry,
            SOURCE,
            request(&review.revision),
            target,
            vec![json!({"orderId": 5})]
        )
        .await,
        Err(Error::Conflict(_))
    ));
    let next = packages::review_member_test(&pool, &registry, SOURCE, PACKAGE, target)
        .await
        .unwrap();
    let (run, snapshot_flow) = packages::test_member(
        &pool,
        &registry,
        SOURCE,
        request(&next.revision),
        target,
        vec![json!({"orderId": 5})],
    )
    .await
    .unwrap();
    assert_ne!(snapshot_flow, root);
    let parent = claim(&pool).await;
    assert_eq!(parent.id, run);
    assert!(parent.package_test_entry.is_none());
    assert_eq!(execute(&pool, parent).await, Outcome::Suspended);
    let current = packages::get_draft(&pool, SOURCE, PACKAGE).await.unwrap();
    assert!(
        !packages::discard_draft(&pool, SOURCE, PACKAGE, &current.discard_token)
            .await
            .unwrap()
    );
    assert!(matches!(
        flows::get(&pool, SOURCE, root).await,
        Err(Error::NotFound(_))
    ));
    let child = claim(&pool).await;
    assert_ne!(child.flow_id, helper);
    let child_id = child.id;
    finish(&pool, child).await;
    let parent = claim(&pool).await;
    assert_eq!(parent.id, run);
    finish(&pool, parent).await;
    assert_eq!(
        queue::port_items(&pool, SOURCE, child_id, "calculate", "main")
            .await
            .unwrap(),
        vec![json!({"orderId": 5, "valid": false})]
    );
    assert!(
        packages::catalog(&pool, SOURCE, PACKAGE, 0)
            .await
            .unwrap()
            .is_empty()
    );

    packages::save_draft(
        &pool,
        SOURCE,
        "acme/other",
        0,
        packages::Draft {
            title: "Other package".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(matches!(
        packages::review_member_test(&pool, &registry, SOURCE, "acme/other", target).await,
        Err(Error::NotFound(_))
    ));
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn develops_a_package_node_with_retained_input_from_a_private_helper(pool: PgPool) {
    use wormation_app::{
        environments,
        runs::{self, Side},
    };

    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let (state, helper) = author(&pool, &registry).await;
    let root = state
        .members
        .iter()
        .find(|member| member.id != helper)
        .unwrap()
        .id;
    let mut manifest = state.draft;
    manifest.entries.clear();
    manifest.variables.insert("offset".into());
    let draft = packages::save_draft(&pool, SOURCE, PACKAGE, state.revision, manifest)
        .await
        .unwrap();
    let other_member = packages::add_members(
        &pool,
        &registry,
        SOURCE,
        packages::AddMembers {
            table_access: Default::default(),
            package: PACKAGE,
            expected: draft.revision,
            copy: &[],
            folder: &[],
            title: "Another member",
            actor: None,
        },
    )
    .await
    .unwrap()
    .members
    .into_iter()
    .find(|member| member.id != root && member.id != helper)
    .unwrap()
    .id;
    let variable = |value| wormation_db::environments::Variable {
        environment: "testing".into(),
        name: "offset".into(),
        value: sqlx::types::Json(json!(value)),
    };
    environments::change(
        &pool,
        SOURCE,
        None,
        environments::Access::Admin,
        variable(1),
        environments::VariableChange::Upsert,
    )
    .await
    .unwrap();
    let saved = flows::get(&pool, SOURCE, root).await.unwrap();
    let mut canvas = saved.definition.0.clone();
    // Load input ignores unfinished Execute Flow parameters on the selected
    // node and on unrelated branches.
    *canvas
        .nodes
        .iter_mut()
        .find(|node| node.id == "other")
        .unwrap() = node("other", "core.executeFlow", Value::Null);
    canvas
        .nodes
        .push(node("sibling", "core.executeFlow", Value::Null));
    canvas.nodes.push(node("after", "core.noop", Value::Null));
    canvas.edges.push(Edge::new("input", "sibling"));
    canvas.edges.push(Edge::new("other", "after"));
    let start = |definition, input| packages::NodeTest {
        timezone: Some(wormation_db::retention::FlowTimezone::Tenant),
        table_access: Default::default(),
        package: PACKAGE,
        member: packages::MemberTest {
            flow_id: root,
            trigger_node: "input",
        },
        definition,
        target_node: "other",
        input,
        actor: None,
        trace_detail: true,
    };
    let load = packages::test_member_node(
        &pool,
        &registry,
        SOURCE,
        start(
            canvas.clone(),
            packages::NodeInput::Load {
                items: vec![json!({"orderId": 5})],
                environment: "testing",
            },
        ),
    )
    .await
    .unwrap();
    let parent = claim(&pool).await;
    assert_eq!(parent.id, load);
    assert_ne!(parent.flow_id, root);
    assert!(parent.stop_before_target);
    assert_eq!(execute(&pool, parent).await, Outcome::Suspended);
    let child = claim(&pool).await;
    assert_ne!(child.flow_id, helper);
    finish(&pool, child).await;
    let parent = claim(&pool).await;
    assert_eq!(parent.id, load);
    finish(&pool, parent).await;
    let input_page = runs::node_data(
        &pool,
        &registry,
        SOURCE,
        runs::Page {
            run: load,
            node: "other",
            side: Side::Input,
            source: "result",
            port: "main",
            offset: 0,
            limit: 1,
            max_item_bytes: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(input_page.items, json!([{"orderId": 5, "valid": true}]));
    assert!(input_page.node_state.is_none());
    assert_eq!(
        super::states(&pool, load)
            .await
            .keys()
            .map(String::as_str)
            .collect::<std::collections::BTreeSet<_>>(),
        ["input", "result"].into()
    );

    *canvas
        .nodes
        .iter_mut()
        .find(|node| node.id == "other")
        .unwrap() = node(
        "other",
        "core.set",
        edit_field("{{ $json.orderId + $vars.offset }}"),
    );
    let tested = packages::test_member_node(
        &pool,
        &registry,
        SOURCE,
        start(canvas.clone(), packages::NodeInput::Reuse(load)),
    )
    .await
    .unwrap();
    let node_run = claim(&pool).await;
    assert_eq!(node_run.id, tested);
    finish(&pool, node_run).await; // An Execute Flow rerun would instead suspend.
    assert_eq!(
        queue::port_items(&pool, SOURCE, tested, "other", "main")
            .await
            .unwrap(),
        vec![json!({"orderId": 5, "valid": 6})]
    );
    let test_states = super::states(&pool, tested).await;
    assert_eq!(test_states["result"].reused_from, Some(load));
    assert!(!test_states.contains_key("after") && !test_states.contains_key("sibling"));

    let mut other_zone = start(canvas.clone(), packages::NodeInput::Reuse(load));
    other_zone.timezone = Some("Asia/Tokyo".parse().unwrap());
    assert!(matches!(
        packages::test_member_node(&pool, &registry, SOURCE, other_zone).await,
        Err(Error::Conflict(_))
    ));
    let mut wrong_member = start(canvas.clone(), packages::NodeInput::Reuse(load));
    wrong_member.member.flow_id = other_member;
    assert!(matches!(
        packages::test_member_node(&pool, &registry, SOURCE, wrong_member).await,
        Err(Error::Conflict(_))
    ));
    environments::change(
        &pool,
        SOURCE,
        None,
        environments::Access::Admin,
        variable(2),
        environments::VariableChange::Upsert,
    )
    .await
    .unwrap();
    let changed = packages::test_member_node(
        &pool,
        &registry,
        SOURCE,
        start(canvas.clone(), packages::NodeInput::Reuse(tested)),
    )
    .await
    .unwrap_err();
    assert!(matches!(
        changed,
        Error::Conflict("environment variables changed; use Load input")
    ));
    set_helper(&pool, &registry, helper, "{{ false }}").await;
    assert!(matches!(
        packages::test_member_node(
            &pool,
            &registry,
            SOURCE,
            start(canvas, packages::NodeInput::Reuse(tested))
        )
        .await,
        Err(Error::Conflict(
            "the upstream graph, private helper, time zone, trigger or input run changed; use Load input"
        ))
    ));
    assert!(
        queue::claim_next(&pool, "package-test-worker")
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        flows::get(&pool, SOURCE, root).await.unwrap().definition.0,
        saved.definition.0
    );
    assert!(
        packages::catalog(&pool, SOURCE, PACKAGE, 0)
            .await
            .unwrap()
            .is_empty()
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn automatic_versions_do_not_count_tests_or_reuse_a_stale_review(pool: PgPool) {
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    author(&pool, &registry).await;
    let review = packages::review(&pool, &registry, SOURCE, PACKAGE, "")
        .await
        .unwrap();
    assert_eq!(review.preview.summary.release.version, "1.0.0");
    let request = |revision| packages::Publish {
        table_access: Default::default(),
        package: PACKAGE,
        version: "",
        revision,
        bindings: bindings(),
        actor: None,
    };
    packages::test_draft(
        &pool,
        &registry,
        SOURCE,
        request(&review.revision),
        ENTRY,
        vec![json!({"orderId": 1})],
    )
    .await
    .unwrap();
    let (a, b) = tokio::join!(
        packages::publish(&pool, &registry, SOURCE, request(&review.revision)),
        packages::publish(&pool, &registry, SOURCE, request(&review.revision)),
    );
    let first = match (a, b) {
        (Ok(summary), Err(Error::Conflict(_))) | (Err(Error::Conflict(_)), Ok(summary)) => summary,
        _ => panic!("exactly one publisher should have published the reviewed version"),
    };
    assert_eq!(first.release.version, "1.0.0");
    let text = packages::export(&pool, SOURCE, PACKAGE, "1.0.0")
        .await
        .unwrap();
    let mut artifact = packages::Artifact::decode(&text, &registry).unwrap();
    let receiver = new_tenant(&pool).await;
    artifact.version = "8.4.0".into();
    packages::install(
        &pool,
        &registry,
        receiver,
        &artifact.canonical().unwrap(),
        bindings(),
        None,
    )
    .await
    .unwrap();
    let stale = packages::review(&pool, &registry, SOURCE, PACKAGE, "")
        .await
        .unwrap();
    assert_eq!(stale.preview.summary.release.version, "2.0.0");

    artifact.version = "5.3.2".into();
    packages::install(
        &pool,
        &registry,
        SOURCE,
        &artifact.canonical().unwrap(),
        bindings(),
        None,
    )
    .await
    .unwrap();
    packages::deprecate(&pool, SOURCE, PACKAGE, "5.3.2", None)
        .await
        .unwrap();
    assert!(matches!(
        packages::publish(&pool, &registry, SOURCE, request(&stale.revision)).await,
        Err(Error::Conflict(_))
    ));
    let next = publish(&pool, &registry, "").await;
    assert_eq!(next.release.version, "6.0.0");
    assert_eq!(
        packages::export(&pool, SOURCE, PACKAGE, "1.0.0")
            .await
            .unwrap(),
        text
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn package_releases_capture_the_installing_zone_and_seed_inheriting_drafts(pool: PgPool) {
    use wormation_db::retention::FlowTimezone;
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let (state, _) = author(&pool, &registry).await;
    for member in state.members {
        let mut row = flows::get(&pool, SOURCE, member.id).await.unwrap();
        row.settings.timezone = Some(FlowTimezone::Tenant);
        flows::save_version(
            &pool,
            &registry,
            SOURCE,
            flows::Save {
                id: Some(member.id),
                name: &row.name,
                enabled: false,
                definition: &row.definition,
                settings: Some(&row.settings),
                expected_updated_at: None,
            },
            versions::Edit::default(),
        )
        .await
        .unwrap();
    }
    let review = || packages::review(&pool, &registry, SOURCE, PACKAGE, "1.0.0");
    let old = review().await.unwrap().revision;
    let change = async |tenant: Uuid, zone: &str| {
        sqlx::query("UPDATE tenants SET timezone=$2 WHERE id=$1")
            .bind(tenant)
            .bind(zone)
            .execute(&pool)
            .await
            .unwrap();
    };
    change(SOURCE, "America/New_York").await;
    assert_ne!(old, review().await.unwrap().revision);
    let release = publish(&pool, &registry, "1.0.0").await.release;
    let artifact = packages::export(&pool, SOURCE, PACKAGE, "1.0.0")
        .await
        .unwrap();
    let receiver = new_tenant(&pool).await;
    change(receiver, "Europe/Berlin").await;
    packages::install(&pool, &registry, receiver, &artifact, bindings(), None)
        .await
        .unwrap();
    change(receiver, "Asia/Tokyo").await;
    let seeded = packages::seed(&pool, &registry, receiver, PACKAGE, "1.0.0", None)
        .await
        .unwrap();
    for member in seeded.members {
        let row = flows::get(&pool, receiver, member.id).await.unwrap();
        assert_eq!(row.settings.timezone, Some(FlowTimezone::Tenant));
        assert_eq!(
            row.settings
                .draft_timezone(&pool, receiver)
                .await
                .unwrap()
                .name(),
            "Asia/Tokyo"
        );
    }
    let run = execute_parent(&pool, receiver, &release, json!({"orderId": 15}), false).await;
    assert_eq!(finish_nested(&pool, run).await, Outcome::Succeeded);
    let zones = sqlx::query_scalar::<_, String>(
        "SELECT settings->>'timezone' FROM runs WHERE tenant_id=$1 AND parent_run_id IS NOT NULL",
    )
    .bind(receiver)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(zones, ["Europe/Berlin", "Europe/Berlin"]);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn package_release_round_trips_and_captures_the_selected_port(pool: PgPool) {
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let (authored, helper) = author(&pool, &registry).await;
    let one = publish(&pool, &registry, "1.0.0").await;
    let text = packages::export(&pool, SOURCE, PACKAGE, "1.0.0")
        .await
        .unwrap();
    assert!(!text.contains(&helper.to_string()));
    assert!(!text.contains(&SOURCE.to_string()));
    let receiver = new_tenant(&pool).await;
    assert!(
        packages::catalog(&pool, receiver, "", 0)
            .await
            .unwrap()
            .is_empty()
    );
    for invalid in [
        "{broken".to_owned(),
        " ".repeat(wormation_app::bundles::MAX_BYTES + 1),
    ] {
        assert!(
            packages::preview(&pool, &registry, receiver, &invalid)
                .await
                .is_err()
        );
        assert!(
            packages::install(&pool, &registry, receiver, &invalid, bindings(), None)
                .await
                .is_err()
        );
    }
    let preview = packages::preview(&pool, &registry, receiver, &text)
        .await
        .unwrap();
    assert_eq!(one.release, preview.summary.release);
    assert!(preview.problems.is_empty());
    assert!(
        packages::catalog(&pool, receiver, "", 0)
            .await
            .unwrap()
            .is_empty()
    );
    let (left, right) = tokio::join!(
        packages::install(&pool, &registry, receiver, &text, bindings(), None),
        packages::install(&pool, &registry, receiver, &text, bindings(), None),
    );
    assert_eq!(left.unwrap().release, right.unwrap().release);
    assert_eq!(
        text,
        packages::export(&pool, receiver, PACKAGE, "1.0.0")
            .await
            .unwrap()
    );
    let seeded = packages::seed(&pool, &registry, receiver, PACKAGE, "1.0.0", None)
        .await
        .unwrap();
    assert_eq!(seeded.draft.folders, authored.draft.folders);
    assert_eq!(seeded.draft.placement, authored.draft.placement);

    queue::set_tenant_concurrency(&pool, receiver, Some(1))
        .await
        .unwrap();
    let first = execute_parent(&pool, receiver, &one.release, json!({"orderId": 15}), true).await;
    assert_eq!(finish_nested(&pool, first).await, Outcome::Succeeded);
    assert_eq!(
        queue::port_items(&pool, receiver, first, "entry", "main")
            .await
            .unwrap()
            .as_slice(),
        &[json!({"orderId":15,"valid":true})]
    );
    let (children, count) = wormation_db::runs::children(&pool, receiver, first, "entry", 10, 0)
        .await
        .unwrap();
    assert_eq!(count, 1);
    let member = children[0].flow_id;
    assert!(
        queue::port_items(&pool, receiver, children[0].id, "result", "main")
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        queue::enqueue(
            &pool,
            receiver,
            member,
            queue::Start::new("manual", queue::RunMode::Manual),
            &json!({}),
            None
        )
        .await
        .unwrap()
        .is_none()
    );
    assert!(
        !wormation_db::flows::delete(&pool, receiver, member)
            .await
            .unwrap()
    );

    let stale = packages::review(&pool, &registry, SOURCE, PACKAGE, "1.1.0")
        .await
        .unwrap();
    set_helper(&pool, &registry, helper, "{{ false }}").await;
    let failure = packages::publish(
        &pool,
        &registry,
        SOURCE,
        packages::Publish {
            table_access: Default::default(),
            package: PACKAGE,
            version: "1.1.0",
            revision: &stale.revision,
            bindings: bindings(),
            actor: None,
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(failure, Error::Conflict(_)));

    let waiting =
        execute_parent(&pool, receiver, &one.release, json!({"orderId": 27}), false).await;
    let parent = claim(&pool).await;
    assert_eq!(parent.id, waiting);
    assert_eq!(execute(&pool, parent).await, Outcome::Suspended);
    let (scheduled, _) = wormation_db::runs::children(&pool, receiver, waiting, "entry", 10, 0)
        .await
        .unwrap();

    let two = publish(&pool, &registry, "1.1.0").await;
    let text_two = packages::export(&pool, SOURCE, PACKAGE, "1.1.0")
        .await
        .unwrap();
    packages::install(&pool, &registry, receiver, &text_two, bindings(), None)
        .await
        .unwrap();

    let child = claim(&pool).await;
    assert_eq!(child.id, scheduled[0].id);
    assert_eq!(execute(&pool, child).await, Outcome::Suspended);
    finish(&pool, claim(&pool).await).await;
    finish(&pool, claim(&pool).await).await;
    let lost = claim(&pool).await;
    assert_eq!(lost.id, waiting);
    sqlx::query("UPDATE runs SET heartbeat_at = now() - interval '2 minutes' WHERE tenant_id = $1 AND id = $2")
        .bind(receiver).bind(waiting).execute(&pool).await.unwrap();
    assert_eq!(queue::requeue_stale(&pool, 60, 10).await.unwrap(), 1);
    let recovered = claim(&pool).await;
    assert_eq!(recovered.id, waiting);
    assert!(recovered.attempts > lost.attempts);
    finish(&pool, recovered).await;
    let (children, count) = wormation_db::runs::children(&pool, receiver, waiting, "entry", 10, 0)
        .await
        .unwrap();
    assert_eq!(count, 1);
    assert_eq!(children[0].id, scheduled[0].id);
    assert_eq!(
        queue::port_items(&pool, receiver, waiting, "entry", "main")
            .await
            .unwrap()[0]["valid"],
        true
    );

    for (release, expected) in [(&two.release, false), (&one.release, true)] {
        let run = execute_parent(&pool, receiver, release, json!({"orderId": 33}), false).await;
        assert_eq!(finish_nested(&pool, run).await, Outcome::Succeeded);
        assert_eq!(
            queue::port_items(&pool, receiver, run, "entry", "main")
                .await
                .unwrap()[0]["valid"],
            expected
        );
        let (children, _) = wormation_db::runs::children(&pool, receiver, run, "entry", 10, 0)
            .await
            .unwrap();
        assert_eq!(children[0].flow_id == member, expected);
    }

    let mut conflict = packages::Artifact::decode(&text, &registry).unwrap();
    conflict.draft.title.push_str(" diverged");
    let failure = packages::install(
        &pool,
        &registry,
        receiver,
        &conflict.canonical().unwrap(),
        bindings(),
        None,
    )
    .await
    .unwrap_err();
    assert!(matches!(failure, Error::AlreadyExists(_)));

    conflict.version = "1.2.0".into();
    conflict.draft.entries.get_mut(ENTRY).unwrap().output =
        serde_json::from_value(json!({"type":"object"})).unwrap();
    let incompatible = packages::install(
        &pool,
        &registry,
        receiver,
        &conflict.canonical().unwrap(),
        bindings(),
        None,
    )
    .await
    .unwrap_err();
    assert!(incompatible.to_string().contains("different major release"));
    conflict.version = "2.0.0".into();
    packages::install(
        &pool,
        &registry,
        receiver,
        &conflict.canonical().unwrap(),
        bindings(),
        None,
    )
    .await
    .unwrap();
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn package_boundaries_reject_private_calls_and_invalid_contract_items(pool: PgPool) {
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let (_, helper) = author(&pool, &registry).await;
    let original = publish(&pool, &registry, "1.0.0").await;
    let receiver = new_tenant(&pool).await;
    let missing = execute_parent(
        &pool,
        receiver,
        &original.release,
        json!({"orderId": 1}),
        false,
    )
    .await;
    let run = claim(&pool).await;
    assert_eq!(run.id, missing);
    let terminal = run.claim();
    assert!(
        matches!(execute(&pool, run).await, Outcome::Failed(error) if error.contains("not installed"))
    );
    queue::finish(&pool, terminal, RunStatus::Failed, None)
        .await
        .unwrap();

    let rejected = execute_parent(
        &pool,
        SOURCE,
        &original.release,
        json!({"orderId": "not a number"}),
        false,
    )
    .await;
    let run = claim(&pool).await;
    assert_eq!(run.id, rejected);
    let terminal = run.claim();
    assert!(
        matches!(execute(&pool, run).await, Outcome::Failed(error) if error.contains("orderId"))
    );
    queue::finish(&pool, terminal, RunStatus::Failed, None)
        .await
        .unwrap();
    assert!(
        queue::claim_next(&pool, "nothing-enqueued")
            .await
            .unwrap()
            .is_none()
    );

    let raw = FlowDefinition {
        nodes: vec![
            node("start", "trigger.start", Value::Null),
            node("raw", "core.executeFlow", json!({"flowId":helper})),
        ],
        edges: vec![Edge::new("start", "raw")],
    };
    let raw = super::start(&pool, raw, json!({"orderId":1})).await;
    let terminal = raw.claim();
    assert!(
        matches!(execute(&pool, raw).await, Outcome::Failed(error) if error.contains("select a saved flow"))
    );
    queue::finish(&pool, terminal, RunStatus::Failed, None)
        .await
        .unwrap();

    set_helper(&pool, &registry, helper, "invalid type").await;
    let bad = publish(&pool, &registry, "1.1.0").await;
    let run = execute_parent(&pool, SOURCE, &bad.release, json!({"orderId": 1}), false).await;
    assert!(
        matches!(finish_nested(&pool, run).await, Outcome::Failed(error) if error.contains("package result item 0"))
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn declared_package_dependencies_can_be_restored_with_their_consumers(pool: PgPool) {
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let (state, helper) = author(&pool, &registry).await;
    let orders = publish(&pool, &registry, "1.0.0").await;
    let orders_file = packages::export(&pool, SOURCE, PACKAGE, "1.0.0")
        .await
        .unwrap();
    let mut dependent = packages::Artifact::decode(&orders_file, &registry).unwrap();
    dependent.package = "acme/checkout".into();
    let public = dependent.draft.entries[ENTRY].member;
    dependent.members.retain(|member| member.key == public);
    dependent.draft.placement.retain(|key, _| *key == public);
    let definition = &mut dependent.members[0].definition;
    let result = definition
        .nodes
        .iter_mut()
        .find(|node| node.id == "result")
        .unwrap();
    result.kind = "core.callPackageEntry".into();
    result.config = scope(PACKAGE, "1.0.0", &orders.release.digest, ENTRY);
    dependent.dependencies = [orders.release.clone()].into();
    dependent.node_types = definition
        .nodes
        .iter()
        .map(|node| node.kind.clone())
        .collect();
    let text = dependent.canonical().unwrap();
    let checkout = packages::install(&pool, &registry, SOURCE, &text, bindings(), None)
        .await
        .unwrap();
    let dependencies = packages::review_dependencies(&pool, SOURCE, &orders.release, "", 0)
        .await
        .unwrap();
    assert_eq!(dependencies.group, "packages");
    assert_eq!(dependencies.items[0].name, "acme/checkout@1.0.0");
    let request = || packages::Update {
        release: orders.release.clone(),
        restore: 0,
        bindings: Some(bindings()),
    };
    set_helper(&pool, &registry, helper, "{{ false }}").await;
    let reviewed = packages::review_update(&pool, &registry, SOURCE, request())
        .await
        .unwrap();
    packages::update(
        &pool,
        &registry,
        SOURCE,
        request(),
        &reviewed.revision,
        Default::default(),
    )
    .await
    .unwrap();
    let parent = execute_parent(&pool, SOURCE, &checkout.release, json!({"orderId":5}), true).await;
    for _ in 0..3 {
        assert_eq!(execute(&pool, claim(&pool).await).await, Outcome::Suspended);
    }
    for _ in 0..4 {
        finish(&pool, claim(&pool).await).await;
    }
    assert_eq!(
        queue::port_items(&pool, SOURCE, parent, "entry", "main")
            .await
            .unwrap()[0]["valid"],
        false
    );
    let member = state.members.iter().find(|m| m.key == public).unwrap();
    let mut cycle = dependent.members[0].definition.clone();
    cycle
        .nodes
        .iter_mut()
        .find(|n| n.id == "result")
        .unwrap()
        .config = scope("acme/checkout", "1.0.0", &checkout.release.digest, ENTRY);
    flows::save_version(
        &pool,
        &registry,
        SOURCE,
        flows::Save {
            id: Some(member.id),
            name: &member.name,
            definition: &cycle,
            enabled: false,
            settings: None,
            expected_updated_at: None,
        },
        versions::Edit::default(),
    )
    .await
    .unwrap();
    let blocked = packages::review_update(&pool, &registry, SOURCE, request())
        .await
        .unwrap();
    assert!(
        blocked
            .preview
            .problems
            .iter()
            .any(|message| message.contains("cycle"))
    );
    assert!(
        packages::update(
            &pool,
            &registry,
            SOURCE,
            request(),
            &blocked.revision,
            Default::default()
        )
        .await
        .is_err()
    );
    packages::deprecate(&pool, SOURCE, PACKAGE, "1.0.0", None)
        .await
        .unwrap();
    let blocked = packages::delete_release(
        &pool,
        SOURCE,
        PACKAGE,
        "1.0.0",
        &orders.release.digest,
        None,
    )
    .await
    .unwrap_err();
    assert!(
        blocked
            .to_string()
            .contains("Required by package acme/checkout@1.0.0")
    );
    let receiver = new_tenant(&pool).await;
    let preview = packages::preview(&pool, &registry, receiver, &text)
        .await
        .unwrap();
    assert_eq!(preview.problems.len(), 1);
    assert!(preview.problems[0].contains("acme/orders@1.0.0"));
    assert!(
        packages::install(&pool, &registry, receiver, &text, bindings(), None)
            .await
            .is_err()
    );
    assert!(
        packages::catalog(&pool, receiver, "", 0)
            .await
            .unwrap()
            .is_empty()
    );

    let consumer = wormation_app::bundles::Workflow {
        skills: Default::default(),
        key: Uuid::new_v4(),
        name: "Checkout".into(),
        definition: caller(&checkout.release),
        settings: Default::default(),
        credentials: vec![],
    };
    let encoded = wormation_app::bundles::canonical_json(&wormation_app::bundles::bundle(
        vec![consumer],
        Default::default(),
    ))
    .unwrap();
    let imports = wormation_app::bundles::prepare_import(
        wormation_app::bundles::decode(&encoded).unwrap().flows,
        None,
        &Default::default(),
        &[],
        &registry,
    )
    .unwrap();
    let mut tx = pool.begin().await.unwrap();
    let error = wormation_app::bundles::write(&mut tx, receiver, &imports, None, "Restore caller")
        .await
        .unwrap_err();
    assert!(error.to_string().contains("acme/checkout@1.0.0"));
    tx.rollback().await.unwrap();

    packages::install(&pool, &registry, receiver, &orders_file, bindings(), None)
        .await
        .unwrap();
    packages::install(&pool, &registry, receiver, &text, bindings(), None)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    let imported =
        wormation_app::bundles::write(&mut tx, receiver, &imports, None, "Restore caller")
            .await
            .unwrap();
    tx.commit().await.unwrap();
    let expected = queue::enqueue(
        &pool,
        receiver,
        imported[0].1,
        queue::Start::new("manual", queue::RunMode::Manual),
        &json!({"orderId": 5}),
        None,
    )
    .await
    .unwrap()
    .unwrap();
    for _ in 0..3 {
        assert_eq!(execute(&pool, claim(&pool).await).await, Outcome::Suspended);
    }
    for _ in 0..4 {
        finish(&pool, claim(&pool).await).await;
    }
    assert_eq!(
        queue::port_items(&pool, receiver, expected, "entry", "main")
            .await
            .unwrap()[0]["valid"],
        true
    );

    let result = dependent.members[0]
        .definition
        .nodes
        .iter_mut()
        .find(|node| node.id == "result")
        .unwrap();
    result.config = scope(PACKAGE, "1.0.0", &"1".repeat(64), ENTRY);
    dependent.dependencies = [Release {
        digest: "1".repeat(64),
        ..orders.release
    }]
    .into();
    let preview = packages::preview(&pool, &registry, receiver, &dependent.canonical().unwrap())
        .await
        .unwrap();
    assert!(
        preview
            .problems
            .iter()
            .any(|problem| problem.contains("with digest"))
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn package_with_agent_rebinds_reviewed_skills(pool: PgPool) {
    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let (_, helper) = author(&pool, &registry).await;
    let pin: Uuid = sqlx::query_scalar(
        "INSERT INTO agent_skills(tenant_id,name,revision,description,instructions,aliases,actor)
         VALUES($1,'orders',2,'Check orders','Use the order reference','{}','fixture') RETURNING id",
    ).bind(SOURCE).fetch_one(&pool).await.unwrap();
    let provider = async |tenant: Uuid| {
        sqlx::query_scalar::<_, Uuid>(
            "INSERT INTO credentials (id,tenant_id,name,type,sealed_fields,key_id,public_meta)
             VALUES(gen_random_uuid(),$1,'Model','openAiApi','{}','fixture','{}') RETURNING id",
        )
        .bind(tenant)
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let model = provider(SOURCE).await;
    let row = flows::get(&pool, SOURCE, helper).await.unwrap();
    let mut definition = row.definition.0;
    definition.nodes.push(node(
        "agent",
        "ai.agent",
        json!({
            "credential":model,"skills":json!([{"id":pin}]).to_string(),"prompt":"Review order"
        }),
    ));
    definition.edges.push(Edge::new("calculate", "agent"));
    flows::save_version(
        &pool,
        &registry,
        SOURCE,
        flows::Save {
            id: Some(helper),
            name: &row.name,
            enabled: false,
            definition: &definition,
            settings: None,
            expected_updated_at: None,
        },
        versions::Edit::default(),
    )
    .await
    .unwrap();
    let bind = |credential| packages::Bindings {
        credentials: vec![packages::Binding {
            alias: "Model".into(),
            kind: "openAiApi".into(),
            credential,
        }],
        ..bindings()
    };
    let review = packages::review(&pool, &registry, SOURCE, PACKAGE, "1.0.0")
        .await
        .unwrap();
    packages::publish(
        &pool,
        &registry,
        SOURCE,
        packages::Publish {
            package: PACKAGE,
            version: "1.0.0",
            revision: &review.revision,
            bindings: bind(model),
            actor: None,
            table_access: Default::default(),
        },
    )
    .await
    .unwrap();
    let text = packages::export(&pool, SOURCE, PACKAGE, "1.0.0")
        .await
        .unwrap();
    assert!(text.contains("orders@2") && !text.contains(&pin.to_string()));
    assert_eq!(serde_json::from_str::<Value>(&text).unwrap()["format"], 3);
    let receiver = new_tenant(&pool).await;
    let local = provider(receiver).await;
    assert!(
        packages::install(&pool, &registry, receiver, &text, bind(local), None)
            .await
            .is_err()
    );
    let mut reviewed = bind(local);
    reviewed
        .skill_choices
        .insert("orders@2".into(), "create:local_orders".into());
    packages::install(&pool, &registry, receiver, &text, reviewed, None)
        .await
        .unwrap();
    let revision: Uuid = sqlx::query_scalar(
        "SELECT id FROM agent_skills WHERE tenant_id=$1 AND name='local_orders' AND revision=1",
    )
    .bind(receiver)
    .fetch_one(&pool)
    .await
    .unwrap();
    let installed: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM flows WHERE tenant_id=$1 AND strpos(definition::text,$2)>0)",
    )
    .bind(receiver)
    .bind(revision.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(installed);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn package_install_binds_local_credentials_and_snapshots_only_declared_variables(
    pool: PgPool,
) {
    async fn configure(pool: &PgPool, tenant: Uuid, label: &str) -> Uuid {
        sqlx::query(
            "INSERT INTO environment_variables (tenant_id, environment, name, value) VALUES
             ($1, 'staging', 'region', '\"private-region\"'), ($1, 'staging', 'hidden', '\"private-unlisted\"')",
        ).bind(tenant).execute(pool).await.unwrap();
        sqlx::query_scalar(
            "INSERT INTO credentials (id, tenant_id, name, type, sealed_fields, key_id, public_meta)
             VALUES (gen_random_uuid(), $1, $2, 'httpBearer', '{\"token\":\"private-ciphertext\"}', 'fixture', '{}')
             RETURNING id",
        ).bind(tenant).bind(label).fetch_one(pool).await.unwrap()
    }

    fn bound(credential: Uuid) -> packages::Bindings {
        packages::Bindings {
            skill_choices: Default::default(),
            environment: "staging".into(),
            credentials: vec![packages::Binding {
                alias: "Source API".into(),
                kind: "httpBearer".into(),
                credential,
            }],
        }
    }

    let registry = Registry::with_builtins(&BuiltinOptions::default());
    let (state, helper) = author(&pool, &registry).await;
    let mut draft = state.draft;
    draft.variables.insert("region".into());
    packages::save_draft(&pool, SOURCE, PACKAGE, state.revision, draft)
        .await
        .unwrap();
    let credential = configure(&pool, SOURCE, "Source API").await;
    let row = flows::get(&pool, SOURCE, helper).await.unwrap();
    let mut definition = row.definition.0;
    let mut http = node(
        "http",
        "core.http",
        json!({
            "url":"https://api.example.test", "authMode":"credential", "credential":credential,
        }),
    );
    http.disabled = true;
    definition.nodes.push(http);
    definition.edges.push(Edge::new("calculate", "http"));
    flows::save_version(
        &pool,
        &registry,
        SOURCE,
        flows::Save {
            id: Some(helper),
            name: &row.name,
            enabled: false,
            definition: &definition,
            settings: None,
            expected_updated_at: None,
        },
        versions::Edit::default(),
    )
    .await
    .unwrap();
    let review = packages::review(&pool, &registry, SOURCE, PACKAGE, "1.0.0")
        .await
        .unwrap();
    assert_eq!(review.preview.credentials.len(), 1);
    assert_eq!(
        review.suggested.as_ref().unwrap().credentials,
        bound(credential).credentials
    );
    let production: Uuid = sqlx::query_scalar(
        "INSERT INTO credentials (id,tenant_id,name,type,sealed_fields,key_id,public_meta)
         VALUES (gen_random_uuid(),$1,'Production','httpBearer','{}','fixture','{}') RETURNING id",
    )
    .bind(SOURCE)
    .fetch_one(&pool)
    .await
    .unwrap();
    packages::publish(
        &pool,
        &registry,
        SOURCE,
        packages::Publish {
            table_access: Default::default(),
            package: PACKAGE,
            version: "1.0.0",
            revision: &review.revision,
            bindings: bound(production),
            actor: None,
        },
    )
    .await
    .unwrap();
    let mut next = packages::review(&pool, &registry, SOURCE, PACKAGE, "")
        .await
        .unwrap();
    assert_eq!(next.suggested, Some(bound(production)));
    assert_eq!(
        next.test_bindings.as_ref().unwrap().credentials,
        bound(credential).credentials
    );
    let target = |bindings| packages::Update {
        release: review.preview.summary.release.clone(),
        restore: 0,
        bindings,
    };
    let update = packages::review_update(&pool, &registry, SOURCE, target(None))
        .await
        .unwrap();
    assert_eq!(update.suggested, bound(production));
    assert!(update.unchanged);
    next.restrict(false);
    assert!(next.suggested.is_none() && next.test_bindings.is_none());
    set_helper(&pool, &registry, helper, "{{ false }}").await;
    let checked = packages::review_update(&pool, &registry, SOURCE, target(None))
        .await
        .unwrap();
    assert_eq!(checked.suggested, bound(production));
    let temporary: Uuid = sqlx::query_scalar(
        "INSERT INTO credentials (id,tenant_id,name,type,sealed_fields,key_id,public_meta)
         VALUES (gen_random_uuid(),$1,'Temporary','httpBearer','{}','fixture','{}') RETURNING id",
    )
    .bind(SOURCE)
    .fetch_one(&pool)
    .await
    .unwrap();
    let stale = packages::review_update(&pool, &registry, SOURCE, target(Some(bound(temporary))))
        .await
        .unwrap();
    assert!(stale.preview.problems.is_empty());
    sqlx::query("DELETE FROM credentials WHERE tenant_id=$1 AND id=$2")
        .bind(SOURCE)
        .bind(temporary)
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        packages::update(
            &pool, &registry, SOURCE, target(Some(stale.suggested)), &stale.revision, Default::default()
        ).await,
        Err(Error::Invalid(message)) if message.contains("Source API")
    ));
    for changed in [bound(credential), bound(Uuid::new_v4()), bindings()] {
        assert!(matches!(
            packages::update(
                &pool,
                &registry,
                SOURCE,
                target(Some(changed)),
                &checked.revision,
                Default::default()
            )
            .await,
            Err(Error::Conflict(_))
        ));
    }
    let missing = packages::review_update(
        &pool,
        &registry,
        SOURCE,
        target(Some(bound(Uuid::new_v4()))),
    )
    .await
    .unwrap();
    assert!(
        missing
            .preview
            .problems
            .iter()
            .any(|message| message.contains("Source API"))
    );
    packages::update(
        &pool,
        &registry,
        SOURCE,
        target(Some(checked.suggested)),
        &checked.revision,
        Default::default(),
    )
    .await
    .unwrap();
    let next = packages::review(&pool, &registry, SOURCE, PACKAGE, "")
        .await
        .unwrap();
    assert_eq!(
        next.test_bindings.unwrap().credentials,
        bound(credential).credentials
    );
    packages::publish(
        &pool,
        &registry,
        SOURCE,
        packages::Publish {
            table_access: Default::default(),
            package: PACKAGE,
            version: "",
            revision: &next.revision,
            bindings: next.suggested.unwrap(),
            actor: None,
        },
    )
    .await
    .unwrap();
    let deployed: Vec<String> = sqlx::query_scalar(
        "SELECT node->'config'->>'credential' FROM flow_package_releases r
         JOIN flows f ON f.tenant_id=r.tenant_id AND f.package_release_id=coalesce(r.active_deployment,r.id)
         CROSS JOIN LATERAL jsonb_array_elements(f.definition->'nodes') node
         WHERE r.tenant_id=$1 AND r.name=$2 AND r.deployment_of IS NULL AND NOT r.is_test AND node->>'id'='http'"
    ).bind(SOURCE).bind(PACKAGE).fetch_all(&pool).await.unwrap();
    assert_eq!(deployed, vec![production.to_string(); 2]);
    let text = packages::export(&pool, SOURCE, PACKAGE, "1.0.0")
        .await
        .unwrap();
    assert!(!text.contains(&production.to_string()));
    assert!(text.contains("wormation:credential:0"));
    let legacy = text.replace("wormation:credential:0", "rustmation:credential:0");
    packages::Artifact::decode(&legacy, &registry).unwrap();
    assert!(
        !text.contains("private-")
            && !text.contains("staging")
            && !text.contains(&credential.to_string())
    );

    let receiver = new_tenant(&pool).await;
    let receiver_credential = configure(&pool, receiver, "Source API").await;
    let mut unbound = bound(receiver_credential);
    unbound.credentials.clear();
    assert!(
        packages::install(&pool, &registry, receiver, &text, unbound, None)
            .await
            .is_err()
    );
    assert!(
        packages::install(&pool, &registry, receiver, &text, bound(credential), None)
            .await
            .is_err()
    );
    assert!(
        packages::catalog(&pool, receiver, "", 0)
            .await
            .unwrap()
            .is_empty()
    );
    let release = packages::install(
        &pool,
        &registry,
        receiver,
        &text,
        bound(receiver_credential),
        None,
    )
    .await
    .unwrap();
    let run = execute_parent(
        &pool,
        receiver,
        &release.release,
        json!({"orderId":1}),
        false,
    )
    .await;
    let outer = claim(&pool).await;
    assert_eq!(outer.id, run);
    assert_eq!(execute(&pool, outer).await, Outcome::Suspended);
    let entry = claim(&pool).await;
    assert_eq!(entry.variables.0, json!({"region":"private-region"}));
    assert_eq!(execute(&pool, entry).await, Outcome::Suspended);
    let helper = claim(&pool).await;
    assert_eq!(helper.variables.0, json!({"region":"private-region"}));
    assert_eq!(
        helper.definition.node("http").unwrap().config["credential"],
        receiver_credential.to_string()
    );
    finish(&pool, helper).await;
    finish(&pool, claim(&pool).await).await;
    finish(&pool, claim(&pool).await).await;
}
