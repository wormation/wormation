use std::sync::LazyLock;

use axum::{
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use prometheus::{
    Encoder, Histogram, HistogramVec, IntCounterVec, IntGauge, TextEncoder, exponential_buckets,
    register_histogram, register_histogram_vec, register_int_counter_vec, register_int_gauge,
};
use sqlx::PgPool;

pub static NOTIFICATION_AGE: LazyLock<IntGauge> = LazyLock::new(|| {
    register_int_gauge!(
        "wormation_notification_oldest_due_seconds",
        "Seconds overdue for the oldest queued notification"
    )
    .unwrap()
});
pub static NOTIFICATION_FAILURES: LazyLock<IntGauge> = LazyLock::new(|| {
    register_int_gauge!(
        "wormation_notification_failures",
        "Failed notifications in retained history"
    )
    .unwrap()
});
pub static OUTBOX_PENDING: LazyLock<IntGauge> = LazyLock::new(|| {
    register_int_gauge!(
        "wormation_queue_outbox_pending",
        "Unacknowledged dispatches"
    )
    .unwrap()
});
pub static PUBLISH_ERRORS: LazyLock<IntCounterVec> = LazyLock::new(|| {
    register_int_counter_vec!(
        "wormation_queue_publish_errors_total",
        "Unacknowledged batches",
        &["backend"]
    )
    .unwrap()
});
pub static CLAIM_DURATION: LazyLock<HistogramVec> = LazyLock::new(|| {
    register_histogram_vec!(
        "wormation_queue_claim_duration_seconds",
        "Dispatch claim time",
        &["backend"],
        exponential_buckets(0.0001, 2.0, 18).unwrap()
    )
    .unwrap()
});
pub static RECLAIMS: LazyLock<IntCounterVec> = LazyLock::new(|| {
    register_int_counter_vec!(
        "wormation_queue_reclaims_total",
        "Stale runs recovered",
        &["backend"]
    )
    .unwrap()
});
pub static STORE_BYTES: LazyLock<IntCounterVec> = LazyLock::new(|| {
    register_int_counter_vec!(
        "wormation_execution_store_bytes_total",
        "Execution payload bytes",
        &["store", "op"]
    )
    .unwrap()
});
pub fn backend_info(queue: &str, events: &str, store: &str) {
    static INFO: LazyLock<prometheus::IntGaugeVec> = LazyLock::new(|| {
        prometheus::register_int_gauge_vec!(
            "wormation_queue_backend_info",
            "Configured queue services",
            &["queue", "event_bus", "execution_store"]
        )
        .unwrap()
    });
    INFO.with_label_values(&[queue, events, store]).set(1);
    PUBLISH_ERRORS.with_label_values(&[queue]);
    RECLAIMS.with_label_values(&[queue]);
}

static RUNS: LazyLock<IntCounterVec> = LazyLock::new(|| {
    register_int_counter_vec!(
        "wormation_runs_total",
        "Terminal run transitions",
        &["status"]
    )
    .unwrap()
});
static RUN_DURATION: LazyLock<Histogram> = LazyLock::new(|| {
    register_histogram!(
        "wormation_run_duration_seconds",
        "Run creation to terminal state, including waits",
        exponential_buckets(0.001, 2.0, 20).unwrap()
    )
    .unwrap()
});
static QUEUE_WAIT: LazyLock<Histogram> = LazyLock::new(|| {
    register_histogram!(
        "wormation_queue_wait_seconds",
        "Time between becoming eligible and being claimed, per attempt",
        exponential_buckets(0.001, 2.0, 20).unwrap()
    )
    .unwrap()
});
static NODE_DURATION: LazyLock<HistogramVec> = LazyLock::new(|| {
    register_histogram_vec!(
        "wormation_node_duration_seconds",
        "Node execution attempt including input and output IO",
        &["type"],
        exponential_buckets(0.001, 2.0, 17).unwrap()
    )
    .unwrap()
});
static NODE_BYTES: LazyLock<Histogram> = LazyLock::new(|| {
    register_histogram!(
        "wormation_node_output_bytes",
        "Serialized bytes persisted per successful node attempt",
        exponential_buckets(16.0, 4.0, 12).unwrap()
    )
    .unwrap()
});
static ACTIVE: LazyLock<IntGauge> = LazyLock::new(|| {
    register_int_gauge!(
        "wormation_worker_active_runs",
        "Run attempts occupying worker slots"
    )
    .unwrap()
});
pub static STREAMS: LazyLock<IntGauge> = LazyLock::new(|| {
    register_int_gauge!(
        "wormation_worker_event_streams",
        "Event stream connections held by this worker"
    )
    .unwrap()
});
pub static STREAM_SLOTS: LazyLock<IntGauge> = LazyLock::new(|| {
    register_int_gauge!(
        "wormation_worker_event_stream_slots",
        "Event stream connections this worker can hold"
    )
    .unwrap()
});
static AI_TOKENS: LazyLock<IntCounterVec> = LazyLock::new(|| {
    register_int_counter_vec!(
        "wormation_ai_tokens_total",
        "Model token usage reported by providers",
        &["direction"]
    )
    .unwrap()
});

pub fn ai_usage(input: u64, output: u64) {
    AI_TOKENS.with_label_values(&["input"]).inc_by(input);
    AI_TOKENS.with_label_values(&["output"]).inc_by(output);
}

pub fn run_finished(status: &str, seconds: f64) {
    RUNS.with_label_values(&[status]).inc();
    RUN_DURATION.observe(seconds.max(0.0));
}

pub fn queue_wait(seconds: f64) {
    QUEUE_WAIT.observe(seconds.max(0.0));
}

pub fn node_timer(kind: &str) -> prometheus::HistogramTimer {
    NODE_DURATION.with_label_values(&[kind]).start_timer()
}

fn operation_label(operation: &str) -> &str {
    use std::{collections::HashSet, sync::Mutex};
    // Tenant-installed descriptors can vary across the lifetime of a worker.
    static LABELS: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);
    let mut labels = LABELS.lock().unwrap_or_else(|e| e.into_inner());
    if labels.contains(operation) {
        return operation;
    }
    if labels.len() >= 128 {
        return "other";
    }
    labels.insert(operation.to_owned());
    operation
}

pub fn plugin_operation(operation: &str, outcome: &'static str, seconds: f64) {
    static DURATION: LazyLock<HistogramVec> = LazyLock::new(|| {
        register_histogram_vec!(
            "wormation_plugin_operation_duration_seconds",
            "Plugin operation duration including guest initialization",
            &["operation", "outcome"]
        )
        .unwrap()
    });
    DURATION
        .with_label_values(&[operation_label(operation), outcome])
        .observe(seconds);
}

pub fn plugin_work(operation: &str, requests: u16, fallbacks: u8, items: u8) {
    static WORK: LazyLock<IntCounterVec> = LazyLock::new(|| {
        register_int_counter_vec!(
            "wormation_plugin_work_total",
            "Plugin HTTP attempts and guest-reported item and fallback events",
            &["operation", "event"]
        )
        .unwrap()
    });
    let label = operation_label(operation);
    for (event, count) in [
        ("request", requests),
        ("fallback", u16::from(fallbacks)),
        ("item", u16::from(items)),
    ] {
        WORK.with_label_values(&[label, event]).inc_by(count.into());
    }
}

pub fn node_output(bytes: usize) {
    STORE_BYTES
        .with_label_values(&["postgres", "write"])
        .inc_by(bytes as u64);
    NODE_BYTES.observe(bytes as f64);
}

pub fn occupy_slot() -> Slot {
    ACTIVE.inc();
    Slot { _private: () }
}

pub struct Slot {
    _private: (),
}

impl Drop for Slot {
    fn drop(&mut self) {
        ACTIVE.dec();
    }
}

/// Queue depth is reported only by API servers. It is shared state; use
/// max across server replicas, and sum worker slots across worker replicas.
pub fn render(pool: &PgPool, queue_depth: Option<i64>, worker: bool) -> Response {
    for status in ["succeeded", "failed", "cancelled"] {
        RUNS.with_label_values(&[status]);
    }
    LazyLock::force(&RUN_DURATION);
    LazyLock::force(&QUEUE_WAIT);
    LazyLock::force(&NODE_BYTES);
    if worker {
        LazyLock::force(&ACTIVE);
    }
    let encoder = TextEncoder::new();
    let Ok(mut body) = encoder.encode_to_string(&prometheus::gather()) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    use std::fmt::Write as _;
    for (name, value) in [
        ("size", i64::from(pool.size())),
        ("idle", pool.num_idle() as i64),
        ("max", i64::from(pool.options().get_max_connections())),
    ] {
        let _ = writeln!(
            body,
            "# TYPE wormation_db_pool_{name} gauge\nwormation_db_pool_{name} {value}"
        );
    }
    if let Some(depth) = queue_depth {
        let _ = writeln!(
            body,
            "# TYPE wormation_queue_depth gauge\nwormation_queue_depth {depth}"
        );
    }
    (
        [(header::CONTENT_TYPE, encoder.format_type().to_owned())],
        body,
    )
        .into_response()
}
