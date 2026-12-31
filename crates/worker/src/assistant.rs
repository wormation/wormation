use std::{sync::Arc, time::Duration};

use wormation_credentials::{CredentialResolver, OpenKey};
use wormation_db::{PgPool, assistant as jobs};
use wormation_nodes::HttpOptions;

use crate::credential_resolver::{Resolver, Services};

pub async fn run(pool: PgPool, key: Arc<OpenKey>, services: Arc<Services>, network: HttpOptions) {
    let client = network.authenticated_client();
    let mut cleanup = tokio::time::interval(Duration::from_secs(30));
    loop {
        tokio::select! {
            _ = cleanup.tick() => {
                if let Err(error) = jobs::prune(&pool).await {
                    tracing::warn!(%error, "could not prune assistant jobs");
                }
            }
            _ = tokio::time::sleep(Duration::from_millis(350)) => {}
        }
        let job = match jobs::claim(&pool).await {
            Ok(Some(job)) => job,
            Ok(None) => continue,
            Err(error) => {
                tracing::warn!(%error, "could not claim assistant job");
                continue;
            }
        };
        let resolver = Resolver {
            pool: &pool,
            tenant: job.tenant_id,
            key: Some(&key),
            services: &services,
        };
        let error = match tokio::time::timeout(
            Duration::from_secs(65),
            execute(&job, &resolver, &network, &client),
        )
        .await
        {
            Ok(Ok(())) => continue,
            Ok(Err(message)) => message,
            Err(_) => "assistant model request timed out".into(),
        };
        if let Err(error) = jobs::fail(&pool, &job, &error).await {
            tracing::warn!(job_id = %job.id, %error, "could not record assistant error");
        }
    }
}

async fn execute(
    job: &jobs::Job,
    resolver: &Resolver<'_>,
    network: &HttpOptions,
    http: &reqwest::Client,
) -> Result<(), String> {
    let model = job.model.trim();
    if model.is_empty() {
        return Err("select a default model in Admin settings → Flow assistant".into());
    }
    if let Some(error) = wormation_db::ai::budget_error(resolver.pool, job.tenant_id)
        .await
        .map_err(|_| "could not check assistant budget")?
    {
        return Err(error.into());
    }
    let credential = resolver
        .resolve(job.credential_id)
        .await
        .map_err(|error| error.to_string())?;
    let client = wormation_ai::Client::from_credential(http.clone(), &credential)
        .map_err(|error| error.to_string())?
        .track(job.credential_id, &credential.kind);
    if !network.allows(client.base_url()) {
        return Err("assistant provider is blocked by the network policy".into());
    }
    let (value, usage) = match job.kind {
        jobs::JobKind::Skill => {
            let (review, usage) =
                wormation_assistant::skill::request(&client, model, job.prompt.clone())
                    .await
                    .map_err(|e| e.to_string())?;
            (serde_json::to_value(review), usage)
        }
        jobs::JobKind::Guide => {
            let result = wormation_assistant::guide(&client, model, job.prompt.clone())
                .await
                .map_err(|e| e.to_string())?;
            (serde_json::to_value(&result), result.usage)
        }
        jobs::JobKind::Flow => {
            let mut result = wormation_assistant::request(&client, model, job.prompt.clone())
                .await
                .map_err(|e| e.to_string())?;
            if !job.allow_patch {
                result.reply.operations.clear();
            }
            (serde_json::to_value(&result), result.usage)
        }
        jobs::JobKind::ColorScheme => {
            let result =
                wormation_assistant::color_scheme::generate(&client, model, job.prompt.clone())
                    .await
                    .map_err(|e| e.to_string())?;
            (serde_json::to_value(&result), result.usage)
        }
    };
    let value = value.map_err(|_| "could not encode the assistant result")?;
    if jobs::complete(resolver.pool, job, &value, &usage)
        .await
        .map_err(|_| "could not record the assistant result")?
    {
        wormation_observability::metrics::ai_usage(usage.input_tokens, usage.output_tokens);
    }
    Ok(())
}
