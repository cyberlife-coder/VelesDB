//! The read a collection handle runs: one entry point, so every binding that
//! hands out handles returns the same thing for the same statement —
//! `SELECT COUNT(*)` through a Python handle and through a mobile handle
//! alike.

use std::collections::HashMap;

use super::Database;
use crate::error::Result;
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
    /// it: the groups of a `GROUP BY` (an array), else its one object.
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

impl Database {
    /// Runs `query` as the handle of `collection` reads it: refused unless
    /// read-only, scoped to `collection` by
    /// [`read_on_collection`](crate::velesql::read_on_collection), then
    /// routed as every surface routes a statement — an aggregation
    /// ([`SelectStatement::is_aggregation_query`](crate::velesql::SelectStatement::is_aggregation_query))
    /// through [`Self::execute_aggregate`], every other statement through
    /// [`Self::execute_query`].
    ///
    /// # Errors
    ///
    /// `VELES-010` for a statement that writes, and whatever the statement's
    /// own execution returns.
    pub fn execute_handle_read(
        &self,
        collection: &str,
        query: &Query,
        params: &HashMap<String, serde_json::Value>,
    ) -> Result<HandleRead> {
        let scoped = crate::velesql::read_on_collection(query, collection)?;
        if !scoped.is_match_query() && scoped.select.is_aggregation_query() {
            return self
                .execute_aggregate(&scoped, params)
                .map(HandleRead::Aggregate);
        }
        self.execute_query(&scoped, params).map(HandleRead::Rows)
    }
}

#[cfg(test)]
#[path = "handle_read_tests.rs"]
mod tests;
