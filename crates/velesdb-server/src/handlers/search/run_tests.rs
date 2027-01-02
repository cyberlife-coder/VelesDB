//! Whose time a search ran out of, when the read gate used some of it, and how
//! each ending is counted.

use std::sync::atomic::AtomicBool;
use std::sync::mpsc::channel;
use std::sync::Arc;
use std::time::Duration;

use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use velesdb_core::collection::VectorCollection;
use velesdb_core::observer::{AccessDecision, QueryAccessContext};
use velesdb_core::{Database, DatabaseObserver, DistanceMetric, ReadGrant};

use super::{SearchCall, SearchOutcome};
use crate::handlers::search::admission::SearchRead;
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
#[allow(clippy::result_large_err, clippy::unnecessary_wraps)] // the signature of a search
fn slow(_: &AppState, _: ReadGrant, _: &VectorCollection) -> SearchOutcome<()> {
    std::thread::sleep(Duration::from_millis(3 * LIMIT_MS));
    Ok(Ok(()))
}

/// A server with one collection, `docs`, whose limit is [`LIMIT_MS`] and whose
/// breaker one failure opens, behind a gate that takes `gate_ms`.
fn server(gate_ms: u64) -> (VectorCollection, Arc<AppState>, tempfile::TempDir) {
    let gate = Arc::new(SlowGate(Duration::from_millis(gate_ms)));
    server_on(|dir| Database::open_with_observer(dir, gate))
}

fn server_on(
    open: impl FnOnce(&std::path::Path) -> velesdb_core::Result<Database>,
) -> (VectorCollection, Arc<AppState>, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("test: dir");
    let db = open(dir.path()).expect("test: open");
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

/// What `search` on `docs` is answered.
async fn answered<F>(state: &Arc<AppState>, timeout_ms: Option<u64>, search: F) -> StatusCode
where
    F: FnOnce(&AppState, ReadGrant, &VectorCollection) -> SearchOutcome<()> + Send + 'static,
{
    let call = SearchCall {
        state,
        headers: &HeaderMap::new(),
        name: "docs",
        read: SearchRead::TEXT,
        timeout_ms,
    };
    let response = call.run(search, |_, ()| ().into_response()).await;
    response.status()
}

/// What a search answers behind a gate that takes `gate_ms`, and whether the
/// breaker is still closed after it.
async fn stopped(gate_ms: u64, timeout_ms: Option<u64>) -> (StatusCode, bool) {
    let (docs, state, _dir) = server(gate_ms);
    let status = answered(&state, timeout_ms, slow).await;
    (status, docs.guard_rails().circuit_breaker.check().is_ok())
}

/// A search that had less than the server's limit says nothing of the
/// engine: the breaker counts none of the time the gate took.
#[tokio::test]
async fn a_slow_gate_does_not_open_the_breaker_of_a_healthy_collection() {
    for timeout_ms in [LIMIT_MS, LIMIT_MS + 50] {
        assert_eq!(
            stopped(LIMIT_MS / 2, Some(timeout_ms)).await,
            (StatusCode::REQUEST_TIMEOUT, true),
            "{timeout_ms}"
        );
    }
}

/// A search that ran as long as the server's limit is the engine's failure,
/// however long the gate took before it, and whether the request gives a time
/// or not.
#[tokio::test]
async fn a_search_as_long_as_the_limit_opens_the_breaker() {
    for (gate_ms, timeout_ms) in [
        (0, Some(60_000)),
        (0, None),
        (LIMIT_MS / 2, Some(60_000)),
        (LIMIT_MS / 2, Some(0)),
        (LIMIT_MS / 2, None),
    ] {
        assert_eq!(
            stopped(gate_ms, timeout_ms).await,
            (StatusCode::SERVICE_UNAVAILABLE, false),
            "{gate_ms} {timeout_ms:?}"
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

    let refusal = answered(&state, Some(0), slow).await;

    raise.await.expect("test: raised");
    assert_eq!(refusal, StatusCode::SERVICE_UNAVAILABLE);
}

/// `0` sets no budget: a gate slower than the server's limit is waited for,
/// and the search still has the whole limit.
#[tokio::test]
async fn the_servers_limit_does_not_count_the_gate() {
    assert_eq!(
        stopped(2 * LIMIT_MS, Some(0)).await,
        (StatusCode::SERVICE_UNAVAILABLE, false)
    );
}

/// A search that no worker takes in time says nothing of the collection: the
/// threads were busy elsewhere, and its breaker stays closed. Nor does it run
/// afterwards, for nobody.
#[test]
fn a_search_no_worker_takes_does_not_open_the_breaker() {
    let mut runtime = tokio::runtime::Builder::new_current_thread();
    runtime.max_blocking_threads(1).enable_time();
    let runtime = runtime.build().expect("test: a runtime");
    // No gate: it would be asked on the thread that is taken.
    let (docs, state, _dir) = server_on(|dir| Database::open(dir));
    let (tell, told) = channel::<()>();
    runtime.block_on(async {
        let (release, hold) = channel::<()>();
        let busy = tokio::task::spawn_blocking(move || {
            let _ = hold.recv();
        });
        for (timeout_ms, status) in [
            (Some(LIMIT_MS / 4), StatusCode::REQUEST_TIMEOUT),
            (None, StatusCode::SERVICE_UNAVAILABLE),
        ] {
            let tell = tell.clone();
            let search = move |_: &AppState, _: ReadGrant, _: &VectorCollection| {
                tell.send(()).expect("test: heard");
                Ok(Ok(()))
            };
            assert_eq!(answered(&state, timeout_ms, search).await, status);
        }
        drop(release);
        busy.await.expect("test: released");
    });
    assert!(docs.guard_rails().circuit_breaker.check().is_ok());
    drop(tell);
    assert!(told.recv().is_err(), "the search ran for nobody");
}

/// Every ending moves one counter, by one.
#[tokio::test]
async fn each_ending_is_counted_once() {
    let fails = |_: &AppState, _: ReadGrant, _: &VectorCollection| {
        Ok(Err(velesdb_core::Error::Internal("test".to_string())))
    };
    let refused = |_: &AppState, _: ReadGrant, _: &VectorCollection| {
        Err(StatusCode::BAD_REQUEST.into_response())
    };
    let panics = |_: &AppState, _: ReadGrant, _: &VectorCollection| panic!("a secret");
    let answers = |_: &AppState, _: ReadGrant, _: &VectorCollection| Ok(Ok(()));
    for (status, counted) in [
        (answer_of(answers).await, [1, 0, 0]),
        (answer_of(fails).await, [0, 1, 0]),
        (answer_of(refused).await, [0, 1, 0]),
        (answer_of(panics).await, [0, 1, 0]),
        (answer_of(slow).await, [0, 1, 0]),
    ] {
        assert_eq!(status.1, counted, "{}", status.0);
    }

    let (docs, state, _dir) = server(0);
    docs.guard_rails().rate_limiter.exhaust("anonymous");
    let status = answered(&state, None, answers).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(counts(&state), [0, 0, 1]);
}

/// A request dropped on the way, its client gone, is counted too.
#[tokio::test]
async fn a_request_whose_client_left_is_counted() {
    let (_docs, state, _dir) = server(0);
    let request = answered(&state, None, slow);
    let gone = tokio::time::timeout(Duration::from_millis(LIMIT_MS / 4), request).await;
    gone.expect_err("test: still searching");
    assert_eq!(counts(&state), [0, 1, 0]);
}

/// What one search on a server of its own is answered, and the counts after.
async fn answer_of<F>(search: F) -> (StatusCode, [u64; 3])
where
    F: FnOnce(&AppState, ReadGrant, &VectorCollection) -> SearchOutcome<()> + Send + 'static,
{
    let (_docs, state, _dir) = server(0);
    let status = answered(&state, None, search).await;
    (status, counts(&state))
}

/// The queries counted: answered, failed, over their rate limit.
fn counts(state: &AppState) -> [u64; 3] {
    let metrics = &state.operational_metrics;
    [
        &metrics.query_successes,
        &metrics.query_errors,
        &metrics.query_rate_limited,
    ]
    .map(|counter| counter.load(std::sync::atomic::Ordering::Relaxed))
}
