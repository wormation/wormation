use wormation_db::{DEFAULT_TENANT_ID, PgPool, Uuid, graphql, graphql::Kind};

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn anonymous_graphql_schema_is_private_and_claimed_once(pool: PgPool) {
    let tenant = DEFAULT_TENANT_ID;
    let actor = Uuid::new_v4();
    let id = graphql::enqueue(
        &pool,
        tenant,
        actor,
        Kind::Graphql,
        "https://example.test/graphql",
        None,
    )
    .await
    .unwrap()
    .unwrap();
    let job = graphql::claim(&pool).await.unwrap().unwrap();
    assert_eq!((job.id, job.kind), (id, Kind::Graphql));
    // A job is only readable as what it was started for.
    assert!(
        graphql::get(&pool, tenant, actor, Kind::Grpc, id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(graphql::claim(&pool).await.unwrap().is_none());
    sqlx::query("UPDATE graphql_schema_jobs SET created_at = now() - interval '45 seconds' WHERE tenant_id = $1 AND id = $2")
        .bind(tenant).bind(id).execute(&pool).await.unwrap();
    let timed_out = graphql::get(&pool, tenant, actor, Kind::Graphql, id)
        .await
        .unwrap()
        .unwrap();
    assert!(timed_out.error.unwrap().contains("timed out"));
    graphql::finish(&pool, &job, Ok("fixture".into()))
        .await
        .unwrap();
    for (tenant, actor) in [(Uuid::new_v4(), actor), (tenant, Uuid::new_v4())] {
        assert!(
            graphql::get(&pool, tenant, actor, Kind::Graphql, id)
                .await
                .unwrap()
                .is_none()
        );
    }
    let page = graphql::get(&pool, tenant, actor, Kind::Graphql, id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(page.schema_json.as_deref(), Some("fixture"));
    sqlx::query("UPDATE graphql_schema_jobs SET created_at = now() - interval '6 minutes' WHERE tenant_id = $1 AND id = $2")
        .bind(tenant).bind(id).execute(&pool).await.unwrap();
    assert!(
        graphql::get(&pool, tenant, actor, Kind::Graphql, id)
            .await
            .unwrap()
            .is_none()
    );
}
