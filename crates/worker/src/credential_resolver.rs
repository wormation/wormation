use chrono::Duration;
use wormation_credentials::{
    Address, CredentialResolver, OpenKey, ResolveError, Resolved, SecretFields, external, oauth,
};
use wormation_db::{PgPool, Uuid, credentials, oauth_apps};
use wormation_nodes::HttpOptions;

pub struct Services {
    client: reqwest::Client,
    options: HttpOptions,
    external: external::Store,
}

impl Services {
    pub fn new(options: HttpOptions, external: external::Store) -> Self {
        Self {
            client: options.authenticated_client(),
            options,
            external,
        }
    }

    pub async fn exchange(
        &self,
        credential: &Resolved,
        grant: oauth::Grant<'_>,
    ) -> Result<SecretFields, oauth::Error> {
        let url = credential
            .public
            .get("tokenUrl")
            .and_then(|url| reqwest::Url::parse(url).ok())
            .ok_or(oauth::Error::Incomplete)?;
        if !self.options.allows(&url) {
            return Err(oauth::Error::NetworkPolicy);
        }
        oauth::exchange(&self.client, credential, grant).await
    }
}

/// A plugin credential's token request. A token below the Service URL goes to
/// a host chosen by the credential's author, so it follows the network rules
/// of plugin requests instead of the worker's general setting.
struct PluginRequest {
    request: Resolved,
    connection: bool,
}

pub struct Resolver<'a> {
    pub pool: &'a PgPool,
    pub tenant: Uuid,
    pub key: Option<&'a OpenKey>,
    pub services: &'a Services,
}

#[async_trait::async_trait]
impl CredentialResolver for Resolver<'_> {
    async fn resolve(&self, id: Uuid) -> Result<Resolved, ResolveError> {
        self.resolve_saved(id, false).await
    }

    async fn protected(&self, binding: Uuid, id: Uuid) -> Result<Resolved, ResolveError> {
        if !wormation_db::protected_http::permits(self.pool, self.tenant, binding, id)
            .await
            .map_err(|_| ResolveError::Load)?
        {
            return Err(ResolveError::PluginNotGranted);
        }
        self.load_fields(
            Address {
                tenant: self.tenant,
                credential: id,
            },
            true,
        )
        .await
        .map(|(_, value)| value)
    }

    fn capture_key(&self) -> Option<wormation_credentials::SealKey> {
        self.key.map(OpenKey::public)
    }
}

impl Resolver<'_> {
    /// Builds the token request of a plugin credential. For a token path, the
    /// Service URL must be approved by a version that may use this credential.
    /// Linked versions can know the type under another recipe ID.
    async fn plugin_request(
        &self,
        definition: &wormation_credentials::plugin::Definition,
        credential: &Resolved,
        saved: Option<Uuid>,
        testing: bool,
    ) -> Result<PluginRequest, ResolveError> {
        let connection = definition.auth.token_path().is_some();
        if !connection {
            let none = wormation_credentials::plugin::Destinations::hosts(&[]);
            let request = definition
                .token_request(credential, none)
                .ok_or(oauth::Error::Incomplete)?;
            return Ok(PluginRequest {
                request,
                connection,
            });
        }
        let mut recipes = match saved {
            Some(id) => wormation_db::plugin_links::active(self.pool, self.tenant, &[id])
                .await
                .map_err(|_| ResolveError::Load)?
                .remove(&id)
                .unwrap_or_default(),
            None => Vec::new(),
        };
        if testing && !recipes.contains(&credential.kind) {
            recipes.push(credential.kind.clone());
        }
        for recipe in recipes {
            let grant = wormation_db::plugins::granted_recipe(self.pool, self.tenant, &recipe)
                .await
                .map_err(|_| ResolveError::Load)?;
            if let Some(request) =
                grant.and_then(|grant| definition.token_request(credential, grant.destinations()))
            {
                return Ok(PluginRequest {
                    request,
                    connection,
                });
            }
        }
        Err(ResolveError::PluginNotGranted)
    }

    async fn exchange(
        &self,
        credential: &Resolved,
        plugin: Option<&PluginRequest>,
        grant: oauth::Grant<'_>,
    ) -> Result<SecretFields, ResolveError> {
        let Some(plugin) = plugin.filter(|plugin| plugin.connection) else {
            let request = plugin.map_or(credential, |plugin| &plugin.request);
            return Ok(self.services.exchange(request, grant).await?);
        };
        let url = plugin
            .request
            .public
            .get("tokenUrl")
            .and_then(|url| reqwest::Url::parse(url).ok())
            .ok_or(oauth::Error::Incomplete)?;
        let client = self
            .plugin_client(&credential.kind, &url)
            .await?
            .map_err(oauth::Error::Blocked)?;
        oauth::exchange(&client, &plugin.request, grant)
            .await
            .map_err(|error| {
                match error {
                    oauth::Error::Rejected(status @ (400 | 401)) => oauth::Error::Client(status),
                    oauth::Error::Rejected(status @ (300..=399 | 404 | 405)) => {
                        oauth::Error::Endpoint(status)
                    }
                    oauth::Error::Transport(error) if HttpOptions::is_blocked(&error) => {
                        oauth::Error::Blocked(HttpOptions::plugin_error(error))
                    }
                    error => error,
                }
                .into()
            })
    }

    /// The client for a request to a plugin credential's own destination:
    /// public addresses and the tenant's allowlist, no redirects or proxies.
    /// The inner error explains a blocked address.
    pub async fn plugin_client(
        &self,
        kind: &str,
        url: &reqwest::Url,
    ) -> Result<Result<reqwest::Client, String>, ResolveError> {
        // Protocol 0.2 links keep their original public-only tests. Reviewed
        // 0.3 links follow the tenant network allowlist like their requests.
        let ranges = if kind.starts_with("plugin:devlink.")
            && !wormation_db::plugins_dev::reviewed_type(self.pool, self.tenant, kind)
                .await
                .map_err(|_| ResolveError::Load)?
        {
            Vec::new()
        } else {
            wormation_db::plugin_network::enabled(self.pool, self.tenant)
                .await
                .map_err(|_| ResolveError::Load)?
        };
        if !ranges.is_empty() {
            return Ok(HttpOptions::plugin_client(url, &ranges));
        }
        let options = HttpOptions {
            deny_private_networks: true,
        };
        Ok(if options.allows(url) {
            Ok(options.authenticated_client())
        } else {
            Err(HttpOptions::plugin_blocked(Some(url)))
        })
    }

    pub async fn resolve_for_test(&self, id: Uuid) -> Result<Resolved, ResolveError> {
        self.resolve_saved(id, true).await
    }

    async fn resolve_saved(&self, id: Uuid, testing: bool) -> Result<Resolved, ResolveError> {
        let address = Address {
            tenant: self.tenant,
            credential: id,
        };
        let (version, mut credential) = self.load(address).await?;
        // A plugin type with an OAuth strategy exchanges at the token URL fixed
        // in the credential's own (immutable) contract, or at the contract's
        // token path below its Service URL. Check the grant first.
        let plugin_request = if credential.kind.starts_with("plugin:") {
            match credentials::plugin_definition(self.pool, address)
                .await
                .map_err(|_| ResolveError::Load)?
            {
                Some(definition) if definition.oauth() => {
                    // Tests use the owner's approval; node calls require a live link.
                    let granted = if testing {
                        wormation_db::plugin_links::management_allowed(
                            self.pool,
                            self.tenant,
                            id,
                            &credential.kind,
                        )
                        .await
                    } else {
                        wormation_db::plugin_links::active(self.pool, self.tenant, &[id])
                            .await
                            .map(|active| active.contains_key(&id))
                    }
                    .map_err(|_| ResolveError::Load)?;
                    if !granted {
                        return Err(ResolveError::PluginNotGranted);
                    }
                    if oauth::token_is_valid_for(&credential.secrets, Duration::seconds(30)) {
                        return Ok(credential);
                    }
                    Some(
                        self.plugin_request(&definition, &credential, Some(id), testing)
                            .await?,
                    )
                }
                _ => return Ok(credential),
            }
        } else {
            None
        };
        if oauth::token_is_valid_for(&credential.secrets, Duration::seconds(30)) {
            return Ok(credential);
        }
        let grant = match plugin_request
            .as_ref()
            .map_or(&credential, |plugin| &plugin.request)
            .kind
            .as_str()
        {
            oauth::CLIENT_CREDENTIALS => oauth::Grant::ClientCredentials,
            oauth::AUTHORIZATION_CODE => match credential.secrets.get("refreshToken") {
                Some(refresh) => oauth::Grant::Refresh(refresh),
                None if oauth::token_is_valid_for(&credential.secrets, Duration::zero()) => {
                    return Ok(credential);
                }
                None => return Err(oauth::Error::NotAuthorized.into()),
            },
            _ => return Ok(credential),
        };
        let key = self.key.ok_or(ResolveError::Unavailable)?;
        // A refresh token may be single-use. Serialize exchanges across workers
        // and let a waiter reload the winner rather than replay the old token.
        if let Some(request) = &plugin_request
            && request.request.kind == oauth::AUTHORIZATION_CODE
        {
            let mut tx = self.pool.begin().await.map_err(|_| ResolveError::Load)?;
            let current: Option<bool> = sqlx::query_scalar(
                "SELECT updated_at=$3 FROM credentials WHERE tenant_id=$1 AND id=$2 FOR UPDATE",
            )
            .bind(address.tenant)
            .bind(address.credential)
            .bind(version)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|_| ResolveError::Load)?;
            if current != Some(true) {
                drop(tx);
                let (_, updated) = self.load(address).await?;
                return if oauth::token_is_valid_for(&updated.secrets, Duration::zero()) {
                    Ok(updated)
                } else {
                    Err(ResolveError::Changed)
                };
            }
            let tokens = self.services.exchange(&request.request, grant).await?;
            let public = key.public();
            let sealed = public
                .seal_fields(address, &tokens)
                .map_err(|_| ResolveError::Invalid)?;
            if !credentials::store_tokens(&mut *tx, address, version, &public.id(), &sealed)
                .await
                .map_err(|_| ResolveError::Load)?
            {
                return Err(ResolveError::Changed);
            }
            tx.commit().await.map_err(|_| ResolveError::Load)?;
            credential.secrets.extend(tokens);
            return Ok(credential);
        }
        let tokens = match self
            .exchange(&credential, plugin_request.as_ref(), grant)
            .await
        {
            Ok(tokens) => tokens,
            Err(error) => {
                let (_, reread) = self.load(address).await?;
                return if oauth::token_is_valid_for(&reread.secrets, Duration::zero()) {
                    Ok(reread)
                } else {
                    Err(error)
                };
            }
        };
        if self.persist(key, address, version, &tokens).await? {
            credential.secrets.extend(tokens);
            return Ok(credential);
        }
        let (_, updated) = self.load(address).await?;
        if oauth::token_is_valid_for(&updated.secrets, Duration::zero()) {
            Ok(updated)
        } else {
            Err(ResolveError::Changed)
        }
    }
}

impl Resolver<'_> {
    pub async fn load(
        &self,
        address: Address,
    ) -> Result<(chrono::DateTime<chrono::Utc>, Resolved), ResolveError> {
        self.load_fields(address, false).await
    }

    async fn load_fields(
        &self,
        address: Address,
        protected: bool,
    ) -> Result<(chrono::DateTime<chrono::Utc>, Resolved), ResolveError> {
        let encrypted = credentials::load_sealed(self.pool, address, protected)
            .await
            .map_err(|_| ResolveError::Load)?
            .ok_or(ResolveError::NotFound)?;
        let mut secrets = SecretFields::default();
        if encrypted.metadata.has_sealed_fields {
            let key = self.key.ok_or(ResolveError::Unavailable)?;
            if encrypted.metadata.key_id != key.public().id() {
                return Err(ResolveError::KeyMismatch);
            }
            secrets = key
                .open_fields(address, &encrypted.sealed_fields.0)
                .map_err(|_| ResolveError::Invalid)?;
        }
        secrets.extend(
            self.managed(crate::managed::approved(
                encrypted.metadata.managed_fields.0,
            ))
            .await?,
        );
        let refs = &encrypted.metadata.external_fields.0;
        if !refs.is_empty() {
            secrets.extend(self.services.external.resolve(address.tenant, refs).await?);
        }
        let mut public = encrypted.metadata.public_meta.0;
        if let Some(app_id) = encrypted.metadata.oauth_app_id {
            self.apply_oauth_app(address.tenant, app_id, &mut public, &mut secrets)
                .await?;
        }
        Ok((
            encrypted.metadata.updated_at,
            Resolved {
                kind: encrypted.metadata.kind,
                public,
                secrets,
            },
        ))
    }

    async fn apply_oauth_app(
        &self,
        tenant: Uuid,
        app_id: Uuid,
        public: &mut wormation_credentials::PublicMeta,
        secrets: &mut SecretFields,
    ) -> Result<(), ResolveError> {
        let app_address = Address {
            tenant,
            credential: app_id,
        };
        let app = oauth_apps::sealed(self.pool, app_address)
            .await
            .map_err(|_| ResolveError::Load)?
            .ok_or(ResolveError::NotFound)?;
        let mut app_secrets = SecretFields::default();
        if app.metadata.has_sealed_fields {
            let key = self.key.ok_or(ResolveError::Unavailable)?;
            if app.metadata.key_id != key.public().id() {
                return Err(ResolveError::KeyMismatch);
            }
            app_secrets = key
                .open_fields(app_address, &app.sealed_fields.0)
                .map_err(|_| ResolveError::Invalid)?;
        }
        app_secrets.extend(
            self.managed(crate::managed::approved(app.metadata.managed_fields.0))
                .await?,
        );
        if !app.metadata.external_fields.0.is_empty() {
            app_secrets.extend(
                self.services
                    .external
                    .resolve(tenant, &app.metadata.external_fields.0)
                    .await?,
            );
        }
        public.insert("clientId".into(), app.metadata.client_id);
        secrets.extend(app_secrets);
        Ok(())
    }

    pub async fn resolve_draft(
        &self,
        saved: Option<(Uuid, chrono::DateTime<chrono::Utc>)>,
        kind: String,
        public_override: wormation_credentials::PublicMeta,
        sealed_override: SecretFields,
        external_override: wormation_credentials::ExternalFields,
        managed_override: wormation_db::secret_managers::Bindings,
    ) -> Result<Resolved, ResolveError> {
        let mut credential = match saved {
            Some((id, revision)) => {
                let address = Address {
                    tenant: self.tenant,
                    credential: id,
                };
                let encrypted = credentials::sealed(self.pool, address)
                    .await
                    .map_err(|_| ResolveError::Load)?
                    .ok_or(ResolveError::NotFound)?;
                if encrypted.metadata.updated_at != revision {
                    return Err(ResolveError::Invalid);
                }
                let compatible = if encrypted.metadata.kind.starts_with("plugin:") {
                    wormation_db::plugin_links::management_allowed(
                        self.pool,
                        self.tenant,
                        id,
                        &kind,
                    )
                    .await
                    .map_err(|_| ResolveError::Load)?
                } else {
                    encrypted.metadata.kind == kind
                };
                if !compatible {
                    return Err(ResolveError::Invalid);
                }
                let mut secrets = SecretFields::default();
                if encrypted.metadata.has_sealed_fields {
                    let key = self.key.ok_or(ResolveError::Unavailable)?;
                    if encrypted.metadata.key_id != key.public().id() {
                        return Err(ResolveError::KeyMismatch);
                    }
                    secrets = key
                        .open_fields(address, &encrypted.sealed_fields.0)
                        .map_err(|_| ResolveError::Invalid)?;
                }
                if (kind.starts_with("plugin:")
                    && (sealed_override.keys().next().is_some()
                        || !external_override.is_empty()
                        || !managed_override.is_empty()))
                    || sealed_override.get("clientSecret").is_some()
                    || external_override.contains_key("clientSecret")
                    || managed_override.contains_key("clientSecret")
                {
                    secrets.remove("accessToken");
                    secrets.remove("expiresAt");
                }
                let mut effective_external = encrypted.metadata.external_fields.0;
                for field in sealed_override.keys() {
                    effective_external.remove(field);
                }
                let mut managed = crate::managed::approved(encrypted.metadata.managed_fields.0);
                managed.retain(|field, _| {
                    sealed_override.get(field).is_none() && !external_override.contains_key(field)
                });
                for field in managed_override.keys() {
                    effective_external.remove(field);
                    secrets.remove(field);
                }
                managed.extend(managed_override);
                secrets.extend(self.managed(managed).await?);
                for field in external_override.keys() {
                    secrets.remove(field);
                }
                effective_external.extend(external_override);
                if !effective_external.is_empty() {
                    secrets.extend(
                        self.services
                            .external
                            .resolve(address.tenant, &effective_external)
                            .await?,
                    );
                }
                secrets.extend(sealed_override);
                let mut public = encrypted.metadata.public_meta.0;
                public.extend(public_override);
                if let Some(app_id) = encrypted.metadata.oauth_app_id {
                    self.apply_oauth_app(address.tenant, app_id, &mut public, &mut secrets)
                        .await?;
                }
                Resolved {
                    kind,
                    public,
                    secrets,
                }
            }
            None => {
                let mut secrets = SecretFields::default();
                secrets.extend(self.managed(managed_override).await?);
                if !external_override.is_empty() {
                    secrets.extend(
                        self.services
                            .external
                            .resolve(self.tenant, &external_override)
                            .await?,
                    );
                }
                secrets.extend(sealed_override);
                Resolved {
                    kind,
                    public: public_override,
                    secrets,
                }
            }
        };
        if oauth::token_is_valid_for(&credential.secrets, Duration::seconds(30)) {
            return Ok(credential);
        }
        // A plugin type with the OAuth client-credentials strategy exchanges
        // at the token URL fixed in the credential's own (immutable) contract.
        // Callers check the plugin grant, including the token host, first.
        // Draft tests use the approved type being tested; it is not stored yet.
        let plugin_request = if credential.kind.starts_with("plugin:") {
            match wormation_db::plugins::granted_recipe(self.pool, self.tenant, &credential.kind)
                .await
                .map_err(|_| ResolveError::Load)?
                .map(|grant| grant.recipe.definition)
            {
                Some(definition) if definition.requires_consent() => {
                    return Err(oauth::Error::NotAuthorized.into());
                }
                Some(definition) if definition.oauth() => Some(
                    self.plugin_request(&definition, &credential, None, true)
                        .await?,
                ),
                _ => return Ok(credential),
            }
        } else {
            None
        };
        let grant = match credential.kind.as_str() {
            _ if plugin_request.is_some() => oauth::Grant::ClientCredentials,
            oauth::CLIENT_CREDENTIALS => oauth::Grant::ClientCredentials,
            oauth::AUTHORIZATION_CODE => match credential.secrets.get("refreshToken") {
                Some(refresh) => oauth::Grant::Refresh(refresh),
                None if oauth::token_is_valid_for(&credential.secrets, Duration::zero()) => {
                    return Ok(credential);
                }
                None => return Err(oauth::Error::NotAuthorized.into()),
            },
            _ => return Ok(credential),
        };
        let tokens = self
            .exchange(&credential, plugin_request.as_ref(), grant)
            .await?;
        credential.secrets.extend(tokens);
        Ok(credential)
    }

    pub async fn persist(
        &self,
        key: &OpenKey,
        address: Address,
        version: chrono::DateTime<chrono::Utc>,
        tokens: &SecretFields,
    ) -> Result<bool, ResolveError> {
        let public = key.public();
        let sealed = public
            .seal_fields(address, tokens)
            .map_err(|_| ResolveError::Invalid)?;
        credentials::store_tokens(self.pool, address, version, &public.id(), &sealed)
            .await
            .map_err(|_| ResolveError::Load)
    }
}
