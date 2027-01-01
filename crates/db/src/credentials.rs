use std::collections::HashMap;

use chrono::{DateTime, Utc};
use sqlx::types::Json;
use wormation_credentials::descriptor::{MQTT_PROTOCOL_VERSION, MqttVersion};
use wormation_credentials::{Address, ExternalFields, OpenKey, SealedFields};

use crate::{PgPool, Result, Uuid};

pub use wormation_credentials::PublicMeta;

#[derive(sqlx::FromRow)]
pub struct Metadata {
    pub id: Uuid,
    pub name: String,
    pub kind: String,
    pub public_meta: Json<PublicMeta>,
    pub key_id: String,
    pub has_sealed_fields: bool,
    pub sealed_names: Vec<String>,
    pub protected_only: bool,
    pub authorization_code: bool,
    pub has_oauth_access_token: bool,
    pub has_oauth_refresh_token: bool,
    pub oauth_authorized_at: Option<DateTime<Utc>>,
    pub external_fields: Json<ExternalFields>,
    pub managed_fields: Json<crate::secret_managers::Approved>,
    pub oauth_app_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
pub struct Encrypted {
    #[sqlx(flatten)]
    pub metadata: Metadata,
    pub sealed_fields: Json<SealedFields>,
}

macro_rules! oauth_columns {
    () => {
        "CASE WHEN type='oauth2AuthorizationCode' THEN true
         WHEN type LIKE 'plugin:devlink.%' THEN EXISTS (
           SELECT FROM enabled_dev_plugins d WHERE d.tenant_id=credentials.tenant_id
           AND d.credential_recipes->credentials.type->'definition'->'auth'->>'kind'='oauth2_authorization_code'
         ) ELSE coalesce(plugin_contract->'definition'->'auth'->>'kind'='oauth2_authorization_code',false)
         END AS authorization_code,
         sealed_fields ? 'accessToken' AS has_oauth_access_token,
         sealed_fields ? 'refreshToken' AS has_oauth_refresh_token"
    };
}

macro_rules! meta_columns {
    () => {
        concat!(
            "id, name, type AS kind, public_meta, key_id, created_at, updated_at,
         external_fields, managed_fields, oauth_app_id, oauth_authorized_at,
         sealed_fields <> '{}'::jsonb AS has_sealed_fields,
         ARRAY(SELECT jsonb_object_keys(sealed_fields)) AS sealed_names, protected_only, ",
            oauth_columns!()
        )
    };
}

/// Usable types only, including exact-version grants for tenant plugins.
/// Draft import needs the directory; run diagnostics pass only referenced IDs.
pub async fn kinds(
    pool: &PgPool,
    tenant: Uuid,
    ids: Option<&[Uuid]>,
) -> Result<HashMap<Uuid, Vec<String>>> {
    if ids.is_some_and(<[Uuid]>::is_empty) {
        return Ok(HashMap::new());
    }
    Ok(sqlx::query_as(
        "SELECT id, ARRAY[type] FROM credentials
          WHERE tenant_id=$1 AND ($2::uuid[] IS NULL OR id=ANY($2)) AND type NOT LIKE 'plugin:%'
         UNION ALL
         SELECT id,array_agg(DISTINCT recipe ORDER BY recipe) FROM active_plugin_credentials
          WHERE tenant_id=$1 AND ($2::uuid[] IS NULL OR id=ANY($2)) GROUP BY id",
    )
    .bind(tenant)
    .bind(ids)
    .fetch_all(pool)
    .await?
    .into_iter()
    .collect())
}

pub async fn list(pool: &PgPool, tenant: Uuid) -> Result<Vec<Metadata>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        meta_columns!(),
        " FROM credentials WHERE tenant_id = $1 ORDER BY lower(name), id"
    ))
    .bind(tenant)
    .fetch_all(pool)
    .await?)
}

#[derive(sqlx::FromRow)]
pub struct Brief {
    pub id: Uuid,
    pub name: String,
    pub kind: String,
    pub has_sealed_fields: bool,
    pub has_external_fields: bool,
    pub authorization_code: bool,
    pub has_oauth_access_token: bool,
    pub has_oauth_refresh_token: bool,
    pub preset_id: Option<String>,
}

pub async fn list_page(pool: &PgPool, tenant: Uuid, offset: i64, limit: i64) -> Result<Vec<Brief>> {
    Ok(sqlx::query_as(concat!(
        "SELECT id, name, type AS kind,
                sealed_fields <> '{}'::jsonb AS has_sealed_fields,
                (external_fields <> '{}'::jsonb OR managed_fields <> '{}'::jsonb) AS has_external_fields, ",
                oauth_columns!(),
                ", NULLIF(public_meta->>'presetId', '') AS preset_id
         FROM credentials WHERE tenant_id = $1
         ORDER BY lower(name), id LIMIT $3 OFFSET $2"
    ))
    .bind(tenant)
    .bind(offset)
    .bind(limit)
    .fetch_all(pool)
    .await?)
}

pub async fn flow_counts(pool: &PgPool, tenant: Uuid, ids: &[Uuid]) -> Result<HashMap<Uuid, i64>> {
    let rows = sqlx::query_as(
        "SELECT credential_id, count(*) FROM flow_credentials
         WHERE tenant_id = $1 AND credential_id = ANY($2) GROUP BY credential_id",
    )
    .bind(tenant)
    .bind(ids)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().collect())
}

#[derive(serde::Deserialize, serde::Serialize)]
pub struct FlowReference {
    pub id: Uuid,
    pub name: String,
    pub draft: bool,
    pub published: bool,
    pub active: bool,
    pub archived: bool,
    pub package_name: Option<String>,
    pub package_version: Option<String>,
    pub package_test: bool,
}

pub async fn flow_page(
    pool: &PgPool,
    address: Address,
    offset: i64,
    limit: i64,
) -> Result<Option<(i64, Json<Vec<FlowReference>>)>> {
    // Read existence, count, and page from a single snapshot. One indexed
    // reference row represents one credential/flow pair, regardless of flags.
    Ok(sqlx::query_as(
        "SELECT
           (SELECT count(*) FROM flow_credentials WHERE tenant_id = $1 AND credential_id = $2),
           (SELECT coalesce(jsonb_agg(to_jsonb(usage) ORDER BY lower(usage.name), usage.id), '[]'::jsonb)
            FROM (
              SELECT f.id, f.name, r.draft, r.published, f.enabled AS active,
                     f.archive_id IS NOT NULL AS archived, f.package_name,
                     CASE WHEN NOT p.is_test THEN coalesce(root.version,p.version) END AS package_version,
                     coalesce(p.is_test, false) AS package_test
              FROM flow_credentials r
              JOIN flows f ON f.tenant_id = r.tenant_id AND f.id = r.flow_id
              LEFT JOIN flow_package_releases p ON p.tenant_id = f.tenant_id AND p.id = f.package_release_id
              LEFT JOIN flow_package_releases root ON root.tenant_id=p.tenant_id AND root.id=p.deployment_of
              WHERE r.tenant_id = $1 AND r.credential_id = $2
              ORDER BY lower(f.name), f.id LIMIT $4 OFFSET $3
            ) usage)
         FROM credentials WHERE tenant_id = $1 AND id = $2",
    )
    .bind(address.tenant)
    .bind(address.credential)
    .bind(offset)
    .bind(limit)
    .fetch_optional(pool)
    .await?)
}

pub async fn get(pool: &PgPool, address: Address) -> Result<Option<Metadata>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        meta_columns!(),
        " FROM credentials WHERE tenant_id = $1 AND id = $2"
    ))
    .bind(address.tenant)
    .bind(address.credential)
    .fetch_optional(pool)
    .await?)
}

pub async fn sealed(pool: &PgPool, address: Address) -> Result<Option<Encrypted>> {
    load_sealed(pool, address, false).await
}

pub async fn load_sealed(
    pool: &PgPool,
    address: Address,
    protected: bool,
) -> Result<Option<Encrypted>> {
    Ok(sqlx::query_as(concat!(
        "SELECT ",
        meta_columns!(),
        ", sealed_fields FROM credentials WHERE tenant_id = $1 AND id = $2
         AND (protected_only OR type IN ('protectedValue','forgejoJob','forgejoActor')) = $3"
    ))
    .bind(address.tenant)
    .bind(address.credential)
    .bind(protected)
    .fetch_optional(pool)
    .await?)
}

pub struct Create<'a> {
    pub address: Address,
    pub owner: Uuid,
    pub name: &'a str,
    pub kind: &'a str,
    pub key_id: &'a str,
    pub sealed_fields: &'a SealedFields,
    pub public_meta: &'a PublicMeta,
    pub inbound_verifier: Option<&'a str>,
}

pub async fn create(pool: &PgPool, credential: Create<'_>) -> Result<Metadata> {
    create_with_sources(pool, credential, &ExternalFields::new()).await
}

pub async fn create_with_sources(
    pool: &PgPool,
    credential: Create<'_>,
    references: &ExternalFields,
) -> Result<Metadata> {
    create_with_sources_and_app(pool, credential, references, &Default::default(), None).await
}

pub async fn create_with_sources_and_app(
    pool: &PgPool,
    credential: Create<'_>,
    references: &ExternalFields,
    managed: &crate::secret_managers::Bindings,
    oauth_app_id: Option<Uuid>,
) -> Result<Metadata> {
    let mut tx = pool.begin().await?;
    if credential.kind.starts_with("plugin:") {
        let query = if credential.kind.starts_with("plugin:devlink.") {
            "SELECT 1 FROM enabled_dev_plugins WHERE tenant_id=$1 AND $2=ANY(approved_types) FOR SHARE"
        } else {
            "SELECT 1 FROM plugin_versions WHERE tenant_id=$1 AND (enabled OR cardinality(kinds)=0)
             AND $2=ANY(approved_types) FOR SHARE"
        };
        sqlx::query(query)
            .bind(credential.address.tenant)
            .bind(credential.kind)
            .fetch_one(&mut *tx)
            .await?;
    }
    let managed = crate::secret_managers::bind(&mut tx, credential.address.tenant, managed).await?;
    let row=sqlx::query_as(concat!(
        "INSERT INTO credentials (tenant_id, id, created_by, name, type, key_id, sealed_fields,
                                  public_meta, inbound_verifier, external_fields, oauth_app_id,managed_fields)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11,$12) RETURNING ",
        meta_columns!()
    ))
    .bind(credential.address.tenant)
    .bind(credential.address.credential)
    .bind(credential.owner)
    .bind(credential.name)
    .bind(credential.kind)
    .bind(credential.key_id)
    .bind(Json(credential.sealed_fields))
    .bind(Json(credential.public_meta))
    .bind(credential.inbound_verifier)
    .bind(Json(references))
    .bind(oauth_app_id).bind(Json(managed))
    .fetch_one(&mut *tx).await?;
    tx.commit().await?;
    Ok(row)
}

/// Atomically merges public and write-only fields. A key ID mismatch requires
/// offline rotation before the server may add boxes encrypted for a new key.
pub async fn update(
    pool: &PgPool,
    address: Address,
    name: &str,
    key_id: &str,
    fields: &SealedFields,
    public: &PublicMeta,
    inbound_verifier: Option<&str>,
) -> Result<Option<Metadata>> {
    update_sources(
        pool,
        address,
        Changes {
            name,
            key_id,
            fields,
            public,
            inbound_verifier,
            clear_inbound_verifier: false,
            clear_webhook_verifier: false,
            references: &ExternalFields::new(),
            managed: &Default::default(),
        },
    )
    .await
}

pub struct Changes<'a> {
    pub name: &'a str,
    pub key_id: &'a str,
    pub fields: &'a SealedFields,
    pub public: &'a PublicMeta,
    pub inbound_verifier: Option<&'a str>,
    pub clear_inbound_verifier: bool,
    pub clear_webhook_verifier: bool,
    pub managed: &'a crate::secret_managers::Bindings,
    pub references: &'a ExternalFields,
}

pub async fn update_sources(
    pool: &PgPool,
    address: Address,
    changes: Changes<'_>,
) -> Result<Option<Metadata>> {
    update_at(pool, address, changes, None, false, None).await
}

pub async fn update_at(
    pool: &PgPool,
    address: Address,
    changes: Changes<'_>,
    expected: Option<DateTime<Utc>>,
    reset_oauth: bool,
    moving_plugin: Option<&str>,
) -> Result<Option<Metadata>> {
    let mut tx = pool.begin().await?;
    if let Some(selected) = moving_plugin {
        // Link confirmation takes a shared lock on this row. Recheck all
        // grants with the row locked so a concurrent link cannot be missed.
        let Some(Json(mut merged)) = sqlx::query_scalar::<_,Json<PublicMeta>>(
            "SELECT public_meta FROM credentials WHERE tenant_id=$1 AND id=$2 AND updated_at=$3 FOR UPDATE"
        ).bind(address.tenant).bind(address.credential).bind(expected).fetch_optional(&mut *tx).await? else {
            return Ok(None);
        };
        merged.extend(changes.public.clone());
        if crate::plugin_links::incompatible_edit(&mut tx, address, selected, &merged)
            .await?
            .is_some()
        {
            return Ok(None);
        }
    }
    let managed = crate::secret_managers::bind(&mut tx, address.tenant, changes.managed).await?;
    // Recheck anonymous MQTT edits atomically in case a password was added
    // after the API validated the transport change.
    let update = sqlx::query_as(concat!(
        "UPDATE credentials SET name = coalesce(nullif($3, ''), name),
              mcp_automatic = CASE WHEN type='mcpServer' AND (public_meta || $6::jsonb <> public_meta
                  OR $5::jsonb <> '{}' OR $8::jsonb <> '{}' OR $9::jsonb <> '{}')
                  THEN '{}'::jsonb ELSE mcp_automatic END,
              key_id = CASE WHEN sealed_fields = '{}'::jsonb THEN $4 ELSE key_id END,
              oauth_authorized_at = CASE WHEN $12 OR plugin_contract->'definition'->'auth'->>'kind'='oauth2_authorization_code'
                  AND ($5::jsonb <> '{}' OR $8::jsonb <> '{}' OR $9::jsonb <> '{}' OR public_meta || $6::jsonb <> public_meta)
                  THEN NULL ELSE oauth_authorized_at END,
              sealed_fields = ((CASE WHEN $12 OR plugin_contract->'definition'->'auth'->>'kind'='oauth2_authorization_code'
                  AND ($5::jsonb <> '{}' OR $8::jsonb <> '{}' OR $9::jsonb <> '{}' OR public_meta || $6::jsonb <> public_meta)
                  THEN sealed_fields - 'accessToken' - 'expiresAt' - 'refreshToken' - 'grantedScope'
                  WHEN $5::jsonb ? 'clientSecret' OR $8::jsonb ? 'clientSecret' OR $9::jsonb ? 'clientSecret'
                                    THEN sealed_fields - 'accessToken' - 'expiresAt'
                                    ELSE sealed_fields END) - ARRAY(SELECT jsonb_object_keys($8::jsonb || $9::jsonb))) || $5,
              external_fields = (external_fields - ARRAY(SELECT jsonb_object_keys($5 || $9::jsonb))) || $8,
              managed_fields = (managed_fields - ARRAY(SELECT jsonb_object_keys($5 || $8::jsonb))) || $9,
               public_meta = public_meta || $6,
               inbound_verifier = CASE WHEN $10 THEN NULL ELSE coalesce($7, inbound_verifier) END,
               updated_at = clock_timestamp()
          WHERE tenant_id = $1 AND id = $2
            AND ($11::timestamptz IS NULL OR updated_at=$11)
            AND NOT protected_only
            AND (key_id = $4 OR $5 = '{}'::jsonb OR sealed_fields = '{}'::jsonb)
            AND (type <> 'mqtt' OR NOT ($6::jsonb ? 'tls') OR $5::jsonb ? 'password'
                 OR (sealed_fields = '{}' AND external_fields = '{}' AND managed_fields = '{}'
                     AND $8::jsonb = '{}' AND $9::jsonb = '{}'))
         RETURNING ",
        meta_columns!()
    ))
    .bind(address.tenant)
    .bind(address.credential)
    .bind(changes.name)
    .bind(changes.key_id)
    .bind(Json(changes.fields))
    .bind(Json(changes.public))
    .bind(changes.inbound_verifier)
    .bind(Json(changes.references)).bind(Json(managed))
    .bind(changes.clear_inbound_verifier)
    .bind(expected)
    .bind(reset_oauth);
    let Some(version) = changes.public.get(MQTT_PROTOCOL_VERSION) else {
        let row = update.fetch_optional(&mut *tx).await?;
        if row.is_some() {
            if reset_oauth {
                sqlx::query("UPDATE credential_jobs SET status='failed', state_hash=NULL, sealed_payload='{}',
                    error='Credential changed; reconnect', finished_at=now()
                    WHERE tenant_id=$1 AND credential_id=$2 AND kind='oauth_exchange'
                      AND status IN ('awaiting_callback','queued','running')")
                    .bind(address.tenant).bind(address.credential).execute(&mut *tx).await?;
            }
            if changes.clear_webhook_verifier {
                sqlx::query(
                    "DELETE FROM webhook_verifiers WHERE tenant_id = $1 AND credential_id = $2",
                )
                .bind(address.tenant)
                .bind(address.credential)
                .execute(&mut *tx)
                .await?;
            }
            tx.commit().await?;
        }
        return Ok(row);
    };
    let previous: Option<String> = sqlx::query_scalar(
        "SELECT coalesce(public_meta->>$3::text, $4) FROM credentials
         WHERE tenant_id = $1 AND id = $2 AND type = 'mqtt' FOR NO KEY UPDATE",
    )
    .bind(address.tenant)
    .bind(address.credential)
    .bind(MQTT_PROTOCOL_VERSION)
    .bind(MqttVersion::V311.as_str())
    .fetch_optional(&mut *tx)
    .await?;
    let metadata = update.fetch_optional(&mut *tx).await?;
    if metadata.is_some() && previous.is_some_and(|previous| &previous != version) {
        crate::event_triggers::restart_mqtt_sessions(&mut tx, address).await?;
    }
    if metadata.is_some() {
        if changes.clear_webhook_verifier {
            sqlx::query(
                "DELETE FROM webhook_verifiers WHERE tenant_id = $1 AND credential_id = $2",
            )
            .bind(address.tenant)
            .bind(address.credential)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
    }
    Ok(metadata)
}

/// Replace every secret without opening the old boxes. Only an unchanged row
/// sealed under a different key can be recovered this way.
pub async fn replace_secrets(
    pool: &PgPool,
    address: Address,
    expected: DateTime<Utc>,
    key_id: &str,
    fields: &SealedFields,
    inbound_verifier: Option<&str>,
) -> Result<Option<Metadata>> {
    let mut tx = pool.begin().await?;
    let updated = sqlx::query_as(concat!(
        "UPDATE credentials SET key_id = $4, sealed_fields = $5, inbound_verifier = $6,
                                external_fields = external_fields - ARRAY(SELECT jsonb_object_keys($5)),
                managed_fields = managed_fields - ARRAY(SELECT jsonb_object_keys($5)),
                                oauth_authorized_at = NULL,
                                updated_at = clock_timestamp()
         WHERE tenant_id = $1 AND id = $2 AND updated_at = $3 AND key_id <> $4 AND NOT protected_only
         RETURNING ",
        meta_columns!()
    ))
    .bind(address.tenant)
    .bind(address.credential)
    .bind(expected)
    .bind(key_id)
    .bind(Json(fields))
    .bind(inbound_verifier)
    .fetch_optional(&mut *tx)
    .await?;
    if updated.is_some() {
        sqlx::query("DELETE FROM webhook_verifiers WHERE tenant_id = $1 AND credential_id = $2")
            .bind(address.tenant)
            .bind(address.credential)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
    }
    Ok(updated)
}

#[derive(sqlx::FromRow)]
pub struct Inbound {
    pub kind: String,
    pub public_meta: Json<PublicMeta>,
    pub verifier: Option<String>,
    pub managed_fields: Json<crate::secret_managers::Approved>,
}

/// How a caller proves access to an incoming webhook.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboundScheme<'a> {
    Bearer,
    Basic { username: &'a str },
    Header { name: &'a str },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboundSecret<'a> {
    Local {
        verifier: &'a str,
    },
    Managed {
        field: &'static str,
        reference: Uuid,
    },
}

impl Inbound {
    /// The check that request handling applies and the webhook list reports.
    /// `None` means that no request can pass.
    pub fn requirement(&self) -> Option<(InboundScheme<'_>, InboundSecret<'_>)> {
        let meta = &self.public_meta.0;
        let scheme = match self.kind.as_str() {
            "webhookBearer" => InboundScheme::Bearer,
            "webhookBasic" => InboundScheme::Basic {
                username: meta.get("username")?,
            },
            "webhookHeader" => InboundScheme::Header {
                name: meta.get("header").filter(|name| header_name(name))?,
            },
            _ => return None,
        };
        let field = wormation_credentials::descriptor::by_id(&self.kind)?.inbound_secret()?;
        let secret = match self.managed_fields.0.get(field) {
            Some(reference) => InboundSecret::Managed {
                field,
                reference: *reference,
            },
            None => InboundSecret::Local {
                verifier: self.verifier.as_deref()?,
            },
        };
        Some((scheme, secret))
    }
}

fn header_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

pub async fn inbound(pool: &PgPool, address: Address) -> Result<Option<Inbound>> {
    Ok(sqlx::query_as(
        "SELECT type AS kind, public_meta, inbound_verifier AS verifier, managed_fields
           FROM credentials WHERE tenant_id = $1 AND id = $2",
    )
    .bind(address.tenant)
    .bind(address.credential)
    .fetch_optional(pool)
    .await?)
}

/// Saves renewed tokens. The connection itself stays the same, so its running
/// lookups and their pages move to the new version instead of being refused.
pub async fn store_tokens<'e>(
    pool: impl sqlx::PgExecutor<'e>,
    address: Address,
    version: DateTime<Utc>,
    key_id: &str,
    fields: &SealedFields,
) -> Result<bool> {
    let stored: i64 = sqlx::query_scalar(
        "WITH stored AS (
             UPDATE credentials SET key_id = $4, sealed_fields = sealed_fields || $5,
                                    updated_at = clock_timestamp()
             WHERE tenant_id = $1 AND id = $2 AND updated_at = $3
               AND NOT protected_only AND (key_id = $4 OR sealed_fields = '{}'::jsonb)
             RETURNING updated_at
         ), choices AS (
             UPDATE credential_jobs j SET credential_version = stored.updated_at FROM stored
             WHERE j.tenant_id = $1 AND j.credential_id = $2 AND j.credential_version = $3
               AND j.kind = 'plugin_choices'
         )
         SELECT count(*) FROM stored",
    )
    .bind(address.tenant)
    .bind(address.credential)
    .bind(version)
    .bind(key_id)
    .bind(Json(fields))
    .fetch_one(pool)
    .await?;
    Ok(stored != 0)
}

pub enum Delete {
    Deleted,
    Referenced,
    NotFound,
}

pub async fn delete(pool: &PgPool, address: Address, force: bool) -> Result<Delete> {
    let mut tx = pool.begin().await?;
    // Blocks new references until deletion or rollback.
    let exists: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM credentials WHERE tenant_id = $1 AND id = $2 FOR UPDATE",
    )
    .bind(address.tenant)
    .bind(address.credential)
    .fetch_optional(&mut *tx)
    .await?;
    if exists.is_none() {
        return Ok(Delete::NotFound);
    }
    if sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM github_search_settings WHERE tenant_id=$1 AND $2 IN (credential_id,release_credential_id))
            OR EXISTS(SELECT FROM plugin_http_bindings WHERE tenant_id=$1 AND state <> 'retired'
                         AND $2 IN (auth,source,destination))",
    )
    .bind(address.tenant)
    .bind(address.credential)
    .fetch_one(&mut *tx)
    .await?
    {
        return Ok(Delete::Referenced);
    }
    if force {
        sqlx::query("DELETE FROM flow_credentials WHERE tenant_id = $1 AND credential_id = $2")
            .bind(address.tenant)
            .bind(address.credential)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "DELETE FROM dashboard_credentials WHERE tenant_id = $1 AND credential_id = $2",
        )
        .bind(address.tenant)
        .bind(address.credential)
        .execute(&mut *tx)
        .await?;
    }
    let outcome = sqlx::query(
        "DELETE FROM credentials WHERE tenant_id = $1 AND id = $2
           AND NOT EXISTS (SELECT 1 FROM flow_credentials WHERE tenant_id = $1 AND credential_id = $2)
           AND NOT EXISTS (SELECT 1 FROM dashboard_credentials WHERE tenant_id = $1 AND credential_id = $2)",
    ).bind(address.tenant).bind(address.credential).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(if outcome.rows_affected() == 1 {
        Delete::Deleted
    } else {
        Delete::Referenced
    })
}

/// Re-encrypt a key's rows in one atomic, offline maintenance transaction.
pub async fn rotate(pool: &PgPool, old: &OpenKey, new: &OpenKey) -> Result<u64> {
    let old_id = old.public().id();
    let new_key = new.public();
    let new_id = new_key.id();
    if old_id == new_id {
        return Ok(0);
    }

    let mut tx = pool.begin().await?;
    let mut count = 0;
    let mut after = None;
    loop {
        let rows: Vec<(Uuid, Uuid, Json<SealedFields>)> = sqlx::query_as(
            "SELECT tenant_id, id, sealed_fields FROM credentials
              WHERE key_id = $1 AND ($2::uuid IS NULL OR (id, tenant_id) > ($2, $3))
              ORDER BY id, tenant_id LIMIT 100 FOR UPDATE",
        )
        .bind(&old_id)
        .bind(after.map(|(id, _)| id))
        .bind(after.map(|(_, tenant)| tenant))
        .fetch_all(&mut *tx)
        .await?;
        if rows.is_empty() {
            break;
        }
        for (tenant, credential, sealed) in rows {
            let address = Address { tenant, credential };
            let open = old.open_fields(address, &sealed.0)?;
            let updated = new_key.seal_fields(address, &open)?;
            sqlx::query(
                "UPDATE credentials SET sealed_fields = $3, key_id = $4, updated_at = clock_timestamp()
                 WHERE tenant_id = $1 AND id = $2",
            )
            .bind(tenant).bind(credential).bind(Json(updated)).bind(&new_id)
            .execute(&mut *tx).await?;
            count += 1;
            after = Some((credential, tenant));
        }
    }
    count += crate::oauth_apps::rotate_in_tx(&mut tx, old, new, false).await?;
    count += crate::oauth_apps::rotate_in_tx(&mut tx, old, new, true).await?;
    tx.commit().await?;
    Ok(count)
}

/// The contract of the plugin version that owns a stored credential, for
/// worker-side token refresh. Only an explicit move changes it.
pub async fn plugin_definition(
    pool: &PgPool,
    address: Address,
) -> Result<Option<wormation_credentials::plugin::Definition>> {
    let definition: Option<Option<sqlx::types::Json<wormation_credentials::plugin::Definition>>> =
        sqlx::query_scalar(
            "SELECT coalesce(c.plugin_contract->'definition',
                (SELECT d.credential_recipes->c.type->'definition' FROM enabled_dev_plugins d
                 WHERE d.tenant_id=c.tenant_id AND c.type=ANY(d.approved_types) LIMIT 1))
             FROM credentials c WHERE c.tenant_id = $1 AND c.id = $2",
        )
        .bind(address.tenant)
        .bind(address.credential)
        .fetch_optional(pool)
        .await?;
    Ok(definition.flatten().map(|d| d.0))
}
