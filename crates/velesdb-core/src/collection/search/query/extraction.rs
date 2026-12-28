//! Condition extraction utilities for VelesQL queries.
//!
//! Extracts vector searches, similarity conditions, and metadata filters
//! from complex WHERE clause condition trees.

use crate::collection::types::Collection;
use crate::error::Result;
use crate::velesql::Condition;

impl Collection {
    /// The text of a WHERE's `MATCH`, found under `AND` and groups: the only
    /// place a validated query holds one, and only one
    /// ([`crate::velesql::validate_vector_predicates`] refuses a `MATCH`
    /// under `OR` / `NOT`, a second one, and one beside a ranking no
    /// executor fuses with text).
    pub(crate) fn extract_match_query(condition: &Condition) -> Option<String> {
        match condition {
            Condition::Match(m) => Some(m.query.clone()),
            Condition::And(left, right) => {
                Self::extract_match_query(left).or_else(|| Self::extract_match_query(right))
            }
            Condition::Group(inner) => Self::extract_match_query(inner),
            _ => None,
        }
    }

    /// Internal helper to extract vector search from WHERE clause.
    ///
    /// Walks `AND`, `OR` and groups. A `NEAR` under an `OR` is still the
    /// query's ranking vector: the leaf is TRUE in a boolean context, so the
    /// disjunction it sits in admits every candidate the search ranks, and
    /// [`extract_metadata_filter`](Self::extract_metadata_filter) drops that
    /// `OR` from the payload filter accordingly. `NOT` is not walked: a
    /// negated vector leaf takes the full-scan path
    /// (`has_similarity_under_not`) before the dispatch that reads this.
    ///
    /// Delegates to [`bind_vector`](crate::velesql::bind_vector) for parameter
    /// resolution, eliminating the duplicated f64-to-f32 conversion logic.
    pub(crate) fn extract_vector_search(
        condition: &Condition,
        params: &std::collections::HashMap<String, serde_json::Value>,
    ) -> Result<Option<Vec<f32>>> {
        match condition {
            Condition::VectorSearch(vs) => {
                let vec = crate::velesql::bind_vector(&vs.vector, params)?;
                Ok(Some(vec))
            }
            Condition::And(left, right) | Condition::Or(left, right) => {
                if let Some(v) = Self::extract_vector_search(left, params)? {
                    return Ok(Some(v));
                }
                Self::extract_vector_search(right, params)
            }
            Condition::Group(inner) => Self::extract_vector_search(inner, params),
            _ => Ok(None),
        }
    }

    /// Extracts a `NEAR_FUSED` multi-vector search from the WHERE clause: the
    /// resolved query vectors plus the fusion config, routed to
    /// [`multi_query_search`](Self::multi_query_search). Walks `AND` and
    /// groups only — a `NEAR_FUSED` under `OR`/`NOT` is refused first by
    /// [`validate_vector_predicates`](crate::velesql::validate_vector_predicates)
    /// — and reuses [`bind_vector`](crate::velesql::bind_vector) for each `VectorExpr`.
    pub(crate) fn extract_fused_vectors(
        condition: &Condition,
        params: &std::collections::HashMap<String, serde_json::Value>,
    ) -> Result<Option<(Vec<Vec<f32>>, crate::velesql::FusionConfig)>> {
        match condition {
            Condition::VectorFusedSearch(vfs) => {
                let vectors = vfs
                    .vectors
                    .iter()
                    .map(|v| crate::velesql::bind_vector(v, params))
                    .collect::<Result<Vec<_>>>()?;
                Ok(Some((vectors, vfs.fusion.clone())))
            }
            Condition::And(left, right) => {
                if let Some(v) = Self::extract_fused_vectors(left, params)? {
                    return Ok(Some(v));
                }
                Self::extract_fused_vectors(right, params)
            }
            Condition::Group(inner) => Self::extract_fused_vectors(inner, params),
            _ => Ok(None),
        }
    }

    /// Extract ALL similarity conditions from WHERE clause (EPIC-044 US-001).
    /// Returns Vec of (field, vector, operator, threshold) for cascade filtering.
    ///
    /// Delegates to [`bind_vector`](crate::velesql::bind_vector) for parameter
    /// resolution, eliminating the duplicated f64-to-f32 conversion logic.
    #[allow(clippy::type_complexity)]
    pub(crate) fn extract_all_similarity_conditions(
        condition: &Condition,
        params: &std::collections::HashMap<String, serde_json::Value>,
    ) -> Result<Vec<(String, Vec<f32>, crate::velesql::CompareOp, f64)>> {
        match condition {
            Condition::Similarity(sim) => {
                let vec = crate::velesql::bind_vector(&sim.vector, params)?;
                Ok(vec![(sim.field.clone(), vec, sim.operator, sim.threshold)])
            }
            // AND/OR: collect from both sides (AND=cascade, OR=validation only)
            Condition::And(left, right) | Condition::Or(left, right) => {
                let mut results = Self::extract_all_similarity_conditions(left, params)?;
                results.extend(Self::extract_all_similarity_conditions(right, params)?);
                Ok(results)
            }
            Condition::Group(inner) | Condition::Not(inner) => {
                Self::extract_all_similarity_conditions(inner, params)
            }
            _ => Ok(vec![]),
        }
    }

    /// The metadata prefilter of `condition`: an upper bound of it, which
    /// every row the condition holds for passes. `None` when no such filter
    /// is left, so every row is a candidate — never "no WHERE".
    ///
    /// The leaves a row filter cannot evaluate (vector, sparse, graph and text
    /// predicates) are dropped: the caller evaluates them, on the candidates
    /// or, for a ranking, in its search.
    pub(crate) fn extract_metadata_filter(condition: &Condition) -> Option<Condition> {
        Self::metadata_bound(condition, false)
    }

    /// `condition` without the leaves a row filter cannot evaluate, bounding
    /// it from above, or from below when it is `negated` (under an odd number
    /// of `NOT`s), since a `NOT` turns a bound over. An `AND` without one of
    /// its sides can only hold for more rows, an `OR` without one only for
    /// fewer: from above, an `AND` is bounded by either side and an `OR` needs
    /// both; from below, the reverse. The bounds are those of the three-valued
    /// order FALSE < UNKNOWN < TRUE, so a `null` field changes nothing.
    fn metadata_bound(condition: &Condition, negated: bool) -> Option<Condition> {
        let bound = |side: &Condition| Self::metadata_bound(side, negated).map(Box::new);
        match condition {
            Condition::Similarity(_)
            | Condition::VectorSearch(_)
            | Condition::VectorFusedSearch(_)
            | Condition::SparseVectorSearch(_)
            | Condition::GraphMatch(_)
            | Condition::Match(_) => None,
            Condition::And(left, right) => match (bound(left), bound(right)) {
                (Some(l), Some(r)) => Some(Condition::And(l, r)),
                (one, other) => one.or(other).filter(|_| !negated).map(|side| *side),
            },
            Condition::Or(left, right) => match (bound(left), bound(right)) {
                (Some(l), Some(r)) => Some(Condition::Or(l, r)),
                (one, other) => one.or(other).filter(|_| negated).map(|side| *side),
            },
            Condition::Group(inner) => bound(inner).map(Condition::Group),
            Condition::Not(inner) => {
                Self::metadata_bound(inner, !negated).map(|c| Condition::Not(Box::new(c)))
            }
            other => Some(other.clone()),
        }
    }

    /// Collect graph MATCH predicates embedded in SELECT WHERE.
    pub(crate) fn collect_graph_match_predicates(
        condition: &Condition,
        out: &mut Vec<crate::velesql::GraphMatchPredicate>,
    ) {
        match condition {
            Condition::GraphMatch(gm) => out.push(gm.clone()),
            Condition::And(left, right) | Condition::Or(left, right) => {
                Self::collect_graph_match_predicates(left, out);
                Self::collect_graph_match_predicates(right, out);
            }
            Condition::Group(inner) | Condition::Not(inner) => {
                Self::collect_graph_match_predicates(inner, out);
            }
            _ => {}
        }
    }

    /// The metric score `query` gives `vector`, using the collection's
    /// configured metric, on `vector` in the form the index stores it
    /// ([`DistanceMetric::checked_score_as_stored`](crate::DistanceMetric)):
    /// bit for bit the score a `NEAR` gives the row.
    ///
    /// **Note:** This returns the raw metric score, not a normalized similarity.
    /// The interpretation depends on the metric:
    /// - **Cosine**: Returns cosine similarity (higher = more similar)
    /// - **DotProduct**: Returns dot product (higher = more similar)
    /// - **Euclidean**: Returns euclidean distance (lower = more similar)
    /// - **Hamming**: Returns hamming distance (lower = more similar)
    /// - **Jaccard**: Returns jaccard similarity (higher = more similar)
    ///
    /// Use `metric.higher_is_better()` to determine score interpretation.
    ///
    /// Returns `None` when the pair can't be scored (length mismatch, or both
    /// empty) — the metric has no value there. Reporting `0.0` used to stand
    /// in for that case, but `0.0` reads as a perfect match for a distance
    /// metric like Euclidean, letting a malformed vector pass a
    /// `similarity() < threshold` filter as the best candidate. Callers must
    /// skip the candidate on `None`, not substitute a score.
    pub(crate) fn compute_metric_score(&self, vector: &[f32], query: &[f32]) -> Option<f32> {
        let metric = self.storage.config.read().metric;
        metric.checked_score_as_stored(query, vector)
    }
}

// Tests moved to extraction_tests.rs per project rules
