//! The one way every search route goes: admitted, run on a blocking worker,
//! answered, and counted.

use std::sync::Arc;
use std::time::Instant;

use axum::http::HeaderMap;
use axum::response::Response;
use velesdb_core::collection::VectorCollection;
use velesdb_core::ReadGrant;

use super::admission::{admit_search, SearchRead};
use super::budget::RequestBudget;
use super::outcome::{
    no_worker_response, record_circuit_breaker, search_error_response, search_timeout_response,
};
use crate::handlers::counted::CountedQuery;
use crate::handlers::helpers::{record_query_timing, worker_failure};
use crate::handlers::on_worker::OnWorker;
use crate::AppState;

/// What a search answers: the engine's result, or the response to a request
/// that no search can run for. The second never reaches the circuit breaker:
/// it says nothing of the collection.
pub(super) type SearchOutcome<T> = Result<velesdb_core::Result<T>, Response>;

/// A request on a search route.
pub(super) struct SearchCall<'r> {
    pub(super) state: &'r Arc<AppState>,
    pub(super) headers: &'r HeaderMap,
    /// The collection it searches.
    pub(super) name: &'r str,
    pub(super) read: SearchRead,
    /// The time it gives itself.
    pub(super) timeout_ms: Option<u64>,
}

impl SearchCall<'_> {
    /// Admits the request, runs `search` on a blocking worker and gives its
    /// results to `answer`.
    pub(super) async fn run<T, F, A>(self, search: F, answer: A) -> Response
    where
        T: Send + 'static,
        F: FnOnce(&AppState, ReadGrant, &VectorCollection) -> SearchOutcome<T> + Send + 'static,
        A: FnOnce(&AppState, T) -> Response,
    {
        let started = Instant::now();
        let counted = CountedQuery::begin(self.state, self.read.kind);
        let response = match self.searched(search).await {
            Ok(results) => {
                record_query_timing(self.state, self.name, started.elapsed());
                answer(self.state, results)
            }
            Err(refusal) => refusal,
        };
        counted.answered(&response);
        response
    }

    /// The results of `search`, within the time the request and the server
    /// give it. The time spent waiting for a worker is the request's, and not
    /// the engine's: it opens no circuit breaker.
    ///
    /// A search out of its time goes on in the background, since nothing stops
    /// synchronous work, and its results are lost.
    ///
    /// # Errors
    ///
    /// The response to anything but results.
    #[allow(clippy::result_large_err)]
    async fn searched<T, F>(&self, search: F) -> Result<T, Response>
    where
        T: Send + 'static,
        F: FnOnce(&AppState, ReadGrant, &VectorCollection) -> SearchOutcome<T> + Send + 'static,
    {
        let mut budget = RequestBudget::new(self.timeout_ms);
        let (grant, collection) = admit_search(&mut budget, self).await?;
        // Read once: a limit changed while the search runs is not the one that
        // stopped it.
        let limits = collection.guard_rails().limits();

        let (state, searched) = (Arc::clone(self.state), collection.clone());
        let mut worker = OnWorker::run(move || search(&state, grant, &searched));
        budget
            .await_search(&limits, worker.has_begun())
            .await
            .map_err(|waited_ms| no_worker_response(&limits, self.name, waited_ms))?;
        let result = budget
            .await_search(&limits, worker.ended())
            .await
            .map_err(|ran_ms| search_timeout_response(&collection, &limits, self.name, ran_ms))?
            // A panic is the engine's fault, counted as any other.
            .unwrap_or_else(|panic| Ok(Err(worker_failure("search", &panic))))?;
        record_circuit_breaker(&collection, &result);
        result.map_err(|error| search_error_response(&error))
    }
}

#[cfg(test)]
#[path = "run_tests.rs"]
mod tests;
