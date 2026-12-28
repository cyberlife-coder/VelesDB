//! The time a search request gives itself, its `timeout_ms`.

use std::future::Future;
use std::time::{Duration, Instant};

use velesdb_core::{error::TimeoutBudget, Error, GuardRailKind, QueryLimits};

/// A request's `timeout_ms`, which the read gate and the search share. The
/// server's own limit is the search's alone: it says how long the engine may
/// work, not how long the gate may think.
pub(super) struct RequestBudget {
    /// `None` when the request sets none, `0` when it leaves the search the
    /// server's limit.
    asked_ms: Option<u64>,
    /// What the gate used, in whole milliseconds.
    gate_ms: u64,
}

impl RequestBudget {
    pub(super) const fn new(asked_ms: Option<u64>) -> Self {
        Self {
            asked_ms,
            gate_ms: 0,
        }
    }

    /// Waits for the read gate no longer than the budget, and takes the wait
    /// off it.
    ///
    /// # Errors
    ///
    /// The gate's refusal, or a client timeout (`408`) when the gate has not
    /// answered in time.
    pub(super) async fn await_gate<T>(
        &mut self,
        gate: impl Future<Output = velesdb_core::Result<T>>,
    ) -> velesdb_core::Result<T> {
        let Some(asked_ms) = self.asked_ms.filter(|ms| *ms > 0) else {
            return gate.await;
        };
        let started = Instant::now();
        let answer = tokio::time::timeout(Duration::from_millis(asked_ms), gate).await;
        self.gate_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        answer.unwrap_or_else(|_| {
            Err(Error::GuardRail {
                kind: GuardRailKind::Timeout(TimeoutBudget::Client),
                message: format!(
                    "The read gate did not answer within the requested timeout of {asked_ms}ms."
                ),
            })
        })
    }

    /// How long the search may run, `None` without end: what the gate left of
    /// the budget, never longer than the server's limit
    /// ([`QueryLimits::client_timeout_ms`], which `VelesQL`
    /// `WITH (timeout_ms = N)` reads too). At least 1 ms, since `0` is no
    /// timer. A request that sets no budget runs without a timer here.
    pub(super) fn search_timer_ms(&self, limits: &QueryLimits) -> Option<u64> {
        let left = match self.asked_ms? {
            0 => 0,
            asked_ms => asked_ms.saturating_sub(self.gate_ms).max(1),
        };
        Some(limits.client_timeout_ms(left)).filter(|ms| *ms > 0)
    }
}

#[cfg(test)]
#[path = "budget_tests.rs"]
mod tests;
