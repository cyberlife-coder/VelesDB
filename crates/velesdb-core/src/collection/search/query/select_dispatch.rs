//! Internal dispatch helpers for SELECT query execution.
//!
//! Extracted from the main `query/mod.rs` to keep that file under 500 NLOC.
//! These methods handle CBO strategy, main SELECT dispatch, JOIN pushdown
//! analysis, and post-processing (DISTINCT / ORDER BY / LIMIT).
//!
//! MATCH-specific dispatch lives in `match_dispatch.rs` (Extract Module).

use crate::collection::types::Collection;
use crate::error::Result;
use crate::point::SearchResult;

use super::{pushdown, ExtractedComponents, MAX_LIMIT};
use crate::velesql::distinct_evaluator;

/// Names a set operand retains for its compound's ordering, `None` for a
/// statement of its own, and the primary score's source.
#[derive(Clone, Copy)]
pub(crate) struct WindowRankInputs<'a> {
    names: Option<&'a [String]>,
    pub(super) source: super::WindowScoreSource,
}

impl<'a> WindowRankInputs<'a> {
    pub(crate) fn new(
        source: super::WindowScoreSource,
        ctx: &'a crate::guardrails::QueryContext,
    ) -> Self {
        let names = ctx.window_rank_inputs.as_deref();
        Self { names, source }
    }
}

impl Collection {
    /// Computes the CBO execution strategy and over-fetch factor for the query.
    ///
    /// Routes between two planner entry points depending on query shape
    /// (issue #467 closure):
    ///
    /// - **Queries with `ORDER BY similarity()`** must preserve HNSW's natural
    ///   similarity ordering, so the planner forces `VectorFirst` via
    ///   [`QueryPlanner::choose_hybrid_strategy`], which additionally computes
    ///   a selectivity-aware over-fetch factor clamped to `[2.0, 10.0]` when
    ///   a filter is present. A pure-cost comparison would occasionally pick
    ///   `GraphFirst` and lose the natural ordering — observable
    ///   as scrambled top-k for `ORDER BY similarity() DESC LIMIT k` queries.
    /// - **All other queries** use the calibrated
    ///   [`QueryPlanner::choose_strategy_with_cbo_and_overfetch`] path, which
    ///   derives I/O / CPU weights from `OperationCostFactors` (or defaults
    ///   when the collection was never analyzed).
    ///
    /// [`QueryPlanner::choose_hybrid_strategy`]: crate::velesql::QueryPlanner::choose_hybrid_strategy
    /// [`QueryPlanner::choose_strategy_with_cbo_and_overfetch`]: crate::velesql::QueryPlanner::choose_strategy_with_cbo_and_overfetch
    pub(super) fn compute_cbo_strategy(
        &self,
        stmt: &crate::velesql::SelectStatement,
        filter_condition: Option<&crate::velesql::Condition>,
        limit: usize,
    ) -> (crate::velesql::ExecutionStrategy, usize) {
        // `filter_condition` is the WHERE clause AFTER `extract_vector_search`
        // and similarity extraction — for pure `vector NEAR $v` queries the
        // residual is a vector-only node that carries no selectivity signal.
        // Strip the vector-family subtree so the CBO does not compute a
        // spurious over-fetch (Devin PR #613 finding 3).
        let meaningful_filter = filter_condition.and_then(crate::velesql::strip_vector_predicates);
        let effective_filter = meaningful_filter.as_ref();

        if Self::has_order_by_similarity(stmt) {
            return self.cbo_strategy_for_order_by_similarity(effective_filter, limit);
        }
        let col_stats = self.get_stats();
        let result = self
            .query
            .query_planner
            .choose_strategy_with_cbo_and_overfetch(&col_stats, effective_filter, limit);
        tracing::debug!(
            strategy = ?result.0, over_fetch = result.1,
            "CBO selected execution strategy (calibrated cost path)"
        );
        result
    }

    /// Returns `true` when the ORDER BY clause contains at least one
    /// expression whose final ordering reduces to `similarity()` under a
    /// monotonic transform. This routes the query through
    /// `choose_hybrid_strategy` so HNSW's natural similarity ordering is
    /// preserved by the executor.
    ///
    /// Detected shapes:
    /// - Top-level `OrderByExpr::Similarity(_)` / `OrderByExpr::SimilarityBare`.
    /// - `OrderByExpr::Arithmetic(...)` whose expression tree contains a
    ///   `Similarity` node and **no other `Variable` reference** — i.e.
    ///   `similarity() * 2.0`, `0.5 * similarity() + 0.25`,
    ///   `-similarity() + 1.0` are all monotonic (Devin PR #613 finding 1).
    ///
    /// Composite expressions such as `0.7 * similarity() + 0.3 * bm25_score`
    /// carry a `Variable` node and are deliberately NOT detected — their
    /// final ordering differs from pure similarity, so forcing VectorFirst
    /// would trade correctness for an inconsequential optimisation.
    fn has_order_by_similarity(stmt: &crate::velesql::SelectStatement) -> bool {
        let Some(order_by) = stmt.order_by.as_ref() else {
            return false;
        };
        order_by
            .iter()
            .any(|item| Self::order_by_item_reduces_to_similarity(&item.expr))
    }

    /// Helper for [`Self::has_order_by_similarity`]. Kept as an associated function
    /// so the match arm can delegate to the arithmetic-expression walker
    /// without inflating the outer method's cyclomatic complexity.
    fn order_by_item_reduces_to_similarity(expr: &crate::velesql::OrderByExpr) -> bool {
        use crate::velesql::OrderByExpr;
        match expr {
            OrderByExpr::Similarity(_) | OrderByExpr::SimilarityBare => true,
            OrderByExpr::Arithmetic(arith) => {
                Self::arith_contains_similarity(arith) && !Self::arith_contains_variable(arith)
            }
            _ => false,
        }
    }

    /// Returns `true` if any node in the arithmetic expression tree is a
    /// `Similarity` call.
    fn arith_contains_similarity(expr: &crate::velesql::ArithmeticExpr) -> bool {
        use crate::velesql::ArithmeticExpr;
        match expr {
            ArithmeticExpr::Similarity(_) => true,
            ArithmeticExpr::BinaryOp { left, right, .. } => {
                Self::arith_contains_similarity(left) || Self::arith_contains_similarity(right)
            }
            _ => false,
        }
    }

    /// Returns `true` if any node in the arithmetic expression tree is a
    /// `Variable` reference — used to reject composite scoring like
    /// `similarity() + bm25_score`.
    fn arith_contains_variable(expr: &crate::velesql::ArithmeticExpr) -> bool {
        use crate::velesql::ArithmeticExpr;
        match expr {
            ArithmeticExpr::Variable(_) => true,
            ArithmeticExpr::BinaryOp { left, right, .. } => {
                Self::arith_contains_variable(left) || Self::arith_contains_variable(right)
            }
            _ => false,
        }
    }

    /// CBO path for queries that carry `ORDER BY similarity()` in their
    /// projection. Delegates to [`QueryPlanner::choose_hybrid_strategy`] so
    /// the returned `HybridExecutionPlan.strategy` is always `VectorFirst`
    /// and the over-fetch factor reflects the calibrated selectivity.
    ///
    /// [`QueryPlanner::choose_hybrid_strategy`]: crate::velesql::QueryPlanner::choose_hybrid_strategy
    fn cbo_strategy_for_order_by_similarity(
        &self,
        filter_condition: Option<&crate::velesql::Condition>,
        limit: usize,
    ) -> (crate::velesql::ExecutionStrategy, usize) {
        let col_stats = self.get_stats();
        let estimated_selectivity = filter_condition.map(|cond| {
            crate::velesql::CostEstimator::new(&col_stats)
                .estimate_condition_selectivity(cond)
                .clamp(0.001, 1.0)
        });
        // Reason: execution limit already clamped upstream to `usize::MAX`
        // equivalent values; `u64::try_from(usize)` never fails on 64-bit
        // targets and saturates on 32-bit.
        let limit_u64 = u64::try_from(limit).unwrap_or(u64::MAX);
        let plan = self.query.query_planner.choose_hybrid_strategy(
            true, // has_order_by_similarity
            filter_condition.is_some(),
            Some(limit_u64),
            estimated_selectivity,
        );
        // Reason: `choose_hybrid_strategy` with `has_order_by_similarity = true`
        // produces `over_fetch_factor` in `[1.0, 10.0]` — either `1.0` when no
        // filter is present, or `(1.0 / selectivity).clamp(2.0, 10.0)` with a
        // filter (planner.rs:265-275). Ceil-to-usize is therefore safe and
        // lossless. `.max(1)` guards against a degenerate planner output
        // (would be a bug, not a truncation).
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss
        )]
        let over_fetch = (plan.over_fetch_factor.ceil() as usize).max(1);
        tracing::debug!(
            strategy = ?plan.strategy,
            over_fetch,
            use_early_termination = plan.use_early_termination,
            recompute_scores = plan.recompute_scores,
            "CBO selected execution strategy (ORDER BY similarity() path)"
        );
        (plan.strategy, over_fetch)
    }

    /// How the main SELECT fetches its candidates, decided before anything
    /// is read ([`MainSelectFetch`]).
    fn plan_main_select(
        &self,
        stmt: &crate::velesql::SelectStatement,
        extracted: &ExtractedComponents,
        limit: usize,
    ) -> MainSelectFetch {
        let (strategy, over_fetch) =
            self.compute_cbo_strategy(stmt, extracted.filter_condition.as_ref(), limit);
        MainSelectFetch {
            execution_limit: main_select_execution_limit(extracted, limit),
            reads_all_candidates: Self::graph_or_reads_all_candidates(stmt, extracted),
            strategy,
            over_fetch,
        }
    }

    /// Dispatches the main SELECT query path and returns the candidate count
    /// alongside the rows admitted by its graph predicates.
    ///
    /// GraphFirst by anchor ids: AND-required MATCH predicates are evaluated
    /// FIRST so retrieval is exhaustive within the graph matches instead of
    /// bounded by an over-fetch window. The cache carries the computed anchor
    /// sets into the exact post-filter. `fetch_anchor_candidates` hydrates
    /// anchors in ascending-id order up to the candidate window chosen by
    /// `Collection::select_fetch_window`. A statement with no anchors
    /// fetches as [`Self::plan_main_select`] decides.
    pub(super) fn dispatch_main_select(
        &self,
        stmt: &crate::velesql::SelectStatement,
        params: &std::collections::HashMap<String, serde_json::Value>,
        extracted: &ExtractedComponents,
        limit: usize,
        search_opts: &super::QuerySearchOptions,
    ) -> Result<(usize, Vec<SearchResult>)> {
        let fetch = self.plan_main_select(stmt, extracted, limit);
        let mut graph_cache = super::where_eval::GraphMatchEvalCache::default();
        let anchored = self.try_anchored_fetch(
            stmt,
            params,
            extracted,
            limit,
            search_opts,
            &mut graph_cache,
        )?;
        let results = match anchored {
            Some(results) => results,
            None => self.resolve_initial_results(
                &fetch,
                stmt,
                params,
                extracted,
                search_opts,
                &mut graph_cache,
            )?,
        };
        let fetched = results.len();
        if extracted.graph_match_predicates.is_empty() {
            return Ok((fetched, results));
        }
        let admitted = self.post_filter_graph_where(stmt, params, results, &mut graph_cache)?;
        Ok((fetched, admitted))
    }

    /// Resolves the initial result set of a statement with no graph
    /// anchors: the prepared prefilter, the hybrid-anchored, or the
    /// fallback vector-query path, as `fetch` plans it.
    fn resolve_initial_results(
        &self,
        fetch: &MainSelectFetch,
        stmt: &crate::velesql::SelectStatement,
        params: &std::collections::HashMap<String, serde_json::Value>,
        extracted: &ExtractedComponents,
        search_opts: &super::QuerySearchOptions,
        graph_cache: &mut super::where_eval::GraphMatchEvalCache,
    ) -> Result<Vec<SearchResult>> {
        if let Some(prefiltered) = self.search_prepared_prefilter(
            extracted,
            fetch.execution_limit,
            fetch.over_fetch,
            search_opts,
        ) {
            return prefiltered;
        }
        // Anchored hybrid: graph MATCH + text MATCH + NEAR vector.
        // The standard anchored path skips text-MATCH shapes; handle
        // them here by restricting hybrid fusion to the anchor set so
        // relevant anchors outside the global top-K are not missed.
        let hybrid_anchored = self.try_anchored_hybrid_fetch(
            stmt,
            params,
            extracted,
            fetch.execution_limit,
            search_opts,
            graph_cache,
        )?;
        if let Some(r) = hybrid_anchored {
            return Ok(r);
        }
        self.dispatch_vector_query(
            extracted.vector_search.as_ref(),
            extracted.similarity_conditions.first(),
            &extracted.similarity_conditions,
            extracted.filter_condition.as_ref(),
            fetch.execution_limit,
            fetch.reads_all_candidates,
            search_opts,
            fetch.strategy,
            fetch.over_fetch,
        )
        .inspect_err(|e| self.runtime.guard_rails.circuit_breaker.record_error(e))
    }

    /// The VectorFirst NEAR whose metadata restriction the window planner
    /// already resolved (when distinguishing f32 from ADC scores), searched
    /// within that prepared bitmap; `None` when the query has no such NEAR.
    fn search_prepared_prefilter(
        &self,
        extracted: &ExtractedComponents,
        execution_limit: usize,
        cbo_over_fetch: usize,
        search_opts: &super::QuerySearchOptions,
    ) -> Option<Result<Vec<SearchResult>>> {
        let (vector, prepared) = extracted
            .vector_search
            .as_deref()
            .zip(extracted.ordered_prefilter.as_ref())?;
        let depth = super::fetch_window::filtered_search_depth(execution_limit, cbo_over_fetch);
        let bitmap = super::super::vector_filter::SearchBitmap::Prepared(prepared.bitmap.as_ref());
        Some(
            self.search_projected_with_filter(vector, depth, &prepared.filter, search_opts, bitmap)
                .inspect_err(|e| self.runtime.guard_rails.circuit_breaker.record_error(e)),
        )
    }

    pub(super) fn graph_or_reads_all_candidates(
        stmt: &crate::velesql::SelectStatement,
        extracted: &ExtractedComponents,
    ) -> bool {
        !extracted.graph_match_predicates.is_empty()
            && stmt
                .where_clause
                .as_ref()
                .is_some_and(Self::condition_contains_or)
    }

    /// Applies the exact WHERE post-filter when graph predicates are present,
    /// reusing the warmed anchor cache.
    pub(super) fn post_filter_graph_where(
        &self,
        stmt: &crate::velesql::SelectStatement,
        params: &std::collections::HashMap<String, serde_json::Value>,
        results: Vec<SearchResult>,
        graph_cache: &mut super::where_eval::GraphMatchEvalCache,
    ) -> Result<Vec<SearchResult>> {
        let Some(cond) = stmt.where_clause.as_ref() else {
            return Ok(results);
        };
        self.apply_where_condition_to_results_with_cache(
            results,
            cond,
            params,
            &stmt.from_alias,
            graph_cache,
        )
        .inspect_err(|e| self.runtime.guard_rails.circuit_breaker.record_error(e))
    }

    /// Attempts the GraphFirst anchored fetch for the main SELECT path.
    ///
    /// Applicable when the WHERE clause AND-requires at least one MATCH
    /// predicate and the fetch is either plain NEAR or unranked — the
    /// similarity()-cascade and BM25 text-fusion shapes keep their dedicated
    /// scoring pipelines (the post-filter window applies there).
    ///
    /// Returns `Ok(None)` to fall through to the regular dispatch.
    fn try_anchored_fetch(
        &self,
        stmt: &crate::velesql::SelectStatement,
        params: &std::collections::HashMap<String, serde_json::Value>,
        extracted: &ExtractedComponents,
        limit: usize,
        search_opts: &super::QuerySearchOptions,
        graph_cache: &mut super::where_eval::GraphMatchEvalCache,
    ) -> Result<Option<Vec<SearchResult>>> {
        let Some(cond) = stmt.where_clause.as_ref() else {
            return Ok(None);
        };
        if !anchored_fetch_applies(extracted, cond) {
            return Ok(None);
        }
        let Some(anchor_ids) =
            self.compute_required_anchor_ids(cond, params, &stmt.from_alias, graph_cache)?
        else {
            return Ok(None);
        };
        let results = match extracted.vector_search.as_ref() {
            Some(vector) => self.search_near_with_anchor_ids(
                vector,
                &anchor_ids,
                extracted.filter_condition.as_ref(),
                if super::graph_prefilter::has_residual_graph_predicate(cond) {
                    main_select_execution_limit(extracted, limit)
                } else {
                    limit
                },
                search_opts,
            )?,
            None => self.fetch_anchor_candidates(
                &anchor_ids,
                cond,
                params,
                &stmt.from_alias,
                graph_cache,
                limit,
            )?,
        };
        Ok(Some(results))
    }

    /// Anchored hybrid fetch for the `(graph MATCH ∧ text MATCH ∧ NEAR)` shape.
    ///
    /// The standard `try_anchored_fetch` skips this shape (text MATCH shapes
    /// keep their own fusion pipeline). This path bridges the gap: it computes
    /// graph anchor IDs and fuses the hybrid's branches over the anchors the
    /// WHERE's metadata conditions match — both admit their rows by both
    /// ([`Collection::hybrid_streams`]) — so a matching anchor ranked below
    /// the best of the collection, or of the anchor set, is still fused.
    ///
    /// Returns `Ok(None)` when the shape does not apply or anchors are
    /// unavailable (falls through to the regular dispatch).
    fn try_anchored_hybrid_fetch(
        &self,
        stmt: &crate::velesql::SelectStatement,
        params: &std::collections::HashMap<String, serde_json::Value>,
        extracted: &ExtractedComponents,
        limit: usize,
        search_opts: &super::QuerySearchOptions,
        graph_cache: &mut super::where_eval::GraphMatchEvalCache,
    ) -> Result<Option<Vec<SearchResult>>> {
        let (Some(vector), Some(cond)) =
            (extracted.vector_search.as_ref(), stmt.where_clause.as_ref())
        else {
            return Ok(None);
        };
        if extracted.graph_match_predicates.is_empty() {
            return Ok(None);
        }
        let Some(text_query) = Self::extract_match_query(cond) else {
            return Ok(None);
        };
        // Only AND-required graph predicates justify anchor restriction.
        if !Self::graph_predicates_are_and_required(cond) {
            return Ok(None);
        }
        let Some(anchor_ids) =
            self.compute_required_anchor_ids(cond, params, &stmt.from_alias, graph_cache)?
        else {
            return Ok(None);
        };

        // Route through the strategy-honoring helper so maximum/average/rsf/
        // weighted are applied to the anchor-restricted streams (#6, anchored).
        // The anchors and the metadata conditions constrain both branches
        // identically, so only the fusion of the two score streams changes.
        let filter = Self::extract_metadata_filter(cond)
            .map(|c| crate::filter::Filter::new(crate::filter::Condition::from(c)));
        let results = self.hybrid_search_with_anchors_clause(
            vector,
            &text_query,
            limit,
            search_opts,
            &anchor_ids,
            filter.as_ref(),
        )?;
        Ok(Some(results))
    }

    /// Returns `true` when the condition tree has no top-level OR wrapping the
    /// graph MATCH predicates — i.e., graph predicates are AND-required and
    /// anchor restriction is exhaustive.
    fn graph_predicates_are_and_required(cond: &crate::velesql::Condition) -> bool {
        !Self::condition_contains_or(cond)
    }

    /// Analyzes JOIN pushdown opportunities (EPIC-031 US-006).
    ///
    /// Returns a [`PushdownAnalysis`](pushdown::PushdownAnalysis) classifying
    /// WHERE conditions by data source so the caller can route each filter to
    /// the correct execution stage.
    #[allow(clippy::unused_self)]
    pub(super) fn analyze_join_pushdown(
        &self,
        stmt: &crate::velesql::SelectStatement,
    ) -> pushdown::PushdownAnalysis {
        if stmt.joins.is_empty() {
            return pushdown::PushdownAnalysis::default();
        }
        let Some(ref cond) = stmt.where_clause else {
            return pushdown::PushdownAnalysis::default();
        };
        let graph_vars: std::collections::HashSet<String> = crate::velesql::base_alias(stmt)
            .map(str::to_owned)
            .into_iter()
            .collect();
        let join_tables = pushdown::extract_join_tables(&stmt.joins);
        let analysis = pushdown::analyze_for_pushdown(cond, &graph_vars, &join_tables);
        tracing::debug!(
            column_store_filters = analysis.column_store_filters.len(),
            graph_filters = analysis.graph_filters.len(),
            post_join_filters = analysis.post_join_filters.len(),
            has_pushdown = analysis.has_pushdown(),
            "JOIN pushdown analysis complete"
        );
        analysis
    }

    /// Applies vector GROUP BY and HAVING, DISTINCT, window functions, ORDER BY, OFFSET, LIMIT, and
    /// LET payload injection (Issue #473).
    ///
    /// # Pipeline order and its SQL-standard deviation
    ///
    /// VelesQL runs `DISTINCT → window functions → ORDER BY → OFFSET/LIMIT`.
    /// Standard SQL runs window functions **before** DISTINCT (logical order
    /// `SELECT → DISTINCT → ORDER BY`). This is an **intentional deviation**
    /// tailored to the vector-search use case:
    ///
    /// - "Give me the top-N distinct titles, ranked by similarity" (the
    ///   common vector-search pattern) wants DISTINCT to collapse rows
    ///   **before** ROW_NUMBER / RANK assigns positions, so survivors get
    ///   a dense `1..N` numbering. Running window functions first would
    ///   leave gaps in the numbering after DISTINCT drops rows.
    /// - No VelesQL query currently uses the standard-SQL contract, so no
    ///   existing user code depends on the reverse order.
    ///
    /// If the standard order becomes necessary in the future (e.g., SQL
    /// compatibility mode), swap step 1 and step 2 and wrap behind a feature
    /// flag. Regression coverage is in
    /// `window_function_tests::test_distinct_runs_before_window_functions`.
    pub(crate) fn apply_select_postprocessing(
        &self,
        stmt: &crate::velesql::SelectStatement,
        mut results: Vec<SearchResult>,
        params: &std::collections::HashMap<String, serde_json::Value>,
        limit: usize,
        let_bindings: &[crate::velesql::LetBinding],
        rank_inputs: WindowRankInputs<'_>,
    ) -> Result<Vec<SearchResult>> {
        let stmt = self.group_select_rows(stmt, &mut results, params, rank_inputs.source)?;
        // Step 1: DISTINCT — deduplication before any ranking (see pipeline
        // order contract in the doc comment above).
        if stmt.distinct == crate::velesql::DistinctMode::All {
            results = if stmt.is_vector_group_by() {
                distinct_evaluator::apply_group_distinct(results, &stmt.columns)
            } else {
                distinct_evaluator::apply_distinct(results, &stmt.columns)
            };
        }
        // Window functions and ORDER BY operate on the distinct rows.
        let skip = stmt
            .offset
            .map_or(0, |offset| usize::try_from(offset).unwrap_or(usize::MAX));
        let inputs = self.apply_window_order(
            &stmt,
            &mut results,
            params,
            let_bindings,
            skip.saturating_add(limit),
            rank_inputs,
        )?;
        if skip > 0 {
            results = results.into_iter().skip(skip).collect();
        }
        results.truncate(limit);

        // A set operand's bindings are its compound's to publish.
        if rank_inputs.names.is_none() {
            Self::publish_let_bindings(let_bindings, &mut results);
        }
        inputs.publish(&mut results, &stmt.columns, skip);
        Ok(results)
    }

    /// Capture vector sort keys from the input rows. Window evaluation writes
    /// aliases in place without moving rows; scalar and LET keys then see them.
    fn apply_window_order(
        &self,
        stmt: &crate::velesql::SelectStatement,
        results: &mut [SearchResult],
        params: &std::collections::HashMap<String, serde_json::Value>,
        let_bindings: &[crate::velesql::LetBinding],
        leading: usize,
        rank_inputs: WindowRankInputs<'_>,
    ) -> Result<crate::velesql::window_evaluator::WindowInputs> {
        let order_by = stmt.order_by.as_deref().unwrap_or_default();
        let mut keys = self.precompute_similarity_scores(results, order_by, params)?;
        let wfs = stmt.columns.window_functions();
        if !wfs.is_empty() {
            keys.window = crate::velesql::window_evaluator::WindowInputs::capture(stmt, results);
            let metric = self.storage.config.read().metric;
            crate::velesql::window_evaluator::evaluate_statement_windows(
                stmt,
                results,
                &mut keys.window,
                rank_inputs.names.unwrap_or_default(),
                rank_inputs.source.higher_first(metric),
            );
        }
        if order_by.is_empty() {
            return Ok(keys.window);
        }
        let per_result_let = Self::evaluate_let_for_results(let_bindings, results);
        self.apply_prepared_order(results, order_by, &mut keys, &per_result_let, leading);
        Ok(keys.window)
    }

    /// Writes the value of each LET binding into the payload of each result,
    /// where the projection and the API responses read it (issue #473).
    pub(super) fn publish_let_bindings(
        let_bindings: &[crate::velesql::LetBinding],
        results: &mut [SearchResult],
    ) {
        let per_result_let = Self::evaluate_let_for_results(let_bindings, results);
        inject_let_into_payloads(results, &per_result_let);
    }

    /// Evaluates LET bindings for every result, producing per-result binding
    /// maps: none without a binding.
    pub(super) fn evaluate_let_for_results(
        let_bindings: &[crate::velesql::LetBinding],
        results: &[SearchResult],
    ) -> Vec<Vec<(String, f32)>> {
        if let_bindings.is_empty() {
            return Vec::new();
        }
        results
            .iter()
            .map(|r| {
                crate::velesql::evaluate_let_bindings(
                    let_bindings,
                    r.score,
                    r.point.payload.as_ref(),
                    r.component_scores.as_deref(),
                    Some(r.point.id),
                )
            })
            .collect()
    }
}

/// Bounded over-fetch for SELECTs combining graph MATCH predicates with a
/// RANKED fetch (`vector NEAR` or a `similarity()` threshold).
///
/// Graph predicates are evaluated AFTER the vector fetch
/// (`apply_where_condition_to_results`), so the fetch over-samples to leave
/// the graph filter enough surviving candidates. The previous blanket
/// `MAX_LIMIT` (100k) hydrated up to 100k points per query and drove the
/// downstream oversampling clamp into a `min > max` panic for filtered
/// vector searches. Bound it to 10x the requested limit, capped at 10_000
/// candidates (never below the user limit). Trade-off: graph-matching rows
/// ranked beyond the over-fetch window are not surfaced; exhaustive
/// retrieval should pre-filter by graph anchor ids instead.
///
/// Unranked metadata/scan fetches must NOT use this bound: they iterate in
/// storage order, so a capped window would silently drop graph matches based
/// on insertion order (those paths keep `MAX_LIMIT`, the pre-existing
/// behavior).
/// Whether the GraphFirst anchored fetch covers this query shape: graph
/// predicates present, and no similarity() cascade or BM25 text-MATCH
/// fusion (those keep their dedicated scoring pipelines).
fn anchored_fetch_applies(
    extracted: &ExtractedComponents,
    cond: &crate::velesql::Condition,
) -> bool {
    !extracted.graph_match_predicates.is_empty()
        && extracted.similarity_conditions.is_empty()
        && Collection::extract_match_query(cond).is_none()
}

/// Fetch window for the main SELECT path.
///
/// The bounded over-fetch window only makes sense when the fetch is RANKED
/// (vector NEAR or similarity() threshold): "rows ranked beyond the window"
/// is a meaningful trade-off there. The metadata/scan paths fetch in storage
/// order — capping them would silently drop graph matches depending on
/// insertion order, so they keep the exhaustive MAX_LIMIT window (sparse
/// queries never reach here; they are dispatched by `try_early_return_path`).
/// This window only applies when the GraphFirst anchored fetch declined
/// (`try_anchored_fetch`).
/// How the main SELECT fetches its candidates, decided before anything is
/// read: the candidate window, whether a graph `OR` reads every candidate
/// (so no metadata prefilter narrows them), and the cost-based strategy with
/// its over-fetch.
struct MainSelectFetch {
    execution_limit: usize,
    reads_all_candidates: bool,
    strategy: crate::velesql::ExecutionStrategy,
    over_fetch: usize,
}

pub(super) fn main_select_execution_limit(extracted: &ExtractedComponents, limit: usize) -> usize {
    let has_graph_predicates = !extracted.graph_match_predicates.is_empty();
    let has_ranked_fetch =
        extracted.vector_search.is_some() || !extracted.similarity_conditions.is_empty();
    match (has_graph_predicates, has_ranked_fetch) {
        (true, true) => graph_overfetch_limit(limit),
        (true, false) => MAX_LIMIT,
        (false, _) => limit,
    }
}

fn graph_overfetch_limit(limit: usize) -> usize {
    const GRAPH_OVERFETCH_CAP: usize = 10_000;
    limit.max(limit.saturating_mul(10).min(GRAPH_OVERFETCH_CAP))
}

/// Injects evaluated LET binding values into each result's payload.
///
/// This makes LET bindings visible in SELECT projection and API responses.
/// LET bindings take precedence over payload fields with the same name.
fn inject_let_into_payloads(results: &mut [SearchResult], per_result_let: &[Vec<(String, f32)>]) {
    for (result, bindings) in results.iter_mut().zip(per_result_let.iter()) {
        if bindings.is_empty() {
            continue;
        }
        let payload = result
            .point
            .payload
            .get_or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
        if let serde_json::Value::Object(map) = payload {
            for (name, value) in bindings {
                map.insert(name.clone(), serde_json::Value::from(f64::from(*value)));
            }
        }
    }
}
