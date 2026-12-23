//! Which rows answer each predicate of a JOIN's `WHERE`: the base rows,
//! read before any join, or the joined rows.
//!
//! The run (`Database::prepare_join_pushdown`) and the refusal of a
//! statement no engine runs (`velesql::ensure_runnable`) split a `WHERE` by
//! this one rule, so what the base search is asked to run is what was
//! checked.

use super::pushdown::{classify_where, pushable_join_tables, PushdownAnalysis};
use super::side_qualifier::base_column;
use super::text_match::{holds_text_match, map_text_matches};
use super::{base_alias, base_side, side_alias, Condition, MatchCondition, SelectStatement};
use crate::error::{Error, Result};

/// The sides of a JOIN as its WHERE names them: the FROM side first, then
/// each joined one, each by its alias or — when it has none — its table's
/// name (`velesql::side_alias`). An aliased table's own name names no side,
/// as in SQL.
pub(crate) struct JoinSides<'s> {
    names: Vec<&'s str>,
}

impl<'s> JoinSides<'s> {
    /// The FROM side's position.
    pub(crate) const BASE: usize = 0;

    pub(crate) fn of(select: &'s SelectStatement) -> Self {
        let joined = select
            .joins
            .iter()
            .map(|join| side_alias(join.alias.as_deref(), &join.table));
        Self {
            names: std::iter::once(base_side(select)).chain(joined).collect(),
        }
    }

    /// The name of the side at `side`.
    pub(crate) fn name(&self, side: usize) -> &'s str {
        self.names[side]
    }

    /// Which side's text index `leaf` reads: the one its qualifier names,
    /// the FROM side when it has none.
    ///
    /// # Errors
    ///
    /// [`Error::Query`] when the qualifier names no side: no text index
    /// answers it, and the base's must not in its place.
    pub(crate) fn side_of(&self, leaf: &MatchCondition) -> Result<usize> {
        let Some((qualifier, _)) = leaf.column.split_once('.') else {
            return Ok(Self::BASE);
        };
        self.names
            .iter()
            .position(|name| *name == qualifier)
            .ok_or_else(|| {
                Error::Query(format!(
                    "a text MATCH in a JOIN reads the text index of the side its column \
                     names, and '{qualifier}' names no side (the sides are: {})",
                    self.names.join(", ")
                ))
            })
    }
}

/// `select`'s WHERE with each text `MATCH` read by the side of the JOIN
/// its qualifier names: one qualified by the FROM side's name — its
/// alias, or its table's when it has none — is the base's own, written
/// unqualified so it stays in the base query, which ranks by it when the
/// WHERE AND-requires it, as a `MATCH` with no qualifier does; one
/// qualified by a joined side stays as written, a membership test of
/// that side's hits on the joined row.
///
/// # Errors
///
/// A `MATCH` whose qualifier names no side ([`JoinSides::side_of`]).
pub(crate) fn resolve_join_text_matches(select: &SelectStatement) -> Result<Option<Condition>> {
    let Some(condition) = select.where_clause.as_ref() else {
        return Ok(None);
    };
    if !holds_text_match(condition) {
        return Ok(Some(condition.clone()));
    }
    let sides = JoinSides::of(select);
    map_text_matches(condition, &mut |leaf| {
        let mut leaf = leaf.clone();
        if sides.side_of(&leaf)? == JoinSides::BASE {
            if let Some(column) = base_column(&leaf.column, sides.name(JoinSides::BASE)) {
                leaf.column = column.to_string();
            }
        }
        Ok(Condition::Match(leaf))
    })
    .map(Some)
}

/// The predicates of `condition`, `select`'s WHERE, by the side they read.
pub(crate) fn analyze_join_where(
    select: &SelectStatement,
    condition: Option<&Condition>,
) -> PushdownAnalysis {
    let Some(condition) = condition else {
        return PushdownAnalysis::default();
    };
    // The base side only: a JOIN alias is a join side, never the base
    // collection, even under an outer join that keeps it out of the pushable
    // tables — its predicate then holds on the joined rows.
    let base = base_alias(select).map(str::to_owned).into_iter().collect();
    classify_where(condition, &base, &pushable_join_tables(&select.joins))
}

/// The part of `condition` the base read answers, before any join: the
/// predicates on the base collection only, a column the FROM side's name
/// qualifies written as the base row's own. None below a RIGHT or FULL join,
/// where a base predicate would hide the base row a joined point matches, so
/// the whole WHERE holds on the joined rows.
pub(crate) fn base_where(
    select: &SelectStatement,
    condition: Option<&Condition>,
    analysis: &PushdownAnalysis,
) -> Option<Condition> {
    if select.keeps_unmatched_side_rows() {
        return None;
    }
    let kept = strip(condition?, &analysis.joined_row_filters())?;
    Some(super::resolve_base_qualifiers(&kept, base_side(select)))
}

/// `condition` without the predicates in `pushed`; `None` when nothing is
/// left. An `AND` with one side stripped is its other side, and a group is
/// stripped through, not kept whole: the analysis classifies its inside.
fn strip(condition: &Condition, pushed: &[Condition]) -> Option<Condition> {
    if pushed.contains(condition) {
        return None;
    }
    match condition {
        Condition::And(left, right) => match (strip(left, pushed), strip(right, pushed)) {
            (Some(l), Some(r)) => Some(Condition::And(Box::new(l), Box::new(r))),
            (kept, None) | (None, kept) => kept,
        },
        Condition::Group(inner) => {
            strip(inner, pushed).map(|kept| Condition::Group(Box::new(kept)))
        }
        _ => Some(condition.clone()),
    }
}

#[cfg(test)]
#[path = "join_where_tests.rs"]
mod tests;
