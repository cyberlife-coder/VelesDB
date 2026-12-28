//! What a search request is asked before it is run: may its caller read, is
//! the collection there, is the caller within its rate. In that order, on
//! every search route, so a denied caller learns nothing of the collection.

use std::sync::Arc;

use velesdb_core::collection::VectorCollection;
use velesdb_core::observer::QueryOperationKind;
use velesdb_core::{OperationalMetrics, ReadGrant};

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
    /// Counts the query, once its collection is found.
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

/// Admits a search on `name`: the read gate, then the collection, then its
/// rate limit and circuit breaker. A query refused by the last is counted as
/// a query; one that names no collection is not.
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
    state.onboarding_metrics.record_search_request();
    let grant = admit_read(state, name, read.operation)
        .await
        .and_then(|grant| match read.unscoped {
            Some(what) => grant.unscoped(what),
            None => Ok(grant),
        })
        .map_err(|refusal| {
            state.operational_metrics.inc_errors();
            read_refused(&refusal)
        })?;
    let collection = get_vector_collection_or_404(state, name)?;
    (read.count)(&state.operational_metrics);
    apply_pre_check(collection.guard_rails(), &extract_client_id(headers))
        .inspect_err(|_| state.operational_metrics.inc_rate_limited())?;
    Ok((grant, collection))
}
