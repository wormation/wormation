use super::*;
use serde_json::json;
use sqlx::{Postgres, Transaction};

async fn review(
    tx: &mut Transaction<'_, Postgres>,
    c: &Caller,
    target: Uuid,
) -> Result<pb::PreviewTenantDeletionResponse, Status> {
    let (name,slug,members,credentials,flows,runs,bytes,protected):(String,String,i64,i64,i64,i64,i64,bool)=sqlx::query_as(
        "SELECT name,slug,(SELECT count(*) FROM memberships WHERE tenant_id=$1),
         (SELECT count(*) FROM credentials WHERE tenant_id=$1),(SELECT count(*) FROM flows WHERE tenant_id=$1),
         (SELECT count(*) FROM runs WHERE tenant_id=$1),(SELECT coalesce(sum(size),0)::bigint FROM binary_objects WHERE tenant_id=$1),
         NOT EXISTS(SELECT FROM tenants WHERE id<>$1) OR EXISTS(SELECT FROM oidc_settings WHERE active_tenant=$1 OR draft_tenant=$1)
         FROM tenants WHERE id=$1").bind(target).fetch_optional(&mut **tx).await.map_err(database)?.ok_or_else(missing)?;
    let blocker = if target == wormation_db::DEFAULT_TENANT_ID || protected {
        "The default, last or installation sign-in tenant is protected.".into()
    } else if c.tenant == target {
        "Switch to another tenant first.".into()
    } else if let Some(reason) = recovery::pending(tx, target).await.map_err(database)? {
        format!("Pending work: {reason}")
    } else {
        String::new()
    };
    Ok(pb::PreviewTenantDeletionResponse {
        name,
        slug,
        members: members as u64,
        credentials: credentials as u64,
        flows: flows as u64,
        runs: runs as u64,
        binary_bytes: bytes as u64,
        blocker,
    })
}

pub(in crate::api::team) async fn preview_delete(
    pool: &PgPool,
    req: Request<pb::PreviewTenantDeletionRequest>,
) -> Result<pb::PreviewTenantDeletionResponse, Status> {
    let c = caller(&req)?;
    let mut tx = pool.begin().await.map_err(database)?;
    review(&mut tx, &c, parse_id(&req.get_ref().tenant_id)?).await
}

async fn abort(pool: &PgPool, c: &Caller, target: Uuid, id: Uuid) -> Result<(), Status> {
    let mut tx = pool.begin().await.map_err(database)?;
    recovery::release(&mut tx, target, id)
        .await
        .map_err(database)?;
    let failed = sqlx::query(
        "UPDATE recovery_operations SET phase='failed',failure_code='deletion_failed'
        WHERE id=$1 AND purpose='delete' AND phase IN ('capturing','ready')",
    )
    .bind(id)
    .execute(&mut *tx)
    .await
    .map_err(database)?;
    if failed.rows_affected() == 1 {
        team::audit(
            &mut *tx,
            c.tenant,
            Some(c.actor),
            "tenant.deletion.failed",
            Some(id),
            &json!({"target":target}),
        )
        .await
        .map_err(db_err)?;
    }
    tx.commit().await.map_err(database)
}

pub(in crate::api::team) async fn prepare_delete(
    pool: &PgPool,
    req: Request<pb::PrepareTenantDeletionRequest>,
) -> Result<pb::PrepareTenantDeletionResponse, Status> {
    let c = caller(&req)?;
    let target = parse_id(&req.get_ref().tenant_id)?;
    if target == c.tenant || target == wormation_db::DEFAULT_TENANT_ID {
        return Err(Status::failed_precondition("protected tenant"));
    }
    let id = recovery::freeze(pool, target, c.actor, &c.session, true)
        .await
        .map_err(|e| Status::failed_precondition(e.to_string()))?;
    let prepared=async {
        let mut tx=pool.begin().await.map_err(database)?;
        recovery::lock_gate(&mut tx,target,id).await.map_err(|_|missing())?;
        let info=review(&mut tx,&c,target).await?;
        if !info.blocker.is_empty(){return Err(Status::failed_precondition(info.blocker));}
        let skip=info.credentials==0 && info.flows==0;
        let files=if skip {
            sqlx::query("UPDATE recovery_operations SET phase='ready',preview='{\"skip\":\"no_credentials_or_flows\"}' WHERE id=$1")
                .bind(id).execute(&mut *tx).await.map_err(database)?;
            recovery::confirmation_window(&mut tx,id).await.map_err(database)?;
            None
        }else{Some((storage()?,key()?))};
        team::audit(&mut *tx,c.tenant,Some(c.actor),"tenant.deletion.prepared",Some(id),&json!({"target":target,"skip":skip})).await.map_err(db_err)?;
        tx.commit().await.map_err(database)?;
        Ok(files)
    }.await;
    match prepared {
        Err(e) => {
            abort(pool, &c, target, id).await?;
            return Err(e);
        }
        Ok(Some((root, secret))) => {
            let db = pool.clone();
            tokio::spawn(async move {
                let result = snapshot::backup(db.clone(), target, id, root, secret).await;
                let _ = team::audit(
                    &db,
                    c.tenant,
                    Some(c.actor),
                    "tenant.deletion.backup",
                    Some(id),
                    &json!({"target":target,"success":result.is_ok()}),
                )
                .await;
            });
        }
        Ok(None) => {}
    }
    Ok(pb::PrepareTenantDeletionResponse {
        operation: Some(operation(pool, &c, id).await?),
    })
}

pub(in crate::api::team) async fn confirm_delete(
    pool: &PgPool,
    req: Request<pb::ConfirmTenantDeletionRequest>,
) -> Result<pb::ConfirmTenantDeletionResponse, Status> {
    let c = caller(&req)?;
    let input = req.into_inner();
    let id = parse_id(&input.id)?;
    let target = parse_id(&input.tenant_id)?;
    let mut tx = pool.begin().await.map_err(database)?;
    // The gate row disappears on commit. Serialize duplicate submissions on
    // a stable key before taking any snapshot of that row or the journal.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 245))")
        .bind(id.to_string())
        .execute(&mut *tx)
        .await
        .map_err(database)?;
    sqlx::query("SELECT subject FROM recovery_gates WHERE operation=$1 FOR UPDATE")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(database)?;
    let (phase,digest,skip,prior):(String,Option<Vec<u8>>,bool,Option<String>)=sqlx::query_as(
        "SELECT phase,digest,coalesce(preview->>'skip'='no_credentials_or_flows',false),preview->>'slug_hash'
         FROM recovery_operations WHERE id=$1 AND source_id=$2 AND purpose='delete' AND actor_id=$3 AND session_digest=$4
         AND (phase='completed' OR (phase='ready' AND expires_at>clock_timestamp())) FOR UPDATE")
        .bind(id).bind(target).bind(c.actor).bind(c.session.as_slice()).fetch_optional(&mut *tx).await.map_err(database)?.ok_or_else(missing)?;
    let slug_hash = hex::encode(Sha256::digest(input.slug.as_bytes()));
    if input.sha256 != digest.as_ref().map(hex::encode).unwrap_or_default() {
        return Err(Status::failed_precondition("wrong backup receipt"));
    }
    let response = pb::ConfirmTenantDeletionResponse {
        tenant_id: target.to_string(),
    };
    if phase == "completed" {
        return if prior == Some(slug_hash) {
            Ok(response)
        } else {
            Err(missing())
        };
    }
    recovery::lock_gate(&mut tx, target, id)
        .await
        .map_err(|_| missing())?;
    let info = review(&mut tx, &c, target).await?;
    if info.slug != input.slug {
        return Err(Status::failed_precondition("type the exact tenant slug"));
    }
    let result=async {
        if !info.blocker.is_empty() || skip!=(info.credentials==0 && info.flows==0) || skip!=digest.is_none(){
            return Err(Status::failed_precondition("deletion eligibility changed"));
        }
        if let Some(expected)=digest{
            let size:i64=sqlx::query_scalar("SELECT file_size FROM recovery_receipts WHERE archive_id=$1 AND source_id=$2 AND digest=$3 AND retain_until>clock_timestamp() FOR SHARE")
                .bind(id).bind(target).bind(&expected).fetch_optional(&mut *tx).await.map_err(database)?.ok_or_else(missing)?;
            let file=storage()?.join(format!("{id}.wormation-backup"));
            let secret=key()?;
            let valid=tokio::task::spawn_blocking(move||wormation_recovery::restore::inspect(&file,&secret,size as u64)
                .is_ok_and(|(m,d,_)|m.archive==id && m.source==target && d.as_slice()==expected)).await.map_err(|_|unavailable())?;
            if !valid{return Err(Status::data_loss("backup integrity check failed"));}
        }
        sqlx::query("SET LOCAL lock_timeout='5s'").execute(&mut *tx).await.map_err(database)?;
        sqlx::query("SELECT s.user_id FROM sessions s JOIN users u ON u.id=s.user_id
            WHERE s.token_hash=$1 AND s.user_id=$2 AND s.tenant_id=$3 AND s.tenant_id<>$4
            AND s.expires_at>clock_timestamp() AND u.super_admin FOR UPDATE OF s,u")
            .bind(c.session.as_slice()).bind(c.actor).bind(c.tenant).bind(target)
            .fetch_optional(&mut *tx).await.map_err(database)?.ok_or_else(||Status::permission_denied("session changed"))?;
        sqlx::query("SELECT remove_recovery_tenant($1,$2)").bind(target).bind(id).execute(&mut *tx).await.map_err(database)?;
        sqlx::query("UPDATE recovery_operations SET phase='completed',preview=coalesce(preview,'{}')||jsonb_build_object('slug_hash',$2::text)
            WHERE id=$1 AND expires_at>clock_timestamp() RETURNING id")
            .bind(id).bind(slug_hash).fetch_one(&mut *tx).await.map_err(database)?;
        team::audit(&mut *tx,c.tenant,Some(c.actor),"tenant.deletion.completed",Some(id),
            &json!({"target":target,"sha256":input.sha256,"skip":skip})).await.map_err(db_err)?;
        tx.commit().await.map_err(database)
    }.await;
    if let Err(e) = result {
        abort(pool, &c, target, id).await?;
        return Err(e);
    }
    Ok(response)
}
