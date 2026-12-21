//! VelesQL query result types for WASM (S4-13).
//!
//! Mirrors the mobile `QueryResult` surface (`velesdb-mobile::query`) so that
//! JavaScript/TypeScript callers see the same semantic shape as Swift/Kotlin
//! clients. `wasm_bindgen` does not support rich Rust enums, so [`QueryResult`]
//! and [`QueryResultRow`] are exposed as opaque handles whose fields are
//! accessed through `#[wasm_bindgen(getter)]` methods.
//!
//! Rows are serialized as JSON strings (identical to Mobile), which keeps the
//! FFI boundary simple: the caller deserializes `data_json` with `JSON.parse`.

use crate::exec_error::ExecError;
use wasm_bindgen::prelude::*;

/// Classifies a VelesQL statement outcome at the Rust layer.
///
/// Not exposed to JavaScript directly — the wasm-bindgen surface uses
/// [`QueryResult::kind()`] which returns a stable string (`"rows"`,
/// `"mutation"`, `"deletion"`, `"ddl"`, `"train"`, `"admin"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum QueryResultKind {
    /// Row-returning query (SELECT, SHOW, DESCRIBE).
    Rows,
    /// Data manipulation that returns affected rows (INSERT, UPSERT, UPDATE).
    Mutation,
    /// Deletion that returns affected count.
    Deletion,
    /// DDL statement (CREATE, DROP, TRUNCATE).
    Ddl,
    /// TRAIN QUANTIZER — not supported in WASM, included for API parity.
    Train,
    /// Admin command (FLUSH, ANALYZE).
    Admin,
}

impl QueryResultKind {
    /// Stable string identifier exposed across the FFI boundary.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Rows => "rows",
            Self::Mutation => "mutation",
            Self::Deletion => "deletion",
            Self::Ddl => "ddl",
            Self::Train => "train",
            Self::Admin => "admin",
        }
    }
}

/// A single row returned by [`WasmDatabase::execute_query`](crate::WasmDatabase).
///
/// The full row (id, score, and all payload fields merged at top level) is
/// serialized as a JSON object string in [`QueryResultRow::data_json`]. This
/// matches the Mobile bindings contract and lets the JavaScript caller do a
/// single `JSON.parse()` per row.
#[wasm_bindgen]
#[derive(Debug)]
pub struct QueryResultRow {
    id: u64,
    score: f32,
    data_json: String,
}

#[wasm_bindgen]
impl QueryResultRow {
    /// Point ID (0 for non-point results such as `SHOW COLLECTIONS`).
    #[wasm_bindgen(getter)]
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Similarity / relevance score (0.0 when no vector search ran).
    #[wasm_bindgen(getter)]
    pub fn score(&self) -> f32 {
        self.score
    }

    /// Full row content as a JSON object string.
    ///
    /// Always contains at least `id` and `score`; all payload fields are
    /// merged at the top level (excluding shadowing of `id`/`score`).
    #[wasm_bindgen(getter, js_name = dataJson)]
    pub fn data_json(&self) -> String {
        self.data_json.clone()
    }
}

impl QueryResultRow {
    /// Builds a row by merging the full payload at top level.
    ///
    /// Superseded in production by [`from_projected`](Self::from_projected),
    /// which emits exactly the SELECT columns (#3b); retained as a test-only
    /// constructor for the set-operation and result-shape suites.
    #[cfg(test)]
    pub(crate) fn build(
        id: u64,
        score: f32,
        payload: Option<&serde_json::Value>,
    ) -> Result<Self, ExecError> {
        let mut map = serde_json::Map::new();
        map.insert("id".to_string(), serde_json::json!(id));
        map.insert("score".to_string(), serde_json::json!(score));
        if let Some(serde_json::Value::Object(obj)) = payload {
            for (k, v) in obj {
                if k != "id" && k != "score" {
                    map.insert(k.clone(), v.clone());
                }
            }
        }
        let data_json = serde_json::to_string(&serde_json::Value::Object(map))
            .map_err(|e| velesdb_core::Error::Serialization(format!("row to JSON: {e}")))?;
        Ok(Self {
            id,
            score,
            data_json,
        })
    }

    /// Builds a row from a core projection result, preserving the real `id`
    /// and `score` for the JS getters while exposing only the projected
    /// columns in `data_json`.
    ///
    /// Used by the plain-SELECT pipeline after
    /// core's `project_results` (`collection::search::query::projection`)
    /// has reduced the payload to exactly the requested columns (#3b). Unlike
    /// the test-only `build` constructor, this does NOT re-merge the full payload — the
    /// projected object is the authoritative row body.
    pub(crate) fn from_projected(
        id: u64,
        score: f32,
        projected: &serde_json::Value,
    ) -> Result<Self, ExecError> {
        let data_json = serde_json::to_string(projected).map_err(|e| {
            velesdb_core::Error::Serialization(format!("projected row to JSON: {e}"))
        })?;
        Ok(Self {
            id,
            score,
            data_json,
        })
    }

    /// Builds a "synthetic" row for introspection results where there is no
    /// underlying point (e.g. `SHOW COLLECTIONS`).
    ///
    /// The JSON object is used verbatim as `data_json`; its `id` field (if any)
    /// is preserved. `id` is set to 0 and `score` to 0.0 because there is no
    /// vector involved.
    pub(crate) fn synthetic(data: serde_json::Value) -> Result<Self, ExecError> {
        let data_json = serde_json::to_string(&data)
            .map_err(|e| velesdb_core::Error::Serialization(format!("synthetic row: {e}")))?;
        Ok(Self {
            id: 0,
            score: 0.0,
            data_json,
        })
    }

    /// This row with `id` set: a MATCH row's walk target.
    #[must_use]
    pub(crate) fn with_id(mut self, id: u64) -> Self {
        self.id = id;
        self
    }

    /// This row with `score` set: a MATCH row's similarity score, computed
    /// after the row's JSON was built.
    #[must_use]
    pub(crate) fn with_score(mut self, score: f32) -> Self {
        self.score = score;
        self
    }

    /// Returns the JSON payload of this row (for native-target tests).
    #[cfg(test)]
    pub(crate) fn data_json_ref(&self) -> &str {
        &self.data_json
    }
}

/// Result of executing a VelesQL query via
/// [`WasmDatabase::execute_query`](crate::WasmDatabase).
///
/// Getters expose the payload to JavaScript:
/// - [`kind`](Self::kind) — statement class (`"rows"`, `"mutation"`, ...)
/// - [`row_count`](Self::row_count) — number of rows in the result
/// - [`message`](Self::message) — human-readable status message
/// - [`row`](Self::row) / [`rows_json`](Self::rows_json) — row accessors
///
/// # Row count semantics (Devin Review Finding F13)
///
/// For row-returning statements (`SELECT`, `SHOW`, `DESCRIBE`, `SELECT
/// EDGES`, `MATCH`) `row_count()` is `rows.len()` and `rows_json()`
/// materialises every row.
///
/// For row-affecting statements (`INSERT`, `UPSERT`, `UPDATE`, `DELETE`,
/// graph mutations) `row_count()` returns an explicit `mutation_count`
/// field and `rows_json()` is the empty array. Previously the executor
/// allocated N placeholder rows (`{"id":0,"score":0.0}`) so that
/// `rows.len()` matched the affected-row count — O(n) allocation for
/// zero information content, plus a misleading JSON payload.
#[wasm_bindgen]
#[derive(Debug)]
pub struct QueryResult {
    kind: QueryResultKind,
    rows: Vec<QueryResultRow>,
    /// Explicit affected-row count for mutation statements.
    ///
    /// `Some(n)` when the result represents a DML mutation (and no
    /// placeholder rows were materialised). `None` when the count is
    /// identical to `rows.len()` (row-returning paths).
    mutation_count: Option<u32>,
    message: String,
}

#[wasm_bindgen]
impl QueryResult {
    /// Statement class, as a stable string.
    ///
    /// One of: `"rows"`, `"mutation"`, `"deletion"`, `"ddl"`, `"train"`,
    /// `"admin"`. Callers can branch on this to decide how to interpret
    /// [`rows_json`](Self::rows_json).
    #[wasm_bindgen(getter)]
    pub fn kind(&self) -> String {
        self.kind.as_str().to_string()
    }

    /// Number of rows affected or returned (`0` for DDL / admin / empty).
    ///
    /// For mutation statements the value comes from the explicit
    /// `mutation_count` field (set by `from_mutation`). For everything
    /// else it equals `rows.len()`. See the struct-level docs for the
    /// rationale behind the dual accounting (Finding F13).
    #[wasm_bindgen(getter, js_name = rowCount)]
    pub fn row_count(&self) -> u32 {
        // u32 is enough: a single query will never return > 4 billion rows.
        self.mutation_count
            .unwrap_or_else(|| u32::try_from(self.rows.len()).unwrap_or(u32::MAX))
    }

    /// Human-readable status message (for display / logging).
    #[wasm_bindgen(getter)]
    pub fn message(&self) -> String {
        self.message.clone()
    }

    /// All rows as a single JSON array string.
    ///
    /// Each element is the row's `dataJson` object. Prefer this over
    /// iterating with [`row`](Self::row) when the caller wants a single
    /// `JSON.parse` call per query.
    #[wasm_bindgen(getter, js_name = rowsJson)]
    pub fn rows_json(&self) -> String {
        let mut out = String::from("[");
        for (idx, row) in self.rows.iter().enumerate() {
            if idx > 0 {
                out.push(',');
            }
            out.push_str(&row.data_json);
        }
        out.push(']');
        out
    }

    /// Row at the given index, or `undefined` when out of range.
    ///
    /// Transfers ownership to JavaScript — do not reuse the same index.
    #[wasm_bindgen]
    pub fn row(&self, index: usize) -> Option<QueryResultRow> {
        self.rows.get(index).map(|r| QueryResultRow {
            id: r.id,
            score: r.score,
            data_json: r.data_json.clone(),
        })
    }
}

impl QueryResult {
    /// Builds the final result, attaching the human-readable status message.
    ///
    /// Row-returning paths (SELECT, SHOW, DESCRIBE, MATCH, ...) materialise
    /// actual rows and `mutation_count` is `None`: `row_count()` reflects
    /// `rows.len()`.
    pub(crate) fn from_parts(kind: QueryResultKind, rows: Vec<QueryResultRow>) -> Self {
        let count = u32::try_from(rows.len()).unwrap_or(u32::MAX);
        Self {
            kind,
            rows,
            mutation_count: None,
            message: build_message(kind, count),
        }
    }

    /// Builds a DML mutation result — carries an explicit affected-row
    /// count with zero placeholder rows (Devin Review Finding F13).
    ///
    /// Used by `INSERT`, `UPSERT`, `UPDATE`, `DELETE`, and graph DML
    /// dispatch paths. The previous implementation allocated N copies of
    /// `QueryResultRow { id: 0, score: 0.0, data_json: "{\"id\":0,...}" }`
    /// just so `rows.len()` matched the count — wasting O(n) allocations
    /// on every mutation.
    pub(crate) fn from_mutation(kind: QueryResultKind, count: u32) -> Self {
        Self {
            kind,
            rows: Vec::new(),
            mutation_count: Some(count),
            message: build_message(kind, count),
        }
    }

    /// Builds the result of a `DELETE` whose count the read gate withholds
    /// (a caller denied reads of its collection): no row and no count —
    /// [`row_count`](Self::row_count) is 0, as core's `DELETE` returns no
    /// row — and a message saying the count is withheld, not that nothing
    /// was deleted.
    pub(crate) fn withheld(kind: QueryResultKind) -> Self {
        Self {
            kind,
            rows: Vec::new(),
            mutation_count: None,
            message: "DELETE executed; the count is withheld: reads of the collection are denied"
                .to_string(),
        }
    }

    /// Returns the raw row slice for native tests.
    #[cfg(test)]
    pub(crate) fn rows_ref(&self) -> &[QueryResultRow] {
        &self.rows
    }
}

/// Builds the human-readable status message for a result.
pub(crate) fn build_message(kind: QueryResultKind, row_count: u32) -> String {
    match kind {
        QueryResultKind::Rows => format!("{row_count} row(s) returned"),
        QueryResultKind::Mutation => format!("{row_count} row(s) affected"),
        QueryResultKind::Deletion => format!("{row_count} row(s) deleted"),
        QueryResultKind::Ddl => "DDL statement executed successfully".to_string(),
        QueryResultKind::Train => "Training completed successfully".to_string(),
        QueryResultKind::Admin => "Admin command executed successfully".to_string(),
    }
}

impl From<velesdb_core::velesql::QueryResultKind> for QueryResultKind {
    fn from(kind: velesdb_core::velesql::QueryResultKind) -> Self {
        use velesdb_core::velesql::QueryResultKind as Core;
        match kind {
            Core::Rows => Self::Rows,
            Core::Mutation => Self::Mutation,
            Core::Deletion => Self::Deletion,
            Core::Ddl => Self::Ddl,
            Core::Train => Self::Train,
            Core::Admin => Self::Admin,
        }
    }
}

/// Classifies a parsed query into its [`QueryResultKind`], by core's rule
/// ([`velesdb_core::velesql::Query::result_kind`]), which mobile shares.
/// MATCH classifies as rows, though WASM rejects MATCH before the kind is
/// consumed.
pub(crate) fn classify_query(query: &velesdb_core::velesql::Query) -> QueryResultKind {
    query.result_kind().into()
}

#[cfg(test)]
#[path = "velesql_result_tests.rs"]
mod tests;
