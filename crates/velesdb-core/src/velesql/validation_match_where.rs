//! V021: the vector and graph predicates of a MATCH `WHERE`.
//!
//! A MATCH filters the rows its pattern binds, and `similarity(alias.field,
//! $q)` compares one bound node's vector with a threshold. The other vector
//! predicates of the grammar parse in a MATCH `WHERE` as well, and before
//! this rule every one of them read TRUE: `MATCH (d:Doc) WHERE vector NEAR
//! $q RETURN d LIMIT 5` returned five nodes in scan order, whatever `$q`.
//!
//! One shape now runs, and the rest are refused before any row is read:
//!
//! - a single `vector NEAR` the `WHERE` AND-requires, over a pattern of one
//!   node, **ranks** the nodes the pattern matches by their own vector
//!   ([`match_near`] hands its vector to both executors);
//! - a `NEAR` under `OR` / `NOT`, a second `NEAR`, a `NEAR` beside a
//!   `similarity()` (two rankings), a `NEAR` over a pattern with a
//!   relationship or several nodes (which node it would rank is not said),
//!   a `NEAR_FUSED`, a `SPARSE_NEAR` and a graph `MATCH` predicate are `V021`.
//!
//! A text `MATCH` (`d.title MATCH 'alpha'`) is not a vector predicate: it
//! filters, beside a `NEAR` or alone, and is not refused here.

use super::ast::{Condition, VectorExpr};
use super::condition_tree::count_matching_leaves;
use super::graph_pattern::MatchClause;
use super::validation_types::{ValidationError, ValidationErrorKind};

/// Refuses a request vector (`execute_match_with_similarity`, REST and
/// WASM `/match` with a `vector`) beside a `vector NEAR` in the clause: each
/// would rank the rows, and a row carries one score.
///
/// # Errors
///
/// [`crate::Error::Query`] naming the two rankings; the clause's own `V021`
/// when its `WHERE` holds a vector predicate no MATCH runs.
pub fn refuse_vector_beside_near(clause: &MatchClause) -> crate::error::Result<()> {
    if match_near(clause)?.is_none() {
        return Ok(());
    }
    Err(crate::error::Error::Query(
        "this MATCH is given a query vector and its WHERE holds a vector NEAR: each would \
         rank the rows. Send the vector as the NEAR's parameter, or drop the NEAR"
            .to_string(),
    ))
}

/// What a refused query can write instead, named in every V021 error.
const ALTERNATIVE: &str = "filter on a node's vector with similarity(alias.field, $q) <op> \
     threshold, or rank a one-node pattern with a single AND-ed vector NEAR";

/// The vector a MATCH ranks its rows by: the `vector NEAR` its `WHERE`
/// AND-requires, `None` when the `WHERE` holds no vector or graph predicate
/// other than `similarity()`.
///
/// # Errors
///
/// [`ValidationErrorKind::UnsupportedMatchPredicate`] (`V021`) for every
/// other vector or graph predicate a MATCH `WHERE` can spell (module docs).
pub fn match_near(clause: &MatchClause) -> Result<Option<&VectorExpr>, ValidationError> {
    let Some(condition) = clause.where_clause.as_ref() else {
        return Ok(None);
    };
    refuse_unranked_predicates(condition)?;
    let nears = count_matching_leaves(condition, is_near);
    if nears == 0 {
        return Ok(None);
    }
    if nears > 1 {
        return Err(unsupported(
            format!("{nears} vector NEAR predicates"),
            "a MATCH ranks its rows by one vector NEAR",
        ));
    }
    refuse_near_beside_similarity(condition)?;
    refuse_near_over_a_path(clause)?;
    and_required_near(condition).map(Some).ok_or_else(|| {
        unsupported(
            "vector NEAR under OR / NOT",
            "a vector NEAR ranks every row it is AND-ed with; under OR or NOT it has no row \
             set to rank",
        )
    })
}

/// A leaf no MATCH executor evaluates: how to recognise it, the fragment the
/// error quotes, and why it is refused.
type RefusedLeaf = (fn(&Condition) -> bool, &'static str, &'static str);

/// Refuses the predicates no MATCH executor evaluates at all.
fn refuse_unranked_predicates(condition: &Condition) -> Result<(), ValidationError> {
    let refused: [RefusedLeaf; 3] = [
        (
            |c| matches!(c, Condition::VectorFusedSearch(_)),
            "NEAR_FUSED",
            "a MATCH runs no multi-vector fusion",
        ),
        (
            |c| matches!(c, Condition::SparseVectorSearch(_)),
            "SPARSE_NEAR",
            "a MATCH runs no sparse search",
        ),
        (
            |c| matches!(c, Condition::GraphMatch(_)),
            "MATCH (...) predicate",
            "a graph pattern belongs in the MATCH clause itself, not in its WHERE",
        ),
    ];
    for (is_leaf, fragment, reason) in refused {
        if count_matching_leaves(condition, is_leaf) > 0 {
            return Err(unsupported(fragment, reason));
        }
    }
    Ok(())
}

/// A `NEAR` and a `similarity()` would each rank the rows.
fn refuse_near_beside_similarity(condition: &Condition) -> Result<(), ValidationError> {
    if count_matching_leaves(condition, |c| matches!(c, Condition::Similarity(_))) == 0 {
        return Ok(());
    }
    Err(unsupported(
        "vector NEAR beside similarity()",
        "the two would each score the rows, and a MATCH row carries one score",
    ))
}

/// `vector` names the vector of the one node the pattern binds; a path binds
/// several.
fn refuse_near_over_a_path(clause: &MatchClause) -> Result<(), ValidationError> {
    let one_node = matches!(
        clause.patterns.as_slice(),
        [pattern] if pattern.nodes.len() == 1 && pattern.relationships.is_empty()
    );
    if one_node {
        return Ok(());
    }
    Err(unsupported(
        "vector NEAR over a pattern with a relationship",
        "`vector` does not say which node of the path it ranks",
    ))
}

/// The `NEAR` reached through `AND` and parentheses only.
fn and_required_near(condition: &Condition) -> Option<&VectorExpr> {
    match condition {
        Condition::VectorSearch(search) => Some(&search.vector),
        Condition::And(left, right) => and_required_near(left).or_else(|| and_required_near(right)),
        Condition::Group(inner) => and_required_near(inner),
        _ => None,
    }
}

const fn is_near(condition: &Condition) -> bool {
    matches!(condition, Condition::VectorSearch(_))
}

fn unsupported(fragment: impl Into<String>, reason: &str) -> ValidationError {
    ValidationError::new(
        ValidationErrorKind::UnsupportedMatchPredicate,
        None,
        fragment,
        format!("{reason}; {ALTERNATIVE}"),
    )
}
