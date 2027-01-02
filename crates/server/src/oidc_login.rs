mod resolver;
use crate::{AppState, auth};
use anyhow::{Context, Result};
use axum::{
    Json,
    extract::{Query, State},
    http::{HeaderMap, header},
    response::{IntoResponse, Redirect, Response},
};
pub use resolver::{Effective, Resolver};
use serde::Deserialize;
use serde_json::{Value, json};
use wormation_auth::{new_token, token_hash};
use wormation_db::{Uuid, oidc, oidc_settings as settings};

const STATE_COOKIE: &str = "__Host-rustmation-oidc";
const TEST_COOKIE: &str = "__Host-rustmation-oidc-test";
const SETTINGS: &str = "/admin/settings/authentication";
const TEAM: &str = "/admin/settings/team";

pub async fn live(state: &AppState) -> Result<Option<Effective>> {
    let row = settings::read(&state.pool, &[]).await?;
    state
        .oidc
        .as_ref()
        .context("missing resolver")?
        .active(&state.pool, &row)
        .await
}
pub async fn info(State(state): State<AppState>) -> Json<Value> {
    let label = live(&state).await.ok().flatten().map(|e| e.config.label);
    let passwords: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM tenants WHERE local_login)")
            .fetch_one(&state.pool)
            .await
            .unwrap_or(false);
    let mut discovery = json!({"label":label,"password_login_available":passwords});
    if passwords && state.passkeys.is_some() {
        discovery["passkey_login_available"] = json!(true);
    }
    Json(discovery)
}
#[derive(Deserialize)]
pub struct Start {
    #[serde(default)]
    next: String,
}
#[derive(Deserialize)]
pub struct Callback {
    #[serde(default)]
    state: String,
    code: Option<String>,
}
pub fn return_path(next: &str) -> &str {
    if matches!(next, SETTINGS | TEAM)
        || (next.len() <= 4096
            && next.starts_with("/oauth/authorize?")
            && !next.contains(['\r', '\n', '#', '\\']))
    {
        next
    } else {
        "/flows"
    }
}
pub async fn begin(
    state: &AppState,
    e: &Effective,
    next: &str,
    test: Option<(Uuid, &[u8])>,
) -> Result<(String, header::HeaderValue)> {
    let provider = state
        .oidc
        .as_ref()
        .context("missing resolver")?
        .provider(&state.pool, e)
        .await?;
    let browser = new_token();
    let pending = provider.authorize();
    let ok = oidc::start(
        &state.pool,
        oidc::Request {
            state_hash: &token_hash(&pending.state),
            browser_hash: &token_hash(&browser),
            nonce: &pending.nonce,
            verifier: &pending.verifier,
            return_to: return_path(next),
            revision: &e.revision,
            test,
        },
    )
    .await?;
    anyhow::ensure!(ok, "stale draft");
    Ok((
        pending.url.to_string(),
        auth::cookie_value(
            if test.is_some() {
                TEST_COOKIE
            } else {
                STATE_COOKIE
            },
            &browser,
            600,
            true,
        ),
    ))
}
fn redirect(path: &str) -> Response {
    let mut response = Redirect::to(path).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response.headers_mut().insert(
        header::REFERRER_POLICY,
        header::HeaderValue::from_static("no-referrer"),
    );
    response
}
pub async fn start(State(state): State<AppState>, Query(input): Query<Start>) -> Response {
    if let Ok(Some(active)) = live(&state).await
        && let Ok((url, cookie)) = begin(&state, &active, &input.next, None).await
    {
        let mut response = redirect(&url);
        response.headers_mut().append(header::SET_COOKIE, cookie);
        return response;
    }
    redirect("/login?sso=failed")
}
pub async fn callback(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(input): Query<Callback>,
) -> Response {
    let hash = token_hash(&input.state);
    for cookie in [TEST_COOKIE, STATE_COOKIE] {
        let Some(browser) = auth::cookie(&headers, cookie) else {
            continue;
        };
        let Ok(Some(pending)) = oidc::consume(&state.pool, &hash, &token_hash(browser)).await
        else {
            continue;
        };
        let test = pending.test_session.is_some();
        let mut response = wormation_db::team::AccessChannel::AdminUi
            .scope(finish(&state, &headers, input.code, &hash, pending))
            .await
            .unwrap_or_else(|_| {
                redirect(if test {
                    "/admin/settings/authentication?sso=failed"
                } else {
                    "/login?sso=failed"
                })
            });
        response
            .headers_mut()
            .append(header::SET_COOKIE, auth::cookie_value(cookie, "", 0, true));
        return response;
    }
    redirect("/login?sso=failed")
}
async fn finish(
    state: &AppState,
    headers: &HeaderMap,
    code: Option<String>,
    state_hash: &[u8],
    pending: oidc::Pending,
) -> Result<Response> {
    let resolver = state.oidc.as_ref().context("missing resolver")?;
    if let (Some(actor), Some(session)) = (pending.test_actor, pending.test_session) {
        let browser = auth::cookie(headers, auth::SESSION_COOKIE).context("session required")?;
        anyhow::ensure!(token_hash(browser) == session, "wrong session");
        let row = settings::read(&state.pool, &session).await?;
        anyhow::ensure!(row.version.to_string() == pending.revision, "stale test");
        let e = Effective {
            config: row.draft.context("no draft")?.0,
            revision: pending.revision,
            deployment: false,
        };
        let mut success = false;
        let mut owner = None;
        let result = if let Some(code) = code {
            if let Ok(p) = resolver.provider(&state.pool, &e).await {
                match p.exchange(code, pending.verifier, pending.nonce).await {
                    Ok(id) => {
                        let (linked, conflict) = settings::preview(
                            &state.pool, p.tenant, &id.issuer, &id.subject, &id.email,
                        ).await?;
                        if conflict {
                            "Email already belongs to an unlinked account. Use a separate identity.".into()
                        } else {
                            success = true;
                            owner = linked;
                            let role = if linked.is_some() { "owner" } else { id.role.as_str() };
                            format!("Verified {} · {role}", id.email)
                        }
                    }
                    Err(_) => "Verification failed. Check the client, verified email and group membership.".into(),
                }
            } else {
                "Discovery failed. Check the issuer, network and server key.".into()
            }
        } else {
            "Sign-in canceled. Test again.".into()
        };
        let ok = settings::finish_test(
            &state.pool,
            settings::TestResult {
                session: &session,
                actor,
                version: row.version,
                state: state_hash,
                result: &result,
                owner,
                success,
            },
        )
        .await?;
        anyhow::ensure!(ok, "test superseded");
        return Ok(redirect(SETTINGS));
    }
    let active = live(state).await?.context("no active provider")?;
    anyhow::ensure!(active.revision == pending.revision, "changed provider");
    // Only a consumed, browser-bound request for the live revision can
    // identify a tenant. Never persist provider errors, codes or claims.
    let tenant = active.config.tenant;
    let reason = if code.is_none() {
        "canceled"
    } else {
        "sign_in_failed"
    };
    let login = async {
        let code = code.context("canceled")?;
        let p = resolver.provider(&state.pool, &active).await?;
        let id = p.exchange(code, pending.verifier, pending.nonce).await?;
        oidc::provision(
            &state.pool,
            tenant,
            oidc::Identity {
                issuer: &id.issuer,
                subject: &id.subject,
                email: &id.email,
                display_name: &id.display_name,
                role: id.role.as_str(),
            },
            &active.revision,
        )
        .await?
        .context("account conflict")
    }
    .await;
    let user = match login {
        Ok(user) => user,
        Err(error) => {
            if let Err(err) = wormation_db::team::audit(
                &state.pool,
                tenant,
                None,
                "auth.oidc_login_failed",
                None,
                &json!({ "reason": reason }),
            )
            .await
            {
                tracing::error!(%err, "could not audit failed OIDC sign-in");
            }
            return Err(error);
        }
    };
    let next = return_path(&pending.return_to);
    let select = !matches!(next, SETTINGS | TEAM)
        && wormation_db::team::memberships(&state.pool, user)
            .await?
            .len()
            > 1;
    let session =
        wormation_auth::open_session(&state.pool, user, (!select).then_some(tenant), true, false)
            .await?
            .context("session unavailable")?;
    sqlx::query(
        "UPDATE sessions SET oidc_tenant = $2, oidc_revision = $3,
         oidc_verified_at = CASE
         WHEN EXISTS(SELECT 1 FROM memberships
         WHERE tenant_id = $2 AND user_id = $4 AND role = 'owner') THEN now() END
         WHERE token_hash = $1 AND (tenant_id IS NULL OR tenant_id = $2) AND user_id = $4 AND NOT password_login",
    )
    .bind(token_hash(&session.token))
    .bind(tenant)
    .bind(&active.revision)
    .bind(user)
    .execute(&state.pool)
    .await?;
    let mut response = if select && next.starts_with("/oauth/authorize?") {
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("redirect", next)
            .finish();
        redirect(&format!("/select-tenant?{query}"))
    } else if select {
        redirect("/select-tenant")
    } else {
        redirect(next)
    };
    for cookie in auth::browser_cookies(&session) {
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
    Ok(response)
}
