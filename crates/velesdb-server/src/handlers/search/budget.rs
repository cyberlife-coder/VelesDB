//! The time a search request gives itself, its `timeout_ms`.

use std::future::Future;
use std::time::{Duration, Instant};

use velesdb_core::{error::TimeoutBudget, Error, GuardRailKind};

/// A request's `timeout_ms`, counted from the moment its handler starts: the
/// read gate and the search spend the same one.
pub(super) struct RequestBudget {
    /// `None` when the request sets no `timeout_ms`, or sets `0`.
    asked: Option<Duration>,
    started: Instant,
}

impl RequestBudget {
    /// The budget of a request that starts now. `asked_ms` of `None` or `0`
    /// is a request with none of its own.
    pub(super) fn start(asked_ms: Option<u64>) -> Self {
        Self {
            asked: asked_ms.filter(|ms| *ms > 0).map(Duration::from_millis),
            started: Instant::now(),
        }
    }

    /// Waits for the read gate no longer than the budget.
    ///
    /// # Errors
    ///
    /// The gate's refusal, or a client timeout (`408`) when the gate has not
    /// answered in time. The timeout is the request's own whatever the
    /// collection's limit is: nothing is known of the collection yet.
    pub(super) async fn await_gate<T>(
        &self,
        gate: impl Future<Output = velesdb_core::Result<T>>,
    ) -> velesdb_core::Result<T> {
        let (Some(asked), Some(left)) = (self.asked, self.left()) else {
            return gate.await;
        };
        tokio::time::timeout(left, gate).await.unwrap_or_else(|_| {
            Err(Error::GuardRail {
                kind: GuardRailKind::Timeout(TimeoutBudget::Client),
                message: format!(
                    "The read gate did not answer within the requested timeout of {}ms.",
                    asked.as_millis()
                ),
            })
        })
    }

    /// The timer of a search that may run for `limit_ms`: that long, or what
    /// is left of the budget when that is less. At least 1 ms, since `0`
    /// means no timer.
    pub(super) fn search_timer_ms(&self, limit_ms: Option<u64>) -> Option<u64> {
        let left = self
            .left()
            .map(|left| u64::try_from(left.as_millis()).unwrap_or(u64::MAX).max(1));
        limit_ms.map(|limit| left.map_or(limit, |left| limit.min(left)))
    }

    fn left(&self) -> Option<Duration> {
        self.asked
            .map(|asked| asked.saturating_sub(self.started.elapsed()))
    }
}

#[cfg(test)]
#[path = "budget_tests.rs"]
mod tests;
