//! The hint a REST error carries beside its message: the one place that says
//! whether an error needs one.
//!
//! A hint names a remedy the message does not, so it is chosen by the error's
//! kind alone, and only where that kind has one remedy: a parameter to bind, a
//! statement the validator refuses, a vector of the wrong dimension, a filter
//! that does not parse. Any other error carries none: its message is the whole
//! answer.

use velesdb_core::Error;

/// For a vector whose dimension is not the collection's.
pub(crate) const DIMENSION_HINT: &str = "use embeddings with the same dimension as the \
    collection or create a new collection with the target dimension";

/// For a filter that does not parse.
pub(crate) const FILTER_HINT: &str = "validate filter syntax";

const PARAMETER_HINT: &str =
    "Bind every `$name` the statement references in `params`, with a value its position takes";

/// The hint of a failed search.
pub(crate) fn search_hint(error: &Error) -> Option<&'static str> {
    matches!(error, Error::DimensionMismatch { .. }).then_some(DIMENSION_HINT)
}

/// The hint of a statement that failed, `""` when its message says it all.
pub(crate) fn statement_hint(error: &Error) -> &str {
    match error {
        Error::QueryParameter { .. } => PARAMETER_HINT,
        Error::InvalidQuery(refusal) => &refusal.suggestion,
        _ => search_hint(error).unwrap_or_default(),
    }
}

#[cfg(test)]
#[path = "error_hint_tests.rs"]
mod tests;
