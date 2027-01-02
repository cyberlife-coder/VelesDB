//! Governed (gated) read primitives at the [`Database`] facade.
//!
//! Search entry points that do not build a `VelesQL` `Query` — REST vector /
//! text / hybrid search, and memory recall — historically bypassed the
//! control-plane read gate because [`Database::get_vector_collection`] hands
//! back a detached [`VectorCollection`] with no
//! observer reference. These methods restore governance for those paths: they
//! consult the observer via [`Database::read_gate_raw`] (the same resolver the
//! `VelesQL` gate uses), then delegate to the collection search leaf, applying any
//! observer-supplied scope narrowing.
//!
//! When no observer is registered the gate is a single `Option` check and the
//! search runs exactly as the ungated path did (zero-overhead contract).

use std::sync::Arc;

use crate::collection::VectorCollection;
use crate::filter::{Condition, Filter};
use crate::observer::{DatabaseObserver, QueryOperationKind};
use crate::point::SearchResult;
use crate::{Error, Result};

use super::query_engine::RawGateOutcome;
use super::Database;

/// A non-VelesQL read routed through the control-plane gate.
///
/// Each variant maps to a [`VectorCollection`] search
/// leaf and to a [`QueryOperationKind`] the observer sees. Observer-supplied
/// scope filters are AND-composed with any caller filter before execution, so
/// narrowing can only shrink the result set, never widen it.
#[derive(Debug, Clone, Copy)]
pub enum GatedRead<'a> {
    /// Dense kNN similarity search.
    ///
    /// `ef` / `quality` tune recall via the engine's dedicated entry points.
    /// `ef` wins over `quality` when both are set (it maps to
    /// [`SearchQuality::Custom`](crate::SearchQuality::Custom)), and the
    /// resolved tuning is honoured on the filtered path too: a caller filter
    /// or an observer scope filter routes through
    /// [`VectorCollection::search_with_quality_and_filter`].
    Dense {
        /// Query vector.
        query: &'a [f32],
        /// Number of neighbours to return.
        k: usize,
        /// Optional `ef_search` override.
        ef: Option<usize>,
        /// Optional named search-quality profile.
        quality: Option<crate::SearchQuality>,
        /// Optional caller metadata filter.
        filter: Option<&'a Filter>,
    },
    /// Full-text / BM25 search.
    Text {
        /// Query text.
        query: &'a str,
        /// Number of results to return.
        k: usize,
        /// Optional caller metadata filter.
        filter: Option<&'a Filter>,
    },
    /// Hybrid dense + BM25 fused search.
    Hybrid {
        /// Dense query vector.
        vector: &'a [f32],
        /// Query text.
        text: &'a str,
        /// Number of results to return.
        k: usize,
        /// Optional dense/text blend factor.
        alpha: Option<f32>,
        /// Optional caller metadata filter.
        filter: Option<&'a Filter>,
    },
}

impl GatedRead<'_> {
    /// The [`QueryOperationKind`] the observer is told this read represents, so
    /// access policy judges, and an audit records, the operation that ran.
    fn operation_kind(&self) -> QueryOperationKind {
        match self {
            GatedRead::Dense { .. } => QueryOperationKind::VectorSearch,
            GatedRead::Text { .. } => QueryOperationKind::TextSearch,
            GatedRead::Hybrid { .. } => QueryOperationKind::HybridSearch,
        }
    }

    /// Runs this read on `collection`, the filter of its read scope
    /// AND-composed with the caller's. `rrf_k` applies to a hybrid read only.
    ///
    /// Asks no permission: `scope` is what [`ReadGrant::run`] hands over.
    ///
    /// # Errors
    ///
    /// Any error of the search.
    pub fn run_on(
        self,
        collection: &VectorCollection,
        scope: Option<Filter>,
        rrf_k: Option<u32>,
    ) -> Result<Vec<SearchResult>> {
        match self {
            GatedRead::Dense {
                query,
                k,
                ef,
                quality,
                filter,
            } => {
                collection.search_dense(query, k, ef, quality, and_filters(filter, scope).as_ref())
            }
            GatedRead::Text { query, k, filter } => match and_filters(filter, scope) {
                Some(f) => collection.text_search_with_filter(query, k, &f),
                None => collection.text_search(query, k),
            },
            GatedRead::Hybrid {
                vector,
                text,
                k,
                alpha,
                filter,
            } => match and_filters(filter, scope) {
                Some(f) => {
                    collection.hybrid_search_with_rrf_and_filter(vector, text, k, alpha, rrf_k, &f)
                }
                None => collection.hybrid_search_with_rrf(vector, text, k, alpha, rrf_k),
            },
        }
    }
}

/// A read the read gate admitted, not yet run ([`Database::admit_read`]).
///
/// It holds what the gate answered, so a caller asks once, before it says
/// anything of the collection, and reads later, on another thread if it
/// wants to.
#[must_use = "an admitted read is run, or the gate was asked for nothing"]
pub struct ReadGrant {
    scope: Option<Filter>,
    /// Who hears of the read, and the collection it is reported under.
    report_to: Option<(Arc<dyn DatabaseObserver>, String)>,
}

impl ReadGrant {
    /// This grant, for a read that has no channel to apply a scope.
    ///
    /// # Errors
    ///
    /// [`Error::Config`] when the read is allowed only within a scope: it is
    /// refused rather than run unscoped. `what` names the read.
    pub fn unscoped(self, what: &str) -> Result<Self> {
        if self.scope.is_some() {
            return Err(Error::Config(format!(
                "scope narrowing is not supported for {what}"
            )));
        }
        Ok(self)
    }

    /// Runs `read` with the filter of the read's scope to AND into it, `None`
    /// when the read is allowed as it is. A completed read is reported to
    /// `DatabaseObserver::on_query` once, with the duration of `read`.
    ///
    /// # Errors
    ///
    /// What `read` returns; a failed read is not reported.
    pub fn run<T, E>(
        self,
        read: impl FnOnce(Option<Filter>) -> std::result::Result<T, E>,
    ) -> std::result::Result<T, E> {
        let Self { scope, report_to } = self;
        let report_to = report_to
            .as_ref()
            .map(|(observer, name)| (observer, name.as_str()));
        reported(report_to, || read(scope))
    }

    /// The filter of the read's scope, for a read core does not report.
    #[must_use]
    pub fn into_scope(self) -> Option<Filter> {
        self.scope
    }
}

/// Runs `read` and, when it succeeds, reports its duration to the observer's
/// `on_query`. Untimed with no observer.
fn reported<T, E>(
    report_to: Option<(&Arc<dyn DatabaseObserver>, &str)>,
    read: impl FnOnce() -> std::result::Result<T, E>,
) -> std::result::Result<T, E> {
    let Some((observer, collection)) = report_to else {
        return read();
    };
    let started = std::time::Instant::now();
    let outcome = read()?;
    let duration_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
    observer.on_query(collection, duration_us);
    Ok(outcome)
}

/// Lowers an [`AccessScope`](crate::observer::AccessScope) filter — expressed in
/// the `VelesQL` [`Condition`](crate::velesql::Condition) language — into the
/// lower-level [`filter::Filter`](crate::filter::Filter) the raw search leaves
/// accept. Infallible: reuses the existing
/// `From<velesql::Condition> for filter::Condition` conversion (the same
/// lowering the WHERE evaluator uses).
#[must_use]
pub(crate) fn scope_to_core_filter(condition: crate::velesql::Condition) -> Filter {
    Filter::new(Condition::from(condition))
}

/// AND-composes a caller filter with an observer scope filter. The result
/// matches only rows satisfying both, so composing a scope can only narrow.
fn and_filters(caller: Option<&Filter>, scope: Option<Filter>) -> Option<Filter> {
    match (caller, scope) {
        (None, None) => None,
        (Some(c), None) => Some(c.clone()),
        (None, Some(s)) => Some(s),
        (Some(c), Some(s)) => Some(Filter::new(Condition::And {
            conditions: vec![c.condition.clone(), s.condition],
        })),
    }
}

impl Database {
    /// Public read-gate check for search paths that do not map onto
    /// [`GatedRead`] — sparse, batch, multi-query, graph-embedding and MATCH —
    /// so their callers can enforce governance without a bespoke gated method
    /// per return type. Consults the observer for the given collection /
    /// operation / principal / tenant and reports what the caller must do:
    ///
    /// * `Ok(None)` — allow the read unmodified;
    /// * `Ok(Some(filter))` — allow, but AND this scope filter into the search
    ///   (callers whose search variant cannot apply a metadata filter must fail
    ///   closed rather than run unfiltered);
    /// * `Err(_)` — the read is denied (or the observer failed internally); the
    ///   caller must not touch the data plane.
    ///
    /// With no observer registered this is a single `Option` check returning
    /// `Ok(None)` (zero-overhead contract).
    ///
    /// # Errors
    ///
    /// Returns the observer's `Deny` error when access is refused, or the
    /// observer's own error on an internal failure.
    pub fn authorize_read(
        &self,
        collection: &str,
        operation: QueryOperationKind,
        principal: Option<&str>,
        tenant_hint: Option<&str>,
    ) -> Result<Option<Filter>> {
        self.admit_read(collection, operation, principal, tenant_hint)
            .map(ReadGrant::into_scope)
    }

    /// Asks the read gate for a read of `collection`, and answers the right
    /// to run it. The gate hears of the read whether the collection exists or
    /// not: a caller that asks before it looks the collection up tells a
    /// denied reader nothing of it.
    ///
    /// With no observer registered this is a single `Option` check.
    ///
    /// # Errors
    ///
    /// Returns the observer's `Deny` error when access is refused, or the
    /// observer's own error on an internal failure.
    pub fn admit_read(
        &self,
        collection: &str,
        operation: QueryOperationKind,
        principal: Option<&str>,
        tenant_hint: Option<&str>,
    ) -> Result<ReadGrant> {
        let scope = match self.read_gate_raw(collection, operation, principal, tenant_hint)? {
            RawGateOutcome::Allow => None,
            RawGateOutcome::Deny(err) => return Err(err),
            RawGateOutcome::Scope(scope) => scope.filter.map(scope_to_core_filter),
        };
        let observer = self.observer.as_ref();
        Ok(ReadGrant {
            scope,
            report_to: observer.map(|observer| (Arc::clone(observer), collection.to_string())),
        })
    }

    /// Whether an observer is asked about reads and writes: with none,
    /// [`admit_read`](Self::admit_read),
    /// [`authorize_write`](Self::authorize_write) and
    /// [`admit_delete`](Self::admit_delete) do no work and never block.
    #[must_use]
    pub fn has_observer(&self) -> bool {
        self.observer.is_some()
    }

    /// Executes a search through the control-plane read gate.
    ///
    /// Consults the registered observer via `read_gate_raw` for the
    /// collection / operation / principal / tenant, then:
    /// * `RawGateOutcome::Allow` — runs the search unmodified;
    /// * `RawGateOutcome::Deny` — returns the supplied error and zero results;
    /// * `RawGateOutcome::Scope` — AND-composes the scope filter with any
    ///   caller filter before running the search.
    ///
    /// With no observer registered this is a single `Option` check followed by
    /// the same leaf call the ungated path used (zero-overhead contract).
    ///
    /// # Errors
    ///
    /// Returns [`Error::CollectionNotFound`] if the collection does not exist,
    /// the observer's `Deny` error when access is refused, or any error from the
    /// underlying search leaf.
    pub fn gated_search(
        &self,
        collection: &str,
        principal: Option<&str>,
        tenant_hint: Option<&str>,
        read: GatedRead<'_>,
    ) -> Result<Vec<SearchResult>> {
        self.gated_search_outcome(collection, principal, tenant_hint, read)?
    }

    /// [`gated_search`](Self::gated_search), keeping the read gate's refusal
    /// apart from the search's own outcome.
    ///
    /// * `Err(_)` — the read gate refused: the observer's
    ///   [`AccessDecision::Deny`](crate::observer::AccessDecision::Deny)
    ///   error, or its own failure. The search never ran.
    /// * `Ok(outcome)` — the gate admitted the read, and `outcome` is what
    ///   the search returned.
    ///
    /// A caller that records search outcomes — the server's circuit breaker —
    /// records only `outcome`: a denial is the policy's answer, never a sign
    /// the collection is unhealthy.
    ///
    /// # Errors
    ///
    /// The outer error is the gate's refusal; see [`gated_search`](Self::gated_search)
    /// for the outcome's.
    pub fn gated_search_outcome(
        &self,
        collection: &str,
        principal: Option<&str>,
        tenant_hint: Option<&str>,
        read: GatedRead<'_>,
    ) -> Result<Result<Vec<SearchResult>>> {
        self.gated_search_outcome_with_rrf(collection, principal, tenant_hint, read, None)
    }

    /// [`gated_search`](Self::gated_search) carrying a reciprocal-rank-fusion
    /// constant, applied only when `read` is [`GatedRead::Hybrid`] — the enum
    /// itself cannot grow the field without a major version bump.
    ///
    /// # Errors
    ///
    /// Identical to [`gated_search_outcome`](Self::gated_search_outcome).
    pub fn gated_search_outcome_with_rrf(
        &self,
        collection: &str,
        principal: Option<&str>,
        tenant_hint: Option<&str>,
        read: GatedRead<'_>,
        rrf_k: Option<u32>,
    ) -> Result<Result<Vec<SearchResult>>> {
        self.run_gated_read(
            collection,
            read.operation_kind(),
            principal,
            tenant_hint,
            |scope_filter| {
                self.find_collection_view(collection)
                    .and_then(|coll| read.run_on(&coll, scope_filter, rrf_k))
            },
        )
    }

    /// Runs a read that has no [`GatedRead`] leaf — sparse, batch,
    /// multi-query — through the read gate, and reports it.
    ///
    /// Consults the observer exactly as [`authorize_read`](Self::authorize_read)
    /// does, then hands `read` the scope filter to AND into its search
    /// (`None` when the read is allowed unmodified; a `read` that cannot apply
    /// a filter must refuse a `Some` rather than run unfiltered). A completed
    /// read fires `DatabaseObserver::on_query` once, with `collection` and the
    /// duration of `read`, so the caller measures and reports nothing itself.
    ///
    /// With no observer registered this is a single `Option` check, then
    /// `read(None)`, untimed.
    ///
    /// `read`'s error type is the caller's: a binding whose read fails with its
    /// own error type keeps it, since core only needs to tell success from
    /// failure.
    ///
    /// # Errors
    ///
    /// The outer error is the gate's refusal — the observer's `Deny` error or
    /// its own failure; `read` never ran. The inner result is what `read`
    /// returned; a failed read is not reported.
    pub fn run_gated_read<T, E>(
        &self,
        collection: &str,
        operation: QueryOperationKind,
        principal: Option<&str>,
        tenant_hint: Option<&str>,
        read: impl FnOnce(Option<Filter>) -> std::result::Result<T, E>,
    ) -> Result<std::result::Result<T, E>> {
        let grant = self.admit_read(collection, operation, principal, tenant_hint)?;
        Ok(grant.run(read))
    }

    /// Runs `read` and, when it succeeds, reports its duration to the
    /// observer's `on_query` under `collection`. Untimed with no observer.
    pub(super) fn report_read<T, E>(
        &self,
        collection: &str,
        read: impl FnOnce() -> std::result::Result<T, E>,
    ) -> std::result::Result<T, E> {
        let observer = self.observer.as_ref();
        reported(observer.map(|observer| (observer, collection)), read)
    }
}
