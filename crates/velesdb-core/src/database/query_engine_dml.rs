//! DML execution helpers for INSERT, UPSERT, and UPDATE statements.
//!
//! Extracted from `query_engine.rs` to keep that module focused on
//! query dispatch, plan caching, and SELECT execution.

use crate::{Result, SearchResult};

use super::read_authorization::GateDecisions;
use super::Database;

impl Database {
    /// Executes an INSERT or UPSERT statement (single or multi-row).
    ///
    /// `operation` is `"INSERT"` or `"UPSERT"`, reported to the observer's
    /// `on_dml_mutation_request` veto hook before any write. Each row is
    /// bound against the collection's `vector` column
    /// (`CollectionConfig::vector_column`): a graph with embeddings takes a row
    /// without one as a node without an embedding.
    pub(super) fn execute_insert(
        &self,
        stmt: &crate::velesql::InsertStatement,
        params: &std::collections::HashMap<String, serde_json::Value>,
        operation: &str,
        decisions: &GateDecisions,
    ) -> Result<Vec<SearchResult>> {
        self.check_dml_mutation(operation, &stmt.table)?;
        let collection = self.resolve_writable_collection(&stmt.table)?;

        let config = collection.config();
        let column = config.vector_column();
        let points = stmt
            .rows
            .iter()
            .map(|row| {
                crate::velesql::bind_insert_row(&stmt.columns, row, params)?.into_point(column)
            })
            .collect::<Result<Vec<_>>>()?;
        let readable = self.readable_unscoped(&stmt.table, decisions)?;
        // It selects no row, so the read gate decides only what is returned
        // of them. An INSERT states its rows: what one does not carry is not stored.
        Self::write_and_read(&collection, points, readable, |rows| {
            collection.upsert(rows)
        })
    }

    /// Executes an UPDATE statement: rewrites the rows its WHERE selects
    /// (`Collection::rows_to_write`, the rows a SELECT with that WHERE reads).
    /// The statement gate has decided that selection and joined its scope to
    /// the WHERE (`read_authorization`): the rows here are the caller's to
    /// write and to count.
    ///
    /// The WHERE's shape was decided first (`velesql::ensure_runnable`); the
    /// `SET` list and the WHERE are bound — each once — before any row is
    /// read, so an unbound `$name` refuses the statement whatever its WHERE
    /// matches.
    ///
    /// The rows are all read, then all written by one write, whole or not at
    /// all: refused at either step, the statement leaves none of its rows
    /// changed. A crash before it returns can leave a part of them
    /// (`docs/CONCURRENCY_MODEL.md`, "What a row write is after a crash").
    ///
    /// # Errors
    ///
    /// Among others, the storage error of a payload that is there and cannot
    /// be read, of any row the WHERE is decided on: rewritten without it, the
    /// row would lose every field the `SET` list does not name. Under a row
    /// scope such a row is not there instead ([`Self::unread_written_row`]).
    pub(super) fn execute_update(
        &self,
        stmt: &crate::velesql::UpdateStatement,
        params: &std::collections::HashMap<String, serde_json::Value>,
        decisions: &GateDecisions,
    ) -> Result<Vec<SearchResult>> {
        self.check_dml_mutation("UPDATE", &stmt.table)?;
        let collection = self.resolve_writable_collection(&stmt.table)?;

        debug_assert!(
            crate::velesql::check_dml_where("UPDATE", stmt.where_clause.as_ref()).is_ok()
        );
        let updated_points = self.updated_rows(&collection, stmt, params, decisions)?;
        let readable = self.readable_unscoped(&stmt.table, decisions)?;
        // The rows were read, and a read returns no sparse vectors: written
        // back, they keep the ones they store (`Collection::write_back`),
        // where an upsert would drop them.
        Self::write_and_read(&collection, updated_points, readable, |rows| {
            collection.write_back(rows)
        })
    }

    /// The rows an UPDATE's WHERE selects, as its `SET` list leaves them;
    /// nothing is written.
    ///
    /// # Errors
    ///
    /// As [`Self::execute_update`].
    fn updated_rows(
        &self,
        collection: &crate::collection::Collection,
        stmt: &crate::velesql::UpdateStatement,
        params: &std::collections::HashMap<String, serde_json::Value>,
        decisions: &GateDecisions,
    ) -> Result<Vec<crate::Point>> {
        let assignments = crate::velesql::bind_update_assignments(&stmt.assignments, params)?;
        let filter = Self::update_filter(stmt, params)?;
        let unread = self.unread_written_row(&stmt.table, decisions)?;
        let config = collection.config();
        let column = config.vector_column();
        collection
            .rows_to_write(filter.as_ref(), unread)?
            .iter()
            .map(|point| assignments.apply(point, column))
            .collect()
    }

    /// The filter of an UPDATE's WHERE, bound to `params`; `None` without one.
    fn update_filter(
        stmt: &crate::velesql::UpdateStatement,
        params: &std::collections::HashMap<String, serde_json::Value>,
    ) -> Result<Option<crate::Filter>> {
        stmt.where_clause
            .as_ref()
            .map(|condition| crate::velesql::bind_condition(condition, params))
            .transpose()?
            .map(|bound| Self::build_dml_filter("UPDATE", &bound))
            .transpose()
    }

    /// Writes a statement's rows with `write` — `Collection::upsert` or
    /// `Collection::write_back`, which write each row by what it stores and
    /// report themselves to the observer (`collection::write_telemetry`) —
    /// then reads back, in statement order, what the id of each row written
    /// stores once the write returned, as a SELECT reads it
    /// (`Collection::get`). A row is not always what it leaves stored: one
    /// without a vector keeps the embedding a graph node has. The read is a
    /// second step, so what it returns is exactly what `get` answers then: a
    /// row already TTL-expired, or deleted by a concurrent write in between,
    /// is left out; an id the statement wrote twice is returned twice, both
    /// times as it is finally stored; and every row returned carries no
    /// sparse vectors (`get` reads none). A statement with no row writes
    /// nothing.
    ///
    /// When the rows are not `readable` ([`Self::readable_unscoped`]),
    /// the statement still writes, and returns one metadata-only row,
    /// `{"affected_count": N}`, the number of rows it wrote — those an
    /// `INSERT` states, those of its scope an `UPDATE` selects: no row it
    /// wrote, and no error once it has written.
    fn write_and_read(
        collection: &crate::collection::Collection,
        points: Vec<crate::Point>,
        readable: bool,
        write: impl FnOnce(Vec<crate::Point>) -> Result<()>,
    ) -> Result<Vec<SearchResult>> {
        if !readable {
            let affected = points.len();
            if affected > 0 {
                write(points)?;
            }
            let payload = serde_json::json!({ "affected_count": affected });
            let result = SearchResult::new(crate::Point::metadata_only(0, payload), 0.0);
            return Ok(vec![result]);
        }
        if points.is_empty() {
            return Ok(Vec::new());
        }
        let ids: Vec<u64> = points.iter().map(|point| point.id).collect();
        write(points)?;
        Ok(collection
            .get(&ids)
            .into_iter()
            .flatten()
            .map(|point| SearchResult::new(point, 0.0))
            .collect())
    }
}
