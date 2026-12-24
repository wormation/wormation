use std::{collections::HashMap, path::Path, sync::Arc, time::Duration};

use anyhow::{Context, ensure};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path as RoutePath, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use wormation_db::{
    PgPool, Uuid,
    triggers::{
        callback_ingress::{self, App as Route},
        strava_ingress,
    },
};
use wormation_triggers::{callback, strava::Delivery};
use zeroize::Zeroizing;

#[cfg(test)]
mod tests;

const STRAVA: (&str, &str) = ("strava", "strava.activity");

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Entry {
    package: String,
    kind: String,
    application_id: Value,
    tenant_id: Uuid,
    subscription_id: Option<Value>,
    callback_token: String,
    verify_token: String,
}

/// An entry of the original Strava file.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StravaEntry {
    application_id: i64,
    tenant_id: Uuid,
    subscription_id: Option<i64>,
    callback_token: String,
    verify_token: String,
}

impl From<StravaEntry> for Entry {
    fn from(entry: StravaEntry) -> Self {
        Self {
            package: STRAVA.0.into(),
            kind: STRAVA.1.into(),
            application_id: entry.application_id.into(),
            tenant_id: entry.tenant_id,
            subscription_id: entry.subscription_id.map(Into::into),
            callback_token: entry.callback_token,
            verify_token: entry.verify_token,
        }
    }
}

struct App {
    package: String,
    kind: String,
    id: String,
    /// The application ID as configured, passed on to the flow.
    value: Value,
    tenant: Uuid,
    subscription: Option<String>,
    callback: [u8; 32],
    verify: [u8; 32],
}

impl App {
    fn route(&self) -> Route<'_> {
        Route {
            tenant: self.tenant,
            package: &self.package,
            kind: &self.kind,
            app: &self.id,
        }
    }

    fn strava(&self) -> bool {
        (self.package.as_str(), self.kind.as_str()) == STRAVA
    }
}

/// Apps by package and application ID.
#[derive(Default)]
pub(super) struct Apps(HashMap<(String, String), App>);

fn read(path: Option<&Path>) -> anyhow::Result<Option<Zeroizing<Vec<u8>>>> {
    path.filter(|path| !path.as_os_str().is_empty())
        .map(|path| {
            std::fs::read(path)
                .map(Zeroizing::new)
                .context("reading callback configuration")
        })
        .transpose()
}

impl Apps {
    pub(super) fn load(callbacks: Option<&Path>, strava: Option<&Path>) -> anyhow::Result<Self> {
        let mut apps = Self::default();
        if let Some(bytes) = read(callbacks)? {
            // Parser errors can quote the file, which contains tokens.
            let entries: Vec<Entry> = serde_json::from_slice(&bytes)
                .map_err(|_| anyhow::anyhow!("expected a JSON array of callback configurations"))?;
            apps.extend(entries)?;
        }
        if let Some(bytes) = read(strava)? {
            let entries: Vec<StravaEntry> = serde_json::from_slice(&bytes).map_err(|_| {
                anyhow::anyhow!("expected a JSON array of Strava app configurations")
            })?;
            apps.extend(entries.into_iter().map(Into::into))?;
        }
        Ok(apps)
    }

    fn extend(&mut self, entries: impl IntoIterator<Item = Entry>) -> anyhow::Result<()> {
        for entry in entries {
            let callback = Zeroizing::new(entry.callback_token);
            let verify = Zeroizing::new(entry.verify_token);
            ensure!(
                callback::identity(&format!("tenantpkg.{}.{}@", entry.package, entry.kind))
                    == Some((entry.package.as_str(), entry.kind.as_str()))
                    && !entry.package.is_empty()
                    && entry.kind.contains('.'),
                "name the plugin package and node kind of each callback"
            );
            let id = callback::id(&entry.application_id)
                .filter(|id| !id.contains('/'))
                .context("use a number or a short text as application ID")?;
            let subscription = entry
                .subscription_id
                .map(|value| callback::id(&value).context("invalid subscription ID"))
                .transpose()?;
            let app = App {
                package: entry.package,
                kind: entry.kind,
                value: entry.application_id,
                tenant: entry.tenant_id,
                subscription,
                callback: Sha256::digest(callback.as_bytes()).into(),
                verify: Sha256::digest(verify.as_bytes()).into(),
                id,
            };
            let positive = |id: &str| id.parse::<i64>().is_ok_and(|id| id > 0);
            ensure!(
                !app.strava()
                    || (positive(&app.id) && app.subscription.as_deref().is_none_or(positive)),
                "Strava application and subscription IDs must be positive"
            );
            ensure!(
                (32..=128).contains(&callback.len())
                    && callback
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
                    && (16..=128).contains(&verify.len())
                    && callback.as_str() != verify.as_str(),
                "use a 32–128 character URL-safe callback token and a distinct 16–128 byte verification token"
            );
            ensure!(
                self.0
                    .values()
                    .all(|existing| existing.callback != app.callback),
                "each application needs a distinct callback token"
            );
            ensure!(
                self.0
                    .insert((app.package.clone(), app.id.clone()), app)
                    .is_none(),
                "an application may have only one configured callback"
            );
        }
        Ok(())
    }

    fn find(&self, package: &str, application: &str) -> Option<&App> {
        self.0.get(&(package.to_owned(), application.to_owned()))
    }

    fn authenticate(&self, package: &str, application: &str, token: &str) -> Option<&App> {
        let app = self.find(package, application)?;
        let digest: [u8; 32] = Sha256::digest(token.as_bytes()).into();
        bool::from(app.callback.ct_eq(&digest)).then_some(app)
    }
}

#[derive(Clone)]
struct StateData {
    apps: Arc<Apps>,
    pool: PgPool,
}

pub(super) fn router(pool: PgPool, apps: Apps) -> Router {
    if apps.0.is_empty() {
        return Router::new();
    }
    Router::new()
        .route(
            "/callbacks/{package}/{application}/{token}",
            get(challenge).post(deliver),
        )
        // Strava cannot change the address of an existing subscription.
        .route(
            "/strava/push/{application}/{token}",
            get(strava_challenge).post(strava_deliver),
        )
        .layer(DefaultBodyLimit::max(16 * 1024))
        .with_state(StateData {
            apps: Arc::new(apps),
            pool,
        })
}

#[derive(Debug, clap::Subcommand)]
pub(super) enum AccountCommand {
    /// Link an account that has authorized the application.
    Link,
    /// Revoke an account's link.
    Unlink,
}

pub(super) async fn account_command(
    pool: &PgPool,
    apps: &Apps,
    package: &str,
    application: &str,
    account: &str,
    action: AccountCommand,
) -> anyhow::Result<()> {
    let app = apps
        .find(package, application)
        .context("this application has no configured callback")?;
    let account = callback::id(&json!(account)).context("invalid account ID")?;
    ensure!(
        !app.strava() || account.parse::<i64>().is_ok_and(|id| id > 0),
        "Strava athlete ID must be positive"
    );
    match action {
        AccountCommand::Link => {
            callback_ingress::link(pool, app.route(), &account).await?;
            println!("Account linked");
        }
        AccountCommand::Unlink => {
            if callback_ingress::unlink(pool, app.route(), &account, None).await? {
                println!("Account link revoked");
            } else {
                println!("No account link found");
            }
        }
    }
    Ok(())
}

#[derive(Deserialize)]
struct Challenge {
    #[serde(rename = "hub.mode")]
    mode: String,
    #[serde(rename = "hub.challenge")]
    challenge: String,
    #[serde(rename = "hub.verify_token")]
    verify_token: String,
}

async fn strava_challenge(
    state: State<StateData>,
    RoutePath((application, token)): RoutePath<(String, String)>,
    query: Query<Challenge>,
) -> Response {
    challenge(
        state,
        RoutePath((STRAVA.0.into(), application, token)),
        query,
    )
    .await
}

async fn challenge(
    State(state): State<StateData>,
    RoutePath((package, application, token)): RoutePath<(String, String, String)>,
    Query(query): Query<Challenge>,
) -> Response {
    let Some(app) = state.apps.authenticate(&package, &application, &token) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let digest: [u8; 32] = Sha256::digest(query.verify_token.as_bytes()).into();
    if query.mode != "subscribe"
        || query.challenge.is_empty()
        || query.challenge.len() > 256
        || !bool::from(app.verify.ct_eq(&digest))
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    Json(json!({"hub.challenge":query.challenge})).into_response()
}

async fn strava_deliver(
    state: State<StateData>,
    RoutePath((application, token)): RoutePath<(String, String)>,
    event: Json<Value>,
) -> StatusCode {
    deliver(
        state,
        RoutePath((STRAVA.0.into(), application, token)),
        event,
    )
    .await
}

async fn deliver(
    State(state): State<StateData>,
    RoutePath((package, application, token)): RoutePath<(String, String, String)>,
    Json(event): Json<Value>,
) -> StatusCode {
    let Some(app) = state.apps.authenticate(&package, &application, &token) else {
        return StatusCode::NOT_FOUND;
    };
    if !event.is_object() {
        return StatusCode::UNPROCESSABLE_ENTITY;
    }
    match tokio::time::timeout(
        Duration::from_millis(1500),
        record(&state.pool, app, &event),
    )
    .await
    {
        Ok(Ok(())) => StatusCode::OK,
        Ok(Err(error)) => {
            tracing::warn!(%error, package, "callback could not be recorded");
            StatusCode::SERVICE_UNAVAILABLE
        }
        Err(_) => StatusCode::SERVICE_UNAVAILABLE,
    }
}

/// Both parts deduplicate, so the sender can repeat a half-finished delivery.
async fn record(pool: &PgPool, app: &App, event: &Value) -> wormation_db::Result<()> {
    let Some(subscription) = &app.subscription else {
        return Ok(());
    };
    if app.strava()
        && let Ok(native) = serde_json::from_value::<Delivery>(event.clone())
        && native.subscription_id.to_string() == *subscription
        && let Ok(application) = app.id.parse()
    {
        strava_ingress::deliver(pool, app.tenant, application, &native).await?;
    }
    callback_ingress::deliver(pool, app.route(), &app.value, subscription, event).await
}
