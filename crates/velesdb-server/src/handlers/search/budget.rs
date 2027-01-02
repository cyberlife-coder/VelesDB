//! The time a search request gives itself, its `timeout_ms`.

use std::future::Future;
use std::time::{Duration, Instant};

use velesdb_core::{error::TimeoutBudget, Error, GuardRailKind, QueryLimits};

/// A request's `timeout_ms`, which the read gate and the search share. The
/// server's own limit is the search's alone: it says how long the engine may
/// work, not how long the gate may think.
pub(super) struct RequestBudget {
    /// `0` when the request leaves the search the server's limit.
    asked_ms: u64,
    /// What was waited for so far, in whole milliseconds.
    used_ms: u64,
}

impl RequestBudget {
    pub(super) fn new(asked_ms: Option<u64>) -> Self {
        Self {
            asked_ms: asked_ms.unwrap_or_default(),
            used_ms: 0,
        }
    }

    /// Waits for `step` at most `ms`, without end for `None`, and takes the
    /// wait off the budget. `Err` is the time given to a step that took more.
    async fn wait<T>(&mut self, ms: Option<u64>, step: impl Future<Output = T>) -> Result<T, u64> {
        let started = Instant::now();
        let done = match ms {
            None => Ok(step.await),
            Some(ms) => tokio::time::timeout(Duration::from_millis(ms), step)
                .await
                .map_err(|_| ms),
        };
        let waited = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.used_ms = self.used_ms.saturating_add(waited);
        done
    }

    /// Waits for the read gate no longer than the budget.
    ///
    /// # Errors
    ///
    /// The gate's refusal, or a client timeout (`408`) when the gate has not
    /// answered in time.
    pub(super) async fn await_gate<T>(
        &mut self,
        gate: impl Future<Output = velesdb_core::Result<T>>,
    ) -> velesdb_core::Result<T> {
        let given = Some(self.asked_ms).filter(|ms| *ms > 0);
        self.wait(given, gate).await.unwrap_or_else(|given_ms| {
            Err(Error::GuardRail {
                kind: GuardRailKind::Timeout(TimeoutBudget::Client),
                message: format!(
                    "The read gate did not answer within the requested timeout of {given_ms}ms."
                ),
            })
        })
    }

    /// Waits for `step`, a part of the search, no longer than
    /// [`Self::search_timer_ms`].
    ///
    /// # Errors
    ///
    /// That time, in milliseconds, for a step that took more.
    pub(super) async fn await_search<T>(
        &mut self,
        limits: &QueryLimits,
        step: impl Future<Output = T>,
    ) -> Result<T, u64> {
        self.wait(self.search_timer_ms(limits), step).await
    }

    /// How long the search may run, `None` without end: what is left of the
    /// budget, never longer than the server's limit
    /// ([`QueryLimits::client_timeout_ms`], which `VelesQL`
    /// `WITH (timeout_ms = N)` reads too). At least 1 ms, since `0` is no
    /// timer.
    fn search_timer_ms(&self, limits: &QueryLimits) -> Option<u64> {
        let left = match self.asked_ms {
            0 => 0,
            asked_ms => asked_ms.saturating_sub(self.used_ms).max(1),
        };
        Some(limits.client_timeout_ms(left)).filter(|ms| *ms > 0)
    }
}

#[cfg(test)]
#[path = "budget_tests.rs"]
mod tests;
