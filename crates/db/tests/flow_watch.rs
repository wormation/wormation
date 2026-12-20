use std::time::Duration;
use wormation_db::{
    DEFAULT_TENANT_ID as TENANT, PgPool, Uuid,
    flow_watch::{self, Viewer},
    flows, users, versions,
};
use wormation_engine::FlowDefinition;

async fn save(
    pool: &PgPool,
    tenant: Uuid,
    id: Option<Uuid>,
    expected_version: Option<i64>,
) -> Option<flows::FlowRow> {
    flows::save_version(
        pool,
        tenant,
        flows::Save {
            id,
            name: "shared",
            definition: &FlowDefinition::default(),
            enabled: false,
            settings: None,
            credentials: &[],
            registrations: &[],
        },
        versions::Edit {
            expected_version,
            ..Default::default()
        },
    )
    .await
    .unwrap()
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn flow_watch_partitions_and_atomic_saves(pool: PgPool) {
    let other: Uuid =
        sqlx::query_scalar("INSERT INTO tenants(slug, name) VALUES ('other','Other') RETURNING id")
            .fetch_one(&pool)
            .await
            .unwrap();
    let events = flow_watch::listen(pool.clone());
    let mut rx = events.subscribe();
    let wait = || Duration::from_secs(3);
    // A listener announces its initial LISTEN and every reconnect.
    assert_eq!(
        tokio::time::timeout(wait(), rx.recv())
            .await
            .unwrap()
            .unwrap(),
        None
    );
    // Terminate only this isolated sqlx database's listener. A new LISTEN must
    // invalidate snapshots before the next write.
    let disconnected: bool = sqlx::query_scalar(
        "SELECT pg_terminate_backend(pid) FROM pg_stat_activity
         WHERE datname=current_database() AND pid<>pg_backend_pid()
         AND query ILIKE 'LISTEN%flow_watch%' LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(disconnected);
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(8), rx.recv())
            .await
            .unwrap()
            .unwrap(),
        None
    );
    for tenant in [TENANT, other] {
        let flow = save(&pool, tenant, None, None).await.unwrap();
        let target = Some((tenant, flow.id));
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("UPDATE flows SET enabled = false WHERE tenant_id=$1 AND id=$2")
            .bind(tenant)
            .bind(flow.id)
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.rollback().await.unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(100), rx.recv())
                .await
                .is_err()
        );
        let write = || save(&pool, tenant, Some(flow.id), Some(flow.draft_version));
        let (a, b) = tokio::join!(write(), write());
        assert_ne!(a.is_some(), b.is_some());
        assert_eq!(
            tokio::time::timeout(wait(), rx.recv())
                .await
                .unwrap()
                .unwrap(),
            target
        );
        let user = users::create(
            &pool,
            tenant,
            &format!("{tenant}@example.org"),
            "Sarah",
            "unused",
        )
        .await
        .unwrap();
        let viewer = Viewer {
            tenant,
            flow: flow.id,
            user: Some(user.id),
            stream: Uuid::new_v4(),
        };
        let peer = Viewer {
            user: None,
            ..viewer
        };
        let wrong = Viewer {
            tenant: Uuid::new_v4(),
            ..viewer
        };
        assert!(wrong.read(&pool, true).await.unwrap().is_none());
        viewer.renew(&pool).await.unwrap();
        let busy = async |owner| {
            flow_watch::has_viewers(&mut pool.acquire().await.unwrap(), owner, flow.id)
                .await
                .unwrap()
        };
        assert!(busy(tenant).await);
        assert!(!busy(wrong.tenant).await);
        assert_eq!(
            tokio::time::timeout(wait(), rx.recv())
                .await
                .unwrap()
                .unwrap(),
            target
        );
        viewer.renew(&pool).await.unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(100), rx.recv())
                .await
                .is_err()
        );
        let tab = Viewer {
            stream: Uuid::new_v4(),
            ..viewer
        };
        tab.renew(&pool).await.unwrap();
        assert_eq!(
            peer.read(&pool, true).await.unwrap().unwrap().viewers,
            ["Sarah"]
        );
        assert!(
            viewer
                .read(&pool, true)
                .await
                .unwrap()
                .unwrap()
                .viewers
                .is_empty()
        );
        tab.leave(&pool).await.unwrap();
        sqlx::query(
            "UPDATE flow_presence SET expires_at = now() WHERE tenant_id=$1 AND flow_id=$2",
        )
        .bind(tenant)
        .bind(flow.id)
        .execute(&pool)
        .await
        .unwrap();
        assert!(
            peer.read(&pool, true)
                .await
                .unwrap()
                .unwrap()
                .viewers
                .is_empty()
        );
        assert!(!busy(tenant).await);
        assert_eq!(flow_watch::purge(&pool).await.unwrap(), 1);
        for _ in 0..3 {
            assert_eq!(
                tokio::time::timeout(wait(), rx.recv())
                    .await
                    .unwrap()
                    .unwrap(),
                target
            );
        }
        sqlx::query("DELETE FROM flows WHERE tenant_id=$1 AND id=$2")
            .bind(tenant)
            .bind(flow.id)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            tokio::time::timeout(wait(), rx.recv())
                .await
                .unwrap()
                .unwrap(),
            target
        );
    }
}
