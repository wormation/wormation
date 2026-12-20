//! Metadata only. A subscriber never loads the definition or reserves a connection.
use crate::{PgPool, Result, Uuid};
use sqlx::postgres::PgListener;
use tokio::sync::broadcast;

pub type Wake = Option<(Uuid, Uuid)>;

pub fn listen(pool: PgPool) -> broadcast::Sender<Wake> {
    let (events, _) = broadcast::channel(256);
    let weak = events.downgrade();
    tokio::spawn(async move {
        while weak.upgrade().is_some() && !pool.is_closed() {
            let result: Result<()> = async {
                let mut listener = PgListener::connect_with(&pool).await?;
                listener.listen("flow_watch").await?;
                if let Some(tx) = weak.upgrade() {
                    let _ = tx.send(None);
                }
                while let Some(event) = listener.try_recv().await? {
                    let Some(tx) = weak.upgrade() else { break };
                    if let Some((tenant, flow)) = event.payload().split_once(':')
                        && let (Ok(tenant), Ok(flow)) = (tenant.parse(), flow.parse())
                    {
                        let _ = tx.send(Some((tenant, flow)));
                    }
                }
                Ok(())
            }
            .await;
            if let Err(error) = result {
                tracing::warn!(%error, "flow watch listener disconnected");
            }
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
    });
    events
}

#[derive(sqlx::FromRow)]
pub struct Snapshot {
    pub draft_version: i64,
    pub published_version: Option<i64>,
    pub tenant_timezone: String,
    pub published_timezone: Option<String>,
    pub enabled: bool,
    pub archived: bool,
    pub editable: bool,
    pub author: String,
    pub viewers: Vec<String>,
    pub overflow: i64,
}

#[derive(Clone, Copy)]
pub struct Viewer {
    pub tenant: Uuid,
    pub flow: Uuid,
    pub user: Option<Uuid>,
    pub stream: Uuid,
}

impl Viewer {
    pub async fn read(&self, pool: &PgPool, writer: bool) -> Result<Option<Snapshot>> {
        Ok(sqlx::query_as(
            "SELECT f.draft_version, f.published_version, f.enabled,
                t.timezone AS tenant_timezone, p.published_timezone,
                f.archived_at IS NOT NULL AS archived,
                $4 AND f.package_release_id IS NULL AND f.archived_at IS NULL AS editable,
                coalesce(nullif(trim(a.display_name), a.email), '') AS author,
                peers.viewers, peers.overflow
             FROM flows f
             JOIN tenants t ON t.id = f.tenant_id
             LEFT JOIN flow_versions p ON p.tenant_id = f.tenant_id AND p.flow_id = f.id AND p.version = f.published_version
             CROSS JOIN LATERAL (
                SELECT coalesce(array_agg(label ORDER BY pos) FILTER (WHERE pos <= 8), ARRAY[]::text[]) AS viewers,
                       greatest(count(*) - 8, 0) AS overflow
                FROM (SELECT coalesce(nullif(nullif(trim(u.display_name), u.email), ''), 'Viewer') AS label,
                             row_number() OVER (ORDER BY u.display_name, u.id) AS pos
                    FROM flow_presence p JOIN users u ON u.id = p.user_id
                    JOIN memberships m ON m.tenant_id = p.tenant_id AND m.user_id = p.user_id
                    WHERE p.tenant_id = $1 AND p.flow_id = $2 AND p.expires_at > now()
                      AND p.user_id IS DISTINCT FROM $3
                    GROUP BY u.id) grouped
             ) peers
             LEFT JOIN flow_versions v ON v.tenant_id = f.tenant_id AND v.flow_id = f.id AND v.version = f.draft_version
             LEFT JOIN memberships ma ON ma.tenant_id = f.tenant_id AND ma.user_id = v.author_id
             LEFT JOIN users a ON a.id = ma.user_id
             WHERE f.tenant_id = $1 AND f.id = $2 AND ($4 OR f.package_name IS NULL)"
        ).bind(self.tenant).bind(self.flow).bind(self.user).bind(writer).fetch_optional(pool).await?)
    }

    pub async fn renew(&self, pool: &PgPool) -> Result<()> {
        if let Some(user) = self.user {
            sqlx::query("INSERT INTO flow_presence (tenant_id, flow_id, stream_id, user_id, expires_at)
                SELECT tenant_id, id, $3, $4, now() + interval '45 seconds' FROM flows
                WHERE tenant_id = $1 AND id = $2
                ON CONFLICT (tenant_id, flow_id, stream_id) DO UPDATE SET expires_at = excluded.expires_at")
                .bind(self.tenant).bind(self.flow).bind(self.stream).bind(user).execute(pool).await?;
        }
        Ok(())
    }

    pub async fn leave(&self, pool: &PgPool) -> Result<()> {
        sqlx::query(
            "DELETE FROM flow_presence WHERE tenant_id = $1 AND flow_id = $2 AND stream_id = $3",
        )
        .bind(self.tenant)
        .bind(self.flow)
        .bind(self.stream)
        .execute(pool)
        .await?;
        Ok(())
    }
}

pub async fn has_viewers(db: &mut sqlx::PgConnection, tenant: Uuid, flow: Uuid) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM flow_presence
         WHERE tenant_id=$1 AND flow_id=$2 AND expires_at>now())",
    )
    .bind(tenant)
    .bind(flow)
    .fetch_one(db)
    .await?)
}

pub async fn purge(pool: &PgPool) -> Result<u64> {
    Ok(sqlx::query(
        "DELETE FROM flow_presence p USING (
        SELECT tenant_id, flow_id, stream_id FROM flow_presence WHERE expires_at <= now()
        ORDER BY expires_at LIMIT 256 FOR UPDATE SKIP LOCKED
    ) expired WHERE p.tenant_id = expired.tenant_id AND p.flow_id = expired.flow_id
      AND p.stream_id = expired.stream_id",
    )
    .execute(pool)
    .await?
    .rows_affected())
}
