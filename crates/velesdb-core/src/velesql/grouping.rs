//! Grouping for GROUP BY and aggregate queries, shared by every engine.
//!
//! [`Grouper`] takes the rows a query kept and returns one row per group.
//! Core's aggregate executor, core's vector GROUP BY and the WASM executor all
//! group through it; its documentation states the rules.

use std::borrow::Cow;
use std::collections::HashMap;
use std::hash::Hasher;
use std::num::NonZeroUsize;

use rustc_hash::FxHasher;

use crate::distance::rank_scores;

use super::aggregator::{AggregateResult, Aggregator};
use super::ast::{
    AggregateFunction, AggregateType, HavingClause, SelectColumns, SelectStatement, WithClause,
    WithValue,
};
use super::group_key::{hash_key_value, normalise, same_key};
use super::grouped_order::vector_group_score_is_average;
use super::json_order::compare_json_values;
use super::json_path::payload_path;

/// A row offered to a [`Grouper`].
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct GroupInput<'a> {
    /// The point id.
    pub id: u64,
    /// The row's search score; read only in a vector GROUP BY.
    pub score: f32,
    /// The point payload.
    pub payload: Option<&'a serde_json::Value>,
}

impl<'a> GroupInput<'a> {
    /// A row with this point id, search score and payload.
    #[must_use]
    pub const fn new(id: u64, score: f32, payload: Option<&'a serde_json::Value>) -> Self {
        Self { id, score, payload }
    }
}

/// One finished group.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct GroupOutput {
    /// The id of the group's best row.
    pub id: u64,
    /// The group's score.
    pub score: f32,
    /// The group's output row: GROUP BY columns and SELECT aggregates.
    pub row: serde_json::Value,
}

/// Default maximum number of groups when the query names none (memory
/// protection).
pub(crate) const DEFAULT_MAX_GROUPS: usize = 10_000;

/// Server-side hard ceiling on the number of GROUP BY groups (#903): a query's
/// `WITH (max_groups = N)` can lower its budget, never raise it past this.
pub(crate) const SERVER_MAX_GROUPS_CEILING: usize = 1_000_000;

/// The group budget a `max_groups` / `group_limit` value names: an integer
/// of at least 1, `None` for any other value. The one owner of that bound:
/// the validator refuses a value this reads as `None` (`V022`), and
/// [`named_max_groups`] budgets by what it returns, so no later step clamps.
pub(crate) fn group_budget(value: &WithValue) -> Option<NonZeroUsize> {
    match value {
        WithValue::Integer(n) => u64::try_from(*n)
            .ok()
            .map(|n| usize::try_from(n).unwrap_or(usize::MAX))
            .and_then(NonZeroUsize::new),
        _ => None,
    }
}

/// The group budget a statement names: `WITH (max_groups = N)` (or
/// `group_limit`, either key in any letter case, the first given), as
/// [`group_budget`] reads it, clamped to [`SERVER_MAX_GROUPS_CEILING`];
/// `None` when it names none.
fn named_max_groups(with: Option<&WithClause>) -> Option<usize> {
    let names_the_budget = |key: &str| {
        key.eq_ignore_ascii_case("max_groups") || key.eq_ignore_ascii_case("group_limit")
    };
    with.into_iter()
        .flat_map(|with| &with.options)
        .find(|opt| names_the_budget(&opt.key))
        .and_then(|opt| group_budget(&opt.value))
        .map(|limit| limit.get().min(SERVER_MAX_GROUPS_CEILING))
}

/// The group budget of a GROUP BY: the one the statement names
/// ([`named_max_groups`]), whatever feeds the groups. A statement that
/// names none gets [`DEFAULT_MAX_GROUPS`] for a SQL GROUP BY, and no budget
/// for a vector GROUP BY, whose search results its `LIMIT` already bounds.
pub(crate) fn max_groups(with: Option<&WithClause>, vector: bool) -> usize {
    let unnamed = if vector {
        usize::MAX
    } else {
        DEFAULT_MAX_GROUPS
    };
    named_max_groups(with).unwrap_or(unnamed)
}

/// The columns a statement's aggregates read, and how a row is read for
/// them: one definition for the [`Grouper`] and for core's ungrouped
/// aggregation, which accumulates a single group in parallel chunks.
#[derive(Debug, Clone)]
pub(crate) struct AggregateColumns {
    /// Columns the running aggregates read, SELECT and HAVING alike. Rows are
    /// always counted, for `COUNT(*)`.
    columns: Vec<String>,
    vector: bool,
}

impl AggregateColumns {
    pub(crate) fn new(stmt: &SelectStatement, having: Option<&HavingClause>) -> Self {
        Self {
            columns: running_columns(select_aggregations(&stmt.columns), having),
            vector: stmt.is_vector_group_by(),
        }
    }

    /// Feeds `row` to `aggregator`.
    pub(crate) fn accumulate(&self, aggregator: &mut Aggregator, row: &GroupInput<'_>) {
        aggregator.process_count();
        for column in &self.columns {
            if let Some(value) = read(row, column, self.vector) {
                aggregator.process_value(column, &value);
            }
        }
    }
}

/// Groups rows for one statement.
///
/// Takes the rows a query kept — each with its id, score and payload — and
/// returns one row per group: its GROUP BY values and its SELECT aggregates,
/// each under its alias or default name (`count`, `sum_price`), filtered by
/// HAVING. Core's
/// aggregate executor, core's vector GROUP BY and the WASM executor all group
/// through it, so the group set, a group's row, its id and score, and the
/// HAVING verdict are computed one way, whatever order the rows arrive in.
/// One rule each:
///
/// - **Group key.** A GROUP BY column reads as every clause reads it: `id` is
///   the point id, any other name a payload path (`meta.lang`). A row without
///   it belongs to the NULL group. Numbers are one key by exact value, the
///   equality of [`compare_json_values`]: `1` and `1.0`, `0.0` and `-0.0`,
///   `2^53` as an integer and as a float, group together. Unlike a WHERE
///   `=`, which allows for float rounding, no tolerance applies.
/// - **Aggregates.** Every running aggregate accumulates through
///   [`Aggregator`]: `COUNT(col)` counts non-null values, `SUM`, `AVG`, `MIN`
///   and `MAX` read numeric ones. An aggregate reads `id` as the point id too.
///   `FIRST(col)` is the value in the group's best row.
/// - **Best row.** In a vector GROUP BY, the most similar row — the highest
///   score, or the lowest for a distance metric — and, among equally similar
///   rows, the smallest point id. Elsewhere rows carry no score, and the best
///   row is the one with the smallest point id.
/// - **`score`.** In a vector GROUP BY the `score` column is each row's search
///   score; elsewhere it is a payload field of that name.
/// - **Group id and score.** A group is its best row's id; its score is that
///   row's, or the rows' mean when the SELECT asks for `AVG(score)` and not
///   `MAX(score)` (vector GROUP BY only).
/// - **Order.** A vector GROUP BY's groups come best score first, ties by id,
///   as a search ranks; other groups by GROUP BY key, ascending, in ORDER BY's
///   value order ([`compare_json_values`]), then by id where keys compare
///   equal (two arrays do).
/// - **Budget.** A GROUP BY holds at most `WITH (max_groups = N)` groups,
///   1 000 000 at most. A SQL GROUP BY that names none holds 10 000; a
///   vector GROUP BY that names none has no budget of its own, its search
///   results being bounded by its LIMIT.
#[derive(Debug)]
pub struct Grouper<'s> {
    /// The GROUP BY columns as written, the names of a group's keys, and what
    /// each reads in a row ([`super::statement_names::group_sources`]).
    group_columns: &'s [String],
    sources: Vec<&'s str>,
    selected: &'s [AggregateFunction],
    /// What a DISTINCT keys the groups of a SQL GROUP BY by.
    distinct: Option<&'s SelectColumns>,
    having: Option<&'s HavingClause>,
    columns: AggregateColumns,
    first_columns: FirstColumns<'s>,
    higher_is_better: bool,
    average_score: bool,
    max_groups: usize,
    /// Groups by key hash; a hash names more than one group only on a
    /// collision.
    index: HashMap<u64, Vec<usize>>,
    groups: Vec<Group>,
}

#[derive(Debug)]
struct Group {
    key: Vec<serde_json::Value>,
    aggregator: Aggregator,
    best_id: u64,
    best_score: f32,
    score_sum: f64,
    rows: u64,
    first_values: Vec<serde_json::Value>,
}

impl<'s> Grouper<'s> {
    /// A grouper for `stmt`, whose HAVING is `having` with its parameters
    /// bound. `higher_is_better` is the collection metric's direction.
    ///
    /// # Errors
    ///
    /// `V018` for a HAVING threshold that is not a number, which a bound
    /// parameter can be although validation passed.
    pub fn new(
        stmt: &'s SelectStatement,
        having: Option<&'s HavingClause>,
        higher_is_better: bool,
    ) -> crate::error::Result<Self> {
        if let Some(having) = having {
            having.check_thresholds(true)?;
        }
        let selected = select_aggregations(&stmt.columns);
        let vector = stmt.is_vector_group_by();
        Ok(Self {
            group_columns: stmt
                .group_by
                .as_ref()
                .map_or(&[][..], |group_by| group_by.columns.as_slice()),
            sources: super::statement_names::group_sources(stmt),
            selected,
            distinct: (stmt.distinct == super::DistinctMode::All && !vector)
                .then_some(&stmt.columns),
            having,
            columns: AggregateColumns::new(stmt, having),
            first_columns: FirstColumns::new(selected, having),
            higher_is_better,
            average_score: vector && vector_group_score_is_average(selected),
            max_groups: max_groups(stmt.with_clause.as_ref(), vector),
            index: HashMap::new(),
            groups: Vec::new(),
        })
    }

    /// Adds a row to its group.
    ///
    /// # Errors
    ///
    /// [`Error::Config`](crate::error::Error::Config) when the row would open
    /// a group past the statement's group budget (`WITH (max_groups = N)`).
    pub fn push(&mut self, row: GroupInput<'_>) -> crate::error::Result<()> {
        let vector = self.columns.vector;
        // The key is hashed and compared where the row holds it: a value is
        // cloned only when the row opens a group.
        let key_value = |column: &str| read(&row, column, vector);
        let mut hasher = FxHasher::default();
        for column in &self.sources {
            hash_key_value(key_value(column).as_deref(), &mut hasher);
        }
        let hash = hasher.finish();
        let groups = &self.groups;
        let found = self.index.get(&hash).and_then(|slots| {
            slots.iter().copied().find(|&slot| {
                groups[slot]
                    .key
                    .iter()
                    .zip(&self.sources)
                    .all(|(stored, column)| same_key(stored, key_value(column).as_deref()))
            })
        });
        let slot = if let Some(slot) = found {
            slot
        } else {
            if self.groups.len() >= self.max_groups {
                return Err(crate::error::Error::Config(format!(
                    "Too many groups (limit: {})",
                    self.max_groups
                )));
            }
            let first_values = self.first_values(&row);
            let key = self
                .sources
                .iter()
                .map(|column| key_value(column).map_or(serde_json::Value::Null, normalise))
                .collect();
            let slot = self.groups.len();
            self.groups.push(Group::new(key, &row, first_values));
            self.index.entry(hash).or_default().push(slot);
            slot
        };
        self.accumulate(slot, &row);
        Ok(())
    }

    /// The groups, HAVING applied, in output order. An aggregate query
    /// without GROUP BY yields its one group even over no rows.
    #[must_use]
    pub fn finish(mut self) -> Vec<GroupOutput> {
        if self.groups.is_empty() && self.group_columns.is_empty() {
            self.groups
                .push(Group::empty(self.first_columns.names.len()));
        }
        // HAVING first, so only the groups kept are sorted.
        let mut kept: Vec<(Group, AggregateResult)> = std::mem::take(&mut self.groups)
            .into_iter()
            .filter_map(|mut group| {
                let result = std::mem::take(&mut group.aggregator).finalize();
                self.having
                    .is_none_or(|having| {
                        having.accepts(|index, agg| {
                            self.first_columns.having_slots[index].map_or_else(
                                || Cow::Owned(result.value_of(agg)),
                                |slot| Cow::Borrowed(&group.first_values[slot]),
                            )
                        })
                    })
                    .then_some((group, result))
            })
            .collect();
        if self.columns.vector {
            let (average, higher_is_better) = (self.average_score, self.higher_is_better);
            kept.sort_by(|(a, _), (b, _)| {
                rank_scores(a.score(average), b.score(average), higher_is_better)
                    .then(a.best_id.cmp(&b.best_id))
            });
        } else {
            kept.sort_by(|(a, _), (b, _)| {
                compare_keys(&a.key, &b.key).then(a.best_id.cmp(&b.best_id))
            });
        }
        kept.into_iter()
            .map(|(group, result)| self.output(group, &result))
            .collect()
    }

    /// Finish aggregation and HAVING, drop the groups a DISTINCT finds equal
    /// (the callers of a vector GROUP BY do it on its search results), then rank
    /// the surviving ones using their output fields. Vector groups also expose their search score; other groups
    /// tie on `similarity()`. The result remains in group order until ORDER BY.
    #[must_use]
    pub fn finish_with_windows(self, windows: super::WindowFunctions<'_>) -> Vec<GroupOutput> {
        let (higher_is_better, vector_group) = (self.higher_is_better, self.columns.vector);
        let distinct = self.distinct;
        let mut groups = self.finish();
        if let Some(columns) = distinct {
            groups = super::distinct_evaluator::distinct_groups(groups, columns);
        }
        if !windows.is_empty() {
            super::window_evaluator::evaluate_group_windows(
                &mut groups,
                windows,
                higher_is_better,
                vector_group,
            );
        }
        groups
    }

    fn output(&self, group: Group, result: &AggregateResult) -> GroupOutput {
        let score = group.score(self.average_score);
        let mut row = serde_json::Map::new();
        for (column, value) in self.group_columns.iter().zip(group.key) {
            row.insert(column.clone(), value);
        }
        let mut firsts = self.first_columns.project(group.first_values);
        for agg in self.selected {
            let value = if first_column(agg).is_some() {
                firsts.next().unwrap_or(serde_json::Value::Null)
            } else {
                result.value_of(agg)
            };
            row.insert(agg.result_key(), value);
        }
        GroupOutput {
            id: group.best_id,
            score,
            row: serde_json::Value::Object(row),
        }
    }

    fn accumulate(&mut self, slot: usize, row: &GroupInput<'_>) {
        let better = {
            let group = &self.groups[slot];
            group.rows > 0 && self.beats(row, group)
        };
        let first_values = better.then(|| self.first_values(row));
        let group = &mut self.groups[slot];
        self.columns.accumulate(&mut group.aggregator, row);
        group.rows += 1;
        group.score_sum += f64::from(row.score);
        if let Some(first_values) = first_values {
            group.best_id = row.id;
            group.best_score = row.score;
            group.first_values = first_values;
        }
    }

    /// Whether `row` is a better row for `group` than its best so far: in a
    /// vector GROUP BY a more similar score (a NaN never is) or, equally
    /// similar, a smaller id; elsewhere a smaller id. The best row of a group
    /// thus never depends on the order rows arrive in.
    fn beats(&self, row: &GroupInput<'_>, group: &Group) -> bool {
        let by_score = if self.columns.vector {
            rank_scores(row.score, group.best_score, self.higher_is_better)
        } else {
            std::cmp::Ordering::Equal
        };
        by_score.then(row.id.cmp(&group.best_id)).is_lt()
    }

    fn first_values(&self, row: &GroupInput<'_>) -> Vec<serde_json::Value> {
        self.first_columns
            .names
            .iter()
            .enumerate()
            .map(|(slot, column)| {
                read(row, column, self.columns.vector)
                    .filter(|value| slot < self.first_columns.last_use.len() || value.is_number())
                    .map_or(serde_json::Value::Null, Cow::into_owned)
            })
            .collect()
    }
}

impl Group {
    fn new(
        key: Vec<serde_json::Value>,
        row: &GroupInput<'_>,
        first_values: Vec<serde_json::Value>,
    ) -> Self {
        Self {
            key,
            aggregator: Aggregator::new(),
            best_id: row.id,
            best_score: row.score,
            score_sum: 0.0,
            rows: 0,
            first_values,
        }
    }

    fn empty(firsts: usize) -> Self {
        Self {
            key: Vec::new(),
            aggregator: Aggregator::new(),
            best_id: 0,
            best_score: 0.0,
            score_sum: 0.0,
            rows: 0,
            first_values: vec![serde_json::Value::Null; firsts],
        }
    }

    /// The group's score: its best row's, or the rows' mean when `average`.
    fn score(&self, average: bool) -> f32 {
        if average && self.rows > 0 {
            mean(self.score_sum, self.rows)
        } else {
            self.best_score
        }
    }
}

/// The value of `column` in `row`: the point id, the search score in a vector
/// GROUP BY, else the payload path.
fn read<'r>(
    row: &GroupInput<'r>,
    column: &str,
    vector: bool,
) -> Option<Cow<'r, serde_json::Value>> {
    match column {
        "id" => Some(Cow::Owned(serde_json::json!(row.id))),
        "score" if vector => Some(Cow::Owned(serde_json::json!(row.score))),
        _ => row
            .payload
            .and_then(|p| payload_path(p, column))
            .map(Cow::Borrowed),
    }
}

/// Orders group keys column by column in ORDER BY's value order.
fn compare_keys(a: &[serde_json::Value], b: &[serde_json::Value]) -> std::cmp::Ordering {
    a.iter()
        .zip(b)
        .map(|(x, y)| compare_json_values(Some(x), Some(y)))
        .find(|ordering| ordering.is_ne())
        .unwrap_or(std::cmp::Ordering::Equal)
}

/// The mean of `rows` scores summing to `sum`.
// Reason: a mean of f32 scores; the row count is bounded by the result set.
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn mean(sum: f64, rows: u64) -> f32 {
    (sum / rows as f64) as f32
}

/// A field of an output row: the key itself first — a group row stores a
/// dotted name such as `first_meta.title` flat — then the dotted path.
#[must_use]
pub fn row_field<'a>(row: &'a serde_json::Value, name: &str) -> Option<&'a serde_json::Value> {
    row.get(name).or_else(|| payload_path(row, name))
}

/// A group's best row keeps one value per source, even for repeated FIRSTs.
/// Only projected values need their full JSON; a HAVING-only source needs a
/// number or NULL. Bind each use to its slot once for the whole query.
#[derive(Debug)]
struct FirstColumns<'s> {
    names: Vec<&'s str>,
    outputs: Vec<usize>,
    last_use: Vec<usize>,
    having_slots: Vec<Option<usize>>,
}

impl<'s> FirstColumns<'s> {
    fn new(selected: &'s [AggregateFunction], having: Option<&'s HavingClause>) -> Self {
        let mut names = Vec::new();
        let mut slots = HashMap::new();
        let outputs: Vec<_> = selected
            .iter()
            .filter_map(first_column)
            .map(|name| first_slot(name, &mut names, &mut slots))
            .collect();
        let mut last_use = vec![0; names.len()];
        for (index, &slot) in outputs.iter().enumerate() {
            last_use[slot] = index;
        }
        let having_slots = having
            .into_iter()
            .flat_map(|clause| &clause.conditions)
            .map(|c| {
                first_column(&c.aggregate).map(|name| first_slot(name, &mut names, &mut slots))
            })
            .collect();
        Self {
            names,
            outputs,
            last_use,
            having_slots,
        }
    }
    /// Each distinct source is moved into its final output. Earlier aliases
    /// of that source are the only outputs that need a copy.
    fn project(
        &self,
        mut values: Vec<serde_json::Value>,
    ) -> impl Iterator<Item = serde_json::Value> + '_ {
        self.outputs.iter().enumerate().map(move |(index, &slot)| {
            if self.last_use[slot] == index {
                std::mem::take(&mut values[slot])
            } else {
                values[slot].clone()
            }
        })
    }
}

fn first_slot<'s>(
    name: &'s str,
    names: &mut Vec<&'s str>,
    slots: &mut HashMap<&'s str, usize>,
) -> usize {
    *slots.entry(name).or_insert_with(|| {
        let slot = names.len();
        names.push(name);
        slot
    })
}

fn first_column(agg: &AggregateFunction) -> Option<&str> {
    if agg.function_type == AggregateType::First {
        agg.argument.column()
    } else {
        None
    }
}

/// The distinct columns read by the running aggregates in SELECT and HAVING.
fn running_columns(selected: &[AggregateFunction], having: Option<&HavingClause>) -> Vec<String> {
    let aggregates = selected.iter().chain(
        having
            .iter()
            .flat_map(|h| h.conditions.iter().map(|c| &c.aggregate)),
    );
    let mut columns: Vec<String> = Vec::new();
    for column in aggregates
        .filter(|agg| agg.function_type != AggregateType::First)
        .filter_map(|agg| agg.argument.column())
    {
        if !columns.iter().any(|c| c == column) {
            columns.push(column.to_string());
        }
    }
    columns
}

pub(crate) fn select_aggregations(columns: &SelectColumns) -> &[AggregateFunction] {
    match columns {
        SelectColumns::Aggregations(aggregations) => aggregations,
        _ => columns
            .mixed_projection()
            .map_or(&[], |mixed| mixed.aggregations),
    }
}

#[cfg(test)]
#[path = "grouping_first_tests.rs"]
mod first_tests;
