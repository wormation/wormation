use std::time::Duration;

use futures_util::{StreamExt, TryStreamExt};
use reqwest::{Body, Method, Request, header};
use serde_json::{Value, json};
use uuid::Uuid;
use wormation_credentials::Resolved;
use wormation_expr::{Scope, render_string};

use super::{
    BodyType, Config, HttpRequest, MAX_RESPONSE_BYTES, ResponseFormat, describe, download_metadata,
};
use crate::{NodeError, RunInfo, binary::BinaryStore};

pub(super) const DEFAULT_REFERENCE: &str = "{{ $json.binary.id }}";

pub(super) struct Transfer<'a> {
    store: &'a dyn BinaryStore,
    tenant: Uuid,
    run: Uuid,
    reference: &'a str,
}

impl<'a> Transfer<'a> {
    pub(super) fn new(
        node: &'a HttpRequest,
        run: &RunInfo<'_>,
        cfg: &'a Config,
    ) -> Result<Self, NodeError> {
        let context_error =
            || NodeError::Execution("HTTP file transfer requires a tenant and run".into());
        Ok(Self {
            store: node.binary.as_deref().ok_or_else(|| {
                NodeError::Execution("HTTP file transfer requires binary storage".into())
            })?,
            tenant: run.tenant_id.ok_or_else(context_error)?,
            run: run.run_id.parse().map_err(|_| context_error())?,
            reference: cfg.binary_id.as_deref().unwrap_or(DEFAULT_REFERENCE),
        })
    }

    pub(super) async fn request(
        &self,
        node: &HttpRequest,
        cfg: &Config,
        method: Method,
        timeout: Duration,
        scope: &Scope<'_>,
        credential: Option<&Resolved>,
    ) -> Result<Value, String> {
        let mut request = node.build_request(cfg, method, timeout, scope, true)?;
        if matches!(cfg.body_type, BodyType::Binary) {
            self.attach(&mut request, cfg, scope).await?;
        }
        if !matches!(cfg.response_format, ResponseFormat::Binary) {
            let mut bytes_left = MAX_RESPONSE_BYTES;
            let response = node
                .fetch(cfg, request, credential, &mut bytes_left)
                .await?;
            return Ok(response.output(credential, cfg.body_only));
        }

        let (response, encoded) = node.send(cfg, request, credential).await?;
        let mut metadata = download_metadata(
            &response,
            credential,
            encoded.as_deref().map_or("", String::as_str),
        )?;
        let length = response.content_length();
        let source = response
            .bytes_stream()
            .map_err(|error| describe(error.without_url()));
        let binary = self
            .store
            .write(self.tenant, self.run, length, source.boxed())
            .await?;
        metadata["binary"] = json!(binary);
        Ok(metadata)
    }

    async fn attach(
        &self,
        request: &mut Request,
        cfg: &Config,
        scope: &Scope<'_>,
    ) -> Result<(), String> {
        let id = render_string(self.reference, scope)
            .map_err(|error| error.to_string())?
            .parse()
            .map_err(|_| "invalid binary object ID")?;
        let (size, source) = self.store.read(self.tenant, id).await?;
        let headers = request.headers_mut();
        if headers.contains_key(header::TRANSFER_ENCODING) {
            return Err("HTTP binary bodies do not allow a Transfer-Encoding override".into());
        }
        if !cfg.content_type.trim().is_empty() || !headers.contains_key(header::CONTENT_TYPE) {
            let content_type = match cfg.content_type.trim() {
                "" => "application/octet-stream",
                value => value,
            };
            headers.insert(
                header::CONTENT_TYPE,
                content_type.parse().map_err(|_| "invalid content type")?,
            );
        }
        headers.insert(header::CONTENT_LENGTH, header::HeaderValue::from(size));
        *request.body_mut() = Some(if size == 0 {
            Body::from("")
        } else {
            Body::wrap_stream(source)
        });
        Ok(())
    }
}
