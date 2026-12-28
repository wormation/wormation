use super::*;
use serde_json::Value;
use std::collections::BTreeSet;
use wormation_app::plugin_replacement::RELEASES;
use wormation_db::{DEFAULT_TENANT_ID as FIRST, PgPool};
use wormation_nodes::Registry;

fn registry(pool: PgPool) -> Registry {
    let mut registry = Registry::with_builtins(&Default::default());
    wormation_integrations::register(&mut registry, pool, Default::default(), &Default::default());
    registry.enable_versioned_writes();
    registry
}

#[tokio::test]
async fn retired_actions_remain_reserved_without_executors() {
    let mut registry = registry(
        sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://localhost/unused")
            .unwrap(),
    );
    let packages: BTreeSet<_> = inventory::retired().map(|(_, package)| package).collect();
    let kinds: BTreeSet<_> = inventory::retired().map(|(kind, _)| kind).collect();
    assert!(
        registry
            .capabilities()
            .into_iter()
            .all(|key| !kinds.contains(key.split('@').next().unwrap()))
    );
    assert!(registry.get("integration.graphql").is_some());
    inventory::reserve_retired(&mut registry);
    let mut keys = vec![];
    for kind in &kinds {
        assert!(registry.unavailable(kind).unwrap().contains("was removed"));
        for version in (1..).take_while(|&v| inventory::candidate(kind, v)) {
            assert!(registry.lookup(kind, Some(version)).is_none());
            keys.push(format!("{kind}@{version}"));
        }
    }
    assert_eq!((packages.len(), kinds.len(), keys.len()), (20, 22, 23));
    validate(&keys).unwrap();
    for bad in [
        "integration.slack",
        "integration.slack@3",
        "integration.slack@01",
        "core.http@1",
        RELEASES[0].target,
    ] {
        assert!(validate(&[bad.into()]).is_err());
    }
}

async fn save(pool: &PgPool, tenant: Uuid, nodes: Value) -> Uuid {
    sqlx::query_scalar(
        "WITH f AS (INSERT INTO flows(tenant_id,name,definition,enabled,published_version)
          VALUES ($1,'inventory',$2,false,1) RETURNING id)
         INSERT INTO flow_versions(tenant_id,flow_id,version,name,definition,settings)
          SELECT $1,id,1,'publication',$2,'{}' FROM f RETURNING flow_id",
    )
    .bind(tenant)
    .bind(json!({"nodes":nodes}))
    .fetch_one(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn explicit_behaviors_and_artifact_pins_never_coalesce(pool: PgPool) {
    let registry = registry(pool.clone());
    // Test listeners accept versioned graphs even on a legacy test database.
    let flow = save(&pool, FIRST, json!([{"id":"start","type":"trigger.start"}])).await;
    let (versioned, _) = inventory::retired()
        .find(|(kind, _)| inventory::candidate(kind, 2))
        .unwrap();
    let graph = json!({"nodes":[
        {"id":"old","type":versioned},
        {"id":"v1","type":versioned,"behaviorVersion":1},
        {"id":"v2","type":versioned,"behaviorVersion":2},
        {"id":"future","type":versioned,"behaviorVersion":3},
        {"id":"strava","type":"trigger.stravaActivity"},
        {"id":"pin","type":RELEASES[0].target}
    ]});
    sqlx::query("WITH u AS (INSERT INTO users(tenant_id,email,password_hash) VALUES($1,'version@example.org','unused') RETURNING id)
        INSERT INTO webhook_listeners(tenant_id,flow_id,user_id,node_id,token_hash,config,definition)
        SELECT $1,$2,id,'test','unused','{}',$3 FROM u")
        .bind(FIRST).bind(flow).bind(&graph).execute(&pool).await.unwrap();
    let page = inventory::list(&pool, &registry, FIRST, "").await.unwrap();
    let rows: Vec<_> = page
        .references
        .iter()
        .map(|r| (r.status, r.behavior, r.implicit))
        .collect();
    assert_eq!(
        rows,
        vec![
            ("blocked", Some(1), true),
            ("blocked", Some(1), false),
            ("blocked", Some(2), false),
            ("incomplete", Some(3), false),
            ("blocked", Some(1), true),
            ("artifact", None, false)
        ]
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn inventory_is_scoped_paged_and_snapshot_consistent(pool: PgPool) {
    let registry = registry(pool.clone());
    let other: Uuid =
        sqlx::query_scalar("INSERT INTO tenants(slug,name) VALUES ('other','Other') RETURNING id")
            .fetch_one(&pool)
            .await
            .unwrap();
    let nodes: Vec<_> = (0..70)
        .map(|i| {
            json!({
                "type":"integration.googleCalendar","id":format!("n{i}"),"disabled":true,
                "config":{"credential":"PRIVATE","nodes":[{"type":"integration.slack","id":"fake"}]}
            })
        })
        .collect();
    let flow = save(&pool, FIRST, json!(nodes)).await;
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await
        .unwrap();
    let mut page = inventory::page(&mut tx, &registry, FIRST, "")
        .await
        .unwrap();
    assert_eq!(page.references.len(), 32);
    assert!(
        inventory::list(&pool, &registry, other, &page.next_cursor)
            .await
            .is_err()
    );
    assert!(
        inventory::list(&pool, &registry, other, "")
            .await
            .unwrap()
            .references
            .is_empty()
    );
    wormation_db::flows::save(
        &pool,
        FIRST,
        wormation_db::flows::Save {
            id: Some(flow),
            name: "Changed draft",
            definition: &serde_json::from_value(
                json!({"nodes":[{"id":"changed","type":"integration.slack"}]}),
            )
            .unwrap(),
            enabled: false,
            credentials: &[],
            registrations: &[],
            settings: None,
        },
    )
    .await
    .unwrap()
    .unwrap();
    let mut found = BTreeSet::new();
    loop {
        assert!(!serde_json::to_string(&page).unwrap().contains("PRIVATE"));
        for r in page.references {
            assert!(r.implicit && r.behavior == Some(1));
            assert_eq!(r.editable, r.source == "draft");
            assert!(matches!(r.source.as_str(), "draft" | "published"));
            assert!(found.insert((r.source, r.node_id)));
        }
        if page.next_cursor.is_empty() {
            break;
        }
        page = inventory::page(&mut tx, &registry, FIRST, &page.next_cursor)
            .await
            .unwrap();
    }
    assert_eq!(found.len(), 140);
    tx.commit().await.unwrap();
    sqlx::query("UPDATE flows SET archive_id=gen_random_uuid(), archived_at=now() WHERE tenant_id=$1 AND id=$2")
        .bind(FIRST).bind(flow).execute(&pool).await.unwrap();
    let fresh = inventory::list(&pool, &registry, FIRST, "").await.unwrap();
    let draft = &fresh.references[0];
    assert_eq!(draft.source, "archived");
    assert!(!draft.editable);
    assert_eq!(draft.node_id, "changed");
    assert_eq!(draft.revision, "2");
    assert_eq!(fresh.references[1].source, "published");
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn retained_versions_runs_listeners_and_artifacts_block_independently(pool: PgPool) {
    let registry = registry(pool.clone());
    let flow = save(&pool, FIRST, json!([{"id":"start","type":"trigger.start"}])).await;
    let native = json!({"nodes":[{"id":"legacy","type":"integration.slack"}]});
    sqlx::query(
        "INSERT INTO flow_versions(tenant_id,flow_id,version,name,definition,settings)
                 VALUES ($1,$2,2,'history',$3,'{}')",
    )
    .bind(FIRST)
    .bind(flow)
    .bind(&native)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO runs(tenant_id,flow_id,trigger,mode,status,definition)
        SELECT $1,$2,'manual','manual',s::run_status,$3 FROM unnest(ARRAY['waiting','failed','queued','running','succeeded']) s")
        .bind(FIRST).bind(flow).bind(&native).execute(&pool).await.unwrap();
    let child: Uuid = sqlx::query_scalar(
        "INSERT INTO runs(tenant_id,flow_id,trigger,mode,status,definition,
        parent_run_id,parent_node_id,parent_ordinal,depth,awaited_by_parent)
        SELECT tenant_id,flow_id,'subflow','manual','waiting',definition,id,'call',0,1,true
        FROM runs WHERE tenant_id=$1 AND status='waiting' RETURNING id",
    )
    .bind(FIRST)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query("WITH u AS (INSERT INTO users(tenant_id,email,password_hash) VALUES($1,'listener@example.org','unused') RETURNING id)
        INSERT INTO webhook_listeners(tenant_id,flow_id,user_id,node_id,token_hash,config,definition)
        SELECT $1,$2,id,'test','unused','{}',$3 FROM u")
        .bind(FIRST).bind(flow).bind(&native).execute(&pool).await.unwrap();
    let member = Uuid::new_v4();
    let schema = json!({"type":"object","properties":{},"required":[]});
    let artifact = json!({
        "format":1,"package":"acme/messages","version":"1.0.0",
        "draft":{"title":"Messages","entries":{"send":{
            "title":"Send","description":"","member":member,"trigger_node":"start",
            "result_node":"notify","result_port":"main","output":schema
        }}},
        "inputs":{"send":schema},"node_types":["trigger.subflow","integration.slack"],"dependencies":[],
        "members":[{"key":member,"name":"Send","credentials":[],"settings":{},"definition":{
            "nodes":[{"id":"start","type":"trigger.subflow","config":{}},
                     {"id":"notify","type":"integration.slack","config":{}}],
            "edges":[{"from":"start","to":"notify"}]
        }}]
    }).to_string();
    wormation_app::packages::Artifact::decode(&artifact, &registry).unwrap();
    sqlx::query("INSERT INTO flow_package_releases
        (tenant_id,name,version,digest,major,minor,patch,summary,artifact,environment,variables)
        VALUES ($1,'acme/messages','1.0.0',encode(sha256(convert_to($2,'UTF8')),'hex'),1,0,0,'{}',$2,'default','{}')")
        .bind(FIRST).bind(&artifact).execute(&pool).await.unwrap();
    let page = inventory::list(&pool, &registry, FIRST, "").await.unwrap();
    assert!(
        page.references
            .iter()
            .all(|r| !r.editable && r.status == "blocked")
    );
    let sources: BTreeSet<_> = page.references.iter().map(|r| r.source.as_str()).collect();
    assert_eq!(
        sources,
        BTreeSet::from([
            "history",
            "listener",
            "package",
            "run:waiting",
            "run:failed",
            "run:queued",
            "run:running",
            "run:succeeded"
        ])
    );
    assert!(page.references.iter().any(|r| r.member == Some(member)));
    assert!(
        page.references
            .iter()
            .any(|r| r.object_id == child && r.source == "run:waiting")
    );
    let total: i64 = sqlx::query_scalar(
        "SELECT sum(uses)::bigint FROM node_behavior_references($1) WHERE kind='integration.slack'",
    )
    .bind(FIRST)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(total, 9);
    sqlx::query("WITH f AS (INSERT INTO flows(tenant_id,name,definition,enabled,package_name,package_member_key,package_release_id)
        SELECT tenant_id,'member',$2,false,name,$3,CASE WHEN snapshot THEN id END
        FROM flow_package_releases CROSS JOIN unnest(ARRAY[true,false]) snapshot WHERE tenant_id=$1 RETURNING *)
        INSERT INTO flow_versions(tenant_id,flow_id,version,name,definition,settings)
        SELECT tenant_id,id,1,name,definition,settings FROM f")
        .bind(FIRST).bind(&native).bind(member).execute(&pool).await.unwrap();
    let page = inventory::list(&pool, &registry, FIRST, "").await.unwrap();
    assert!(
        page.references
            .iter()
            .any(|r| r.editable && r.source == "package-draft")
    );
    assert!(
        page.references
            .iter()
            .any(|r| !r.editable && r.source == "release-member")
    );
    sqlx::query(
        "UPDATE flow_package_releases SET artifact='PRIVATE broken JSON' WHERE tenant_id=$1",
    )
    .bind(FIRST)
    .execute(&pool)
    .await
    .unwrap();
    let page = inventory::list(&pool, &registry, FIRST, "").await.unwrap();
    assert!(
        page.references
            .iter()
            .any(|r| r.source == "package" && r.status == "incomplete")
    );
    assert!(!serde_json::to_string(&page).unwrap().contains("PRIVATE"));
}
