//! OpenTelemetry tracer provider setup for distributed tracing.
//!
//! This module initialises an OpenTelemetry tracer provider and wires it into
//! the `tracing` subscriber stack used by the Axum server.  Spans emitted via
//! `tracing::info_span!` and `#[tracing::instrument]` are forwarded to the
//! configured OTLP collector (Jaeger, Grafana Tempo, OpenTelemetry Collector…).
//!
//! # Environment variables
//!
//! | Variable | Default | Description |
//! |---|---|---|
//! | `TELEMETRY_ENABLED` | `"false"` | Set to `"true"` to activate OTel export |
//! | `SERVICE_NAME` | `"predifi-backend"` | Reported service name |
//! | `OTEL_EXPORTER_OTLP_ENDPOINT` | `"http://localhost:4317"` | OTLP gRPC collector |
//! | `APP_ENV` | `"development"` | Deployment environment tag |
//! | `OTEL_TRACES_SAMPLER_ARG` | `"1.0"` | Trace sampling ratio (0.0–1.0) |
//! | `OTEL_PROPAGATORS` | `"tracecontext,baggage"` | W3C propagators for in/outbound context |
//!
//! Telemetry is **opt-in** (`TELEMETRY_ENABLED` defaults to `"false"`) so the
//! server starts cleanly in environments without a collector configured.

use opentelemetry::trace::TracerProvider as _;
use opentelemetry::KeyValue;
use opentelemetry_otlp::WithExportConfig;
use opentelemetry::propagation::TextMapPropagator;
use opentelemetry_sdk::propagation::TraceContextPropagator;
use opentelemetry::trace::TraceContextExt;
use tracing_opentelemetry::OpenTelemetrySpanExt;
use opentelemetry_sdk::{
    resource::Resource,
    trace::{self, Tracer},
};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::sync::OnceLock;
use tracing::Level;
use std::collections::HashMap;
use opentelemetry::Context as OtelContext;

// ── Global dynamic log-level state ─────────────────────────────────────────────

/// Numeric encoding of [`Level`] used by the atomic filter.
/// Lower numeric value = stricter (fewer events pass).
const LEVEL_ERROR: u8 = 1;
const LEVEL_WARN: u8 = 2;
const LEVEL_INFO: u8 = 3;
const LEVEL_DEBUG: u8 = 4;
const LEVEL_TRACE: u8 = 5;

/// Convert a [`Level`] to its numeric encoding.
fn level_to_u8(level: &Level) -> u8 {
    match *level {
        Level::ERROR => LEVEL_ERROR,
        Level::WARN => LEVEL_WARN,
        Level::INFO => LEVEL_INFO,
        Level::DEBUG => LEVEL_DEBUG,
        Level::TRACE => LEVEL_TRACE,
    }
}

/// Convert a numeric level back to [`Level`].
fn u8_to_level(value: u8) -> Level {
    match value {
        _ if value <= LEVEL_ERROR => Level::ERROR,
        _ if value <= LEVEL_WARN => Level::WARN,
        _ if value <= LEVEL_INFO => Level::INFO,
        _ if value <= LEVEL_DEBUG => Level::DEBUG,
        _ => Level::TRACE,
    }
}

/// Parse a log-level string into its numeric encoding.
pub fn parse_log_level(level: &str) -> Result<u8, String> {
    let parsed = match level.to_lowercase().as_str() {
        "error" => LEVEL_ERROR,
        "warn" => LEVEL_WARN,
        "info" => LEVEL_INFO,
        "debug" => LEVEL_DEBUG,
        "trace" => LEVEL_TRACE,
        _ => return Err(format!("invalid log level: {level}")),
    };
    Ok(parsed)
}

/// Process-wide atomic holding the current minimum log level.
///
/// Initialised by [`init_tracing_subscriber`] or [`init_plain_subscriber`].
/// Updated by [`try_reload_log_level`] when the admin endpoint changes the level.
static CURRENT_LOG_LEVEL: OnceLock<Arc<AtomicU8>> = OnceLock::new();

/// A [`tracing_subscriber::Layer`] that filters events by a shared atomic log level.
///
/// This is the outermost layer in the subscriber stack.  When `event_enabled`
/// returns `false`, the event is dropped and never reaches inner layers
/// (fmt, OTel, etc.), which is the standard mechanism for log-level filtering.
///
/// The level can be changed at runtime by updating [`CURRENT_LOG_LEVEL`].
#[derive(Clone)]
struct DynamicFilterLayer {
    _private: (),
}

impl DynamicFilterLayer {
    fn new() -> Self {
        Self { _private: () }
    }
}

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for DynamicFilterLayer {
    fn event_enabled(&self, event: &tracing::Event<'_>, _ctx: tracing_subscriber::layer::Context<'_, S>) -> bool {
        let Some(current) = CURRENT_LOG_LEVEL.get() else {
            return true;
        };
        let event_level = level_to_u8(event.metadata().level());
        let threshold = current.load(Ordering::Relaxed);
        event_level <= threshold
    }
}

// ── Resource builder ───────────────────────────────────────────────────────────

/// Build a [`Resource`] carrying standard service-identification attributes.
///
/// Every exported span carries `service.name`, `service.version`, and
/// `deployment.environment` so collectors can filter by service.
fn build_resource(service_name: &'static str) -> Resource {
    Resource::new(vec![
        KeyValue::new("service.name", service_name),
        KeyValue::new("service.version", env!("CARGO_PKG_VERSION")),
        KeyValue::new(
            "deployment.environment",
            std::env::var("APP_ENV").unwrap_or_else(|_| "development".to_string()),
        ),
    ])
}

// ── Sampling & redaction ───────────────────────────────────────────────────────

/// Attribute keys that must never be exported to the collector.
///
/// These cover wallet secrets, signing material, and raw unbounded identifiers
/// (full addresses, tx hashes) that would otherwise leak into traces.
const SENSITIVE_ATTRIBUTE_KEYS: &[&str] = &[
    "wallet.secret",
    "wallet.private_key",
    "wallet.seed",
    "wallet.mnemonic",
    "signature",
    "authorization",
    "cookie",
    "set-cookie",
    "x-api-key",
    "password",
];

/// Attribute keys whose values are unbounded identifiers and must be truncated.
const UNBOUNDED_IDENTIFIER_KEYS: &[&str] = &[
    "wallet.address",
    "wallet.public_key",
    "tx.hash",
    "request.id",
    "user.id",
];

/// Attribute keys classified as **personal** data by the field classification
/// policy (see `docs/field-classification.md`).  Personal fields must never be
/// exported to telemetry backends (traces, metrics labels, analytics events),
/// even in truncated form, so they are dropped outright.
const PERSONAL_ATTRIBUTE_KEYS: &[&str] = &[
    "user.email",
    "user.phone",
    "user.name",
    "user.display_name",
    "user.ip",
    "client.ip",
    "ip.address",
    "email",
    "phone",
    "wallet.address",
    "wallet.public_key",
    "user.id",
    "account.id",
];

/// Maximum length retained for unbounded identifier attributes.
const MAX_IDENTIFIER_LEN: usize = 16;

/// Return `true` if the attribute key is considered sensitive and must be dropped.
pub fn is_sensitive_attribute(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    SENSITIVE_ATTRIBUTE_KEYS
        .iter()
        .any(|k| lower == *k || lower.contains(k))
}

/// Return `true` if the attribute key is classified as personal data and must
/// never be exported to traces, metrics labels, or analytics events.
pub fn is_personal_attribute(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    PERSONAL_ATTRIBUTE_KEYS
        .iter()
        .any(|k| lower == *k || lower.ends_with(&format!(".{k}")))
}

/// Redact a single attribute value: drop sensitive and personal keys entirely,
/// truncate unbounded identifiers, and pass everything else through unchanged.
pub fn redact_attribute(key: &str, value: &str) -> Option<String> {
    if is_sensitive_attribute(key) || is_personal_attribute(key) {
        return None;
    }
    let lower = key.to_ascii_lowercase();
    if UNBOUNDED_IDENTIFIER_KEYS.iter().any(|k| lower == *k) {
        let truncated: String = value.chars().take(MAX_IDENTIFIER_LEN).collect();
        return Some(truncated);
    }
    Some(value.to_string())
}

/// Redact a set of span attributes according to the field classification
/// policy.  Personal and sensitive keys are omitted; operational and public
/// keys are preserved (with unbounded identifiers truncated).
pub fn redact_attributes(attributes: &[(String, String)]) -> Vec<(String, String)> {
    attributes
        .iter()
        .filter_map(|(k, v)| redact_attribute(k, v).map(|redacted| (k.clone(), redacted)))
        .collect()
}

/// Return `true` if a metric label key may be exported.
///
/// Metric labels are high-cardinality and long-lived, so personal fields are
/// never permitted as labels.  Operational and public labels are allowed.
pub fn is_allowed_metric_label(key: &str) -> bool {
    !is_sensitive_attribute(key) && !is_personal_attribute(key)
}

/// Filter a set of metric labels, dropping any personal or sensitive keys.
pub fn filter_metric_labels(labels: &[(String, String)]) -> Vec<(String, String)> {
    labels
        .iter()
        .filter(|(k, _)| is_allowed_metric_label(k))
        .cloned()
        .collect()
}

/// Build a sampler from the `OTEL_TRACES_SAMPLER_ARG` env var (ratio 0.0–1.0).
///
/// Defaults to `1.0` (always sample) so local development captures every trace.
fn build_sampler() -> opentelemetry_sdk::trace::Sampler {
    let ratio = std::env::var("OTEL_TRACES_SAMPLER_ARG")
        .ok()
        .and_then(|s| s.parse::<f64>().ok())
        .map(|r| r.clamp(0.0, 1.0))
        .unwrap_or(1.0);
    opentelemetry_sdk::trace::Sampler::TraceIdRatioBased(ratio)
}

// ── Trace context propagation ──────────────────────────────────────────────────

/// Global propagator used for both inbound extraction and outbound injection.
static PROPAGATOR: OnceLock<TraceContextPropagator> = OnceLock::new();

/// Return the process-wide W3C `traceparent`/`tracestate` propagator.
pub fn propagator() -> &'static TraceContextPropagator {
    PROPAGATOR.get_or_init(TraceContextPropagator::new)
}

/// Inject the current span's trace context into a header map (outbound RPC/HTTP).
pub fn inject_trace_context(headers: &mut HashMap<String, String>) {
    let cx = tracing::Span::current().context();
    propagator().inject_context(&cx, &mut HeaderInjector(headers));
}

/// Extract trace context from inbound headers and return an OTel [`Context`].
pub fn extract_trace_context(headers: &HashMap<String, String>) -> OtelContext {
    propagator().extract(&HeaderExtractor(headers))
}

/// Serialise the current trace context into a queue payload field.
pub fn trace_context_to_payload() -> HashMap<String, String> {
    let mut map = HashMap::new();
    inject_trace_context(&mut map);
    map
}

/// Restore a span from a queue payload's trace context map.
pub fn span_from_payload(payload: &HashMap<String, String>) -> tracing::Span {
    let parent = extract_trace_context(payload);
    let span = tracing::info_span!("queue.consume");
    span.set_parent(parent);
    span
}

struct HeaderInjector<'a>(&'a mut HashMap<String, String>);

impl<'a> opentelemetry::propagation::Injector for HeaderInjector<'a> {
    fn set(&mut self, key: &str, value: String) {
        self.0.insert(key.to_string(), value);
    }
}

struct HeaderExtractor<'a>(&'a HashMap<String, String>);

impl<'a> opentelemetry::propagation::Extractor for HeaderExtractor<'a> {
    fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key).map(String::as_str)
    }
    fn keys(&self) -> Vec<&str> {
        self.0.keys().map(String::as_str).collect()
    }
}

// ── Provider initialisation ────────────────────────────────────────────────────

/// Initialise an OpenTelemetry tracer provider with an **OTLP gRPC** exporter.
///
/// Spans are exported asynchronously via a batch processor running on the
/// Tokio runtime.  The provider is registered as the global provider so any
/// code that calls `opentelemetry::global::tracer(…)` gets a tracer from the
/// same pipeline.
///
/// # Arguments
/// * `service_name`  – Reported service name (e.g. `"predifi-backend"`).
/// * `otlp_endpoint` – Collector gRPC endpoint (e.g. `"http://localhost:4317"`).
///
/// # Panics
/// Panics if the OTLP exporter cannot be constructed (bad endpoint string —
/// network failures are handled lazily by tonic).
///
/// # Example
/// ```no_run
/// use predifi_backend::telemetry::init_telemetry;
/// let tracer = init_telemetry("predifi-backend", "http://localhost:4317");
/// ```
pub fn init_telemetry(service_name: &'static str, otlp_endpoint: &'static str) -> Tracer {
    let resource = build_resource(service_name);

    let otlp_exporter = opentelemetry_otlp::new_exporter()
        .tonic()
        .with_endpoint(otlp_endpoint)
        .build_span_exporter()
        .expect("failed to create OTLP span exporter");

    let provider = trace::TracerProvider::builder()
        .with_config(
            trace::Config::default()
                .with_resource(resource)
                .with_sampler(build_sampler()),
        )
        .with_batch_exporter(otlp_exporter, opentelemetry_sdk::runtime::Tokio)
        .build();

    let tracer = provider.tracer(service_name);
    opentelemetry::global::set_tracer_provider(provider);
    tracer
}

// ── Subscriber wiring ──────────────────────────────────────────────────────────

/// Initialise the `tracing` subscriber stack with an OpenTelemetry layer and
/// a reloadable log-level filter.
///
/// Replaces any previously installed global subscriber.  Callers **must not**
/// have already called `…::init()` on a subscriber before invoking this.
///
/// The stack (outer → inner):
/// 1. `DynamicFilterLayer`     — filters events by the current runtime log level.
/// 2. `tracing_opentelemetry::layer` — forwards spans to the OTel provider.
/// 3. `fmt::layer`             — console output (JSON or compact).
///
/// The log level can be changed at runtime via [`try_reload_log_level`]
/// without restarting.  It reverts to the configured default on restart
/// because the subscriber is rebuilt from the config value at startup.
///
/// # Arguments
/// * `tracer`    – Tracer obtained from [`init_telemetry`].
/// * `log_level` – `EnvFilter`-compatible string (e.g. `"info"`, `"debug"`).
/// * `use_json`  – `true` → newline-delimited JSON; `false` → compact human output.
pub fn init_tracing_subscriber(
    tracer: Tracer,
    log_level: &str,
    use_json: bool,
) {
    use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

    let numeric_level = parse_log_level(log_level).unwrap_or(LEVEL_INFO);
    let atomic = Arc::new(AtomicU8::new(numeric_level));
    let _ = CURRENT_LOG_LEVEL.set(atomic.clone());

    let otel_layer = tracing_opentelemetry::layer().with_tracer(tracer);
    let fmt_layer = tracing_subscriber::fmt::layer().with_target(false);

    let registry = tracing_subscriber::registry()
        .with(DynamicFilterLayer::new())
        .with(otel_layer);

    if use_json {
        registry.with(fmt_layer.json()).init();
    } else {
        registry.with(fmt_layer.compact()).init();
    }
}

/// Initialise a plain `tracing` subscriber without OpenTelemetry, using a
/// dynamic log-level filter.
///
/// Call this when `TELEMETRY_ENABLED` is not `"true"` so the admin endpoint
/// can still adjust verbosity without a restart.
pub fn init_plain_subscriber(log_level: &str, use_json: bool) {
    use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

    let numeric_level = parse_log_level(log_level).unwrap_or(LEVEL_INFO);
    let atomic = Arc::new(AtomicU8::new(numeric_level));
    let _ = CURRENT_LOG_LEVEL.set(atomic.clone());

    let fmt_layer = tracing_subscriber::fmt::layer().with_target(false);

    let registry = tracing_subscriber::registry()
        .with(DynamicFilterLayer::new());

    if use_json {
        registry.with(fmt_layer.json()).init();
    } else {
        registry.with(fmt_layer.compact()).init();
    }
}

// ── Graceful shutdown ──────────────────────────────────────────────────────────

/// Flush buffered spans and shut down the global OTel tracer provider.
///
/// Call this **after** all background workers are aborted and the HTTP server
/// has stopped, so no new spans are generated during the flush.
pub fn shutdown_tracer_provider() {
    opentelemetry::global::shutdown_tracer_provider();
}

// ── Runtime log-level control ──────────────────────────────────────────────────

/// Attempt to change the active log level at runtime.
///
/// The new level is applied immediately to all subsequent log events.  It
/// automatically reverts to the configured default on restart because the
/// subscriber is rebuilt from the config value at startup.
///
/// Returns `Err` if [`init_tracing_subscriber`] or [`init_plain_subscriber`]
/// has not yet been called, or if `new_level` is not a recognised level name.
pub fn try_reload_log_level(new_level: &str) -> Result<(), String> {
    let numeric = parse_log_level(new_level)?;
    let current = CURRENT_LOG_LEVEL
        .get()
        .ok_or_else(|| "tracing subscriber has not been initialised".to_string())?;
    current.store(numeric, Ordering::Relaxed);
    Ok(())
}

/// Return the currently active log level as a [`Level`].
pub fn current_log_level() -> Level {
    match CURRENT_LOG_LEVEL.get() {
        Some(atomic) => u8_to_level(atomic.load(Ordering::Relaxed)),
        None => Level::INFO,
    }
}

// ── Environment-driven bootstrap ───────────────────────────────────────────────

/// Initialise the OTel tracer provider from environment variables.
///
/// Returns `Some(Tracer)` when telemetry is active, `None` when disabled.
/// Callers should pass the tracer to [`init_tracing_subscriber`].
///
/// See the [module-level docs](self) for the full env var list.
pub fn init_telemetry_from_env() -> Option<Tracer> {
    let enabled = std::env::var("TELEMETRY_ENABLED")
        .unwrap_or_else(|_| "false".to_string())
        .to_lowercase()
        == "true";

    if !enabled {
        return None;
    }

    let service_name =
        std::env::var("SERVICE_NAME").unwrap_or_else(|_| "predifi-backend".to_string());

    let otlp_endpoint = std::env::var("OTEL_EXPORTER_OTLP_ENDPOINT")
        .unwrap_or_else(|_| "http://localhost:4317".to_string());

    let name: &'static str = Box::leak(service_name.into_boxed_str());
    let endpoint: &'static str = Box::leak(otlp_endpoint.into_boxed_str());
    Some(init_telemetry(name, endpoint))
}

// ── Tests ──────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    /// `parse_log_level` recognises all standard level names.
    #[test]
    fn parse_log_level_recognises_standard_names() {
        assert_eq!(parse_log_level("error").unwrap(), LEVEL_ERROR);
        assert_eq!(parse_log_level("warn").unwrap(), LEVEL_WARN);
        assert_eq!(parse_log_level("info").unwrap(), LEVEL_INFO);
        assert_eq!(parse_log_level("debug").unwrap(), LEVEL_DEBUG);
        assert_eq!(parse_log_level("trace").unwrap(), LEVEL_TRACE);
    }

    /// `parse_log_level` is case-insensitive.
    #[test]
    fn parse_log_level_is_case_insensitive() {
        assert_eq!(parse_log_level("INFO").unwrap(), LEVEL_INFO);
        assert_eq!(parse_log_level("Debug").unwrap(), LEVEL_DEBUG);
    }

    /// `parse_log_level` rejects unknown strings.
    #[test]
    fn parse_log_level_rejects_unknown() {
        assert!(parse_log_level("verbose").is_err());
        assert!(parse_log_level("").is_err());
    }

    /// `u8_to_level` maps numeric values back to `Level`.
    #[test]
    fn u8_to_level_maps_numeric_values() {
        assert_eq!(u8_to_level(LEVEL_ERROR), Level::ERROR);
        assert_eq!(u8_to_level(LEVEL_WARN), Level::WARN);
        assert_eq!(u8_to_level(LEVEL_INFO), Level::INFO);
        assert_eq!(u8_to_level(LEVEL_DEBUG), Level::DEBUG);
        assert_eq!(u8_to_level(LEVEL_TRACE), Level::TRACE);
        assert_eq!(u8_to_level(255), Level::TRACE);
        assert_eq!(u8_to_level(0), Level::ERROR);
    }

    /// `level_to_u8` maps `Level` to numeric values.
    #[test]
    fn level_to_u8_maps_levels() {
        assert_eq!(level_to_u8(&Level::ERROR), LEVEL_ERROR);
        assert_eq!(level_to_u8(&Level::WARN), LEVEL_WARN);
        assert_eq!(level_to_u8(&Level::INFO), LEVEL_INFO);
        assert_eq!(level_to_u8(&Level::DEBUG), LEVEL_DEBUG);
        assert_eq!(level_to_u8(&Level::TRACE), LEVEL_TRACE);
    }

    /// `TELEMETRY_ENABLED=false` must return `None` without any network call.
    #[test]
    fn telemetry_disabled_when_env_false() {
        std::env::set_var("TELEMETRY_ENABLED", "false");
        let result = init_telemetry_from_env();
        assert!(
            result.is_none(),
            "init_telemetry_from_env must return None when TELEMETRY_ENABLED=false"
        );
        std::env::remove_var("TELEMETRY_ENABLED");
    }

    /// Absent `TELEMETRY_ENABLED` must default to disabled.
    #[test]
    fn telemetry_disabled_by_default() {
        std::env::remove_var("TELEMETRY_ENABLED");
        let result = init_telemetry_from_env();
        assert!(
            result.is_none(),
            "init_telemetry_from_env must return None when TELEMETRY_ENABLED is unset"
        );
    }

    /// `build_resource` must embed the service name.
    #[test]
    fn build_resource_includes_service_name() {
        let resource = build_resource("test-service");
        let resource_str = format!("{resource:?}");
        assert!(
            resource_str.contains("test-service"),
            "resource must contain the service name, got: {resource_str}"
        );
    }

    /// `shutdown_tracer_provider` must not panic when no custom provider is registered.
    #[test]
    fn shutdown_tracer_provider_is_safe_with_no_provider() {
        shutdown_tracer_provider();
    }

    /// Sensitive attributes are dropped and unbounded identifiers truncated.
    #[test]
    fn redaction_drops_secrets_and_truncates_identifiers() {
        assert!(redact_attribute("wallet.secret", "abc").is_none());
        assert!(redact_attribute("authorization", "Bearer x").is_none());
        let truncated = redact_attribute("wallet.address", "GABCDEFGHIJKLMNOPQRSTUVWXYZ").unwrap();
        assert_eq!(truncated.len(), MAX_IDENTIFIER_LEN);
        assert_eq!(redact_attribute("http.method", "GET").unwrap(), "GET");
    }

    /// Trace context round-trips through a queue payload map.
    #[test]
    fn trace_context_round_trips_through_payload() {
        let payload = trace_context_to_payload();
        // No active span → no traceparent, but extraction must not panic.
        let _ = span_from_payload(&payload);
        let _ = extract_trace_context(&payload);
    }

    /// Personal fields are never exported as span attributes, even truncated.
    #[test]
    fn personal_attributes_are_omitted_from_spans() {
        assert!(redact_attribute("user.email", "alice@example.com").is_none());
        assert!(redact_attribute("user.phone", "+15551234567").is_none());
        assert!(redact_attribute("client.ip", "203.0.113.7").is_none());
        assert!(redact_attribute("wallet.address", "GABCDEFGHIJKLMNOPQRSTUVWXYZ").is_none());
        assert!(redact_attribute("user.id", "user-1234567890").is_none());
        assert!(is_personal_attribute("user.email"));
        assert!(is_personal_attribute("http.user.email"));
        assert!(!is_personal_attribute("http.method"));
    }

    /// Operational and public fields remain available after redaction.
    #[test]
    fn operational_and_public_attributes_are_preserved() {
        assert_eq!(redact_attribute("http.method", "GET").unwrap(), "GET");
        assert_eq!(redact_attribute("http.route", "/api/v1/markets").unwrap(), "/api/v1/markets");
        assert_eq!(redact_attribute("http.status_code", "200").unwrap(), "200");
        assert_eq!(redact_attribute("db.system", "postgresql").unwrap(), "postgresql");
        assert_eq!(redact_attribute("market.id", "mkt-42").unwrap(), "mkt-42");
    }

    /// `redact_attributes` drops personal/sensitive keys and keeps the rest.
    #[test]
    fn redact_attributes_filters_mixed_attribute_sets() {
        let attrs = vec![
            ("user.email".to_string(), "alice@example.com".to_string()),
            ("http.method".to_string(), "POST".to_string()),
            ("authorization".to_string(), "Bearer token".to_string()),
            ("http.route".to_string(), "/api/v1/orders".to_string()),
            ("wallet.address".to_string(), "GABCDEFGHIJKLMNOPQRSTUVWXYZ".to_string()),
        ];
        let redacted = redact_attributes(&attrs);
        assert_eq!(
            redacted,
            vec![
                ("http.method".to_string(), "POST".to_string()),
                ("http.route".to_string(), "/api/v1/orders".to_string()),
            ]
        );
    }

    /// Metric labels must never carry personal or sensitive fields.
    #[test]
    fn metric_labels_exclude_personal_fields() {
        assert!(!is_allowed_metric_label("user.email"));
        assert!(!is_allowed_metric_label("client.ip"));
        assert!(!is_allowed_metric_label("wallet.address"));
        assert!(!is_allowed_metric_label("authorization"));
        assert!(is_allowed_metric_label("http.route"));
        assert!(is_allowed_metric_label("market.id"));

        let labels = vec![
            ("user.email".to_string(), "alice@example.com".to_string()),
            ("http.route".to_string(), "/api/v1/markets".to_string()),
            ("client.ip".to_string(), "203.0.113.7".to_string()),
            ("market.id".to_string(), "mkt-42".to_string()),
        ];
        let filtered = filter_metric_labels(&labels);
        assert_eq!(
            filtered,
            vec![
                ("http.route".to_string(), "/api/v1/markets".to_string()),
                ("market.id".to_string(), "mkt-42".to_string()),
            ]
        );
    }
}
