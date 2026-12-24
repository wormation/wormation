//! Webhook addresses that currently accept requests for a tenant.

use serde_json::Value;
use sqlx::{PgPool, types::Json};

use crate::{
    Result, Uuid,
    credentials::{Inbound, PublicMeta},
    secret_managers::Approved,
};

#[derive(sqlx::FromRow)]
pub struct Registered {
    pub flow_id: Uuid,
    pub flow_name: String,
    /// Empty for the compatibility route, which starts the flow itself.
    pub node_id: String,
    pub node_name: String,
    pub path: String,
    /// The published registration, or `None` for the compatibility route.
    pub config: Option<Json<Value>>,
    pub credential_id: Option<Uuid>,
    pub credential_name: Option<String>,
    credential_kind: Option<String>,
    public_meta: Option<Json<PublicMeta>>,
    verifier: Option<String>,
    managed_fields: Option<Json<Approved>>,
    /// Reference checked by the last failed secret-manager read.
    pub failed_reference: Option<Uuid>,
}

impl Registered {
    /// Same data that request handling loads; `None` if the credential is gone.
    pub fn take_inbound(&mut self) -> Option<Inbound> {
        Some(Inbound {
            kind: self.credential_kind.take()?,
            public_meta: self.public_meta.take()?,
            verifier: self.verifier.take(),
            managed_fields: self.managed_fields.take()?,
        })
    }
}

pub async fn list(pool: &PgPool, tenant: Uuid, flow: Option<Uuid>) -> Result<Vec<Registered>> {
    Ok(sqlx::query_as(
        "SELECT r.flow_id, coalesce(v.name, f.name) AS flow_name, r.node_id,
                coalesce((SELECT n->>'name' FROM jsonb_array_elements(v.definition->'nodes') n
                           WHERE n->>'id' = r.node_id LIMIT 1), '') AS node_name,
                r.key AS path, r.config, c.id AS credential_id, c.name AS credential_name,
                c.type AS credential_kind, c.public_meta, c.inbound_verifier AS verifier,
                c.managed_fields,
                CASE WHEN w.result IS NOT NULL THEN w.reference_id END AS failed_reference
           FROM trigger_registrations r
           JOIN flows f ON f.tenant_id = r.tenant_id AND f.id = r.flow_id
           LEFT JOIN flow_versions v ON v.tenant_id = f.tenant_id AND v.flow_id = f.id
                AND v.version = f.published_version
           LEFT JOIN credentials c ON c.tenant_id = r.tenant_id
                AND r.config->>'auth' = 'credential' AND c.id::text = lower(r.config->>'credential')
           LEFT JOIN webhook_verifiers w ON w.tenant_id = c.tenant_id AND w.credential_id = c.id
          WHERE r.tenant_id = $1 AND r.kind IN ('webhook', 'github_issues') AND f.enabled
            AND ($2::uuid IS NULL OR r.flow_id = $2)
         UNION ALL
         SELECT f.id, coalesce(v.name, f.name), '', '', f.id::text, NULL, NULL, NULL, NULL, NULL,
                NULL, NULL, NULL
           FROM flows f
           LEFT JOIN flow_versions v ON v.tenant_id = f.tenant_id AND v.flow_id = f.id
                AND v.version = f.published_version
          WHERE f.tenant_id = $1 AND f.enabled AND f.legacy_webhook_secret_hash IS NOT NULL
            AND ($2::uuid IS NULL OR f.id = $2)",
    )
    .bind(tenant)
    .bind(flow)
    .fetch_all(pool)
    .await?)
}
