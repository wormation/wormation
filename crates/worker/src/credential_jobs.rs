use std::{sync::Arc, time::Duration};

use wormation_credentials::{
    CredentialResolver, OpenKey, ResolveError, Resolved, descriptor, oauth, presets,
};
use wormation_db::{
    PgPool,
    credential_jobs::{self, Job},
    credentials, webhook_verifiers,
};
use wormation_integrations::ConnectionTest;
use wormation_nodes::{HttpOptions, apply_http_credential};

use crate::credential_resolver::{Resolver, Services};
mod recovery;

pub async fn run(pool: PgPool, key: Arc<OpenKey>, services: Arc<Services>, network: HttpOptions) {
    let http = network.authenticated_client();
    loop {
        match credential_jobs::claim(&pool).await {
            Ok(Some(job)) => {
                let resolver = Resolver {
                    pool: &pool,
                    tenant: job.tenant_id,
                    key: Some(&key),
                    services: &services,
                };
                let execution = tokio::time::timeout(
                    Duration::from_secs(75),
                    execute(&key, &resolver, &job, &network, &http),
                )
                .await;
                let error = match execution {
                    Ok(Ok(())) => continue,
                    Ok(Err(error)) => error,
                    Err(_) => "credential operation timed out".into(),
                };
                if let Err(err) = credential_jobs::finish(&pool, &job, Some(&error)).await {
                    tracing::warn!(job_id = %job.id, %err, "could not finish credential operation");
                }
                continue;
            }
            Ok(None) => match recovery::reseal(&pool, &key).await {
                Ok(true) => continue,
                Ok(false) => {}
                Err(_) => tracing::warn!("could not rebind restored credential"),
            },
            Err(err) => tracing::warn!(%err, "could not claim credential operation"),
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

async fn execute(
    key: &OpenKey,
    resolver: &Resolver<'_>,
    job: &Job,
    network: &HttpOptions,
    http: &reqwest::Client,
) -> Result<(), String> {
    if job.kind == "plugin_choices" {
        return wormation_plugin_host::lookups::execute(resolver.pool, job, resolver).await;
    }
    if job.kind == "draft_test" {
        let draft = job
            .draft_meta
            .as_ref()
            .ok_or("draft credential metadata missing")?;
        if let Some(probe) = &draft.0.probe {
            let auth = key
                .open_fields(
                    wormation_credentials::Address {
                        tenant: job.tenant_id,
                        credential: probe.id,
                    },
                    &job.sealed_payload.0,
                )
                .map_err(|_| "Cannot open secret manager login. Check the worker key.")?;
            crate::managed::check(probe, &auth).await?;
            return credential_jobs::finish(resolver.pool, job, None)
                .await
                .map_err(|_| "Could not record check".into());
        }
        let saved = job.credential_id.zip(job.credential_version);
        if let Some(address) = job.credential() {
            let current = wormation_db::credentials::get(resolver.pool, address)
                .await
                .map_err(|_| "Could not check credential")?
                .ok_or("Credential unavailable")?;
            if Some(current.updated_at) != job.credential_version || current.protected_only {
                return Err("Credential changed; reload before testing".into());
            }
            if draft.kind.starts_with("plugin:")
                && !wormation_db::plugin_links::management_allowed(
                    resolver.pool,
                    address.tenant,
                    address.credential,
                    &draft.kind,
                )
                .await
                .map_err(|_| "Could not check plugin link")?
            {
                return Err("Plugin credential unavailable".into());
            }
            if job.edit_snapshot && draft.kind.starts_with("plugin:") {
                let mut db = resolver
                    .pool
                    .acquire()
                    .await
                    .map_err(|_| "Could not check plugin grants")?;
                if wormation_db::plugin_links::incompatible_edit(
                    &mut db,
                    address,
                    &draft.kind,
                    &draft.public_meta,
                )
                .await
                .map_err(|_| "Could not check plugin grants")?
                .is_some()
                {
                    return Err("Plugin grants changed; review the linked credentials".into());
                }
            }
        }
        let sealed = key
            .open_fields(job.payload(), &job.sealed_payload.0)
            .map_err(|err| err.to_string())?;
        let credential = resolver
            .resolve_draft(
                if job.edit_snapshot { None } else { saved },
                draft.0.kind.clone(),
                draft.0.public_meta.clone(),
                sealed,
                draft.0.external_fields.clone(),
                draft.0.managed_fields.clone(),
            )
            .await
            .map_err(|err| err.to_string())?;
        if let Some(address) = job.credential()
            && wormation_db::credentials::get(resolver.pool, address)
                .await
                .map_err(|_| "Could not check credential")?
                .map(|m| m.updated_at)
                != job.credential_version
        {
            return Err("Credential changed; reload before testing".into());
        }
        return run_connection_test(resolver, job, network, http, &credential).await;
    }

    let address = job.credential().ok_or("credential reference missing")?;

    if job.kind == "webhook_verifier" {
        return verify_webhook_credential(resolver, job, address).await;
    }

    if job.kind == "oauth_exchange" {
        let (version, credential) = resolver
            .load(address)
            .await
            .map_err(|err| err.to_string())?;
        let payload = key
            .open_fields(job.payload(), &job.sealed_payload.0)
            .map_err(|err| err.to_string())?;
        if payload.get("credentialVersion") != Some(version.to_rfc3339().as_str()) {
            return Err("Credential changed during consent; reconnect".into());
        }
        let plugin_request = if credential.kind.starts_with("plugin:") {
            if !wormation_db::plugin_links::management_allowed(
                resolver.pool,
                address.tenant,
                address.credential,
                &credential.kind,
            )
            .await
            .map_err(|_| "could not check plugin credential")?
            {
                return Err("credential or approval changed during consent".into());
            }
            let grant = wormation_db::plugins::granted_recipe(
                resolver.pool,
                address.tenant,
                &credential.kind,
            )
            .await
            .map_err(|_| "could not check plugin approval")?
            .filter(|g| {
                g.recipe.definition.requires_consent()
                    && g.recipe.definition.granted(g.destinations())
            })
            .ok_or("plugin OAuth grant unavailable")?;
            Some(
                grant
                    .recipe
                    .definition
                    .token_request(&credential, grant.destinations())
                    .ok_or("incomplete plugin OAuth credential")?,
            )
        } else {
            None
        };
        if credential.kind != oauth::AUTHORIZATION_CODE && plugin_request.is_none() {
            return Err("this credential does not use authorization code".into());
        }
        let code = payload.get("code").ok_or("authorization code missing")?;
        let verifier = payload
            .get("verifier")
            .ok_or("authorization verifier missing")?;
        let redirect_uri = job
            .redirect_uri
            .as_deref()
            .ok_or("authorization callback URL missing")?;
        let tokens = resolver
            .services
            .exchange(
                plugin_request.as_ref().unwrap_or(&credential),
                oauth::Grant::AuthorizationCode {
                    code,
                    verifier,
                    redirect_uri,
                },
            )
            .await
            .map_err(|err| err.to_string())?;
        let public = key.public();
        let sealed = public
            .seal_fields(address, &tokens)
            .map_err(|err| err.to_string())?;
        return credential_jobs::finish_oauth(resolver.pool, job, version, &public.id(), &sealed)
            .await
            .map_err(|_| "could not record authorization".into());
    }

    if job.kind == "mcp_tools" || job.kind == "mcp_try" {
        let (version, credential) = resolver
            .load(address)
            .await
            .map_err(|_| "could not resolve MCP credential")?;
        if Some(version) != job.credential_version {
            return Err("MCP credential changed".into());
        }
        let (result, protocol) = if job.kind == "mcp_try" {
            let call = job.mcp_call.as_ref().ok_or("missing MCP tool request")?;
            (
                wormation_nodes::try_mcp_tool(network, &credential, call).await?,
                String::new(),
            )
        } else {
            let (tools, protocol) =
                wormation_nodes::inspect_mcp_server(network, &credential).await?;
            (serde_json::Value::Array(tools), protocol)
        };
        return credential_jobs::finish_mcp_tools(resolver.pool, job, &result, &protocol)
            .await
            .map_err(|_| "could not record MCP tools".into());
    }
    if let Some(request) = &job.database_catalog_request {
        let (version, credential) = resolver
            .load(address)
            .await
            .map_err(|err| err.to_string())?;
        if Some(version) != job.credential_version {
            return Err("credential changed; reload the database catalog".into());
        }
        let page = wormation_integrations::browse_database(&credential, request).await?;
        return credential_jobs::finish_database_catalog(resolver.pool, job, &page)
            .await
            .map_err(|_| "could not record the database catalog page".into());
    }

    let credential = if job.kind == "test" {
        resolver.resolve_for_test(address.credential).await
    } else {
        resolver.resolve(address.credential).await
    }
    .map_err(|err| err.to_string())?;
    if job.kind == "models" {
        let client = wormation_ai::Client::from_credential(http.clone(), &credential)
            .map_err(|error| error.to_string())?;
        if !network.allows(client.base_url()) {
            return Err("the provider endpoint is blocked by the network policy".into());
        }
        let models = client
            .models(job.model_purpose())
            .await
            .map_err(|error| error.to_string())?;
        return credential_jobs::finish_models(resolver.pool, job, &models)
            .await
            .map_err(|_| "could not record available models".into());
    }
    run_connection_test(resolver, job, network, http, &credential).await
}

fn validate_webhook_secret(value: &str) -> Result<(), String> {
    if value.len() < 12 {
        return Err("webhook secrets must be at least 12 bytes".into());
    }
    if value.len() > 16_384 {
        return Err("webhook secret exceeds the maximum length".into());
    }
    Ok(())
}

async fn verify_webhook_credential(
    resolver: &Resolver<'_>,
    job: &Job,
    address: wormation_credentials::Address,
) -> Result<(), String> {
    let metadata = credentials::get(resolver.pool, address)
        .await
        .map_err(|_| "could not load webhook credential".to_string())?
        .ok_or("webhook credential not found")?;
    let kind = metadata.kind;
    let field = descriptor::by_id(&kind)
        .and_then(|kind| kind.inbound_secret())
        .ok_or("credential is not an incoming webhook credential")?;
    let reference = metadata
        .managed_fields
        .0
        .get(field)
        .copied()
        .ok_or("select a secret manager reference on the webhook secret field")?;
    let result = async {
        let bindings = wormation_db::secret_managers::Bindings::from([(
            field.to_string(),
            wormation_db::secret_managers::Binding::Approved(reference),
        )]);
        let secrets = resolver
            .managed(bindings)
            .await
            .map_err(|error| match error {
                ResolveError::ExternalDenied => {
                    "secret manager reference was not found or is not allowed".to_string()
                }
                ResolveError::ExternalUnavailable => "secret manager is unavailable".to_string(),
                ResolveError::ExternalInvalid => "webhook secret is missing or invalid".to_string(),
                ResolveError::KeyMismatch => "credential encryption key mismatch".to_string(),
                _ => "webhook secret could not be resolved".to_string(),
            })?;
        let value = secrets.get(field).ok_or("webhook secret is missing")?;
        validate_webhook_secret(value)?;
        let value = zeroize::Zeroizing::new(value.to_owned());
        let hash = tokio::task::spawn_blocking(move || wormation_auth::hash_password(&value))
            .await
            .map_err(|_| "hashing the webhook secret failed".to_string())?
            .map_err(|_| "hashing the webhook secret failed".to_string())?;
        let stored = webhook_verifiers::record_success(
            resolver.pool,
            job.tenant_id,
            address.credential,
            &kind,
            field,
            reference,
            &hash,
        )
        .await
        .map_err(|_| "could not store webhook verifier".to_string())?;
        if !stored {
            return Err("credential changed during verification; retry".to_string());
        }
        credential_jobs::finish(resolver.pool, job, None)
            .await
            .map_err(|_| "could not record webhook verification".to_string())
    }
    .await;
    if let Err(message) = &result {
        let _ = webhook_verifiers::record_failure(
            resolver.pool,
            job.tenant_id,
            address.credential,
            &kind,
            field,
            reference,
            message,
        )
        .await;
    }
    result
}

async fn run_connection_test(
    resolver: &Resolver<'_>,
    job: &Job,
    network: &HttpOptions,
    http: &reqwest::Client,
    credential: &Resolved,
) -> Result<(), String> {
    if credential.kind.starts_with("plugin:") {
        if let Some(id) = job.credential_id
            && !wormation_db::plugin_links::management_allowed(
                resolver.pool,
                resolver.tenant,
                id,
                &credential.kind,
            )
            .await
            .map_err(|_| "could not check credential link")?
        {
            return Err("plugin credential unavailable".into());
        }
        let grant =
            wormation_db::plugins::granted_recipe(resolver.pool, resolver.tenant, &credential.kind)
                .await
                .map_err(|_| "could not check plugin grant")?
                .ok_or("plugin credential unavailable")?;
        let definition = &grant.recipe.definition;
        let origin = definition.destination(credential, grant.destinations())?;
        let path = definition
            .test_path
            .as_deref()
            .ok_or("no plugin test endpoint")?;
        let base = definition.service_path(credential)?;
        let url = reqwest::Url::parse(&format!("{origin}{base}{path}"))
            .map_err(|_| "invalid plugin test endpoint")?;
        if url.origin().ascii_serialization() != origin {
            return Err("invalid plugin test endpoint".into());
        }
        let client = resolver
            .plugin_client(&credential.kind, &url)
            .await
            .map_err(|_| "could not check plugin network policy")??;
        let mut request = client
            .get(url)
            .build()
            .map_err(|_| "invalid plugin test endpoint")?;
        apply_http_credential(
            &mut request,
            &definition.http(credential, grant.destinations())?,
        )?;
        let status = client
            .execute(request)
            .await
            .map_err(HttpOptions::plugin_error)?
            .status();
        // Magento answers 400 for a signature method it does not support.
        if matches!(status.as_u16(), 400 | 401) && definition.auth.signs_requests() {
            return Err(format!(
                "The service rejected the signed request (HTTP {}). Check the four OAuth values, the signature method, whether the integration is active, and the clocks of the worker and the service. A proxy that changes the scheme, host or path also invalidates the signature.",
                status.as_u16()
            ));
        }
        if !status.is_success() {
            return Err(format!(
                "plugin connection test returned HTTP {}",
                status.as_u16()
            ));
        }
        return credential_jobs::finish(resolver.pool, job, None)
            .await
            .map_err(|_| "could not save plugin test result".into());
    }
    if let Some(result) = wormation_integrations::test_credential(credential).await {
        return match result.map_err(|error| credential.secrets.redact(&error))? {
            ConnectionTest::Passed => credential_jobs::finish(resolver.pool, job, None).await,
            ConnectionTest::UntrustedSftpHostKey(fingerprint) => {
                credential_jobs::finish_sftp_host_key_discovery(resolver.pool, job, &fingerprint)
                    .await
            }
        }
        .map_err(|_| "could not record connection test".into());
    }
    if wormation_ai::CHAT_CREDENTIALS.contains(&credential.kind.as_str()) {
        let client = wormation_ai::Client::from_credential(http.clone(), credential)
            .map_err(|error| credential.secrets.redact(&error.to_string()))?;
        if !network.allows(client.base_url()) {
            return Err(
                "the provider endpoint is blocked by the worker's HTTP network policy".into(),
            );
        }
        client
            .models(None)
            .await
            .map_err(|error| credential.secrets.redact(&error.to_string()))?;
        return credential_jobs::finish(resolver.pool, job, None)
            .await
            .map_err(|_| "could not record connection test".into());
    }
    if credential.kind == "mcpServer" {
        wormation_nodes::discover_mcp_tools(network, credential)
            .await
            .map_err(|error| credential.secrets.redact(&error))?;
        return credential_jobs::finish(resolver.pool, job, None)
            .await
            .map_err(|_| "could not record connection test".into());
    }
    test_http(network, http, credential).await?;
    credential_jobs::finish(resolver.pool, job, None)
        .await
        .map_err(|_| "could not record connection test".into())
}

// Old HTTP credentials stored only the preset ID. Honor the original test
// destination restrictions when no explicit test path was saved.
fn legacy_test_endpoint(
    id: &str,
    origin: &str,
) -> Option<(&'static str, &'static [(&'static str, &'static str)])> {
    match (id, origin.trim_end_matches('/')) {
        ("google-calendar", "https://www.googleapis.com") => {
            Some(("/calendar/v3/users/me/calendarList", &[("maxResults", "1")]))
        }
        ("google-drive", "https://www.googleapis.com") => {
            Some(("/drive/v3/about", &[("fields", "user")]))
        }
        ("youtube", "https://youtube.googleapis.com") => {
            Some(("/youtube/v3/channels", &[("part", "id"), ("mine", "true")]))
        }
        ("gmail", "https://gmail.googleapis.com") => Some(("/gmail/v1/users/me/profile", &[])),
        ("github-oauth", "https://api.github.com") => Some(("/user", &[])),
        ("todoist", "https://api.todoist.com") => Some(("/rest/v2/projects", &[])),
        ("capacities", "https://api.capacities.io") => Some(("/spaces", &[])),
        ("postiz", "https://api.postiz.com") => Some(("/public/v1/integrations", &[])),
        ("home-assistant", _) => Some(("/api/", &[])),
        _ => None,
    }
}

async fn test_http(
    network: &HttpOptions,
    http: &reqwest::Client,
    credential: &Resolved,
) -> Result<(), String> {
    if let Some(provider) = wormation_credentials::forge::Provider::from_kind(&credential.kind) {
        let root = provider
            .api_root(credential)
            .ok_or("invalid API credential URL")?;
        let url = reqwest::Url::parse(&format!("{root}user")).map_err(|_| "invalid API URL")?;
        if !network.allows(&url) {
            return Err("the API is blocked by the worker's HTTP network policy".into());
        }
        let mut request = http
            .get(url)
            .header("User-Agent", "Wormation")
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|_| "invalid API URL")?;
        apply_http_credential(&mut request, credential)?;
        let response = http
            .execute(request)
            .await
            .map_err(|_| "could not reach the provider API")?;
        if !response.status().is_success() {
            return Err(format!(
                "Provider API returned status {}",
                response.status().as_u16()
            ));
        }
        let mut budget = 1024 * 1024;
        let bytes = wormation_app::marketplace::limited(response, budget, &mut budget)
            .await
            .map_err(|_| "invalid API response")?;
        let user: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|_| "expected a provider API user")?;
        if !user["id"].is_u64() {
            return Err("expected a provider API user".into());
        }
        return Ok(());
    }
    let origin = credential
        .public
        .get("origin")
        .ok_or("this credential has no connection test")?;
    let mut url = reqwest::Url::parse(origin).map_err(|_| "invalid credential origin")?;
    if !network.allows(&url) {
        return Err("the test endpoint is blocked by the worker's HTTP network policy".into());
    }
    let custom_path = credential
        .public
        .get("testPath")
        .filter(|path| !path.is_empty())
        .map(String::as_str);
    let preset_endpoint = if custom_path.is_none() {
        credential
            .public
            .get(presets::PRESET_ID_FIELD)
            .and_then(|id| legacy_test_endpoint(id, origin))
    } else {
        None
    };
    let path = if credential.kind == "telegramBot" {
        "/getMe"
    } else if let Some(path) = custom_path {
        path
    } else if let Some((path, _)) = preset_endpoint {
        path
    } else {
        "/"
    };
    descriptor::validate_test_path(path).map_err(|error| error.to_string())?;
    url.set_path(path);
    if let Some((_, query)) = preset_endpoint
        && !query.is_empty()
    {
        url.query_pairs_mut().extend_pairs(query.iter().copied());
    }
    let mut request = http
        .get(url)
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|_| "could not build the HTTP test request")?;
    apply_http_credential(&mut request, credential)?;
    let status = http
        .execute(request)
        .await
        .map_err(|_| "could not reach the HTTP test endpoint")?
        .status();
    if !status.is_success() {
        return Err(format!(
            "HTTP test endpoint returned status {}",
            status.as_u16()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use axum::{
        Json, Router,
        extract::Request,
        http::StatusCode,
        response::Redirect,
        routing::{get, post},
    };
    use serde_json::json;
    use wormation_credentials::{Address, SecretFields};
    use wormation_db::{DEFAULT_TENANT_ID, Uuid, credentials, users};

    use super::*;

    #[test]
    fn legacy_credential_test_endpoints_respect_origin() {
        assert_eq!(
            legacy_test_endpoint("youtube", "https://youtube.googleapis.com/"),
            Some((
                "/youtube/v3/channels",
                &[("part", "id"), ("mine", "true")][..]
            ))
        );
        assert!(legacy_test_endpoint("youtube", "https://example.test").is_none());
        assert!(legacy_test_endpoint("nocodb", "https://app.nocodb.com").is_none());
        assert_eq!(
            legacy_test_endpoint("home-assistant", "https://example.test:8123"),
            Some(("/api/", &[][..]))
        );
    }

    #[test]
    fn webhook_secret_validation_matches_the_server_limits() {
        assert_eq!(
            validate_webhook_secret("short").unwrap_err(),
            "webhook secrets must be at least 12 bytes"
        );
        assert!(validate_webhook_secret("twelve-bytes").is_ok());
        let oversized = "x".repeat(16_385);
        assert_eq!(
            validate_webhook_secret(&oversized).unwrap_err(),
            "webhook secret exceeds the maximum length"
        );
    }

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn managed_webhook_job_records_a_safe_failure_without_the_secret(pool: PgPool) {
        let tenant = DEFAULT_TENANT_ID;
        let owner = users::create(
            &pool,
            tenant,
            "webhook@example.invalid",
            "Webhook",
            "unused",
        )
        .await
        .unwrap();
        let key = OpenKey::generate();
        let public = key.public();
        let manager_id = Uuid::new_v4();
        let manager_auth =
            SecretFields::from_strings([("secret".into(), "manager-login-sentinel".into())].into());
        wormation_db::secret_managers::save(
            &pool,
            tenant,
            &wormation_db::secret_managers::Connection {
                config: wormation_db::secret_managers::Manager {
                    id: manager_id,
                    name: "Unavailable".into(),
                    provider: "openbao".into(),
                    origin: "https://vault.example.invalid".into(),
                    mount: "secret".into(),
                    auth_mount: String::new(),
                    revision: 0,
                    checked_at: None,
                    result: None,
                },
                key_id: public.id(),
                sealed_fields: sqlx::types::Json(
                    public
                        .seal_fields(
                            Address {
                                tenant,
                                credential: manager_id,
                            },
                            &manager_auth,
                        )
                        .unwrap(),
                ),
            },
        )
        .await
        .unwrap()
        .unwrap();
        let address = Address {
            tenant,
            credential: Uuid::new_v4(),
        };
        let managed = wormation_db::secret_managers::Bindings::from([(
            "token".to_string(),
            wormation_db::secret_managers::Binding::Draft {
                manager_id,
                path: "webhooks/private-path".into(),
                key: "token".into(),
                label: "Orders".into(),
            },
        )]);
        let metadata = credentials::create_with_sources_and_app(
            &pool,
            credentials::Create {
                address,
                owner: owner.id,
                name: "Orders webhook",
                kind: "webhookBearer",
                key_id: &public.id(),
                sealed_fields: &Default::default(),
                public_meta: &Default::default(),
                inbound_verifier: None,
            },
            &Default::default(),
            &managed,
            None,
        )
        .await
        .unwrap();
        let reference = metadata.managed_fields.0["token"];
        let network = HttpOptions::default();
        let services = Services::new(network.clone(), Default::default());
        let resolver = Resolver {
            pool: &pool,
            tenant,
            key: Some(&key),
            services: &services,
        };
        webhook_verifiers::queue(&pool, tenant, address.credential, "token", reference)
            .await
            .unwrap()
            .unwrap();
        let job = credential_jobs::claim(&pool).await.unwrap().unwrap();
        let http = network.authenticated_client();
        let error = execute(&key, &resolver, &job, &network, &http)
            .await
            .unwrap_err();
        assert_eq!(error, "secret manager is unavailable");
        credential_jobs::finish(&pool, &job, Some(&error))
            .await
            .unwrap();
        let snapshot = webhook_verifiers::get(&pool, tenant, address.credential)
            .await
            .unwrap()
            .unwrap();
        assert!(snapshot.verifier.is_none());
        assert_eq!(
            snapshot.result.as_deref(),
            Some("secret manager is unavailable")
        );
        assert!(!error.contains("manager-login-sentinel"));
        assert!(!error.contains("webhooks/private-path"));
        let status = credential_jobs::status(&pool, tenant, job.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(status.status, "failed");
        assert!(
            !status
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("manager-login-sentinel")
        );
    }

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn mcp_discovery_uses_the_worker_and_redacts_the_catalogue(pool: PgPool) {
        let tenant = DEFAULT_TENANT_ID;
        let owner = users::create(&pool, tenant, "agent@example.invalid", "Agent", "unused")
            .await
            .unwrap();
        let address = Address {
            tenant,
            credential: Uuid::new_v4(),
        };
        async fn catalogue(
            headers: axum::http::HeaderMap,
            Json(body): Json<serde_json::Value>,
        ) -> Json<serde_json::Value> {
            assert_eq!(headers["authorization"], "Bearer discovery-secret");
            let mut result = match body["method"].as_str().unwrap() {
                "server/discover" => json!({
                    "supportedVersions":["2026-07-28"],"capabilities":{"tools":{}}
                }),
                "tools/list" => json!({"tools":[{
                    "name":"lookup","description":"discovery-secret","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true}
                }]}),
                "tools/call" => {
                    assert_eq!(body["params"]["name"], "lookup");
                    assert_eq!(body["params"]["arguments"]["order"], 8);
                    json!({"content":[{"type":"text","text":"found discovery-secret"}]})
                }
                _ => panic!("discovery must not call a tool"),
            };
            result["resultType"] = json!("complete");
            result["ttlMs"] = json!(0);
            result["cacheScope"] = json!("private");
            Json(json!({"jsonrpc":"2.0","id":body["id"],"result":result}))
        }
        let app = Router::new().route("/", post(catalogue));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let key = OpenKey::generate();
        let public = key.public();
        let secrets =
            SecretFields::from_strings([("token".into(), "discovery-secret".into())].into());
        credentials::create(
            &pool,
            credentials::Create {
                address,
                owner: owner.id,
                name: "MCP",
                kind: "mcpServer",
                key_id: &public.id(),
                sealed_fields: &public.seal_fields(address, &secrets).unwrap(),
                public_meta: &[("baseUrl".into(), url)].into(),
                inbound_verifier: None,
            },
        )
        .await
        .unwrap();
        let network = HttpOptions::default();
        let services = Arc::new(Services::new(network.clone(), Default::default()));
        let key = Arc::new(key);
        let worker = tokio::spawn(run(pool.clone(), key.clone(), services.clone(), network));
        use wormation_app::mcp_servers as servers;
        let id = address.credential.to_string();
        let check = servers::check(&pool, tenant, &id).await.unwrap();
        let result = check.tools;
        let review = check.id.to_string();
        assert_eq!(result[0]["name"], "lookup");
        assert!(!result.to_string().contains("discovery-secret"));
        assert_eq!(check.protocol, "2026-07-28");
        assert_eq!(result[0]["readOnlyHint"], true);
        assert_eq!(result[0]["automatic"], false);
        let tools = ["lookup".into()];
        assert!(
            servers::set_policy(&pool, Uuid::new_v4(), owner.id, &id, &review, &tools, true)
                .await
                .is_err()
        );
        assert!(
            servers::set_policy(
                &pool,
                tenant,
                owner.id,
                &id,
                &review,
                &["invented".into()],
                true
            )
            .await
            .is_err()
        );
        servers::set_policy(&pool, tenant, owner.id, &id, &review, &tools, true)
            .await
            .unwrap();
        assert_eq!(
            servers::automatic(&pool, tenant, &id, &result)
                .await
                .unwrap(),
            tools
        );
        for key in ["name", "description", "schema"] {
            let mut changed = result.clone();
            changed[0][key] = json!("changed");
            assert!(
                servers::automatic(&pool, tenant, &id, &changed)
                    .await
                    .unwrap()
                    .is_empty()
            );
        }
        assert!(
            servers::changes(&pool, tenant, &id, &review, 0)
                .await
                .unwrap()
                .is_empty()
        );
        // A node resolves its credential in the tenant that runs the flow.
        for (caller, found) in [(tenant, true), (Uuid::new_v4(), false)] {
            let resolver = Resolver {
                pool: &pool,
                tenant: caller,
                key: Some(&key),
                services: &services,
            };
            assert_eq!(resolver.resolve(address.credential).await.is_ok(), found);
        }
        // An MCP Tool Call node pins the same contract in its own config.
        for (name, description) in [
            ("Current", &result[0]["description"]),
            ("Outdated", &json!("Old")),
        ] {
            let definition: wormation_engine::FlowDefinition = serde_json::from_value(json!({
                "nodes":[{"id":"start","type":"trigger.start"},{"id":"call","type":"integration.mcpTool","name":name,
                    "config":{"credential":id,"tool":{"name":"lookup","description":description,"schema":result[0]["schema"]}}}],
                "edges":[{"from":"start","to":"call"}]
            }))
            .unwrap();
            wormation_db::flows::save(
                &pool,
                tenant,
                wormation_db::flows::Save {
                    id: None,
                    name,
                    definition: &definition,
                    enabled: true,
                    settings: None,
                    credentials: &[],
                    registrations: &[],
                },
            )
            .await
            .unwrap()
            .unwrap();
        }
        let changed = servers::changes(&pool, tenant, &id, &review, 0)
            .await
            .unwrap();
        assert_eq!(changed.len(), 1);
        assert_eq!(
            (
                changed[0].flow_name.as_str(),
                changed[0].node_id.as_str(),
                changed[0].tool.as_str()
            ),
            ("Outdated", "call", "lookup")
        );
        let reply = servers::try_tool(
            &pool,
            tenant,
            Some(owner.id),
            &id,
            &review,
            "lookup",
            json!({"order":8}),
        )
        .await
        .unwrap();
        assert!(reply.to_string().contains("found"));
        assert!(!reply.to_string().contains("discovery-secret"));
        servers::set_policy(&pool, tenant, owner.id, &id, &review, &tools, false)
            .await
            .unwrap();
        assert!(
            servers::automatic(&pool, tenant, &id, &result)
                .await
                .unwrap()
                .is_empty()
        );
        let audits:Vec<serde_json::Value>=sqlx::query_scalar("SELECT details FROM audit_events WHERE tenant_id=$1 AND target_id=$2 AND action IN ('mcp.try','mcp.policy')")
            .bind(tenant).bind(address.credential).fetch_all(&pool).await.unwrap();
        assert_eq!(audits.len(), 3);
        assert!(!json!(audits).to_string().contains("order"));
        worker.abort();
        server.abort();
    }

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn http_credential_tests_use_the_configured_endpoint_and_auth(pool: PgPool) {
        let app = Router::new()
            .route(
                "/check",
                get(|request: Request| async move {
                    let authorized = match request.headers().get("authorization") {
                        Some(value) => matches!(
                            value.to_str().unwrap(),
                            "Bearer fixture-token" | "Basic Zml4dHVyZTpwYXNz"
                        ),
                        None => {
                            request.headers().get("x-fixture").is_some_and(|value| value == "secret")
                                || request.uri().query() == Some("key=space+%26")
                        }
                    };
                    if authorized { StatusCode::NO_CONTENT } else { StatusCode::UNAUTHORIZED }
                }),
            )
            .route("/redirect", get(|| async { Redirect::temporary("/check") }))
            .route("/bot123:fixture/getMe", get(|| async { StatusCode::OK }))
            .route("/token", post(|body: String| async move {
                assert!(body.contains("grant_type=client_credentials"));
                assert!(body.contains("client_secret=fixture-client-secret"));
                Json(json!({"access_token": "fixture-token", "token_type": "Bearer", "expires_in": 3600}))
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let tenant = DEFAULT_TENANT_ID;
        let user = users::create(&pool, tenant, "test@example.invalid", "Test", "unused")
            .await
            .unwrap();
        let key = OpenKey::generate();
        let network = HttpOptions::default();
        let services = Services::new(network.clone(), Default::default());
        let http = network.authenticated_client();
        let resolver = Resolver {
            pool: &pool,
            tenant,
            key: Some(&key),
            services: &services,
        };
        type Case<'a> = (&'a str, &'a str, &'a [(&'a str, &'a str)], Option<&'a str>);
        let cases: &[Case<'_>] = &[
            ("httpBearer", "/check", &[("token", "fixture-token")], None),
            (
                "httpBasic",
                "/check",
                &[("username", "fixture"), ("password", "pass")],
                None,
            ),
            (
                "httpHeader",
                "/check",
                &[("header", "x-fixture"), ("value", "secret")],
                None,
            ),
            (
                "httpQueryKey",
                "/check",
                &[("parameter", "key"), ("value", "space &")],
                None,
            ),
            ("telegramBot", "", &[("token", "123:fixture")], None),
            ("httpBearer", "", &[("token", "fixture-token")], Some("404")),
            (
                "httpBearer",
                "/redirect",
                &[("token", "fixture-token")],
                Some("307"),
            ),
            (
                "httpBearer",
                "/check",
                &[("token", "wrong-token")],
                Some("401"),
            ),
            (oauth::CLIENT_CREDENTIALS, "/check", &[], None),
            (oauth::AUTHORIZATION_CODE, "/check", &[], None),
        ];
        for &(kind, path, fields, expected_error) in cases {
            let address = Address {
                tenant,
                credential: Uuid::new_v4(),
            };
            let ty = descriptor::by_id(kind)
                .or_else(|| descriptor::saved_only(kind))
                .unwrap();
            let mut input = fields
                .iter()
                .copied()
                .chain([("origin", origin.as_str())])
                .map(|(name, value)| (name.to_owned(), value.to_owned()))
                .collect::<credentials::PublicMeta>();
            if !path.is_empty() {
                input.insert("testPath".into(), path.into());
            }
            if matches!(kind, oauth::CLIENT_CREDENTIALS | oauth::AUTHORIZATION_CODE) {
                input.extend([
                    ("clientId".into(), "fixture".into()),
                    ("clientSecret".into(), "fixture-client-secret".into()),
                    ("tokenUrl".into(), format!("{origin}/token")),
                ]);
            }
            if kind == oauth::AUTHORIZATION_CODE {
                input.insert("authorizationUrl".into(), format!("{origin}/authorize"));
            }
            let (public_meta, mut secrets) = ty.split(input, true).unwrap();
            if kind == oauth::AUTHORIZATION_CODE {
                // A short-lived token is still usable even without a refresh token.
                secrets.extend(SecretFields::from_strings(
                    [
                        ("accessToken".into(), "fixture-token".into()),
                        (
                            "expiresAt".into(),
                            (chrono::Utc::now() + chrono::Duration::seconds(25)).to_rfc3339(),
                        ),
                    ]
                    .into(),
                ));
            }
            let public = key.public();
            let original_key = if kind == "httpBearer" && expected_error.is_none() {
                OpenKey::generate().public()
            } else {
                key.public()
            };
            let saved = credentials::create(
                &pool,
                credentials::Create {
                    address,
                    owner: user.id,
                    name: &address.credential.to_string(),
                    kind,
                    key_id: &original_key.id(),
                    sealed_fields: &original_key.seal_fields(address, &secrets).unwrap(),
                    public_meta: &public_meta,
                    inbound_verifier: None,
                },
            )
            .await
            .unwrap();
            if saved.key_id != public.id() {
                let failed_id = Uuid::new_v4();
                credential_jobs::test(&pool, address, failed_id)
                    .await
                    .unwrap();
                let job = credential_jobs::claim(&pool).await.unwrap().unwrap();
                assert_eq!(job.id, failed_id);
                let error = execute(&key, &resolver, &job, &network, &http)
                    .await
                    .unwrap_err();
                assert_eq!(
                    error,
                    wormation_credentials::ResolveError::KeyMismatch.to_string()
                );
                credential_jobs::finish(&pool, &job, Some(&error))
                    .await
                    .unwrap();
                credentials::replace_secrets(
                    &pool,
                    address,
                    saved.updated_at,
                    &public.id(),
                    &public.seal_fields(address, &secrets).unwrap(),
                    None,
                )
                .await
                .unwrap()
                .unwrap();
            }
            let id = Uuid::new_v4();
            credential_jobs::test(&pool, address, id).await.unwrap();
            let job = credential_jobs::claim(&pool).await.unwrap().unwrap();
            assert_eq!(job.id, id);
            let result = execute(&key, &resolver, &job, &network, &http).await;
            match expected_error {
                Some(code) => assert_eq!(
                    result.unwrap_err(),
                    format!("HTTP test endpoint returned status {code}")
                ),
                None => {
                    result.unwrap_or_else(|error| panic!("{kind}: {error}"));
                    assert_eq!(
                        credential_jobs::status(&pool, tenant, id)
                            .await
                            .unwrap()
                            .unwrap()
                            .status,
                        "succeeded"
                    );
                }
            }
        }
    }

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn draft_credential_tests_execute_and_scrub_payload(pool: PgPool) {
        let app = Router::new()
            .route(
                "/check",
                get(|request: Request| async move {
                    let authorized = request
                        .headers()
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .is_some_and(|v| v == "Bearer draft-secret" || v == "Bearer saved-secret");
                    if authorized {
                        StatusCode::NO_CONTENT
                    } else {
                        StatusCode::UNAUTHORIZED
                    }
                }),
            )
            .route(
                "/token",
                post(|| async {
                    Json(json!({
                        "access_token": "draft-secret",
                        "token_type": "Bearer",
                        "expires_in": 3600
                    }))
                }),
            )
            .route(
                "/v1/models",
                get(|request: Request| async move {
                    if request
                        .headers()
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        == Some("Bearer ai-secret-key")
                    {
                        (StatusCode::OK, Json(json!({"data": [{"id": "gpt-test"}]})))
                    } else {
                        (StatusCode::UNAUTHORIZED, Json(json!({"error": "bad key"})))
                    }
                }),
            )
            .route(
                "/mcp",
                post(|request: Request| async move {
                    if request
                        .headers()
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        != Some("Bearer mcp-secret")
                    {
                        return (StatusCode::UNAUTHORIZED, Json(json!({"error": "denied"})));
                    }
                    let bytes = axum::body::to_bytes(request.into_body(), 1024 * 64)
                        .await
                        .unwrap();
                    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                    let mut result = match body["method"].as_str().unwrap() {
                        "server/discover" => json!({
                            "supportedVersions":["2026-07-28"],"capabilities":{"tools":{}}
                        }),
                        "tools/list" => json!({"tools":[]}),
                        _ => json!({}),
                    };
                    result["resultType"] = json!("complete");
                    result["ttlMs"] = json!(0);
                    result["cacheScope"] = json!("private");
                    (
                        StatusCode::OK,
                        Json(json!({"jsonrpc":"2.0","id":body["id"],"result":result})),
                    )
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let tenant = DEFAULT_TENANT_ID;
        let user = users::create(
            &pool,
            tenant,
            "draft-worker@example.invalid",
            "Draft",
            "unused",
        )
        .await
        .unwrap();
        let key = OpenKey::generate();
        let public = key.public();
        let network = HttpOptions::default();
        let services = Services::new(network.clone(), Default::default());
        let http = network.authenticated_client();
        let resolver = Resolver {
            pool: &pool,
            tenant,
            key: Some(&key),
            services: &services,
        };

        // 1. Unsaved HTTP Bearer pass and payload scrub.
        let id = Uuid::new_v4();
        let payload = public
            .seal_fields(
                Address {
                    tenant,
                    credential: id,
                },
                &SecretFields::from_strings([("token".into(), "draft-secret".into())].into()),
            )
            .unwrap();
        credential_jobs::draft_test(
            &pool,
            tenant,
            None,
            id,
            &credential_jobs::DraftTestMeta {
                probe: None,
                managed_fields: Default::default(),
                kind: "httpBearer".into(),
                public_meta: [
                    ("origin".into(), origin.clone()),
                    ("testPath".into(), "/check".into()),
                ]
                .into(),
                external_fields: Default::default(),
            },
            &payload,
        )
        .await
        .unwrap();
        let job = credential_jobs::claim(&pool).await.unwrap().unwrap();
        execute(&key, &resolver, &job, &network, &http)
            .await
            .unwrap();
        let (sealed_after, meta_after): (serde_json::Value, Option<serde_json::Value>) =
            sqlx::query_as("SELECT sealed_payload, draft_meta FROM credential_jobs WHERE id = $1")
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(sealed_after, json!({}));
        assert!(meta_after.is_none());
        assert!(credentials::list(&pool, tenant).await.unwrap().is_empty());

        // 2. Unsaved OAuth 2 Client Credentials draft test (in-memory exchange).
        let oauth_id = Uuid::new_v4();
        let oauth_payload = public
            .seal_fields(
                Address {
                    tenant,
                    credential: oauth_id,
                },
                &SecretFields::from_strings(
                    [("clientSecret".into(), "client-secret".into())].into(),
                ),
            )
            .unwrap();
        credential_jobs::draft_test(
            &pool,
            tenant,
            None,
            oauth_id,
            &credential_jobs::DraftTestMeta {
                probe: None,
                managed_fields: Default::default(),
                kind: oauth::CLIENT_CREDENTIALS.into(),
                public_meta: [
                    ("origin".into(), origin.clone()),
                    ("clientId".into(), "cid".into()),
                    ("tokenUrl".into(), format!("{origin}/token")),
                    ("testPath".into(), "/check".into()),
                ]
                .into(),
                external_fields: Default::default(),
            },
            &oauth_payload,
        )
        .await
        .unwrap();
        let oauth_job = credential_jobs::claim(&pool).await.unwrap().unwrap();
        execute(&key, &resolver, &oauth_job, &network, &http)
            .await
            .unwrap();

        // 3. Edit draft test overlays testPath without mutating the saved credential.
        let saved_addr = Address {
            tenant,
            credential: Uuid::new_v4(),
        };
        let saved_secrets =
            SecretFields::from_strings([("token".into(), "saved-secret".into())].into());
        credentials::create(
            &pool,
            credentials::Create {
                address: saved_addr,
                owner: user.id,
                name: "Saved",
                kind: "httpBearer",
                key_id: &public.id(),
                sealed_fields: &public.seal_fields(saved_addr, &saved_secrets).unwrap(),
                public_meta: &[("origin".into(), origin.clone())].into(),
                inbound_verifier: None,
            },
        )
        .await
        .unwrap();
        let edit_id = Uuid::new_v4();
        credential_jobs::draft_test(
            &pool,
            tenant,
            Some(saved_addr.credential),
            edit_id,
            &credential_jobs::DraftTestMeta {
                probe: None,
                managed_fields: Default::default(),
                kind: "httpBearer".into(),
                public_meta: [("testPath".into(), "/check".into())].into(),
                external_fields: Default::default(),
            },
            &Default::default(),
        )
        .await
        .unwrap();
        let edit_job = credential_jobs::claim(&pool).await.unwrap().unwrap();
        execute(&key, &resolver, &edit_job, &network, &http)
            .await
            .unwrap();
        let reloaded = credentials::get(&pool, saved_addr).await.unwrap().unwrap();
        assert!(!reloaded.public_meta.0.contains_key("testPath"));

        // A queued test cannot pick up keys or a host from a later revision.
        for snapshot in [false, true] {
            let revision = credentials::get(&pool, saved_addr)
                .await
                .unwrap()
                .unwrap()
                .updated_at;
            credential_jobs::draft_at(
                &pool,
                tenant,
                Some((saved_addr.credential, revision)),
                Uuid::new_v4(),
                edit_job.draft_meta.as_ref().unwrap(),
                &Default::default(),
                snapshot,
            )
            .await
            .unwrap();
            let stale = credential_jobs::claim(&pool).await.unwrap().unwrap();
            credentials::update(
                &pool,
                saved_addr,
                "",
                &public.id(),
                &public
                    .seal_fields(
                        saved_addr,
                        &SecretFields::from_strings([("token".into(), "rotated".into())].into()),
                    )
                    .unwrap(),
                &[("origin".into(), "https://other.invalid".into())].into(),
                None,
            )
            .await
            .unwrap()
            .unwrap();
            let error = execute(&key, &resolver, &stale, &network, &http)
                .await
                .unwrap_err();
            assert!(error.contains("Credential changed"));
            credential_jobs::finish(&pool, &stale, Some(&error))
                .await
                .unwrap();
        }

        // 4. AI provider (openAiApi) draft test passes with valid key and fails cleanly with bad key.
        for (api_key, should_pass) in [("ai-secret-key", true), ("wrong-ai-key", false)] {
            let ai_id = Uuid::new_v4();
            let ai_payload = public
                .seal_fields(
                    Address {
                        tenant,
                        credential: ai_id,
                    },
                    &SecretFields::from_strings([("apiKey".into(), api_key.into())].into()),
                )
                .unwrap();
            credential_jobs::draft_test(
                &pool,
                tenant,
                None,
                ai_id,
                &credential_jobs::DraftTestMeta {
                    probe: None,
                    managed_fields: Default::default(),
                    kind: "openAiApi".into(),
                    public_meta: [("baseUrl".into(), format!("{origin}/v1"))].into(),
                    external_fields: Default::default(),
                },
                &ai_payload,
            )
            .await
            .unwrap();
            let ai_job = credential_jobs::claim(&pool).await.unwrap().unwrap();
            let res = execute(&key, &resolver, &ai_job, &network, &http).await;
            if should_pass {
                res.unwrap();
            } else {
                let err = res.unwrap_err();
                assert!(!err.contains(api_key));
                credential_jobs::finish(&pool, &ai_job, Some(&err))
                    .await
                    .unwrap();
            }
        }

        // 5. MCP server draft test passes.
        let mcp_id = Uuid::new_v4();
        let mcp_payload = public
            .seal_fields(
                Address {
                    tenant,
                    credential: mcp_id,
                },
                &SecretFields::from_strings([("token".into(), "mcp-secret".into())].into()),
            )
            .unwrap();
        credential_jobs::draft_test(
            &pool,
            tenant,
            None,
            mcp_id,
            &credential_jobs::DraftTestMeta {
                probe: None,
                managed_fields: Default::default(),
                kind: "mcpServer".into(),
                public_meta: [("baseUrl".into(), format!("{origin}/mcp"))].into(),
                external_fields: Default::default(),
            },
            &mcp_payload,
        )
        .await
        .unwrap();
        let mcp_job = credential_jobs::claim(&pool).await.unwrap().unwrap();
        execute(&key, &resolver, &mcp_job, &network, &http)
            .await
            .unwrap();

        // 6. Preset test endpoint resolves built-in path without explicit testPath.
        let ha_app = Router::new().route(
            "/api/",
            get(|request: Request| async move {
                if request
                    .headers()
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    == Some("Bearer ha-token")
                {
                    StatusCode::OK
                } else {
                    StatusCode::UNAUTHORIZED
                }
            }),
        );
        let ha_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ha_origin = format!("http://{}", ha_listener.local_addr().unwrap());
        let ha_server =
            tokio::spawn(async move { axum::serve(ha_listener, ha_app).await.unwrap() });
        let ha_id = Uuid::new_v4();
        let ha_payload = public
            .seal_fields(
                Address {
                    tenant,
                    credential: ha_id,
                },
                &SecretFields::from_strings([("token".into(), "ha-token".into())].into()),
            )
            .unwrap();
        credential_jobs::draft_test(
            &pool,
            tenant,
            None,
            ha_id,
            &credential_jobs::DraftTestMeta {
                probe: None,
                managed_fields: Default::default(),
                kind: "httpBearer".into(),
                public_meta: [
                    ("origin".into(), ha_origin),
                    (presets::PRESET_ID_FIELD.into(), "home-assistant".into()),
                ]
                .into(),
                external_fields: Default::default(),
            },
            &ha_payload,
        )
        .await
        .unwrap();
        let ha_job = credential_jobs::claim(&pool).await.unwrap().unwrap();
        execute(&key, &resolver, &ha_job, &network, &http)
            .await
            .unwrap();

        ha_server.abort();
        server.abort();
    }

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn oauth_app_secret_is_used_for_exchange_and_refresh(pool: PgPool) {
        let expected_secret = Arc::new(tokio::sync::Mutex::new("app-secret-v1".to_owned()));
        let expected_clone = expected_secret.clone();
        let app_router = Router::new().route(
            "/token",
            post(move |body: String| {
                let expected = expected_clone.clone();
                async move {
                    let secret = expected.lock().await.clone();
                    if body.contains(&format!("client_secret={secret}"))
                        && body.contains("client_id=shared-cid")
                    {
                        (
                            StatusCode::OK,
                            Json(json!({
                                "access_token": format!("tok-for-{secret}"),
                                "refresh_token": "refresh-1",
                                "token_type": "Bearer",
                                "expires_in": 1
                            })),
                        )
                    } else {
                        (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({"error": "bad_client"})),
                        )
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app_router).await.unwrap() });

        let tenant = DEFAULT_TENANT_ID;
        let user = users::create(&pool, tenant, "app-worker@example.invalid", "App", "unused")
            .await
            .unwrap();
        let key = OpenKey::generate();
        let public = key.public();
        let app_addr = Address {
            tenant,
            credential: Uuid::new_v4(),
        };
        let v1_secret =
            SecretFields::from_strings([("clientSecret".into(), "app-secret-v1".into())].into());
        wormation_db::oauth_apps::create(
            &pool,
            wormation_db::oauth_apps::Create {
                managed: &Default::default(),
                address: app_addr,
                owner: user.id,
                provider_id: "google",
                name: "Shared Google",
                client_id: "shared-cid",
                key_id: &public.id(),
                sealed_fields: &public.seal_fields(app_addr, &v1_secret).unwrap(),
                external_fields: &Default::default(),
                public_meta: &Default::default(),
            },
        )
        .await
        .unwrap();

        let cred_addr = Address {
            tenant,
            credential: Uuid::new_v4(),
        };
        let initial_tokens = SecretFields::from_strings(
            [
                ("accessToken".into(), "expired".into()),
                (
                    "expiresAt".into(),
                    (chrono::Utc::now() - chrono::Duration::seconds(60)).to_rfc3339(),
                ),
                ("refreshToken".into(), "refresh-1".into()),
            ]
            .into(),
        );
        credentials::create_with_sources_and_app(
            &pool,
            credentials::Create {
                address: cred_addr,
                owner: user.id,
                name: "Linked Calendar",
                kind: oauth::AUTHORIZATION_CODE,
                key_id: &public.id(),
                sealed_fields: &public.seal_fields(cred_addr, &initial_tokens).unwrap(),
                public_meta: &[
                    ("origin".into(), origin.clone()),
                    ("authorizationUrl".into(), format!("{origin}/authorize")),
                    ("tokenUrl".into(), format!("{origin}/token")),
                ]
                .into(),
                inbound_verifier: None,
            },
            &Default::default(),
            &Default::default(),
            Some(app_addr.credential),
        )
        .await
        .unwrap();

        let network = HttpOptions::default();
        let services = Services::new(network, Default::default());
        let resolver = Resolver {
            pool: &pool,
            tenant,
            key: Some(&key),
            services: &services,
        };
        let first = resolver.resolve(cred_addr.credential).await.unwrap();
        assert_eq!(
            first.secrets.get("accessToken"),
            Some("tok-for-app-secret-v1")
        );

        // Rotate the OAuth app secret and verify the next refresh immediately uses v2.
        *expected_secret.lock().await = "app-secret-v2".to_owned();
        let v2_secret =
            SecretFields::from_strings([("clientSecret".into(), "app-secret-v2".into())].into());
        wormation_db::oauth_apps::update(
            &pool,
            app_addr,
            wormation_db::oauth_apps::Changes {
                managed: &Default::default(),
                name: "",
                key_id: &public.id(),
                fields: &public.seal_fields(app_addr, &v2_secret).unwrap(),
                references: &Default::default(),
            },
        )
        .await
        .unwrap();
        let second = resolver.resolve(cred_addr.credential).await.unwrap();
        assert_eq!(
            second.secrets.get("accessToken"),
            Some("tok-for-app-secret-v2")
        );

        server.abort();
    }

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn plugin_consent_and_rotating_refresh_are_bound_to_one_account(pool: PgPool) {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        use wormation_db::plugins;
        let count = Arc::new(AtomicUsize::new(0));
        let calls = count.clone();
        let router=Router::new().route("/token",post(move |body:String|{
            let attempt=calls.fetch_add(1,Ordering::SeqCst);
            async move {
                assert!(body.contains("client_secret=sentinel"));
                assert!(!body.contains("grant_type=client_credentials"));
                if attempt==0 {
                    assert!(body.contains("grant_type=authorization_code") && body.contains("code_verifier=proof"));
                    Json(json!({"access_token":"initial","token_type":"Bearer","refresh_token":"single-use","scope":"files.read","expires_in":10}))
                }else{
                    assert!(body.contains("refresh_token=single-use"));
                    Json(json!({"access_token":"renewed","token_type":"Bearer","refresh_token":"rotated","expires_in":3600}))
                }
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/token", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let tenant = DEFAULT_TENANT_ID;
        let kind = "plugin:files";
        let hosts = [
            "127.0.0.1".into(),
            "auth.example".into(),
            "shared.example".into(),
        ];
        // Only this database fixture bypasses package HTTPS validation for loopback.
        let recipe=serde_json::from_value(json!({"definition":{
            "id":"files","label":"Files","origin":"https://shared.example",
            "fields":[{"name":"client_id","label":"Client ID","secret":false},{"name":"client_secret","label":"Client secret","secret":true}],
            "auth":{"kind":"oauth2_authorization_code","authorization_url":"https://auth.example/authorize",
              "token_url":endpoint,"client_id":"client_id","client_secret":"client_secret","scope":"files.read",
              "routes":[{"method":"GET","path":"/files/v1"}]}
        },"bindings":[]})).unwrap();
        let mut tx = pool.begin().await.unwrap();
        plugins::install(
            &mut tx,
            tenant,
            plugins::Upload {
                package: "accounts",
                version: "1.0.0",
                digest: &[4; 32],
                kinds: &[],
                hosts: &hosts,
                tenant_hosts: false,
                hosts_from_credentials: false,
                credential: false,
                component: &[],
                recipes: [(kind.to_owned(), recipe)].into(),
                icon: "",
                icons: json!({}),
            },
            &[4; 32],
            None,
            None,
            plugins::Provider::Contract("accounts@1.0.0#fixture"),
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let approve = async |types: &[String]| {
            plugins::activate(
                &pool,
                tenant,
                plugins::Activation {
                    package: "accounts",
                    version: "1.0.0",
                    enabled: false,
                    hosts: &hosts,
                    credential: false,
                    approved_types: types,
                },
            )
            .await
            .unwrap()
            .unwrap();
        };
        approve(&[kind.into()]).await;
        let owner = users::create(&pool, tenant, "files@example.invalid", "Files", "unused")
            .await
            .unwrap()
            .id;
        let key = OpenKey::generate();
        let public = key.public();
        let address = Address {
            tenant,
            credential: Uuid::new_v4(),
        };
        let seal = |address, values| {
            public
                .seal_fields(address, &SecretFields::from_strings(values))
                .unwrap()
        };
        credentials::create(
            &pool,
            credentials::Create {
                address,
                owner,
                name: "Files",
                kind,
                key_id: &public.id(),
                sealed_fields: &seal(
                    address,
                    [("client_secret".into(), "sentinel".into())].into(),
                ),
                public_meta: &[("client_id".into(), "client".into())].into(),
                inbound_verifier: None,
            },
        )
        .await
        .unwrap();
        let services = Services::new(HttpOptions::default(), Default::default());
        let resolver = Resolver {
            pool: &pool,
            tenant,
            key: Some(&key),
            services: &services,
        };
        assert!(resolver.resolve_for_test(address.credential).await.is_err());
        assert_eq!(count.load(Ordering::SeqCst), 0);
        let version = credentials::get(&pool, address)
            .await
            .unwrap()
            .unwrap()
            .updated_at;
        let job = Address {
            tenant,
            credential: Uuid::new_v4(),
        };
        let state = [9; 32];
        credential_jobs::begin_oauth(
            &pool,
            address,
            version,
            job.credential,
            &state,
            "https://host.example/callback",
            &seal(
                job,
                [
                    ("credentialVersion".into(), version.to_rfc3339()),
                    ("verifier".into(), "proof".into()),
                ]
                .into(),
            ),
        )
        .await
        .unwrap();
        let code = || seal(job, [("code".into(), "once".into())].into());
        assert!(
            credential_jobs::callback(&pool, job, &state, Some(code()))
                .await
                .unwrap()
        );
        assert!(
            !credential_jobs::callback(&pool, job, &state, Some(code()))
                .await
                .unwrap()
        );
        let claimed = credential_jobs::claim(&pool).await.unwrap().unwrap();
        execute(
            &key,
            &resolver,
            &claimed,
            &HttpOptions::default(),
            &reqwest::Client::new(),
        )
        .await
        .unwrap();
        let (a, b) = tokio::join!(
            resolver.resolve_for_test(address.credential),
            resolver.resolve_for_test(address.credential)
        );
        for resolved in [a.unwrap(), b.unwrap()] {
            assert_eq!(resolved.secrets.get("accessToken"), Some("renewed"));
            assert_eq!(resolved.secrets.get("refreshToken"), Some("rotated"));
            assert_eq!(resolved.secrets.get("grantedScope"), Some("files.read"));
        }
        assert!(resolver.resolve(address.credential).await.is_err());
        approve(&[]).await;
        assert!(resolver.resolve_for_test(address.credential).await.is_err());
        assert_eq!(count.load(Ordering::SeqCst), 2);
        server.abort();
    }

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn plugin_oauth_credentials_exchange_only_while_granted(pool: PgPool) {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        use wormation_db::plugins;
        // Keep both refreshes in flight until both workers have read the
        // same stored version. Each response deliberately has a unique token.
        let requests = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let count = requests.clone();
        let router = Router::new().route(
            "/token",
            post(move |body: String| {
                let attempt = count.fetch_add(1, Ordering::SeqCst);
                let barrier = barrier.clone();
                async move {
                    if attempt == 0 {
                        let error = json!({"error": "plugin-secret plugin-token"});
                        return (StatusCode::BAD_REQUEST, Json(error));
                    }
                    if !body.contains("client_id=cid")
                        || !body.contains("client_secret=plugin-secret")
                        || !body.contains("grant_type=client_credentials")
                        || !body.contains("scope=commerce")
                    {
                        let error = json!({"error": "bad_client"});
                        return (StatusCode::UNAUTHORIZED, Json(error));
                    }
                    if matches!(attempt, 2 | 3) {
                        barrier.wait().await;
                    }
                    let token = json!({
                        "access_token": format!("plugin-token-{attempt}"),
                        "token_type": "Bearer",
                        "expires_in": 20,
                    });
                    (StatusCode::OK, Json(token))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

        let tenant = DEFAULT_TENANT_ID;
        let user = users::create(
            &pool,
            tenant,
            "plugin-oauth@example.invalid",
            "Plugin",
            "unused",
        )
        .await
        .unwrap();
        let key = OpenKey::generate();
        let public = key.public();
        // Stored directly: manifest validation would require HTTPS for the token URL.
        let recipe = serde_json::from_value(json!({
            "definition":{"id":"connection","label":"Shop","expose":true,
                "fields":[{"name":"client_id","label":"Client ID","secret":false},
                          {"name":"client_secret","label":"Client secret","secret":true}],
                "auth":{"kind":"oauth2_client_credentials","client_id":"client_id",
                        "client_secret":"client_secret","token_url":format!("{origin}/token"),"scope":"commerce"}},
            "bindings":[{"type":"connection","kinds":["shop.api"]}]
        }))
        .unwrap();
        let id = "plugin:shop-oauth".to_owned();
        let hosts = ["127.0.0.1".to_owned()];
        plugins::upload(
            &pool,
            tenant,
            plugins::Upload {
                package: "shop",
                version: "1.0.0",
                digest: &[5; 32],
                kinds: &["tenantpkg.shop.shop.api@1.0.0:fixture".into()],
                hosts: &hosts,
                tenant_hosts: false,
                hosts_from_credentials: true,
                credential: false,
                component: b"fixture",
                recipes: std::collections::BTreeMap::from([(id.clone(), recipe)]),
                icon: "",
                icons: json!({}),
            },
        )
        .await
        .unwrap();
        let activate = |hosts: Vec<String>, types: Vec<String>| {
            let pool = pool.clone();
            async move {
                plugins::activate(
                    &pool,
                    tenant,
                    plugins::Activation {
                        package: "shop",
                        version: "1.0.0",
                        enabled: true,
                        hosts: &hosts,
                        credential: false,
                        approved_types: &types,
                    },
                )
                .await
                .unwrap()
            }
        };
        assert!(
            activate(vec![], vec![id.clone()]).await.is_none(),
            "token host must be approved"
        );
        activate(hosts.to_vec(), vec![id.clone()]).await.unwrap();

        let address = Address {
            tenant,
            credential: Uuid::new_v4(),
        };
        credentials::create(
            &pool,
            credentials::Create {
                address,
                owner: user.id,
                name: "Shop",
                kind: &id,
                key_id: &public.id(),
                sealed_fields: &public
                    .seal_fields(
                        address,
                        &SecretFields::from_strings(
                            [("client_secret".into(), "plugin-secret".into())].into(),
                        ),
                    )
                    .unwrap(),
                public_meta: &[
                    ("origin".into(), "https://shop.example".into()),
                    ("client_id".into(), "cid".into()),
                ]
                .into(),
                inbound_verifier: None,
            },
        )
        .await
        .unwrap();

        let services = Services::new(HttpOptions::default(), Default::default());
        let resolver = Resolver {
            pool: &pool,
            tenant,
            key: Some(&key),
            services: &services,
        };
        let failure = resolver
            .resolve(address.credential)
            .await
            .err()
            .expect("provider rejection");
        let message = failure.to_string();
        assert!(message.contains("400"));
        assert!(!message.contains("plugin-secret") && !message.contains("plugin-token"));
        let resolved = resolver.resolve(address.credential).await.unwrap();
        assert_eq!(resolved.secrets.get("accessToken"), Some("plugin-token-1"));

        // The token is still valid, but within the 30-second refresh window.
        let (first, second) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            tokio::join!(
                resolver.resolve(address.credential),
                resolver.resolve(address.credential)
            )
        })
        .await
        .expect("both workers should finish refreshing");
        let first = first.unwrap();
        let second = second.unwrap();
        let winner = first.secrets.get("accessToken");
        assert!(matches!(winner, Some("plugin-token-2" | "plugin-token-3")));
        assert_eq!(winner, second.secrets.get("accessToken"));
        let grant = plugins::granted_recipe(&pool, tenant, &id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            grant
                .recipe
                .definition
                .projection(&first, "https://shop.example"),
            json!({"type":"connection","origin":"https://shop.example","url":"https://shop.example","fields":{"client_id":"cid"}})
        );
        let stored = credentials::sealed(&pool, address).await.unwrap().unwrap();
        assert_eq!(
            key.open_fields(address, &stored.sealed_fields.0)
                .unwrap()
                .get("accessToken"),
            winner,
            "token persisted"
        );

        // Revoking the type stops any further exchange before the token URL is contacted.
        activate(hosts.to_vec(), vec![]).await.unwrap();
        assert!(matches!(
            resolver.resolve(address.credential).await,
            Err(wormation_credentials::ResolveError::PluginNotGranted)
        ));
        assert_eq!(requests.load(Ordering::SeqCst), 4);

        // A provider owner can test a connection without an executable
        // consumer. Its approval must never act as a node grant.
        let provider_type = "plugin:standalone-oauth";
        let mut recipe = grant.recipe;
        recipe.bindings.clear();
        let mut tx = pool.begin().await.unwrap();
        plugins::install(
            &mut tx,
            tenant,
            plugins::Upload {
                package: "accounts",
                version: "1.0.0",
                digest: &[6; 32],
                kinds: &[],
                hosts: &hosts,
                tenant_hosts: false,
                hosts_from_credentials: true,
                credential: false,
                component: &[],
                recipes: [(provider_type.to_owned(), recipe)].into(),
                icon: "",
                icons: json!({}),
            },
            &[6; 32],
            None,
            None,
            plugins::Provider::Contract("accounts@1.0.0#fixture"),
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let approve = async |types: &[String]| {
            plugins::activate(
                &pool,
                tenant,
                plugins::Activation {
                    package: "accounts",
                    version: "1.0.0",
                    enabled: false,
                    hosts: &hosts,
                    credential: false,
                    approved_types: types,
                },
            )
            .await
            .unwrap()
            .unwrap();
        };
        approve(&[provider_type.into()]).await;
        let account = Address {
            tenant,
            credential: Uuid::new_v4(),
        };
        credentials::create(
            &pool,
            credentials::Create {
                address: account,
                owner: user.id,
                name: "Provider account",
                kind: provider_type,
                key_id: &public.id(),
                sealed_fields: &public
                    .seal_fields(
                        account,
                        &SecretFields::from_strings(
                            [("client_secret".into(), "plugin-secret".into())].into(),
                        ),
                    )
                    .unwrap(),
                public_meta: &stored.metadata.public_meta.0,
                inbound_verifier: None,
            },
        )
        .await
        .unwrap();
        assert!(
            !wormation_db::plugin_links::allowed(&pool, tenant, account.credential, provider_type)
                .await
                .unwrap()
        );
        assert!(matches!(
            resolver.resolve(account.credential).await,
            Err(wormation_credentials::ResolveError::PluginNotGranted)
        ));
        let tested = resolver.resolve_for_test(account.credential).await.unwrap();
        assert_eq!(tested.secrets.get("accessToken"), Some("plugin-token-4"));
        approve(&[]).await;
        assert!(matches!(
            resolver.resolve_for_test(account.credential).await,
            Err(wormation_credentials::ResolveError::PluginNotGranted)
        ));
        assert_eq!(requests.load(Ordering::SeqCst), 5);
        server.abort();
    }

    /// Plan 456: the Service URL decides where the client secret goes, so the
    /// request follows the plugin grant and network rules.
    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn connection_token_requests_follow_plugin_grants_and_network_rules(pool: PgPool) {
        use wormation_app::plugin_credentials::{Review, apply};
        use wormation_credentials::{ResolveError, oauth::Error};
        use wormation_db::{plugins, workers};

        // A connection attempt alone would be a policy failure.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let tenant = DEFAULT_TENANT_ID;
        let id = "plugin:shop-integration".to_owned();
        let recipe = serde_json::from_value(json!({
            "definition":{"id":"integration","label":"Shop",
                "service_url":{"label":"API base URL","path":true},
                "fields":[{"name":"client_id","label":"Client ID","secret":false},
                          {"name":"client_secret","label":"Client secret","secret":true}],
                "auth":{"kind":"oauth2_client_credentials","client_id":"client_id",
                        "client_secret":"client_secret","token_path":"/oauth/token"}},
            "bindings":[{"type":"integration","kinds":["shop.api"]}]
        }))
        .unwrap();
        let address_host = format!("127.0.0.1:{port}");
        let named_host = format!("localhost:{port}");
        plugins::upload(
            &pool,
            tenant,
            plugins::Upload {
                package: "shop",
                version: "1.0.0",
                digest: &[5; 32],
                kinds: &["tenantpkg.shop.shop.api@1.0.0:fixture".into()],
                hosts: &[],
                tenant_hosts: true,
                hosts_from_credentials: false,
                credential: false,
                component: b"fixture",
                recipes: [(id.clone(), recipe)].into(),
                icon: "",
                icons: json!({}),
            },
        )
        .await
        .unwrap();
        let activate = async |hosts: &[String], types: &[String]| {
            let review = Review {
                installation: String::new(),
                acknowledge_unsigned: true,
                changes: vec![],
            };
            let activation = plugins::Activation {
                package: "shop",
                version: "1.0.0",
                enabled: true,
                hosts,
                credential: false,
                approved_types: types,
            };
            apply(
                &pool,
                tenant,
                None,
                review,
                Some((activation, plugins::Operations::new())),
            )
            .await
        };
        let hosts = [address_host.clone(), named_host.clone()];
        let types = [id.clone()];

        // Every live worker must know the token path before approval.
        assert!(activate(&hosts, &types).await.is_err(), "no worker");
        let worker = async |capabilities: &[String]| {
            let worker = Uuid::new_v4();
            workers::heartbeat(&pool, worker, &worker.to_string(), "test", None, "", None)
                .await
                .unwrap();
            workers::report_capabilities(&pool, worker, capabilities)
                .await
                .unwrap();
            worker
        };
        worker(&[workers::CONNECTION_TOKEN.into()]).await;
        let outdated = worker(&[workers::PLUGIN_REUSE.into()]).await;
        let error = activate(&hosts, &types).await.err().unwrap().to_string();
        assert!(error.contains("upgrade all live workers"), "{error}");
        assert!(
            !plugins::list(&pool, tenant).await.unwrap()[0].enabled,
            "refused approval is rolled back"
        );
        activate(&hosts, &[])
            .await
            .expect("other approvals stay possible");
        sqlx::query("UPDATE worker_registrations SET stopped=true WHERE instance_id=$1")
            .bind(outdated)
            .execute(&pool)
            .await
            .unwrap();
        activate(&hosts, &types).await.unwrap();

        let user = users::create(&pool, tenant, "path@example.invalid", "Path", "unused")
            .await
            .unwrap();
        let key = OpenKey::generate();
        let public = key.public();
        // The general worker setting allows private networks here.
        let services = Services::new(HttpOptions::default(), Default::default());
        let resolver = Resolver {
            pool: &pool,
            tenant,
            key: Some(&key),
            services: &services,
        };
        let connect = async |name: &str, host: &str| {
            let address = Address {
                tenant,
                credential: Uuid::new_v4(),
            };
            let secret = [("client_secret".into(), "plugin-secret".into())].into();
            credentials::create(
                &pool,
                credentials::Create {
                    address,
                    owner: user.id,
                    name,
                    kind: &id,
                    key_id: &public.id(),
                    sealed_fields: &public
                        .seal_fields(address, &SecretFields::from_strings(secret))
                        .unwrap(),
                    public_meta: &[
                        ("origin".into(), format!("https://{host}")),
                        ("service_path".into(), "/sub/api".into()),
                        ("client_id".into(), "cid".into()),
                    ]
                    .into(),
                    inbound_verifier: None,
                },
            )
            .await
            .unwrap();
            address.credential
        };
        let direct = connect("Address", &address_host).await;
        let named = connect("Name", &named_host).await;
        // An allowlist for other private networks changes the client, not the result.
        for allowlist in [false, true] {
            if allowlist {
                sqlx::query(
                    "INSERT INTO tenant_network_allowlist(tenant_id,cidr,description,enabled) VALUES($1,'10.0.0.0/8','',true)",
                )
                .bind(tenant)
                .execute(&pool)
                .await
                .unwrap();
            }
            for credential in [direct, named] {
                for testing in [false, true] {
                    let error = if testing {
                        resolver.resolve_for_test(credential).await
                    } else {
                        resolver.resolve(credential).await
                    }
                    .err()
                    .unwrap();
                    assert!(
                        matches!(error, ResolveError::OAuth(Error::Blocked(_))),
                        "{error}"
                    );
                    assert!(!error.to_string().contains("plugin-secret"));
                }
            }
        }

        // Unsaved tests check the entered address too.
        let draft = async |host: &str| {
            resolver
                .resolve_draft(
                    None,
                    id.clone(),
                    [
                        ("origin".into(), format!("https://{host}")),
                        ("client_id".into(), "cid".into()),
                    ]
                    .into(),
                    SecretFields::from_strings(
                        [("client_secret".into(), "plugin-secret".into())].into(),
                    ),
                    Default::default(),
                    Default::default(),
                )
                .await
                .err()
                .unwrap()
        };
        assert!(matches!(
            draft(&address_host).await,
            ResolveError::OAuth(Error::Blocked(_))
        ));
        assert!(matches!(
            draft("other.example").await,
            ResolveError::PluginNotGranted
        ));

        // Revoking one host or the type stops the request.
        activate(&[named_host], &types).await.unwrap();
        assert!(matches!(
            resolver.resolve(direct).await,
            Err(ResolveError::PluginNotGranted)
        ));
        activate(&hosts, &[]).await.unwrap();
        for credential in [direct, named] {
            assert!(matches!(
                resolver.resolve(credential).await,
                Err(ResolveError::PluginNotGranted)
            ));
        }
        let quiet = std::time::Duration::from_millis(200);
        assert!(
            tokio::time::timeout(quiet, listener.accept())
                .await
                .is_err(),
            "no connection reached the blocked address"
        );
    }

    /// Plan 483: approval waits for capable workers, and one lookup route
    /// serves the connection types it lists.
    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn oauth1_connections_share_lookups_after_the_worker_upgrade(pool: PgPool) {
        use wormation_app::plugin_credentials::{Review, apply};
        use wormation_db::{plugin_choices, plugins, workers};

        let tenant = DEFAULT_TENANT_ID;
        let kind = "tenantpkg.shop.shop.api@1.0.0:fixture".to_owned();
        let bindings = |id: &str| json!([{"type":id,"kinds":["shop.api"]}]);
        let bearer = |id: &str| {
            json!({"definition":{"id":id,"label":id,
                "fields":[{"name":"token","label":"Token","secret":true}],
                "auth":{"kind":"bearer","token":"token"}},"bindings":bindings(id)})
        };
        let oauth1 = json!({"definition":{"id":"oauth1","label":"Integration",
            "fields":[{"name":"consumer_key","label":"Key","secret":false},
                {"name":"consumer_secret","label":"Secret","secret":true},
                {"name":"token","label":"Token","secret":true},
                {"name":"token_secret","label":"Token secret","secret":true},
                {"name":"method","label":"Method","secret":false,"default":"HMAC-SHA256",
                 "options":[{"value":"HMAC-SHA256","label":"SHA-256"}]}],
            "auth":{"kind":"oauth1","consumer_key":"consumer_key","consumer_secret":"consumer_secret",
                "token":"token","token_secret":"token_secret","signature_method":"method"}},
            "bindings":bindings("oauth1")});
        let types: Vec<String> = ["paas", "oauth1", "other"]
            .map(|t| format!("plugin:{t}"))
            .into();
        let recipes = [bearer("paas"), oauth1, bearer("other")];
        let uploaded = plugins::upload(
            &pool,
            tenant,
            plugins::Upload {
                package: "shop",
                version: "1.0.0",
                digest: &[5; 32],
                kinds: std::slice::from_ref(&kind),
                hosts: &[],
                tenant_hosts: false,
                hosts_from_credentials: true,
                credential: false,
                component: b"fixture",
                recipes: types
                    .iter()
                    .cloned()
                    .zip(recipes.map(|r| serde_json::from_value(r).unwrap()))
                    .collect(),
                icon: "",
                icons: json!({}),
            },
        )
        .await
        .unwrap();
        let plugins::UploadResult::Installed(version) = uploaded else {
            panic!("installation failed")
        };
        let grants = json!({(&kind):["http","dependent-choices","choices:entries"]});
        sqlx::query(
            "UPDATE plugin_versions SET operation_requests=$2,lookups=$3 WHERE installation=$1",
        )
        .bind(version.installation)
        .bind(&grants)
        .bind(
            json!({(&kind):{"kind":"shop.api","labels":{},"routes":{"entries":{
                "target":"entry","connection":["paas","oauth1"],"when":{"operation":["get"]},
                "path":"/entries","items":"","label":["/name"],"value":"/id"}}}}),
        )
        .execute(&pool)
        .await
        .unwrap();
        let activate = async |types: &[String]| {
            let review = Review {
                installation: version.installation.to_string(),
                acknowledge_unsigned: true,
                changes: vec![],
            };
            let activation = plugins::Activation {
                package: "shop",
                version: "1.0.0",
                enabled: true,
                hosts: &[],
                credential: false,
                approved_types: types,
            };
            let grants = serde_json::from_value(grants.clone()).unwrap();
            apply(&pool, tenant, None, review, Some((activation, grants))).await
        };
        // A worker reports its capabilities once, so each upgrade is a new one.
        let report = async |capabilities: &[&str]| {
            sqlx::query("UPDATE worker_registrations SET stopped=true")
                .execute(&pool)
                .await
                .unwrap();
            let worker = Uuid::new_v4();
            workers::heartbeat(&pool, worker, &worker.to_string(), "test", None, "", None)
                .await
                .unwrap();
            let capabilities: Vec<_> = capabilities.iter().map(|c| (*c).to_owned()).collect();
            workers::report_capabilities(&pool, worker, &capabilities)
                .await
                .unwrap();
        };
        report(&[workers::SHARED_CHOICES]).await;
        let error = activate(&types).await.err().unwrap().to_string();
        assert!(error.contains("OAuth 1.0a"), "{error}");
        report(&[workers::OAUTH1_SIGNING]).await;
        let error = activate(&types).await.err().unwrap().to_string();
        assert!(error.contains("several connection types"), "{error}");
        let old = [
            workers::PLUGIN_CHOICES,
            workers::SCOPED_CHOICES,
            workers::OAUTH1_SIGNING,
        ];
        let current = [old[0], old[1], old[2], workers::SHARED_CHOICES];
        report(&current).await;
        activate(&types).await.unwrap();

        let user = users::create(&pool, tenant, "oauth1@example.invalid", "User", "unused")
            .await
            .unwrap();
        sqlx::query("UPDATE memberships SET role='editor' WHERE tenant_id=$1 AND user_id=$2")
            .bind(tenant)
            .bind(user.id)
            .execute(&pool)
            .await
            .unwrap();
        let definition = serde_json::from_value(
            json!({"nodes":[{"id":"start","type":"trigger.start"}],"edges":[]}),
        )
        .unwrap();
        let flow = wormation_db::flows::save(
            &pool,
            tenant,
            wormation_db::flows::Save {
                id: None,
                name: "Shop",
                definition: &definition,
                enabled: false,
                settings: None,
                credentials: &[],
                registrations: &[],
            },
        )
        .await
        .unwrap()
        .unwrap()
        .id;
        let key = OpenKey::generate();
        let public = key.public();
        let secrets = || {
            SecretFields::from_strings(
                ["consumer_secret", "token", "token_secret"]
                    .map(|name| (name.to_owned(), format!("SENTINEL-{name}")))
                    .into(),
            )
        };
        let mut accounts = Vec::new();
        for id in &types {
            let address = Address {
                tenant,
                credential: Uuid::new_v4(),
            };
            credentials::create(
                &pool,
                credentials::Create {
                    address,
                    owner: user.id,
                    name: id,
                    kind: id,
                    key_id: &public.id(),
                    sealed_fields: &public.seal_fields(address, &secrets()).unwrap(),
                    public_meta: &[
                        ("origin", "https://shop.example"),
                        ("consumer_key", "ck"),
                        ("method", "HMAC-SHA256"),
                    ]
                    .map(|(k, v)| (k.into(), v.into()))
                    .into(),
                    inbound_verifier: None,
                },
            )
            .await
            .unwrap();
            accounts.push(address.credential);
        }
        let begin = async |credential: Uuid| {
            let caller = plugin_choices::Caller {
                tenant,
                user: user.id,
                token: None,
            };
            let selection = plugin_choices::Selection {
                flow,
                kind: &kind,
                credential: Some(credential),
                field: "entry",
                parents: json!({"operation":"get"}),
                search: "",
                continuation: None,
            };
            plugin_choices::begin(&pool, caller, selection, |_| Some(1))
                .await
                .unwrap()
        };
        for account in &accounts[..2] {
            assert!(matches!(
                begin(*account).await,
                plugin_choices::Admission::Queued(_)
            ));
            sqlx::query("DELETE FROM credential_jobs WHERE kind='plugin_choices'")
                .execute(&pool)
                .await
                .unwrap();
        }
        assert!(
            matches!(begin(accounts[2]).await, plugin_choices::Admission::Denied),
            "type not listed by the route"
        );
        report(&old).await;
        assert!(matches!(
            begin(accounts[1]).await,
            plugin_choices::Admission::Upgrade
        ));

        let services = Services::new(HttpOptions::default(), Default::default());
        let resolver = Resolver {
            pool: &pool,
            tenant,
            key: Some(&key),
            services: &services,
        };
        let resolved = resolver.resolve(accounts[1]).await.unwrap();
        let grant = plugins::granted_recipe(&pool, tenant, &types[1])
            .await
            .unwrap()
            .unwrap();
        let http = grant
            .recipe
            .definition
            .http(&resolved, grant.destinations())
            .unwrap();
        let mut request = reqwest::Client::new()
            .get("https://shop.example/rest")
            .build()
            .unwrap();
        apply_http_credential(&mut request, &http).unwrap();
        let header = request.headers()["authorization"].to_str().unwrap();
        assert!(
            header.contains("oauth_token=\"SENTINEL-token\""),
            "{header}"
        );
        assert!(!header.contains("_secret"), "{header}");
    }
}
