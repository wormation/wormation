use super::{Duration, Request, Status, SystemApi, auth, db_err, pb, timeout};
use sha2::{Digest, Sha256};
use wormation_assistant::color_scheme;
use wormation_db::Uuid;
use wormation_db::{DbError, appearance as db, assistant as jobs};

pub fn admin<T>(req: &Request<T>) -> Result<(), Status> {
    if !auth::installation_admin(auth::principal(req)?) {
        return Err(Status::permission_denied(
            "installation administrator required",
        ));
    }
    auth::session_user(req)?;
    Ok(())
}

pub fn id(s: &str) -> Result<Uuid, Status> {
    s.parse()
        .map_err(|_| Status::invalid_argument("invalid scheme ID"))
}

pub fn name(s: &str) -> Result<&str, Status> {
    if s.chars().any(char::is_control) || !(1..=60).contains(&s.trim().chars().count()) {
        return Err(Status::invalid_argument(
            "use 1–60 characters without control characters",
        ));
    }
    Ok(s.trim())
}

pub fn mode(value: i32) -> Result<db::ColorSchemeMode, Status> {
    match pb::ColorSchemeMode::try_from(value) {
        Ok(pb::ColorSchemeMode::Light) => Ok(db::ColorSchemeMode::Light),
        Ok(pb::ColorSchemeMode::Dark) => Ok(db::ColorSchemeMode::Dark),
        _ => Err(Status::invalid_argument("select light or dark")),
    }
}

pub fn required(
    value: Option<pb::CustomColorSchemeTokens>,
) -> Result<db::CustomSchemeTokens, Status> {
    value
        .map(tokens)
        .ok_or_else(|| Status::invalid_argument("colors required"))
}

pub fn error(e: DbError) -> Status {
    match e {
        DbError::SchemeMode | DbError::SchemeColor(_) => Status::invalid_argument(e.to_string()),
        DbError::SchemeName => Status::already_exists(e.to_string()),
        DbError::SchemeLimit => Status::resource_exhausted(e.to_string()),
        _ => db_err(e),
    }
}

pub fn scheme(row: db::CustomColorScheme) -> pb::CustomColorScheme {
    pb::CustomColorScheme {
        id: row.id.to_string(),
        name: row.name,
        mode: match row.mode {
            db::ColorSchemeMode::Light => pb::ColorSchemeMode::Light,
            db::ColorSchemeMode::Dark => pb::ColorSchemeMode::Dark,
        } as i32,
        tokens: Some(wire(row.tokens)),
        created_at: row.created_at.to_rfc3339(),
        updated_at: row.updated_at.to_rfc3339(),
    }
}

pub fn defaults(row: &db::Defaults) -> pb::AppearanceDefaults {
    pb::AppearanceDefaults {
        light_scheme: super::light_scheme(row.light_scheme).unwrap_or(pb::LightColorScheme::Default)
            as i32,
        dark_scheme: super::dark_scheme(row.dark_scheme).unwrap_or(pb::DarkColorScheme::Default)
            as i32,
        light_custom_scheme_id: row.light_custom_scheme_id.map(|x| x.to_string()),
        dark_custom_scheme_id: row.dark_custom_scheme_id.map(|x| x.to_string()),
        corner_radius_px: Some(row.corner_radius_px),
    }
}

pub async fn generate(
    api: &SystemApi,
    req: Request<pb::GenerateCustomColorSchemeRequest>,
) -> Result<pb::GenerateCustomColorSchemeResponse, Status> {
    admin(&req)?;
    let tenant = auth::tenant(&req)?;
    let user = auth::session_user(&req)?;
    let r = req.into_inner();
    let base = r
        .base_tokens
        .map(tokens)
        .map(db::CustomSchemeTokens::validate_and_normalize)
        .transpose()
        .map_err(error)?;
    let prompt = color_scheme::build_prompt(mode(r.mode)?, &r.prompt, base)
        .map_err(|_| Status::invalid_argument("describe the palette in 1–1000 characters"))?;
    let settings = jobs::settings(&api.pool, tenant).await.map_err(db_err)?;
    let credential = settings
        .enabled_credential()
        .filter(|_| api.credential_key_id.is_some())
        .ok_or_else(|| {
            Status::failed_precondition("the flow assistant is disabled for this tenant")
        })?;
    let hash = Sha256::digest(prompt.as_bytes());
    let job = match jobs::submit(
        &api.pool,
        jobs::Submit {
            tenant,
            user,
            flow: None,
            kind: jobs::JobKind::ColorScheme,
            credential,
            model: &settings.model,
            include_run_data: settings.include_run_data,
            draft_hash: &hash,
            prompt: &prompt,
            allow_patch: false,
        },
    )
    .await
    .map_err(db_err)?
    {
        jobs::Submission::Queued(id) => id,
        jobs::Submission::AtCapacity => return Err(Status::resource_exhausted("assistant busy")),
        jobs::Submission::SettingsChanged => {
            return Err(Status::failed_precondition("assistant settings changed"));
        }
    };
    let wait = async {
        loop {
            tokio::time::sleep(Duration::from_millis(450)).await;
            let status = jobs::status(&api.pool, tenant, user, job)
                .await
                .map_err(db_err)?
                .ok_or_else(|| Status::not_found("assistant job expired"))?;
            if status.kind != jobs::JobKind::ColorScheme || status.draft_hash != hash.as_slice() {
                return Err(Status::failed_precondition("stale assistant job"));
            }
            match status.status.as_str() {
                "failed" => {
                    // Only relay known worker messages, never arbitrary provider errors.
                    let message = status.error.as_deref().filter(|message| matches!(
                        *message,
                        "tenant reached its monthly AI token budget" | "tenant reached its monthly AI spending limit (USD)" | "assistant model request timed out"
                    )).unwrap_or("palette generation failed; check the assistant configuration or try another prompt");
                    return Err(Status::failed_precondition(message));
                }
                "succeeded" => return decode(status),
                _ => {}
            }
        }
    };
    timeout(Duration::from_secs(75), wait)
        .await
        .map_err(|_| Status::deadline_exceeded("palette generation timed out"))?
}

fn decode(status: jobs::Status) -> Result<pb::GenerateCustomColorSchemeResponse, Status> {
    let invalid = || Status::data_loss("invalid assistant palette");
    let result: color_scheme::ColorSchemeResult =
        serde_json::from_value(status.result.ok_or_else(invalid)?.0).map_err(|_| invalid())?;
    let palette = result.palette;
    Ok(pb::GenerateCustomColorSchemeResponse {
        suggested_name: palette.name,
        summary: palette.summary,
        tokens: Some(wire(
            palette
                .tokens
                .validate_and_normalize()
                .map_err(|_| invalid())?,
        )),
    })
}

pub fn tokens(t: pb::CustomColorSchemeTokens) -> db::CustomSchemeTokens {
    db::CustomSchemeTokens {
        background: t.background,
        foreground: t.foreground,
        card: t.card,
        muted: t.muted,
        muted_foreground: t.muted_foreground,
        border: t.border,
        control_border: t.control_border,
        primary: t.primary,
        primary_foreground: t.primary_foreground,
        secondary_accent: t.secondary_accent,
        destructive: t.destructive,
        success: t.success,
        info: t.info,
        warning: t.warning,
        literal: t.literal,
        primary_text: t.primary_text,
        ring: t.ring,
        secondary: t.secondary,
        secondary_foreground: t.secondary_foreground,
        app_header: t.app_header,
    }
}

fn wire(t: db::CustomSchemeTokens) -> pb::CustomColorSchemeTokens {
    pb::CustomColorSchemeTokens {
        background: t.background,
        foreground: t.foreground,
        card: t.card,
        muted: t.muted,
        muted_foreground: t.muted_foreground,
        border: t.border,
        control_border: t.control_border,
        primary: t.primary,
        primary_foreground: t.primary_foreground,
        secondary_accent: t.secondary_accent,
        destructive: t.destructive,
        success: t.success,
        info: t.info,
        warning: t.warning,
        literal: t.literal,
        primary_text: t.primary_text,
        ring: t.ring,
        secondary: t.secondary,
        secondary_foreground: t.secondary_foreground,
        app_header: t.app_header,
    }
}

#[cfg(test)]
mod tests {
    use super::super::SystemService;
    use super::*;
    use tonic::Code;
    use wormation_auth::{ApiToken, Principal, Role, Scope};

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn scheme_admin_boundary(pool: wormation_db::PgPool) {
        let api = SystemApi::new(
            pool.clone(),
            None,
            None,
            wormation_app::events::RunEvents::start(pool),
            Default::default(),
        );
        let mut user = Principal {
            user_id: Some(Uuid::new_v4()),
            tenant_id: wormation_db::DEFAULT_TENANT_ID,
            email: "admin@example.test".into(),
            display_name: "Admin".into(),
            api_token: None,
            role: Role::Owner,
            super_admin: false,
        };
        let owner = user.clone();
        user.super_admin = true;
        let mut delegated = user.clone();
        delegated.api_token = Some(ApiToken {
            id: Uuid::new_v4(),
            scopes: [Scope::Admin].into(),
        });
        for (actor, code) in [
            (None, Code::Unauthenticated),
            (Some(owner), Code::PermissionDenied),
            (Some(delegated), Code::PermissionDenied),
            (Some(user), Code::InvalidArgument),
        ] {
            macro_rules! rejects {
                ($rpc:ident) => {{
                    let mut request = Request::new(Default::default());
                    if let Some(ref actor) = actor {
                        request.extensions_mut().insert(actor.clone());
                    }
                    assert_eq!(api.$rpc(request).await.unwrap_err().code(), code);
                }};
            }
            rejects!(create_custom_color_scheme);
            rejects!(update_custom_color_scheme);
            rejects!(delete_custom_color_scheme);
            rejects!(generate_custom_color_scheme);
        }
    }
    #[test]
    fn invalid_inputs() {
        for value in ["  ", "a\nb", &"x".repeat(61)] {
            assert!(name(value).is_err());
        }
        for value in ["#fff", "red", "#123456; color:red"] {
            let result = tokens(pb::CustomColorSchemeTokens {
                background: value.into(),
                ..Default::default()
            })
            .validate_and_normalize();
            assert!(matches!(result, Err(DbError::SchemeColor("background"))));
        }
    }
}
