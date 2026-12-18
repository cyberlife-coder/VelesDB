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

    /// `rows`, refused when they are more than the ceiling.
    pub(crate) fn admitted<T>(&self, rows: Vec<T>) -> Result<Vec<T>> {
        self.admit_result_rows(rows.len())?;
        Ok(rows)
    }

    /// Refuses a statement whose `LIMIT` asks for more rows than the ceiling.
    pub(crate) fn admit_statement(&self, query: &Query) -> Result<()> {
        crate::guardrails::admit_statement(query, self.runtime_max_results())
    }

    /// Refuses a MATCH whose `RETURN` `LIMIT` asks for more rows than the
    /// ceiling.
    pub(crate) fn admit_match(&self, clause: &MatchClause) -> Result<()> {
        crate::guardrails::admit_match_clause(clause, self.runtime_max_results())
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

    /// `sql` parsed through the collection's query cache.
    pub(crate) fn parse_query(&self, sql: &str) -> Result<std::sync::Arc<Query>> {
        Ok(self.query.query_cache.parse(sql)?)
    }
}
