//! Query validation for VelesQL similarity queries.
//!
//! Validates that similarity() queries don't use unsupported patterns. Which
//! shapes take the exact scan is velesql's
//! ([`crate::velesql::needs_exact_similarity_scan`]), shared with the `WITH`
//! option reader.
//!
//! # Supported Patterns (EPIC-044 US-001)
//!
//! Multiple similarity() with AND is supported:
//! ```sql
//! WHERE similarity(v, $v1) > 0.8 AND similarity(v, $v2) > 0.7
//! ```
//! This applies filters sequentially (cascade).

use crate::collection::types::Collection;
use crate::error::Result;
use crate::velesql::Condition;

impl Collection {
    /// Refuses the vector-predicate shapes no executor can run as written
    /// ([`crate::velesql::validate_vector_predicates`], shared with the WASM
    /// executor).
    pub(crate) fn validate_similarity_query_structure(condition: &Condition) -> Result<()> {
        crate::velesql::validate_vector_predicates(condition)
    }
}

#[cfg(test)]
#[path = "validation_tests.rs"]
mod tests;
