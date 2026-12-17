//! V022: the options of a `WITH (...)` clause, and which statement reads
//! which.
//!
//! `WITH` took any `key = value`: an option nothing reads — a misspelt key,
//! `quantization`, `oversampling`, or a real option on a statement of
//! another shape (`max_groups` without a `GROUP BY`, `ef_search` without a
//! vector search) — was accepted and ignored. An option now does what it
//! says or is refused.
//!
//! [`reads_with_option`] is the one answer to "does this statement read this
//! option": the validator refuses the rest, and a client that adds options
//! on the caller's behalf (the CLI REPL's `\set`) asks it first, so it never
//! builds a statement the validator then refuses.
//!
//! | Option | Read by a SELECT that |
//! |--------|-----------------------|
//! | `timeout_ms` | returns rows, or aggregates over a `JOIN`: an aggregation over one collection runs without a time budget |
//! | `mode`, `quality`, `ef_search`, `rerank` | returns rows from an HNSW search that applies them: a `NEAR` — alone, beside metadata filters, a text `MATCH` or a graph `MATCH` — or, without one, a `similarity(vector, $v) > t` (or `>=`) that the index bounds. The exact scan reads none of them: a `similarity()` under `NOT`, under `OR` beside a filter, on a named vector or bounded the other way, and an `ORDER BY similarity()` with no such search. Nor does a `SPARSE_NEAR` (alone, or beside a `NEAR`) or a `NEAR_FUSED`, whose dense branches run at the configured quality |
//! | `rerank` | as above, unless the search runs `perfect`: `mode = 'perfect'` (or `quality`) with no `ef_search`, which wins over the mode. The exhaustive scan scores every vector exactly, so a rerank has nothing to change and is refused beside it |
//! | `max_groups`, `group_limit` | has a `GROUP BY` |

use super::ast::{Condition, SelectStatement, WithClause, WithOption, WithValue};
use super::condition_tree::count_matching_leaves;
use super::grouping::group_budget;
use super::quality_route::quality_that_runs;
use super::similarity_route::needs_exact_similarity_scan;
use super::validation_types::{ValidationError, ValidationErrorKind};

/// What reads an option.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reader {
    /// The statement's time budget.
    Timeout,
    /// The vector search.
    Search,
    /// The `GROUP BY`.
    Groups,
}

/// Every option a statement can read, with what reads it. Keys match in any
/// letter case, as `WithClause::get` reads them.
const OPTIONS: [(&str, Reader); 7] = [
    ("timeout_ms", Reader::Timeout),
    ("mode", Reader::Search),
    ("quality", Reader::Search),
    ("ef_search", Reader::Search),
    ("rerank", Reader::Search),
    ("max_groups", Reader::Groups),
    ("group_limit", Reader::Groups),
];

impl Reader {
    fn of(key: &str) -> Option<Self> {
        OPTIONS
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(key))
            .map(|(_, reader)| *reader)
    }

    fn reads(self, stmt: &SelectStatement) -> bool {
        match self {
            Self::Timeout => !stmt.is_aggregation_query() || !stmt.joins.is_empty(),
            Self::Search => !stmt.is_aggregation_query() && search_reads_its_options(stmt),
            Self::Groups => stmt.group_by.is_some(),
        }
    }

    /// What a statement must be for the option to be read.
    const fn needs(self) -> &'static str {
        match self {
            Self::Timeout => {
                "a SELECT that returns rows, or an aggregation over a JOIN: an aggregation \
                 over one collection runs without a time budget"
            }
            Self::Search => {
                "a SELECT that returns rows from an HNSW search: a vector NEAR, or a \
                 similarity(vector, $v) > t (or >=) the index bounds. The exact scan \
                 reads none (a similarity() under NOT, under OR beside a filter, on a \
                 named vector or bounded the other way, an ORDER BY similarity() alone), \
                 nor does an aggregation, a SPARSE_NEAR or a NEAR_FUSED"
            }
            Self::Groups => "a GROUP BY",
        }
    }
}

/// Whether the statement's `WHERE` runs an HNSW search, which reads the
/// search options: a dense `NEAR`, or a `similarity()` the index bounds.
/// The route is the executor's own ([`needs_exact_similarity_scan`]): the
/// exact scan it sends the other `similarity()` shapes to reads none. A
/// `SPARSE_NEAR` reads none either (`sparse_dispatch.rs`), and the fused
/// searches — `NEAR_FUSED`, and a `NEAR` beside a `SPARSE_NEAR` — run each
/// dense branch at the configured quality, whatever the statement asks.
fn search_reads_its_options(stmt: &SelectStatement) -> bool {
    let Some(condition) = stmt.where_clause.as_ref() else {
        return false;
    };
    let fixed_quality = has(condition, |leaf| {
        matches!(
            leaf,
            Condition::SparseVectorSearch(_) | Condition::VectorFusedSearch(_)
        )
    });
    let searched = has(condition, |leaf| {
        matches!(leaf, Condition::VectorSearch(_) | Condition::Similarity(_))
    });
    searched && !fixed_quality && !needs_exact_similarity_scan(condition)
}

fn has(condition: &Condition, is: fn(&Condition) -> bool) -> bool {
    count_matching_leaves(condition, is) > 0
}

/// Why `stmt` does not read the `WITH` option `key`, or `None` when it
/// does: the one rule [`reads_with_option`] answers and [`validate_with`]
/// refuses by.
fn unread_reason(stmt: &SelectStatement, key: &str) -> Option<String> {
    let Some(reader) = Reader::of(key) else {
        return Some(
            "no statement reads this option; the options are timeout_ms, mode (or \
             quality), ef_search, rerank and max_groups (or group_limit)"
                .to_string(),
        );
    };
    if !reader.reads(stmt) {
        return Some(format!(
            "this statement does not read it: the option needs {}",
            reader.needs()
        ));
    }
    if key.eq_ignore_ascii_case("rerank") && runs_perfect(stmt) {
        return Some(
            "rerank has nothing to change beside mode = 'perfect' with no ef_search, \
             whose exhaustive scan scores every vector exactly: keep one of the two, \
             or give an ef_search, which wins over the mode"
                .to_string(),
        );
    }
    None
}

/// Whether the statement's search runs the exhaustive `perfect` scan: it
/// asks for `mode` (or `quality`) `'perfect'` and no `ef_search`, which wins
/// over the mode as the executor resolves it ([`quality_that_runs`]). The
/// exhaustive scan scores every vector exactly, so `rerank` has nothing to
/// change there and is refused beside it.
fn runs_perfect(stmt: &SelectStatement) -> bool {
    stmt.with_clause.as_ref().is_some_and(|with| {
        let (Ok(ef_search), Ok(mode)) = (with.ef_search(), with.search_quality()) else {
            return false;
        };
        quality_that_runs(ef_search, mode) == Some(crate::SearchQuality::Perfect)
    })
}

/// Whether `stmt` reads the `WITH` option `key` (module docs): `false` for a
/// key no statement reads, for an option of another statement shape, and for
/// a `rerank` beside `mode = 'perfect'`.
#[must_use]
pub fn reads_with_option(stmt: &SelectStatement, key: &str) -> bool {
    unread_reason(stmt, key).is_none()
}

/// Refuses a `WITH` option the statement does not read, or a value the
/// option cannot take. `mode` and `ef_search` values keep their own codes
/// (`V013`, `V014`) and are checked first, on every statement shape and
/// every build, so a value reported under one of them before is still.
///
/// # Errors
///
/// [`ValidationErrorKind::InvalidSearchMode`] (`V013`),
/// [`ValidationErrorKind::InvalidEfSearch`] (`V014`), then
/// [`ValidationErrorKind::InvalidWithOption`] (`V022`).
pub(super) fn validate_with(stmt: &SelectStatement) -> Result<(), ValidationError> {
    let Some(with) = stmt.with_clause.as_ref() else {
        return Ok(());
    };
    validate_search_values(with)?;
    for option in &with.options {
        if let Some(reason) = unread_reason(stmt, &option.key) {
            return Err(refused(option, reason));
        }
        check_value(option)?;
    }
    Ok(())
}

/// The search mode (`V013`), then `ef_search` (`V014`): a mode the parser
/// rejects never runs at the default quality (#2267), and an `ef_search`
/// that is not an integer of the documented range — `-1`, which casts to
/// near `usize::MAX` — never reaches a search (#2274). The browser build
/// applies neither option, and checks both like the native one.
fn validate_search_values(with: &WithClause) -> Result<(), ValidationError> {
    with.search_quality().map_err(|message| {
        ValidationError::new(
            ValidationErrorKind::InvalidSearchMode,
            None,
            "mode",
            message,
        )
    })?;
    with.ef_search().map_err(|message| {
        ValidationError::new(
            ValidationErrorKind::InvalidEfSearch,
            None,
            "ef_search",
            message,
        )
    })?;
    Ok(())
}

/// What a value must be, for the options whose value has no code of its
/// own: the option, the test its value passes, and the words for a refusal.
type ValueRule = (&'static str, fn(&WithValue) -> bool, &'static str);

const VALUE_RULES: [ValueRule; 4] = [
    (
        "timeout_ms",
        |value| matches!(value, WithValue::Integer(ms) if *ms >= 0),
        "an integer number of milliseconds, 0 or more",
    ),
    (
        "rerank",
        |value| matches!(value, WithValue::Boolean(_)),
        "true or false",
    ),
    ("max_groups", is_a_group_budget, "an integer of at least 1"),
    ("group_limit", is_a_group_budget, "an integer of at least 1"),
];

/// A value the grouping reads as a budget ([`group_budget`], its one owner).
fn is_a_group_budget(value: &WithValue) -> bool {
    group_budget(value).is_some()
}

/// The values `timeout_ms`, `rerank` and the group budget take; a value of
/// another type was dropped as though the option were absent.
fn check_value(option: &WithOption) -> Result<(), ValidationError> {
    let rule = VALUE_RULES
        .iter()
        .find(|(key, _, _)| key.eq_ignore_ascii_case(&option.key));
    match rule {
        Some((_, accepts, expected)) if !accepts(&option.value) => {
            Err(refused(option, format!("its value must be {expected}")))
        }
        _ => Ok(()),
    }
}

fn refused(option: &WithOption, suggestion: String) -> ValidationError {
    ValidationError::new(
        ValidationErrorKind::InvalidWithOption,
        None,
        format!("WITH ({} = ...)", option.key),
        suggestion,
    )
}
