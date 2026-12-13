//! SELECT dispatch for the WASM VelesQL executor (S4-13).
//!
//! Orchestrates the SELECT pipeline:
//!
//! 0. **Sparse branch**: if WHERE contains `vector SPARSE_NEAR …`, hand off
//!    to [`crate::velesql_sparse`], which runs it alone or fused with a
//!    `NEAR` beside it, as core does.
//! 1. **Vector-search branch**: if WHERE contains `vector NEAR $v`, run
//!    brute-force scoring, then apply any non-vector / non-similarity
//!    WHERE predicates as a post-filter.
//! 2. **Similarity-threshold branch**: if WHERE contains `similarity(v, $q)
//!    <op> t`, compute similarities inline and use them as a filter.
//! 3. **JOIN branch**: if `stmt.joins` is non-empty, hand off to
//!    [`crate::velesql_join`] which does a nested-loop join.
//! 4. **Plain-scan branch**: otherwise, walk the collection and apply WHERE.
//!
//! Post-scan, the pipeline honors DISTINCT, GROUP BY / HAVING, ORDER BY,
//! LIMIT / OFFSET, and FUSION clauses. Each of these features lives in a
//! dedicated sibling module so this file stays a pure orchestrator.

use std::collections::HashMap;

use velesdb_core::point::SearchResult;
use velesdb_core::velesql::distinct_evaluator::apply_distinct;
use velesdb_core::velesql::{Condition, DistinctMode, Query, SelectStatement, VectorSearch};

use crate::database::DatabaseInner;
use crate::exec_error::ExecError;
use crate::observer::WasmQueryOperationKind;
use crate::vector_ops;
use crate::velesql_aggregate;
use crate::velesql_fusion;
use crate::velesql_orderby;
use crate::velesql_project;
use crate::velesql_result::QueryResultRow;
use crate::velesql_scan::OwnedScanRow;
use crate::velesql_similarity::{self, SimilarityEvaluator};
use crate::velesql_value::Params;
use crate::velesql_where;

/// Executes a SELECT query and returns its row set.
pub(crate) fn execute(
    db: &mut DatabaseInner,
    query: &Query,
    params: &Params,
) -> Result<Vec<QueryResultRow>, ExecError> {
    // Read-path gate (audit F-5.4, #1392): consulted before any store access.
    // Placed ahead of the JOIN early-return below so joined SELECTs are gated
    // too. A set operation gates all its operands itself
    // ([`check_read_access`]) and runs each through [`execute_operand`].
    check_select(db, &query.select, params)?;

    if !query.let_bindings.is_empty() {
        return Err(ExecError::refused("LET bindings are not supported in WASM"));
    }
    if !query.select.joins.is_empty() {
        let rows = crate::velesql_join::joined_rows(db, &query.select, params)?;
        return finalize(db, &query.select, rows, params);
    }

    let select = with_base_columns(&query.select);
    let rows = scan(db, &select, params)?;
    finalize(db, &select, rows, params)
}

/// `select`, a single-table SELECT, with every WHERE column its FROM side's
/// name qualifies written as the row's own, as core reads it
/// ([`velesdb_core::velesql::resolve_base_qualifiers`]): `d.cat` in
/// `FROM docs d` is the row's `cat`.
fn with_base_columns(select: &SelectStatement) -> std::borrow::Cow<'_, SelectStatement> {
    let Some(condition) = select.where_clause.as_ref() else {
        return std::borrow::Cow::Borrowed(select);
    };
    let base = velesdb_core::velesql::base_side(select);
    let mut resolved = select.clone();
    resolved.where_clause = Some(velesdb_core::velesql::resolve_base_qualifiers(
        condition, base,
    ));
    std::borrow::Cow::Owned(resolved)
}

/// Runs a compound operand: the rows its SELECT keeps, windowed by its own
/// DISTINCT / ORDER BY / OFFSET / LIMIT but not projected, so the compound
/// keys and combines them (`velesdb_core::velesql::execute_compound`).
///
/// The caller has asked the read gate about every operand
/// ([`check_read_access`]) before running the first one.
///
/// # Errors
///
/// What [`execute`] refuses past the gate, and an operand that joins or
/// aggregates: its rows are not points a set operation can combine here.
pub(crate) fn execute_operand(
    db: &mut DatabaseInner,
    query: &Query,
    params: &Params,
    rank_inputs: &[String],
) -> Result<Vec<SearchResult>, ExecError> {
    check_query_vectors(db, &query.select, params)?;
    if !query.let_bindings.is_empty() {
        return Err(ExecError::refused("LET bindings are not supported in WASM"));
    }
    if !query.select.joins.is_empty()
        || velesql_aggregate::needs_aggregation_pipeline(&query.select)
    {
        return Err(ExecError::refused(
            "a JOIN or an aggregation in a UNION / INTERSECT / EXCEPT operand is not \
             supported in WASM",
        ));
    }
    let rows = scan(db, &with_base_columns(&query.select), params)?;
    let store = db.get_shared_store(&query.select.from)?;
    let borrowed = store.borrow();
    let mut rows = window_plain(
        &query.select,
        rows,
        &order_context(&borrowed, params),
        rank_inputs,
    )?;
    crate::velesql_setops::carry_own_vectors(&mut rows, &borrowed);
    Ok(rows)
}

/// What the ORDER BY of rows from `store` reads: its metric's direction, and
/// its vectors for `similarity(field, $v)`.
fn order_context<'a>(
    store: &'a crate::store_state::StoreState,
    params: &'a Params,
) -> velesql_orderby::OrderContext<'a> {
    velesql_orderby::OrderContext {
        higher_is_better: store.metric.higher_is_better(),
        vectors: Some(velesql_orderby::OrderVectors::of(params, store)),
    }
}

/// Whether the metric of `stmt`'s collection ranks higher scores first.
pub(crate) fn metric_direction(
    db: &DatabaseInner,
    stmt: &SelectStatement,
) -> Result<bool, ExecError> {
    Ok(db
        .get_shared_store(&stmt.from)?
        .borrow()
        .metric
        .higher_is_better())
}

/// The rows a SELECT keeps, by a fused, a vector or a plain scan, once its
/// vector predicates pass the validation core applies
/// ([`velesdb_core::velesql::validate_vector_predicates`]).
fn scan(
    db: &mut DatabaseInner,
    stmt: &SelectStatement,
    params: &Params,
) -> Result<Vec<OwnedScanRow>, ExecError> {
    if let Some(cond) = stmt.where_clause.as_ref() {
        velesdb_core::velesql::validate_vector_predicates(cond)?;
    }
    if let Some(vfs) = crate::velesql_fused::find_fused_search(stmt.where_clause.as_ref()) {
        crate::velesql_fused::execute_fused_search(db, stmt, vfs, params)
    } else if let Some(svs) = crate::velesql_sparse::find_sparse_search(stmt.where_clause.as_ref())
    {
        crate::velesql_sparse::execute_sparse_search(db, stmt, svs, params)
    } else if let Some(vs) = find_vector_search(stmt.where_clause.as_ref()) {
        execute_vector_search(db, stmt, vs, params)
    } else {
        execute_plain(db, stmt, params)
    }
}

/// Consults the read gate for every collection a SELECT reads: its source,
/// and each JOIN's secondary collection, whose rows the join merges into the
/// result. Zero-overhead when no observer is registered.
///
/// The source is asked as core classifies the statement: a `NEAR` in the
/// WHERE makes it a vector search — the kind `WasmCollectionHandle.search`
/// asks with — so a policy refusing vector search is not bypassed through
/// VelesQL.
fn check_select_access(db: &DatabaseInner, select: &SelectStatement) -> Result<(), ExecError> {
    let kind = if select
        .where_clause
        .as_ref()
        .is_some_and(velesdb_core::velesql::Condition::has_vector_search)
    {
        WasmQueryOperationKind::VectorSearch
    } else {
        WasmQueryOperationKind::Select
    };
    db.check_query_access(&select.from, kind)?;
    for join in &select.joins {
        db.check_query_access(&join.table, WasmQueryOperationKind::Select)?;
    }
    Ok(())
}

/// The SELECT of `query` and of each set-operation operand, in read order.
pub(crate) fn selects(query: &Query) -> impl Iterator<Item = &SelectStatement> {
    let operands = query.compound.iter().flat_map(|c| &c.operations);
    std::iter::once(&query.select).chain(operands.map(|(_, select)| select))
}

/// Consults the read gate for every collection the read `query` states
/// names — its SELECT and each set-operation operand
/// ([`check_select_access`]) — before any store is resolved, so a refused
/// caller is not told which of them exist.
pub(crate) fn check_read_access(db: &DatabaseInner, query: &Query) -> Result<(), ExecError> {
    selects(query).try_for_each(|select| check_select_access(db, select))
}

/// The checks a SELECT passes before any store is read: the read gate
/// ([`check_select_access`]), then its query vectors ([`check_query_vectors`]).
fn check_select(
    db: &DatabaseInner,
    select: &SelectStatement,
    params: &Params,
) -> Result<(), ExecError> {
    check_select_access(db, select)?;
    check_query_vectors(db, select, params)
}

/// Refuses a SELECT whose query vectors its collection cannot score, before
/// any row is read: core's rule
/// ([`velesdb_core::velesql::QueryVectorTarget::check_select`]), so the
/// refusal does not depend on which scan runs, the operator, or the leaf's
/// place in the WHERE.
fn check_query_vectors(
    db: &DatabaseInner,
    stmt: &SelectStatement,
    params: &Params,
) -> Result<(), ExecError> {
    let dimension = db.get_shared_store(&stmt.from)?.borrow().dimension;
    crate::store_search::query_vector_target(&stmt.from, dimension).check_select(stmt, params)?;
    Ok(())
}

// --- Plain scan ----------------------------------------------------------

/// Runs a non-vector SELECT (optionally with a similarity() threshold in
/// the WHERE clause).
///
/// With a threshold, each row carries its similarity to the first
/// `similarity()` leaf as its score and the rows come back best first, as
/// core's `dispatch_similarity_query` returns them; a row that leaf cannot
/// score comes last. Otherwise rows keep insertion order.
///
/// A row the threshold scored carries that similarity as its vector
/// component; a row no vector predicate scored carries
/// [`velesdb_core::velesql::METADATA_MATCH_SCORE`] and no component, as in
/// core's `similarity()` scan.
fn execute_plain(
    db: &DatabaseInner,
    stmt: &SelectStatement,
    params: &Params,
) -> Result<Vec<OwnedScanRow>, ExecError> {
    let filters = WhereFilters::build(db, stmt, params, None)?;
    let store = db.get_shared_store(&stmt.from)?;
    let borrowed = store.borrow();
    // Capacity is bounded by the guardrail refusal, never by the raw store
    // size: `with_capacity(ids.len())` preallocated the whole dataset even
    // when the WHERE matched a handful of rows (#2679).
    let mut out = Vec::with_capacity(
        borrowed
            .ids
            .len()
            .min(crate::guardrails::MAX_INTERMEDIATE_CARDINALITY),
    );
    for (idx, &id) in borrowed.ids.iter().enumerate() {
        let payload = borrowed.payloads.get(idx).and_then(|p| p.as_ref());
        if !filters.passes(id, payload, idx, &borrowed, params)? {
            continue;
        }
        let score = filters.eval.as_ref().and_then(|e| e.score_at(idx));
        out.push((id, score, payload.cloned()));
        crate::guardrails::check_cardinality(out.len())?;
    }
    if filters.eval.is_some() {
        rank_by_score(&mut out, borrowed.metric.higher_is_better());
    }
    Ok(out
        .into_iter()
        .map(|(id, score, payload)| plain_row(id, score, payload))
        .collect())
}

/// A plain-scan row: scored by the `similarity()` threshold that scored it,
/// else a metadata match ([`velesdb_core::velesql::METADATA_MATCH_SCORE`]).
fn plain_row(id: u64, score: Option<f32>, payload: Option<serde_json::Value>) -> OwnedScanRow {
    match score {
        Some(score) => OwnedScanRow::vector_scored(id, score, payload),
        None => OwnedScanRow::new(id, velesdb_core::velesql::METADATA_MATCH_SCORE, payload),
    }
}

/// Stable sort of rows in the metric's direction (best first), the rows
/// without a score last.
fn rank_by_score(
    rows: &mut [(u64, Option<f32>, Option<serde_json::Value>)],
    higher_is_better: bool,
) {
    use std::cmp::Ordering;
    rows.sort_by(|a, b| match (a.1, b.1) {
        (Some(x), Some(y)) => {
            let ascending = x.partial_cmp(&y).unwrap_or(Ordering::Equal);
            if higher_is_better {
                ascending.reverse()
            } else {
                ascending
            }
        }
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    });
}

/// Bundles the payload + similarity filters applied row-wise by the SELECT
/// pipeline. Keeps `execute_plain` and `execute_vector_search` readable
/// without duplicating the row-check boilerplate.
///
/// Two condition views are kept:
///
/// - `normalized`: the full WHERE clause after [`push_not_inward`](crate::velesql_logic::push_not_inward). Still
///   contains `Similarity(_)` leaves; evaluated row-wise via
///   [`velesql_similarity::evaluate_where_with_similarity`] so boolean
///   composition (AND / OR / NOT) around similarity stays correct —
///   notably for De-Morgan-rewritten compounds like
///   `NOT (sim > t AND x = 1)` ⇒ `sim <= t OR x != 1`.
/// - `residual`: the normalized clause with every `Similarity(_)` leaf
///   stripped out. Used by the fusion path's "payload branch" where we
///   only want rows matching the non-vector, non-similarity predicates.
struct WhereFilters {
    normalized: Option<Condition>,
    residual: Option<Condition>,
    eval: Option<SimilarityEvaluator>,
}

impl WhereFilters {
    /// Builds the row filter set for a SELECT. The plain path leaves
    /// `pre_stripped_base` as None (meaning "use `stmt.where_clause`"); the
    /// vector path wraps the already-stripped condition in `Some(...)` so
    /// "vector NEAR $v" alone produces `Some(None)` — a valid "no residual"
    /// state that must NOT fall back to the raw WHERE clause.
    fn build(
        db: &DatabaseInner,
        stmt: &SelectStatement,
        params: &Params,
        pre_stripped_base: Option<Option<Condition>>,
    ) -> Result<Self, ExecError> {
        let base = match pre_stripped_base {
            Some(already_stripped) => already_stripped,
            None => stmt.where_clause.clone(),
        };
        let normalized = base.map(crate::velesql_logic::push_not_inward);
        let residual = velesql_similarity::strip_similarity(normalized.as_ref());
        let eval = SimilarityEvaluator::for_condition(db, &stmt.from, normalized.as_ref(), params)?;
        Ok(Self {
            normalized,
            residual,
            eval,
        })
    }

    fn passes(
        &self,
        id: u64,
        payload: Option<&serde_json::Value>,
        idx: usize,
        _store: &crate::store_state::StoreState,
        params: &Params,
    ) -> Result<bool, ExecError> {
        let Some(cond) = self.normalized.as_ref() else {
            return Ok(true);
        };
        velesql_similarity::evaluate_where_with_similarity(
            cond,
            id,
            payload,
            idx,
            self.eval.as_ref(),
            params,
        )
    }
}

/// The ids of `store` the WHERE clause of `stmt` keeps once its vector,
/// fused and sparse leaves are taken out, its `similarity()` leaves evaluated
/// as the dense path evaluates them, under AND / OR / NOT; `None` when no
/// predicate is left. What a search beside those leaves may return
/// (`velesql_sparse`).
pub(crate) fn eligible_ids(
    db: &DatabaseInner,
    stmt: &SelectStatement,
    store: &crate::store_state::StoreState,
    params: &Params,
) -> Result<Option<std::collections::HashSet<u64>>, ExecError> {
    let residual = strip_vector_search(stmt.where_clause.as_ref());
    if residual.is_none() {
        return Ok(None);
    }
    let filters = WhereFilters::build(db, stmt, params, Some(residual))?;
    let mut keep = std::collections::HashSet::new();
    for (idx, &id) in store.ids.iter().enumerate() {
        let payload = store.payloads.get(idx).and_then(|p| p.as_ref());
        if filters.passes(id, payload, idx, store, params)? {
            keep.insert(id);
        }
    }
    Ok(Some(keep))
}

// --- Vector NEAR ---------------------------------------------------------

fn execute_vector_search(
    db: &DatabaseInner,
    stmt: &SelectStatement,
    vector_search: &VectorSearch,
    params: &Params,
) -> Result<Vec<OwnedScanRow>, ExecError> {
    let store = db.get_shared_store(&stmt.from)?;
    let borrowed = store.borrow();
    let query_vec = resolve_query_vector(vector_search, params)?;
    let mut scored = score_all(&query_vec, &borrowed);

    let residual_without_vector = strip_vector_search(stmt.where_clause.as_ref());
    let filters = WhereFilters::build(db, stmt, params, Some(residual_without_vector.clone()))?;

    // A FUSION clause reaches this point only when core's validator counted a
    // second fusable branch beside the NEAR — a text MATCH, which the WHERE
    // filter refuses in WASM, or a second NEAR; over a lone NEAR it is refused
    // before dispatch (V012, `velesql_exec::execute`), and a SPARSE_NEAR runs
    // its own fusion (`velesql_sparse`).
    if let Some(clause) = &stmt.fusion_clause {
        reject_single_branch_weighted_fusion(clause)?;
        scored = apply_fusion(
            &scored,
            clause,
            &borrowed,
            filters.residual.as_ref(),
            params,
        )?;
    }

    // #9(b): ALWAYS enforce the metadata residual as a final filter. The old
    // `fusion_residual_already_applied` short-circuit returned the fused UNION
    // verbatim, leaking rows that fail the WHERE predicate (the synthetic
    // payload branch scored them 1.0). `collect_vector_rows` re-applies
    // `filters.passes()`, so WHERE-failing rows are dropped — matching core's
    // hard-filter semantics. A NEAR row's score is its vector similarity; a
    // fused row's is the fusion's, which core does not tag.
    let vector_scored = stmt.fusion_clause.is_none();
    collect_vector_rows(&scored, &borrowed, &filters, params, vector_scored)
}

/// Rejects weight-sensitive fusion strategies (`weighted` / `weighted_rrf` /
/// `rsf`) on a single-vector NEAR. WASM has no BM25/graph branch to fuse
/// against, so these strategies would otherwise fuse the real vector ranking
/// against a synthetic constant-1.0 branch — meaningless rankings. `rrf` /
/// `maximum` / `average` preserve the vector order under a constant second
/// branch and are left as a (now hard-filtered) no-op for demo parity (#9a).
fn reject_single_branch_weighted_fusion(
    clause: &velesdb_core::velesql::FusionClause,
) -> Result<(), ExecError> {
    use velesdb_core::velesql::FusionStrategyType;
    match clause.strategy {
        FusionStrategyType::Weighted
        | FusionStrategyType::WeightedRrf
        | FusionStrategyType::Rsf => Err(ExecError::refused(
            "USING FUSION(strategy='weighted'|'weighted_rrf'|'rsf') requires two scored \
             branches; a single-vector NEAR has none in WASM (no BM25/graph scoring). Use a \
             metadata filter without FUSION, or 'rrf'.",
        )),
        _ => Ok(()),
    }
}

/// The `NEAR` query vector, bound, with only finite components as core's
/// search requires. Its dimension is not checked again: [`check_select`],
/// which [`execute`] and [`execute_operand`] — the only callers of the scans
/// reaching here — run before any row is read, refused one the collection
/// cannot score.
pub(crate) fn resolve_query_vector(
    vs: &VectorSearch,
    params: &Params,
) -> Result<Vec<f32>, ExecError> {
    let q = velesdb_core::velesql::bind_vector(&vs.vector, params)?;
    velesdb_core::validation::validate_vector_is_finite(&q)?;
    Ok(q)
}

/// Brute-force scores every stored vector against `query` and sorts by the
/// metric's natural direction. Shared with the `NEAR_FUSED` path
/// (`velesql_fused`) so the single-vector and per-branch scans stay identical.
pub(crate) fn score_all(query: &[f32], store: &crate::store_state::StoreState) -> Vec<(u64, f32)> {
    let mut scored = vector_ops::compute_scores(
        query,
        &store.ids,
        &store.data,
        store.dimension,
        store.metric,
    );
    vector_ops::sort_results(&mut scored, store.metric.higher_is_better());
    scored
}

fn apply_fusion(
    scored: &[(u64, f32)],
    clause: &velesdb_core::velesql::FusionClause,
    store: &crate::store_state::StoreState,
    residual: Option<&Condition>,
    params: &Params,
) -> Result<Vec<(u64, f32)>, ExecError> {
    let rrf_branch = scored.to_vec();
    let payload_branch = fusion_branch_from_residual(store, residual, params)?;
    // The vector branch carries the metric's scores (distances for
    // Euclidean/Hamming); the metadata branch's 1.0 is a match, higher-is-better.
    let directions = [
        store.metric.score_direction(),
        velesdb_core::fusion::ScoreDirection::HigherIsBetter,
    ];
    velesql_fusion::apply(clause, vec![rrf_branch, payload_branch], &directions)
}

/// Builds an `id -> index` lookup map so the vector-row collectors can
/// resolve ids in O(1) instead of O(n) per row (Devin Review Finding F10).
///
/// The non-fusion path walks every scored row, calls this once per query,
/// and then hits the map N times; overall work goes from O(n^2) to O(n).
pub(crate) fn build_id_to_idx(store: &crate::store_state::StoreState) -> HashMap<u64, usize> {
    store
        .ids
        .iter()
        .enumerate()
        .map(|(i, &id)| (id, i))
        .collect()
}

/// Fusion-path collector: returns every scored row verbatim, skipping
/// the residual WHERE re-check because [`fusion_branch_from_residual`]
/// already applied it (Devin Review Finding Q). Only used when there is
/// no similarity predicate to re-evaluate row-wise. Shared with the
/// `NEAR_FUSED` path (`velesql_fused`) so both hydrate rows identically.
pub(crate) fn collect_vector_rows_unfiltered(
    scored: &[(u64, f32)],
    store: &crate::store_state::StoreState,
) -> Result<Vec<OwnedScanRow>, ExecError> {
    // Finding F10: hash-map lookup, O(1) per row, O(n) build cost paid
    // once. Previous `store.ids.iter().position(...)` was O(n) per row,
    // i.e. O(n^2) overall — catastrophic on 10k+ row collections.
    let id_to_idx = build_id_to_idx(store);
    let mut out = Vec::with_capacity(scored.len());
    for &(id, score) in scored {
        // INVARIANT: fused scores come from the union of the vector
        // branch (which only yields known ids) and the payload branch
        // (ids from `store.ids`). If the id isn't in the store, drop it
        // rather than panicking — fusion strategies like RRF may pair
        // the same id from both branches, but never invent new ids.
        let Some(&idx) = id_to_idx.get(&id) else {
            continue;
        };
        let payload = store.payloads.get(idx).and_then(|p| p.as_ref());
        out.push(OwnedScanRow::new(id, score, payload.cloned()));
    }
    Ok(out)
}

/// The scored rows `filters` keeps, each `vector_scored` when its score is
/// its vector similarity.
fn collect_vector_rows(
    scored: &[(u64, f32)],
    store: &crate::store_state::StoreState,
    filters: &WhereFilters,
    params: &Params,
    vector_scored: bool,
) -> Result<Vec<OwnedScanRow>, ExecError> {
    // Finding F10: same O(n) → O(1) lookup as
    // `collect_vector_rows_unfiltered` but on the filtered path. The
    // map is built once before the loop, so the overall cost is O(n)
    // instead of O(n^2) (previous `.position(...)` walked store.ids
    // for every scored row).
    let id_to_idx = build_id_to_idx(store);
    let mut out = Vec::with_capacity(scored.len());
    for &(id, score) in scored {
        // INVARIANT: `compute_scores` only yields ids that were in
        // `store.ids` at scoring time, so this `get` always finds the
        // row. We propagate an explicit error rather than `.expect()`
        // (Devin Review Finding N) to avoid a panic in production paths
        // if some future refactor breaks the invariant.
        let idx = *id_to_idx.get(&id).ok_or_else(|| {
            velesdb_core::Error::Internal(format!("compute_scores yielded unknown id {id}"))
        })?;
        let payload = store.payloads.get(idx).and_then(|p| p.as_ref());
        if !filters.passes(id, payload, idx, store, params)? {
            continue;
        }
        out.push(OwnedScanRow {
            vector_scored,
            ..OwnedScanRow::new(id, score, payload.cloned())
        });
    }
    Ok(out)
}

fn fusion_branch_from_residual(
    store: &crate::store_state::StoreState,
    cond: Option<&Condition>,
    params: &Params,
) -> Result<Vec<(u64, f32)>, ExecError> {
    let Some(cond) = cond else {
        return Ok(Vec::new());
    };
    let filter = velesql_where::WhereFilter::compile(cond, params)?;
    let mut out = Vec::new();
    for (idx, &id) in store.ids.iter().enumerate() {
        let payload = store.payloads.get(idx).and_then(|p| p.as_ref());
        if filter.matches(id, payload) {
            out.push((id, 1.0));
        }
    }
    Ok(out)
}

// --- Finalization --------------------------------------------------------

/// Applies DISTINCT / GROUP BY / HAVING / ORDER BY / LIMIT / OFFSET once the
/// raw row set has been materialised by either the plain or vector path.
/// `higher_is_better` is the collection metric's direction.
fn finalize(
    db: &DatabaseInner,
    stmt: &SelectStatement,
    rows: Vec<OwnedScanRow>,
    params: &Params,
) -> Result<Vec<QueryResultRow>, ExecError> {
    let store = db.get_shared_store(&stmt.from)?;
    let borrowed = store.borrow();
    if velesql_aggregate::needs_aggregation_pipeline(stmt) {
        return velesql_aggregate::apply(stmt, &rows, params, borrowed.metric.higher_is_better());
    }
    let results = window_plain(stmt, rows, &order_context(&borrowed, params), &[])?;
    velesql_project::project(stmt, &results)
}

/// The non-aggregated rows of a SELECT in their final order and window,
/// before projection: DISTINCT, window functions, ORDER BY, OFFSET / LIMIT.
///
/// Routed through velesdb-core's single source of truth: `apply_distinct`
/// keys DISTINCT as core does, `window_evaluator` injects window aliases,
/// `velesql_orderby::sort_rows` orders as core's ORDER BY does, and the caller
/// projects with core's projection (`velesql_project::project`).
fn window_plain(
    stmt: &SelectStatement,
    rows: Vec<OwnedScanRow>,
    order: &velesql_orderby::OrderContext<'_>,
    rank_inputs: &[String],
) -> Result<Vec<SearchResult>, ExecError> {
    let mut results = velesql_project::to_search_results(rows);
    if stmt.distinct == DistinctMode::All {
        results = apply_distinct(results, &stmt.columns);
    }
    let higher_is_better = order.higher_is_better;
    let mut order = velesql_orderby::RowOrder::prepare(stmt, &results, order)?;
    velesql_project::inject_window_functions(
        stmt,
        &mut results,
        &mut order.window,
        rank_inputs,
        higher_is_better,
    )?;
    Ok(page_search_rows(stmt, results, order))
}

/// Applies statement ordering and paging, then restores selected fields shadowed by windows.
pub(crate) fn page_search_rows(
    stmt: &SelectStatement,
    mut results: Vec<SearchResult>,
    order: velesql_orderby::RowOrder<'_>,
) -> Vec<SearchResult> {
    let inputs = order.apply(&mut results);
    let mut results =
        apply_limit_offset(stmt, results, velesdb_core::velesql::DEFAULT_SELECT_LIMIT);
    let offset = usize::try_from(stmt.offset.unwrap_or_default()).unwrap_or(usize::MAX);
    inputs.publish(&mut results, &stmt.columns, offset);
    results
}

/// Applies OFFSET/LIMIT, using `default_limit` when the statement omits LIMIT.
///
/// Mirror of core (`query_pipeline.rs`): a LIMIT-less plain SELECT defaults to
/// `DEFAULT_SELECT_LIMIT` (10), not "every row" — previously WASM used
/// `u64::MAX`, diverging from every other surface (#8b). Aggregation passes
/// `u64::MAX` so a LIMIT-less GROUP BY still returns every group.
pub(crate) fn apply_limit_offset<T>(
    stmt: &SelectStatement,
    rows: Vec<T>,
    default_limit: u64,
) -> Vec<T> {
    let offset = usize::try_from(stmt.offset.unwrap_or(0)).unwrap_or(usize::MAX);
    // A LIMIT past the ceiling is capped to it, as core caps it.
    let limit = stmt
        .limit
        .unwrap_or(default_limit)
        .min(velesdb_core::velesql::MAX_SELECT_LIMIT);
    let limit = usize::try_from(limit).unwrap_or(usize::MAX);
    rows.into_iter().skip(offset).take(limit).collect()
}

// --- Condition-tree helpers ---------------------------------------------

pub(crate) fn find_vector_search(cond: Option<&Condition>) -> Option<&VectorSearch> {
    let cond = cond?;
    match cond {
        Condition::VectorSearch(vs) => Some(vs),
        Condition::And(l, r) | Condition::Or(l, r) => {
            find_vector_search(Some(l)).or_else(|| find_vector_search(Some(r)))
        }
        Condition::Not(inner) | Condition::Group(inner) => find_vector_search(Some(inner)),
        _ => None,
    }
}

/// Returns the condition with every `VectorSearch` / `VectorFusedSearch` /
/// `SparseVectorSearch` subtree removed.
///
/// The input is first passed through [`crate::velesql_logic::push_not_inward`]
/// so NOT is De-Morgan-distributed before stripping — symmetric with
/// [`velesql_similarity::strip_similarity`]. Without this normalization, a
/// query like `NOT (vector NEAR $q OR cat = 'a')` would recurse into the
/// NOT wrapper, collapse the stripped VectorSearch under OR to `None`
/// (via `combine_after_strip`, finding G), then wrap `None` back up
/// through Not → None, leaving `WhereFilters.normalized` empty and
/// `passes()` true for every row. Instead, `push_not_inward` rewrites to
/// `NOT VectorSearch AND NOT cat='a'`; the strip pass removes only the
/// bare VectorSearch leaf (logically `true` via the external NEAR path),
/// and `true AND NOT cat='a'` correctly reduces to `NOT cat='a'`.
fn strip_vector_search(cond: Option<&Condition>) -> Option<Condition> {
    let normalized = cond.cloned().map(crate::velesql_logic::push_not_inward);
    velesql_similarity::strip_condition_if(normalized.as_ref(), &|c| {
        matches!(
            c,
            Condition::VectorSearch(_)
                | Condition::VectorFusedSearch(_)
                | Condition::SparseVectorSearch(_)
        )
    })
}

#[cfg(test)]
#[path = "velesql_select_tests.rs"]
mod tests;
