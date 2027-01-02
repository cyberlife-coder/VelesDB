//! The count of the queries: each once, when it has ended.

use std::sync::Arc;

use axum::http::StatusCode;
use velesdb_core::metrics::{OperationalMetrics, QueryKind, QueryOutcome};

use crate::AppState;

/// A query under way. It is counted once it is dropped, as an error unless it
/// was said to have ended otherwise: one refused on the way, or whose client
/// left, needs no word.
pub(crate) struct CountedQuery {
    metrics: Arc<OperationalMetrics>,
    kind: QueryKind,
    outcome: QueryOutcome,
}

impl CountedQuery {
    pub(crate) fn begin(state: &AppState, kind: QueryKind) -> Self {
        Self {
            metrics: Arc::clone(&state.operational_metrics),
            kind,
            outcome: QueryOutcome::Error,
        }
    }

    /// Counts the query as answered.
    pub(crate) fn succeeded(mut self) {
        self.outcome = QueryOutcome::Success;
    }

    /// Counts the query by what it is answered.
    pub(crate) fn answered(mut self, response: &axum::response::Response) {
        self.outcome = match response.status() {
            StatusCode::TOO_MANY_REQUESTS => QueryOutcome::RateLimited,
            status if status.is_success() => QueryOutcome::Success,
            _ => QueryOutcome::Error,
        };
    }
}

impl Drop for CountedQuery {
    fn drop(&mut self) {
        self.metrics.record_query(self.kind, self.outcome);
    }
}
