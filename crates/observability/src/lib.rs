pub mod http_client;
pub mod metrics;
pub mod process;

use std::collections::HashMap;

use axum::extract::{MatchedPath, Request};
use axum::middleware::Next;
use axum::response::Response;
use opentelemetry::propagation::TextMapPropagator;
use opentelemetry::trace::{TraceContextExt, TracerProvider};
use opentelemetry_sdk::{Resource, propagation::TraceContextPropagator, trace::SdkTracerProvider};
use tracing::{Instrument, Span, field};
use tracing_opentelemetry::OpenTelemetrySpanExt;
use tracing_subscriber::{
    EnvFilter, Layer,
    filter::{dynamic_filter_fn, filter_fn},
    layer::SubscriberExt,
    util::SubscriberInitExt,
};

pub fn init(service: &'static str) -> anyhow::Result<Option<SdkTracerProvider>> {
    let provider = if !std::env::var("OTEL_SDK_DISABLED")
        .is_ok_and(|s| s.eq_ignore_ascii_case("true"))
        && std::env::var("OTEL_EXPORTER_OTLP_ENDPOINT").is_ok_and(|s| !s.trim().is_empty())
    {
        let exporter = opentelemetry_otlp::SpanExporter::builder()
            .with_tonic()
            .build()?;
        Some(
            SdkTracerProvider::builder()
                .with_resource(Resource::builder().with_service_name(service).build())
                .with_batch_exporter(exporter)
                .build(),
        )
    } else {
        None
    };
    subscriber(provider.as_ref(), service).try_init()?;
    Ok(provider)
}

fn subscriber(
    provider: Option<&SdkTracerProvider>,
    service: &'static str,
) -> impl tracing::Subscriber + Send + Sync {
    let otel = provider.map(|provider| {
        tracing_opentelemetry::layer()
            .with_tracer(provider.tracer(service))
            // Re-evaluate the layer after enabled! probes (e.g. SQLx) that
            // don't emit an event and can leave a stale per-layer filter bit.
            .with_filter(dynamic_filter_fn(|metadata, _| {
                metadata.is_span() && metadata.target() == "wormation"
            }))
    });
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::fmt::layer()
                // The outbound MCP library logs peer-supplied metadata and HTTP
                // error bodies before the adapter can redact them, and the FTP
                // library traces passwords. The SQL Server client logs
                // database messages, which can contain row values. The server can also run the worker
                // in-process.
                .with_filter(filter_fn(|meta| {
                    !["rmcp::", "suppaftp", "tiberius"]
                        .iter()
                        .any(|target| meta.target().starts_with(target))
                }))
                .with_filter(
                    EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,sqlx=warn".into()),
                ),
        )
        .with(otel)
}

pub async fn flush(provider: Option<SdkTracerProvider>) {
    if let Some(provider) = provider
        && let Err(err) = tokio::task::spawn_blocking(move || provider.shutdown())
            .await
            .map_err(anyhow::Error::from)
            .and_then(|result| result.map_err(anyhow::Error::from))
    {
        tracing::warn!(%err, "shutting down OTLP exporter failed");
    }
}

pub fn set_parent(span: &Span, trace_parent: &str) {
    let carrier = HashMap::from([("traceparent".to_owned(), trace_parent.to_owned())]);
    let parent = TraceContextPropagator::new().extract(&carrier);
    if parent.span().span_context().is_valid() {
        let _ = span.set_parent(parent);
    }
}

/// Persist only the W3C trace parent, never baggage or request headers.
pub fn trace_parent() -> Option<String> {
    let mut carrier = HashMap::new();
    TraceContextPropagator::new().inject_context(&Span::current().context(), &mut carrier);
    carrier.remove("traceparent")
}

pub async fn trace_request(request: Request, next: Next) -> Response {
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map(MatchedPath::as_str);
    let Some(route) = route.filter(|path| {
        *path == "/hooks/{flow_id}"
            || *path == "/webhook/{tenant}/{*path}"
            || *path == "/webhook-test/{tenant}/{token}/{*path}"
            || path.starts_with("/wormation.v1.")
            || path.starts_with("/grpc.health.v1.")
    }) else {
        return next.run(request).await;
    };
    let rpc = route
        .strip_suffix("/{*rest}")
        .and_then(|service| request.uri().path().strip_prefix(service))
        .and_then(|path| path.strip_prefix('/'))
        .filter(|method| {
            !method.is_empty()
                && method.len() <= 64
                && method
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        });
    let operation = rpc.map_or(route, |_| request.uri().path());
    let span = tracing::info_span!(
        target: "wormation", "request", otel.name = operation, otel.kind = "server",
        http.request.method = %request.method(), http.route = route, rpc.method = rpc,
        http.response.status_code = field::Empty, rpc.grpc.status_code = field::Empty
    );
    if let Some(parent) = request
        .headers()
        .get("traceparent")
        .and_then(|h| h.to_str().ok())
    {
        set_parent(&span, parent);
    }
    let response = next.run(request).instrument(span.clone()).await;
    span.record(
        "http.response.status_code",
        i64::from(response.status().as_u16()),
    );
    if let Some(code) = response
        .headers()
        .get("grpc-status")
        .and_then(|h| h.to_str().ok())
    {
        span.record("rpc.grpc.status_code", code);
    }
    response
}

pub async fn shutdown_signal() {
    #[cfg(unix)]
    if let Ok(mut terminate) =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
    {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {},
            _ = terminate.recv() => {},
        }
        return;
    }
    let _ = tokio::signal::ctrl_c().await;
}
