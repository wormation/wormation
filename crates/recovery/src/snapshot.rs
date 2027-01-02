use crate::{Archive, Error, Manifest, Result};
use chrono::Utc;
use futures_util::TryStreamExt;
use sqlx::{AssertSqlSafe, PgPool, Postgres, Transaction, types::Json};
use std::{fs::File, io::BufWriter, path::PathBuf};
use uuid::Uuid;
use wormation_db::recovery;
use zeroize::Zeroizing;

/// Lease expiry is enforced by the write trigger even if every server stops.
/// This sweep also handles an interrupted upload or crash before receipt commit.
pub async fn expire(pool: &PgPool) -> Result<()> {
    expire_at(
        pool,
        std::env::var_os("WORMATION_BACKUP_DIR").map(PathBuf::from),
    )
    .await
}

async fn expire_at(pool: &PgPool, root: Option<PathBuf>) -> Result<()> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "UPDATE recovery_gates SET operation=NULL,deadline=NULL WHERE deadline<=clock_timestamp()",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE recovery_operations SET phase='expired' WHERE expires_at<=clock_timestamp()
        AND phase NOT IN ('completed','cancelled','failed','expired')",
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    let Some(root) = root else {
        return Ok(());
    };
    if !root.is_absolute() {
        return Err(Error::Invalid);
    }
    let mut dir = tokio::fs::read_dir(root).await?;
    while let Some(file) = dir.next_entry().await? {
        let name = file.file_name();
        let Some((id, suffix)) = name.to_str().and_then(|n| n.split_once('.')) else {
            continue;
        };
        let Ok(id) = Uuid::parse_str(id) else {
            continue;
        };
        let remove:bool=match suffix{
            "partial"=>sqlx::query_scalar("SELECT NOT EXISTS(SELECT FROM recovery_operations WHERE id=$1
                AND phase='capturing')").bind(id).fetch_one(pool).await?,
            "upload"=>sqlx::query_scalar("SELECT NOT EXISTS(SELECT FROM recovery_operations WHERE id=$1
                AND phase IN ('uploading','validating','ready','restoring'))").bind(id).fetch_one(pool).await?,
            "wormation-backup"=>sqlx::query_scalar("SELECT EXISTS(SELECT FROM recovery_receipts WHERE archive_id=$1 AND retain_until<=clock_timestamp())
                OR (EXISTS(SELECT FROM recovery_operations WHERE id=$1 AND phase IN ('failed','cancelled','expired'))
                    AND NOT EXISTS(SELECT FROM recovery_receipts WHERE archive_id=$1))").bind(id).fetch_one(pool).await?,
            _=>false,
        };
        if remove
            && file
                .metadata()
                .await?
                .modified()?
                .elapsed()
                .is_ok_and(|age| age.as_secs() > 3600)
        {
            match tokio::fs::remove_file(file.path()).await {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
    }
    Ok(())
}

#[sqlx::test(migrator = "wormation_db::MIGRATOR")]
#[ignore = "needs Postgres (just test-db)"]
async fn restart_expires_abandoned_capture_without_touching_new_work(pool: PgPool) {
    use wormation_db::DEFAULT_TENANT_ID as tenant;
    let root = tempfile::tempdir().unwrap();
    let op = recovery::freeze(&pool, tenant, Uuid::new_v4(), &[5; 32], false)
        .await
        .unwrap();
    let path = root.path().join(format!("{op}.partial"));
    let file = File::create(&path).unwrap();
    file.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(7200))
        .unwrap();
    drop(file);
    expire_at(&pool, Some(root.path().to_owned()))
        .await
        .unwrap();
    assert!(path.exists());
    sqlx::query("UPDATE recovery_gates SET deadline=now() WHERE operation=$1")
        .bind(op)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE recovery_operations SET expires_at=now() WHERE id=$1")
        .bind(op)
        .execute(&pool)
        .await
        .unwrap();
    let next = recovery::freeze(&pool, tenant, Uuid::new_v4(), &[6; 32], false)
        .await
        .unwrap();
    expire_at(&pool, Some(root.path().to_owned()))
        .await
        .unwrap();
    assert!(!path.exists());
    let mut tx = pool.begin().await.unwrap();
    recovery::lock_gate(&mut tx, tenant, next).await.unwrap();
}

// Only these parent relations may be serialized. Sessions, authentication,
// invitations, callback bindings, dispatch and worker leases are never copied.
// node_cache_scopes and node_cache_entries are disposable. Restored
// publications create new generations on their first eligible lookup.
pub const TABLES: &[&str] = &[
    "tenants",
    "tenant_settings",
    "tenant_logos",
    "memberships",
    "tenant_network_allowlist",
    "environments",
    "environment_variables",
    "internal_table_folders",
    "internal_tables",
    "internal_table_columns",
    "internal_table_views",
    "dashboards",
    "dashboard_credentials",
    "secret_managers",
    "secret_references",
    "oauth_apps",
    "plugin_versions",
    "credentials",
    "plugin_credential_links",
    "plugin_sources",
    "plugin_marketplace_instances",
    "flow_folders",
    "flow_packages",
    "package_draft_revisions",
    "flow_package_releases",
    "flows",
    "flow_versions",
    "flow_package_entries",
    "flow_credentials",
    "workflow_variables",
    "kv_entries",
    "kv_upgrade_conflicts",
    "workflow_dedup_keys",
    "workflow_dedup_baselines",
    "trigger_registrations",
    "git_sync_config",
    "mcp_workflow_endpoints",
    "agent_skill_folders",
    "agent_skills",
    "assistant_settings",
    "ai_usage_monthly",
    "ai_usage_daily",
    "runs",
    "node_runs",
    "node_run_outputs",
    "run_approvals",
    "agent_steps",
    "run_trace_segments",
    "binary_objects",
    "binary_chunks",
    "workspace_files",
    "subflow_calls",
    "execution_facts",
    "execution_buckets",
    "run_stacks",
    "stack_entries",
    "ai_memory",
    "ai_vectors",
    "workflow_conversations",
    "workflow_chat_turns",
    "flow_activity",
];

async fn capture(
    pool: &PgPool,
    tenant: Uuid,
    op: Uuid,
    archive: &mut Archive<BufWriter<&File>>,
) -> Result<Manifest> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let slug = sqlx::query_scalar(
        "SELECT slug FROM tenants JOIN recovery_gates ON subject=tenants.id
        WHERE id=$1 AND operation=$2 AND deadline>clock_timestamp()",
    )
    .bind(tenant)
    .bind(op)
    .fetch_one(&mut *tx)
    .await?;
    let credential_keys = sqlx::query_scalar(
        "SELECT key_id FROM credentials WHERE tenant_id=$1
        UNION SELECT key_id FROM oauth_apps WHERE tenant_id=$1
        UNION SELECT key_id FROM secret_managers WHERE tenant_id=$1 ORDER BY 1",
    )
    .bind(tenant)
    .fetch_all(&mut *tx)
    .await?;
    for &table in TABLES {
        let projection = match table {
            "flows" => "to_jsonb(r)-'legacy_webhook_secret_hash'",
            "credentials" => "to_jsonb(r)-'inbound_verifier'",
            "trigger_registrations" => {
                "jsonb_build_object('tenant_id',tenant_id,'flow_id',flow_id,'node_id',node_id,'kind',kind,'config',config)"
            }
            _ => "to_jsonb(r)",
        };
        let scope = if table == "tenants" {
            "id"
        } else {
            "tenant_id"
        };
        let exclude = match table {
            "ai_memory" => " AND preview_id IS NULL",
            "runs" => " AND agent_preview IS NULL",
            "subflow_calls" => {
                " AND NOT EXISTS (SELECT 1 FROM runs p WHERE p.tenant_id=$1 AND p.id=r.parent_run_id AND p.agent_preview IS NOT NULL)"
            }
            "agent_steps" | "node_runs" | "node_run_outputs" | "run_trace_segments"
            | "run_approvals" => {
                " AND NOT EXISTS (SELECT 1 FROM runs p WHERE p.tenant_id=$1 AND p.id=r.run_id AND p.agent_preview IS NOT NULL)"
            }
            _ => "",
        };
        let query = format!("SELECT ({projection})::text FROM {table} r WHERE {scope}=$1{exclude}");
        copy(&mut tx, tenant, table, query, archive).await?;
    }
    let tables: Vec<(Uuid, String, i32)> = sqlx::query_as(
        "SELECT t.id,quote_ident(n.nspname),t.row_count FROM internal_tables t
         JOIN pg_class c ON c.oid=t.tableoid JOIN pg_namespace n ON n.oid=c.relnamespace
         WHERE t.tenant_id=$1",
    )
    .bind(tenant)
    .fetch_all(&mut *tx)
    .await?;
    for (id, schema, expected) in tables {
        let name = format!("it_{}", id.simple());
        // JSON parsers can round a 38-digit numeric. Preserve the exact text
        // representation before any archive data passes through serde_json.
        let exact: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM internal_table_columns WHERE tenant_id=$1 AND table_id=$2
             AND kind IN ('decimal','percentage','duration') ORDER BY position",
        )
        .bind(tenant)
        .bind(id)
        .fetch_all(&mut *tx)
        .await?;
        let mut projection = "to_jsonb(r)".to_string();
        for column in exact {
            let ident = format!("c_{}", column.simple());
            projection.push_str(&format!(
                " || jsonb_build_object('{ident}',r.{ident}::text)"
            ));
        }
        let query = format!(
            "SELECT ({projection})::text FROM {schema}.{name} r WHERE tenant_id=$1 ORDER BY row_position"
        );
        if copy(&mut tx, tenant, &name, query, archive).await? != i64::from(expected) {
            return Err(Error::Invalid);
        }
    }
    tx.commit().await?;
    Ok(Manifest {
        archive: op,
        source: tenant,
        slug,
        created: Utc::now(),
        release: String::new(),
        key_id: String::new(),
        credential_keys,
        entries: Default::default(),
    })
}

async fn copy(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    name: &str,
    query: String,
    archive: &mut Archive<BufWriter<&File>>,
) -> Result<i64> {
    let mut rows = sqlx::query_scalar::<_, String>(AssertSqlSafe(query))
        .bind(tenant)
        .fetch(&mut **tx);
    let mut count = 0;
    while let Some(data) = rows.try_next().await? {
        archive.row(name, data.as_bytes())?;
        count += 1;
    }
    Ok(count)
}

/// Run disk and encryption work off the async executor. A cancellation or a
/// replacement lease wins unless the receipt transaction already owns the gate.
pub async fn backup(
    pool: PgPool,
    tenant: Uuid,
    op: Uuid,
    root: PathBuf,
    key: Zeroizing<[u8; 32]>,
) -> Result<Manifest> {
    let runtime = tokio::runtime::Handle::current();
    let db = pool.clone();
    let result=tokio::task::spawn_blocking(move || runtime.block_on(async {
        // A crash bypasses the tempfile destructor. Give the sweeper a stable
        // operation ID, and never truncate an existing path.
        let temp=tempfile::Builder::new().prefix(&op.to_string()).rand_bytes(0)
            .suffix(".partial").tempfile_in(&root)?;
        let mut archive=Archive::create(BufWriter::new(temp.as_file()),&key)?;
        let metadata=capture(&db,tenant,op,&mut archive).await?;
        let (manifest,digest)=archive.finish(metadata)?;
        temp.as_file().sync_all()?;
        let size=temp.as_file().metadata()?.len() as i64;
        let (readback,checksum,_)=crate::restore::inspect(temp.path(),&key,size as u64)?;
        if digest!=checksum || readback!=manifest {return Err(Error::Invalid);}
        let mut tx=db.begin().await?;
        recovery::lock_gate(&mut tx,tenant,op).await?;
        let purpose:String=sqlx::query_scalar("UPDATE recovery_operations SET phase=CASE WHEN purpose='delete' THEN 'ready' ELSE 'completed' END,digest=$3
            WHERE id=$1 AND source_id=$2 AND phase='capturing' AND expires_at>clock_timestamp() RETURNING purpose")
            .bind(op).bind(tenant).bind(digest.as_slice()).fetch_one(&mut *tx).await?;
        sqlx::query("INSERT INTO recovery_receipts(archive_id,source_id,file_size,digest,manifest) VALUES($1,$2,$3,$4,$5)")
            .bind(op).bind(tenant).bind(size).bind(digest.as_slice()).bind(Json(&manifest)).execute(&mut *tx).await?;
        if purpose=="backup" {recovery::release(&mut tx,tenant,op).await?;}
        else {recovery::confirmation_window(&mut tx,op).await?;}
        let path=root.join(format!("{op}.wormation-backup"));
        temp.persist_noclobber(path).map_err(|e|e.error)?;
        File::open(root)?.sync_all()?;
        tx.commit().await?;
        Ok(manifest)
    })).await.unwrap_or(Err(Error::Invalid));
    if result.is_err() {
        let mut tx = pool.begin().await?;
        let failed = sqlx::query(
            "UPDATE recovery_operations SET phase='failed',failure_code='backup_failed'
            WHERE id=$1 AND source_id=$2 AND phase='capturing'",
        )
        .bind(op)
        .bind(tenant)
        .execute(&mut *tx)
        .await?;
        if failed.rows_affected() == 1 {
            recovery::release(&mut tx, tenant, op).await?;
        }
        tx.commit().await?;
    }
    result
}
