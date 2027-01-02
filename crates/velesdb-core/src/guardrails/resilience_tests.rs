//! Tests for `RateLimiter` and `CircuitBreaker` resilience primitives.

use super::resilience::{CircuitBreaker, CircuitState, RateLimiter};
use crate::error::{Error, GuardRailKind, TimeoutBudget};
use crate::guardrails::limits::GuardRailViolation;

// ─────────────────────────────────────────────────────────────────────────────
// RateLimiter
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn rate_limiter_allows_within_limit() {
    let limiter = RateLimiter::new(10);
    // First 10 requests should succeed (initial bucket = limit)
    for i in 0..10 {
        assert!(
            limiter.check("client-a").is_ok(),
            "request {i} should be allowed"
        );
    }
}

#[test]
fn rate_limiter_rejects_over_limit() {
    let limiter = RateLimiter::new(3);
    // Exhaust all 3 tokens
    for _ in 0..3 {
        limiter.check("client-b").expect("should be allowed");
    }
    // 4th request should be rejected
    let result = limiter.check("client-b");
    assert!(result.is_err());
    match result.unwrap_err() {
        GuardRailViolation::RateLimitExceeded { limit_qps } => {
            assert_eq!(limit_qps, 3);
        }
        other => panic!("expected RateLimitExceeded, got: {other}"),
    }
}

#[test]
fn rate_limiter_isolates_clients() {
    let limiter = RateLimiter::new(2);
    // Exhaust client-a
    limiter.check("client-a").unwrap();
    limiter.check("client-a").unwrap();
    assert!(limiter.check("client-a").is_err());

    // client-b should still have tokens
    assert!(limiter.check("client-b").is_ok());
}

#[test]
fn rate_limiter_bounds_client_map_under_id_rotation() {
    use crate::guardrails::resilience::MAX_TRACKED_CLIENTS;

    let limiter = RateLimiter::new(10);

    // Simulate an attacker rotating client_id on every request: insert far
    // more distinct clients than the cap. The map must never exceed the cap
    // (regression #907 — previously unbounded → OOM).
    let total = MAX_TRACKED_CLIENTS + 500;
    for i in 0..total {
        let _ = limiter.check(&format!("attacker-{i}"));
        assert!(
            limiter.tracked_clients() <= MAX_TRACKED_CLIENTS,
            "client map exceeded cap at iteration {i}: {}",
            limiter.tracked_clients()
        );
    }
    assert_eq!(limiter.tracked_clients(), MAX_TRACKED_CLIENTS);

    // An active client is still correctly rate-limited: exhaust its tokens and
    // confirm the next request is rejected.
    for _ in 0..10 {
        let _ = limiter.check("active");
    }
    assert!(
        limiter.check("active").is_err(),
        "active client should be rate-limited after exhausting tokens"
    );
}

#[test]
fn rate_limiter_bounded_eviction_under_low_qps_rotation() {
    use crate::guardrails::resilience::MAX_TRACKED_CLIENTS;

    // Low QPS is the worst case for eviction (#907 follow-up DoS): every fresh
    // client immediately spends its single token and stays NON-idle for ~1s,
    // so the old code took the LRU branch and scanned ALL 100k buckets under
    // the write lock on every new-client request. The new code samples a
    // bounded constant number of buckets, so this loop completes quickly and
    // the map stays bounded even though no bucket is ever idle in the window.
    let limiter = RateLimiter::new(1);

    let total = MAX_TRACKED_CLIENTS + 500;
    for i in 0..total {
        let _ = limiter.check(&format!("rot-{i}"));
        assert!(
            limiter.tracked_clients() <= MAX_TRACKED_CLIENTS,
            "client map exceeded cap at iteration {i}: {}",
            limiter.tracked_clients()
        );
    }
    assert_eq!(limiter.tracked_clients(), MAX_TRACKED_CLIENTS);

    // Correctness under eviction pressure: a re-used (already-tracked) id must
    // still hit its existing bucket and stay throttled — an attacker cannot
    // reset their own limit by forcing eviction of other buckets. With qps=1
    // the very first request spends the only token, so the immediate second
    // request for the same id is rejected.
    assert!(limiter.check("victim").is_ok(), "first token available");
    assert!(
        limiter.check("victim").is_err(),
        "re-used id must remain throttled (no self-reset via eviction)"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// CircuitBreaker: state transitions
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn circuit_starts_closed() {
    let cb = CircuitBreaker::new(3, 60);
    assert_eq!(cb.state(), CircuitState::Closed);
    assert!(cb.check().is_ok());
}

#[test]
fn circuit_opens_after_failure_threshold() {
    let cb = CircuitBreaker::new(3, 60);

    cb.record_failure();
    assert_eq!(cb.state(), CircuitState::Closed);
    cb.record_failure();
    assert_eq!(cb.state(), CircuitState::Closed);
    cb.record_failure();
    // 3 failures with threshold=3 should open
    assert_eq!(cb.state(), CircuitState::Open);
}

#[test]
fn circuit_open_rejects_requests() {
    let cb = CircuitBreaker::new(1, 9999);
    cb.record_failure(); // threshold=1 => opens immediately
    assert_eq!(cb.state(), CircuitState::Open);

    let result = cb.check();
    assert!(result.is_err());
    match result.unwrap_err() {
        GuardRailViolation::CircuitOpen {
            recovery_in_seconds,
        } => {
            assert!(recovery_in_seconds > 0);
        }
        other => panic!("expected CircuitOpen, got: {other}"),
    }
}

#[test]
fn circuit_success_resets_failure_count() {
    let cb = CircuitBreaker::new(3, 60);
    cb.record_failure();
    cb.record_failure();
    // 2 failures, then success resets
    cb.record_success();
    assert_eq!(cb.state(), CircuitState::Closed);

    // Should need 3 more failures to open
    cb.record_failure();
    cb.record_failure();
    assert_eq!(cb.state(), CircuitState::Closed);
    cb.record_failure();
    assert_eq!(cb.state(), CircuitState::Open);
}

#[test]
fn circuit_halfopen_success_closes() {
    let cb = CircuitBreaker::new(1, 0); // recovery_seconds=0 => immediate
    cb.record_failure();
    assert_eq!(cb.state(), CircuitState::Open);

    // With recovery_seconds=0, check() transitions to HalfOpen
    assert!(cb.check().is_ok());
    assert_eq!(cb.state(), CircuitState::HalfOpen);

    // A success in HalfOpen should close the circuit
    cb.record_success();
    assert_eq!(cb.state(), CircuitState::Closed);
}

#[test]
fn circuit_halfopen_failure_reopens() {
    let cb = CircuitBreaker::new(1, 0);
    cb.record_failure();
    assert_eq!(cb.state(), CircuitState::Open);

    // Transition to HalfOpen
    assert!(cb.check().is_ok());
    assert_eq!(cb.state(), CircuitState::HalfOpen);

    // Failure in HalfOpen should reopen
    cb.record_failure();
    assert_eq!(cb.state(), CircuitState::Open);
}

/// A request admitted before the trip can succeed after it and reset the
/// failure count while the breaker is `Open`. The half-open probe's failure
/// must still reopen: with a threshold above 1 it used to be counted as the
/// first failure of a fresh window, leaving the breaker half-open — a state
/// in which `check()` admits every request.
#[test]
fn circuit_halfopen_failure_reopens_after_late_success() {
    let cb = CircuitBreaker::new(3, 0);
    for _ in 0..3 {
        cb.record_failure();
    }
    assert_eq!(cb.state(), CircuitState::Open);

    // The in-flight request from before the trip completes.
    cb.record_success();
    assert_eq!(
        cb.state(),
        CircuitState::Open,
        "a success does not close an open breaker"
    );

    assert!(cb.check().is_ok());
    assert_eq!(cb.state(), CircuitState::HalfOpen);

    cb.record_failure();
    assert_eq!(cb.state(), CircuitState::Open);
}

// ─────────────────────────────────────────────────────────────────────────────
// Regression: CircuitBreaker lock-order (ABBA deadlock)
// ─────────────────────────────────────────────────────────────────────────────

/// `check()` and `record_failure()` used to take the breaker's two locks in
/// opposite orders — `check` held `opened_at` (read) while asking for `state`
/// (write), `record_failure` held `state` (write) while asking for `opened_at`
/// (write). Both are called on every query by the pipeline, so a breaker that
/// is `Open` under concurrent load could deadlock: each thread holds what the
/// other waits for.
///
/// The two values now live under one lock, so the ordering cannot conflict.
/// This test hammers both paths from several threads and fails on a watchdog
/// timeout rather than hanging the suite if the ordering is ever reintroduced.
#[test]
fn circuit_breaker_concurrent_check_and_failure_make_progress() {
    use std::sync::mpsc;
    use std::sync::Arc;
    use std::thread;
    use std::time::Duration;

    // threshold 1 + recovery 0 keeps the breaker cycling through the exact
    // transition that used to nest the locks (Open -> HalfOpen in `check`,
    // -> Open again in `record_failure`).
    let cb = Arc::new(CircuitBreaker::new(1, 0));
    cb.record_failure();
    assert_eq!(cb.state(), CircuitState::Open, "precondition: breaker open");

    let (tx, rx) = mpsc::channel();
    let mut handles = Vec::new();
    for t in 0..4 {
        let cb = Arc::clone(&cb);
        let tx = tx.clone();
        handles.push(thread::spawn(move || {
            for _ in 0..2_000 {
                if t % 2 == 0 {
                    let _ = cb.check();
                } else {
                    cb.record_failure();
                }
            }
            // Only reached if no thread is wedged on a lock.
            let _ = tx.send(t);
        }));
    }
    drop(tx);

    for _ in 0..4 {
        rx.recv_timeout(Duration::from_secs(30))
            .expect("circuit breaker deadlocked: a worker never finished (lock-order regression)");
    }
    for h in handles {
        h.join().expect("worker panicked");
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Runtime reconfiguration (`PUT /guardrails`, `Database::update_guardrails`)
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn rate_limiter_set_limit_qps_applies_to_a_new_client() {
    let limiter = RateLimiter::new(100);
    limiter.set_limit_qps(1);
    // A new client's bucket starts at the *new* limit: one token, not 100.
    limiter
        .check("fresh")
        .expect("first request within the new limit");
    match limiter.check("fresh") {
        Err(GuardRailViolation::RateLimitExceeded { limit_qps }) => assert_eq!(limit_qps, 1),
        other => panic!("expected RateLimitExceeded at the new limit, got {other:?}"),
    }
}

#[test]
fn rate_limiter_set_limit_qps_caps_an_existing_bucket() {
    let limiter = RateLimiter::new(100);
    limiter
        .check("warm")
        .expect("seed the bucket at 100 tokens");
    limiter.set_limit_qps(1);
    // The refill clamps the 99 banked tokens to the new ceiling of 1.
    limiter.check("warm").expect("one token survives the clamp");
    assert!(
        limiter.check("warm").is_err(),
        "a lowered limit must not be bypassed by tokens banked under the old one"
    );
}

#[test]
fn circuit_reconfigure_lowers_the_threshold_without_resetting_state() {
    let cb = CircuitBreaker::new(5, 60);
    cb.record_failure();
    cb.record_failure();
    cb.reconfigure(3, 60);
    assert_eq!(
        cb.state(),
        CircuitState::Closed,
        "reconfiguring never trips"
    );
    // The two failures already counted still count toward the new threshold.
    cb.record_failure();
    assert_eq!(cb.state(), CircuitState::Open);
}

#[test]
fn circuit_reconfigure_recovery_applies_to_an_open_breaker() {
    let cb = CircuitBreaker::new(1, 9_999);
    cb.record_failure();
    assert!(cb.check().is_err(), "precondition: open for 9 999 s");
    cb.reconfigure(1, 0);
    assert!(
        cb.check().is_ok(),
        "a shortened recovery lets the probe through"
    );
    assert_eq!(cb.state(), CircuitState::HalfOpen);
}

// ─────────────────────────────────────────────────────────────────────────────
// CircuitBreaker::record_error: only engine failures count
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn circuit_record_error_ignores_caller_errors() {
    let cb = CircuitBreaker::new(2, 60);
    for _ in 0..10 {
        cb.record_error(&Error::GraphNotSupported("ORDER BY d".into()));
        cb.record_error(&Error::Query("[V015] ORDER BY COUNT(*)".into()));
    }
    assert_eq!(cb.state(), CircuitState::Closed);
    assert!(cb.check().is_ok());
}

#[test]
fn circuit_record_error_counts_engine_failures() {
    let cb = CircuitBreaker::new(2, 60);
    cb.record_error(&Error::Io(std::io::Error::other("disk gone")));
    assert_eq!(cb.state(), CircuitState::Closed);
    cb.record_error(&guard_rail(GuardRailKind::Timeout(
        TimeoutBudget::Configured,
    )));
    assert_eq!(cb.state(), CircuitState::Open);
}

/// One damaged row fails every query that reads it. Were it counted, five of
/// them would refuse the rows beside it to everyone.
#[test]
fn circuit_record_error_ignores_stored_bytes_that_do_not_decode() {
    use std::io::ErrorKind;

    let cb = CircuitBreaker::new(2, 60);
    for kind in [ErrorKind::InvalidData, ErrorKind::UnexpectedEof] {
        for _ in 0..5 {
            cb.record_error(&Error::Io(std::io::Error::new(kind, "one row")));
        }
    }
    assert_eq!(cb.failure_count(), 0);
    cb.record_error(&Error::Io(std::io::Error::from_raw_os_error(5)));
    assert_eq!(cb.failure_count(), 1, "the system's failure counts");
}

fn guard_rail(kind: GuardRailKind) -> Error {
    Error::GuardRail {
        kind,
        message: format!("{kind:?}"),
    }
}

#[test]
fn circuit_record_error_ignores_the_callers_guard_rails_and_its_own_refusal() {
    let cb = CircuitBreaker::new(2, 60);
    for kind in [
        GuardRailKind::Timeout(TimeoutBudget::Client),
        GuardRailKind::Cardinality,
        GuardRailKind::Depth,
        GuardRailKind::Capacity,
        GuardRailKind::RateLimit,
        GuardRailKind::CircuitOpen,
    ] {
        for _ in 0..5 {
            cb.record_error(&guard_rail(kind));
        }
        assert_eq!(cb.failure_count(), 0, "{kind:?} must not count");
    }
    assert_eq!(cb.state(), CircuitState::Closed);
    cb.record_error(&guard_rail(GuardRailKind::Memory));
    assert_eq!(
        cb.failure_count(),
        1,
        "the memory budget is load and counts"
    );
}

#[test]
fn circuit_caller_error_while_half_open_leaves_it_half_open() {
    // The probe a half-open breaker lets through fails on the caller's
    // mistake: that says nothing about the engine, so the breaker neither
    // reopens nor closes, and the count it reopens on is unchanged.
    let cb = CircuitBreaker::new(2, 0);
    cb.record_error(&Error::Storage("short write".into()));
    cb.record_error(&Error::Storage("short write".into()));
    assert_eq!(cb.state(), CircuitState::Open);
    assert!(cb.check().is_ok(), "recovery 0 s: the probe is let through");
    assert_eq!(cb.state(), CircuitState::HalfOpen);
    let counted = cb.failure_count();

    cb.record_error(&Error::Query("typo".into()));
    cb.record_error(&guard_rail(GuardRailKind::Timeout(TimeoutBudget::Client)));

    assert_eq!(cb.state(), CircuitState::HalfOpen);
    assert_eq!(cb.failure_count(), counted);
}

#[test]
fn circuit_record_error_does_not_reset_engine_failures_between_caller_errors() {
    // A caller error is no evidence of health: it neither counts nor clears
    // the engine failures already counted.
    let cb = CircuitBreaker::new(2, 60);
    cb.record_error(&Error::Storage("short write".into()));
    cb.record_error(&Error::Query("typo".into()));
    cb.record_error(&Error::Storage("short write".into()));
    assert_eq!(cb.state(), CircuitState::Open);
}
