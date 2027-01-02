use super::{Request, Status, auth, db_err, parse_id, pb, team, token_hash};
use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};
use sqlx::types::Json;
use std::{io::SeekFrom, path::PathBuf};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use wormation_db::{PgPool, Uuid, recovery};
use wormation_recovery::{MAX_BYTES, Manifest, snapshot};
use zeroize::Zeroizing;
mod deletion;
pub(super) use deletion::{confirm_delete, prepare_delete, preview_delete};

const CHUNK: u32 = 512 * 1024;
struct Caller {
    actor: Uuid,
    tenant: Uuid,
    session: [u8; 32],
}
fn caller<T>(req: &Request<T>) -> Result<Caller, Status> {
    let principal = auth::principal(req)?;
    if !auth::installation_admin(principal) {
        return Err(Status::permission_denied(
            "installation administrator required",
        ));
    }
    let headers = req.metadata().clone().into_headers();
    let token =
        auth::session_token(&headers).ok_or_else(|| Status::unauthenticated("session required"))?;
    Ok(Caller {
        actor: auth::session_user(req)?,
        tenant: principal.tenant_id,
        session: token_hash(token).try_into().map_err(|_| unavailable())?,
    })
}
fn unavailable() -> Status {
    Status::failed_precondition("private backup storage and recovery key required")
}
fn missing() -> Status {
    Status::not_found("recovery operation unavailable")
}
fn storage() -> Result<PathBuf, Status> {
    let root = PathBuf::from(std::env::var_os("WORMATION_BACKUP_DIR").ok_or_else(unavailable)?);
    if !root.is_absolute() || !root.is_dir() {
        return Err(unavailable());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if root
            .metadata()
            .map_err(|_| unavailable())?
            .permissions()
            .mode()
            & 0o077
            != 0
        {
            return Err(unavailable());
        }
    }
    Ok(root)
}
fn key() -> Result<Zeroizing<[u8; 32]>, Status> {
    let path =
        PathBuf::from(std::env::var_os("WORMATION_BACKUP_KEY_FILE").ok_or_else(unavailable)?);
    if !path.is_absolute()
        || path.metadata().map_err(|_| unavailable())?.len() > 66
        || path
            .canonicalize()
            .map_err(|_| unavailable())?
            .starts_with(storage()?.canonicalize().map_err(|_| unavailable())?)
    {
        return Err(unavailable());
    }
    let text = Zeroizing::new(std::fs::read_to_string(path).map_err(|_| unavailable())?);
    let mut bytes = Zeroizing::new([0; 32]);
    hex::decode_to_slice(text.trim(), &mut *bytes).map_err(|_| unavailable())?;
    Ok(bytes)
}
fn database(e: sqlx::Error) -> Status {
    db_err(e.into())
}
async fn audit(
    pool: &PgPool,
    c: &Caller,
    id: Uuid,
    action: &str,
    details: serde_json::Value,
) -> Result<(), Status> {
    team::audit(pool, c.tenant, Some(c.actor), action, Some(id), &details)
        .await
        .map_err(db_err)
}
async fn operation(pool: &PgPool, c: &Caller, id: Uuid) -> Result<pb::RecoveryOperation, Status> {
    let (phase,error,received,expires,destination):(String,Option<String>,i64,DateTime<Utc>,Option<Uuid>)=
        sqlx::query_as("SELECT CASE WHEN expires_at<=clock_timestamp() AND phase NOT IN ('completed','cancelled','failed') THEN 'expired' ELSE phase END,
            failure_code,received,expires_at,destination_id FROM recovery_operations WHERE id=$1 AND actor_id=$2 AND session_digest=$3")
        .bind(id).bind(c.actor).bind(c.session.as_slice()).fetch_optional(pool).await.map_err(database)?.ok_or_else(missing)?;
    let target: Option<Uuid> = sqlx::query_scalar(
        "SELECT source_id FROM recovery_operations WHERE id=$1 AND purpose='delete'",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
    .map_err(database)?;
    let receipt = if target.is_some() && phase == "ready" {
        sqlx::query_as::<_,(Json<Manifest>,i64,Vec<u8>,DateTime<Utc>)>("SELECT manifest,file_size,digest,retain_until FROM recovery_receipts WHERE archive_id=$1")
            .bind(id).fetch_optional(pool).await.map_err(database)?.map(|(m,size,digest,until)|summary(m.0,size,digest,until.to_rfc3339()))
    } else {
        None
    };
    let skip_backup = target.is_some()
        && phase == "ready"
        && sqlx::query_scalar::<_, bool>(
            "SELECT preview ? 'skip' FROM recovery_operations WHERE id=$1 AND digest IS NULL",
        )
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(database)?
        .unwrap_or(false);
    Ok(pb::RecoveryOperation {
        deletion_target: target.map(|t| t.to_string()).unwrap_or_default(),
        receipt,
        skip_backup,
        id: id.to_string(),
        phase,
        error: error.unwrap_or_default(),
        received: received as u64,
        expires_at: expires.to_rfc3339(),
        destination_id: destination.map(|v| v.to_string()).unwrap_or_default(),
    })
}
pub(super) async fn start(
    pool: &PgPool,
    req: Request<pb::StartTenantBackupRequest>,
) -> Result<pb::StartTenantBackupResponse, Status> {
    let c = caller(&req)?;
    let source = parse_id(&req.get_ref().tenant_id)?;
    let root = storage()?;
    let secret = key()?;
    audit(
        pool,
        &c,
        source,
        "tenant.backup.requested",
        serde_json::json!({"source":source}),
    )
    .await?;
    let id = recovery::freeze(pool, source, c.actor, &c.session, false)
        .await
        .map_err(|e| Status::failed_precondition(e.to_string()))?;
    let db = pool.clone();
    let actor = c.actor;
    let tenant = c.tenant;
    tokio::spawn(async move {
        let result = snapshot::backup(db.clone(), source, id, root, secret).await;
        let _ = team::audit(
            &db,
            tenant,
            Some(actor),
            "tenant.backup.finished",
            Some(id),
            &serde_json::json!({"source":source,"success":result.is_ok()}),
        )
        .await;
    });
    Ok(pb::StartTenantBackupResponse {
        operation: Some(operation(pool, &c, id).await?),
    })
}
pub(super) async fn status(
    pool: &PgPool,
    req: Request<pb::GetRecoveryOperationRequest>,
) -> Result<pb::GetRecoveryOperationResponse, Status> {
    let c = caller(&req)?;
    Ok(pb::GetRecoveryOperationResponse {
        operation: Some(operation(pool, &c, parse_id(&req.get_ref().id)?).await?),
    })
}
pub(super) async fn cancel(
    pool: &PgPool,
    req: Request<pb::CancelRecoveryOperationRequest>,
) -> Result<pb::CancelRecoveryOperationResponse, Status> {
    let c = caller(&req)?;
    let id = parse_id(&req.get_ref().id)?;
    let mut tx = pool.begin().await.map_err(database)?;
    let subject: Option<Uuid> =
        sqlx::query_scalar("SELECT subject FROM recovery_gates WHERE operation=$1 FOR UPDATE")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(database)?;
    let purpose:String=sqlx::query_scalar("UPDATE recovery_operations SET phase='cancelled' WHERE id=$1 AND actor_id=$2
        AND session_digest=$3 AND phase IN ('capturing','uploading','validating','ready') RETURNING purpose")
        .bind(id).bind(c.actor).bind(c.session.as_slice()).fetch_optional(&mut *tx).await.map_err(database)?.ok_or_else(missing)?;
    if let Some(source) = subject {
        recovery::release(&mut tx, source, id)
            .await
            .map_err(database)?;
    }
    team::audit(
        &mut *tx,
        c.tenant,
        Some(c.actor),
        "tenant.recovery.cancelled",
        Some(id),
        &serde_json::json!({"source":subject}),
    )
    .await
    .map_err(db_err)?;
    tx.commit().await.map_err(database)?;
    if purpose == "restore" {
        let _ = tokio::fs::remove_file(storage()?.join(format!("{id}.upload"))).await;
    }
    Ok(pb::CancelRecoveryOperationResponse {})
}
fn summary(m: Manifest, size: i64, digest: Vec<u8>, until: String) -> pb::TenantBackup {
    pb::TenantBackup {
        archive_id: m.archive.to_string(),
        source_id: m.source.to_string(),
        slug: m.slug,
        created_at: m.created.to_rfc3339(),
        release: m.release,
        recovery_key_id: m.key_id,
        credential_keys: m.credential_keys,
        size: size as u64,
        sha256: hex::encode(digest),
        retain_until: until,
        counts: m.entries.into_iter().map(|(k, v)| (k, v.count)).collect(),
    }
}
pub(super) async fn list(
    pool: &PgPool,
    req: Request<pb::ListTenantBackupsRequest>,
) -> Result<pb::ListTenantBackupsResponse, Status> {
    let c = caller(&req)?;
    let mut pending_deletions = Vec::new();
    for id in sqlx::query_scalar("SELECT id FROM recovery_operations WHERE purpose='delete' AND actor_id=$1 AND session_digest=$2
        AND expires_at>clock_timestamp() AND phase IN ('capturing','ready')")
        .bind(c.actor).bind(c.session.as_slice()).fetch_all(pool).await.map_err(database)? {
        pending_deletions.push(operation(pool,&c,id).await?);
    }
    type Receipt = (Json<Manifest>, i64, Vec<u8>, DateTime<Utc>);
    let rows: Vec<Receipt> = sqlx::query_as(
        "SELECT manifest,file_size,digest,retain_until FROM recovery_receipts
        WHERE retain_until>clock_timestamp() ORDER BY created_at DESC LIMIT 100",
    )
    .fetch_all(pool)
    .await
    .map_err(database)?;
    type Review = (Uuid, String, Vec<String>, i64, i64);
    let reviews:Vec<Review>=sqlx::query_as("SELECT v.subject,t.slug,
        ARRAY(SELECT DISTINCT key_id FROM recovery_reseal WHERE subject=v.subject),
        (SELECT count(*) FROM recovery_dependencies WHERE subject=v.subject AND category='memberships'),
        (SELECT count(*) FROM recovery_dependencies WHERE subject=v.subject AND category='trigger_registrations')
        FROM recovery_reviews v JOIN tenants t ON t.id=v.subject WHERE v.activated_at IS NULL ORDER BY t.slug")
        .fetch_all(pool).await.map_err(database)?;
    Ok(pb::ListTenantBackupsResponse {
        pending_deletions,
        reviews: reviews
            .into_iter()
            .map(
                |(id, slug, pending_keys, memberships, triggers)| pb::TenantRecoveryReview {
                    tenant_id: id.to_string(),
                    slug,
                    pending_keys,
                    memberships: memberships as u64,
                    triggers: triggers as u64,
                },
            )
            .collect(),
        backups: rows
            .into_iter()
            .map(|(m, size, digest, until)| summary(m.0, size, digest, until.to_rfc3339()))
            .collect(),
        max_bytes: MAX_BYTES,
        chunk_bytes: CHUNK,
        recovery_key_id: key()
            .map(|k| hex::encode(Sha256::digest(*k)))
            .unwrap_or_default(),
        retention_days: 7,
    })
}
pub(super) async fn activate(
    pool: &PgPool,
    req: Request<pb::ActivateRestoredTenantRequest>,
) -> Result<pb::ActivateRestoredTenantResponse, Status> {
    let c = caller(&req)?;
    let id = parse_id(&req.get_ref().tenant_id)?;
    let mut tx = pool.begin().await.map_err(database)?;
    let activated=sqlx::query("UPDATE recovery_reviews SET activated_at=clock_timestamp(),activated_by=$2
        WHERE subject=$1 AND activated_at IS NULL AND EXISTS (SELECT FROM tenants WHERE id=$1 AND slug=$3)
        AND NOT EXISTS (SELECT FROM recovery_reseal WHERE subject=$1)
        AND NOT EXISTS (SELECT FROM recovery_gates WHERE subject=$1 AND deadline>clock_timestamp())")
        .bind(id).bind(c.actor).bind(&req.get_ref().reviewed_slug).execute(&mut *tx).await.map_err(database)?;
    if activated.rows_affected() != 1 {
        return Err(Status::failed_precondition(
            "review tenant slug and pending credential keys",
        ));
    }
    team::audit(
        &mut *tx,
        c.tenant,
        Some(c.actor),
        "tenant.restore.activated",
        Some(id),
        &serde_json::Value::Null,
    )
    .await
    .map_err(db_err)?;
    tx.commit().await.map_err(database)?;
    Ok(pb::ActivateRestoredTenantResponse {})
}
pub(super) async fn download(
    pool: &PgPool,
    req: Request<pb::DownloadTenantBackupRequest>,
) -> Result<pb::DownloadTenantBackupResponse, Status> {
    let c = caller(&req)?;
    let id = parse_id(&req.get_ref().archive_id)?;
    let offset = req.get_ref().offset;
    let (size, digest, source): (i64, Vec<u8>, Uuid) = sqlx::query_as(
        "SELECT file_size,digest,source_id FROM recovery_receipts
        WHERE archive_id=$1 AND retain_until>clock_timestamp()",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
    .map_err(database)?
    .ok_or_else(missing)?;
    if offset >= size as u64 || !offset.is_multiple_of(u64::from(CHUNK)) {
        return Err(Status::out_of_range("invalid chunk offset"));
    }
    let mut file = tokio::fs::File::open(storage()?.join(format!("{id}.wormation-backup")))
        .await
        .map_err(|_| missing())?;
    file.seek(SeekFrom::Start(offset))
        .await
        .map_err(|_| unavailable())?;
    let mut data = vec![0; (size as u64 - offset).min(u64::from(CHUNK)) as usize];
    file.read_exact(&mut data)
        .await
        .map_err(|_| Status::data_loss("incomplete backup"))?;
    let next_offset = offset + data.len() as u64;
    let complete = next_offset == size as u64;
    if offset == 0 || complete {
        audit(
            pool,
            &c,
            id,
            "tenant.backup.download",
            serde_json::json!({"source":source,"sha256":hex::encode(digest),"complete":complete}),
        )
        .await?;
    }
    Ok(pb::DownloadTenantBackupResponse {
        data,
        next_offset,
        complete,
    })
}

pub(super) async fn upload(
    pool: &PgPool,
    req: Request<pb::UploadTenantBackupRequest>,
) -> Result<pb::UploadTenantBackupResponse, Status> {
    let c = caller(&req)?;
    let chunk = req.into_inner();
    let end = chunk
        .offset
        .checked_add(chunk.data.len() as u64)
        .filter(|n| *n <= MAX_BYTES)
        .ok_or_else(|| Status::out_of_range("archive too large"))?;
    if chunk.data.is_empty() || chunk.data.len() > CHUNK as usize {
        return Err(Status::invalid_argument("invalid chunk size"));
    }
    let root = storage()?;
    let mut tx = pool.begin().await.map_err(database)?;
    let first = chunk.id.is_empty();
    let id = if first {
        key()?;
        if chunk.offset != 0 {
            return Err(Status::invalid_argument("start at offset zero"));
        }
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO recovery_operations(id,actor_id,session_digest,purpose,phase,expires_at)
            VALUES($1,$2,$3,'restore','uploading',clock_timestamp()+interval '1 hour')",
        )
        .bind(id)
        .bind(c.actor)
        .bind(c.session.as_slice())
        .execute(&mut *tx)
        .await
        .map_err(database)?;
        team::audit(
            &mut *tx,
            c.tenant,
            Some(c.actor),
            "tenant.restore.upload",
            Some(id),
            &serde_json::Value::Null,
        )
        .await
        .map_err(db_err)?;
        id
    } else {
        parse_id(&chunk.id)?
    };
    let updated=sqlx::query("UPDATE recovery_operations SET received=$4 WHERE id=$1 AND actor_id=$2 AND session_digest=$3
        AND received=$5 AND phase='uploading' AND purpose='restore' AND expires_at>clock_timestamp()")
        .bind(id).bind(c.actor).bind(c.session.as_slice()).bind(end as i64).bind(chunk.offset as i64)
        .execute(&mut *tx).await.map_err(database)?;
    if updated.rows_affected() != 1 {
        return Err(Status::failed_precondition(
            "expired upload or unexpected offset",
        ));
    }
    let mut options = tokio::fs::OpenOptions::new();
    options.write(true).create_new(first);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options
        .open(root.join(format!("{id}.upload")))
        .await
        .map_err(|_| unavailable())?;
    if file.metadata().await.map_err(|_| unavailable())?.len() < chunk.offset {
        return Err(Status::data_loss("incomplete staging file"));
    }
    file.set_len(chunk.offset)
        .await
        .map_err(|_| unavailable())?;
    file.seek(SeekFrom::Start(chunk.offset))
        .await
        .map_err(|_| unavailable())?;
    file.write_all(&chunk.data)
        .await
        .map_err(|_| Status::resource_exhausted("cannot store upload"))?;
    file.sync_data().await.map_err(|_| unavailable())?;
    tx.commit().await.map_err(database)?;
    Ok(pb::UploadTenantBackupResponse {
        operation: Some(operation(pool, &c, id).await?),
    })
}

pub(super) async fn validate(
    pool: &PgPool,
    req: Request<pb::ValidateTenantBackupRequest>,
) -> Result<pb::ValidateTenantBackupResponse, Status> {
    let c = caller(&req)?;
    let owner = auth::principal(&req)?.email.clone();
    let input = req.into_inner();
    let id = parse_id(&input.id)?;
    let file = storage()?.join(format!("{id}.upload"));
    let secret = key()?;
    let mut tx = pool.begin().await.map_err(database)?;
    let size:i64=sqlx::query_scalar("SELECT received FROM recovery_operations WHERE id=$1 AND actor_id=$2 AND session_digest=$3
        AND phase IN ('uploading','ready') AND purpose='restore' AND expires_at>clock_timestamp() FOR UPDATE")
        .bind(id).bind(c.actor).bind(c.session.as_slice()).fetch_optional(&mut *tx).await.map_err(database)?.ok_or_else(missing)?;
    let now = sqlx::query_scalar("SELECT statement_timestamp()")
        .fetch_one(&mut *tx)
        .await
        .map_err(database)?;
    let checked = tokio::task::spawn_blocking(move || {
        let mut review = wormation_recovery::restore::KvReview::new(now);
        wormation_recovery::restore::inspect_with_review(&file, &secret, size as u64, &mut review)
            .map(|archive| (archive, review.decisions()))
    })
    .await
    .map_err(|_| unavailable())?;
    let ((manifest, digest, original_name), legacy_kv_review) = match checked {
        Ok(value) => value,
        Err(e) => {
            sqlx::query("UPDATE recovery_operations SET phase='failed',failure_code='validation_failed' WHERE id=$1")
                .bind(id).execute(&mut *tx).await.map_err(database)?;
            tx.commit().await.map_err(database)?;
            let _ = tokio::fs::remove_file(storage()?.join(format!("{id}.upload"))).await;
            audit(
                pool,
                &c,
                id,
                "tenant.restore.rejected",
                serde_json::Value::Null,
            )
            .await?;
            return Err(Status::invalid_argument(e.to_string()));
        }
    };
    let slug = if input.slug.is_empty() {
        manifest.slug.clone()
    } else {
        input.slug
    };
    let name = if input.name.is_empty() {
        original_name
    } else {
        input.name
    };
    let mut warnings=vec!["Review memberships, credential keys, plugin grants and external endpoints before enabling execution.".into()];
    let taken: bool = sqlx::query_scalar("SELECT EXISTS(SELECT FROM tenants WHERE slug=$1)")
        .bind(&slug)
        .fetch_one(&mut *tx)
        .await
        .map_err(database)?;
    let valid = !taken
        && !slug.is_empty()
        && slug.len() <= 63
        && !slug.starts_with('-')
        && !slug.ends_with('-')
        && slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !name.trim().is_empty()
        && name.len() <= 100;
    let confirmation = if valid {
        Uuid::new_v4().to_string()
    } else {
        warnings.push(
            "Choose an unused lowercase slug and a nonempty tenant name, then validate again."
                .into(),
        );
        String::new()
    };
    let preview = serde_json::json!({"slug":slug,"name":name,"confirmation":hex::encode(token_hash(&confirmation)),"kv":legacy_kv_review});
    sqlx::query("UPDATE recovery_operations SET phase='ready',source_id=$2,digest=$3,preview=$4 WHERE id=$1")
        .bind(id).bind(manifest.source).bind(digest.as_slice()).bind(Json(preview)).execute(&mut *tx).await.map_err(database)?;
    team::audit(&mut *tx,c.tenant,Some(c.actor),"tenant.restore.validated",Some(id),
        &serde_json::json!({"source":manifest.source,"archive":manifest.archive,"sha256":hex::encode(digest)})).await.map_err(db_err)?;
    tx.commit().await.map_err(database)?;
    Ok(pb::ValidateTenantBackupResponse {
        backup: Some(summary(manifest, size, digest.to_vec(), String::new())),
        slug,
        name,
        owner,
        warnings,
        confirmation,
        legacy_kv_review,
    })
}

pub(super) async fn confirm(
    pool: &PgPool,
    req: Request<pb::ConfirmTenantRestoreRequest>,
) -> Result<pb::ConfirmTenantRestoreResponse, Status> {
    let c = caller(&req)?;
    let input = req.into_inner();
    let id = parse_id(&input.id)?;
    if input.confirmation.is_empty() {
        return Err(Status::failed_precondition("validate destination first"));
    }
    let mut tx = pool.begin().await.map_err(database)?;
    let (existing,slug,name,digest,source,Json(review))=sqlx::query_as::<_,(Option<Uuid>,String,String,Vec<u8>,Uuid,Json<Vec<String>>)>(
        "SELECT destination_id,preview->>'slug',preview->>'name',digest,source_id,coalesce(preview->'kv','[]'::jsonb) FROM recovery_operations
         WHERE id=$1 AND actor_id=$2 AND session_digest=$3 AND purpose='restore'
           AND preview->>'confirmation'=$4 AND (phase='completed' OR (phase='ready' AND expires_at>clock_timestamp())) FOR UPDATE")
        .bind(id).bind(c.actor).bind(c.session.as_slice()).bind(hex::encode(token_hash(&input.confirmation)))
        .fetch_optional(&mut *tx).await.map_err(database)?.ok_or_else(missing)?;
    if let Some(target) = existing {
        return Ok(pb::ConfirmTenantRestoreResponse {
            tenant_id: target.to_string(),
        });
    }
    if !review.is_empty() && !input.approve_legacy_kv {
        return Err(Status::failed_precondition(
            "Review and approve the KV Store changes first.",
        ));
    }
    let file = storage()?.join(format!("{id}.upload"));
    let secret = key()?;
    let runtime = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move||runtime.block_on(async move {
        let dest=wormation_recovery::restore::Destination{owner:c.actor,slug:&slug,name:&name,expected:&digest};
        let target=wormation_recovery::restore::apply_reviewed(&mut tx,&file,&secret,dest,&review).await
            .map_err(|_|Status::failed_precondition("Restore failed. Revalidate the KV review, slug, references and recovery key."))?;
        let updated=sqlx::query("UPDATE recovery_operations SET destination_id=$2,phase='completed'
            WHERE id=$1 AND expires_at>clock_timestamp() AND EXISTS(SELECT FROM sessions s JOIN users u ON u.id=s.user_id
                WHERE s.token_hash=$3 AND s.user_id=$4 AND s.expires_at>clock_timestamp() AND u.super_admin)")
            .bind(id).bind(target).bind(c.session.as_slice()).bind(c.actor).execute(&mut *tx).await.map_err(database)?;
        if updated.rows_affected()!=1{return Err(Status::permission_denied("session or confirmation expired"));}
        team::audit(&mut *tx,c.tenant,Some(c.actor),"tenant.restore.completed",Some(id),
            &serde_json::json!({"source":source,"destination":target,"sha256":hex::encode(digest)})).await.map_err(db_err)?;
        tx.commit().await.map_err(database)?;
        let _=tokio::fs::remove_file(file).await;
        Ok(pb::ConfirmTenantRestoreResponse{tenant_id:target.to_string()})
    })).await.map_err(|_|Status::internal("restore interrupted"))?
}
