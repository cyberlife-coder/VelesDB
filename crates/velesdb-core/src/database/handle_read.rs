//! The read a collection handle runs: one entry point, so every binding that
//! hands out handles returns the same thing for the same statement —
//! `SELECT COUNT(*)` through a Python handle and through a mobile handle
//! alike.

use std::collections::HashMap;

use super::operation_kind::operation_kind;
use super::read_authorization::GateDecisions;
use super::Database;
use crate::error::{Error, Result};
use crate::point::{Point, SearchResult};
use crate::velesql::Query;

/// What [`Database::execute_handle_read`] returns.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum HandleRead {
    /// The rows of a SELECT, a MATCH, `SELECT EDGES`, `SHOW`, `DESCRIBE` or
    /// `EXPLAIN`.
    Rows(Vec<SearchResult>),
    /// An aggregation's result, as [`Database::execute_aggregate`] returns
    /// it: the groups of a `GROUP BY` (an array), else its one object, or an
    /// empty array when the window leaves that row out.
    Aggregate(serde_json::Value),
}

impl HandleRead {
    /// The result as rows, for a surface whose only shape is a row list: an
    /// aggregation's object (each group of a `GROUP BY`) becomes one row
    /// whose payload is that object, with id `0` and score `0`.
    #[must_use]
    pub fn into_rows(self) -> Vec<SearchResult> {
        let aggregate_row =
            |object: serde_json::Value| SearchResult::new(Point::metadata_only(0, object), 0.0);
        match self {
            Self::Rows(rows) => rows,
            Self::Aggregate(serde_json::Value::Array(groups)) => {
                groups.into_iter().map(aggregate_row).collect()
            }
            Self::Aggregate(one) => vec![aggregate_row(one)],
        }
    }
}

/// Refuses an aggregation ([`Query::is_aggregation`]) on
/// [`Database::execute_query`], whose answer is the rows a statement reads:
/// it used to return the rows a `COUNT(*)` counts instead of the count. The
/// statement is checked first (`velesql::ensure_runnable`), so a malformed
/// aggregation keeps its own refusal (a compound's `V019` among them).
pub(super) fn refuse_aggregation_rows(query: &Query) -> Result<()> {
    if !query.is_aggregation() {
        return Ok(());
    }
    crate::velesql::ensure_runnable(query)?;
    Err(Error::Query(
        "execute_query returns rows, and this statement is an aggregation (COUNT, SUM, AVG, \
         MIN, MAX or GROUP BY): run it through Database::execute_statement, which returns its \
         groups, or execute_aggregate"
            .to_string(),
    ))
}

impl Database {
    /// Runs `query` routed as every surface routes a statement: an
    /// aggregation ([`Query::is_aggregation`]) through
    /// [`Self::execute_aggregate`], every other statement through
    /// [`Self::execute_query`]. A surface whose only shape is a row list
    /// reads an aggregation as one row per group ([`HandleRead::into_rows`]).
    ///
    /// # Errors
    ///
    /// Whatever the statement's own execution returns.
    pub fn execute_statement(
        &self,
        query: &Query,
        params: &HashMap<String, serde_json::Value>,
    ) -> Result<HandleRead> {
        if query.is_aggregation() {
            return self
                .execute_aggregate(query, params)
                .map(HandleRead::Aggregate);
        }
        self.execute_query(query, params).map(HandleRead::Rows)
    }

    /// Runs `query` as the handle of `collection` reads it: refused unless
    /// read-only, scoped to `collection` by [`Self::scope_handle_read`], then
    /// routed by [`Self::execute_statement`].
    ///
    /// # Errors
    ///
    /// `VELES-010` for a statement that writes or reads another collection
    /// ([`scope_to_collection`](crate::velesql::scope_to_collection)), and
    /// whatever the statement's own execution returns.
    pub fn execute_handle_read(
        &self,
        collection: &str,
        query: &Query,
        params: &HashMap<String, serde_json::Value>,
    ) -> Result<HandleRead> {
        crate::velesql::ensure_read_only(query)?;
        let scoped = self.scope_handle_read(collection, query)?;
        self.execute_statement(&scoped, params)
    }

    /// `query` scoped to the handle of `collection`
    /// ([`scope_to_collection`](crate::velesql::scope_to_collection)), its
    /// `FROM` nominal only while it names no other collection of this
    /// database: a `FROM` naming one is refused, never read as the
    /// handle's own rows. What every binding's collection handle runs a
    /// statement through — `query`, `explain`, `match_query`.
    ///
    /// # Errors
    ///
    /// For a `FROM` naming another collection: the statement's own refusal
    /// when no engine runs it, the read gate's when the caller may not read
    /// that collection — whether it exists or not —, `VELES-010` when it
    /// exists. Then [`scope_to_collection`](crate::velesql::scope_to_collection)'s
    /// refusals.
    pub fn scope_handle_read<'q>(
        &self,
        collection: &str,
        query: &'q Query,
    ) -> Result<std::borrow::Cow<'q, Query>> {
        if let Some(other) = crate::velesql::written_name(query).filter(|name| *name != collection)
        {
            self.refuse_another_collection(collection, query, other)?;
        }
        crate::velesql::scope_to_collection(query, collection)
    }

    /// Refuses `query`, a read on the handle of `collection` whose `FROM`
    /// names `other`, when `other` is a collection of this database. The read
    /// gate decides `other` before it is looked up, so a caller who may not
    /// read it learns nothing about whether it exists; the statement's own
    /// shape is refused before both, as on every entry point.
    fn refuse_another_collection(
        &self,
        collection: &str,
        query: &Query,
        other: &str,
    ) -> Result<()> {
        crate::velesql::ensure_runnable(query)?;
        let decisions = GateDecisions::default();
        // No MATCH gets here (it writes no name), so no parameter names one.
        for read in query.gate_reads(&HashMap::new())? {
            if read.collection == other {
                self.scope_filter(other, operation_kind(read.access), &decisions)?;
            }
        }
        if !self.list_collections().iter().any(|name| name == other) {
            return Ok(());
        }
        Err(Error::Query(format!(
            "the handle of collection '{collection}' reads its own rows only, and this \
             statement's FROM names the collection '{other}': run it on that collection's \
             handle or through the database's own query entry point"
        )))
    }
}

#[cfg(test)]
#[path = "handle_read_tests.rs"]
mod tests;
