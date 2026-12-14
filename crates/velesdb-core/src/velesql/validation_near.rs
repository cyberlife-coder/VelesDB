//! V023: the `vector NEAR` of a SELECT `WHERE` that cannot rank.
//!
//! A `vector NEAR` ranks the rows of its statement, and a statement has one
//! ranking. Two shapes parsed and ran as something else:
//!
//! - **a second `NEAR`.** The executor ranked by the first and read the
//!   second as TRUE: `WHERE vector NEAR $a AND vector NEAR $b` answered for
//!   `$a` alone. Under `USING FUSION` the browser executor fused the two
//!   while core did not. Several vectors are one predicate:
//!   `vector NEAR_FUSED [$a, $b]`.
//! - **a `NEAR` under `NOT`.** A ranking has no truth value to negate: core
//!   read the negated `NEAR` as TRUE and returned no row, the browser
//!   executor dropped the negation and returned every row.
//!
//! Both are refused here, in the validator, so every entry point — `EXPLAIN`
//! included — and both engines give the one refusal.

use super::ast::{Condition, SelectStatement};
use super::condition_tree::{any_subtree, count_matching_leaves};
use super::validation_types::{ValidationError, ValidationErrorKind};

/// Refuses a `WHERE` with more than one `vector NEAR`, or with one under
/// `NOT`.
///
/// # Errors
///
/// [`ValidationErrorKind::UnrankableNear`] (`V023`).
pub(super) fn validate_near(stmt: &SelectStatement) -> Result<(), ValidationError> {
    let Some(condition) = stmt.where_clause.as_ref() else {
        return Ok(());
    };
    let nears = count_matching_leaves(condition, is_near);
    if nears > 1 {
        return Err(unrankable(
            format!("{nears} vector NEAR predicates"),
            "a statement ranks its rows by one vector NEAR; to search with several vectors \
             write one fused predicate: vector NEAR_FUSED [$a, $b]",
        ));
    }
    if any_subtree(condition, &negates_a_near) {
        return Err(unrankable(
            "NOT (vector NEAR ...)",
            "a vector NEAR ranks rows and has no truth value to negate; negate the metadata \
             conditions beside it, or bound the distance with NOT similarity(vector, $v) > t",
        ));
    }
    Ok(())
}

/// `true` when an `OR` of the tree has a `vector NEAR` on each side: the
/// shape `V001` has always refused, which reads its hint from here.
pub(super) fn joins_two_near_by_or(condition: &Condition) -> bool {
    any_subtree(condition, &|node| {
        matches!(node, Condition::Or(left, right)
            if count_matching_leaves(left, is_near) > 0 && count_matching_leaves(right, is_near) > 0)
    })
}

fn is_near(condition: &Condition) -> bool {
    matches!(condition, Condition::VectorSearch(_))
}

fn negates_a_near(condition: &Condition) -> bool {
    matches!(condition, Condition::Not(inner) if count_matching_leaves(inner, is_near) > 0)
}

fn unrankable(fragment: impl Into<String>, suggestion: &str) -> ValidationError {
    ValidationError::new(
        ValidationErrorKind::UnrankableNear,
        None,
        fragment,
        suggestion,
    )
}
