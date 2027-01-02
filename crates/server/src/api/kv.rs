use super::{
    app_err,
    pb::{self, shared_kv_service_server::SharedKvService},
};
use crate::{AppState, auth};
use tonic::{Request, Response, Status};
use wormation_app::kv;
use wormation_auth::Scope;

pub struct KvApi(pub AppState);

fn metadata(row: wormation_db::kv::Metadata) -> pb::KvMetadata {
    pb::KvMetadata {
        key: row.key,
        kind: row.kind,
        bytes: row.bytes as u32,
        writer: row.writer,
        updated_at: row.updated_at.to_rfc3339(),
        expires_at: row.expires_at.map(|t| t.to_rfc3339()).unwrap_or_default(),
        revision: row.revision.to_string(),
    }
}

#[tonic::async_trait]
impl SharedKvService for KvApi {
    async fn list_keys(
        &self,
        req: Request<pb::ListKeysRequest>,
    ) -> Result<Response<pb::ListKeysResponse>, Status> {
        let tenant = auth::require_scope(&req, Scope::KvRead)?.tenant_id;
        let i = req.into_inner();
        let (rows, next) = kv::list(&self.0.pool, tenant, &i.prefix, &i.after, i.limit)
            .await
            .map_err(app_err)?;
        Ok(Response::new(pb::ListKeysResponse {
            entries: rows.into_iter().map(metadata).collect(),
            next: next.unwrap_or_default(),
        }))
    }
    async fn get_key(
        &self,
        req: Request<pb::GetKeyRequest>,
    ) -> Result<Response<pb::GetKeyResponse>, Status> {
        let tenant = auth::require_scope(&req, Scope::KvRead)?.tenant_id;
        let i = req.into_inner();
        let row = kv::get(&self.0.pool, tenant, &i.key)
            .await
            .map_err(app_err)?;
        Ok(Response::new(pb::GetKeyResponse {
            metadata: Some(metadata(row.metadata)),
            value_json: row.value.to_string(),
        }))
    }
    async fn set_key(
        &self,
        req: Request<pb::SetKeyRequest>,
    ) -> Result<Response<pb::SetKeyResponse>, Status> {
        let tenant = auth::require_scope(&req, Scope::KvRead)?.tenant_id;
        auth::require_scope(&req, Scope::KvWrite)?;
        let i = req.into_inner();
        let revision = kv::set(
            &self.0.pool,
            tenant,
            kv::Write {
                key: i.key,
                value_type: i.value_type,
                value_json: i.value_json,
                revision: i.revision,
                ttl_seconds: i.ttl_seconds,
                preserve_expiry: i.preserve_expiry,
            },
        )
        .await
        .map_err(app_err)?;
        Ok(Response::new(pb::SetKeyResponse { revision }))
    }
    async fn delete_key(
        &self,
        req: Request<pb::DeleteKeyRequest>,
    ) -> Result<Response<pb::DeleteKeyResponse>, Status> {
        let tenant = auth::require_scope(&req, Scope::KvRead)?.tenant_id;
        auth::require_scope(&req, Scope::KvWrite)?;
        let i = req.into_inner();
        kv::delete(&self.0.pool, tenant, i.key, i.revision)
            .await
            .map_err(app_err)?;
        Ok(Response::new(pb::DeleteKeyResponse {}))
    }
}
