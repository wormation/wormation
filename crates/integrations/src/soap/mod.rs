//! SOAP 1.1 and 1.2 over HTTP. Built in, because WS-Security puts the password into the message,
//! and plugins can neither read a credential nor use two of them for one request.
use std::{sync::Arc, time::Duration};

use async_trait::async_trait;
use reqwest::{Method, Request, Url, header};
use serde_json::{Map, Value, json};
use wormation_credentials::Resolved;
use wormation_expr::{Scope, render_string};
use wormation_nodes::{
    CredentialField, HTTP_CREDENTIALS, HttpOptions, JsonTemplate, MAIN, Node, NodeContext,
    NodeDescriptor, NodeError, NodeResult, PortItems, Registry, apply_http_credential,
    redact_http_json,
};
use zeroize::Zeroizing;

mod envelope;
#[cfg(test)]
mod tests;

use envelope::{Fragment, Version};

const KIND: &str = "integration.soap";
const MAX_REQUEST: usize = 1024 * 1024;
const MAX_RESPONSE: usize = 8 * 1024 * 1024;
const MAX_OUTPUT: usize = 8 * 1024 * 1024;
const MAX_FAULT: usize = 2 * 1024;

pub(super) fn register(registry: &mut Registry, network: &HttpOptions) {
    registry.register(Arc::new(Soap(network.clone())));
}

struct Soap(HttpOptions);

enum Body<'a> {
    Xml(&'a str),
    Values(JsonTemplate),
}

struct Config<'a> {
    endpoint: &'a str,
    version: Version,
    action: &'a str,
    header: &'a str,
    body: Body<'a>,
    timeout: Duration,
    raw: bool,
}

struct Credentials {
    http: Option<Resolved>,
    security: Option<Resolved>,
}

impl<'a> Config<'a> {
    fn new(config: &'a Value) -> Result<Self, String> {
        let text = |key: &str| match &config[key] {
            Value::Null => Ok(""),
            Value::String(text) => Ok(text.as_str()),
            _ => Err(format!("`{key}` must be text")),
        };
        let endpoint = text("endpoint")?;
        if endpoint.trim().is_empty() {
            return Err("enter an endpoint URL".into());
        }
        let version = match text("version")? {
            "" | "1.1" => Version::V11,
            "1.2" => Version::V12,
            _ => return Err("choose SOAP version 1.1 or 1.2".into()),
        };
        let body = match text("bodyFormat")? {
            "" | "xml" => Body::Xml(text("body")?),
            "values" => Body::Values(JsonTemplate::new("body", config.get("body"), MAX_REQUEST)?),
            _ => return Err("choose XML or Values as body format".into()),
        };
        let seconds = match &config["timeoutSeconds"] {
            Value::Null => 30,
            value => value
                .as_u64()
                .or_else(|| {
                    value
                        .as_f64()
                        .filter(|n| n.fract() == 0.0)
                        .map(|n| n as u64)
                })
                .filter(|seconds| (1..=300).contains(seconds))
                .ok_or("the timeout must be between 1 and 300 seconds")?,
        };
        let raw = match &config["useRawData"] {
            Value::Null => false,
            value => value.as_bool().ok_or("raw data must be true or false")?,
        };
        Ok(Self {
            endpoint,
            version,
            action: text("action")?,
            header: text("header")?,
            body,
            timeout: Duration::from_secs(seconds),
            raw,
        })
    }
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

fn describe(error: &reqwest::Error) -> String {
    let mut text = error.to_string();
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}

fn clip(text: &str, limit: usize) -> &str {
    &text[..text.floor_char_boundary(limit)]
}

impl Soap {
    fn request(
        &self,
        config: &Config<'_>,
        credentials: &Credentials,
        scope: &Scope<'_>,
    ) -> Result<(Request, Zeroizing<String>), String> {
        let render = |label: &str, template: &str| {
            render_string(template, scope)
                .map_err(|error| format!("could not map {label}: {error}"))
        };
        let url = Url::parse(render("the endpoint", config.endpoint)?.trim())
            .map_err(|_| "the endpoint is not a valid URL")?;
        if !matches!(url.scheme(), "http" | "https") || !url.has_host() {
            return Err("the endpoint must be an http:// or https:// URL".into());
        }
        if !self.0.allows(&url) {
            return Err("endpoint blocked by network policy".into());
        }
        let action = render("the action", config.action)?;
        let action = action.trim();
        if action.contains(['"', '\\']) || action.chars().any(char::is_control) {
            return Err("the action must not contain quotes, backslashes or line breaks".into());
        }
        let mut request = Request::new(Method::POST, url.clone());

        let token = match &credentials.security {
            None => None,
            Some(security) => {
                if url.scheme() != "https" && !loopback(&url) {
                    return Err(
                        "WS-Security needs https://, because it sends the password as text".into(),
                    );
                }
                // Applies the credential's origin check. The header itself is not sent.
                apply_http_credential(&mut Request::new(Method::POST, url), security)
                    .map_err(|error| format!("WS-Security credential: {error}"))?;
                Some((
                    super::field(security, "username")?,
                    security
                        .secrets
                        .get("password")
                        .ok_or("WS-Security credential is missing `password`")?,
                ))
            }
        };
        let header = render("the header", config.header)?;
        let body = match &config.body {
            Body::Xml(template) => Fragment::xml(config.version, &render("the body", template)?),
            Body::Values(template) => Fragment::values(config.version, template.render(scope)?),
        }?;
        let envelope = envelope::write(config.version, &header, token, body)?;
        if envelope.len() > MAX_REQUEST {
            return Err("the request exceeds 1 MiB".into());
        }

        let headers = request.headers_mut();
        let content_type = match config.version {
            Version::V11 => {
                let action = header::HeaderValue::from_str(&format!("\"{action}\""))
                    .map_err(|_| "the action is not valid in an HTTP header")?;
                headers.insert("soapaction", action);
                "text/xml; charset=utf-8".to_owned()
            }
            Version::V12 if action.is_empty() => "application/soap+xml; charset=utf-8".into(),
            Version::V12 => format!("application/soap+xml; charset=utf-8; action=\"{action}\""),
        };
        headers.insert(
            header::CONTENT_TYPE,
            content_type
                .parse()
                .map_err(|_| "the action is not valid in an HTTP header")?,
        );
        headers.insert(
            header::ACCEPT,
            header::HeaderValue::from_static("text/xml, application/soap+xml, application/xml"),
        );
        let encoded = match &credentials.http {
            Some(credential) => apply_http_credential(&mut request, credential)?,
            None => Zeroizing::new(String::new()),
        };
        *request.body_mut() = Some(envelope.into());
        Ok((request, encoded))
    }

    async fn call(
        &self,
        client: &reqwest::Client,
        config: &Config<'_>,
        credentials: &Credentials,
        scope: &Scope<'_>,
    ) -> Result<Value, String> {
        let (request, encoded) = self.request(config, credentials, scope)?;
        // The server may repeat the password as it was written in the message.
        let password = credentials
            .security
            .as_ref()
            .and_then(|credential| credential.secrets.get("password"))
            .map_or_else(|| Ok(Zeroizing::default()), envelope::escape)?;
        let redactors: Vec<_> = [&credentials.http, &credentials.security]
            .into_iter()
            .flatten()
            .map(|credential| {
                credential
                    .secrets
                    .redactor(&[encoded.as_str(), password.as_str()])
            })
            .collect();
        let result = tokio::time::timeout(config.timeout, send(client, config, request))
            .await
            .unwrap_or_else(|_| Err("the SOAP request timed out; it may have taken effect".into()));
        match result {
            Ok(row) => Ok(redactors
                .iter()
                .fold(row, |row, redactor| redact_http_json(redactor, row))),
            // Redact first: cutting a secret in half would hide it from the redactor.
            Err(error) => {
                let error = redactors
                    .iter()
                    .fold(error, |error, redactor| redactor.redact(&error));
                Err(clip(&error, MAX_FAULT).to_owned())
            }
        }
    }
}

async fn send(
    client: &reqwest::Client,
    config: &Config<'_>,
    request: Request,
) -> Result<Value, String> {
    let failed = |error: reqwest::Error| {
        let unsent = error.is_connect() || error.is_builder();
        let error = describe(&error.without_url());
        if unsent {
            format!("the SOAP request failed: {error}")
        } else {
            format!("the SOAP request failed and may have taken effect: {error}")
        }
    };
    let mut response = client.execute(request).await.map_err(failed)?;
    let status = response.status();
    if status.is_redirection() {
        return Err(format!(
            "the server answered with a redirect ({status}), which is not followed"
        ));
    }
    let mut headers = Map::new();
    for name in response.headers().keys() {
        let values: Vec<_> = response
            .headers()
            .get_all(name)
            .iter()
            .map(|value| String::from_utf8_lossy(value.as_bytes()))
            .collect();
        headers.insert(name.to_string(), json!(values.join(", ")));
    }
    let content_type = headers.get("content-type").and_then(Value::as_str);
    if content_type.is_some_and(|value| value.to_ascii_lowercase().starts_with("multipart/")) {
        return Err("the response has attachments (MTOM), which are not supported".into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(failed)? {
        if bytes.len() + chunk.len() > MAX_RESPONSE {
            return Err("the response exceeds 8 MiB; the request may have taken effect".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    let reply = match std::str::from_utf8(&bytes) {
        Ok(text) if text.trim().is_empty() => Ok(envelope::Reply::default()),
        Ok(text) => envelope::read(text.trim_start_matches('\u{feff}').trim_start()),
        Err(_) => Err("it is not UTF-8".into()),
    };
    let reply = match reply {
        Ok(reply) => reply,
        Err(_) if !status.is_success() => {
            let text = String::from_utf8_lossy(&bytes);
            return Err(format!(
                "the server answered with {status} and no SOAP message: {}",
                text.trim()
            ));
        }
        Err(error) => {
            return Err(format!(
                "the server answered with {status}, but the response is not a SOAP message: {error}"
            ));
        }
    };
    if let Some(fault) = reply.fault {
        return Err(format!("SOAP fault {fault}"));
    }
    if !status.is_success() {
        return Err(format!(
            "the server answered with {status} and no SOAP fault"
        ));
    }
    Ok(if config.raw {
        json!({"status": status.as_u16(), "headers": headers, "body": reply.body, "header": reply.header})
    } else {
        reply.body
    })
}

#[async_trait]
impl Node for Soap {
    fn descriptor(&self) -> NodeDescriptor {
        NodeDescriptor {
            kind: KIND.into(),
            display_name: "SOAP Request".into(),
            category: "Integrations".into(),
            description: "Call a SOAP 1.1 or 1.2 service and return its response as data.".into(),
            icon: "message-square-code".into(),
            inputs: vec![MAIN.into()],
            outputs: vec![MAIN.into()],
            dynamic_outputs: false,
            trigger: false,
            config_schema: json!({"fields":[
                {"name":"endpoint","label":"Endpoint URL","type":"string","required":true,"expression":true,"placeholder":"https://erp.example.com/services/Orders"},
                {"name":"credential","label":"Credential","type":"credential",
                 "description":"For services that expect an HTTP sign-in."},
                {"name":"version","label":"SOAP version","type":"select","default":"1.1","runtimeExpression":false,
                 "options":[{"value":"1.1","label":"1.1"},{"value":"1.2","label":"1.2"}]},
                {"name":"action","label":"Action","type":"string","expression":true,"placeholder":"urn:orders/GetOrder",
                 "description":"The soapAction of the operation in the service's WSDL."},
                {"name":"bodyFormat","label":"Body format","type":"select","default":"xml","runtimeExpression":false,
                 "options":[{"value":"xml","label":"XML"},{"value":"values","label":"Values (JSON)"}]},
                {"name":"body","label":"Body","type":"code","expression":true,
                 "placeholder":"<o:GetOrder xmlns:o=\"urn:orders\">\n  <o:id>{{ escapeHtml($json.id) }}</o:id>\n</o:GetOrder>",
                 "description":"Only the content of soap:Body. In XML, wrap values in escapeHtml()."},
                {"name":"header","label":"Header (XML)","type":"code","expression":true,
                 "description":"Optional content of soap:Header."},
                {"name":"securityCredential","label":"WS-Security credential","type":"credential",
                 "description":"Sends an HTTP Basic credential's username and password as a UsernameToken in the message."},
                {"name":"timeoutSeconds","label":"Timeout (seconds)","type":"number","default":30},
                {"name":"useRawData","label":"Raw data (full response)","type":"boolean","default":false}
            ]}),
            credentials: &[
                CredentialField {
                    field: "credential",
                    types: HTTP_CREDENTIALS,
                    required: false,
                },
                CredentialField {
                    field: "securityCredential",
                    types: &["httpBasic"],
                    required: false,
                },
            ],
        }
    }

    fn check_config(&self, config: &Value) -> Result<(), String> {
        Config::new(config).map(|_| ())
    }

    // The operation may already have acted. Only the author's retry setting repeats it.
    fn repeats_after_worker_loss(&self) -> bool {
        false
    }

    async fn execute(&self, mut ctx: NodeContext<'_>) -> Result<NodeResult, NodeError> {
        let config = Config::new(ctx.config).map_err(NodeError::Config)?;
        let selected = |field: &str| ctx.config[field].as_str().is_some_and(|id| !id.is_empty());
        let mut credentials = Credentials {
            http: None,
            security: None,
        };
        if selected("credential") {
            credentials.http =
                Some(super::credential_of(&ctx, "credential", HTTP_CREDENTIALS).await?);
        }
        if selected("securityCredential") {
            credentials.security =
                Some(super::credential_of(&ctx, "securityCredential", &["httpBasic"]).await?);
        }
        let items = ctx.take_main();
        let client = self.0.authenticated_client();
        let mut output = Vec::new();
        let mut errors = Vec::new();
        let mut sources = ctx.output_sources();
        let mut remaining = MAX_OUTPUT;
        for (index, item) in items.iter().enumerate() {
            let scope = ctx.scope();
            let scope = scope.item(item, &items, index);
            let result = self
                .call(&client, &config, &credentials, &scope)
                .await
                .and_then(|row| {
                    let bytes = serde_json::to_vec(&row).map_or(usize::MAX, |json| json.len());
                    remaining = remaining.checked_sub(bytes).ok_or(
                        "responses of this execution exceed 8 MiB; the request may have taken effect",
                    )?;
                    Ok(row)
                });
            match result {
                Ok(row) => {
                    sources.record(MAIN, (0, index), None);
                    output.push(row);
                }
                Err(error) => ctx.item_error(&mut errors, index, item, error)?,
            }
        }
        ctx.record_sources(sources);
        Ok(NodeResult::with_errors(
            PortItems::from([(MAIN.into(), output)]),
            errors,
        ))
    }
}
