//! The one JOIN algorithm every engine runs: core's generic join stage and
//! the WASM executor.
//!
//! A JOIN matches the accumulated rows with the joined collection's points
//! on one equality (`ON a.x = b.y` or `USING (x)`) over any column, indexed or
//! not, of any JSON type. Two values match when a WHERE `=` would find them
//! equal (`1` and `1.0` are one number); `NULL` or an absent value matches
//! nothing. Each match is one row ([`merge_side`]); INNER keeps the matches,
//! LEFT adds each row without one — every column the joined collection has
//! (`id` included) `null`, flat and under its alias — RIGHT adds each point
//! without one, FULL adds both. Rows come out in base order, each row's matches
//! by ascending point id, then the unmatched points by ascending id, whatever
//! way the points were read ([`JoinSide`]).

use std::borrow::Cow;
use std::sync::OnceLock;

use rustc_hash::{FxBuildHasher, FxHashMap};
use serde_json::{Map, Value};

use super::ast::{ColumnRef, JoinClause, JoinCondition, JoinType};
use super::group_key::{normalise, NumberKey};
use super::join_row::{merge_side, side_alias};
use super::json_path::payload_path;
use crate::point::{Point, SearchResult};

/// The equality a JOIN matches on, oriented: `base` reads the accumulated
/// row, `side` the joined collection's point.
#[derive(Debug, Clone, PartialEq)]
pub struct JoinKeys {
    /// The base-side column: `id` (the row's point id), a column of the
    /// accumulated row, or `alias.column` of one of its sides.
    pub base: ColumnRef,
    /// The joined collection's column: `id` (the point id) or a payload path.
    pub side: String,
}

impl JoinKeys {
    /// The equality of `join`: `ON` oriented by which side names the joined
    /// collection — its alias first, then its table name, so a self-join
    /// (`FROM t JOIN t AS m ON t.boss = m.id`) reads `m` as the joined side
    /// — or a single-column `USING`. When neither side of `ON` names it,
    /// `ON base = joined` is read in the order written. `None` when the JOIN
    /// has neither, or a multi-column `USING`.
    #[must_use]
    pub fn of(join: &JoinClause) -> Option<Self> {
        if let Some(condition) = &join.condition {
            let (side, base) = orient(condition, join);
            return Some(Self {
                base: base.clone(),
                side: side.column.clone(),
            });
        }
        match join.using_columns.as_deref() {
            Some([column]) => Some(Self {
                base: ColumnRef {
                    table: None,
                    column: column.clone(),
                },
                side: column.clone(),
            }),
            _ => None,
        }
    }

    /// `row`'s value of the base key: `alias.column` read under that side when
    /// the row carries the side (absent there, no value: another side's field
    /// of that name never stands in), else the row's own column (`id` is its
    /// point id).
    pub(crate) fn base_value<'r>(&self, row: &'r SearchResult) -> Option<Cow<'r, Value>> {
        let payload = row.point.payload.as_ref();
        let side = self
            .base
            .table
            .as_deref()
            .and_then(|table| payload.and_then(|p| p.get(table)))
            .filter(|side| side.is_object());
        if side.is_none() && self.base.column == "id" {
            return Some(Cow::Owned(Value::from(row.point.id)));
        }
        payload_path(side.or(payload)?, &self.base.column).map(Cow::Borrowed)
    }
}

/// The joined collection's points as a JOIN reads them: by ascending id, the
/// order [`hash_join`] emits them in.
#[derive(Debug, Default)]
pub struct JoinSide {
    points: Vec<Point>,
    null_columns: OnceLock<Map<String, Value>>,
}

impl JoinSide {
    /// `points`, read in any order; those already ascending are not moved.
    #[must_use]
    pub fn new(mut points: Vec<Point>) -> Self {
        points.sort_by_key(|point| point.id);
        Self {
            points,
            null_columns: OnceLock::new(),
        }
    }

    /// The points, by ascending id.
    #[must_use]
    pub fn points(&self) -> &[Point] {
        &self.points
    }

    /// Every column a point has, and `id`, each `null`, in name order: what a
    /// LEFT or FULL row without a match carries. Listed on the first use.
    #[must_use]
    pub fn null_columns(&self) -> &Map<String, Value> {
        self.null_columns.get_or_init(|| null_fields(&self.points))
    }
}

/// `(joined side, base side)` of an `ON` equality.
fn orient<'c>(condition: &'c JoinCondition, join: &JoinClause) -> (&'c ColumnRef, &'c ColumnRef) {
    let named = |name: &str| {
        (
            condition.left.table.as_deref() == Some(name),
            condition.right.table.as_deref() == Some(name),
        )
    };
    let by_alias = join.alias.as_deref().map(named);
    for names in by_alias.into_iter().chain([named(&join.table)]) {
        match names {
            (true, false) => return (&condition.left, &condition.right),
            (false, true) => return (&condition.right, &condition.left),
            _ => {}
        }
    }
    (&condition.right, &condition.left)
}

/// `rows` joined with the joined collection's points by `keys`, as `join`'s
/// type keeps them, at most `row_budget` rows. `side` holds at least the
/// points that match a row, and every point for a RIGHT or FULL join;
/// `null_columns` gives the whole collection's
/// ([`JoinSide::null_columns`]), asked for only when a row kept without a
/// match needs them. `prior_aliases` names the sides `rows` already carry: a
/// RIGHT or FULL row without a base match carries each with a `null` id, so
/// `WHERE o.id IS NULL` finds it.
#[must_use]
pub fn hash_join<'s>(
    rows: Vec<SearchResult>,
    side: &JoinSide,
    null_columns: &dyn Fn() -> &'s Map<String, Value>,
    join: &JoinClause,
    keys: &JoinKeys,
    prior_aliases: &[&str],
    row_budget: usize,
) -> Vec<SearchResult> {
    let index = SideIndex::new(&side.points, &keys.side);
    let alias = side_alias(join.alias.as_deref(), &join.table);
    let mut join_out = JoinOutput::new(&side.points, alias, prior_aliases);
    let keeps_unmatched_rows = matches!(join.join_type, JoinType::Left | JoinType::Full);
    for row in rows {
        if join_out.rows.len() >= row_budget {
            return join_out.rows;
        }
        let first = keys.base_value(&row).and_then(|value| index.first(&value));
        match first {
            Some(first) => join_out.emit_matches(row, first, &index, row_budget),
            None if keeps_unmatched_rows => join_out.emit_unmatched_row(row, null_columns()),
            None => {}
        }
    }
    if matches!(join.join_type, JoinType::Right | JoinType::Full) {
        join_out.emit_unmatched_points(row_budget);
    }
    join_out.rows
}

/// The rows a join emits, and which joined points matched.
struct JoinOutput<'a> {
    side: &'a [Point],
    alias: &'a str,
    /// The sides the rows already carry.
    prior_aliases: &'a [&'a str],
    matched: Vec<bool>,
    rows: Vec<SearchResult>,
}

impl<'a> JoinOutput<'a> {
    fn new(side: &'a [Point], alias: &'a str, prior_aliases: &'a [&'a str]) -> Self {
        Self {
            side,
            alias,
            prior_aliases,
            matched: vec![false; side.len()],
            rows: Vec::new(),
        }
    }

    /// One row per match of `row`, from the `first`, the last taking `row`
    /// itself. There is room for one at least.
    fn emit_matches(
        &mut self,
        row: SearchResult,
        first: usize,
        index: &SideIndex<'_>,
        row_budget: usize,
    ) {
        let mut at = first;
        while let Some(next) = index.next[at].filter(|_| self.rows.len() + 1 < row_budget) {
            self.emit_match(row.clone(), at);
            at = next;
        }
        self.emit_match(row, at);
    }

    fn emit_match(&mut self, mut row: SearchResult, at: usize) {
        let point = &self.side[at];
        self.matched[at] = true;
        row.point.payload = Some(merge_side(
            row.point.payload.take(),
            self.alias,
            self.prior_aliases,
            fields(point),
            Some(point.id),
        ));
        self.rows.push(row);
    }

    /// A LEFT or FULL row without a match: every column of the joined
    /// collection, its `id` included, is `null`.
    fn emit_unmatched_row(&mut self, mut row: SearchResult, nulls: &Map<String, Value>) {
        row.point.payload = Some(merge_side(
            row.point.payload.take(),
            self.alias,
            self.prior_aliases,
            nulls,
            None,
        ));
        self.rows.push(row);
    }

    /// RIGHT or FULL: each point no row matched, as a row of its own with
    /// score `0` whose prior sides carry a `null` id.
    fn emit_unmatched_points(&mut self, row_budget: usize) {
        let absent: Map<String, Value> = self
            .prior_aliases
            .iter()
            .map(|alias| ((*alias).to_string(), serde_json::json!({ "id": null })))
            .collect();
        for (point, _) in self.side.iter().zip(&self.matched).filter(|(_, m)| !**m) {
            if self.rows.len() >= row_budget {
                return;
            }
            let payload = merge_side(
                Some(Value::Object(absent.clone())),
                self.alias,
                self.prior_aliases,
                fields(point),
                Some(point.id),
            );
            self.rows.push(SearchResult::new(
                Point::metadata_only(point.id, payload),
                0.0,
            ));
        }
    }
}

/// The joined points by join key, as positions in the side.
struct SideIndex<'a> {
    /// The first point of each key.
    first: FxHashMap<JoinKey<'a>, usize>,
    /// For each point, the next one of its key.
    next: Vec<Option<usize>>,
}

impl<'a> SideIndex<'a> {
    /// Read from the last point, so that each key's chain is in side order.
    fn new(side: &'a [Point], column: &str) -> Self {
        let mut first = FxHashMap::with_capacity_and_hasher(side.len(), FxBuildHasher);
        let mut next = vec![None; side.len()];
        for (at, point) in side.iter().enumerate().rev() {
            if let Some(key) = JoinKey::of_point(point, column) {
                next[at] = first.insert(key, at);
            }
        }
        Self { first, next }
    }

    /// The first point `value` matches.
    fn first(&self, value: &Value) -> Option<usize> {
        self.first.get(&JoinKey::of(value)?).copied()
    }
}

/// A join value as the index keys it: one key for the values a WHERE `=`
/// finds equal.
#[derive(PartialEq, Eq, Hash)]
enum JoinKey<'a> {
    Number(NumberKey),
    Text(&'a str),
    /// A boolean, an array or an object, spelled by [`canonical`].
    Spelled(String),
}

impl<'a> JoinKey<'a> {
    /// None for `NULL`, which matches nothing.
    fn of(value: &'a Value) -> Option<Self> {
        match value {
            Value::Null => None,
            Value::Number(number) => Some(Self::Number(NumberKey::of(number))),
            Value::String(text) => Some(Self::Text(text)),
            other => Some(Self::Spelled(canonical(other.clone()).to_string())),
        }
    }

    /// The key of `column` of a joined point; `id` is its point id.
    fn of_point(point: &'a Point, column: &str) -> Option<Self> {
        if column == "id" {
            return Some(Self::Number(NumberKey::of(&point.id.into())));
        }
        Self::of(payload_path(point.payload.as_ref()?, column)?)
    }
}

/// `value` spelled one way for every value WHERE `=` finds equal to it: every
/// number, at any depth, [`normalise`]d (one number for `1`, `1.0` and for
/// `0`, `-0.0`), as `values_equal` in `filter/matching.rs` compares nested
/// numbers by value; object keys in name order.
fn canonical(value: Value) -> Value {
    match value {
        Value::Number(_) => normalise(Cow::Owned(value)),
        Value::Array(items) => Value::Array(items.into_iter().map(canonical).collect()),
        Value::Object(map) => {
            let sorted: std::collections::BTreeMap<String, Value> =
                map.into_iter().map(|(k, v)| (k, canonical(v))).collect();
            Value::Object(sorted.into_iter().collect())
        }
        other => other,
    }
}

/// The columns of [`JoinSide::null_columns`].
fn null_fields(side: &[Point]) -> Map<String, Value> {
    let mut columns: std::collections::BTreeSet<&str> = std::collections::BTreeSet::from(["id"]);
    for point in side {
        columns.extend(fields(point).keys().map(String::as_str));
    }
    columns
        .into_iter()
        .map(|column| (column.to_string(), Value::Null))
        .collect()
}

/// A joined point's fields (none for a payload that is not an object).
fn fields(point: &Point) -> &Map<String, Value> {
    static EMPTY: std::sync::OnceLock<Map<String, Value>> = std::sync::OnceLock::new();
    point
        .payload
        .as_ref()
        .and_then(Value::as_object)
        .unwrap_or_else(|| EMPTY.get_or_init(Map::new))
}

#[cfg(test)]
#[path = "hash_join_tests.rs"]
mod tests;
