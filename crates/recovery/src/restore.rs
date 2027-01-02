use crate::{Error, Manifest, Result, snapshot::TABLES, verify};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, Postgres, Transaction, types::Json};
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::BufReader,
    path::Path,
};
use uuid::Uuid;
use wormation_db::internal_tables;

fn uuid(v: &Value) -> Result<Uuid> {
    v.as_str()
        .and_then(|s| s.parse().ok())
        .ok_or(Error::Invalid)
}

pub fn inspect(path: &Path, key: &[u8; 32], size: u64) -> Result<(Manifest, [u8; 32], String)> {
    inspect_with_review(path, key, size, &mut KvReview::new(Utc::now()))
}

/// Keep names only. The authenticated archive digest pins the reviewed revisions.
pub struct KvReview {
    now: DateTime<Utc>,
    test: HashSet<String>,
    live: HashSet<String>,
}

impl KvReview {
    pub fn new(now: DateTime<Utc>) -> Self {
        Self {
            now,
            test: HashSet::new(),
            live: HashSet::new(),
        }
    }

    fn expired(&self, row: &Value) -> Result<bool> {
        if row["expires_at"].is_null() {
            return Ok(false);
        }
        let expiry: DateTime<Utc> =
            serde_json::from_value(row["expires_at"].clone()).map_err(|_| Error::Invalid)?;
        Ok(expiry <= self.now)
    }

    fn record(&mut self, row: &Value) -> Result<()> {
        if self.expired(row)? {
            return Ok(());
        }
        let name = row["key"].as_str().ok_or(Error::Invalid)?;
        let names = match row.get("manual") {
            None => return Ok(()),
            Some(Value::Bool(true)) => &mut self.test,
            Some(Value::Bool(false)) => &mut self.live,
            _ => return Err(Error::Invalid),
        };
        if !names.insert(name.to_owned()) {
            return Err(Error::Invalid);
        }
        if self.test.len() + self.live.len() > 10_000 {
            return Err(Error::Limit);
        }
        Ok(())
    }

    pub fn decisions(&self) -> Vec<String> {
        let mut rows: Vec<_> = self
            .test
            .iter()
            .map(|name| {
                if self.live.contains(name) {
                    format!("{name}: keep Live, discard Test")
                } else {
                    format!("{name}: promote Test")
                }
            })
            .collect();
        rows.sort_unstable();
        rows
    }

    fn keep(&self, row: &Value) -> Result<bool> {
        Ok(!(self.expired(row)?
            || row["manual"] == true
                && self
                    .live
                    .contains(row["key"].as_str().ok_or(Error::Invalid)?)))
    }
}

pub fn inspect_with_review(
    path: &Path,
    key: &[u8; 32],
    size: u64,
    review: &mut KvReview,
) -> Result<(Manifest, [u8; 32], String)> {
    let file = File::open(path)?;
    if file.metadata()?.len() != size {
        return Err(Error::Invalid);
    }
    let mut source = None;
    let mut tables = HashSet::new();
    let mut flows = HashSet::new();
    let mut credentials = HashSet::new();
    let mut required_revisions = HashSet::new();
    let mut expected_rows = HashMap::new();
    let (manifest, digest) = verify(BufReader::new(file), key, |category, raw| {
        let row: Value = serde_json::from_slice(raw).map_err(|_| Error::Invalid)?;
        if category == "tenants" && source.is_none() {
            source = Some((
                uuid(&row["id"])?,
                row["slug"].as_str().ok_or(Error::Invalid)?.to_owned(),
                row["name"].as_str().ok_or(Error::Invalid)?.to_owned(),
            ));
            return Ok(());
        }
        if category == "tenants"
            || Some(uuid(&row["tenant_id"])?) != source.as_ref().map(|s| s.0)
            || !(TABLES.contains(&category) || tables.contains(category))
        {
            return Err(Error::Invalid);
        }
        if category == "internal_tables" {
            if tables.len() >= 50 {
                return Err(Error::Limit);
            }
            let relation = format!("it_{}", uuid(&row["id"])?.simple());
            if !tables.insert(relation.clone()) {
                return Err(Error::Invalid);
            }
            expected_rows.insert(relation, row["row_count"].as_u64().ok_or(Error::Invalid)?);
        }
        match category {
            "kv_entries" => review.record(&row)?,
            "credentials" => {
                credentials.insert(uuid(&row["id"])?);
            }
            "flows" => {
                let id = uuid(&row["id"])?;
                flows.insert(id);
                for field in ["draft_version", "published_version"] {
                    if let Some(version) = row[field].as_i64() {
                        required_revisions.insert((id, version));
                    }
                }
            }
            "flow_versions" | "flow_credentials" | "runs" | "trigger_registrations" => {
                let id = uuid(&row["flow_id"])?;
                if !flows.contains(&id) {
                    return Err(Error::Invalid);
                }
                if category == "flow_versions" {
                    required_revisions
                        .remove(&(id, row["version"].as_i64().ok_or(Error::Invalid)?));
                }
                if category == "flow_credentials"
                    && !credentials.contains(&uuid(&row["credential_id"])?)
                {
                    return Err(Error::Invalid);
                }
            }
            _ => {}
        }
        if category == "runs"
            && !matches!(
                row["status"].as_str(),
                Some("succeeded" | "failed" | "cancelled" | "skipped")
            )
        {
            return Err(Error::Invalid);
        }
        Ok(())
    })?;
    let (id, slug, name) = source.ok_or(Error::Invalid)?;
    if manifest.source != id
        || manifest.slug != slug
        || !required_revisions.is_empty()
        || expected_rows
            .iter()
            .any(|(name, count)| manifest.entries.get(name).map_or(0, |e| e.count) != *count)
    {
        return Err(Error::Invalid);
    }
    Ok((manifest, digest, name))
}

fn remap(value: &mut Value, ids: &HashMap<Uuid, Uuid>) {
    if let Value::String(s) = value
        && let Ok(id) = s.parse::<Uuid>()
        && let Some(new) = ids.get(&id)
    {
        *s = new.to_string();
    }
}

// Only flow and run IDs are globally routed. Table, column, credential,
// release and installation IDs are keyed by tenant and retain their identity.
fn transform(
    category: &str,
    row: &mut Value,
    target: Uuid,
    ids: &HashMap<Uuid, Uuid>,
) -> Result<()> {
    let obj = row.as_object_mut().ok_or(Error::Invalid)?;
    obj.insert("tenant_id".into(), json!(target));
    for (field, v) in obj.iter_mut() {
        match field.as_str() {
            "id" if matches!(category, "flows" | "runs") => remap(v, ids),
            "flow_id" | "package_state_flow" | "target_flow_id" | "run_id" | "parent_run_id"
            | "child_run_id" | "retry_of" | "history_run_id" | "reused_from" | "member" => {
                remap(v, ids)
            }
            "settings" => {
                if let Some(error_flow) = v.get_mut("error_flow_id") {
                    remap(error_flow, ids);
                }
            }
            "definition" => {
                // UUID-shaped literals in other node configs are user data.
                if let Some(nodes) = v.get_mut("nodes").and_then(Value::as_array_mut) {
                    for node in nodes {
                        if node["type"] == "core.executeFlow"
                            && let Some(flow) = node.pointer_mut("/config/flowId")
                        {
                            remap(flow, ids);
                        }
                    }
                }
            }
            "created_by" | "updated_by" | "author_id" | "actor" | "internal_table_actor" => {
                *v = Value::Null
            }
            "internal_table_access" => *v = json!(0),
            _ => {}
        }
    }
    match category {
        "plugin_versions" => {
            // Backups predating declared lookups have no per-kind routes.
            if row.get("lookups").is_none() {
                row["lookups"] = json!({});
            }
            for field in ["enabled", "allow_credential"] {
                row[field] = json!(false);
            }
            for field in ["approved_types", "approved_hosts"] {
                row[field] = json!([]);
            }
            row["operation_grants"] = json!({});
        }
        "flows"
        | "tenant_network_allowlist"
        | "plugin_marketplace_instances"
        | "assistant_settings" => row["enabled"] = json!(false),
        "git_sync_config" => row["push_on_publish"] = json!(false),
        // Source users do not exist here, but every skill revision names an actor.
        "agent_skills" => row["actor"] = json!("restore"),
        "runs" => {
            row["worker_id"] = Value::Null;
            row["heartbeat_at"] = Value::Null;
        }
        _ => {}
    }
    Ok(())
}

pub struct Destination<'a> {
    pub owner: Uuid,
    pub slug: &'a str,
    pub name: &'a str,
    pub expected: &'a [u8],
}

/// Called on a blocking thread with a transaction that owns the confirmation.
pub async fn apply(
    tx: &mut Transaction<'_, Postgres>,
    path: &Path,
    key: &[u8; 32],
    dest: Destination<'_>,
) -> Result<Uuid> {
    apply_reviewed(tx, path, key, dest, &[]).await
}

pub async fn apply_reviewed(
    tx: &mut Transaction<'_, Postgres>,
    path: &Path,
    key: &[u8; 32],
    dest: Destination<'_>,
    approved: &[String],
) -> Result<Uuid> {
    let mut review = KvReview::new(
        sqlx::query_scalar("SELECT statement_timestamp()")
            .fetch_one(&mut **tx)
            .await?,
    );
    let mut ids = HashMap::new();
    let (manifest, digest) = verify(BufReader::new(File::open(path)?), key, |category, data| {
        if category == "kv_entries" {
            review.record(&serde_json::from_slice(data).map_err(|_| Error::Invalid)?)?;
        }
        if matches!(category, "flows" | "runs") {
            let v: Value = serde_json::from_slice(data).map_err(|_| Error::Invalid)?;
            if ids.insert(uuid(&v["id"])?, Uuid::new_v4()).is_some() {
                return Err(Error::Invalid);
            }
        }
        Ok(())
    })?;
    if digest != dest.expected || review.decisions() != approved {
        return Err(Error::Invalid);
    }
    let target:Uuid=sqlx::query_scalar("INSERT INTO tenants(slug,name) SELECT $1,$2 FROM users WHERE id=$3 AND super_admin RETURNING id")
        .bind(dest.slug).bind(dest.name).bind(dest.owner).fetch_one(&mut **tx).await?;
    sqlx::query("INSERT INTO memberships(tenant_id,user_id,role) VALUES($1,$2,'owner')")
        .bind(target)
        .bind(dest.owner)
        .execute(&mut **tx)
        .await?;
    sqlx::query("INSERT INTO recovery_reviews(subject,source_id,archive_id) VALUES($1,$2,$3)")
        .bind(target)
        .bind(manifest.source)
        .bind(manifest.archive)
        .execute(&mut **tx)
        .await?;
    sqlx::query("CREATE TEMP TABLE recovery_rows(category text,body jsonb) ON COMMIT DROP")
        .execute(&mut **tx)
        .await?;
    let (sender, mut rows) = tokio::sync::mpsc::channel(2);
    let input = File::open(path)?;
    let key = zeroize::Zeroizing::new(*key);
    let task = tokio::task::spawn_blocking(move || {
        verify(BufReader::new(input), &key, |category, data| {
            let mut row: Value = serde_json::from_slice(data).map_err(|_| Error::Invalid)?;
            if category == "kv_entries" && !review.keep(&row)? {
                return Ok(());
            }
            transform(category, &mut row, target, &ids)?;
            sender
                .blocking_send((category.to_owned(), row))
                .map_err(|_| Error::Invalid)
        })
    });
    while let Some((category, row)) = rows.recv().await {
        sqlx::query("INSERT INTO pg_temp.recovery_rows VALUES ($1,$2)")
            .bind(category)
            .bind(Json(row))
            .execute(&mut **tx)
            .await?;
    }
    if task.await.map_err(|_| Error::Invalid)??.1 != digest {
        return Err(Error::Invalid);
    }
    sqlx::query("CREATE INDEX ON pg_temp.recovery_rows(category)")
        .execute(&mut **tx)
        .await?;
    sqlx::query("UPDATE tenants SET description=r.description,tags=r.tags,icon=r.icon,timezone=coalesce(r.timezone,'UTC') FROM
        (SELECT (jsonb_populate_record(NULL::tenants,body)).* FROM pg_temp.recovery_rows WHERE category='tenants') r WHERE tenants.id=$1")
        .bind(target).execute(&mut **tx).await?;
    sqlx::query(
        "UPDATE pg_temp.recovery_rows SET body = body || '{\"index_mode\":\"none\"}'::jsonb
        WHERE category='internal_table_columns' AND NOT (body ? 'index_mode')",
    )
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "UPDATE pg_temp.recovery_rows SET body = body || '{\"sort\":[]}'::jsonb
        WHERE category='internal_table_views' AND NOT (body ? 'sort')",
    )
    .execute(&mut **tx)
    .await?;
    // jsonb_populate_record supplies NULL for columns absent in old archives.
    // Replace the newly provisioned default with the archived policy.
    // Pre-511 archives had an implicit, admin-only default environment.
    sqlx::query(
        "UPDATE environments SET protected = COALESCE((
        SELECT (body->>'protected')::boolean FROM pg_temp.recovery_rows
        WHERE category='environments' AND body->>'name'='default'), true)
        WHERE tenant_id=$1 AND name='default'",
    )
    .bind(target)
    .execute(&mut **tx)
    .await?;
    sqlx::query("DELETE FROM pg_temp.recovery_rows WHERE category='environments' AND body->>'name'='default'")
        .execute(&mut **tx).await?;
    sqlx::query(
        "UPDATE pg_temp.recovery_rows SET body = body || '{\"protected\":true}'::jsonb
        WHERE category='environments' AND NOT (body ? 'protected')",
    )
    .execute(&mut **tx)
    .await?;
    // Preserve historical costs without assigning a source retroactively.
    sqlx::query(
        r#"UPDATE pg_temp.recovery_rows SET body =
            '{"reported":0,"estimated":0,"reported_micros":0,"estimated_micros":0}'::jsonb ||
            CASE WHEN category='ai_usage_monthly' THEN
              '{"tracked_requests":0,"detail_requests":0,"detail_gap":true}'::jsonb
            ELSE '{}'::jsonb END || body
          WHERE category IN ('ai_usage_monthly','ai_usage_daily') AND NOT (body ? 'reported')"#,
    )
    .execute(&mut **tx)
    .await?;
    // Historical calls can point at deployment 1 of a since-updated release.
    // Replaying them must pass the same worker capability fence as dispatch.
    sqlx::query("SET LOCAL wormation.package_deployments = '1'")
        .execute(&mut **tx)
        .await?;
    for &table in TABLES {
        if table == "tenants" || !manifest.entries.contains_key(table) {
            continue;
        }
        if matches!(
            table,
            "memberships"
                | "plugin_credential_links"
                | "trigger_registrations"
                | "mcp_workflow_endpoints"
                | "workflow_conversations"
                | "workflow_chat_turns"
        ) {
            sqlx::query("INSERT INTO recovery_dependencies SELECT $1,category,body FROM pg_temp.recovery_rows WHERE category=$2")
                .bind(target).bind(table).execute(&mut **tx).await?;
            continue;
        }
        let columns:String=sqlx::query_scalar("SELECT string_agg(quote_ident(attname),',' ORDER BY attnum)
            FROM pg_attribute WHERE attrelid=to_regclass($1) AND attnum>0 AND NOT attisdropped AND attgenerated='' AND attidentity=''")
            .bind(table).fetch_one(&mut **tx).await?;
        // Identifiers are taken from the static allowlist and the server catalog.
        let sql=format!("INSERT INTO {table} ({columns}) SELECT {columns} FROM
            (SELECT (jsonb_populate_record(NULL::{table},body)).* FROM pg_temp.recovery_rows WHERE category=$1) recovered");
        sqlx::query(AssertSqlSafe(sql))
            .bind(table)
            .execute(&mut **tx)
            .await?;
        if matches!(table, "credentials" | "oauth_apps" | "secret_managers") {
            sqlx::query("INSERT INTO recovery_reseal SELECT $1,category,(body->>'id')::uuid,(body->>'id')::uuid,body->>'key_id'
                FROM pg_temp.recovery_rows WHERE category=$2 AND body->'sealed_fields'<>'{}'::jsonb")
                .bind(target).bind(table).execute(&mut **tx).await?;
        }
    }
    internal_tables::restore_relations(tx, target)
        .await
        .map_err(|_| Error::Invalid)?;
    Ok(target)
}
