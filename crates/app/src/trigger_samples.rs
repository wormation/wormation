use chrono::Utc;
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use wormation_credentials::Address;
use wormation_db::{
    PgPool, Uuid, credentials,
    retention::FlowSettings,
    trigger_samples::{self as store, Acquisition, Outcome, Sample, Selection},
    triggers::callback_ingress,
};
use wormation_engine::{FlowDefinition, Node};
use wormation_triggers::{
    Webhook,
    callback::Declaration,
    event::{self, Poll, Source, Stream},
    sample::{self, Capture},
};

use crate::{Error, Result, flows};

#[derive(Clone, Copy)]
pub struct Caller {
    pub tenant: Uuid,
    pub actor: Uuid,
    pub can_test: bool,
    pub can_use_credentials: bool,
    pub can_read_runs: bool,
}

impl Caller {
    fn test(self) -> Result<()> {
        if !self.can_test {
            return Err(Error::Permission(
                "trigger samples require flows:write and runs:execute",
            ));
        }
        Ok(())
    }

    fn read_runs(self) -> Result<()> {
        if !self.can_read_runs {
            return Err(Error::Permission(
                "retained trigger samples require runs:read",
            ));
        }
        Ok(())
    }

    async fn credential(self, pool: &PgPool, id: Uuid, kinds: &[&str]) -> Result<()> {
        if !self.can_use_credentials {
            return Err(Error::Permission("this sample requires credential access"));
        }
        let current = credentials::get(
            pool,
            Address {
                tenant: self.tenant,
                credential: id,
            },
        )
        .await?;
        if !current.is_some_and(|credential| kinds.contains(&credential.kind.as_str())) {
            return Err(Error::Invalid(
                "select an available credential for this trigger".into(),
            ));
        }
        Ok(())
    }
}

pub struct Draft<'a> {
    pub flow: Uuid,
    pub definition: &'a FlowDefinition,
    pub trigger: &'a str,
    pub settings: Option<&'a FlowSettings>,
}

pub enum Action {
    Generate,
    Example(Value),
    Capture,
    Retained(Uuid),
}

#[derive(Serialize)]
pub struct Prepared {
    pub sample: Sample,
    pub webhook_path: Option<String>,
}

struct Binding<'a> {
    node: &'a Node,
    draft_key: [u8; 32],
    settings: FlowSettings,
    /// Set for a trigger of an installed plugin.
    callback: Option<Declaration>,
}

async fn binding<'a>(pool: &PgPool, tenant: Uuid, draft: &Draft<'a>) -> Result<Binding<'a>> {
    let flow = flows::get(pool, tenant, draft.flow).await?;
    if flow.archived_at.is_some() {
        return Err(Error::Conflict("restore the archived flow before sampling"));
    }
    let node = draft
        .definition
        .node(draft.trigger)
        .filter(|node| !node.disabled)
        .ok_or(Error::NotFound("enabled draft trigger"))?;
    let callback = callback_ingress::declaration(pool, tenant, &node.kind).await?;
    if callback.is_none() && sample::contract(&node.kind).is_none() {
        return Err(Error::NotFound("enabled draft trigger"));
    }
    if draft.definition.edges.iter().any(|edge| edge.to == node.id) {
        return Err(Error::Invalid(
            "a trigger must be a root node in the draft".into(),
        ));
    }
    let mut settings = draft
        .settings
        .cloned()
        .unwrap_or_else(|| flow.settings.0.clone());
    if let Some(zone) = settings.timezone.or(flow.settings.timezone) {
        settings.timezone = Some(wormation_db::retention::FlowTimezone::Fixed(
            zone.resolve(pool, tenant).await?,
        ));
    }
    let draft_key = Sha256::digest(
        serde_json::to_vec(&json!({
            "flow":draft.flow,"trigger":node.id,"kind":node.kind,"config":node.config,
            "behaviorVersion":node.behavior_version,
            "environment":settings.environment, "timezone":settings.timezone,
        }))
        .expect("draft key inputs serialize"),
    );
    Ok(Binding {
        node,
        draft_key: draft_key.into(),
        settings,
        callback,
    })
}

pub async fn prepare(
    pool: &PgPool,
    caller: Caller,
    draft: Draft<'_>,
    action: Action,
) -> Result<Prepared> {
    caller.test()?;
    let Binding {
        node,
        draft_key,
        settings,
        callback,
    } = binding(pool, caller.tenant, &draft).await?;
    let selection = Selection {
        tenant: caller.tenant,
        actor: caller.actor,
        flow: draft.flow,
        node: &node.id,
        draft_key: &draft_key,
    };
    let mut webhook_path = None;
    let action = match action {
        Action::Generate => Action::Example(match &callback {
            Some(declaration) => declaration.sample(),
            None => sample::example_in_zone(
                &node.kind,
                &node.config,
                Utc::now(),
                settings.run_timezone()?,
            )
            .map_err(Error::Invalid)?,
        }),
        action => action,
    };
    let created = match action {
        Action::Example(input) => {
            let outcome = Outcome::from_input(input);
            if let Outcome::Ready(value) = &outcome {
                match &callback {
                    Some(declaration) => sample::check_fields(&declaration.contract(), value),
                    None => sample::validate_example(&node.kind, &node.config, value),
                }
                .map_err(Error::Invalid)?;
            }
            store::create(pool, selection, Acquisition::Example(outcome)).await?
        }
        Action::Retained(run) => {
            caller.read_runs()?;
            let trigger = match node.kind.as_str() {
                wormation_triggers::github::KIND => "github_issues",
                wormation_triggers::strava::KIND => "strava_activity",
                _ if callback.is_some() => wormation_triggers::callback::REGISTRATION,
                _ => {
                    return Err(Error::Invalid(
                        "this trigger does not use retained events as samples".into(),
                    ));
                }
            };
            let retained = store::retained(pool, caller.tenant, draft.flow, &node.id, run, trigger)
                .await?
                .ok_or(Error::NotFound("retained trigger event"))?;
            let outcome = if retained.oversized {
                Outcome::Oversized
            } else {
                retained
                    .input
                    .map_or(Outcome::Unavailable, |input| Outcome::from_input(input.0))
            };
            store::create(
                pool,
                selection,
                Acquisition::Retained {
                    run,
                    outcome,
                    original: retained.original_input,
                },
            )
            .await?
        }
        Action::Capture => {
            match sample::contract(&node.kind).and_then(|contract| contract.capture) {
                Some(Capture::Webhook) => {
                    if node.config["auth"] == "credential" && !caller.can_use_credentials {
                        return Err(Error::Permission(
                            "authenticated Webhook capture requires credential access",
                        ));
                    }
                    let config = Webhook::parse(&node.config)
                        .map_err(|error| Error::Invalid(error.to_string()))?;
                    if config.auth == wormation_triggers::AuthMode::Credential {
                        let id = Uuid::parse_str(&config.credential).map_err(|_| {
                            Error::Invalid("select an available Webhook credential".into())
                        })?;
                        caller
                            .credential(pool, id, wormation_triggers::WEBHOOK_CREDENTIAL_TYPES)
                            .await?;
                    }
                    let slug = wormation_db::triggers::tenant_slug(pool, caller.tenant)
                        .await?
                        .ok_or(Error::NotFound("tenant"))?;
                    let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
                    let token_hash = Sha256::digest(token.as_bytes());
                    webhook_path = Some(format!("/webhook-test/{slug}/{token}/{}", config.path));
                    store::create(
                        pool,
                        selection,
                        Acquisition::Webhook {
                            config: &config,
                            token_hash: token_hash.as_ref(),
                        },
                    )
                    .await?
                }
                Some(Capture::Source) => {
                    let source = if node.kind == event::SSE {
                        Stream::parse(&node.kind, &node.config).map(|stream| stream.source)
                    } else {
                        Poll::parse(&node.kind, &node.config).map(|poll| poll.source)
                    }
                    .map_err(|error| Error::Invalid(error.to_string()))?;
                    match &source {
                        Source::Imap { credential, .. } => {
                            caller.credential(pool, *credential, &["imap"]).await?
                        }
                        Source::Kafka { credential, .. } => {
                            caller.credential(pool, *credential, &["kafka"]).await?
                        }
                        Source::Sse {
                            credential: Some(credential),
                            ..
                        } => {
                            caller
                                .credential(pool, *credential, wormation_nodes::HTTP_CREDENTIALS)
                                .await?
                        }
                        Source::Rabbitmq { credential, .. } => {
                            caller.credential(pool, *credential, &["amqp"]).await?
                        }
                        Source::Mqtt { credential, topic } => {
                            if topic.starts_with("$share/") || topic.starts_with("$queue/") {
                                return Err(Error::Invalid(
                                    "capture requires a non-shared MQTT topic".into(),
                                ));
                            }
                            caller.credential(pool, *credential, &["mqtt"]).await?;
                        }
                        _ => {}
                    }
                    store::create(pool, selection, Acquisition::Read(&source)).await?
                }
                _ => {
                    return Err(Error::Invalid(
                        "this trigger has no live capture action".into(),
                    ));
                }
            }
        }
        Action::Generate => unreachable!("generation is normalized to an example"),
    }
    .ok_or(Error::Conflict(
        "a capture is already waiting for this trigger",
    ))?;
    Ok(Prepared {
        sample: created,
        webhook_path,
    })
}

pub async fn get(pool: &PgPool, caller: Caller, id: Uuid) -> Result<Sample> {
    caller.test()?;
    let sample = store::get(pool, caller.tenant, caller.actor, id)
        .await?
        .ok_or(Error::NotFound("trigger sample"))?;
    if sample.source == "retained" {
        caller.read_runs()?;
    }
    Ok(sample)
}

pub async fn cancel(pool: &PgPool, caller: Caller, id: Uuid) -> Result<()> {
    caller.test()?;
    store::cancel(pool, caller.tenant, caller.actor, id).await?;
    Ok(())
}

pub struct Loaded {
    pub input: Value,
    /// Use the same settings snapshot for enqueueing, including when a client
    /// omitted settings and a concurrent save changes the flow environment.
    pub settings: FlowSettings,
}

pub async fn load(
    pool: &PgPool,
    caller: Caller,
    draft: Draft<'_>,
    target: &str,
    id: Uuid,
) -> Result<Loaded> {
    let sample = get(pool, caller, id).await?;
    let Binding {
        node,
        draft_key,
        settings,
        ..
    } = binding(pool, caller.tenant, &draft).await?;
    if sample.draft_key != draft_key {
        return Err(Error::Conflict(
            "the trigger, time zone or environment changed; select a new sample",
        ));
    }
    if draft.trigger == target
        || !draft
            .definition
            .run_scope(target, true)
            .contains(draft.trigger)
    {
        return Err(Error::Invalid(
            "select a downstream target reachable from the sample trigger".into(),
        ));
    }
    if !node.pin_data.is_empty() {
        return Err(Error::Conflict(
            "unpin the trigger before loading the sample",
        ));
    }
    if !sample.original_input {
        return Err(Error::Conflict(
            "only recorded trigger output is retained; original input cannot be loaded",
        ));
    }
    if sample.status != "ready" {
        return Err(Error::Conflict(
            "this trigger sample is not ready or has expired",
        ));
    }
    let input = sample
        .input
        .ok_or(Error::NotFound("trigger sample input"))?
        .0;
    Ok(Loaded { input, settings })
}

pub async fn load_package_items(
    pool: &PgPool,
    caller: Caller,
    draft: Draft<'_>,
    target: &str,
    id: Uuid,
    environment: &str,
) -> Result<Vec<Value>> {
    let settings = FlowSettings {
        environment: Some(environment.to_owned()),
        timezone: draft.settings.and_then(|s| s.timezone),
        ..Default::default()
    };
    let loaded = load(
        pool,
        caller,
        Draft {
            settings: Some(&settings),
            ..draft
        },
        target,
        id,
    )
    .await?;
    wormation_triggers::input::Input::Json
        .items(&loaded.input, sample::MAX_BYTES)
        .map_err(Error::Invalid)
}
