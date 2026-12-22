//! The rows `SHOW COLLECTIONS` answers, built once for every engine: core's
//! `Database` and the WASM executor each say only which collections they
//! hold.
//!
//! `SHOW COLLECTIONS` reads no collection ([`super::Query::gate_reads`]
//! lists none), so a row carries what the catalogue says of a collection —
//! its name and its type — and nothing a read of it answers (its dimension,
//! its row count): a caller the read gate denies a collection learns no more
//! of it here than that it exists.

/// The rows of `collections`, each a name and its type (`"vector"`,
/// `"graph"`, `"metadata"`): `{"name": …, "type": …}`, by name, a row's id
/// its position.
///
/// ```
/// use serde_json::json;
/// use velesdb_core::velesql::show_collections_rows;
///
/// let held = [("kg".to_string(), "graph"), ("docs".to_string(), "vector")];
/// assert_eq!(
///     show_collections_rows(held),
///     [
///         (0, json!({"name": "docs", "type": "vector"})),
///         (1, json!({"name": "kg", "type": "graph"})),
///     ]
/// );
/// ```
#[must_use]
pub fn show_collections_rows<'k>(
    collections: impl IntoIterator<Item = (String, &'k str)>,
) -> Vec<(u64, serde_json::Value)> {
    let mut held: Vec<(String, &str)> = collections.into_iter().collect();
    held.sort_unstable();
    (0..)
        .zip(held)
        .map(|(id, (name, kind))| (id, serde_json::json!({ "name": name, "type": kind })))
        .collect()
}
