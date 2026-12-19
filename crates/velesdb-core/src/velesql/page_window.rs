//! Which SELECT pages hold their leading rows: the one rule the validator
//! (`V024`, `validation_limit.rs`) and the collection executor
//! (`compute_fetch_limit`) read.

use super::ast::{Condition, OrderByExpr, SelectOrderBy, SelectStatement};
use super::condition_tree::any_subtree;

impl SelectStatement {
    /// Whether this SELECT holds the `OFFSET + LIMIT` leading rows of its
    /// page before it returns any: a `NEAR`, `SPARSE_NEAR` or `NEAR_FUSED`
    /// search, a `similarity()` threshold, a text `MATCH` or a graph `MATCH`
    /// predicate in its WHERE, a fusion, an `ORDER BY` on anything but the
    /// point `id` alone, a `DISTINCT`, a vector `GROUP BY`, a window
    /// function, an aggregation or a JOIN. Such a page reads at most
    /// [`MAX_SELECT_LIMIT`](super::MAX_SELECT_LIMIT) rows deep, and one that
    /// would read deeper is refused (`V024`).
    ///
    /// Any other page is a scan in storage order or in `id` order, which no
    /// engine cuts: it comes back in full however deep its `OFFSET`.
    #[must_use]
    pub fn page_materialises(&self) -> bool {
        self.fusion_clause.is_some()
            || self
                .where_clause
                .as_ref()
                .is_some_and(|condition| any_subtree(condition, &ranks_or_anchors))
            || self.reshapes_rows_before_window()
            || self.is_aggregation_query()
            || !self.joins.is_empty()
            || self
                .order_by
                .as_deref()
                .is_some_and(|keys| !orders_by_id_alone(keys))
    }
}

/// An `ORDER BY` on the point id alone: the order of an id scan.
fn orders_by_id_alone(keys: &[SelectOrderBy]) -> bool {
    matches!(keys, [key] if matches!(&key.expr, OrderByExpr::Field(name) if name == "id"))
}

/// A WHERE leaf whose search ranks the rows, or whose graph pattern anchors
/// them: its fetch reads a candidate window, not a scan.
const fn ranks_or_anchors(condition: &Condition) -> bool {
    matches!(
        condition,
        Condition::VectorSearch(_)
            | Condition::VectorFusedSearch(_)
            | Condition::SparseVectorSearch(_)
            | Condition::Similarity(_)
            | Condition::Match(_)
            | Condition::GraphMatch(_)
    )
}

#[cfg(test)]
#[path = "page_window_tests.rs"]
mod tests;
