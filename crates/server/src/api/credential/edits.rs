use super::*;
use edit::Policy;
use wormation_credentials::{ExternalFields, PublicMeta};
use wormation_db::PgPool;

pub(super) fn configured_secrets(row: &credentials::Metadata) -> Vec<String> {
    row.sealed_names
        .iter()
        .filter(|s| {
            !matches!(
                s.as_str(),
                "accessToken" | "refreshToken" | "grantedScope" | "expiresAt"
            )
        })
        .chain(row.external_fields.keys())
        .chain(row.managed_fields.keys())
        .cloned()
        .collect()
}

pub(super) struct Edit<'a> {
    pub public: &'a mut PublicMeta,
    pub current: &'a credentials::Metadata,
    pub secrets: &'a SecretFields,
    pub sources: &'a ExternalFields,
    pub expected: Option<&'a str>,
    pub approval: Option<pb::SftpHostKeyApproval>,
    pub testing: bool,
}

pub(super) struct Checked {
    pub snapshot: bool,
    pub reset_oauth: bool,
}

impl Kind<'_> {
    fn policy(&self, name: &str) -> Policy {
        match &self.schema {
            Schema::Builtin(_) => edit::builtin(self.id, name),
            Schema::Plugin(g) => edit::plugin(&g.recipe.definition.auth, name, false),
        }
    }

    pub(super) async fn check_edit(
        &self,
        pool: &PgPool,
        address: Address,
        input: Edit<'_>,
    ) -> Result<Checked, Status> {
        let Edit {
            public,
            current,
            secrets,
            sources,
            expected,
            approval,
            testing,
        } = input;
        if current.protected_only {
            return Err(Status::failed_precondition(
                "This credential is managed by its issuing operation",
            ));
        }
        if let Some(expected) = expected
            && DateTime::parse_from_rfc3339(expected)
                .map(|d| d.to_utc())
                .ok()
                != Some(current.updated_at)
        {
            return Err(Status::failed_precondition(
                "Credential changed; reload Credentials and try again",
            ));
        }
        let saved = &current.public_meta.0;
        validate_legacy_webhook(current, secrets)?;
        let mut moved = false;
        let mut unchanged_tls = false;
        for (name, value) in public.iter() {
            let old = saved.get(name).map_or("", String::as_str);
            if !edit::changed(self.id, name, old, value).map_err(invalid_field)? {
                unchanged_tls |= name == "tls";
                continue;
            }
            if matches!(self.schema, Schema::Builtin(_)) && edit::fixed(saved, name) {
                return Err(Status::invalid_argument(
                    "This setting belongs to the service preset",
                ));
            }
            match self.policy(name) {
                Policy::Locked(reason) => return Err(Status::invalid_argument(reason)),
                Policy::Destination => moved = true,
                Policy::Public => (),
                Policy::Secret => return Err(Status::invalid_argument("Invalid public field")),
            }
        }
        public.remove("fingerprint");
        if unchanged_tls {
            public.remove("tls");
        }
        let mut merged = saved.clone();
        merged.extend(public.clone());
        let replaced = secrets.keys().next().is_some() || !sources.is_empty();
        let configured = configured_secrets(current);
        let (oauth, consent, mutable_target) = match &self.schema {
            Schema::Builtin(b) => (
                matches!(
                    self.id,
                    oauth::CLIENT_CREDENTIALS | oauth::AUTHORIZATION_CODE
                ),
                self.id == oauth::AUTHORIZATION_CODE,
                b.fields
                    .iter()
                    .any(|f| self.policy(f.name) == Policy::Destination),
            ),
            Schema::Plugin(g) => {
                let d = &g.recipe.definition;
                (
                    d.oauth(),
                    d.requires_consent(),
                    d.credential_origin() || d.oauth(),
                )
            }
        };
        if expected.is_none() && (moved || (replaced && mutable_target)) {
            return Err(Status::invalid_argument(
                "Upgrade the editor and reload Credentials before changing connection settings or secrets",
            ));
        }
        let plugin_consent_edit =
            consent && matches!(self.schema, Schema::Plugin(_)) && merged != *saved;
        let reset_oauth = oauth && (moved || replaced || plugin_consent_edit);
        if consent && testing && reset_oauth {
            return Err(Status::failed_precondition(
                "Save & Connect before testing the changed OAuth connection",
            ));
        }
        if moved {
            if current.oauth_app_id.is_some() {
                return Err(Status::failed_precondition(
                    "This connection uses a shared OAuth app. Create a separate credential.",
                ));
            }
            if let Schema::Builtin(descriptor) = &self.schema {
                // A legacy row can predate today's connection rules. Check
                // the entire public side without opening any saved secret.
                let mut fields = merged.clone();
                fields.remove(presets::PRESET_ID_FIELD);
                descriptor.split(fields, false).map_err(invalid_field)?;
                for field in descriptor.fields.iter().filter(|f| f.required && !f.secret) {
                    if !merged.contains_key(field.name) {
                        return Err(invalid_field(Error::RequiredField(field.name)));
                    }
                }
            }
            if !sources.is_empty()
                || self
                    .required_secrets()
                    .into_iter()
                    .chain(configured.iter().map(String::as_str))
                    .any(|name| !edit::fresh(secrets.get(name)))
                || secrets.keys().any(|name| !edit::fresh(secrets.get(name)))
            {
                return Err(Status::invalid_argument(
                    "To change this destination, re-enter the secrets locally or create a separate credential with approved references",
                ));
            }
            if self.id == "mqtt"
                && merged.get("username").is_some_and(|s| !s.is_empty())
                && !edit::fresh(secrets.get("password"))
            {
                return Err(Status::invalid_argument("Re-enter the MQTT password"));
            }
        }
        if self.id == "ldap" {
            let named = merged.get("bindDn").is_some_and(|v| !v.is_empty());
            let password = configured.iter().any(|s| s == "password")
                || secrets.get("password").is_some()
                || sources.contains_key("password");
            if named != password {
                return Err(Status::invalid_argument(
                    "LDAP requires both a bind DN and a password, or neither",
                ));
            }
        }
        if moved && matches!(self.id, "sftp" | "sshPassword" | "sshPrivateKey") {
            merged.remove("fingerprint");
            if let Some(pin) = approval {
                if !credential_jobs::draft_pin_allowed(
                    pool,
                    address,
                    current.updated_at,
                    parse_id(&pin.job_id)?,
                    &pin.fingerprint,
                    &merged,
                )
                .await
                .map_err(db_err)?
                {
                    return Err(Status::failed_precondition(
                        "Host key approval expired or target changed. Test again.",
                    ));
                }
                merged.insert("fingerprint".into(), pin.fingerprint.clone());
                public.insert("fingerprint".into(), pin.fingerprint);
            } else if !testing {
                return Err(Status::failed_precondition(
                    "Test connection and verify the new host key before saving",
                ));
            }
        } else if approval.is_some() {
            return Err(Status::invalid_argument(
                "Unexpected draft host key approval",
            ));
        }
        if moved && matches!(self.schema, Schema::Plugin(_)) {
            check_links(pool, address, self.id, &merged).await?;
        }
        if moved && testing {
            *public = merged;
        }
        Ok(Checked {
            snapshot: moved,
            reset_oauth,
        })
    }
}

async fn check_links(
    pool: &PgPool,
    address: Address,
    selected: &str,
    merged: &PublicMeta,
) -> Result<(), Status> {
    let mut db = pool.acquire().await.map_err(|error| db_err(error.into()))?;
    if let Some(link) =
        wormation_db::plugin_links::incompatible_edit(&mut db, address, selected, merged)
            .await
            .map_err(db_err)?
    {
        return Err(Status::failed_precondition(format!(
            "Connection is incompatible with linked plugin {link}; review its grants"
        )));
    }
    Ok(())
}
