//! Production-grade query guard-rails (EPIC-048).
//!
//! This module provides protections against runaway queries:
//! - **Query Timeout**: Maximum execution time (US-001 — already in `SearchConfig`)
//! - **Traversal Depth Limit**: Maximum graph traversal depth (US-002)
//! - **Cardinality Limit**: Maximum intermediate results (US-003)
//! - **Memory Limit**: Memory budget per query (US-004)
//! - **Rate Limiting**: Queries per second per client (US-005)
//! - **Circuit Breaker**: Auto-disable on repeated failures (US-006)
//!
//! The limits, their defaults and [`GuardRailViolation`] build without the
//! `persistence` feature: `velesdb-wasm` bounds its own executor with these
//! numbers and refuses with this error, rather than keeping copies of them.
//! The enforcement machinery — `QueryContext`, the rate limiter and the
//! circuit breaker — reads `std::time::Instant`, which aborts on
//! `wasm32-unknown-unknown`, and stays behind `persistence`.

#[cfg(feature = "persistence")]
mod context;
#[cfg(feature = "persistence")]
pub(crate) use context::ExecutedStrategyCell;
mod limits;
#[cfg(feature = "persistence")]
mod resilience;
#[cfg(feature = "persistence")]
mod result_ceiling;
#[cfg(feature = "persistence")]
pub(crate) use result_ceiling::{
    admit_match_clause, admit_result_rows, admit_statement, admit_statement_rows, aggregate_rows,
    within_ceiling,
};
#[cfg(all(test, feature = "persistence"))]
mod resilience_tests;

#[cfg(all(feature = "persistence", any(test, feature = "test-fault-injection")))]
pub use context::QueryClockSkewGuard;
#[cfg(feature = "persistence")]
pub use context::QueryContext;
pub use limits::{
    GuardRailViolation, QueryLimits, DEFAULT_CIRCUIT_FAILURE_THRESHOLD,
    DEFAULT_CIRCUIT_RECOVERY_SECONDS, DEFAULT_MAX_CARDINALITY, DEFAULT_MAX_DEPTH,
    DEFAULT_MEMORY_LIMIT_BYTES, DEFAULT_RATE_LIMIT_QPS,
};
#[cfg(feature = "persistence")]
#[allow(unused_imports)] // Re-exported for test access
pub(crate) use resilience::CircuitState;
#[cfg(feature = "persistence")]
pub use resilience::{CircuitBreaker, RateLimiter};

/// Global guard-rails manager (EPIC-048).
///
/// Holds query limits behind a [`parking_lot::RwLock`], and a rate limiter
/// and circuit breaker that reconfigure in place, so that
/// `Database::update_guardrails` (REST `PUT /guardrails`) can propagate
/// updated limits to every collection without replacing the `Arc<GuardRails>`.
#[cfg(feature = "persistence")]
#[derive(Debug)]
pub struct GuardRails {
    /// Query limits (behind `RwLock` for runtime updates via REST API).
    limits: parking_lot::RwLock<QueryLimits>,
    /// Rate limiter.
    pub rate_limiter: RateLimiter,
    /// Circuit breaker.
    pub circuit_breaker: CircuitBreaker,
    /// Milliseconds every context this creates adds to its clock (test-only
    /// fault hook; see [`QueryClockSkewGuard`]).
    #[cfg(any(test, feature = "test-fault-injection"))]
    clock_skew_ms: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

#[cfg(feature = "persistence")]
impl GuardRails {
    /// Creates a new guard-rails manager with default configuration.
    #[must_use]
    pub fn new() -> Self {
        Self::with_limits(QueryLimits::default())
    }

    /// Creates a new guard-rails manager with custom limits.
    #[must_use]
    pub fn with_limits(limits: QueryLimits) -> Self {
        Self {
            rate_limiter: RateLimiter::new(limits.rate_limit_qps),
            circuit_breaker: CircuitBreaker::new(
                limits.circuit_failure_threshold,
                limits.circuit_recovery_seconds,
            ),
            limits: parking_lot::RwLock::new(limits),
            #[cfg(any(test, feature = "test-fault-injection"))]
            clock_skew_ms: std::sync::Arc::default(),
        }
    }

    /// The skew [`QueryClockSkewGuard::activate`] sets on this manager.
    #[cfg(any(test, feature = "test-fault-injection"))]
    fn clock_skew(&self) -> std::sync::Arc<std::sync::atomic::AtomicU64> {
        std::sync::Arc::clone(&self.clock_skew_ms)
    }

    /// Creates a query context for tracking execution.
    ///
    /// Snapshots the current limits under a brief read lock so that the
    /// context owns a consistent copy throughout query execution.
    #[must_use]
    pub fn create_context(&self) -> QueryContext {
        let context = QueryContext::new(self.limits.read().clone());
        #[cfg(any(test, feature = "test-fault-injection"))]
        let context = context
            .with_clock_skew_ms(self.clock_skew_ms.load(std::sync::atomic::Ordering::SeqCst));
        context
    }

    /// Returns a snapshot of the current query limits.
    #[must_use]
    pub fn limits(&self) -> QueryLimits {
        self.limits.read().clone()
    }

    /// Updates every limit at runtime (called from `Database::update_guardrails`).
    ///
    /// Replaces the per-query snapshot (depth, cardinality, memory, timeout)
    /// read by the next [`create_context`](Self::create_context), and
    /// reconfigures the rate limiter ([`RateLimiter::set_limit_qps`]) and the
    /// circuit breaker ([`CircuitBreaker::reconfigure`]) in place. Neither is
    /// rebuilt: token buckets and failure counts survive the update, so
    /// changing a limit mid-flight neither clears a throttled client nor
    /// closes a tripped breaker.
    pub fn update_limits(&self, new_limits: &QueryLimits) {
        self.rate_limiter.set_limit_qps(new_limits.rate_limit_qps);
        self.circuit_breaker.reconfigure(
            new_limits.circuit_failure_threshold,
            new_limits.circuit_recovery_seconds,
        );
        *self.limits.write() = new_limits.clone();
    }

    /// Checks all pre-execution guard-rails for a client.
    ///
    /// # Errors
    ///
    /// Returns a guard-rail violation if the circuit breaker is open or the
    /// client exceeds rate limits.
    pub fn pre_check(&self, client_id: &str) -> Result<(), GuardRailViolation> {
        self.circuit_breaker.check()?;
        self.rate_limiter.check(client_id)?;
        Ok(())
    }
}

#[cfg(feature = "persistence")]
impl Default for GuardRails {
    fn default() -> Self {
        Self::new()
    }
}

// Tests moved to guardrails_tests.rs per project rules
