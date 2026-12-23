use reqwest::{
    Request, StatusCode, Url,
    header::{ACCEPT, HeaderValue},
};
use serde_json::Value;
use wormation_credentials::Resolved;
use wormation_nodes::{HttpOptions, apply_http_credential, redact_http_json};

pub(super) fn fixed_url(value: &str) -> Result<Url, String> {
    let url = Url::parse(value.trim()).map_err(|_| "enter a fixed HTTP(S) URL")?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || value.contains("{{")
    {
        return Err("use a literal HTTP(S) URL without credentials, query, or fragment".into());
    }
    Ok(url)
}

pub(super) struct Client {
    policy: HttpOptions,
    pub http: reqwest::Client,
}

pub(super) struct Reply {
    pub status: StatusCode,
    pub body: Value,
}

impl Client {
    pub(super) fn new(policy: &HttpOptions) -> Self {
        Self {
            http: policy.authenticated_client(),
            policy: policy.clone(),
        }
    }

    pub(super) async fn send_json(
        &self,
        mut request: Request,
        credential: &Resolved,
        max_bytes: usize,
    ) -> Result<Reply, String> {
        if !self.policy.allows(request.url()) {
            return Err("destination is blocked by the HTTP network policy".into());
        }
        request
            .headers_mut()
            .insert(ACCEPT, HeaderValue::from_static("application/json"));
        let encoded = apply_http_credential(&mut request, credential)?;
        let mut response = wormation_observability::http_client::execute(&self.http, request, true)
            .await
            .map_err(transport_error)?;
        let status = response.status();
        if !status.is_success() {
            return Ok(Reply {
                status,
                body: Value::Null,
            });
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(transport_error)? {
            if chunk.len() > max_bytes - bytes.len() {
                return Err(format!("response exceeds {max_bytes} bytes"));
            }
            bytes.extend_from_slice(&chunk);
        }
        let body = serde_json::from_slice(&bytes).map_err(|_| "response is not valid JSON")?;
        Ok(Reply {
            status,
            body: redact_http_json(&credential.secrets.redactor(&[encoded.as_str()]), body),
        })
    }
}

fn transport_error(error: reqwest::Error) -> String {
    if error.is_timeout() {
        "request timed out".into()
    } else {
        "HTTP request failed; check the configured URL and connection".into()
    }
}
