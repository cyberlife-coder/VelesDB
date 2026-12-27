//! Filter pushdown analysis for JOIN optimization (EPIC-031 US-006), at the
//! path it is public under. The rule is velesql's (`velesql::pushdown`): the
//! refusal of a statement no engine runs splits a JOIN's WHERE by it too.

use std::collections::HashSet;

use crate::velesql::pushdown::classify_where;
pub use crate::velesql::pushdown::{extract_join_tables, pushable_join_tables, PushdownAnalysis};
use crate::velesql::Condition;

/// Analyzes a WHERE condition for filter pushdown optimization.
///
/// Classifies each predicate based on which data source it references:
/// - Column references matching JOIN tables → ColumnStore filters (pushdown)
/// - Graph variable references → Graph filters (pre-traversal)
/// - Mixed references → Post-JOIN filters
///
/// # Arguments
///
/// * `condition` - The WHERE condition to analyze
/// * `graph_vars` - Set of graph variable names from MATCH clause (e.g., {"t", "p"})
/// * `join_tables` - Set of table names from JOIN clauses (e.g., {"prices", "availability"})
///
/// # Returns
///
/// A `PushdownAnalysis` with conditions classified by source.
#[must_use]
pub fn analyze_for_pushdown(
    condition: &Condition,
    graph_vars: &HashSet<String>,
    join_tables: &HashSet<String>,
) -> PushdownAnalysis {
    classify_where(condition, graph_vars, join_tables)
}
