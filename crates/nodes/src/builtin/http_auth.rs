use base64::{Engine as _, engine::general_purpose::STANDARD};
use reqwest::{Request, Url, header};
use serde_json::Value;
use wormation_credentials::{Redactor, Resolved, oauth};
use zeroize::Zeroizing;

pub const HTTP_CREDENTIALS: &[&str] = &[
    "httpBearer",
    "httpBasic",
    "httpHeader",
    "httpQueryKey",
    oauth::CLIENT_CREDENTIALS,
    oauth::AUTHORIZATION_CODE,
];

pub const fn forge_types(kind: &'static str) -> [&'static str; HTTP_CREDENTIALS.len() + 1] {
    let mut types = [kind; HTTP_CREDENTIALS.len() + 1];
    let mut i = 0;
    while i < HTTP_CREDENTIALS.len() {
        types[i + 1] = HTTP_CREDENTIALS[i];
        i += 1;
    }
    types
}

/// Sign plugin requests here, after all destination checks. The returned text
/// lists encoded secret forms for redaction, one per line.
pub fn apply(request: &mut Request, credential: &Resolved) -> Result<Zeroizing<String>, String> {
    if !wormation_credentials::plugin::permits_request(credential, request) {
        return Err("request outside approved OAuth routes".into());
    }
    if let Some(provider) = wormation_credentials::forge::Provider::from_kind(&credential.kind) {
        let root = provider
            .api_root(credential)
            .ok_or("invalid API credential URL")?;
        if !request.url().as_str().starts_with(&root)
            || request.headers().contains_key(header::HOST)
            || request.headers().contains_key(header::PROXY_AUTHORIZATION)
        {
            return Err("use the API base URL configured in this credential".into());
        }
        let (name, value) = provider.header(credential)?;
        request.headers_mut().insert(name, value);
        return Ok(Zeroizing::new(String::new()));
    }
    let public = |key| {
        credential
            .public
            .get(key)
            .map(String::as_str)
            .ok_or_else(|| format!("credential is missing `{key}`"))
    };
    let secret = |key| {
        credential
            .secrets
            .get(key)
            .ok_or_else(|| format!("credential is missing `{key}`"))
    };
    let origin = Url::parse(public("origin")?).map_err(|_| "invalid credential origin")?;
    let url = request.url();
    if origin.origin().ascii_serialization() != url.origin().ascii_serialization()
        || origin.path() != "/"
        || origin.query().is_some()
        || origin.fragment().is_some()
        || !origin.username().is_empty()
        || origin.password().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || request.headers().contains_key(header::HOST)
        || request.headers().contains_key(header::PROXY_AUTHORIZATION)
    {
        return Err("authenticated requests must use the credential's exact origin".into());
    }

    let invalid_header = |_| "credential has an invalid header value".to_owned();
    let (name, value, encoded) = match credential.kind.as_str() {
        "pluginSecretPath" | "pluginWebhook" => {
            wormation_credentials::plugin::apply_secret_path(credential, request)?;
            return Ok(Zeroizing::new(String::new()));
        }
        wormation_credentials::plugin::OAUTH1 => {
            return super::oauth1::sign(
                request,
                &super::oauth1::Keys {
                    consumer_key: public("consumerKey")?,
                    consumer_secret: secret("consumerSecret")?,
                    token: secret("token")?,
                    token_secret: secret("tokenSecret")?,
                    method: public("signatureMethod")?,
                },
            );
        }
        "httpBearer" | oauth::CLIENT_CREDENTIALS | oauth::AUTHORIZATION_CODE => {
            let field = if credential.kind == "httpBearer" {
                "token"
            } else {
                "accessToken"
            };
            let value = Zeroizing::new(format!("Bearer {}", secret(field)?));
            let header = header::HeaderValue::from_str(&value).map_err(invalid_header)?;
            (header::AUTHORIZATION, header, value)
        }
        "httpBasic" => {
            let username = public("username")?;
            if username.contains(':') {
                return Err("HTTP Basic username cannot contain a colon".into());
            }
            let raw = Zeroizing::new(format!("{username}:{}", secret("password")?));
            let encoded = Zeroizing::new(STANDARD.encode(raw.as_bytes()));
            let value = Zeroizing::new(format!("Basic {encoded}", encoded = encoded.as_str()));
            let header = header::HeaderValue::from_str(&value).map_err(invalid_header)?;
            (header::AUTHORIZATION, header, encoded)
        }
        "httpHeader" => {
            let name = header::HeaderName::from_bytes(public("header")?.as_bytes())
                .map_err(|_| "credential has an invalid header name")?;
            if name == header::HOST || name == header::PROXY_AUTHORIZATION {
                return Err("credential cannot set this header".into());
            }
            let header = header::HeaderValue::from_str(secret("value")?).map_err(invalid_header)?;
            (name, header, Zeroizing::new(String::new()))
        }
        "httpQueryKey" => {
            let name = public("parameter")?;
            let value = secret("value")?;
            let url = request.url_mut();
            if url.query_pairs().any(|(key, _)| key == name) {
                return Err("credential query parameter is already present".into());
            }
            url.query_pairs_mut().append_pair(name, value);
            let encoded = url::form_urlencoded::Serializer::new(String::new())
                .append_pair("", value)
                .finish();
            let encoded = encoded.trim_start_matches('=').to_owned();
            return Ok(Zeroizing::new(encoded));
        }
        "telegramBot" => {
            let token = secret("token")?;
            if token.len() > 200
                || !token
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b":_-".contains(&byte))
            {
                return Err("invalid Telegram bot token".into());
            }
            let url = request.url_mut();
            let path = Zeroizing::new(format!("/bot{token}{}", url.path()));
            url.set_path(&path);
            return Ok(Zeroizing::new(String::new()));
        }
        _ => return Err("credential type is incompatible with HTTP Request".into()),
    };
    let mut value = value;
    value.set_sensitive(true);
    request.headers_mut().insert(name, value);
    Ok(encoded)
}

pub fn redact_json(redactor: &Redactor<'_>, value: Value) -> Value {
    match value {
        Value::String(value) => Value::String(redactor.redact(&value)),
        Value::Array(values) => Value::Array(
            values
                .into_iter()
                .map(|value| redact_json(redactor, value))
                .collect(),
        ),
        Value::Object(object) => Value::Object(
            object
                .into_iter()
                .map(|(key, value)| (redactor.redact(&key), redact_json(redactor, value)))
                .collect(),
        ),
        other => {
            let raw = other.to_string();
            let clean = redactor.redact(&raw);
            if clean == raw {
                other
            } else {
                Value::String(clean)
            }
        }
    }
}
