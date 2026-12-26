use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sqlx::{Postgres, Transaction};

use crate::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Flow,
    Folder,
    Package,
    PackageDraft,
    Table,
    Dashboard,
    Credential,
    Execution,
}

impl Kind {
    pub const ALL: [Self; 8] = [
        Self::Flow,
        Self::Folder,
        Self::Package,
        Self::PackageDraft,
        Self::Table,
        Self::Dashboard,
        Self::Credential,
        Self::Execution,
    ];
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct Hit {
    pub id: String,
    pub name: String,
    #[sqlx(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub folder_path: Vec<String>,
    #[sqlx(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential_type: Option<String>,
    #[sqlx(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flow_id: Option<Uuid>,
    #[sqlx(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execution_status: Option<String>,
    #[sqlx(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execution_created_at: Option<DateTime<Utc>>,
}

// Keep ranking in SQL and fetch only a shortlist. strpos/starts_with treat
// percent signs, underscores, and backslashes as literal name characters.
macro_rules! names {
    ($source:literal, $columns:literal, $context:expr) => {
        concat!(
            "WITH candidates AS (",
            $source,
            "), shortlist AS MATERIALIZED (
                SELECT c.*, ranking.rank
                FROM candidates c
                CROSS JOIN LATERAL (
                    SELECT min(CASE
                        WHEN c.uuid = $3 THEN 0
                        WHEN lower(n.value) = lower($2) THEN 1
                        WHEN starts_with(lower(n.value), lower($2)) THEN 2
                        WHEN $4 AND strpos(lower(n.value), lower($2)) > 0 THEN 3
                    END) AS rank
                    FROM (VALUES (c.name), (c.alias)) n(value)
                ) ranking
                WHERE ranking.rank IS NOT NULL
                ORDER BY ranking.rank, lower(c.name), c.id
                LIMIT $5
            )
            SELECT s.id, s.name",
            $columns,
            " FROM shortlist s ",
            $context,
            " ORDER BY s.rank, lower(s.name), s.id"
        )
    };
}

macro_rules! with_folder {
    ($source:literal, $folders:literal) => {
        names!(
            $source,
            ", coalesce(folder.path, ARRAY[]::text[]) AS folder_path",
            concat!(
                "LEFT JOIN LATERAL (
                WITH RECURSIVE ancestors AS (
                    SELECT f.parent_id, ARRAY[f.name] AS path
                    FROM ",
                $folders,
                " f WHERE f.tenant_id = $1 AND f.id = s.folder_id
                    UNION ALL
                    SELECT f.parent_id, f.name || a.path
                    FROM ancestors a JOIN ",
                $folders,
                " f
                      ON f.tenant_id = $1 AND f.id = a.parent_id
                )
                SELECT path FROM ancestors WHERE parent_id IS NULL
            ) folder ON true"
            )
        )
    };
}

pub async fn named(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    kind: Kind,
    term: &str,
    id: Option<Uuid>,
    substring: bool,
    limit: i64,
) -> Result<Vec<Hit>, sqlx::Error> {
    let sql = match kind {
        Kind::Flow => with_folder!(
            "SELECT id::text AS id, id AS uuid, name, NULL::text AS alias, folder_id
             FROM flows WHERE tenant_id = $1 AND package_name IS NULL AND archive_id IS NULL",
            "flow_folders"
        ),
        Kind::Folder => with_folder!(
            "SELECT id::text AS id, id AS uuid, name, NULL::text AS alias, id AS folder_id
             FROM flow_folders WHERE tenant_id = $1",
            "flow_folders"
        ),
        // Use the same featured release as the Library: prefer active releases,
        // then the highest version. A historical title cannot match this result.
        Kind::Package => names!(
            "SELECT DISTINCT ON (p.name) p.name AS id, NULL::uuid AS uuid,
                    coalesce(nullif(p.summary->>'title', ''), p.name) AS name,
                    p.name AS alias
             FROM flow_package_releases p
             WHERE p.tenant_id = $1 AND NOT p.is_test AND NOT p.removed AND p.deployment_of IS NULL
             ORDER BY p.name, p.deprecated, p.major DESC, p.minor DESC, p.patch DESC",
            "",
            ""
        ),
        Kind::PackageDraft => names!(
            "SELECT name AS id, NULL::uuid AS uuid,
                    coalesce(nullif(draft->>'title', ''), name) AS name, name AS alias
             FROM flow_packages WHERE tenant_id = $1",
            "",
            ""
        ),
        Kind::Table => with_folder!(
            "SELECT id::text AS id, id AS uuid, name, NULL::text AS alias, folder_id
             FROM internal_tables WHERE tenant_id = $1",
            "internal_table_folders"
        ),
        Kind::Dashboard => names!(
            "SELECT id::text AS id, id AS uuid, name, NULL::text AS alias
             FROM dashboards WHERE tenant_id = $1",
            "",
            ""
        ),
        Kind::Credential => names!(
            "SELECT id::text AS id, id AS uuid, name, NULL::text AS alias, type AS credential_type
             FROM credentials WHERE tenant_id = $1",
            ", s.credential_type",
            ""
        ),
        Kind::Execution => return Ok(Vec::new()),
    };
    sqlx::query_as(sql)
        .bind(tenant)
        .bind(term)
        .bind(id)
        .bind(substring)
        .bind(limit)
        .fetch_all(&mut **tx)
        .await
}

pub async fn execution(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    id: Uuid,
    package_members: bool,
) -> Result<Option<Hit>, sqlx::Error> {
    sqlx::query_as(
        "SELECT r.id::text AS id, f.name, f.id AS flow_id, r.status::text AS execution_status,
                r.created_at AS execution_created_at
         FROM runs r JOIN flows f ON f.tenant_id = $1 AND f.id = r.flow_id
         WHERE r.tenant_id = $1 AND r.id = $2 AND f.archive_id IS NULL AND r.agent_preview IS NULL
           AND ($3 OR f.package_name IS NULL)",
    )
    .bind(tenant)
    .bind(id)
    .bind(package_members)
    .fetch_optional(&mut **tx)
    .await
}
