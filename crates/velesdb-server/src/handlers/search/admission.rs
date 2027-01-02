//! What a search request is asked before it is run: may its caller read, is
//! the collection there, is the caller within its rate. In that order, on
//! every search route, so a denied caller learns nothing of the collection.

use velesdb_core::collection::VectorCollection;
use velesdb_core::observer::QueryOperationKind;
use velesdb_core::{metrics::QueryKind, ReadGrant};

use super::budget::RequestBudget;
use super::outcome::read_refused;
use super::pipeline::has_sparse_input;
use super::run::SearchCall;
use crate::handlers::helpers::{
    admit_read, apply_pre_check, extract_client_id, get_vector_collection_or_404,
};
use crate::types::SearchRequest;

/// The read a search route makes.
pub(super) struct SearchRead {
    /// What the observer is told the read is.
    operation: QueryOperationKind,
    /// The name of a read that cannot apply a scope, refused within one.
    unscoped: Option<&'static str>,
    /// What it is counted as.
    pub(super) kind: QueryKind,
}

impl SearchRead {
    pub(super) const TEXT: Self = Self {
        operation: QueryOperationKind::TextSearch,
        unscoped: None,
        kind: QueryKind::Other,
    };
    pub(super) const HYBRID: Self = Self {
        operation: QueryOperationKind::HybridSearch,
        unscoped: None,
        kind: QueryKind::Hybrid,
    };
    pub(super) const BATCH: Self = Self::vector(Some("batch search"));
    pub(super) const MULTI_QUERY: Self = Self::vector(Some("multi-query search"));
    pub(super) const IDS_ONLY: Self = Self::vector(Some("the ids fast path"));

    const fn vector(unscoped: Option<&'static str>) -> Self {
        Self {
            operation: QueryOperationKind::VectorSearch,
            unscoped,
            kind: QueryKind::Vector,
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

/// Admits a search: the read gate, within the request's `budget`, then the
/// collection, then its rate limit and circuit breaker.
///
/// # Errors
///
/// The response of the first that refuses.
pub(super) async fn admit_search(
    budget: &mut RequestBudget,
    call: &SearchCall<'_>,
) -> Result<(ReadGrant, VectorCollection), axum::response::Response> {
    let SearchCall { state, name, .. } = *call;
    state.onboarding_metrics.record_search_request();
    let grant = budget
        .await_gate(admit_read(state, name, call.read.operation))
        .await
        .and_then(|grant| match call.read.unscoped {
            Some(what) => grant.unscoped(what),
            None => Ok(grant),
        })
        .map_err(|refusal| read_refused(&refusal))?;
    let collection = get_vector_collection_or_404(state, name).await?;
    apply_pre_check(collection.guard_rails(), &extract_client_id(call.headers))?;
    Ok((grant, collection))
}
