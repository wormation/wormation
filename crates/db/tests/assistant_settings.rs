use wormation_db::{MIGRATOR, PgPool, Uuid, assistant};

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn palette_jobs_share_capacity_and_usage(pool: PgPool) {
    use assistant::{JobKind, Submission};
    let tenant = wormation_db::DEFAULT_TENANT_ID;
    let user:Uuid=sqlx::query_scalar("INSERT INTO users(tenant_id,email,password_hash) VALUES($1,'palette@test.invalid','unused') RETURNING id").bind(tenant).fetch_one(&pool).await.unwrap();
    let credential:Uuid=sqlx::query_scalar("INSERT INTO credentials (id,tenant_id,name,type,sealed_fields,key_id,public_meta) VALUES(gen_random_uuid(),$1,'AI','openAiApi','{}','test','{}') RETURNING id").bind(tenant).fetch_one(&pool).await.unwrap();
    assistant::save_settings(
        &pool,
        tenant,
        &assistant::Settings {
            credential_id: Some(credential),
            model: "fixture".into(),
            enabled: true,
            include_run_data: false,
        },
    )
    .await
    .unwrap();
    let submit = |kind| {
        assistant::submit(
            &pool,
            assistant::Submit {
                tenant,
                user,
                flow: None,
                kind,
                credential,
                model: "fixture",
                include_run_data: false,
                draft_hash: &[1; 32],
                prompt: "{}",
                allow_patch: false,
            },
        )
    };
    assert!(submit(JobKind::Flow).await.is_err());
    assert!(matches!(
        submit(JobKind::Guide).await.unwrap(),
        Submission::Queued(_)
    ));
    assert!(matches!(
        submit(JobKind::Skill).await.unwrap(),
        Submission::Queued(_)
    ));
    assert!(
        sqlx::query(
            "UPDATE assistant_jobs SET allow_patch=true WHERE tenant_id=$1 AND kind='skill'"
        )
        .bind(tenant)
        .execute(&pool)
        .await
        .is_err()
    );
    for _ in 0..2 {
        assert!(matches!(
            submit(JobKind::ColorScheme).await.unwrap(),
            Submission::Queued(_)
        ));
    }
    let job = assistant::claim(&pool).await.unwrap().unwrap();
    assert_eq!(job.kind, JobKind::Guide);
    assert!(matches!(
        submit(JobKind::ColorScheme).await.unwrap(),
        Submission::AtCapacity
    ));
    let usage = wormation_ai::Usage {
        detail: Some(wormation_ai::inventory::Detail {
            credential,
            provider: "OpenAI",
            requested: "fixture".into(),
            requests: 1,
            priced: 1,
            reported: 1,
            reported_micros: 42,
        }),
        cost_micros: Some(42),
        input_tokens: 8,
        output_tokens: 4,
        ..Default::default()
    };
    for expected in [true, false] {
        assert_eq!(
            assistant::complete(&pool, &job, &serde_json::json!({}), &usage)
                .await
                .unwrap(),
            expected
        );
    }
    let rows: Vec<(i64, Option<Uuid>)> = sqlx::query_as(
        "SELECT requests,flow_id FROM ai_usage_daily WHERE tenant_id=$1 AND source='assistant' AND reported=1 AND reported_micros=42",
    )
    .bind(tenant)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows, [(1, None)]);
    let count: i64 = sqlx::query_scalar(
        "SELECT (input_tokens + output_tokens)::bigint FROM ai_usage_monthly WHERE tenant_id=$1",
    )
    .bind(tenant)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(count, 12);
}

#[sqlx::test(migrations = false)]
#[ignore = "needs Postgres (just test-db)"]
async fn fresh_db_migrates_selected_models_without_enabling_the_builtin_fallback(pool: PgPool) {
    MIGRATOR.run_to(20261213006000, &pool).await.unwrap();
    let cases = [
        ("assistant-model", "selected-model", "credential-model"),
        ("credential-model", "", "existing-model"),
        ("implicit-fallback", "", ""),
    ];
    let mut tenants = Vec::new();
    for (slug, model, credential_model) in cases {
        let tenant: Uuid =
            sqlx::query_scalar("INSERT INTO tenants (slug, name) VALUES ($1, $1) RETURNING id")
                .bind(slug)
                .fetch_one(&pool)
                .await
                .unwrap();
        let credential: Uuid = sqlx::query_scalar(
            "INSERT INTO credentials (id, tenant_id, name, type, sealed_fields, key_id, public_meta)
             VALUES (gen_random_uuid(), $1, 'AI provider', 'anthropicApi', '{}', 'test',
                     jsonb_build_object('model', $2::text))
             RETURNING id",
        )
        .bind(tenant)
        .bind(credential_model)
        .fetch_one(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO assistant_settings (tenant_id, credential_id, model, include_run_data)
             VALUES ($1, $2, $3, true)",
        )
        .bind(tenant)
        .bind(credential)
        .bind(model)
        .execute(&pool)
        .await
        .unwrap();
        tenants.push((tenant, credential));
    }

    MIGRATOR.run(&pool).await.unwrap();
    for ((tenant, credential), expected_model) in
        tenants
            .into_iter()
            .zip(["selected-model", "existing-model", ""])
    {
        let settings = assistant::settings(&pool, tenant).await.unwrap();
        assert_eq!(settings.credential_id, Some(credential));
        assert_eq!(
            settings.enabled_credential(),
            (!expected_model.is_empty()).then_some(credential)
        );
        assert_eq!(settings.model, expected_model);
        assert!(settings.include_run_data);
    }
}
