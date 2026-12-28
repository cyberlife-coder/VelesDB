//! Structured ORDER BY evaluation for MATCH results (EPIC-045 US-005).
//!
//! Split from `similarity.rs` to keep that file under the 500-NLOC bar and to
//! house the arithmetic / `similarity(field, $v)` evaluators, which reuse the
//! SELECT-side scoring helpers instead of re-implementing them.

use super::{parse_property_path, MatchResult, MatchStorageGuards};
use crate::collection::types::Collection;
use crate::error::{Error, Result};
use crate::storage::VectorStorage;
use crate::velesql::{compare_scores, evaluate_arithmetic, ScoreContext};
use crate::velesql::{ArithmeticExpr, OrderByExpr, SimilarityOrderBy};
use std::cmp::Ordering;
use std::collections::HashMap;

/// Sorts `rows` by `key`, read once for each row. Rows of equal keys stay in
/// the order they came.
fn sort_rows_by<K>(
    rows: &mut Vec<MatchResult>,
    descending: bool,
    key: impl Fn(&MatchResult) -> K,
    compare: impl Fn(&K, &K) -> Ordering,
) {
    let mut keyed: Vec<(K, MatchResult)> = rows.drain(..).map(|row| (key(&row), row)).collect();
    keyed.sort_by(|a, b| Collection::apply_direction(compare(&a.0, &b.0), descending));
    rows.extend(keyed.into_iter().map(|(_, row)| row));
}

impl Collection {
    /// Applies a structured ORDER BY expression to MATCH results.
    ///
    /// Supported: `similarity()` (search score), `depth`, a valid
    /// `alias.property` path, explicit `similarity(field, $v)`, and arithmetic
    /// over a property (e.g. `year - 2000`). Aggregates (no GROUP BY) and bare
    /// aliases are rejected. `QueryValidator` refuses the same forms first, as
    /// V015 (`velesql/validation_match_order.rs`, kept equal to this set by
    /// `collection/search/query/match_order_by_validation_parity_tests.rs`),
    /// and every public MATCH entry point validates before it traverses
    /// (`match_dispatch::validate_match_clause`), so this refusal is the
    /// exhaustive fallback of the match below, not what a caller sees.
    ///
    /// # Errors
    ///
    /// Returns [`Error::GraphNotSupported`] (VELES-018) for unsupported
    /// expressions, or a parameter/storage error while resolving the query
    /// vector for `similarity(field, $v)`.
    pub(in crate::collection::search::query) fn order_match_results(
        results: &mut Vec<MatchResult>,
        expr: &OrderByExpr,
        descending: bool,
        params: &HashMap<String, serde_json::Value>,
        guards: &MatchStorageGuards<'_>,
    ) -> Result<()> {
        match expr {
            OrderByExpr::SimilarityBare => {
                let higher_is_better = guards.metric.higher_is_better();
                Self::sort_match_by_score(results, descending, higher_is_better);
                Ok(())
            }
            OrderByExpr::Field(f) if f == "depth" => {
                Self::sort_match_by_depth(results, descending);
                Ok(())
            }
            OrderByExpr::Field(f) => {
                Self::order_match_results_by_property(results, f, descending, guards)
            }
            OrderByExpr::Similarity(sim) => {
                Self::sort_match_by_similarity(results, sim, descending, params, guards)
            }
            OrderByExpr::Arithmetic(arith) => {
                Self::sort_match_by_arithmetic(results, arith, descending, guards);
                Ok(())
            }
            OrderByExpr::Aggregate(_) => Err(Error::GraphNotSupported(
                "MATCH ORDER BY aggregate expression is not supported (use \
                 similarity(), depth, alias.property, or arithmetic over properties)"
                    .to_string(),
            )),
        }
    }

    /// Sorts by the pre-computed match score (zero-arg `similarity()`).
    ///
    /// The score is the metric's raw value, so a distance (lower = closer,
    /// `!higher_is_better`) is negated: a LARGER key always means "more
    /// similar" and `DESC` is most-similar-first under every metric, as for
    /// [`Self::sort_match_by_similarity`] and the SELECT-side
    /// `ORDER BY similarity()`. An unscored row has a null key, which sorts
    /// last under `ASC` and first under `DESC`, as every ORDER BY sorts a
    /// null ([`compare_scores`]).
    fn sort_match_by_score(results: &mut [MatchResult], descending: bool, higher_is_better: bool) {
        let key = |r: &MatchResult| r.score.map(|s| if higher_is_better { s } else { -s });
        results.sort_by(|a, b| Self::apply_direction(compare_scores(key(a), key(b)), descending));
    }

    /// Sorts by traversal depth.
    fn sort_match_by_depth(results: &mut [MatchResult], descending: bool) {
        results.sort_by(|a, b| Self::apply_direction(a.depth.cmp(&b.depth), descending));
    }

    /// Sorts by `similarity(field, $v)`: each result's scored node's vector vs
    /// the resolved query vector under the collection's configured metric.
    ///
    /// `sim.field` selects which node is scored: an `alias.property` path scores
    /// the node bound to `alias` (the property denotes that node's single
    /// vector); a bare field scores each result's anchor `node_id`. A result
    /// whose alias is unbound, or whose node has a missing/mismatched vector,
    /// has a null key, sorted as every ORDER BY sorts a null
    /// ([`compare_scores`]).
    ///
    /// The per-node key is normalized so a LARGER key always means "more
    /// similar" — distance metrics (lower = closer, `!higher_is_better`) are
    /// negated — so `DESC` is most-similar-first regardless of metric, matching
    /// the SELECT-side `ORDER BY similarity()`.
    fn sort_match_by_similarity(
        results: &mut Vec<MatchResult>,
        sim: &SimilarityOrderBy,
        descending: bool,
        params: &HashMap<String, serde_json::Value>,
        guards: &MatchStorageGuards<'_>,
    ) -> Result<()> {
        let query_vector = crate::velesql::bind_vector(&sim.vector, params)?;
        let metric = guards.metric;
        let higher_is_better = metric.higher_is_better();
        // `alias.property` => score the node bound to `alias`; bare => the anchor.
        let alias = parse_property_path(&sim.field).map(|(alias, _)| alias);
        let key = |row: &MatchResult| -> Option<f32> {
            let node_id = resolve_scored_node_id(row, alias)?;
            let vector = guards.vector_guard.retrieve(node_id).ok().flatten()?;
            let raw = metric.checked_score_as_stored(&query_vector, &vector)?;
            Some(if higher_is_better { raw } else { -raw })
        };
        sort_rows_by(results, descending, key, |a, b| compare_scores(*a, *b));
        Ok(())
    }

    /// Sorts by an arithmetic expression over each result node's payload,
    /// reusing the SELECT-side [`evaluate_arithmetic`] (a property variable like
    /// `year` resolves against the bound node's payload, `id` to its id).
    fn sort_match_by_arithmetic(
        results: &mut Vec<MatchResult>,
        arith: &ArithmeticExpr,
        descending: bool,
        guards: &MatchStorageGuards<'_>,
    ) {
        let key = |row: &MatchResult| -> f32 {
            let payload = guards.payload_memo.get(row.node_id);
            let ctx = ScoreContext::new(row.score.unwrap_or(0.0), payload.as_deref())
                .for_point(row.node_id);
            evaluate_arithmetic(arith, &ctx)
        };
        sort_rows_by(results, descending, key, f32::total_cmp);
    }

    /// ORDER BY a property path (e.g. `n.name`), read where WHERE and RETURN
    /// read it, a `@collection` annotation included.
    ///
    /// # Errors
    ///
    /// Returns [`Error::GraphNotSupported`] (VELES-018) when the expression
    /// is not a valid `alias.property` path, so an unsupported clause is
    /// reported instead of leaving the results unordered.
    fn order_match_results_by_property(
        results: &mut Vec<MatchResult>,
        order_by: &str,
        descending: bool,
        guards: &MatchStorageGuards<'_>,
    ) -> Result<()> {
        let Some((alias, property)) = parse_property_path(order_by) else {
            return Err(Error::GraphNotSupported(format!(
                "MATCH ORDER BY expression '{order_by}' is not supported \
                 (use similarity(), depth, or alias.property)"
            )));
        };
        let key = |row: &MatchResult| -> Option<serde_json::Value> {
            let node_id = *row.bindings.get(alias)?;
            let payload = guards.payload_memo.get_bound(Some(alias), node_id);
            super::where_eval::element_property(node_id, property, |path| {
                Self::get_nested_property(payload.as_deref()?.as_object()?, path)
            })
            .map(std::borrow::Cow::into_owned)
        };
        sort_rows_by(results, descending, key, |a, b| {
            super::super::compare_json_values(a.as_ref(), b.as_ref())
        });
        Ok(())
    }
}

/// Resolves which node id to score for `similarity(field, $v)` on one result:
/// the node bound to `alias` when `field` is an `alias.property` path, else the
/// result's anchor `node_id`. Returns `None` when the alias is not bound.
fn resolve_scored_node_id(result: &MatchResult, alias: Option<&str>) -> Option<u64> {
    match alias {
        Some(alias) => result.bindings.get(alias).copied(),
        None => Some(result.node_id),
    }
}
