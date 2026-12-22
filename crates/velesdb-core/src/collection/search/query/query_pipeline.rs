//! Pipeline helper methods for query execution.
//!
//! Extracted from `query/mod.rs` to keep file NLOC under 500.
//! All methods here are `impl Collection` helpers used by the
//! SELECT / MATCH execution pipeline.

use super::options::{ExtractedComponents, QueryFinalizationContext, MAX_LIMIT};
use super::vector_group_by;
use super::CountedExecution;
use crate::collection::types::Collection;
use crate::error::Result;
use crate::point::SearchResult;

impl Collection {
    /// Dispatches a MATCH query if the query contains a `match_clause`.
    ///
    /// Returns `Ok(Some(results))` when the MATCH path was taken, `Ok(None)` otherwise.
    /// LET bindings are not yet supported with MATCH queries (v1.10) -- an explicit
    /// error is returned instead of silently discarding them.
    pub(super) fn try_dispatch_match(
        &self,
        query: &crate::velesql::Query,
        params: &std::collections::HashMap<String, serde_json::Value>,
        ctx: &crate::guardrails::QueryContext,
        sources: &super::match_exec::MatchSources,
    ) -> Result<Option<Vec<SearchResult>>> {
        let Some(match_clause) = query.match_clause.as_ref() else {
            return Ok(None);
        };
        if !query.let_bindings.is_empty() {
            return Err(crate::error::Error::Query(
                "LET bindings are not supported with MATCH queries in this version".to_string(),
            ));
        }
        Ok(Some(self.dispatch_match_query(
            match_clause,
            params,
            ctx,
            sources,
        )?))
    }

    /// Like [`execute_query`](Self::execute_query) but also returns the
    /// graph-traversal counters `(nodes_visited, edges_traversed)` measured
    /// during MATCH execution. Non-MATCH (SELECT/vector) queries report
    /// `(_, 0, 0)`. Used by EXPLAIN ANALYZE to report real counts instead of a
    /// result-row proxy.
    ///
    /// # Errors
    ///
    /// Returns an error if the query cannot be executed.
    pub(crate) fn execute_query_counted(
        &self,
        query: &crate::velesql::Query,
        params: &std::collections::HashMap<String, serde_json::Value>,
    ) -> Result<CountedExecution> {
        self.execute_query_counted_reading(
            query,
            params,
            &super::match_exec::MatchSources::default(),
        )
    }

    /// [`Self::execute_query_counted`] whose MATCH `@collection`-annotated
    /// nodes read `sources` too: the database's entry point, which resolves
    /// them.
    ///
    /// # Errors
    ///
    /// Returns an error if the query cannot be executed.
    pub(crate) fn execute_query_counted_reading(
        &self,
        query: &crate::velesql::Query,
        params: &std::collections::HashMap<String, serde_json::Value>,
        sources: &super::match_exec::MatchSources,
    ) -> Result<CountedExecution> {
        // Only a standalone MATCH query carries traversal counters. Run it
        // through the same context + dispatch as execute_query, then read the
        // counters the executor recorded into the query context. is_match_query
        // guarantees try_dispatch_match returns Some.
        if query.is_match_query() && query.compound.is_none() {
            let ctx = self.prepare_query_context(query, "default")?;
            let results = self
                .try_dispatch_match(query, params, &ctx, sources)?
                .unwrap_or_default();
            return Ok(CountedExecution {
                nodes_visited: ctx.traversal_nodes_visited(),
                edges_traversed: ctx.traversal_edges_traversed(),
                executed_filter_strategy: None,
                results,
            });
        }
        // Single SELECT: the traced core also reports which filter strategy
        // the executor ran. Compound queries execute several selects — a
        // single reported strategy would be ambiguous, so they report none.
        if query.compound.is_none() {
            let (results, strategy) = self.execute_query_traced(query, params, "default")?;
            return Ok(CountedExecution {
                results,
                nodes_visited: 0,
                edges_traversed: 0,
                executed_filter_strategy: strategy,
            });
        }
        Ok(CountedExecution {
            results: self.execute_query(query, params)?,
            nodes_visited: 0,
            edges_traversed: 0,
            executed_filter_strategy: None,
        })
    }

    /// Computes the effective `(limit, fetch_limit)` from a SELECT statement.
    ///
    /// `limit` is the final row count requested by the user (capped at [`MAX_LIMIT`]);
    /// without an explicit LIMIT clause the engine default
    /// [`DEFAULT_SELECT_LIMIT`](crate::velesql::DEFAULT_SELECT_LIMIT) applies.
    /// `fetch_limit` adds the OFFSET so that post-processing can skip rows and still
    /// return `limit` results. A page that
    /// [materialises](crate::velesql::SelectStatement::page_materialises)
    /// reads at most [`MAX_LIMIT`] rows, validation having refused a deeper
    /// one (`V024`); a scan reads its page however deep.
    pub(super) fn compute_fetch_limit(stmt: &crate::velesql::SelectStatement) -> (usize, usize) {
        let limit = usize::try_from(stmt.limit.unwrap_or(crate::velesql::DEFAULT_SELECT_LIMIT))
            .unwrap_or(MAX_LIMIT)
            .min(MAX_LIMIT);
        let offset_val = stmt
            .offset
            .map_or(0, |o| usize::try_from(o).unwrap_or(usize::MAX));
        let fetch_limit = limit.saturating_add(offset_val);
        debug_assert!(
            fetch_limit <= MAX_LIMIT || !stmt.page_materialises(),
            "validation refuses a materialised page past row {MAX_LIMIT}: {fetch_limit}"
        );
        (limit, fetch_limit)
    }

    /// Attempts early-return paths or validates LET-binding compatibility.
    ///
    /// When `let_bindings` is empty, delegates to [`Self::try_early_return_path`] for
    /// NOT-similarity, union, and sparse fast paths. When LET bindings are present,
    /// checks that the query shape is compatible -- unsupported shapes get an explicit
    /// error instead of silent fallthrough.
    ///
    /// Returns `Ok(Some(results))` if an early path was taken, `Ok(None)` to continue
    /// to the main dispatch.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn try_early_return_or_guard_let(
        &self,
        query: &crate::velesql::Query,
        stmt: &crate::velesql::SelectStatement,
        params: &std::collections::HashMap<String, serde_json::Value>,
        extracted: &ExtractedComponents,
        fetch_limit: usize,
        ctx: &crate::guardrails::QueryContext,
    ) -> Result<Option<Vec<SearchResult>>> {
        if query.let_bindings.is_empty() {
            return self.try_early_return_path(stmt, params, extracted, fetch_limit, ctx);
        }
        Self::validate_let_binding_support(extracted)?;
        Ok(None)
    }

    /// Validates that LET bindings are compatible with the extracted query shape.
    ///
    /// LET bindings require [`Self::finalize_query_results`] which early-return paths
    /// bypass. Returns an explicit error for unsupported combinations.
    pub(super) fn validate_let_binding_support(extracted: &ExtractedComponents) -> Result<()> {
        let unsupported = if extracted.sparse_vector_search.is_some() {
            Some("SPARSE_NEAR")
        } else if extracted.fused_search.is_some() {
            // NEAR_FUSED routes through the fused early-return path, which LET
            // bypasses — without this guard the fused vectors would be silently
            // dropped to a non-fused scan (same class as the SPARSE_NEAR guard).
            Some("NEAR_FUSED")
        } else if extracted.similarity_scan {
            Some("exhaustive similarity() scan")
        } else {
            None
        };
        if let Some(shape) = unsupported {
            return Err(crate::error::Error::Query(format!(
                "LET bindings are not supported with {shape} queries in this version"
            )));
        }
        Ok(())
    }

    /// Phase 1: Guard-rail pre-checks, context creation, and query validation.
    ///
    /// Creates a [`QueryContext`](crate::guardrails::QueryContext) with optional
    /// timeout override from `WITH (timeout_ms=N)`.
    pub(crate) fn prepare_query_context(
        &self,
        query: &crate::velesql::Query,
        client_id: &str,
    ) -> Result<crate::guardrails::QueryContext> {
        self.runtime
            .guard_rails
            .pre_check(client_id)
            .map_err(crate::error::Error::from)?;

        let mut ctx = self.runtime.guard_rails.create_context();

        // WITH (timeout_ms=N) can only shorten the collection's limit for this
        // query (`QueryLimits::client_timeout_ms`; 0 keeps the limit), and the
        // context classifies whose budget a timeout under it ran out of.
        if let Some(requested_ms) = query
            .select
            .with_clause
            .as_ref()
            .and_then(crate::velesql::WithClause::get_timeout_ms)
        {
            ctx.set_client_timeout_ms(requested_ms);
        }

        crate::velesql::QueryValidator::validate(query)?;

        Ok(ctx)
    }

    /// Phase 3: Join analysis, guard-rail checks, post-processing, and stats update.
    pub(super) fn finalize_query_results(
        &self,
        results: &mut Vec<SearchResult>,
        fctx: &QueryFinalizationContext<'_>,
    ) -> Result<()> {
        // Run pushdown analysis for diagnostic tracing at Collection level.
        // Database::execute_select_operand runs JOIN pushdown.
        let _analysis = self.analyze_join_pushdown(fctx.stmt);
        *results = self.apply_select_postprocessing(
            fctx.stmt,
            std::mem::take(results),
            fctx.params,
            fctx.limit,
            fctx.let_bindings,
            super::WindowRankInputs::new(fctx.source, &fctx.ctx.window_rank_inputs),
        )?;
        // The guard-rails count the rows the statement returns, after its
        // window, on every path (`Self::finalize_ranked_and_check`).
        self.check_guardrails_and_record(fctx.ctx, results.len())?;

        // Update QueryPlanner adaptive stats for vector/SELECT queries (Fix #8).
        if fctx.extracted.vector_search.is_some() {
            let elapsed = fctx.started_at.elapsed();
            // Reason: u128->u64 cast; query durations < u64::MAX µs (~585 millennia)
            #[allow(clippy::cast_possible_truncation)]
            let vector_latency_us = elapsed.as_micros() as u64;
            self.query
                .query_planner
                .stats()
                .update_vector_latency(vector_latency_us);
        }
        Ok(())
    }

    /// Returns a copy of `query` whose WHERE is bound, or `None` when it has
    /// no WHERE clause: its scalar parameters and temporal operands resolved
    /// for this execution, every
    /// column its FROM side's name qualifies written as this collection's
    /// own ([`crate::velesql::resolve_base_qualifiers`] — `d.cat` in
    /// `FROM docs d` is the row's `cat`, as it is for a JOIN's base query),
    /// then its text `MATCH` leaves bound to this collection's hits for
    /// `reader` ([`Self::bind_where_text_matches`]).
    ///
    /// Resolving once at pipeline entry guarantees every downstream
    /// conversion to a payload [`Filter`](crate::filter::Filter) sees bound
    /// values: without this, `filter::Condition::from` would compare against
    /// the placeholder text `$name` ([`Value::to_json`](crate::velesql::Value::to_json))
    /// instead of the caller's value, returning wrong rows without error —
    /// and every evaluator reads a `MATCH` as the same hit set.
    ///
    /// # Errors
    ///
    /// Returns an error when a referenced parameter is missing or has an
    /// unsupported type, mirroring the vector-parameter paths.
    pub(super) fn bind_query_where(
        &self,
        query: &crate::velesql::Query,
        params: &std::collections::HashMap<String, serde_json::Value>,
        reader: super::text_match::WhereReader,
    ) -> Result<Option<crate::velesql::Query>> {
        let Some(cond) = query.select.where_clause.as_ref() else {
            return Ok(None);
        };
        let resolved = crate::velesql::resolve_base_qualifiers(
            &crate::velesql::bind_query_condition(cond, params)?,
            crate::velesql::base_side(&query.select),
        );
        let bound = self.bind_where_text_matches(&resolved, reader);
        let mut select = query.select.clone();
        select.where_clause = Some(bound);
        Ok(Some(crate::velesql::Query {
            select,
            ..query.clone()
        }))
    }

    /// Extracts all query components from the SELECT statement's WHERE
    /// clause, which its caller validated as written
    /// (`Collection::bind_select`).
    pub(super) fn extract_query_components(
        stmt: &crate::velesql::SelectStatement,
        params: &std::collections::HashMap<String, serde_json::Value>,
    ) -> Result<ExtractedComponents> {
        let mut vector_search = None;
        let mut similarity_conditions = Vec::new();
        let mut filter_condition = None;
        let mut graph_match_predicates = Vec::new();
        let mut sparse_vector_search = None;
        let mut fused_search = None;

        if let Some(ref cond) = stmt.where_clause {
            Self::collect_graph_match_predicates(cond, &mut graph_match_predicates);
            sparse_vector_search = Self::extract_sparse_vector_search(cond).cloned();
            fused_search = Self::extract_fused_vectors(cond, params)?;

            vector_search = Self::extract_vector_search(cond, params)?;
            similarity_conditions = Self::extract_all_similarity_conditions(cond, params)?;
            filter_condition = Some(cond.clone());
        }
        // A `SPARSE_NEAR` ranks its own rows and applies a `similarity()`
        // threshold beside it itself (`sparse_dispatch.rs`); the scan would
        // drop the sparse leaf.
        let similarity_scan = sparse_vector_search.is_none()
            && stmt.where_clause.as_ref().is_some_and(|cond| {
                Self::needs_similarity_scan(
                    cond,
                    &similarity_conditions,
                    vector_search.is_some() || fused_search.is_some(),
                )
            });

        Ok(ExtractedComponents {
            ordered_index_scores: None,
            ordered_prefilter: None,
            vector_search,
            similarity_conditions,
            filter_condition,
            graph_match_predicates,
            sparse_vector_search,
            fused_search,
            similarity_scan,
        })
    }

    /// Group scored source rows after joins and their filters have finished.
    /// A grouped ORDER BY reads the aggregate fields written into the payload.
    pub(super) fn group_select_rows<'s>(
        &self,
        stmt: &'s crate::velesql::SelectStatement,
        results: &mut Vec<SearchResult>,
        params: &std::collections::HashMap<String, serde_json::Value>,
        source: super::WindowScoreSource,
    ) -> Result<std::borrow::Cow<'s, crate::velesql::SelectStatement>> {
        if !stmt.is_vector_group_by() {
            return Ok(std::borrow::Cow::Borrowed(stmt));
        }
        let having = stmt
            .having
            .as_ref()
            .map(|h| Self::resolve_having_params(h, params))
            .transpose()?;
        let higher_is_better = source.higher_first(self.storage.config.read().metric);
        *results = vector_group_by::group_search_results(
            stmt,
            results,
            having.as_ref(),
            higher_is_better,
        )?;
        Ok(stmt.order_by_aggregates_as_fields()?)
    }

    /// Checks timeout and cardinality guard-rails, recording failure on violation.
    pub(super) fn check_guardrails_and_record(
        &self,
        ctx: &crate::guardrails::QueryContext,
        result_count: usize,
    ) -> Result<()> {
        if ctx.is_join_input() {
            return self.check_read_deadline(ctx);
        }
        self.finish_returned_rows(ctx, result_count)
    }

    /// Charges the final rows and records one successfully completed read.
    pub(crate) fn finish_returned_rows(
        &self,
        ctx: &crate::guardrails::QueryContext,
        result_count: usize,
    ) -> Result<()> {
        self.check_read_deadline(ctx)?;
        ctx.check_cardinality(result_count)
            .map_err(crate::error::Error::from)
            .inspect_err(|e| self.runtime.guard_rails.circuit_breaker.record_error(e))?;
        self.runtime.guard_rails.circuit_breaker.record_success();
        Ok(())
    }

    pub(crate) fn check_read_deadline(&self, ctx: &crate::guardrails::QueryContext) -> Result<()> {
        ctx.check_timeout()
            .map_err(crate::error::Error::from)
            .inspect_err(|e| self.runtime.guard_rails.circuit_breaker.record_error(e))
    }

    /// Executes a query with instrumentation and returns plan + actual stats.
    ///
    /// Builds the plan, times execution, and collects per-node statistics.
    /// Used by `VectorCollection` and `GraphCollection` newtypes.
    ///
    /// # Errors
    ///
    /// Returns an error if the query is invalid or execution fails.
    pub fn explain_analyze_query(
        &self,
        query: &crate::velesql::Query,
        params: &std::collections::HashMap<String, serde_json::Value>,
    ) -> Result<crate::velesql::ExplainOutput> {
        use crate::velesql::{build_leaf_node_stats, ActualStats, ExplainOutput, QueryPlan};

        // Thread the live indexed-field set and (for MATCH) the real graph
        // CollectionStats so the plan emits IndexLookup / a MatchTraversal node
        // with a calibrated strategy instead of a bare TableScan (backlog #14).
        // Cache fields are unavailable at the Collection level and remain None.
        let indexed = self.indexed_field_names();
        let match_stats = self.compute_match_collection_stats();
        let plan = QueryPlan::from_query_with_all_stats(query, &indexed, None, Some(&match_stats));

        let start = std::time::Instant::now();
        let counted = self.execute_query_counted(query, params)?;
        let stats = ActualStats::from_counted(
            counted.results.len() as u64,
            start.elapsed(),
            counted.nodes_visited,
            counted.edges_traversed,
        )
        .with_executed_filter_strategy(counted.executed_filter_strategy);
        let node_stats = build_leaf_node_stats(&plan.root, stats.actual_rows, stats.actual_time_ms);
        let mut output = ExplainOutput::with_stats(plan, stats, node_stats);

        // Issue #469 Phase 2: attach EMA-calibrated ms_per_cost_unit if the
        // feedback loop is warm (≥ MIN_SAMPLES observations on this collection).
        if let Some(ms_per_unit) = self.query.query_planner.adjusted_ms_per_cost_unit() {
            output = output.with_feedback_calibration(
                ms_per_unit,
                self.query.query_planner.cbo_sample_count(),
            );
        }

        Ok(output)
    }
}
