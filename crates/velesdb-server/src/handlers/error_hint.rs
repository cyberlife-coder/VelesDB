//! The hint a REST error carries beside its message: the one place that says
//! whether an error needs one.
//!
//! A hint is advice about the request, so it goes only with an error that a
//! fault in the request explains, chosen by the error's kind. A refusal (the
//! result ceiling, a guard-rail, the access policy, a scope that cannot
//! apply) and an engine failure carry none: the message is the whole answer.

use velesdb_core::Error;

/// For a vector whose dimension is not the collection's.
pub(crate) const DIMENSION_HINT: &str = "use embeddings with the same dimension as the \
    collection or create a new collection with the target dimension";

/// For a filter that does not parse.
pub(crate) const FILTER_HINT: &str = "validate filter syntax";

const PARAMETER_HINT: &str =
    "Bind every `$name` the statement references in `params`, with a value its position takes";

/// The hint of a failed typed search.
pub(crate) fn search_hint(error: &Error) -> Option<&'static str> {
    matches!(error, Error::DimensionMismatch { .. }).then_some(DIMENSION_HINT)
}

/// What a failed statement was run as.
#[derive(Clone, Copy, Debug)]
pub(crate) enum StatementKind {
    /// A read, planned or run, or a write that stores points.
    Standard,
    /// An aggregation.
    Aggregation,
    /// DDL, a graph or delete mutation, an admin statement.
    Mutation,
}

/// The hint of a statement that failed, `""` when its message says it all.
pub(crate) fn statement_hint(error: &Error, kind: StatementKind) -> &str {
    match error {
        Error::QueryParameter { .. } => PARAMETER_HINT,
        Error::InvalidQuery(refusal) => &refusal.suggestion,
        _ => kind.fault_hint(error).unwrap_or_default(),
    }
}

impl StatementKind {
    /// What to check in a statement of this kind, when `error` is a fault in
    /// it.
    fn fault_hint(self, error: &Error) -> Option<&'static str> {
        let (fault, hint) = match self {
            Self::Standard => (
                misfits_the_collection(error),
                "Validate query semantics and parameter types against the target collection",
            ),
            Self::Aggregation => (
                false,
                "Verify GROUP BY/HAVING clauses and aggregate function arguments",
            ),
            Self::Mutation => (
                misses_its_target(error),
                "Check statement syntax and target existence",
            ),
        };
        (fault || matches!(error, Error::Query(_))).then_some(hint)
    }
}

/// Whether the statement asks the collection for what it does not hold.
const fn misfits_the_collection(error: &Error) -> bool {
    matches!(
        error,
        Error::DimensionMismatch { .. }
            | Error::InvalidVector(_)
            | Error::VectorNotAllowed(_)
            | Error::VectorRequired(_)
            | Error::SearchNotSupported(_)
            | Error::GraphNotSupported(_)
    )
}

/// Whether what the statement changes is not there.
const fn misses_its_target(error: &Error) -> bool {
    matches!(
        error,
        Error::PointNotFound(_) | Error::EdgeNotFound(_) | Error::NodeNotFound(_)
    )
}

#[cfg(test)]
#[path = "error_hint_tests.rs"]
mod tests;
