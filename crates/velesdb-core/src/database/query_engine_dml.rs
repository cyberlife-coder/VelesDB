//! DML execution helpers for INSERT, UPSERT, and UPDATE statements.
//!
//! Extracted from `query_engine.rs` to keep that module focused on
//! query dispatch, plan caching, and SELECT execution.

use crate::collection::RowChange;
use crate::observer::WriteOperation;
use crate::{Result, SearchResult};

use super::read_authorization::GateDecisions;
use super::Database;

impl Database {
    /// Executes an INSERT or UPSERT statement (single or multi-row).
    ///
    /// `operation` is the one of the two it is, asked of the observer before
    /// any write. Each row is
    /// bound against the collection's `vector` column
    /// (`CollectionConfig::vector_column`): a graph with embeddings takes a row
    /// without one as a node without an embedding.
    pub(super) fn execute_insert(
        &self,
        stmt: &crate::velesql::InsertStatement,
        params: &std::collections::HashMap<String, serde_json::Value>,
        operation: WriteOperation,
        decisions: &GateDecisions,
    ) -> Result<Vec<SearchResult>> {
        self.authorize_write(operation, &stmt.table)?;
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
        Self::write_and_read(&collection, readable, || {
            let ids = points.iter().map(|point| point.id).collect();
            collection.upsert(points)?;
            Ok(ids)
        })
    }

    /// Executes an UPDATE statement: changes the rows its WHERE selects
    /// (`Collection::rows_matching`, the rows a SELECT with that WHERE reads)
    /// and, of each, what its `SET` list names: a row keeps its other fields,
    /// its sparse vectors and, unless the list assigns `vector`, its vector,
    /// which is then neither stored nor indexed again. The statement gate has
    /// decided that selection and joined its scope to the WHERE
    /// (`read_authorization`): the rows here are the caller's to write and to
    /// count.
    ///
    /// The WHERE's shape was decided first (`velesql::ensure_runnable`); the
    /// `SET` list and the WHERE are bound — each once — before any row is
    /// read, so an unbound `$name` refuses the statement whatever its WHERE
    /// matches.
    ///
    /// A row another write changed since it was read is read and judged
    /// again before it is written, so that neither write is lost and the
    /// WHERE holds of every row changed (`Collection::change_rows`). The rows
    /// are all written by one write, whole or not at all: refused, the
    /// statement leaves none of its rows changed. A crash before it returns
    /// can leave a part of them (`docs/CONCURRENCY_MODEL.md`, "What a row
    /// write is after a crash").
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
        self.authorize_write(WriteOperation::UPDATE, &stmt.table)?;
        let collection = self.resolve_writable_collection(&stmt.table)?;

        debug_assert!(
            crate::velesql::check_dml_where("UPDATE", stmt.where_clause.as_ref()).is_ok()
        );
        let assignments = crate::velesql::bind_update_assignments(&stmt.assignments, params)?;
        let filter = Self::update_filter(stmt, params)?;
        let unread = self.unread_written_row(&stmt.table, decisions)?;
        let readable = self.readable_unscoped(&stmt.table, decisions)?;
        let change = RowChange {
            vector: assignments.vector(),
            payload: &|_, stored| Ok(assignments.payload_over(stored)),
        };
        Self::write_and_read(&collection, readable, || {
            collection.change_rows(&collection.rows_matching(filter.as_ref(), unread), &change)
        })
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

    /// Runs `write`, the write of a statement, which returns the id of each
    /// row it wrote — `Collection::upsert` or `Collection::change_rows`, which
    /// write each row by what it stores and report themselves to the observer
    /// (`collection::write_telemetry`) — then reads back, in statement order,
    /// what each of those ids stores once the write returned, as a SELECT
    /// reads it (`Collection::query_rows`). A row is not always what the
    /// statement states: one without a vector keeps the embedding a graph
    /// node has. The read is a second step, so what it returns is exactly
    /// what a SELECT answers then: a row already TTL-expired, or deleted by a
    /// concurrent write in between, is left out; an id the statement wrote
    /// twice is returned twice, both times as it is finally stored; and every
    /// row returned carries no sparse vectors, as a row of a SELECT.
    ///
    /// When the rows are not `readable` ([`Self::readable_unscoped`]),
    /// the statement still writes, and returns one metadata-only row,
    /// `{"affected_count": N}`, the number of rows it wrote — those an
    /// `INSERT` states, those of its scope an `UPDATE` changes: no row it
    /// wrote, and no error once it has written.
    fn write_and_read(
        collection: &crate::collection::Collection,
        readable: bool,
        write: impl FnOnce() -> Result<Vec<u64>>,
    ) -> Result<Vec<SearchResult>> {
        let ids = write()?;
        if !readable {
            let payload = serde_json::json!({ "affected_count": ids.len() });
            let result = SearchResult::new(crate::Point::metadata_only(0, payload), 0.0);
            return Ok(vec![result]);
        }
        Ok(collection
            .query_rows(&ids)?
            .into_iter()
            .flatten()
            .map(|point| SearchResult::new(point, 0.0))
            .collect())
    }
}
