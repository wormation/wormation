use serde_json::json;
use wormation_db::{
    DEFAULT_TENANT_ID as TENANT, PgPool, Uuid, flows,
    queue::{self, RunMode, Start},
    retention::{FlowSettings, FlowTimezone},
    subflows, triggers, versions,
};
use wormation_engine::FlowDefinition;
use wormation_triggers::{registrations, subflow::Target};

#[test]
fn preferences_are_portable_strings_and_runs_require_a_resolved_zone() {
    for zone in ["tenant", "Europe/Berlin", "UTC"] {
        let preference: FlowTimezone = zone.parse().unwrap();
        let settings: FlowSettings = serde_json::from_value(json!({"timezone":zone})).unwrap();
        assert_eq!(settings.timezone, Some(preference));
        assert_eq!(serde_json::to_value(&settings).unwrap()["timezone"], zone);
        assert_eq!(settings.run_timezone().is_err(), zone == "tenant");
    }
    let legacy: FlowSettings = serde_json::from_value(json!({})).unwrap();
    assert_eq!(legacy.run_timezone().unwrap().name(), "UTC");
    assert!(serde_json::from_value::<FlowSettings>(json!({"timezone":"Wrong/City"})).is_err());
}

async fn set_zone(pool: &PgPool, zone: &str) {
    sqlx::query("UPDATE tenants SET timezone=$2 WHERE id=$1")
        .bind(TENANT)
        .bind(zone)
        .execute(pool)
        .await
        .unwrap();
}

async fn save(
    pool: &PgPool,
    tenant: Uuid,
    definition: &FlowDefinition,
    zone: Option<&str>,
) -> flows::FlowRow {
    let settings = FlowSettings {
        timezone: zone.map(|s| s.parse().unwrap()),
        ..Default::default()
    };
    flows::save(
        pool,
        tenant,
        flows::Save {
            id: None,
            name: "Timezone fixture",
            definition,
            enabled: true,
            settings: Some(&settings),
            credentials: &[],
            registrations: &registrations(definition).unwrap(),
        },
    )
    .await
    .unwrap()
    .unwrap()
}

async fn start(pool: &PgPool, flow: &flows::FlowRow, mode: RunMode) -> Uuid {
    queue::enqueue(
        pool,
        flow.tenant_id,
        flow.id,
        Start::new("manual", mode),
        &json!({}),
        None,
    )
    .await
    .unwrap()
    .unwrap()
}

async fn run_zone(pool: &PgPool, tenant: Uuid, id: Uuid) -> String {
    sqlx::query_scalar(
        "SELECT coalesce(settings->>'timezone','UTC') FROM runs WHERE tenant_id=$1 AND id=$2",
    )
    .bind(tenant)
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn draft_defaults_are_tenant_scoped_and_original_retries_reuse_the_snapshot(pool: PgPool) {
    set_zone(&pool, "Europe/Berlin").await;
    let other: Uuid = sqlx::query_scalar("INSERT INTO tenants (slug,name,timezone) VALUES ('other','Other','Asia/Tokyo') RETURNING id")
        .fetch_one(&pool).await.unwrap();
    for (tenant, preference, expected) in [
        (other, Some("tenant"), "Asia/Tokyo"),
        (TENANT, None, "UTC"),
        (TENANT, Some("UTC"), "UTC"),
        (TENANT, Some("America/New_York"), "America/New_York"),
    ] {
        let flow = save(&pool, tenant, &FlowDefinition::default(), preference).await;
        for mode in [RunMode::Manual, RunMode::Trigger] {
            let run = start(&pool, &flow, mode).await;
            assert_eq!(run_zone(&pool, tenant, run).await, expected);
        }
    }
    let flow = save(&pool, TENANT, &FlowDefinition::default(), Some("tenant")).await;
    let run = start(&pool, &flow, RunMode::Manual).await;
    set_zone(&pool, "Pacific/Auckland").await;
    assert_eq!(run_zone(&pool, TENANT, run).await, "Europe/Berlin");
    sqlx::query("UPDATE runs SET status='failed',finished_at=now() WHERE tenant_id=$1 AND id=$2")
        .bind(TENANT)
        .bind(run)
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        queue::retry(&pool, TENANT, run, true, true).await.unwrap(),
        queue::RetryResult::ChangedDefinition
    ));
    for (resume, saved, expected) in [
        (true, false, "Europe/Berlin"),
        (false, false, "Europe/Berlin"),
        (false, true, "Pacific/Auckland"),
    ] {
        let queue::RetryResult::Queued(id) = queue::retry(&pool, TENANT, run, resume, saved)
            .await
            .unwrap()
        else {
            panic!("retry rejected")
        };
        assert_eq!(run_zone(&pool, TENANT, id).await, expected);
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn legacy_utc_run_can_resume_after_saving_explicit_utc(pool: PgPool) {
    set_zone(&pool, "Europe/Berlin").await;
    let definition = FlowDefinition::default();
    let flow = save(&pool, TENANT, &definition, None).await;
    let run = start(&pool, &flow, RunMode::Manual).await;
    sqlx::query("UPDATE runs SET status='failed',finished_at=now() WHERE tenant_id=$1 AND id=$2")
        .bind(TENANT)
        .bind(run)
        .execute(&pool)
        .await
        .unwrap();
    let settings = FlowSettings {
        timezone: Some("UTC".parse().unwrap()),
        ..Default::default()
    };
    flows::save(
        &pool,
        TENANT,
        flows::Save {
            id: Some(flow.id),
            name: &flow.name,
            definition: &definition,
            enabled: true,
            settings: Some(&settings),
            credentials: &[],
            registrations: &[],
        },
    )
    .await
    .unwrap()
    .unwrap();
    let queue::RetryResult::Queued(id) =
        queue::retry(&pool, TENANT, run, true, true).await.unwrap()
    else {
        panic!("explicit UTC should match the legacy snapshot")
    };
    assert_eq!(run_zone(&pool, TENANT, id).await, "UTC");
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn manual_and_published_subflows_use_the_target_flows_zone(pool: PgPool) {
    set_zone(&pool, "Europe/Berlin").await;
    let definition = serde_json::from_value(json!({
        "nodes":[{"id":"input","type":"trigger.subflow","config":{}}],"edges":[]
    }))
    .unwrap();
    let child = save(&pool, TENANT, &definition, Some("tenant")).await;
    let caller = save(&pool, TENANT, &FlowDefinition::default(), Some("UTC")).await;
    set_zone(&pool, "Asia/Tokyo").await;
    let parent = start(&pool, &caller, RunMode::Manual).await;
    let run = queue::claim_next(&pool, "fixture").await.unwrap().unwrap();
    assert_eq!(run.id, parent);
    for (node, target, expected) in [
        ("draft", Target::Flow(child.id), "Asia/Tokyo"),
        ("live", Target::PublishedFlow(child.id), "Europe/Berlin"),
    ] {
        let result = subflows::dispatch(
            &pool,
            subflows::Call {
                claim: run.claim(),
                tenant: TENANT,
                node,
                key: node,
                attempt: 1,
                target: &target,
                inputs: &[json!({})],
                wait: false,
                deadline: None,
                byte_limit: 1024,
            },
        )
        .await
        .unwrap();
        let subflows::Dispatch::ChildIds(ids) = result else {
            panic!("expected a queued child")
        };
        assert_eq!(run_zone(&pool, TENANT, ids[0]).await, expected);
    }
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn only_reviewed_publication_moves_the_inherited_schedule_and_its_runs(pool: PgPool) {
    set_zone(&pool, "Europe/Berlin").await;
    let definition: FlowDefinition = serde_json::from_value(json!({"nodes":[
        {"id":"local","type":"trigger.cron","config":{"expression":"0 9 * * *"}},
        {"id":"fixed","type":"trigger.cron","config":{"expression":"0 9 * * *","timezone":"UTC"}}
    ],"edges":[]}))
    .unwrap();
    let flow = save(&pool, TENANT, &definition, Some("tenant")).await;
    let regs = registrations(&definition).unwrap();
    let id = flow.id;
    let zones = || async {
        sqlx::query_scalar::<_, String>("SELECT config->>'timezone' FROM trigger_registrations WHERE tenant_id=$1 AND flow_id=$2 ORDER BY node_id")
            .bind(TENANT).bind(id).fetch_all(&pool).await.unwrap()
    };
    assert_eq!(zones().await, ["UTC", "Europe/Berlin"]);
    set_zone(&pool, "America/New_York").await;
    let draft = start(&pool, &flow, RunMode::Manual).await;
    assert_eq!(run_zone(&pool, TENANT, draft).await, "America/New_York");
    let inactive = versions::set_active(&pool, &flow, None, false, &regs)
        .await
        .unwrap()
        .unwrap();
    versions::set_active(&pool, &inactive, None, true, &regs)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(zones().await, ["UTC", "Europe/Berlin"]);
    sqlx::query("UPDATE trigger_registrations SET next_fire_at=now() WHERE tenant_id=$1 AND flow_id=$2 AND node_id='local'")
        .bind(TENANT).bind(id).execute(&pool).await.unwrap();
    assert_eq!(triggers::fire_due(&pool).await.unwrap(), 1);
    let scheduled: (String,String) = sqlx::query_as(
        "SELECT input->>'timezone',settings->>'timezone' FROM runs WHERE tenant_id=$1 AND flow_id=$2 AND trigger='cron'"
    ).bind(TENANT).bind(id).fetch_one(&pool).await.unwrap();
    assert_eq!(scheduled, ("Europe/Berlin".into(), "Europe/Berlin".into()));
    let publish = || versions::Publish {
        flow: id,
        draft_version: 1,
        published_version: Some(1),
        actor: None,
        registrations: &regs,
        credentials: &[],
        table_authority: Default::default(),
    };
    assert!(
        versions::publish_reviewed(&pool, TENANT, publish(), Some("Europe/Berlin"))
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        versions::publish(&pool, TENANT, publish())
            .await
            .unwrap()
            .unwrap()
            .draft_version,
        1
    );
    let next = versions::publish_reviewed(&pool, TENANT, publish(), Some("America/New_York"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!((next.draft_version, next.published_version), (2, Some(2)));
    assert_eq!(zones().await, ["UTC", "America/New_York"]);
    for (version, zone) in [(1, "Europe/Berlin"), (2, "America/New_York")] {
        let revision = versions::get(&pool, TENANT, id, version)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(revision.published_timezone.as_deref(), Some(zone));
        assert_eq!(revision.settings.timezone, Some(FlowTimezone::Tenant));
    }
    let run = start(&pool, &next, RunMode::Trigger).await;
    assert_eq!(run_zone(&pool, TENANT, run).await, "America/New_York");
}
