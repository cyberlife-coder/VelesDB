//! VelesQL query execution for [`GraphCollection`].

use std::collections::HashMap;

use crate::collection::search::query::match_exec::MatchResult;
use crate::error::Result;
use crate::point::SearchResult;

use super::graph_collection::GraphCollection;

impl GraphCollection {
    /// Executes a parsed `VelesQL` query.
    ///
    /// # Errors
    ///
    /// Returns an error if the query is invalid or execution fails.
    pub fn execute_query(
        &self,
        query: &crate::velesql::Query,
        params: &HashMap<String, serde_json::Value>,
    ) -> Result<Vec<SearchResult>> {
        // `search.max_results` bounds the caller-visible row count (#2591):
        // above it the request is refused; no `Database`, no ceiling.
        self.inner
            .within_ceiling(query, || self.inner.execute_query(query, params), Vec::len)
    }

    /// Executes a query with instrumentation and returns plan + actual stats.
    ///
    /// Runs on this collection alone, as [`crate::Database::explain_analyze_query`]
    /// runs on the database: it hands back a plan and its statistics, not
    /// rows, so neither measures it against `search.max_results`.
    ///
    /// # Errors
    ///
    /// Returns an error if the query is invalid or execution fails.
    pub fn explain_analyze_query(
        &self,
        query: &crate::velesql::Query,
        params: &HashMap<String, serde_json::Value>,
    ) -> Result<crate::velesql::ExplainOutput> {
        self.inner.explain_analyze_query(query, params)
    }

    /// Executes a raw VelesQL string, parsing it before execution.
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
        let query = self.inner.parse_query(sql)?;
        self.execute_query(&query, params)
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
        self.inner.within_match(match_clause, || {
            self.inner.execute_match(match_clause, params)
        })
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
        self.inner.within_match(match_clause, || {
            self.inner.execute_match_with_similarity(
                match_clause,
                query_vector,
                similarity_threshold,
                params,
            )
        })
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
        self.inner.within_match(match_clause, || {
            self.inner.match_query_ordered(match_clause, params)
        })
    }
}
