//! VelesQL query execution for [`GraphCollection`].

use std::collections::HashMap;

use crate::collection::search::query::match_exec::MatchResult;
use crate::error::Result;
use crate::point::SearchResult;

use super::graph_collection::GraphCollection;

impl GraphCollection {
    /// Executes a parsed `VelesQL` query.
    ///
    /// It reads this collection's rows alone: an aggregation (use
    /// `execute_aggregate`), a scalar subquery, and a JOIN, a set-operation
    /// operand or a MATCH `@collection` on another collection are refused
    /// with `VELES-010` — run those through the `Database`.
    ///
    /// # Errors
    ///
    /// Returns an error if the query is invalid or execution fails.
    pub fn execute_query(
        &self,
        query: &crate::velesql::Query,
        params: &HashMap<String, serde_json::Value>,
    ) -> Result<Vec<SearchResult>> {
        // `search.max_results` bounds the caller-visible row count (#2591);
        // `usize::MAX` when no `Database` pushed a cap at open.
        let own = self.inner.own_read(query)?;
        let mut results = self.inner.execute_query(&own, params)?;
        results.truncate(self.inner.runtime_max_results());
        Ok(results)
    }

    /// Executes a query with instrumentation and returns plan + actual stats:
    /// `query`, or the read an `EXPLAIN` statement carries.
    ///
    /// # Errors
    ///
    /// What [`Self::execute_query`] refuses, with the same code; a statement
    /// that is no read has no plan (`VELES-010`).
    pub fn explain_analyze_query(
        &self,
        query: &crate::velesql::Query,
        params: &HashMap<String, serde_json::Value>,
    ) -> Result<crate::velesql::ExplainOutput> {
        self.inner.explain_analyze_query(query, params)
    }

    /// Executes a raw VelesQL string, parsing it before execution.
    ///
    /// It reads this collection's rows alone: an aggregation (use
    /// `execute_aggregate`), a scalar subquery, and a JOIN, a set-operation
    /// operand or a MATCH `@collection` on another collection are refused
    /// with `VELES-010` — run those through the `Database`.
    ///
    /// # Errors
    ///
    /// - Returns an error if the SQL string cannot be parsed.
    /// - Returns an error if query execution fails.
    pub fn execute_query_str(
        &self,
        sql: &str,
        params: &HashMap<String, serde_json::Value>,
    ) -> Result<Vec<SearchResult>> {
        let query = self.inner.query.query_cache.parse(sql)?;
        let own = self.inner.own_read(&query)?;
        let mut results = self.inner.execute_query(&own, params)?;
        results.truncate(self.inner.runtime_max_results());
        Ok(results)
    }

    /// Executes a MATCH graph pattern query.
    ///
    /// # Errors
    ///
    /// Returns an error if the query cannot be executed.
    pub fn execute_match(
        &self,
        match_clause: &crate::velesql::MatchClause,
        params: &HashMap<String, serde_json::Value>,
    ) -> Result<Vec<MatchResult>> {
        let mut results = self.inner.execute_match(match_clause, params)?;
        results.truncate(self.inner.runtime_max_results());
        Ok(results)
    }

    /// Executes a MATCH query with vector similarity scoring: a row is kept
    /// when its score is on `similarity_threshold`'s side under the
    /// collection's metric (at least it for a similarity, at most it for a
    /// distance); `None` keeps every scored row.
    ///
    /// # Errors
    ///
    /// Returns an error on a non-finite threshold, dimension mismatch or
    /// execution failure.
    pub fn execute_match_with_similarity(
        &self,
        match_clause: &crate::velesql::MatchClause,
        query_vector: &[f32],
        similarity_threshold: Option<f32>,
        params: &HashMap<String, serde_json::Value>,
    ) -> Result<Vec<MatchResult>> {
        let mut results = self.inner.execute_match_with_similarity(
            match_clause,
            query_vector,
            similarity_threshold,
            params,
        )?;
        results.truncate(self.inner.runtime_max_results());
        Ok(results)
    }

    /// Executes a MATCH query through the cost-based planner, returning ordered
    /// [`MatchResult`]s with RETURN `ORDER BY`, deterministic tie-break, and
    /// post-sort LIMIT applied — identical to the SQL `/query` path (backlog #1).
    ///
    /// This is the single ordered-MATCH entry point non-SQL surfaces should
    /// route through so every surface ranks identically.
    ///
    /// # Errors
    ///
    /// Returns an error if a guard-rail pre-check fails, or if traversal,
    /// ordering, or execution fails.
    pub fn match_query_ordered(
        &self,
        match_clause: &crate::velesql::MatchClause,
        params: &HashMap<String, serde_json::Value>,
    ) -> Result<Vec<MatchResult>> {
        let mut results = self.inner.match_query_ordered(match_clause, params)?;
        results.truncate(self.inner.runtime_max_results());
        Ok(results)
    }
}
