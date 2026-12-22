//! The row a `TRUNCATE` answers, one for every engine: core's `Database` and
//! the WASM executor answer it with this row.
//!
//! A `TRUNCATE` selects nothing — it names no row — so it asks no leave to
//! read. How many rows it removed is a read of the collection all the same.

/// The row of a `TRUNCATE` that removed `rows` rows, or `None` — the counts
/// withheld — when the caller may not read the whole collection (`readable`
/// false: the read gate denies it or narrows it with a scope).
///
/// `{"deleted_count": rows}`; on a graph, whose `edges` are counted apart,
/// `{"deleted_nodes", "deleted_edges", "deleted_count"}`, the last their sum.
///
/// ```
/// use serde_json::json;
/// use velesdb_core::velesql::truncate_row;
///
/// assert_eq!(truncate_row(true, 3, None), Some(json!({ "deleted_count": 3 })));
/// assert_eq!(truncate_row(false, 3, None), None);
/// ```
#[must_use]
pub fn truncate_row(
    readable: bool,
    rows: usize,
    edges: Option<usize>,
) -> Option<serde_json::Value> {
    readable.then(|| match edges {
        None => serde_json::json!({ "deleted_count": rows }),
        Some(edges) => serde_json::json!({
            "deleted_nodes": rows,
            "deleted_edges": edges,
            "deleted_count": rows + edges,
        }),
    })
}
