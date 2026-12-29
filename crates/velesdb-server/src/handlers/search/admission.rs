//! What a search request is asked before it is run: may its caller read, is
//! the collection there, is the caller within its rate. In that order, on
//! every search route, so a denied caller learns nothing of the collection.

use std::sync::Arc;

use velesdb_core::collection::VectorCollection;
use velesdb_core::observer::QueryOperationKind;
use velesdb_core::{OperationalMetrics, ReadGrant};

use super::budget::RequestBudget;
use super::outcome::read_refused;
use super::pipeline::has_sparse_input;
use crate::handlers::helpers::{
    admit_read, apply_pre_check, extract_client_id, get_vector_collection_or_404,
};
use crate::types::SearchRequest;
use crate::AppState;

/// The read a search route makes.
pub(super) struct SearchRead {
    /// What the observer is told the read is.
    operation: QueryOperationKind,
    /// The name of a read that cannot apply a scope, refused within one.
    unscoped: Option<&'static str>,
    /// Counts the query. One that names no collection is not counted.
    count: fn(&OperationalMetrics),
}

impl SearchRead {
    pub(super) const TEXT: Self = Self {
        operation: QueryOperationKind::TextSearch,
        unscoped: None,
        // A text search is no vector query: counted in the total only.
        count: OperationalMetrics::inc_queries,
    };
    pub(super) const HYBRID: Self = Self {
        operation: QueryOperationKind::HybridSearch,
        unscoped: None,
        count: OperationalMetrics::record_hybrid_query,
    };
    pub(super) const BATCH: Self = Self::vector(Some("batch search"));
    pub(super) const MULTI_QUERY: Self = Self::vector(Some("multi-query search"));
    pub(super) const IDS_ONLY: Self = Self::vector(Some("the ids fast path"));

    const fn vector(unscoped: Option<&'static str>) -> Self {
        Self {
            operation: QueryOperationKind::VectorSearch,
            unscoped,
            count: OperationalMetrics::record_vector_query,
        }
    }

    /// The read of a `/search` body, by the vectors it carries.
    pub(super) fn of(req: &SearchRequest) -> Self {
        if req.vector.is_empty() || !has_sparse_input(req) {
            return Self::vector(None);
        }
        Self {
            operation: QueryOperationKind::HybridSearch,
            ..Self::vector(Some("hybrid dense+sparse search"))
        }
    }
}

/// [`admit_search_within`] for a route that takes no `timeout_ms`.
///
/// # Errors
///
/// The response of the first that refuses.
pub(super) async fn admit_search(
    state: &Arc<AppState>,
    headers: &axum::http::HeaderMap,
    name: &str,
    read: &SearchRead,
) -> Result<(ReadGrant, VectorCollection), axum::response::Response> {
    admit_search_within(&mut RequestBudget::new(None), state, headers, name, read).await
}

/// Admits a search on `name`: the read gate, within the request's `budget`,
/// then the collection, then its rate limit and circuit breaker.
///
/// A query the gate or the rate limit refuses is counted as a query too:
/// `velesdb_queries_total` reports as successes the queries that are neither
/// an error nor rate limited. One that names no collection is not counted.
///
/// # Errors
///
/// The response of the first that refuses.
pub(super) async fn admit_search_within(
    budget: &mut RequestBudget,
    state: &Arc<AppState>,
    headers: &axum::http::HeaderMap,
    name: &str,
    read: &SearchRead,
) -> Result<(ReadGrant, VectorCollection), axum::response::Response> {
    state.onboarding_metrics.record_search_request();
    let grant = budget
        .await_gate(admit_read(state, name, read.operation))
        .await
        .and_then(|grant| match read.unscoped {
            Some(what) => grant.unscoped(what),
            None => Ok(grant),
        })
        .map_err(|refusal| {
            (read.count)(&state.operational_metrics);
            state.operational_metrics.inc_errors();
            read_refused(&refusal)
        })?;
    let collection = get_vector_collection_or_404(state, name).await?;
    (read.count)(&state.operational_metrics);
    apply_pre_check(collection.guard_rails(), &extract_client_id(headers))
        .inspect_err(|_| state.operational_metrics.inc_rate_limited())?;
    Ok((grant, collection))
}
