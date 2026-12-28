//! The `search.max_results` ceiling a `Database` pushes into the
//! collections it serves (#2591), checked at the typed wrappers: a request
//! above it is refused, never cut ([`crate::guardrails`] owns the rule).
//! Inside the engine, compound operands and MATCH candidate pools keep their
//! own fetch windows; only what a caller receives is bounded.

use super::Collection;
use crate::error::Result;
use crate::velesql::{MatchClause, Query};

impl Collection {
    /// `rows` when it is within the ceiling; the ceiling's refusal otherwise.
    pub(crate) fn admit_result_rows(&self, rows: usize) -> Result<usize> {
        crate::guardrails::admit_result_rows(rows, self.runtime_max_results())
    }

    /// Runs `read`, a MATCH whose clause is `clause`, within the ceiling
    /// ([`crate::guardrails::within_limit`]): its `RETURN` `LIMIT` before,
    /// the rows it returns after.
    pub(crate) fn within_match<T>(
        &self,
        clause: &MatchClause,
        read: impl FnOnce() -> Result<Vec<T>>,
    ) -> Result<Vec<T>> {
        let limit = clause.return_clause.limit;
        crate::guardrails::within_limit(limit, self.runtime_max_results(), read, Vec::len)
    }

    /// Runs `read`, the whole statement `query`, within the ceiling
    /// ([`crate::guardrails::within_ceiling`]); `rows` counts its answer.
    pub(crate) fn within_ceiling<T>(
        &self,
        query: &Query,
        read: impl FnOnce() -> Result<T>,
        rows: impl FnOnce(&T) -> usize,
    ) -> Result<T> {
        crate::guardrails::within_ceiling(query, self.runtime_max_results(), read, rows)
    }

    /// The next scroll page of at most `batch_size` rows. A `batch_size`
    /// above the ceiling is refused, never cut: a page is a per-call row
    /// set like any other (#2591).
    pub(crate) fn scroll_within_ceiling(
        &self,
        cursor: Option<u64>,
        batch_size: usize,
        filter: Option<&crate::filter::Filter>,
    ) -> Result<super::ScrollBatch> {
        self.scroll_batch(cursor, self.admit_result_rows(batch_size)?, filter)
    }

    /// `sql` parsed through the collection's query cache.
    pub(crate) fn parse_query(&self, sql: &str) -> Result<std::sync::Arc<Query>> {
        Ok(self.query.query_cache.parse(sql)?)
    }
}
