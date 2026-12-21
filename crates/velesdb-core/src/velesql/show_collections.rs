//! The row `SHOW COLLECTIONS` answers for one collection, owned once for
//! every engine: core's `Database` and the WASM executor list each
//! collection with this row.
//!
//! `SHOW COLLECTIONS` reads no collection ([`super::Query::gate_reads`]
//! lists none), so its row carries what the catalogue says of a collection —
//! its name and its type — and nothing a read of it answers (its dimension,
//! its row count): a caller the read gate denies a collection learns no more
//! of it here than that it exists.

/// The row of collection `name`, of type `kind` (`"vector"`, `"graph"`,
/// `"metadata"`): `{"name": …, "type": …}`.
#[must_use]
pub fn show_collections_row(name: &str, kind: &str) -> serde_json::Value {
    serde_json::json!({ "name": name, "type": kind })
}
