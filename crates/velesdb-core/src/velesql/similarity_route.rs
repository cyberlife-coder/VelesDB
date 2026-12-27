//! Whether a WHERE clause's `similarity()` thresholds run as an
//! index-bounded search or as the exact scan.
//!
//! The executor routes a statement by [`needs_exact_similarity_scan`]
//! (core's SELECT pipeline, `query_pipeline.rs`), and the `WITH` option
//! reader (`validation_with.rs`) refuses the search options on the shapes
//! it sends to the exact scan, which reads none of them. One function
//! answers both, so the validator cannot accept an option on a shape the
//! executor runs without it.

use super::ast::{CompareOp, SimilarityCondition};
use super::condition_tree::{any_subtree, count_matching_leaves, is_vector_leaf};
use super::{Condition, PRIMARY_VECTOR_FIELD};

/// Whether `condition` runs its `similarity()` thresholds by the exact scan
/// rather than an index-bounded search: a threshold under `NOT`, or under
/// `OR` beside other predicates, or — when no `NEAR` or `NEAR_FUSED` ranks
/// the rows — a first `similarity()` that is not a "closer than" bound
/// (`>` / `>=`) on the point's own vector, the only shape whose rows an
/// HNSW search reaches in ranking order. A `SPARSE_NEAR` ranks its own rows
/// and applies a threshold beside it itself: it never takes the scan.
#[must_use]
pub(crate) fn needs_exact_similarity_scan(condition: &Condition) -> bool {
    if has_leaf(condition, |c| matches!(c, Condition::SparseVectorSearch(_))) {
        return false;
    }
    let ranked_by_a_search = has_leaf(condition, |c| {
        matches!(
            c,
            Condition::VectorSearch(_) | Condition::VectorFusedSearch(_)
        )
    });
    has_similarity_under_not(condition)
        || has_similarity_in_problematic_or(condition)
        || (!ranked_by_a_search
            && first_similarity(condition).is_some_and(|leaf| !index_bounded(leaf)))
}

/// A threshold an HNSW search reaches in ranking order: a "closer than"
/// bound on the point's own vector.
fn index_bounded(leaf: &SimilarityCondition) -> bool {
    leaf.field == PRIMARY_VECTOR_FIELD && matches!(leaf.operator, CompareOp::Gt | CompareOp::Gte)
}

/// The first `similarity()` leaf, in the order the executor extracts them:
/// left operand before right, through groups and `NOT`.
fn first_similarity(condition: &Condition) -> Option<&SimilarityCondition> {
    match condition {
        Condition::Similarity(leaf) => Some(leaf),
        Condition::And(left, right) | Condition::Or(left, right) => {
            first_similarity(left).or_else(|| first_similarity(right))
        }
        Condition::Group(inner) | Condition::Not(inner) => first_similarity(inner),
        _ => None,
    }
}

/// Whether a vector predicate appears under a `NOT`: a negated threshold
/// cannot be bounded by an index.
pub(crate) fn has_similarity_under_not(condition: &Condition) -> bool {
    any_subtree(
        condition,
        &|c| matches!(c, Condition::Not(inner) if count_matching_leaves(inner, is_vector_leaf) > 0),
    )
}

/// Whether a `similarity()` threshold sits in an `OR` whose other side holds
/// no threshold but other predicates — the shape the union executor
/// (`union_query.rs`) runs.
///
/// Only a `similarity()` leaf qualifies. A `NEAR` leaf is TRUE in a boolean
/// context (`where_eval.rs` evaluates `VectorSearch` to `true`) and ranks
/// the rows, so `NEAR OR <metadata>` is the NEAR search over the WHERE with
/// that leaf read as TRUE, which the regular NEAR dispatch runs. The union
/// executor has no NEAR leg: routed there, the shape lost every NEAR hit
/// and scored the metadata rows 1.0.
pub(crate) fn has_similarity_in_problematic_or(condition: &Condition) -> bool {
    any_subtree(condition, &|c| {
        let Condition::Or(left, right) = c else {
            return false;
        };
        let (left_sim, right_sim) = (has_threshold(left), has_threshold(right));
        (left_sim && !right_sim && has_non_vector_leaf(right))
            || (right_sim && !left_sim && has_non_vector_leaf(left))
    })
}

/// Whether `condition` holds a leaf that is neither a vector predicate nor
/// a combinator: a metadata filter.
fn has_non_vector_leaf(condition: &Condition) -> bool {
    has_leaf(condition, |c| {
        !is_vector_leaf(c)
            && !matches!(
                c,
                Condition::And(..) | Condition::Or(..) | Condition::Group(_) | Condition::Not(_)
            )
    })
}

fn has_threshold(condition: &Condition) -> bool {
    has_leaf(condition, |c| matches!(c, Condition::Similarity(_)))
}

fn has_leaf(condition: &Condition, is: fn(&Condition) -> bool) -> bool {
    count_matching_leaves(condition, is) > 0
}
