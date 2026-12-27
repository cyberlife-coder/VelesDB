//! Compound queries — `UNION`, `UNION ALL`, `INTERSECT`, `EXCEPT` — as every
//! engine runs them: core's `Collection` and `Database` executors and the WASM
//! executor.
//!
//! - **Operands.** `a OP b OP c` applies the operators left to right. An
//!   operand other than the last keeps its own `ORDER BY` / `LIMIT` /
//!   `OFFSET`; without a `LIMIT` it reads every row up to the ceiling.
//! - **Window.** As in SQL, the `ORDER BY` / `LIMIT` / `OFFSET` written after
//!   the last operand window the combined rows; the last operand itself runs
//!   unwindowed. A compound has no implicit `LIMIT` (the exception
//!   [`super::DEFAULT_SELECT_LIMIT`] documents): without one, every combined
//!   row up to the engine's ceiling.
//! - **Columns.** Positional, named by the first operand: a later operand's
//!   listed column `i` lands under the first operand's column `i`, so the
//!   first operand's projection and the window's `ORDER BY` read it.
//! - **Identity.** Set operators compare listed outputs by position, including
//!   windows. A wildcard includes the point id and payload. Explicit outputs
//!   alongside it replace payload members of the same name. `UNION`, `INTERSECT` and
//!   `EXCEPT` return distinct rows; `UNION ALL` keeps every row. A row met
//!   twice keeps its first position and the better of its scores, with that
//!   score's breakdown (`vector_score`, ...).
//! - **`LET`.** A binding reads the rows the ORDER BY beside it reads: an
//!   operand's for its own, the combined ones for the window's and in the
//!   projection. The rows a set operator compares hold none.
//! - **Ceiling.** Every operand and the window are held to the engine's
//!   ceiling. Validation has refused a `LIMIT` written above it (`V024`).
//! - **Order.** The window's `ORDER BY` when there is one; otherwise the rows
//!   rank by score in the metric's direction (most similar first, closest
//!   first under a distance), ties keeping the order they were met in.

use std::cmp::Ordering;
use std::collections::HashMap;

use crate::distance::rank_scores;
use crate::point::SearchResult;

use super::compound_projection::{
    exchange_member, preserve_operand_positions, CompoundProjection, VectorSortSlots,
};
use super::distinct_evaluator::{compute_distinct_key, key_columns, projected_values_key};
use super::json_path::ProjectedField;
use super::window_evaluator::WindowInputs;
use super::{Query, SelectColumns, SelectOrderBy, SelectStatement, SetOperator, WindowFunctions};

/// A surviving row keeps its own operand's positional schema until ordering.
type KeyedRow = (String, SearchResult, usize);

/// A physical SELECT column or one side of a window rank retained across a set.
#[derive(Clone, Copy)]
enum OperandField<'a> {
    Column(ProjectedField<'a>),
    Rank(&'a str),
    RankInput(&'a str),
    RankPath(&'a str, &'a str, ProjectedField<'a>),
    Vector(&'a str, Option<ProjectedField<'a>>),
}

impl<'a> OperandField<'a> {
    fn storage(self) -> ProjectedField<'a> {
        match self {
            Self::Column(field) | Self::RankPath(_, _, field) => field,
            Self::Vector(name, _) | Self::Rank(name) | Self::RankInput(name) => {
                ProjectedField::Published(name)
            }
        }
    }

    fn already_visible(self, target: ProjectedField<'_>, retained: &[String]) -> bool {
        matches!(self, Self::Rank(name) if target.name() == name && !retained.iter().any(|saved| saved == name))
    }

    fn unchanged(self, target: ProjectedField<'_>, row: &SearchResult) -> bool {
        let Self::Column(ProjectedField::Source(name)) = self else {
            return false;
        };
        target == ProjectedField::Published(name)
            && name != "id"
            && !name.contains('.')
            && row
                .point
                .payload
                .as_ref()
                .is_some_and(|p| p.get(name).is_some())
    }

    fn vector(self, name: &'a str) -> Self {
        match self {
            Self::RankInput(_) => self,
            Self::RankPath(_, _, field) => Self::Vector(name, Some(field)),
            _ => Self::Vector(name, None),
        }
    }

    fn read(self, row: &SearchResult) -> std::borrow::Cow<'_, serde_json::Value> {
        let (name, index) = match self {
            Self::Column(field) => return field.read(row),
            Self::Vector(name, retained) => return Self::read_vector(row, name, retained),
            Self::RankPath(root, tail, field) => {
                if let Some(serde_json::Value::Array(pair)) =
                    row.point.payload.as_ref().and_then(|p| p.get(root))
                {
                    let val = pair
                        .get(1)
                        .and_then(|v| super::json_path::payload_path(v, tail));
                    return std::borrow::Cow::Borrowed(val.unwrap_or(&serde_json::Value::Null));
                }
                return field.read(row);
            }
            Self::Rank(name) => (name, 0),
            Self::RankInput(name) => (name, 1),
        };
        let value = row.point.payload.as_ref().and_then(|p| p.get(name));
        let value = value.and_then(|v| match v {
            serde_json::Value::Array(pair) => pair.get(index),
            scalar => Some(scalar),
        });
        std::borrow::Cow::Borrowed(value.unwrap_or(&serde_json::Value::Null))
    }
    fn read_vector<'r>(
        row: &'r SearchResult,
        name: &'a str,
        retained: Option<ProjectedField<'a>>,
    ) -> std::borrow::Cow<'r, serde_json::Value> {
        let payload = row.point.payload.as_ref();
        if let Some(value) = payload.and_then(|p| p.get(name)) {
            return std::borrow::Cow::Borrowed(value);
        }
        if let (Some((root, tail)), Some(field)) = (name.split_once('.'), retained) {
            return Self::RankPath(root, tail, field).read(row);
        }
        let value = payload.and_then(|p| super::json_path::payload_path(p, name));
        std::borrow::Cow::Borrowed(value.unwrap_or(&serde_json::Value::Null))
    }
}

/// The window the last operand's clauses put on the combined rows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CompoundWindow<'q> {
    /// `ORDER BY` of the combined rows, if any.
    pub order_by: Option<&'q [SelectOrderBy]>,
    /// Rows skipped before the `LIMIT`.
    pub offset: u64,
    /// Rows returned at most; `None` when the query writes no `LIMIT`.
    pub limit: Option<u64>,
}

/// The window of `query`'s compound: the clauses after its last operand.
#[must_use]
pub fn compound_window(query: &Query) -> CompoundWindow<'_> {
    let last = last_operand(query);
    CompoundWindow {
        order_by: last.order_by.as_deref(),
        offset: last.offset.unwrap_or(0),
        limit: last.limit,
    }
}

/// The operands of `query`'s compound, each a standalone query an engine runs
/// as it runs any SELECT: the last without its window (it belongs to the
/// compound), every operand with the `LIMIT` it runs with — the one it
/// writes, else every row of its page down to row `ceiling`, the one the
/// validator checks it against — and each with the statement's `LET`
/// bindings, which only its own `ORDER BY` reads.
#[must_use]
pub fn operand_queries(query: &Query, ceiling: u64) -> Vec<Query> {
    let mut first = query.clone();
    first.compound = None;
    let rest = query
        .compound
        .iter()
        .flat_map(|c| c.operations.iter())
        .map(|(_, select)| Query {
            let_bindings: query.let_bindings.clone(),
            ..Query::new_select(select.clone())
        });
    let mut operands: Vec<Query> = std::iter::once(first).chain(rest).collect();
    if let Some(last) = operands.last_mut().filter(|_| query.compound.is_some()) {
        last.select.order_by = None;
        last.select.offset = None;
        last.select.limit = None;
    }
    for operand in &mut operands {
        operand.select.limit = Some(operand.select.operand_limit(ceiling));
    }
    operands
}

/// Builds an equality key for one operand row. Listed columns and evaluated
/// windows contribute their values in projection order. A wildcard keys the
/// point ID and the supplied payload, including members covered by explicit
/// aliases. Selected similarity scores also contribute to the key.
///
/// When a window shadows a listed source retained for similarity ordering,
/// the operand key includes both the retained source and the rank. The
/// compound compares the selected rank where that source is used only to sort.
///
/// [`execute_compound`] aligns operands by position and compares the outputs
/// published over a qualified wildcard. For `t.*, a AS label`, the operand key
/// includes the stored `label`. The compound publishes `a` under that name.
///
/// ```
/// use velesdb_core::{Error, Point, SearchResult};
/// use velesdb_core::velesql::{execute_compound, row_key, Parser};
///
/// # fn main() -> velesdb_core::Result<()> {
/// let query = Parser::parse(
///     "SELECT t.*, a AS label FROM lhs AS t UNION SELECT t.*, a AS label FROM rhs AS t",
/// )?;
/// let row = |label: &str| {
///     let payload = serde_json::json!({"a": 11, "label": label});
///     SearchResult::new(Point::new(7, vec![], Some(payload)), 1.0)
/// };
/// let columns = &query.select.columns;
/// assert_ne!(row_key(&row("lhs"), columns), row_key(&row("rhs"), columns));
/// let rows = execute_compound::<Error>(&query, true, 2,
///     |operand| Ok(vec![row(&operand.select.from)]), |_, _| Ok(()))?;
/// assert_eq!(rows.len(), 1);
/// # Ok(()) }
/// ```
#[must_use]
pub fn row_key(result: &SearchResult, columns: &SelectColumns) -> String {
    operand_key(result, columns, listed_fields(columns, false))
}

fn operand_key<'a>(
    result: &SearchResult,
    columns: &SelectColumns,
    fields: impl Iterator<Item = OperandField<'a>>,
) -> String {
    let (listed, include_score) = key_columns(columns);
    let lists_windows = columns.mixed_projection().is_some_and(|mixed| {
        !mixed.window_functions.is_empty() && mixed.qualified_wildcards.is_empty()
    });
    if !listed.is_empty() || lists_windows {
        return projected_values_key(
            result,
            &mut fields.map(|field| field.read(result)),
            include_score,
        );
    }
    let values = compute_distinct_key(result, &[], include_score);
    if matches!(columns, SelectColumns::SimilarityScore(_)) {
        values
    } else {
        // `*` projects the id beside the payload: two points are one row
        // only when both agree.
        format!("{}\x1F{values}", result.point.id)
    }
}

/// Runs `query`'s compound: each operand through `run_operand`, combined and
/// windowed as the module docs set out. `order_by` sorts the combined rows by
/// the window's `ORDER BY`; `higher_is_better` is the first operand's metric
/// direction, which ranks them without one.
///
/// Applications using `Database::execute_query` or `Collection::execute_query`
/// pass the whole compound. A custom executor returns the supplied operand's
/// rows and leaves set comparison to this function. The operand's
/// column aliases may have been adjusted for positional alignment. When evaluating
/// its windows, call [`super::compound_rank_inputs`] with the original compound
/// and the supplied columns. The [window callback example](super::window_evaluator::evaluate_projection_windows)
/// shows how to keep a sort input before a window publishes its rank over it.
/// The `order_by` callback sorts by the expressions it receives, whose field
/// names may also have been adjusted for positional alignment.
///
/// # Errors
///
/// The first error an operand or the ordering returns.
pub fn execute_compound<E>(
    query: &Query,
    higher_is_better: bool,
    ceiling: u64,
    mut run_operand: impl FnMut(&Query) -> Result<Vec<SearchResult>, E>,
    order_by: impl FnOnce(&mut [SearchResult], &[SelectOrderBy]) -> Result<(), E>,
) -> Result<Vec<SearchResult>, E> {
    let mut operands = operand_queries(query, ceiling);
    let vector_order = super::compound_projection::orders_named_vector(query);
    for operand in &mut operands {
        preserve_operand_positions(&mut operand.select.columns, vector_order);
    }
    let projection_query = grouped::projection_query(query);
    let query = projection_query.as_ref();
    let combined = combine_operands(query, &mut operands, higher_is_better, &mut run_operand)?;
    let window = compound_window(query);
    let PreparedCompound {
        mut rows,
        order,
        slots,
    } = prepare_compound_rows(query, &operands, combined);
    match window.order_by {
        Some(original) => order_by(&mut rows, order.as_deref().unwrap_or(original))?,
        None => rank_by_score(&mut rows, higher_is_better),
    }
    Ok(window_page(rows, slots.as_ref(), window, ceiling))
}

struct PreparedCompound {
    rows: Vec<SearchResult>,
    order: Option<Vec<SelectOrderBy>>,
    slots: Option<VectorSortSlots>,
}

#[inline(never)]
fn prepare_compound_rows(
    query: &Query,
    operands: &[Query],
    combined: Vec<KeyedRow>,
) -> PreparedCompound {
    let order = compound_window(query).order_by;
    let mut layout = CompoundProjection::for_query(query);
    let slots = layout.as_ref().and_then(|layout| {
        layout.vector_sort_slots(
            order?,
            listed_fields(&query.select.columns, query.select.is_vector_group_by())
                .map(OperandField::storage),
            combined.iter().map(|(_, row, _)| row),
            layout.wildcard_replacements(query),
        )
    });
    if let (Some(layout), Some(slots)) = (&mut layout, &slots) {
        layout.redirect_slots(slots);
    }
    let rows = aligned_rows(combined, operands, query, layout.as_ref(), slots.as_ref());
    let order = order.map(|order| match &layout {
        Some(layout) => layout.order(order),
        None => super::statement_names::order_by_sources(&query.select, order),
    });
    PreparedCompound { rows, order, slots }
}

fn window_page(
    rows: Vec<SearchResult>,
    slots: Option<&VectorSortSlots>,
    window: CompoundWindow<'_>,
    ceiling: u64,
) -> Vec<SearchResult> {
    let offset = usize::try_from(window.offset).unwrap_or(usize::MAX);
    let limit = usize::try_from(window.limit.unwrap_or(ceiling).min(ceiling)).unwrap_or(usize::MAX);
    let mut page: Vec<_> = rows.into_iter().skip(offset).take(limit).collect();
    if let Some(slots) = slots {
        slots.publish(&mut page);
    }
    page
}

fn aligned_rows(
    combined: Vec<KeyedRow>,
    operands: &[Query],
    query: &Query,
    layout: Option<&CompoundProjection<'_>>,
    slots: Option<&VectorSortSlots>,
) -> Vec<SearchResult> {
    let renames: Vec<_> = operands
        .iter()
        .map(|operand| {
            let ranks = super::compound_rank_inputs(query, &operand.select.columns);
            (
                column_renames(&operand.select, query, layout, &ranks),
                ranks,
                slots.map_or_else(Vec::new, |s| {
                    s.replaced_members(select_fields(&operand.select.columns).0)
                }),
            )
        })
        .collect();
    combined
        .into_iter()
        .map(|(_, mut row, operand)| {
            let (columns, ranks, originals) = &renames[operand];
            align_columns(&mut row, columns, ranks, originals);
            row
        })
        .collect()
}

fn combine_operands<E>(
    query: &Query,
    operands: &mut [Query],
    higher_is_better: bool,
    run: &mut dyn FnMut(&Query) -> Result<Vec<SearchResult>, E>,
) -> Result<Vec<KeyedRow>, E> {
    let mut read_operand = |operand: &mut Query, index| {
        let rows = run(operand)?;
        grouped::publish_aggregate_positions(&mut operand.select);
        Ok(keyed(rows, &operand.select, index, query))
    };
    let mut combined = read_operand(&mut operands[0], 0)?;
    let operators = query.compound.iter().flat_map(|c| c.operations.iter());
    for ((operator, _), (index, operand)) in operators.zip(operands.iter_mut().enumerate().skip(1))
    {
        let right = read_operand(operand, index)?;
        combined = combine(combined, right, *operator, higher_is_better);
    }
    Ok(combined)
}

/// Combines two keyed row sets under `operator`.
fn combine(
    left: Vec<KeyedRow>,
    right: Vec<KeyedRow>,
    operator: SetOperator,
    higher_is_better: bool,
) -> Vec<KeyedRow> {
    match operator {
        SetOperator::UnionAll => left.into_iter().chain(right).collect(),
        SetOperator::Intersect => {
            let right = best_rows(&right, higher_is_better);
            let kept = left
                .into_iter()
                .filter_map(|(key, mut row, operand)| {
                    adopt_if_better(&mut row, right.get(key.as_str())?, higher_is_better);
                    Some((key, row, operand))
                })
                .collect();
            distinct(kept, higher_is_better)
        }
        SetOperator::Except => {
            let right = best_rows(&right, higher_is_better);
            let kept = left
                .into_iter()
                .filter(|(key, _, _)| !right.contains_key(key.as_str()))
                .collect();
            distinct(kept, higher_is_better)
        }
        // `Union`, and any operator added later, take set semantics.
        _ => distinct(left.into_iter().chain(right).collect(), higher_is_better),
    }
}

/// Each key once, at its first position, with the best of its scores.
fn distinct(rows: Vec<KeyedRow>, higher_is_better: bool) -> Vec<KeyedRow> {
    let mut position: HashMap<String, usize> = HashMap::with_capacity(rows.len());
    let mut out: Vec<KeyedRow> = Vec::with_capacity(rows.len());
    for (key, row, operand) in rows {
        if let Some(&at) = position.get(&key) {
            adopt_if_better(&mut out[at].1, &row, higher_is_better);
        } else {
            position.insert(key.clone(), out.len());
            out.push((key, row, operand));
        }
    }
    out
}

/// Each key's best-scored row among `rows`.
fn best_rows(rows: &[KeyedRow], higher_is_better: bool) -> HashMap<&str, &SearchResult> {
    let mut best: HashMap<&str, &SearchResult> = HashMap::with_capacity(rows.len());
    for (key, row, _) in rows {
        best.entry(key.as_str())
            .and_modify(|kept| {
                if is_better(row.score, kept.score, higher_is_better) {
                    *kept = row;
                }
            })
            .or_insert(row);
    }
    best
}

/// `kept` takes `other`'s score, and its breakdown, when it is better: the
/// row keeps its own position and projected values.
fn adopt_if_better(kept: &mut SearchResult, other: &SearchResult, higher_is_better: bool) {
    if is_better(other.score, kept.score, higher_is_better) {
        kept.score = other.score;
        kept.component_scores.clone_from(&other.component_scores);
    }
}

/// Whether score `a` beats `b` in the metric's direction.
fn is_better(a: f32, b: f32, higher_is_better: bool) -> bool {
    rank_scores(a, b, higher_is_better) == Ordering::Less
}

/// Stable sort, best score first in the metric's direction, NaN last.
fn rank_by_score(rows: &mut [SearchResult], higher_is_better: bool) {
    rows.sort_by(|a, b| rank_scores(a.score, b.score, higher_is_better));
}

/// Writes each row's listed column `i` under the first operand's column `i`
/// (a compound's columns are positional). Rows of a `*` operand, or under a
/// first operand's `id`, which reads the point id, are left as they are.
fn column_renames<'a>(
    select: &'a SelectStatement,
    query: &'a Query,
    layout: Option<&CompoundProjection<'a>>,
    ranks: &[String],
) -> Vec<(OperandField<'a>, ProjectedField<'a>)> {
    let first = &query.select.columns;
    if super::compound_projection::qualified_wildcard(first) {
        let mut fields = wildcard_bindings(select, query, layout);
        if let Some(layout) = layout {
            add_positional_vectors(&mut fields, layout, select);
        }
        return fields;
    }
    // An identity assignment still restores a window output if an earlier
    // position writes the same name. Read its value before any assignment.
    let mut changed = rustc_hash::FxHashSet::default();
    let mut renames: Vec<_> = projected_fields(select)
        .zip(listed_fields(first, query.select.is_vector_group_by()).enumerate().map(|(i, field)| {
            layout.map_or(Some(field.storage()), |l| l.destination(i, field.storage()))
        }))
        .filter_map(|(own, first)| first.map(|first| (own, first)))
        .filter(|(own, first)| {
            if *first == ProjectedField::Source("id") {
                return false;
            }
            if own.storage() == *first {
                return changed.contains(first)
                    || matches!(own, OperandField::Rank(name) if ranks.iter().any(|saved| saved == name));
            }
            changed.insert(*first);
            true
        })
        .collect();
    if let Some(layout) = layout {
        add_positional_vectors(&mut renames, layout, select);
    }
    renames
}

fn add_positional_vectors<'a>(
    renames: &mut Vec<(OperandField<'a>, ProjectedField<'a>)>,
    layout: &CompoundProjection<'a>,
    select: &'a SelectStatement,
) {
    let (cols, _) = select_fields(&select.columns);
    for &(name, i) in layout.positional_vectors() {
        if let Some(col) = cols.get(i).filter(|col| col.name != name) {
            if let Some(source) = listed_fields(&select.columns, select.is_vector_group_by()).nth(i)
            {
                renames.push((source.vector(&col.name), ProjectedField::Published(name)));
            }
        }
    }
}

fn align_columns(
    row: &mut SearchResult,
    renames: &[(OperandField<'_>, ProjectedField<'_>)],
    ranks: &[String],
    originals: &[(&str, &str)],
) {
    if renames.is_empty() && ranks.is_empty() {
        return;
    }
    let values: Vec<_> = renames
        .iter()
        .filter(|(own, first)| !own.unchanged(*first, row))
        .map(|(own, first)| (*first, own.read(row).into_owned()))
        .collect();
    let payload = row.point.payload.get_or_insert(serde_json::Value::Null);
    if !payload.is_object() {
        *payload = serde_json::Value::Object(serde_json::Map::new());
    }
    restore_rank_inputs(payload, ranks);
    for &(source, temporary) in originals {
        let input = payload.get_mut(source).map(serde_json::Value::take);
        exchange_member(
            payload,
            temporary,
            Some(serde_json::Value::Array(input.into_iter().collect())),
        );
    }
    for (first, value) in values {
        first.write(payload, value);
    }
}

fn restore_rank_inputs(payload: &mut serde_json::Value, ranks: &[String]) {
    for name in ranks {
        if let Some(serde_json::Value::Array(pair)) = payload.get_mut(name) {
            let original = pair.get_mut(1).map(std::mem::take);
            exchange_member(payload, name, original);
        }
    }
}

/// Named columns followed by the window outputs, in projection order.
pub(super) fn select_fields(columns: &SelectColumns) -> (&[super::Column], WindowFunctions<'_>) {
    if let Some(mixed) = columns.mixed_projection() {
        return (mixed.columns, mixed.window_functions);
    }
    let columns = match columns {
        SelectColumns::Columns(columns) => columns.as_slice(),
        _ => &[],
    };
    (columns, WindowFunctions::Legacy(&[]))
}

/// A windowed SELECT publishes the rank under its name. A saved source at
/// that name is read separately by the positional similarity sort.
fn projected_fields(select: &SelectStatement) -> impl Iterator<Item = OperandField<'_>> {
    listed_fields(&select.columns, select.is_vector_group_by()).map(|field| match field {
        OperandField::RankInput(name) => OperandField::Rank(name),
        other => other,
    })
}

fn listed_fields(columns: &SelectColumns, grouped: bool) -> impl Iterator<Item = OperandField<'_>> {
    let (cols, windows) = select_fields(columns);
    let wildcard = super::compound_projection::qualified_wildcard(columns);
    let named = WindowInputs::projection_fields(cols, windows).map(move |(col, field)| {
        let field = grouped::operand_column(&col.name, field, grouped, wildcard);
        if let Some((root, tail)) = col.name.split_once('.') {
            if windows.iter().any(|wf| wf.output_name() == root) {
                return OperandField::RankPath(root, tail, field);
            }
        }
        if field.name() == col.name
            && col.name != "id"
            && !col.name.contains('.')
            && windows.iter().any(|wf| wf.output_name() == col.name)
        {
            OperandField::RankInput(&col.name)
        } else {
            OperandField::Column(field)
        }
    });
    let ranks = windows
        .iter()
        .map(|wf| OperandField::Rank(wf.output_name()));
    named.chain(ranks)
}

#[path = "compound_group.rs"]
mod grouped;
pub(super) use grouped::has_grouped_operand;

#[path = "compound_wildcard.rs"]
mod wildcard;
use wildcard::{keyed, wildcard_bindings};

/// The last operand of `query` (the query itself without a compound).
fn last_operand(query: &Query) -> &SelectStatement {
    query
        .compound
        .as_ref()
        .and_then(|c| c.operations.last())
        .map_or(&query.select, |(_, select)| select)
}

#[cfg(test)]
#[path = "set_operation_tests.rs"]
mod tests;
