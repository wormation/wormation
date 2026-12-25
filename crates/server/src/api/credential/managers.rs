use super::*;
use std::collections::HashMap;
use wormation_app::secret_managers::{origin, validate_path};
use wormation_db::secret_managers::{self as db, Binding, Bindings, Connection, Manager, Probe};

pub(super) fn admin(p: &auth::Principal) -> Result<(), Status> {
    if p.session_user().is_none() || !p.allows(Scope::Admin) {
        return Err(Status::permission_denied("Tenant administrator required"));
    }
    Ok(())
}
fn connect(input: pb::ConnectLocator) -> Result<db::ConnectLocator, Status> {
    let locator = db::ConnectLocator {
        vault_id: input.vault_id,
        item_id: input.item_id,
        field_id: input.field_id,
    };
    if !locator.valid() {
        return Err(Status::invalid_argument(
            "Check the vault, item and field IDs",
        ));
    }
    Ok(locator)
}

pub(super) fn bindings(
    p: &auth::Principal,
    fields: HashMap<String, pb::ManagedSecret>,
) -> Result<Bindings, Status> {
    if !fields.is_empty() {
        admin(p)?;
    }
    fields
        .into_iter()
        .map(|(field, r)| {
            let binding = if !r.id.is_empty() {
                if !r.manager_id.is_empty()
                    || !r.path.is_empty()
                    || !r.key.is_empty()
                    || r.connect.is_some()
                {
                    return Err(Status::invalid_argument(
                        "Select an existing ID or a new key",
                    ));
                }
                Binding::Approved(parse_id(&r.id)?)
            } else {
                if r.label.trim().is_empty() || r.label.len() > 1250 || r.label.contains('\0') {
                    return Err(Status::invalid_argument("Enter a reference label"));
                }
                let manager_id = parse_id(&r.manager_id)?;
                let label = r.label.trim().into();
                if let Some(locator) = r.connect {
                    if !r.path.is_empty() || !r.key.is_empty() {
                        return Err(Status::invalid_argument("Choose one secret locator"));
                    }
                    Binding::Connect {
                        manager_id,
                        label,
                        connect: connect(locator)?,
                    }
                } else {
                    validate_path(&r.path, &r.key).map_err(Status::invalid_argument)?;
                    Binding::Draft {
                        manager_id,
                        label,
                        path: r.path,
                        key: r.key,
                    }
                }
            };
            Ok((field, binding))
        })
        .collect()
}
/// Reject missing, foreign, or incompatible references before queuing a
/// connection test. The save transaction still validates them under lock.
pub(super) async fn validate_bindings(
    pool: &wormation_db::PgPool,
    tenant: Uuid,
    fields: &Bindings,
) -> Result<(), Status> {
    if !db::valid_bindings(pool, tenant, fields)
        .await
        .map_err(db_err)?
    {
        return Err(Status::invalid_argument(
            "Choose a valid secret reference in this tenant",
        ));
    }
    Ok(())
}

pub(super) fn oauth(
    p: &auth::Principal,
    fields: HashMap<String, pb::ManagedSecret>,
    input: &str,
    alias: Option<&str>,
) -> Result<Bindings, Status> {
    if !fields.is_empty()
        && (!input.is_empty()
            || alias.is_some()
            || fields.len() != 1
            || !fields.contains_key("clientSecret"))
    {
        return Err(Status::invalid_argument("Choose one client secret source"));
    }
    bindings(p, fields)
}
pub(super) fn output(ids: db::Approved) -> HashMap<String, pb::ManagedSecret> {
    ids.into_iter()
        .map(|(k, id)| {
            (
                k,
                pb::ManagedSecret {
                    id: id.to_string(),
                    ..Default::default()
                },
            )
        })
        .collect()
}
pub(super) fn metadata(m: Manager) -> pb::SecretManager {
    pb::SecretManager {
        id: m.id.to_string(),
        name: m.name,
        provider: m.provider,
        origin: m.origin,
        mount: m.mount,
        auth_mount: m.auth_mount,
        revision: m.revision,
        checked_at: m.checked_at.map(|t| t.to_rfc3339()).unwrap_or_default(),
        result: m.result.unwrap_or_default(),
    }
}
impl CredentialApi {
    pub(super) async fn prepare(
        &self,
        tenant: Uuid,
        input: pb::SaveSecretManagerRequest,
    ) -> Result<(Connection, bool), Status> {
        let m = input
            .manager
            .ok_or_else(|| Status::invalid_argument("Select a manager"))?;
        let name = validate_name(&m.name)?;
        let valid = match m.provider.as_str() {
            "openbao" | "vault" => {
                wormation_credentials::external::vault_path(&m.mount)
                    && (m.auth_mount.is_empty()
                        || wormation_credentials::external::vault_path(&m.auth_mount))
            }
            "onepassword" => {
                m.mount.is_empty() && m.auth_mount.is_empty() && input.role_id.is_empty()
            }
            _ => false,
        };
        if name.is_empty() || !valid {
            return Err(Status::invalid_argument("Check name, provider and mount"));
        }
        let origin = origin(&m.origin).map_err(Status::invalid_argument)?;
        let current = if m.id.is_empty() && m.revision == 0 {
            None
        } else {
            Some(
                db::get(&self.state.pool, tenant, parse_id(&m.id)?)
                    .await
                    .map_err(db_err)?
                    .filter(|c| c.config.revision == m.revision)
                    .ok_or_else(|| {
                        Status::aborted("Manager changed or removed. Reload settings.")
                    })?,
            )
        };
        if current
            .as_ref()
            .is_some_and(|c| c.config.provider != m.provider)
        {
            return Err(Status::invalid_argument(
                "Create a new manager to change provider",
            ));
        }
        let id = current.as_ref().map_or_else(Uuid::new_v4, |c| c.config.id);
        let key = self.key()?;
        let config = Manager {
            id,
            name: name.into(),
            provider: m.provider,
            origin,
            mount: m.mount,
            auth_mount: m.auth_mount,
            revision: m.revision,
            checked_at: None,
            result: None,
        };
        let unchanged = input.secret.is_empty() && input.role_id.is_empty();
        let sealed_fields = if unchanged {
            let c = current
                .filter(|c| {
                    c.config.origin == config.origin
                        && c.config.auth_mount == config.auth_mount
                        && c.key_id == key.id()
                })
                .ok_or_else(|| {
                    Status::invalid_argument(
                        "Enter fresh login credentials for this server and authentication method",
                    )
                })?;
            let same = c.config.mount == config.mount
                && c.config.provider == config.provider
                && c.config.name == config.name;
            return Ok((Connection { config, ..c }, same));
        } else {
            if input.secret.trim().is_empty()
                || input.secret.len() > 16384
                || input.role_id.len() > 16384
                || config.auth_mount.is_empty() != input.role_id.trim().is_empty()
            {
                return Err(Status::invalid_argument(
                    "Provide a token or both AppRole fields",
                ));
            }
            let auth = SecretFields::from_strings(BTreeMap::from([
                ("secret".into(), input.secret),
                ("role".into(), input.role_id),
            ]));
            key.seal_fields(
                Address {
                    tenant,
                    credential: id,
                },
                &auth,
            )
            .map_err(|_| Status::internal("Could not seal login"))?
        };
        Ok((
            Connection {
                config,
                key_id: key.id(),
                sealed_fields: sqlx::types::Json(sealed_fields),
            },
            false,
        ))
    }
    pub(super) async fn probe(
        &self,
        p: &auth::Principal,
        input: pb::CheckSecretManagerRequest,
    ) -> Result<pb::CheckSecretManagerResponse, Status> {
        let tenant = p.tenant_id;
        let (c, stored) = self
            .prepare(
                tenant,
                input
                    .draft
                    .ok_or_else(|| Status::invalid_argument("Missing manager"))?,
            )
            .await?;
        let kv = !input.path.is_empty() || !input.key.is_empty();
        let selector = input.connect.map(connect).transpose()?;
        if (c.config.provider == "onepassword") != selector.is_some() || (kv && selector.is_some())
        {
            return Err(Status::invalid_argument(
                "Check a known secret using the provider's IDs",
            ));
        }
        let read = kv || selector.is_some();
        if kv {
            validate_path(&input.path, &input.key).map_err(Status::invalid_argument)?;
        }
        let m = c.config;
        let job = Uuid::new_v4();
        let pool = &self.state.pool;
        let meta = credential_jobs::DraftTestMeta {
            kind: "secretManager".into(),
            public_meta: Default::default(),
            external_fields: Default::default(),
            managed_fields: Default::default(),
            probe: Some(Probe {
                id: m.id,
                provider: Some(m.provider.clone()),
                connect: selector,
                origin: m.origin.clone(),
                mount: m.mount.clone(),
                auth_mount: m.auth_mount.clone(),
                path: input.path,
                key: input.key,
            }),
        };
        credential_jobs::draft_test(pool, tenant, None, job, &meta, &c.sealed_fields.0)
            .await
            .map_err(db_err)?;
        let mut response = pb::CheckSecretManagerResponse {
            ok: false,
            result: "No worker responded. Check worker availability.".into(),
        };
        for _ in 0..100 {
            tokio::time::sleep(Duration::from_millis(200)).await;
            let Some(status) = credential_jobs::status(pool, tenant, job)
                .await
                .map_err(db_err)?
            else {
                break;
            };
            if status.status == "succeeded" {
                response.ok = true;
                response.result = if m.provider == "onepassword" {
                    "Field is readable"
                } else if read {
                    "Key is readable"
                } else {
                    "Authenticated"
                }
                .into();
                break;
            }
            if status.status == "failed" {
                response.result = status.error.unwrap_or_else(|| "Connection failed".into());
                break;
            }
        }
        if stored {
            db::record(pool, tenant, &m, &response.result)
                .await
                .map_err(db_err)?;
        }
        super::super::audit(
            pool,
            p,
            if response.ok {
                "secret_manager.check_success"
            } else {
                "secret_manager.check_failed"
            },
            Some(m.id),
        )
        .await;
        Ok(response)
    }
}

/// The descriptor needs the union of externally supplied fields for required,
/// duplicate and webhook validation. The placeholder never enters storage.
pub(super) fn validation_sources(
    references: &wormation_credentials::ExternalFields,
    managed: &Bindings,
) -> Result<wormation_credentials::ExternalFields, Status> {
    let mut sources = references.clone();
    for field in managed.keys() {
        if sources.insert(field.clone(), "managed".into()).is_some() {
            return Err(Status::invalid_argument("Choose one source per field"));
        }
    }
    Ok(sources)
}
