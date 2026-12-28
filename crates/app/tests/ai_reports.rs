use serde_json::json;
use wormation_ai::{
    Usage,
    inventory::{Detail, notice, provider},
};
use wormation_app::ai_reports::{Query, View, read};
use wormation_db::{DEFAULT_TENANT_ID as tenant, PgPool, Uuid, ai, queue::Claim};

#[test]
fn exact_endpoints_not_aliases_and_shutdown_boundary() {
    assert_eq!(provider("openAiApi", ""), "OpenAI");
    let proxy = provider("openAiApi", "https://api.openai.com.example/v1");
    assert!(notice(proxy, "gpt-4o", "2027-01-14").is_none());
    assert!(notice("OpenAI", "gpt-4o-alias", "2027-01-14").is_none());
    assert_eq!(
        notice("OpenAI", "gpt-4o", "2027-01-13").unwrap().status,
        "Deprecated"
    );
    assert_eq!(
        notice("OpenAI", "gpt-4o", "2027-01-14").unwrap().status,
        "Retired"
    );
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn configured_and_recorded_models(pool: PgPool) {
    ai::start_reporting(&pool).await.unwrap();
    let key:Uuid=sqlx::query_scalar("INSERT INTO credentials(id,tenant_id,name,type,sealed_fields,key_id,public_meta)
        VALUES(gen_random_uuid(),$1,'Support','openAiApi','{}','test','{\"model\":\"text-v2\"}') RETURNING id")
        .bind(tenant).fetch_one(&pool).await.unwrap();
    let definition = |model: &str| {
        json!({"nodes":[
            {"type":"ai.chat","id":"answer","name":"Answer","config":{"credential":key,"model":model,"prompt":"PRIVATE"}},
            {"type":"ai.embed","id":"search","disabled":true,"config":{"credential":key}},
            {"type":"ai.agent","id":"agent","config":{"credential":key,"model":"{{ PRIVATE }}"}}
        ]})
    };
    let flow:Uuid=sqlx::query_scalar("WITH saved AS (
        INSERT INTO flows(tenant_id,name,definition,draft_version,published_version,enabled)
        VALUES($1,'Inbox',$2,2,1,true) RETURNING *)
        INSERT INTO flow_versions(tenant_id,flow_id,version,name,definition,settings)
        SELECT tenant_id,id,n,name,CASE WHEN n=1 THEN $3 ELSE definition END,settings FROM saved,generate_series(1,2) n RETURNING flow_id")
        .bind(tenant).bind(definition("")).bind(definition("text-v1")).fetch_one(&pool).await.unwrap();
    sqlx::query("INSERT INTO flow_credentials(tenant_id,flow_id,credential_id,draft,published) VALUES($1,$2,$3,true,true)")
        .bind(tenant).bind(flow).bind(key).execute(&pool).await.unwrap();
    let id:Uuid=sqlx::query_scalar("WITH started AS (INSERT INTO runs(tenant_id,flow_id,trigger,mode,input,definition,status,attempts)
        VALUES($1,$2,'test','trigger','{}',$3,'running',1) RETURNING id)
        INSERT INTO node_runs(tenant_id,run_id,node_id,status) SELECT $1,id,'answer','running' FROM started RETURNING run_id")
        .bind(tenant).bind(flow).bind(definition("text-v1")).fetch_one(&pool).await.unwrap();
    let mut usage = Usage::default();
    for (cost, reported) in [
        (Some(842), true),
        (Some(0), true),
        (Some(158), false),
        (None, false),
    ] {
        usage.add(Usage {
            model: "gateway-response".into(),
            input_tokens: 8,
            output_tokens: 2,
            cost_micros: cost,
            detail: Some(Detail {
                credential: key,
                provider: "OpenAI",
                requested: "text-v1".into(),
                requests: 1,
                priced: cost.is_some().into(),
                reported: reported.into(),
                reported_micros: if reported { cost.unwrap() } else { 0 },
            }),
        });
    }
    for attempt in [0, 1] {
        assert_eq!(
            ai::record_usage(&pool, tenant, Claim { id, attempt }, "answer", &usage)
                .await
                .unwrap(),
            attempt == 1
        );
    }
    let before = read(&pool, tenant, View::Overview, Query::default())
        .await
        .unwrap();
    let totals = before.activity.totals;
    assert_eq!(
        (
            totals.requests,
            totals.priced,
            totals.reported,
            totals.estimated
        ),
        (4, 3, 2, 1)
    );
    assert_eq!(
        (
            totals.cost_micros,
            totals.reported_micros,
            totals.estimated_micros
        ),
        (1000, 842, 158)
    );
    let month = before.month.unwrap();
    assert!(!month.incomplete_sources);
    assert_eq!(
        (
            month.cost_micros.as_str(),
            month.reported_micros.as_str(),
            month.estimated_micros.as_str()
        ),
        ("1000", "842", "158")
    );
    // A worker without cost attribution records one more request during rollout.
    sqlx::query("SELECT record_ai_totals($1,$2,'draft',$3,'OpenAI','text-v2',1,1,2,1,7)")
        .bind(tenant)
        .bind(flow)
        .bind(key)
        .execute(&pool)
        .await
        .unwrap();
    let overview = read(&pool, tenant, View::Overview, Query::default())
        .await
        .unwrap();
    assert_eq!(
        (overview.flows, overview.models, overview.unresolved),
        (1, 2, 1)
    );
    let month = overview.month.unwrap();
    assert_eq!(month.input_tokens, "34");
    assert_eq!(month.cost_micros, "1007");
    assert!(month.incomplete_sources);
    let models = read(
        &pool,
        tenant,
        View::Models,
        Query {
            limit: 1,
            ..Default::default()
        },
    )
    .await
    .unwrap()
    .activity;
    assert_eq!(models.count, 3);
    assert_eq!(models.totals.requests, 5);
    assert_eq!(models.totals.cost_micros, 1007);
    assert_eq!(models.totals.reported_micros, 842);
    assert_eq!(models.totals.estimated_micros, 158);
    assert_eq!(models.rows[0].model, "text-v1");
    assert_eq!(models.rows[0].totals.requests, 4);
    assert_eq!(models.rows[0].totals.priced, 3);
    for (model, count) in [("text-v1", 1), ("text-v2", 2)] {
        let refs = read(
            &pool,
            tenant,
            View::References,
            Query {
                provider: "OpenAI".into(),
                model: model.into(),
                credential_id: key.to_string(),
                group_by: "node".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .activity;
        assert_eq!(refs.rows.len(), count);
        assert_eq!(refs.rows[0].draft, model == "text-v2");
        assert!(!serde_json::to_string(&refs).unwrap().contains("PRIVATE"));
    }
    let foreign = read(&pool, Uuid::new_v4(), View::Usage, Query::default())
        .await
        .unwrap();
    assert_eq!(foreign.activity.count, 0);
    let published = read(
        &pool,
        tenant,
        View::References,
        Query {
            model: "text-v2".into(),
            provider: "OpenAI".into(),
            credential_id: key.to_string(),
            state: "published".into(),
            group_by: "node".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap()
    .activity;
    assert_eq!(published.rows.len(), 1);
    assert!(published.rows[0].disabled && published.rows[0].draft);
    assert_eq!(published.rows[0].published, 1);
    sqlx::query("UPDATE flows SET published_version=draft_version WHERE tenant_id=$1 AND id=$2")
        .bind(tenant)
        .bind(flow)
        .execute(&pool)
        .await
        .unwrap();
    let historical = read(
        &pool,
        tenant,
        View::Models,
        Query {
            state: "history".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap()
    .activity;
    assert_eq!(historical.count, 1);
    assert_eq!(historical.rows[0].model, "text-v1");
    assert_eq!(historical.totals.requests, 4);
    sqlx::query("UPDATE ai_usage_monthly SET input_tokens=input_tokens+1 WHERE tenant_id=$1")
        .bind(tenant)
        .execute(&pool)
        .await
        .unwrap();
    let partial = read(
        &pool,
        tenant,
        View::Usage,
        Query {
            group_by: "day".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap()
    .activity;
    assert!(partial.partial);
    assert_eq!(partial.rows[0].totals.requests, 5);
    let agent = ai::Agent {
        tenant,
        flow,
        claim: Claim { id, attempt: 1 },
        node: "answer",
        attempt: 1,
    };
    let step = wormation_ai::Step {
        message: wormation_ai::Message::Assistant {
            text: "PRIVATE".into(),
            calls: vec![],
        },
        created_at: chrono::Utc::now(),
        usage: Some(usage),
        tool: None,
    };
    for expected in [true, false] {
        assert_eq!(agent.append(&pool, 0, 0, &step).await.unwrap(), expected);
    }
    let recorded = read(&pool, tenant, View::Usage, Query::default())
        .await
        .unwrap()
        .activity;
    assert_eq!(recorded.totals.requests, 9);
    assert_eq!(recorded.totals.reported_micros, 1684);
    assert!(
        !serde_json::to_string(&recorded)
            .unwrap()
            .contains("PRIVATE")
    );
    sqlx::query("UPDATE ai_usage_daily SET day=day-500 WHERE tenant_id=$1")
        .bind(tenant)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(ai::prune_daily(&pool).await.unwrap(), 2);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn cutover_and_deleted_credentials_keep_sources_and_tenants_separate(pool: PgPool) {
    let key = Uuid::new_v4();
    let second: Uuid = sqlx::query_scalar(
        "INSERT INTO tenants(slug,name) VALUES ('secondary','Secondary') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let empty = read(&pool, tenant, View::Usage, Query::default())
        .await
        .unwrap()
        .activity;
    assert!(empty.unavailable);
    ai::start_reporting(&pool).await.unwrap();
    ai::start_reporting(&pool).await.unwrap();
    let today = chrono::Utc::now().date_naive();
    let day = |day: chrono::NaiveDate| Query {
        start: day.to_string(),
        end: day.to_string(),
        ..Default::default()
    };
    let zero = read(&pool, tenant, View::Usage, day(today))
        .await
        .unwrap()
        .activity;
    assert!(!zero.unavailable && !zero.partial && zero.count == 0);
    assert!(
        read(&pool, tenant, View::Usage, day(today.pred_opt().unwrap()))
            .await
            .unwrap()
            .activity
            .unavailable
    );
    assert!(
        read(
            &pool,
            tenant,
            View::Usage,
            Query {
                start: "2026-01-01".into(),
                end: "2026-04-04".into(),
                ..Default::default()
            }
        )
        .await
        .is_err()
    );
    for t in [tenant, second] {
        sqlx::query(
            "INSERT INTO credentials(id,tenant_id,name,type,sealed_fields,key_id,public_meta)
            VALUES($1,$2,'Support','openAiApi','{}','test','{}')",
        )
        .bind(key)
        .bind(t)
        .execute(&pool)
        .await
        .unwrap();
        for source in ["preview", "assistant", "preview"] {
            sqlx::query("SELECT record_ai_totals($1,NULL,$2,$3,'OpenAI','gpt-4',1,1,7,3,100)")
                .bind(t)
                .bind(source)
                .bind(key)
                .execute(&pool)
                .await
                .unwrap();
        }
    }
    sqlx::query("DELETE FROM credentials WHERE tenant_id=$1 AND id=$2")
        .bind(tenant)
        .bind(key)
        .execute(&pool)
        .await
        .unwrap();
    for (t, name) in [(tenant, "Unavailable credential"), (second, "Support")] {
        let report = read(
            &pool,
            t,
            View::Usage,
            Query {
                group_by: "credential".into(),
                ..day(today)
            },
        )
        .await
        .unwrap()
        .activity;
        assert_eq!(report.rows[0].credential_name, name);
        assert_eq!(
            (
                report.totals.requests,
                report.totals.input_tokens,
                report.totals.cost_micros
            ),
            (3, 21, 300)
        );
        assert!(!report.partial);
    }
    let refs = read(
        &pool,
        tenant,
        View::References,
        Query {
            provider: "OpenAI".into(),
            model: "gpt-4".into(),
            credential_id: key.to_string(),
            group_by: "node".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap()
    .activity;
    assert_eq!(refs.rows.len(), 2);
    assert!(
        refs.rows
            .iter()
            .all(|r| r.flow_id.is_empty() && r.history_only)
    );
    assert_eq!(refs.rows[0].source, "assistant");
    assert_eq!(refs.rows[1].source, "preview");
    assert_eq!(refs.rows[1].totals.requests, 2);
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn inventory_includes_package_members_and_assistant_but_excludes_test_snapshots(
    pool: PgPool,
) {
    let credential = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO credentials(id,tenant_id,name,type,sealed_fields,key_id,public_meta)
        VALUES($1,$2,'Support','openAiApi','{}','test','{}')",
    )
    .bind(credential)
    .bind(tenant)
    .execute(&pool)
    .await
    .unwrap();
    wormation_db::assistant::save_settings(
        &pool,
        tenant,
        &wormation_db::assistant::Settings {
            enabled: true,
            credential_id: Some(credential),
            model: "assistant-model".into(),
            include_run_data: false,
        },
    )
    .await
    .unwrap();
    let member = Uuid::new_v4();
    for (model, version, test) in [
        ("draft-model", None, false),
        ("gpt-4", Some("1.0.0"), false),
        ("test-model", Some("test"), true),
    ] {
        let release: Option<Uuid> = if let Some(version) = version {
            Some(sqlx::query_scalar("INSERT INTO flow_package_releases
                (tenant_id,name,version,digest,major,minor,patch,summary,artifact,environment,variables,is_test)
                VALUES ($1,'inbox',$2,'fixture',1,0,0,'{}','{}','dev','{}',$3) RETURNING id")
                .bind(tenant).bind(version).bind(test).fetch_one(&pool).await.unwrap())
        } else {
            None
        };
        let body = json!({"nodes":[{"id":"answer","type":"ai.chat","config":{"credential":credential,"model":model}}]});
        sqlx::query("WITH saved AS (
            INSERT INTO flows(tenant_id,name,definition,enabled,package_name,package_member_key,package_release_id)
            VALUES($1,'Answer',$2,false,'inbox',$3,$4) RETURNING *)
            INSERT INTO flow_versions(tenant_id,flow_id,version,name,definition,settings)
            SELECT tenant_id,id,draft_version,name,definition,settings FROM saved")
            .bind(tenant).bind(body).bind(member).bind(release).execute(&pool).await.unwrap();
    }
    let body =
        json!({"nodes":[{"id":"decision","type":"ai.decide","config":{"credential":credential}}]});
    let archived: Uuid = sqlx::query_scalar(
        "WITH saved AS (INSERT INTO flows(tenant_id,name,definition,enabled)
        VALUES($1,'Archived',$2,false) RETURNING *)
        INSERT INTO flow_versions(tenant_id,flow_id,version,name,definition,settings)
        SELECT tenant_id,id,draft_version,name,definition,settings FROM saved RETURNING flow_id",
    )
    .bind(tenant)
    .bind(body)
    .fetch_one(&pool)
    .await
    .unwrap();
    wormation_db::workflow_archive::set_archived(&pool, tenant, archived, None, true)
        .await
        .unwrap();
    let overview = read(&pool, tenant, View::Overview, Query::default())
        .await
        .unwrap();
    assert_eq!(
        (overview.models, overview.flows, overview.unresolved),
        (3, 2, 0)
    );
    assert_eq!(overview.assistant_model, "assistant-model");
    let refs = read(
        &pool,
        tenant,
        View::References,
        Query {
            provider: "OpenAI".into(),
            model: "gpt-4".into(),
            group_by: "node".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap()
    .activity;
    assert_eq!(refs.rows[0].package, format!("inbox · 1.0.0 · {member}"));
    assert!(!refs.rows[0].inactive);
    let models = read(
        &pool,
        tenant,
        View::Models,
        Query {
            archived: true,
            ..Default::default()
        },
    )
    .await
    .unwrap()
    .activity;
    assert_eq!(models.count, 4);
    assert!(models.rows.iter().any(|r| r.unresolved));
    assert!(!models.rows.iter().any(|r| r.model == "test-model"));
}
