//! The [`QueryOperationKind`] of a statement, as the read gate reports it to
//! the observer: graph traversal, vector, text or hybrid search, or a plain
//! SELECT.

use crate::observer::{QueryAccessContext, QueryOperationKind};
use crate::velesql::{Query, ReadAccess, SelectStatement};

/// The [`QueryOperationKind`] a read gate is asked about for each
/// [`ReadAccess`]: one classification of a read, shared with every engine
/// that decides from [`Query::gate_reads`].
pub(super) fn operation_kind(access: ReadAccess) -> QueryOperationKind {
    match access {
        ReadAccess::VectorSearch => QueryOperationKind::VectorSearch,
        ReadAccess::TextSearch => QueryOperationKind::TextSearch,
        ReadAccess::HybridSearch => QueryOperationKind::HybridSearch,
        ReadAccess::GraphTraversal => QueryOperationKind::GraphTraversal,
        // `ReadAccess` is `#[non_exhaustive]`: a read it adds is a select
        // until it is given a kind of its own.
        _ => QueryOperationKind::Select,
    }
}

/// Derives the [`QueryOperationKind`] for a resolved query
/// ([`ReadAccess::of_statement`]): MATCH queries are graph traversals; any
/// other statement is classified by its SELECT.
pub(super) fn derive_operation_kind(query: &Query) -> QueryOperationKind {
    operation_kind(ReadAccess::of_statement(query))
}

/// Derives the [`QueryOperationKind`] of one SELECT from its WHERE clause
/// ([`ReadAccess::of_select`]).
pub(super) fn derive_select_operation_kind(select: &SelectStatement) -> QueryOperationKind {
    operation_kind(ReadAccess::of_select(select))
}

/// The [`QueryOperationKind`] of one read site ([`crate::velesql::ReadSite`]).
pub(super) fn site_operation_kind(site: &crate::velesql::ReadSite<'_>) -> QueryOperationKind {
    operation_kind(site.access())
}

impl<'a> QueryAccessContext<'a> {
    /// Builds a read-path [`QueryAccessContext`] from a resolved query.
    ///
    /// Borrows the collection name from `query.select.from` and derives the
    /// [`QueryOperationKind`] from the query shape. `principal` and
    /// `tenant_hint` are left unset here: they are opaque, caller-supplied
    /// hints that core never derives from the query itself, so callers that
    /// have them populate the context after construction.
    #[must_use]
    pub fn from_query(query: &'a Query) -> Self {
        Self {
            collection: query.select.from.as_str(),
            operation: derive_operation_kind(query),
            principal: None,
            tenant_hint: None,
        }
    }
}
