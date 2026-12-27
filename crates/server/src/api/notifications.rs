use super::{parse_id, pb};
use crate::auth;
use tonic::{Request, Response, Status};
use wormation_db::{PgPool, Uuid, notifications::Member};
use wormation_notifications::{Channels, Error};

pub(super) fn member<T>(req: &Request<T>) -> Result<Member, Status> {
    let actor = Member {
        tenant: auth::tenant(req)?,
        user: auth::session_user(req)?,
    };
    // A cookie can change in another tab while a permission dialog is open.
    // The client may assert its context, but only the session grants access.
    if let Some(expected) = req.metadata().get("x-wormation-notification-context")
        && expected.as_bytes() != format!("{}:{}", actor.user, actor.tenant).as_bytes()
    {
        return Err(Status::failed_precondition(
            "Session changed. Reload this page.",
        ));
    }
    Ok(actor)
}

fn failure(error: Error) -> Status {
    match error {
        Error::Disabled => Status::failed_precondition("This notification channel is unavailable."),
        Error::Throttled => Status::resource_exhausted("Wait one minute before trying again."),
        Error::Subscription => {
            Status::invalid_argument("Check site permissions and enable push again.")
        }
        Error::Verification => Status::invalid_argument(
            "Invalid or expired code. Check the latest email or request a new code.",
        ),
        Error::Delivery => Status::unavailable(
            "Delivery failed. Check notification settings or contact your administrator.",
        ),
        Error::DeviceLimit => {
            Status::resource_exhausted("You have reached the limit of ten devices.")
        }
        Error::Database => Status::internal("Notification settings unavailable."),
    }
}

pub(super) async fn preferences(
    pool: &PgPool,
    channels: &Channels,
    req: Request<pb::GetNotificationPreferencesRequest>,
) -> Result<Response<pb::GetNotificationPreferencesResponse>, Status> {
    let id = &req.get_ref().device_id;
    let device = if id.is_empty() {
        Uuid::nil()
    } else {
        parse_id(id)?
    };
    let p = member(&req)?
        .preferences(pool, device)
        .await
        .map_err(|_| failure(Error::Database))?;
    Ok(Response::new(pb::GetNotificationPreferencesResponse {
        email_available: channels.email_available(),
        email_enabled: p.email,
        email_reminder: p.email_reminder,
        verification_pending: p.pending,
        push_public_key: channels.public_key(),
        push_enabled: p.push,
        push_reminder: p.push_reminder,
        email_failed: p.email_failed,
        push_failed: p.push_failed,
        device_in_use: p.device_in_use,
    }))
}

pub(super) async fn update(
    pool: &PgPool,
    channels: &Channels,
    req: Request<pb::UpdateNotificationPreferencesRequest>,
) -> Result<Response<pb::UpdateNotificationPreferencesResponse>, Status> {
    use pb::update_notification_preferences_request::Action;
    let actor = member(&req)?;
    let input = req.into_inner();
    let device = || {
        let id = parse_id(&input.device_id)?;
        if id.is_nil() {
            return Err(Status::invalid_argument("Invalid device."));
        }
        Ok(id)
    };
    let action = input
        .action
        .ok_or_else(|| Status::invalid_argument("Select a notification preference."))?;
    match action {
        Action::RequestCode(true) => channels.issue(pool, actor).await,
        Action::VerifyCode(code) => channels.verify(pool, actor, &code).await,
        Action::SubscribeJson(json) => channels.subscribe(pool, actor, device()?, &json).await,
        Action::TestPush(true) => channels.test(pool, actor, device()?).await,
        Action::DisableEmail(true) => actor.disable(pool, None).await.map_err(Error::from),
        Action::DisablePush(true) => actor
            .disable(pool, Some(device()?))
            .await
            .map_err(Error::from),
        Action::EmailReminder(enabled) | Action::PushReminder(enabled) => {
            let target = if matches!(action, Action::PushReminder(_)) {
                Some(device()?)
            } else {
                None
            };
            if !actor
                .reminder(pool, target, enabled)
                .await
                .map_err(|_| failure(Error::Database))?
            {
                return Err(Status::failed_precondition("Enable notifications first."));
            }
            Ok(())
        }
        _ => return Err(Status::invalid_argument("Invalid notification action.")),
    }
    .map_err(failure)?;
    Ok(Response::new(pb::UpdateNotificationPreferencesResponse {}))
}
