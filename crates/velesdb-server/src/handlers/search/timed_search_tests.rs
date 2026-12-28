//! Whose time a search ran out of, when the read gate used some of it.

use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

use axum::http::{HeaderMap, StatusCode};
use velesdb_core::collection::VectorCollection;
use velesdb_core::observer::{AccessDecision, QueryAccessContext};
use velesdb_core::{Database, DatabaseObserver, DistanceMetric, ReadGrant};

use super::admission::SearchRead;
use super::workers::SearchOutcome;
use crate::types::SearchRequest;
use crate::AppState;

const LIMIT_MS: u64 = 200;

/// A gate that takes its time before it says yes.
struct SlowGate(Duration);

impl DatabaseObserver for SlowGate {
    fn on_query_request(&self, _: &QueryAccessContext) -> velesdb_core::Result<AccessDecision> {
        std::thread::sleep(self.0);
        Ok(AccessDecision::Allow)
    }
}

/// A search slower than the server's limit.
#[allow(clippy::result_large_err)] // the signature of `SearchBody`
fn slow_search(
    state: &AppState,
    grant: ReadGrant,
    docs: &VectorCollection,
    req: &mut SearchRequest,
    quality: Option<velesdb_core::SearchQuality>,
) -> SearchOutcome {
    std::thread::sleep(Duration::from_millis(3 * LIMIT_MS));
    super::execute_search_request(state, grant, docs, req, quality)
}

/// A server with one collection, `docs`, whose limit is [`LIMIT_MS`] and whose
/// breaker one failure opens, behind a gate that takes `gate_ms`.
fn server(gate_ms: u64) -> (VectorCollection, Arc<AppState>, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("test: dir");
    let gate = Arc::new(SlowGate(Duration::from_millis(gate_ms)));
    let db = Database::open_with_observer(dir.path(), gate).expect("test: open");
    db.create_vector_collection("docs", 2, DistanceMetric::Cosine)
        .expect("test: collection");
    let docs = db.get_vector_collection("docs").expect("test: docs");
    let mut limits = docs.guard_rails().limits().with_timeout_ms(LIMIT_MS);
    limits.circuit_failure_threshold = 1;
    docs.guard_rails().update_limits(&limits);
    let state = Arc::new(AppState {
        db,
        onboarding_metrics: crate::OnboardingMetrics::default(),
        ready: AtomicBool::new(true),
        operational_metrics: velesdb_core::metrics::OperationalMetrics::new_arc(),
        query_duration_histogram: Arc::new(velesdb_core::metrics::DurationHistogram::new()),
    });
    (docs, state, dir)
}

/// The status of a search slower than the server's limit; `None` when it came
/// back.
async fn searched(state: &Arc<AppState>, timeout_ms: u64) -> Option<StatusCode> {
    let body = serde_json::json!({"vector": [1.0, 0.0], "timeout_ms": timeout_ms});
    let req: SearchRequest = serde_json::from_value(body).expect("test: a body");
    let read = SearchRead::of(&req);
    let headers = HeaderMap::new();
    let run = super::run_search_body(state, &headers, "docs", &read, req, slow_search);
    run.await.err().map(|refusal| refusal.status())
}

/// What a search answers behind a gate that takes `gate_ms`, and whether the
/// breaker is still closed after it.
async fn stopped(gate_ms: u64, timeout_ms: u64) -> (Option<StatusCode>, bool) {
    let (docs, state, _dir) = server(gate_ms);
    let status = searched(&state, timeout_ms).await;
    (status, docs.guard_rails().circuit_breaker.check().is_ok())
}

/// A search that had less than the server's limit says nothing of the
/// engine: the breaker counts none of the time the gate took.
#[tokio::test]
async fn a_slow_gate_does_not_open_the_breaker_of_a_healthy_collection() {
    for timeout_ms in [LIMIT_MS, LIMIT_MS + 50] {
        assert_eq!(
            stopped(LIMIT_MS / 2, timeout_ms).await,
            (Some(StatusCode::REQUEST_TIMEOUT), true),
            "{timeout_ms}"
        );
    }
}

/// A search that ran as long as the server's limit is the engine's failure,
/// however long the gate took before it.
#[tokio::test]
async fn a_search_as_long_as_the_limit_opens_the_breaker() {
    for (gate_ms, timeout_ms) in [(0, 60_000), (LIMIT_MS / 2, 60_000), (LIMIT_MS / 2, 0)] {
        assert_eq!(
            stopped(gate_ms, timeout_ms).await,
            (Some(StatusCode::SERVICE_UNAVAILABLE), false),
            "{gate_ms} {timeout_ms}"
        );
    }
}

/// The limit a search is stopped under is the one it began with, whatever an
/// operator sets while it runs.
#[tokio::test]
async fn a_limit_changed_while_a_search_runs_is_not_the_one_that_stops_it() {
    let (docs, state, _dir) = server(0);
    let raised = docs.guard_rails().limits().with_timeout_ms(60_000);
    let raise = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(LIMIT_MS / 2)).await;
        docs.guard_rails().update_limits(&raised);
    });

    let refusal = searched(&state, 0).await.expect("stopped");

    raise.await.expect("test: raised");
    assert_eq!(refusal, StatusCode::SERVICE_UNAVAILABLE);
}

/// `0` sets no budget: a gate slower than the server's limit is waited for,
/// and the search still has the whole limit.
#[tokio::test]
async fn the_servers_limit_does_not_count_the_gate() {
    assert_eq!(
        stopped(2 * LIMIT_MS, 0).await,
        (Some(StatusCode::SERVICE_UNAVAILABLE), false)
    );
}
