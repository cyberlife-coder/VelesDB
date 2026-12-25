//! Which rows answer each predicate of a JOIN's `WHERE`: the base rows,
//! read before any join, or the joined rows.
//!
//! The run (`Database::prepare_join_pushdown`) and the refusal of a
//! statement no engine runs (`velesql::ensure_runnable`) split a `WHERE` by
//! this one rule ([`JoinWhere::split`]), so what the base search is asked to
//! run is what was checked.

use super::condition_tree::{any_subtree, is_vector_leaf, leaf_column, top_level_conjuncts};
use super::pushdown::{classify_where, pushable_join_tables, PushdownAnalysis};
use super::side_qualifier::base_column;
use super::text_match::{holds_text_match, map_text_matches};
use super::{
    base_side, side_alias, Condition, JoinClause, MatchCondition, OrderByExpr, SelectOrderBy,
    SelectStatement, PRIMARY_VECTOR_FIELD,
};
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

    /// Whether a side's name qualifies `column`.
    pub(crate) fn qualify(&self, column: &str) -> bool {
        column
            .split_once('.')
            .is_some_and(|(qualifier, _)| self.names.contains(&qualifier))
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

/// Refuses two sides of the JOINs of `select` under one name: a column it
/// qualifies would be either's, and a joined row carries one side under it.
/// And an `ON` that means the joined side by a name an earlier side has.
///
/// # Errors
///
/// [`Error::Query`] naming the side to alias.
pub(crate) fn check_side_names(select: &SelectStatement) -> Result<()> {
    let mut taken = vec![base_side(select)];
    for join in &select.joins {
        let name = side_alias(join.alias.as_deref(), &join.table);
        if taken.contains(&name) {
            let table = &join.table;
            return Err(Error::Query(format!(
                "two sides of a JOIN are named '{name}', so a column it qualifies would be \
                 either's: give '{table}' an alias of its own (JOIN {table} AS other)"
            )));
        }
        check_on_names(join, name, &taken)?;
        taken.push(name);
    }
    Ok(())
}

/// Refuses the `ON` of `join`, the side `name`, that qualifies no column with
/// that name and one with its table's, which one of the `earlier` sides goes
/// by: `hash_join::orient` would take that side's column for the joined one's.
fn check_on_names(join: &JoinClause, name: &str, earlier: &[&str]) -> Result<()> {
    let table = join.table.as_str();
    let Some(on) = join.condition.as_ref().filter(|_| earlier.contains(&table)) else {
        return Ok(());
    };
    let names = |side: &str| {
        [&on.left, &on.right]
            .iter()
            .any(|c| c.table.as_deref() == Some(side))
    };
    if names(name) || !names(table) {
        return Ok(());
    }
    Err(Error::Query(format!(
        "the ON of '{table} AS {name}' names '{table}', an earlier side, and no column of \
         '{name}': qualify the joined side's column with '{name}'"
    )))
}

/// Refuses a `similarity()` of a joined side's own vector in the WHERE of
/// `select`: a joined row carries the FROM side's vector and every side's
/// payload, never a joined point's own vector.
///
/// # Errors
///
/// [`Error::Query`] naming the side.
pub(crate) fn check_joined_vectors(select: &SelectStatement) -> Result<()> {
    match &select.where_clause {
        Some(condition) if !select.joins.is_empty() => {
            check_scored_vectors(&JoinSides::of(select), condition)
        }
        _ => Ok(()),
    }
}

/// [`check_joined_vectors`] of an ORDER BY over the rows of `select`.
///
/// # Errors
///
/// [`check_joined_vectors`]'s.
pub(crate) fn check_sorted_vectors(
    select: &SelectStatement,
    order_by: Option<&[SelectOrderBy]>,
) -> Result<()> {
    let sides = JoinSides::of(select);
    let mut items = order_by.unwrap_or_default().iter();
    items.try_for_each(|item| match &item.expr {
        OrderByExpr::Similarity(similarity) => sides.check_vector(&similarity.field),
        _ => Ok(()),
    })
}

fn check_scored_vectors(sides: &JoinSides<'_>, condition: &Condition) -> Result<()> {
    match condition {
        Condition::And(left, right) | Condition::Or(left, right) => {
            check_scored_vectors(sides, left)?;
            check_scored_vectors(sides, right)
        }
        Condition::Not(inner) | Condition::Group(inner) => check_scored_vectors(sides, inner),
        Condition::Similarity(leaf) => sides.check_vector(&leaf.field),
        _ => Ok(()),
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

/// A JOIN's WHERE by the rows that answer each of its predicates
/// ([`JoinWhere::split`]).
#[derive(Default)]
pub(crate) struct JoinWhere {
    /// What the base read answers, before any join: a column the FROM side's
    /// name qualifies is written as the base row's own.
    pub(crate) base: Option<Condition>,
    /// The predicates the joined rows answer.
    #[cfg(feature = "persistence")]
    pub(crate) joined: Vec<Condition>,
    /// Those of `joined` that read only INNER join sides no later RIGHT or
    /// FULL join follows ([`pushable_join_tables`]): each is also pushed below
    /// its join, as an optimization.
    #[cfg(feature = "persistence")]
    pub(crate) pushed: Vec<Condition>,
    /// Whether `base` rejects a missing base row, so that a RIGHT or FULL
    /// join keeps no row for a joined point without one.
    #[cfg(feature = "persistence")]
    pub(crate) needs_base_row: bool,
}

impl JoinWhere {
    /// The split of `condition`, `select`'s WHERE with its text `MATCH`
    /// resolved ([`resolve_join_text_matches`]). Each predicate the WHERE
    /// ANDs goes to one place:
    ///
    /// - one that holds a vector predicate on the base side, and a text
    ///   `MATCH` on it, is the base search's, under every type of join: it
    ///   ranks the rows, and rejects a row without a base row;
    /// - below a RIGHT or FULL join every other one holds on the joined rows:
    ///   read before the join it would hide the base row a joined point
    ///   matches;
    /// - else one on the base collection only filters the base read, and one
    ///   that reads a joined side holds on the joined rows.
    ///
    /// # Errors
    ///
    /// [`Error::Query`] for a vector predicate on the base side that the base
    /// side alone does not decide: under `OR` or `NOT` beside a predicate of
    /// a joined side or, below a RIGHT or FULL join, beside one that a
    /// missing base row makes true.
    pub(crate) fn split(select: &SelectStatement, condition: Option<&Condition>) -> Result<Self> {
        let Some(condition) = condition else {
            return Ok(Self::default());
        };
        let sides = JoinSides::of(select);
        let by_column = classify(select, condition);
        let outer = select.keeps_unmatched_side_rows();
        let (searches, others) = sides.base_searches(condition)?;
        if outer {
            check_decided_without_base_row(&searches)?;
        }
        let on_joined_row = |predicate: &&Condition| {
            outer
                || sides.scores_joined_side(predicate)
                || !by_column.graph_filters.contains(predicate)
        };
        let joined: Vec<_> = others.into_iter().filter(on_joined_row).cloned().collect();
        let base = strip(condition, &joined)
            .map(|kept| super::resolve_base_qualifiers(&kept, sides.name(JoinSides::BASE)));
        Ok(Self {
            base,
            #[cfg(feature = "persistence")]
            joined,
            #[cfg(feature = "persistence")]
            pushed: by_column.column_store_filters,
            #[cfg(feature = "persistence")]
            needs_base_row: searches.into_iter().any(rejects_a_missing_base_row),
        })
    }
}

impl JoinSides<'_> {
    /// The predicates `condition` ANDs: those the base search answers, and
    /// the others.
    ///
    /// # Errors
    ///
    /// [`Self::searches_base`]'s.
    fn base_searches<'c>(
        &self,
        condition: &'c Condition,
    ) -> Result<(Vec<&'c Condition>, Vec<&'c Condition>)> {
        let (mut searches, mut others) = (Vec::new(), Vec::new());
        for predicate in top_level_conjuncts(condition) {
            if self.searches_base(predicate)? {
                searches.push(predicate);
            } else {
                others.push(predicate);
            }
        }
        Ok((searches, others))
    }

    /// Whether the base search answers `predicate`, one the WHERE ANDs: it
    /// holds a vector predicate on the base side, or is a text `MATCH` on it.
    ///
    /// # Errors
    ///
    /// [`undecided_by_the_base_side`] when it also reads a joined side.
    fn searches_base(&self, predicate: &Condition) -> Result<bool> {
        if !any_subtree(predicate, &|leaf| self.is_base_vector_leaf(leaf)) {
            return Ok(
                matches!(predicate, Condition::Match(leaf) if self.side_of(leaf)? == Self::BASE),
            );
        }
        if any_subtree(predicate, &|leaf| self.reads_joined_side(leaf)) {
            return Err(undecided_by_the_base_side());
        }
        Ok(true)
    }

    fn is_base_vector_leaf(&self, leaf: &Condition) -> bool {
        matches!(leaf, Condition::SparseVectorSearch(_))
            || (is_vector_leaf(leaf) && !self.reads_joined_side(leaf))
    }

    /// Whether `predicate` holds a `similarity()` of a joined side's field,
    /// which only the joined row carries.
    fn scores_joined_side(&self, predicate: &Condition) -> bool {
        any_subtree(predicate, &|leaf| {
            is_vector_leaf(leaf) && self.reads_joined_side(leaf)
        })
    }

    fn reads_joined_side(&self, leaf: &Condition) -> bool {
        leaf_column(leaf)
            .and_then(|column| column.split_once('.'))
            .is_some_and(|(qualifier, _)| self.is_joined(qualifier))
    }

    fn is_joined(&self, qualifier: &str) -> bool {
        let side = self.names.iter().position(|name| *name == qualifier);
        side.is_some_and(|side| side != Self::BASE)
    }

    fn check_vector(&self, field: &str) -> Result<()> {
        match field.split_once('.') {
            Some((side, PRIMARY_VECTOR_FIELD)) if self.is_joined(side) => {
                Err(Error::Query(format!(
                    "similarity({field}, ...) compares the own vector of a point of '{side}', \
                     which a joined row does not carry: compare the FROM side's vector, or one \
                     '{side}' stores in its payload under another name"
                )))
            }
            _ => Ok(()),
        }
    }
}

/// Refuses `searches`, the base search's predicates, when none of them rejects
/// the row a RIGHT or FULL join keeps for a joined point without a base row.
fn check_decided_without_base_row(searches: &[&Condition]) -> Result<()> {
    if searches.is_empty() || searches.iter().any(|p| rejects_a_missing_base_row(p)) {
        return Ok(());
    }
    Err(undecided_by_the_base_side())
}

/// Whether `predicate`, on the base side only, rejects a joined row without a
/// base row.
fn rejects_a_missing_base_row(predicate: &Condition) -> bool {
    without_base_row(predicate) != Some(true)
}

/// What `predicate`, on the base side only, answers for a joined row without
/// a base row, whose columns are all `null`: three-valued, `None` UNKNOWN.
fn without_base_row(predicate: &Condition) -> Option<bool> {
    let not = |held: Option<bool>| held.map(|held| !held);
    match predicate {
        Condition::IsNull(leaf) => Some(leaf.is_null),
        // No row is one of the hits of a text, nor a node a pattern starts at.
        Condition::Match(_) | Condition::GraphMatch(_) => Some(false),
        Condition::Group(inner) => without_base_row(inner),
        Condition::Not(inner) => not(without_base_row(inner)),
        Condition::Or(left, right) => either(without_base_row(left), without_base_row(right)),
        Condition::And(left, right) => not(either(
            not(without_base_row(left)),
            not(without_base_row(right)),
        )),
        _ => None,
    }
}

/// SQL's three-valued `OR`.
const fn either(left: Option<bool>, right: Option<bool>) -> Option<bool> {
    match (left, right) {
        (Some(true), _) | (_, Some(true)) => Some(true),
        (Some(false), Some(false)) => Some(false),
        _ => None,
    }
}

fn undecided_by_the_base_side() -> Error {
    Error::Query(
        "a vector predicate of a JOIN is decided on the FROM side, before the join: under OR or \
         NOT it cannot stand beside a predicate of a joined side nor, below a RIGHT or FULL \
         JOIN, beside an IS NULL or a negated MATCH (text or graph) that a missing FROM row \
         makes true. AND it with the rest of the WHERE, or run one statement per alternative"
            .to_string(),
    )
}

/// The predicates of `condition` by the columns they read.
fn classify(select: &SelectStatement, condition: &Condition) -> PushdownAnalysis {
    // The base side only: a JOIN alias is a join side, never the base
    // collection, even under an outer join that keeps it out of the pushable
    // tables — its predicate then holds on the joined rows.
    let base = std::iter::once(base_side(select).to_owned()).collect();
    classify_where(condition, &base, &pushable_join_tables(&select.joins))
}

/// `condition` without the predicates in `joined`; `None` when nothing is
/// left. An `AND` with one side stripped is its other side, and a group is
/// stripped through, not kept whole: the split decides on its inside.
fn strip(condition: &Condition, joined: &[Condition]) -> Option<Condition> {
    if joined.contains(condition) {
        return None;
    }
    match condition {
        Condition::And(left, right) => match (strip(left, joined), strip(right, joined)) {
            (Some(l), Some(r)) => Some(Condition::And(Box::new(l), Box::new(r))),
            (kept, None) | (None, kept) => kept,
        },
        Condition::Group(inner) => {
            strip(inner, joined).map(|kept| Condition::Group(Box::new(kept)))
        }
        _ => Some(condition.clone()),
    }
}

#[cfg(test)]
#[path = "join_where_tests.rs"]
mod tests;
