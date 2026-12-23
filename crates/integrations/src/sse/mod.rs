//! Server-Sent Events: the trigger node, its connection and the capture in the editor.
//! `streams` holds the connections of published triggers.
use std::{future::Future, sync::Arc, time::Duration};

use async_trait::async_trait;
use chrono::Utc;
use reqwest::{Method, Request, Url, header};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use wormation_credentials::Resolved;
use wormation_db::{
    Uuid,
    stream_triggers::{Event, Problem},
};
use wormation_nodes::{
    CredentialField, HTTP_CREDENTIALS, HttpOptions, Node, NodeContext, NodeDescriptor, NodeError,
    NodeResult, Registry, apply_http_credential, redact_http_json,
};
use wormation_triggers::event::{SSE, Source};
use zeroize::Zeroizing;

mod parser;
pub mod streams;
#[cfg(test)]
mod tests;

use parser::{Item, MAX_EVENT, Message, Parser};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) fn register(registry: &mut Registry) {
    registry.register(Arc::new(Trigger));
}

struct Trigger;

#[async_trait]
impl Node for Trigger {
    fn descriptor(&self) -> NodeDescriptor {
        NodeDescriptor {
            kind: SSE.into(),
            display_name: "SSE Trigger".into(),
            category: "Triggers".into(),
            description: "Start a run for each event of a Server-Sent Events stream.".into(),
            icon: "radio-tower".into(),
            inputs: Vec::new(),
            outputs: vec!["main".into()],
            dynamic_outputs: false,
            trigger: true,
            config_schema: json!({"fields":[
                {"name":"url","label":"Stream URL","type":"string","required":true,"placeholder":"https://example.com/events",
                 "description":"A worker keeps this connection open. After an interruption it continues with the next event only if the service sends event IDs and keeps past events. Otherwise, events sent in the meantime are lost."},
                {"name":"credential","label":"Credential","type":"credential"},
                {"name":"eventTypes","label":"Event types","type":"string","placeholder":"created, updated",
                 "description":"Optional, separated by commas. Events without a type have the type message."}
            ]}),
            credentials: &[CredentialField {
                field: "credential",
                types: HTTP_CREDENTIALS,
                required: false,
            }],
        }
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        Ok(NodeResult::main(ctx.take_main()))
    }
}

/// Why a connection could not be opened. `detail` is only for the worker's log.
#[derive(Debug)]
struct Failure {
    problem: Problem,
    status: Option<u16>,
    detail: String,
}

impl Failure {
    fn new(problem: Problem, detail: impl Into<String>) -> Self {
        Self {
            problem,
            status: None,
            detail: detail.into(),
        }
    }
}

enum Opened {
    Stream(Box<Stream>),
    /// 204: the server asks clients not to reconnect.
    Stop,
}

struct Stream {
    response: reqwest::Response,
    parser: Parser,
    credential: Option<(Resolved, Zeroizing<String>)>,
}

fn loopback(url: &Url) -> bool {
    url.host_str().is_some_and(|host| {
        host.eq_ignore_ascii_case("localhost")
            || host
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.to_canonical().is_loopback())
    })
}

async fn open(
    client: &reqwest::Client,
    network: &HttpOptions,
    url: &str,
    credential: Option<Resolved>,
    last_event_id: Option<&str>,
) -> Result<Opened, Failure> {
    let url = Url::parse(url).map_err(|_| Failure::new(Problem::Address, "invalid URL"))?;
    if !network.allows(&url) {
        return Err(Failure::new(Problem::Address, "blocked by network policy"));
    }
    let plaintext = url.scheme() != "https" && !loopback(&url);
    let mut request = Request::new(Method::GET, url);
    let headers = request.headers_mut();
    for (name, value) in [
        (header::ACCEPT, "text/event-stream"),
        (header::CACHE_CONTROL, "no-store"),
        // A compressing proxy could hold events back.
        (header::ACCEPT_ENCODING, "identity"),
    ] {
        headers.insert(name, header::HeaderValue::from_static(value));
    }
    if let Some(id) = last_event_id
        && let Ok(id) = header::HeaderValue::from_bytes(id.as_bytes())
    {
        headers.insert("last-event-id", id);
    }
    let credential = match credential {
        None => None,
        Some(_) if plaintext => {
            return Err(Failure::new(
                Problem::Credential,
                "credentials require https://, except for a loopback server",
            ));
        }
        Some(credential) => {
            let encoded = apply_http_credential(&mut request, &credential)
                .map_err(|error| Failure::new(Problem::Credential, error))?;
            Some((credential, encoded))
        }
    };
    let redact = |text: String| match &credential {
        Some((credential, encoded)) => credential
            .secrets
            .redactor(&[encoded.as_str()])
            .redact(&text),
        None => text,
    };
    let response = tokio::time::timeout(CONNECT_TIMEOUT, client.execute(request))
        .await
        .map_err(|_| Failure::new(Problem::Network, "the server did not answer in time"))?
        .map_err(|error| {
            Failure::new(
                Problem::Network,
                redact(format!("{:?}", error.without_url())),
            )
        })?;
    let status = response.status();
    let refused = |problem, detail: &str| {
        Err(Failure {
            problem,
            status: Some(status.as_u16()),
            detail: format!("{detail} ({status})"),
        })
    };
    match status.as_u16() {
        204 => return Ok(Opened::Stop),
        401 | 403 => return refused(Problem::Credential, "the server refused the sign-in"),
        300..=399 => return refused(Problem::Response, "redirects are not followed"),
        200 => {}
        _ => return refused(Problem::Response, "unexpected status"),
    }
    let stream = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("text/event-stream"));
    if !stream {
        return refused(Problem::Response, "the response is not an event stream");
    }
    Ok(Opened::Stream(Box::new(Stream {
        response,
        parser: Parser::default(),
        credential,
    })))
}

impl Stream {
    /// The next events, or `None` at the end of the connection.
    async fn next(&mut self) -> Result<Option<Vec<Item>>, String> {
        match self.response.chunk().await {
            Ok(Some(chunk)) => Ok(Some(self.parser.push(&chunk))),
            Ok(None) => Ok(None),
            Err(error) => Err(error.without_url().to_string()),
        }
    }

    /// The run input, or `None` if it exceeds the limit.
    fn event(&self, message: Message) -> Option<Event> {
        let key = message
            .id
            .as_ref()
            .map(|id| Sha256::digest(id.as_bytes()).into());
        let data = super::amqp::payload(message.data.as_bytes())
            .unwrap_or_else(|| super::amqp::clean(&message.data).into());
        let mut input = json!({
            "id": message.id, "event": super::amqp::clean(&message.event), "data": data,
            "receivedAt": Utc::now(),
        });
        if let Some((credential, encoded)) = &self.credential {
            input = redact_http_json(&credential.secrets.redactor(&[encoded.as_str()]), input);
        }
        serde_json::to_vec(&input)
            .is_ok_and(|json| json.len() <= MAX_EVENT)
            .then_some(Event { key, input })
    }
}

fn wanted(types: &[String], message: &Message) -> bool {
    types.is_empty() || types.contains(&message.event)
}

async fn resolve_credential<F>(
    resolve: &impl Fn(Uuid, Uuid) -> F,
    tenant: Uuid,
    id: Option<Uuid>,
) -> Result<Option<Resolved>, Failure>
where
    F: Future<Output = Result<Resolved, String>>,
{
    let Some(id) = id else {
        return Ok(None);
    };
    let credential = resolve(tenant, id)
        .await
        .map_err(|error| Failure::new(Problem::Credential, error))?;
    if !HTTP_CREDENTIALS.contains(&credential.kind.as_str()) {
        return Err(Failure::new(Problem::Credential, "incompatible credential"));
    }
    Ok(Some(credential))
}

/// Takes one event over a connection of its own. The caller limits the time.
pub(super) async fn sample<F>(
    source: &Source,
    tenant: Uuid,
    resolve: &impl Fn(Uuid, Uuid) -> F,
    network: &HttpOptions,
) -> Result<Option<Value>, String>
where
    F: Future<Output = Result<Resolved, String>>,
{
    let Source::Sse {
        url,
        credential,
        event_types,
    } = source
    else {
        return Err("not an event stream".into());
    };
    let failed = |failure: Failure| failure.detail;
    let credential = resolve_credential(resolve, tenant, *credential)
        .await
        .map_err(failed)?;
    let client = network.streaming_client();
    let Opened::Stream(mut stream) = open(&client, network, url, credential, None)
        .await
        .map_err(failed)?
    else {
        return Ok(None);
    };
    while let Some(items) = stream.next().await? {
        for item in items {
            if let Item::Message(message) = item
                && wanted(event_types, &message)
                && let Some(event) = stream.event(message)
            {
                return Ok(Some(event.input));
            }
        }
    }
    Ok(None)
}
