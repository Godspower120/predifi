//! Mock Stellar RPC server for integration tests.
//!
//! Binds an ephemeral port and responds to every HTTP request with a minimal
//! JSON-RPC 2.0 payload so health probes succeed without hitting the real network.
//!
//! Also serves archived oracle provider vectors so the offline regression suite
//! can exercise resolution behavior without external network access.
//!
//! Supports fault injection (latency, connection resets, throttling) and
//! recovery so integration tests can exercise partial RPC outages.

use std::sync::Arc;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::{oneshot, Mutex},
    task::JoinHandle,
};
use std::time::Duration;

/// A running mock RPC server that can be cleanly shut down after a test.
pub struct MockRpcServer {
    url: String,
    shutdown_tx: oneshot::Sender<()>,
    handle: JoinHandle<()>,
    fault: FaultHandle,
    stream: Arc<EventStreamState>,
}

/// Configuration for the synthetic multi-day event stream served by the mock.
///
/// The stream is deterministic: for every ledger in `[start_ledger, end_ledger]`
/// the mock emits `events_per_ledger` synthetic contract events. This lets the
/// replay soak test exercise long-horizon ingestion (thousands of ledgers) with
/// no external network access and reproducible checkpoints.
#[derive(Clone, Debug)]
pub struct EventStreamConfig {
    /// First ledger served (inclusive).
    pub start_ledger: u32,
    /// Last ledger served (inclusive).
    pub end_ledger: u32,
    /// Number of synthetic events emitted per ledger.
    pub events_per_ledger: usize,
    /// Maximum number of ledgers returned in a single `getEvents` page.
    pub page_size: u32,
}

impl Default for EventStreamConfig {
    fn default() -> Self {
        Self {
            start_ledger: 1,
            end_ledger: 1_000,
            events_per_ledger: 2,
            page_size: 100,
        }
    }
}

impl EventStreamConfig {
    /// Total number of ledgers covered by the stream.
    pub fn ledger_count(&self) -> u32 {
        self.end_ledger
            .saturating_sub(self.start_ledger)
            .saturating_add(1)
    }

    /// Total number of events the stream will serve.
    pub fn total_events(&self) -> usize {
        self.ledger_count() as usize * self.events_per_ledger
    }
}

/// Mutable state backing the synthetic event stream.
///
/// Tracks how many `getEvents` pages have been served so tests can assert that
/// restarts resume from the last acknowledged cursor rather than replaying from
/// the beginning.
struct EventStreamState {
    config: EventStreamConfig,
    pages_served: std::sync::atomic::AtomicU64,
}

impl EventStreamState {
    fn new(config: EventStreamConfig) -> Self {
        Self {
            config,
            pages_served: std::sync::atomic::AtomicU64::new(0),
        }
    }

    fn pages_served(&self) -> u64 {
        self.pages_served.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Build a page of events starting at `from_ledger` (inclusive).
    ///
    /// Returns `(events, next_cursor)` where `next_cursor` is `None` once the
    /// end of the stream has been reached.
    fn page(&self, from_ledger: u32) -> (Vec<serde_json::Value>, Option<u32>) {
        self.pages_served
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let start = from_ledger.max(self.config.start_ledger);
        if start > self.config.end_ledger {
            return (Vec::new(), None);
        }
        let end = start
            .saturating_add(self.config.page_size.saturating_sub(1))
            .min(self.config.end_ledger);

        let mut events = Vec::new();
        for ledger in start..=end {
            for idx in 0..self.config.events_per_ledger {
                events.push(serde_json::json!({
                    "ledger": ledger,
                    "index": idx,
                    "id": format!("evt-{ledger}-{idx}"),
                    "type": "contract",
                    "payload": {
                        "ledger": ledger,
                        "seq": idx,
                    },
                }));
            }
        }
        let next_cursor = if end >= self.config.end_ledger {
            None
        } else {
            Some(end + 1)
        };
        (events, next_cursor)
    }
}

/// A single archived oracle provider vector.
///
/// Vectors are redacted: no live endpoints, credentials, or account secrets are
/// stored. `provenance` records where the response shape was observed and
/// `expected_normalized` captures the reviewed normalized value the SDK must
/// produce. Any change to a vector requires review per `ORACLE_VECTORS.md`.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct OracleVector {
    /// Stable identifier used by contract and backend tests.
    pub id: String,
    /// Category: `valid`, `stale`, `malformed`, or `boundary`.
    pub category: String,
    /// Redacted provenance (provider name, observed date, redaction notes).
    pub provenance: String,
    /// Raw provider response body as returned over JSON-RPC.
    pub raw_response: serde_json::Value,
    /// Expected normalized value after SDK interpretation, or `null` if the
    /// response must be rejected.
    pub expected_normalized: serde_json::Value,
}

/// Load the archived oracle vectors embedded at compile time.
///
/// The corpus lives in `backend/src/test_support/oracle_vectors.json` and is
/// shared verbatim with the contract test suite so schema or interpretation
/// drift is detected on both sides.
pub fn load_oracle_vectors() -> Vec<OracleVector> {
    let raw = include_str!("oracle_vectors.json");
    serde_json::from_str(raw).expect("archived oracle vectors must be valid JSON")
}

/// Fault-injection mode applied to incoming requests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RpcFault {
    /// Respond normally.
    None,
    /// Delay the response by the given duration before replying.
    Latency(Duration),
    /// Accept the connection then reset it without a response.
    ConnectionReset,
    /// Respond with HTTP 429 (throttled) and a JSON-RPC error body.
    Throttle,
}

/// Shared, mutable fault state so tests can flip modes mid-traffic.
///
/// In addition to the current [`RpcFault`] mode, the handle tracks how many
/// requests have been observed and how many were failed by an injected fault.
/// Chaos tests use these counters to assert bounded resource use (e.g. that a
/// retry loop does not hammer the RPC endpoint without bound during an outage)
/// and to verify that recovery actually restores successful responses.
#[derive(Clone)]
pub struct FaultHandle {
    inner: Arc<Mutex<RpcFault>>,
    requests: Arc<std::sync::atomic::AtomicU64>,
    faults_injected: Arc<std::sync::atomic::AtomicU64>,
}

impl FaultHandle {
    fn new(initial: RpcFault) -> Self {
        Self {
            inner: Arc::new(Mutex::new(initial)),
            requests: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            faults_injected: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        }
    }

    /// Set the current fault mode. Takes effect on subsequent requests.
    pub async fn set(&self, fault: RpcFault) {
        *self.inner.lock().await = fault;
    }

    /// Read the current fault mode.
    pub async fn get(&self) -> RpcFault {
        *self.inner.lock().await
    }

    /// Clear any injected fault, restoring normal responses.
    pub async fn recover(&self) {
        self.set(RpcFault::None).await;
    }

    /// Total number of requests observed by the mock since it started.
    pub fn requests_seen(&self) -> u64 {
        self.requests.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Number of requests that were failed by an injected fault.
    pub fn faults_injected(&self) -> u64 {
        self.faults_injected
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Reset the request and fault counters without changing the fault mode.
    pub fn reset_counters(&self) {
        self.requests
            .store(0, std::sync::atomic::Ordering::SeqCst);
        self.faults_injected
            .store(0, std::sync::atomic::Ordering::SeqCst);
    }

    fn record_request(&self) {
        self.requests
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    fn record_fault(&self) {
        self.faults_injected
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

impl MockRpcServer {
    /// Bind an ephemeral port and start accepting connections in the background.
    pub async fn start() -> Self {
        Self::start_with_fault(RpcFault::None).await
    }

    /// Bind an ephemeral port and start with an initial fault mode.
    pub async fn start_with_fault(initial: RpcFault) -> Self {
        Self::start_with_stream(initial, EventStreamConfig::default()).await
    }

    /// Bind an ephemeral port and serve a configured synthetic event stream.
    pub async fn start_with_stream(initial: RpcFault, stream: EventStreamConfig) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("failed to bind mock RPC listener");
        let addr = listener.local_addr().expect("failed to get local addr");
        let url = format!("http://{}", addr);

        let fault = FaultHandle::new(initial);
        let fault_for_loop = fault.clone();

        let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
        let vectors = Arc::new(load_oracle_vectors());
        let stream_state = Arc::new(EventStreamState::new(stream));
        let stream_for_loop = Arc::clone(&stream_state);

        let handle = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut shutdown_rx => break,
                    result = listener.accept() => {
                        if let Ok((mut socket, _)) = result {
                            let vectors = Arc::clone(&vectors);
                            let fault = fault_for_loop.clone();
                            let stream = Arc::clone(&stream_for_loop);
                            tokio::spawn(async move {
                                let mut buf = [0u8; 4096];
                                let _ = socket.read(&mut buf).await;
                                let request = String::from_utf8_lossy(&buf);
                                fault.record_request();
                                let mode = fault.get().await;
                                match mode {
                                    RpcFault::None => {}
                                    RpcFault::Latency(d) => {
                                        fault.record_fault();
                                        tokio::time::sleep(d).await;
                                    }
                                    RpcFault::ConnectionReset => {
                                        fault.record_fault();
                                        // Drop the socket without writing a response.
                                        let _ = socket.shutdown().await;
                                        return;
                                    }
                                    RpcFault::Throttle => {
                                        fault.record_fault();
                                        let body = r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32005,"message":"throttled"}}"#;
                                        let response = format!(
                                            "HTTP/1.1 429 Too Many Requests\r\n\
                                             Content-Type: application/json\r\n\
                                             Content-Length: {}\r\n\
                                             Connection: close\r\n\
                                             \r\n\
                                             {}",
                                            body.len(),
                                            body
                                        );
                                        let _ = socket.write_all(response.as_bytes()).await;
                                        let _ = socket.shutdown().await;
                                        return;
                                    }
                                }
                                let body = match select_vector(&request, &vectors) {
                                    Some(vector) => serde_json::json!({
                                        "jsonrpc": "2.0",
                                        "id": 1,
                                        "result": vector.raw_response,
                                    })
                                    .to_string(),
                                    None => match select_event_page(&request, &stream) {
                                        Some(result) => serde_json::json!({
                                            "jsonrpc": "2.0",
                                            "id": 1,
                                            "result": result,
                                        })
                                        .to_string(),
                                        None => {
                                            r#"{"jsonrpc":"2.0","id":1,"result":{"status":"healthy"}}"#
                                                .to_string()
                                        }
                                    },
                                };
                                let response = format!(
                                    "HTTP/1.1 200 OK\r\n\
                                     Content-Type: application/json\r\n\
                                     Content-Length: {}\r\n\
                                     Connection: close\r\n\
                                     \r\n\
                                     {}",
                                    body.len(),
                                    body
                                );
                                let _ = socket.write_all(response.as_bytes()).await;
                                let _ = socket.shutdown().await;
                            });
                        }
                    }
                }
            }
        });

        Self {
            url,
            shutdown_tx,
            handle,
            fault,
            stream: stream_state,
        }
    }

    /// Obtain a handle to mutate fault mode while the server is running.
    pub fn fault_handle(&self) -> FaultHandle {
        self.fault.clone()
    }

    /// Number of `getEvents` pages served since the server started.
    pub fn pages_served(&self) -> u64 {
        self.stream.pages_served()
    }

    /// Total number of synthetic events the configured stream will serve.
    pub fn total_events(&self) -> usize {
        self.stream.config.total_events()
    }

    /// Serve a specific archived vector by id, regardless of request body.
    ///
    /// Used by regression tests that need deterministic, offline provider
    /// responses. Returns the vector's expected normalized value.
    pub fn expected_normalized(&self, id: &str) -> Option<serde_json::Value> {
        load_oracle_vectors()
            .into_iter()
            .find(|vector| vector.id == id)
            .map(|vector| vector.expected_normalized)
    }

    /// Base URL to assign to [`crate::config::Config::stellar_rpc_url`].
    pub fn url(&self) -> String {
        self.url.clone()
    }

    /// Stop the accept loop and wait for the background task to exit.
    pub async fn shutdown(self) {
        let _ = self.shutdown_tx.send(());
        let _ = self.handle.await;
    }
}

/// Match an incoming JSON-RPC request against archived vectors by `method`.
///
/// Requests that do not name a known vector fall back to the health payload so
/// existing probes keep working.
fn select_vector(request: &str, vectors: &[OracleVector]) -> Option<&OracleVector> {
    let parsed: serde_json::Value = serde_json::from_str(request).ok()?;
    let method = parsed.get("method")?.as_str()?;
    vectors.iter().find(|vector| {
        vector
            .raw_response
            .get("method")
            .and_then(|value| value.as_str())
            == Some(method)
    })
}

/// Serve a page of the synthetic event stream for `getEvents` requests.
///
/// The cursor is taken from `params.cursor` (or `params.fromLedger`), defaulting
/// to the stream's first ledger. Returns `None` for any other method so the
/// caller can fall back to the health payload.
fn select_event_page(request: &str, stream: &EventStreamState) -> Option<serde_json::Value> {
    let parsed: serde_json::Value = serde_json::from_str(request).ok()?;
    let method = parsed.get("method")?.as_str()?;
    if method != "getEvents" {
        return None;
    }
    let params = parsed.get("params");
    let from_ledger = params
        .and_then(|p| p.get("cursor").or_else(|| p.get("fromLedger")))
        .and_then(|v| v.as_u64())
        .map(|v| v as u32)
        .unwrap_or(stream.config.start_ledger);

    let (events, next_cursor) = stream.page(from_ledger);
    Some(serde_json::json!({
        "events": events,
        "cursor": next_cursor,
        "startLedger": stream.config.start_ledger,
        "endLedger": stream.config.end_ledger,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn mock_rpc_responds_to_health_probe() {
        let mock = MockRpcServer::start().await;
        let client = reqwest::Client::new();
        let response = client
            .post(mock.url())
            .json(&serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "getHealth"
            }))
            .send()
            .await
            .expect("request should succeed");

        assert!(response.status().is_success());
        mock.shutdown().await;
    }

    #[test]
    fn archived_vectors_cover_all_categories() {
        let vectors = load_oracle_vectors();
        assert!(!vectors.is_empty(), "vector corpus must not be empty");
        for category in ["valid", "stale", "malformed", "boundary"] {
            assert!(
                vectors.iter().any(|vector| vector.category == category),
                "missing archived vector for category: {category}"
            );
        }
        for vector in &vectors {
            assert!(
                !vector.provenance.is_empty(),
                "vector {} must record redacted provenance",
                vector.id
            );
        }
    }

    #[tokio::test]
    async fn mock_rpc_serves_archived_vector_offline() {
        let mock = MockRpcServer::start().await;
        let vectors = load_oracle_vectors();
        let vector = vectors
            .iter()
            .find(|vector| vector.category == "valid")
            .expect("valid vector must exist");

        let client = reqwest::Client::new();
        let response = client
            .post(mock.url())
            .json(&serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": vector
                    .raw_response
                    .get("method")
                    .and_then(|value| value.as_str())
                    .unwrap_or("getHealth")
            }))
            .send()
            .await
            .expect("request should succeed");

        assert!(response.status().is_success());
        let body: serde_json::Value = response.json().await.expect("valid JSON body");
        assert_eq!(
            body.get("result"),
            Some(&vector.raw_response),
            "mock must return the archived raw response"
        );
        assert_eq!(
            mock.expected_normalized(&vector.id),
            Some(vector.expected_normalized.clone())
        );
        mock.shutdown().await;
    }

    #[tokio::test]
    async fn mock_rpc_injects_latency() {
        let mock = MockRpcServer::start_with_fault(RpcFault::Latency(Duration::from_millis(50))).await;
        let client = reqwest::Client::new();
        let start = std::time::Instant::now();
        let response = client
            .post(mock.url())
            .json(&serde_json::json!({"jsonrpc":"2.0","id":1,"method":"getHealth"}))
            .send()
            .await
            .expect("request should succeed");
        assert!(response.status().is_success());
        assert!(start.elapsed() >= Duration::from_millis(50));
        mock.shutdown().await;
    }

    #[tokio::test]
    async fn mock_rpc_throttles_then_recovers() {
        let mock = MockRpcServer::start_with_fault(RpcFault::Throttle).await;
        let fault = mock.fault_handle();
        let client = reqwest::Client::new();

        let throttled = client
            .post(mock.url())
            .json(&serde_json::json!({"jsonrpc":"2.0","id":1,"method":"getHealth"}))
            .send()
            .await
            .expect("request should complete");
        assert_eq!(throttled.status(), reqwest::StatusCode::TOO_MANY_REQUESTS);

        fault.set(RpcFault::None).await;
        let recovered = client
            .post(mock.url())
            .json(&serde_json::json!({"jsonrpc":"2.0","id":1,"method":"getHealth"}))
            .send()
            .await
            .expect("request should succeed");
        assert!(recovered.status().is_success());
        mock.shutdown().await;
    }

    #[tokio::test]
    async fn mock_rpc_resets_connection() {
        let mock = MockRpcServer::start_with_fault(RpcFault::ConnectionReset).await;
        let client = reqwest::Client::new();
        let result = client
            .post(mock.url())
            .json(&serde_json::json!({"jsonrpc":"2.0","id":1,"method":"getHealth"}))
            .send()
            .await;
        assert!(result.is_err());
        mock.shutdown().await;
    }

    #[tokio::test]
    async fn mock_rpc_tracks_fault_counters_and_recovers() {
        let mock = MockRpcServer::start_with_fault(RpcFault::ConnectionReset).await;
        let fault = mock.fault_handle();
        let client = reqwest::Client::new();

        for _ in 0..3 {
            let result = client
                .post(mock.url())
                .json(&serde_json::json!({"jsonrpc":"2.0","id":1,"method":"getHealth"}))
                .send()
                .await;
            assert!(result.is_err(), "connection reset must fail the request");
        }
        assert_eq!(fault.requests_seen(), 3);
        assert_eq!(fault.faults_injected(), 3);

        fault.recover().await;
        assert_eq!(fault.get().await, RpcFault::None);
        let recovered = client
            .post(mock.url())
            .json(&serde_json::json!({"jsonrpc":"2.0","id":1,"method":"getHealth"}))
            .send()
            .await
            .expect("request should succeed after recovery");
        assert!(recovered.status().is_success());
        assert_eq!(fault.requests_seen(), 4);
        assert_eq!(fault.faults_injected(), 3, "recovered request is not a fault");

        fault.reset_counters();
        assert_eq!(fault.requests_seen(), 0);
        assert_eq!(fault.faults_injected(), 0);
        mock.shutdown().await;
    }

    #[tokio::test]
    async fn mock_rpc_combined_outage_modes_are_deterministic() {
        let mock = MockRpcServer::start_with_fault(RpcFault::Throttle).await;
        let fault = mock.fault_handle();
        let client = reqwest::Client::new();
        let payload = serde_json::json!({"jsonrpc":"2.0","id":1,"method":"getHealth"});

        // Throttle phase.
        let throttled = client
            .post(mock.url())
            .json(&payload)
            .send()
            .await
            .expect("request should complete");
        assert_eq!(throttled.status(), reqwest::StatusCode::TOO_MANY_REQUESTS);

        // Latency phase.
        fault.set(RpcFault::Latency(Duration::from_millis(30))).await;
        let start = std::time::Instant::now();
        let delayed = client
            .post(mock.url())
            .json(&payload)
            .send()
            .await
            .expect("request should succeed");
        assert!(delayed.status().is_success());
        assert!(start.elapsed() >= Duration::from_millis(30));

        // Reset phase.
        fault.set(RpcFault::ConnectionReset).await;
        let reset = client.post(mock.url()).json(&payload).send().await;
        assert!(reset.is_err());

        // Recovery phase.
        fault.recover().await;
        let recovered = client
            .post(mock.url())
            .json(&payload)
            .send()
            .await
            .expect("request should succeed");
        assert!(recovered.status().is_success());

        assert_eq!(fault.requests_seen(), 4);
        assert_eq!(fault.faults_injected(), 3);
        mock.shutdown().await;
    }

    #[tokio::test]
    async fn mock_rpc_serves_multi_day_event_stream_without_loss() {
        let config = EventStreamConfig {
            start_ledger: 100,
            end_ledger: 100 + 3 * 24 * 60 - 1, // three days of ledgers
            events_per_ledger: 2,
            page_size: 500,
        };
        let expected_total = config.total_events();
        let mock = MockRpcServer::start_with_stream(RpcFault::None, config.clone()).await;
        assert_eq!(mock.total_events(), expected_total);

        let client = reqwest::Client::new();
        let mut cursor = Some(config.start_ledger);
        let mut seen = Vec::new();
        let mut last_ledger = 0u32;

        while let Some(from) = cursor {
            let response = client
                .post(mock.url())
                .json(&serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "getEvents",
                    "params": { "cursor": from }
                }))
                .send()
                .await
                .expect("request should succeed");
            assert!(response.status().is_success());
            let body: serde_json::Value = response.json().await.expect("valid JSON body");
            let result = body.get("result").expect("result present");
            let events = result
                .get("events")
                .and_then(|v| v.as_array())
                .expect("events array");
            for event in events {
                let ledger = event
                    .get("ledger")
                    .and_then(|v| v.as_u64())
                    .expect("ledger present") as u32;
                assert!(
                    ledger >= last_ledger,
                    "ledgers must be monotonic: {ledger} < {last_ledger}"
                );
                last_ledger = ledger;
                seen.push(event.get("id").and_then(|v| v.as_str()).unwrap().to_string());
            }
            cursor = result
                .get("cursor")
                .and_then(|v| v.as_u64())
                .map(|v| v as u32);
        }

        assert_eq!(seen.len(), expected_total, "no events may be lost");
        let unique: std::collections::HashSet<_> = seen.iter().collect();
        assert_eq!(unique.len(), expected_total, "no duplicate events");
        assert_eq!(last_ledger, config.end_ledger);
        assert!(mock.pages_served() >= 1);
        mock.shutdown().await;
    }

    #[tokio::test]
    async fn mock_rpc_event_stream_recovers_after_fault_and_restart() {
        let config = EventStreamConfig {
            start_ledger: 1,
            end_ledger: 50,
            events_per_ledger: 1,
            page_size: 10,
        };
        let mock = MockRpcServer::start_with_stream(RpcFault::Throttle, config.clone()).await;
        let fault = mock.fault_handle();
        let client = reqwest::Client::new();

        // First page is throttled.
        let throttled = client
            .post(mock.url())
            .json(&serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "getEvents",
                "params": { "cursor": 1 }
            }))
            .send()
            .await
            .expect("request should complete");
        assert_eq!(throttled.status(), reqwest::StatusCode::TOO_MANY_REQUESTS);

        // Recover and fetch the first page.
        fault.set(RpcFault::None).await;
        let first: serde_json::Value = client
            .post(mock.url())
            .json(&serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "getEvents",
                "params": { "cursor": 1 }
            }))
            .send()
            .await
            .expect("request should succeed")
            .json()
            .await
            .expect("valid JSON body");
        let cursor = first["result"]["cursor"].as_u64().expect("cursor present") as u32;
        assert_eq!(cursor, 11, "cursor must advance past the served page");

        // Simulate a restart: shut down and start a fresh server, then resume
        // from the persisted cursor. No events before the cursor are replayed.
        mock.shutdown().await;
        let restarted = MockRpcServer::start_with_stream(RpcFault::None, config.clone()).await;
        let resumed: serde_json::Value = client
            .post(restarted.url())
            .json(&serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "getEvents",
                "params": { "cursor": cursor }
            }))
            .send()
            .await
            .expect("request should succeed")
            .json()
            .await
            .expect("valid JSON body");
        let events = resumed["result"]["events"].as_array().expect("events array");
        let first_ledger = events[0]["ledger"].as_u64().expect("ledger present") as u32;
        assert_eq!(first_ledger, cursor, "resume must start at the persisted cursor");
        restarted.shutdown().await;
    }
}
