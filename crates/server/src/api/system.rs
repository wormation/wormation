mod environment;
pub(super) mod logo;
mod network;
mod schemes;

use std::time::Duration;

use tokio::{sync::watch, time::timeout};
use tonic::{Request, Response, Status, metadata::MetadataValue};
use wormation_db::{PgPool, appearance, diagnostics::database_stats, workers};
use wormation_observability::process::{ProcessUsage, sample_usage};

use super::{
    db_err,
    pb::{self, system_service_server::SystemService},
};
use crate::auth;

pub struct SystemApi {
    events: wormation_app::events::RunEvents,
    checker: Option<crate::updates::Checker>,
    pool: PgPool,
    credential_key_id: Option<String>,
    process: watch::Receiver<Option<ProcessUsage>>,
    plugins: wormation_plugin_host::tenant::Catalog,
}

impl SystemApi {
    async fn control<T>(
        &self,
        req: &Request<T>,
        target: Option<&str>,
        paused: bool,
        clear: bool,
    ) -> Result<(), Status> {
        let principal = auth::principal(req)?;
        let result = async {
            if !auth::installation_admin(principal) {
                return Err(Status::permission_denied(
                    "installation administrator required",
                ));
            }
            if paused && clear {
                return Err(Status::invalid_argument(
                    "clear individual pauses only on resume",
                ));
            }
            let instance = target
                .map(wormation_db::Uuid::parse_str)
                .transpose()
                .map_err(|_| Status::invalid_argument("invalid worker instance ID"))?;
            use workers::ControlResult::*;
            match workers::set_pause(&self.pool, instance, paused, clear)
                .await
                .map_err(db_err)?
            {
                Applied => Ok(()),
                Unknown => Err(Status::not_found("unknown worker instance")),
                Offline => Err(Status::failed_precondition("worker is offline")),
                Unsupported => Err(Status::failed_precondition(
                    "upgrade all online workers before pausing",
                )),
                GlobalPause => Err(Status::failed_precondition("end the global pause first")),
            }
        }
        .await;
        tracing::info!(
            actor = ?principal.user_id,
            target = ?target.unwrap_or("installation").chars().take(64).collect::<String>(),
            paused, clear_individual = clear,
            result = ?result.as_ref().err().map(Status::code).unwrap_or(tonic::Code::Ok),
            "workflow dispatch control"
        );
        result
    }

    pub fn new(
        pool: PgPool,
        credential_key: Option<&wormation_credentials::SealKey>,
        checker: Option<crate::updates::Checker>,
        events: wormation_app::events::RunEvents,
        plugins: wormation_plugin_host::tenant::Catalog,
    ) -> Self {
        Self {
            plugins,
            events,
            checker,
            pool,
            credential_key_id: credential_key.map(wormation_credentials::SealKey::id),
            process: sample_usage(),
        }
    }
}

#[cfg(test)]
mod pause_tests;

#[tonic::async_trait]
impl SystemService for SystemApi {
    async fn list_plugin_network_rules(
        &self,
        req: Request<pb::ListPluginNetworkRulesRequest>,
    ) -> Result<Response<pb::ListPluginNetworkRulesResponse>, Status> {
        network::list(&self.pool, req).await.map(Response::new)
    }

    async fn save_plugin_network_rule(
        &self,
        req: Request<pb::SavePluginNetworkRuleRequest>,
    ) -> Result<Response<pb::SavePluginNetworkRuleResponse>, Status> {
        network::save(&self.pool, req).await.map(Response::new)
    }

    async fn delete_plugin_network_rule(
        &self,
        req: Request<pb::DeletePluginNetworkRuleRequest>,
    ) -> Result<Response<pb::DeletePluginNetworkRuleResponse>, Status> {
        network::delete(&self.pool, req).await.map(Response::new)
    }

    async fn get_update_status(
        &self,
        req: Request<pb::GetUpdateStatusRequest>,
    ) -> Result<Response<pb::GetUpdateStatusResponse>, Status> {
        if !auth::installation_admin(auth::principal(&req)?) {
            return Err(Status::permission_denied(
                "installation administrator required",
            ));
        }
        crate::updates::status(&self.pool, self.checker.as_ref())
            .await
            .map(Response::new)
            .map_err(db_err)
    }

    async fn check_for_updates(
        &self,
        req: Request<pb::CheckForUpdatesRequest>,
    ) -> Result<Response<pb::GetUpdateStatusResponse>, Status> {
        if !auth::installation_admin(auth::principal(&req)?) {
            return Err(Status::permission_denied(
                "installation administrator required",
            ));
        }
        let checker = self
            .checker
            .as_ref()
            .ok_or_else(|| Status::failed_precondition("Update checks disabled"))?;
        checker
            .check(&self.pool, Duration::from_secs(30))
            .await
            .map_err(db_err)?;
        crate::updates::status(&self.pool, Some(checker))
            .await
            .map(Response::new)
            .map_err(db_err)
    }

    async fn get_changelog(
        &self,
        req: Request<pb::GetChangelogRequest>,
    ) -> Result<Response<pb::GetChangelogResponse>, Status> {
        if !auth::installation_admin(auth::principal(&req)?) {
            return Err(Status::permission_denied(
                "installation administrator required",
            ));
        }
        Ok(Response::new(crate::changelog::response().clone()))
    }

    async fn set_worker_pause(
        &self,
        req: Request<pb::SetWorkerPauseRequest>,
    ) -> Result<Response<pb::SetWorkerPauseResponse>, Status> {
        self.control(
            &req,
            Some(&req.get_ref().instance_id),
            req.get_ref().paused,
            false,
        )
        .await?;
        Ok(Response::new(pb::SetWorkerPauseResponse {}))
    }

    async fn set_installation_pause(
        &self,
        req: Request<pb::SetInstallationPauseRequest>,
    ) -> Result<Response<pb::SetInstallationPauseResponse>, Status> {
        self.control(
            &req,
            None,
            req.get_ref().paused,
            req.get_ref().clear_individual,
        )
        .await?;
        Ok(Response::new(pb::SetInstallationPauseResponse {}))
    }

    async fn activate_plugin_protocol(
        &self,
        req: Request<pb::ActivatePluginProtocolRequest>,
    ) -> Result<Response<pb::ActivatePluginProtocolResponse>, Status> {
        let principal = auth::principal(&req)?;
        let result = if !auth::installation_admin(principal) {
            Err(Status::permission_denied(
                "installation administrator required",
            ))
        } else if req.get_ref().target != wormation_db::PLUGIN_PROTOCOL {
            Err(Status::failed_precondition(
                "Protocol target changed. Refresh Workers.",
            ))
        } else {
            match wormation_db::activate_paused_protocol(&self.pool).await {
                Ok(true) => Ok(Response::new(pb::ActivatePluginProtocolResponse {})),
                Ok(false) => Err(Status::failed_precondition("Pause all workers first.")),
                Err(error) => {
                    tracing::warn!(%error, "plugin protocol activation failed");
                    Err(Status::failed_precondition(
                        "Wait for running jobs to finish and compatible workers to report Paused. Disconnected workers can take two minutes to expire. Refresh and retry. If this persists, check server logs and database privileges.",
                    ))
                }
            }
        };
        tracing::info!(actor=?principal.user_id, target=wormation_db::PLUGIN_PROTOCOL,
            result=?result.as_ref().err().map(Status::code).unwrap_or(tonic::Code::Ok),
            "plugin protocol activation");
        result
    }

    async fn list_workers(
        &self,
        req: Request<pb::ListWorkersRequest>,
    ) -> Result<Response<pb::ListWorkersResponse>, Status> {
        if !auth::installation_admin(auth::principal(&req)?) {
            return Err(Status::permission_denied(
                "installation administrator required",
            ));
        }
        let expected: String = sqlx::query_scalar("SELECT queue_backend FROM queue_runtime_config")
            .fetch_one(&self.pool)
            .await
            .map_err(|e| db_err(e.into()))?;
        let (globally_paused, individual_pauses, rows) =
            workers::directory(&self.pool).await.map_err(db_err)?;
        let workers = rows
            .into_iter()
            .map(|worker| pb::WorkerRegistration {
                pause_supported: worker.pause_supported,
                plugin_protocols: worker.plugin_protocols,
                http_allow_private_networks: worker.http_allow_private_networks,
                individually_paused: worker.individually_paused,
                outstanding_claims: worker.outstanding_claims,
                report_stale: worker.report_stale,
                backend_status: match (&worker.queue_backend, &worker.execution_store) {
                    (Some(q), Some(s)) if q == &expected && s == "postgres" => {
                        pb::WorkerBackendStatus::MatchesServer
                    }
                    (Some(_), Some(_)) => pb::WorkerBackendStatus::DiffersFromServer,
                    _ => pb::WorkerBackendStatus::Unreported,
                } as i32,
                queue_backend: worker.queue_backend,
                execution_store: worker.execution_store,
                instance_id: worker.instance_id.to_string(),
                worker_id: worker.worker_id,
                version: worker.version,
                build_commit: worker.build_commit,
                last_seen_at: worker.last_seen_at.to_rfc3339(),
                online: worker.online,
                credential_key_status: credential_key_status(
                    self.credential_key_id.as_deref(),
                    worker.credential_key_id.as_deref(),
                ) as i32,
            })
            .collect();
        Ok(Response::new(pb::ListWorkersResponse {
            supported_plugin_protocol: wormation_db::PLUGIN_PROTOCOL.into(),
            active_plugin_protocol: if wormation_db::plugin_protocol_v3(&self.pool)
                .await
                .map_err(db_err)?
            {
                wormation_db::PLUGIN_PROTOCOL
            } else {
                wormation_db::LEGACY_PLUGIN_PROTOCOL
            }
            .into(),
            workers,
            globally_paused,
            individual_pauses,
            pause_controls: true,
        }))
    }

    async fn list_deployment_environment(
        &self,
        req: Request<pb::ListDeploymentEnvironmentRequest>,
    ) -> Result<Response<pb::ListDeploymentEnvironmentResponse>, Status> {
        if !auth::installation_admin(auth::principal(&req)?) {
            return Err(Status::permission_denied(
                "installation administrator required",
            ));
        }
        let mut response = Response::new(pb::ListDeploymentEnvironmentResponse {
            variables: environment::list(|name| std::env::var_os(name)),
        });
        response
            .metadata_mut()
            .insert("cache-control", MetadataValue::from_static("no-store"));
        Ok(response)
    }

    async fn get_appearance_defaults(
        &self,
        _req: Request<pb::GetAppearanceDefaultsRequest>,
    ) -> Result<Response<pb::GetAppearanceDefaultsResponse>, Status> {
        let settings = appearance::defaults(&self.pool).await.map_err(db_err)?;
        let rows = appearance::list_custom_schemes(&self.pool)
            .await
            .map_err(db_err)?;
        let mut defaults = schemes::defaults(&settings);
        if !rows.iter().any(|r| {
            Some(r.id) == settings.light_custom_scheme_id
                && r.mode == appearance::ColorSchemeMode::Light
        }) {
            defaults.light_custom_scheme_id = None;
        }
        if !rows.iter().any(|r| {
            Some(r.id) == settings.dark_custom_scheme_id
                && r.mode == appearance::ColorSchemeMode::Dark
        }) {
            defaults.dark_custom_scheme_id = None;
        }
        let logos = settings.into_logos();
        Ok(Response::new(pb::GetAppearanceDefaultsResponse {
            custom_schemes: rows.into_iter().map(schemes::scheme).collect(),
            defaults: Some(defaults),
            logo: logos.light.map(logo::to_proto),
            dark_logo: logos.dark.map(logo::to_proto),
        }))
    }

    async fn create_custom_color_scheme(
        &self,
        req: Request<pb::CreateCustomColorSchemeRequest>,
    ) -> Result<Response<pb::CreateCustomColorSchemeResponse>, Status> {
        schemes::admin(&req)?;
        let r = req.into_inner();
        let row = appearance::create_custom_scheme(
            &self.pool,
            schemes::name(&r.name)?,
            schemes::mode(r.mode)?,
            schemes::required(r.tokens)?,
        )
        .await
        .map_err(schemes::error)?;
        Ok(Response::new(pb::CreateCustomColorSchemeResponse {
            scheme: Some(schemes::scheme(row)),
        }))
    }

    async fn update_custom_color_scheme(
        &self,
        req: Request<pb::UpdateCustomColorSchemeRequest>,
    ) -> Result<Response<pb::UpdateCustomColorSchemeResponse>, Status> {
        schemes::admin(&req)?;
        let r = req.into_inner();
        let row = appearance::update_custom_scheme(
            &self.pool,
            schemes::id(&r.id)?,
            schemes::name(&r.name)?,
            schemes::required(r.tokens)?,
        )
        .await
        .map_err(schemes::error)?
        .ok_or_else(|| Status::not_found("scheme not found"))?;
        Ok(Response::new(pb::UpdateCustomColorSchemeResponse {
            scheme: Some(schemes::scheme(row)),
        }))
    }

    async fn delete_custom_color_scheme(
        &self,
        req: Request<pb::DeleteCustomColorSchemeRequest>,
    ) -> Result<Response<pb::DeleteCustomColorSchemeResponse>, Status> {
        schemes::admin(&req)?;
        let row = appearance::delete_custom_scheme(&self.pool, schemes::id(&req.get_ref().id)?)
            .await
            .map_err(db_err)?
            .ok_or_else(|| Status::not_found("scheme not found"))?;
        Ok(Response::new(pb::DeleteCustomColorSchemeResponse {
            defaults: Some(schemes::defaults(&row)),
        }))
    }

    async fn generate_custom_color_scheme(
        &self,
        req: Request<pb::GenerateCustomColorSchemeRequest>,
    ) -> Result<Response<pb::GenerateCustomColorSchemeResponse>, Status> {
        schemes::generate(self, req).await.map(Response::new)
    }

    async fn set_appearance_defaults(
        &self,
        req: Request<pb::SetAppearanceDefaultsRequest>,
    ) -> Result<Response<pb::SetAppearanceDefaultsResponse>, Status> {
        if !auth::installation_admin(auth::principal(&req)?) {
            return Err(Status::permission_denied(
                "installation administrator required",
            ));
        }
        let mut defaults = req
            .into_inner()
            .defaults
            .ok_or_else(|| Status::invalid_argument("appearance defaults are required"))?;
        let light = defaults
            .light_custom_scheme_id
            .as_deref()
            .map(schemes::id)
            .transpose()?;
        let dark = defaults
            .dark_custom_scheme_id
            .as_deref()
            .map(schemes::id)
            .transpose()?;
        if light.is_some() {
            defaults.light_scheme = pb::LightColorScheme::Default as i32;
        }
        if dark.is_some() {
            defaults.dark_scheme = pb::DarkColorScheme::Default as i32;
        }
        light_scheme(defaults.light_scheme)
            .ok_or_else(|| Status::invalid_argument("select a valid light color scheme"))?;
        dark_scheme(defaults.dark_scheme)
            .ok_or_else(|| Status::invalid_argument("select a valid dark color scheme"))?;
        if !matches!(defaults.corner_radius_px, None | Some(0 | 2 | 4 | 6 | 8)) {
            return Err(Status::invalid_argument("select a valid corner radius"));
        }
        let radius = appearance::set_defaults(
            &self.pool,
            defaults.light_scheme,
            defaults.dark_scheme,
            defaults.corner_radius_px,
            light,
            dark,
        )
        .await
        .map_err(schemes::error)?;
        defaults.corner_radius_px = Some(radius);
        Ok(Response::new(pb::SetAppearanceDefaultsResponse {
            defaults: Some(defaults),
        }))
    }

    async fn set_instance_logo(
        &self,
        req: Request<pb::SetInstanceLogoRequest>,
    ) -> Result<Response<pb::SetInstanceLogoResponse>, Status> {
        if !auth::principal(&req).is_ok_and(auth::installation_admin) {
            return Err(Status::permission_denied(
                "installation administrator required",
            ));
        }
        use pb::set_instance_logo_request::Change;
        let variant = match pb::InstanceLogoVariant::try_from(req.get_ref().variant) {
            Ok(pb::InstanceLogoVariant::Unspecified | pb::InstanceLogoVariant::Light) => {
                appearance::LogoVariant::Light
            }
            Ok(pb::InstanceLogoVariant::Dark) => appearance::LogoVariant::Dark,
            Err(_) => return Err(Status::invalid_argument("unknown logo variant")),
        };
        let logo = match req.into_inner().change {
            Some(Change::Upload(data)) => Some(logo::validate_upload(data).await?),
            Some(Change::Reset(())) => None,
            None => return Err(Status::invalid_argument("choose a logo to upload or reset")),
        };
        let logos = appearance::set_logo(&self.pool, variant, logo.as_ref())
            .await
            .map_err(db_err)?;
        Ok(Response::new(pb::SetInstanceLogoResponse {
            logo: logos.light.map(logo::to_proto),
            dark_logo: logos.dark.map(logo::to_proto),
        }))
    }

    async fn get_system_status(
        &self,
        req: Request<pb::GetSystemStatusRequest>,
    ) -> Result<Response<pb::GetSystemStatusResponse>, Status> {
        if !auth::installation_admin(auth::principal(&req)?) {
            return Err(Status::permission_denied(
                "installation administrator required",
            ));
        }

        let query_timeout = Duration::from_secs(3);
        let (database, configuration) = tokio::join!(
            timeout(query_timeout, database_stats(&self.pool)),
            timeout(
                query_timeout,
                workers::online_credential_keys(&self.pool, self.credential_key_id.as_deref())
            )
        );
        let database = match database {
            Ok(Ok(stats)) => Some(pb::DatabaseStatus {
                name: stats.name,
                server_version: stats.server_version,
                size_bytes: stats.size_bytes,
                connections: stats.connections,
                committed_transactions: stats.committed_transactions,
                rolled_back_transactions: stats.rolled_back_transactions,
                buffer_hit_percent: stats.buffer_hit_percent,
                stats_reset_at: stats.stats_reset_at.map(|time| time.to_rfc3339()),
            }),
            Ok(Err(error)) => {
                tracing::warn!(%error, "could not read database metrics");
                None
            }
            Err(_) => {
                tracing::warn!("database metrics query timed out");
                None
            }
        };
        let configuration = match configuration {
            Ok(Ok(keys)) => Some(pb::SystemConfigurationStatus {
                server_credential_key_configured: self.credential_key_id.is_some(),
                online_workers: keys.online_workers,
                workers_missing_credential_key: keys.missing,
                workers_mismatched_credential_key: keys.mismatched,
                workers_without_credential_key_report: keys.unreported,
            }),
            Ok(Err(error)) => {
                tracing::warn!(%error, "could not read worker configuration status");
                None
            }
            Err(_) => {
                tracing::warn!("worker configuration status query timed out");
                None
            }
        };
        let server = self.process.borrow().map(|usage| pb::ServerProcessStatus {
            cpu_usage_percent: usage.cpu_usage_percent,
            resident_memory_bytes: usage.resident_memory_bytes,
        });
        let pool = pb::DatabasePoolStatus {
            open_connections: self.pool.size(),
            idle_connections: self.pool.num_idle() as u32,
            max_connections: self.pool.options().get_max_connections(),
        };
        let deadline = Duration::from_secs(1);
        let (backend, probe) = tokio::join!(
            timeout(deadline, workers::backend_status(&self.pool)),
            timeout(deadline, self.events.healthy(&self.pool))
        );
        let healthy = probe.unwrap_or(false);
        let queue = backend
            .ok()
            .and_then(Result::ok)
            .map(|backend| pb::QueueBackendStatus {
                queue_backend: backend.queue_backend,
                event_bus: backend.event_bus,
                execution_store: backend.execution_store,
                healthy,
                health_error: (!healthy).then(|| "Backend unavailable".into()),
                queue_depth: backend.depth,
                outbox_pending: backend.pending,
                workers_mismatched_backend: backend.mismatched,
            });
        let plugins = self
            .plugins
            .cache_usage()
            .map(|usage| pb::PluginCacheStatus {
                loaded: usage.loaded as u32,
                limit: usage.limit as u32,
                compiled_size_bytes: usage.compiled_bytes,
            });
        Ok(Response::new(pb::GetSystemStatusResponse {
            plugins,
            queue,
            server,
            database,
            pool: Some(pool),
            configuration,
        }))
    }
}

fn credential_key_status(
    server: Option<&str>,
    worker: Option<&str>,
) -> pb::WorkerCredentialKeyStatus {
    use pb::WorkerCredentialKeyStatus::*;
    match (server, worker) {
        (_, None) => Unspecified,
        (_, Some("")) => Missing,
        (None, Some(_)) => NoServerKey,
        (Some(server), Some(worker)) if server == worker => MatchesServer,
        (Some(_), Some(_)) => DiffersFromServer,
    }
}

fn light_scheme(value: i32) -> Option<pb::LightColorScheme> {
    pb::LightColorScheme::try_from(value)
        .ok()
        .filter(|scheme| *scheme != pb::LightColorScheme::Unspecified)
}

fn dark_scheme(value: i32) -> Option<pb::DarkColorScheme> {
    pb::DarkColorScheme::try_from(value)
        .ok()
        .filter(|scheme| *scheme != pb::DarkColorScheme::Unspecified)
}
