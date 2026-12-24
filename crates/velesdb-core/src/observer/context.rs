//! Control-plane decision types for the read-path observer hook.
//!
//! These types form the *seam* handed to a [`DatabaseObserver`] implementation
//! on the query/read path. Core defines the vocabulary (which operation is
//! running, what an access decision looks like) but never the enforcing
//! policy — that lives behind the port as a premium observer implementation.
//!
//! All public types are `#[non_exhaustive]` so future additions (new operation
//! kinds, new decision variants, new scope fields) never break downstream
//! implementers' `match` arms or struct literals (Requirement 3.3).
//!
//! Core references no premium crate, type, or symbol here (Requirement 3.4).
//!
//! [`DatabaseObserver`]: crate::observer::DatabaseObserver

use crate::velesql::Condition;

/// The read operation being gated.
///
/// Additive-only (`#[non_exhaustive]`) so introducing new operation kinds never
/// breaks a premium observer's `match` arms.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryOperationKind {
    /// Dense vector similarity search.
    VectorSearch,
    /// Full-text / BM25 search.
    TextSearch,
    /// Hybrid (dense + sparse/text) fused search.
    HybridSearch,
    /// Graph traversal: a `VelesQL` `MATCH`, as a statement or as a predicate
    /// of a `WHERE`, which is asked about beside the read of its rows.
    GraphTraversal,
    /// Relational-style `VelesQL` SELECT (incl. JOIN / aggregation).
    Select,
}

/// Read-time context handed to the read-path hook.
///
/// A borrowed view over the resolved query: it carries exactly what an
/// access-control decision needs and nothing premium-specific
/// (Requirement 1.7, 3.4). Borrowing means no allocation on the fast path.
///
/// `principal` and `tenant_hint` are opaque, caller-supplied strings; core
/// never interprets their meaning — it only forwards them to the observer.
#[non_exhaustive]
#[derive(Debug, Clone)]
pub struct QueryAccessContext<'a> {
    /// Target collection name.
    pub collection: &'a str,
    /// Which read path is executing.
    pub operation: QueryOperationKind,
    /// Opaque caller-supplied principal hint (e.g. user id / api-key id),
    /// passed through untouched for the observer to interpret.
    pub principal: Option<&'a str>,
    /// Opaque caller-supplied tenant hint, passed through untouched.
    pub tenant_hint: Option<&'a str>,
}

/// Optional narrowing the observer asks core to apply to a read.
///
/// Reuses the existing [`velesql::Condition`](crate::velesql::Condition)
/// AST language for row/collection narrowing — no parallel filter type is
/// introduced. It is a predicate on the scoped collection's own rows, applied
/// as they are read: no name a statement binds, its aliases and its `LET`s
/// included, reaches it.
#[non_exhaustive]
#[derive(Debug, Clone, Default)]
pub struct AccessScope {
    /// Opaque tenant scoping hint. Core records/forwards it for audit and
    /// adapter-level routing; row/collection narrowing that core *enforces*
    /// is expressed through `filter` below (kept policy-free in core).
    pub tenant: Option<String>,
    /// A `VelesQL` filter condition on the rows of the collection the
    /// decision is about, its columns the rows' own. Reuses the existing
    /// `velesql::Condition` language — no parallel filter type is introduced.
    pub filter: Option<Condition>,
}

/// The control-plane decision returned by the read-path hook (Requirement 1.3).
#[non_exhaustive]
#[derive(Debug)]
pub enum AccessDecision {
    /// Execute the query unmodified (Requirement 1.6). Default decision.
    Allow,
    /// Abort the query and return this error without producing results
    /// (Requirement 1.4).
    ///
    /// A denial is the policy's answer, not a failure of the collection, so
    /// it never counts toward the collection's circuit breaker, whatever
    /// error variant carries it: core records no denial, and
    /// `Database::gated_search_outcome` returns it apart from the search's own
    /// outcome so the server's search handlers record only the latter.
    Deny(crate::Error),
    /// Execute on the rows the given scope keeps (Requirement 1.5): the
    /// answer is the one the statement gives over a copy of the collection
    /// holding only those rows.
    AllowWithScope(AccessScope),
}
