//! Window function evaluation engine (Issue #386).
//!
//! Evaluates window functions (`ROW_NUMBER`, `RANK`, `DENSE_RANK`) over
//! a result set, partitioning and sorting as specified by the `OVER` clause.
//!
//! ## Pipeline position
//!
//! Window evaluation happens **after** DISTINCT and **before** ORDER BY/LIMIT.
//! This is an intentional deviation from SQL standard (which runs windows
//! before DISTINCT) tailored to the vector-search use case; see the design
//! note on `Collection::apply_select_postprocessing` (private, in
//! `collection::search::query::select_dispatch`) for the full rationale.
//!
//! ## Design: Global snapshot-first evaluation
//!
//! Rankings are computed from snapshots of ORDER BY values AND PARTITION BY
//! keys taken **up-front for every window function**, before any single
//! injection runs. This prevents three classes of corruption:
//!
//! 1. **Intra-function**: If the window alias matches an ORDER BY column
//!    (e.g., `RANK() OVER (ORDER BY score DESC) AS score`), injecting the
//!    rank mid-loop would overwrite the original sort value. Fixed by the
//!    per-function three-phase (snapshot → compute → inject) path.
//!
//! 2. **Inter-function on ORDER BY**: When multiple window functions are
//!    evaluated sequentially and an earlier function's alias collides with
//!    a later function's ORDER BY column (e.g.
//!    `ROW_NUMBER() ... AS score, RANK() OVER (ORDER BY score DESC) AS rnk`),
//!    the later function would read the injected ranks instead of the
//!    original payload. Fixed by snapshotting ORDER BY values for **every**
//!    window function before any injection.
//!
//! 3. **Inter-function on PARTITION BY**: Same contamination path but via
//!    a partition key rather than a sort key. Fixed by snapshotting partition
//!    keys alongside ORDER BY values, up-front.

use super::group_key::normalise;
use super::json_path::column_value;
use crate::velesql::{
    WindowFunction, WindowFunctionRef, WindowFunctionType, WindowFunctions, WindowOrderKey,
    WindowOrderRef,
};
use crate::SearchResult;
use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::BTreeMap;

#[path = "window_inputs.rs"]
mod inputs;
pub use inputs::WindowInputs;

#[path = "window_rows.rs"]
mod rows;
pub(crate) use rows::grouped_search_field;
use rows::{FieldReader, WindowRow};

/// Pre-computed per-row snapshot of the inputs a single window function
/// reads from the result set.
///
/// Captured in [`evaluate`] **before any window function injects values**
/// so sequential injection cannot contaminate later functions' inputs.
struct WindowSnapshot {
    /// One key per ORDER BY expression, in declaration order.
    order_by_values: Vec<WindowSortKey>,
    /// For each row, the pre-computed PARTITION BY key string.
    partition_keys: Vec<String>,
}

/// Scores retain their full numeric domain; payload fields follow JSON value order.
enum WindowSortKey {
    Score {
        scores: Vec<f32>,
        higher_first: bool,
    },
    Field {
        values: Vec<serde_json::Value>,
        descending: bool,
    },
}

impl WindowSortKey {
    fn capture<R: WindowRow>(
        rows: &[R],
        item: WindowOrderRef<'_>,
        score_higher_first: Option<bool>,
        field: FieldReader<R>,
    ) -> Option<Self> {
        match item.key {
            WindowOrderKey::Similarity => Some(Self::Score {
                higher_first: item.descending == score_higher_first?,
                scores: rows.iter().map(WindowRow::score).collect(),
            }),
            WindowOrderKey::Field(name) => Some(Self::Field {
                values: rows.iter().map(|row| field(row, name)).collect(),
                descending: item.descending,
            }),
        }
    }

    fn compare(&self, left: usize, right: usize) -> Ordering {
        match self {
            Self::Score {
                scores,
                higher_first,
            } => crate::distance::rank_scores(scores[left], scores[right], *higher_first),
            Self::Field { values, descending } => {
                let order = super::compare_json_values(Some(&values[left]), Some(&values[right]));
                if *descending {
                    order.reverse()
                } else {
                    order
                }
            }
        }
    }
}

impl WindowSnapshot {
    // Keep multi-key comparison out of the stable sorter's partition and merge loops;
    // inlining emits copies of the JSON and score ordering in each.
    #[inline(never)]
    fn compare(&self, left: usize, right: usize) -> Ordering {
        self.order_by_values
            .iter()
            .map(|key| key.compare(left, right))
            .find(|ordering| !ordering.is_eq())
            .unwrap_or(Ordering::Equal)
    }

    fn capture<R: WindowRow>(
        results: &[R],
        wf: WindowFunctionRef<'_>,
        score_higher_first: Option<bool>,
        field: FieldReader<R>,
    ) -> Self {
        let order_by_values = wf
            .order_by
            .iter()
            .filter_map(|item| WindowSortKey::capture(results, item, score_higher_first, field))
            .collect();
        let partition_keys = results
            .iter()
            .map(|r| partition_key(r, wf.partition_by, field))
            .collect();
        Self {
            order_by_values,
            partition_keys,
        }
    }
}

/// Evaluates window functions on a mutable result set.
///
/// Pre-snapshots every window function's ORDER BY values and PARTITION BY
/// keys **before** any injection, then computes rankings and injects
/// results one function at a time. This prevents both intra-function
/// corruption (alias collides with its own ORDER BY column) and
/// inter-function contamination (an earlier function's alias collides
/// with a later function's ORDER BY or PARTITION BY column).
///
/// Reads each row's score as a similarity, higher meaning more similar; a
/// distance metric's scores go through [`evaluate_projection_windows`].
///
/// Returns `Ok(())` unconditionally; the `Result` signature is kept for
/// pipeline consistency with the execution engine.
///
/// # Errors
///
/// Currently infallible — the signature keeps `Result` so future window
/// functions that can fail (e.g. numeric overflow in `ROW_NUMBER` past
/// `u64::MAX`, or a user-provided ORDER BY reference that cannot be
/// resolved) can propagate errors without rippling through every caller.
pub fn evaluate(
    results: &mut [SearchResult],
    window_functions: &[WindowFunction],
) -> crate::Result<()> {
    evaluate_compound_windows(results, window_functions, &mut WindowInputs::default(), &[])
}

/// Evaluates compound operand windows using higher-is-better similarity scores.
///
/// For a stream of distances, pass its score direction to
/// [`evaluate_projection_windows`].
///
/// # Errors
///
/// Propagates any error evaluating an operand's windows.
pub fn evaluate_compound_windows(
    results: &mut [SearchResult],
    window_functions: &[WindowFunction],
    inputs: &mut WindowInputs,
    rank_inputs: &[String],
) -> crate::Result<()> {
    evaluate_projection_windows(
        results,
        WindowFunctions::Legacy(window_functions),
        inputs,
        rank_inputs,
        true,
    )
}

/// Evaluates an operand's window functions after preserving the source fields
/// its compound will rank. The selected ranks remain scalar for local ordering.
///
/// A [`super::execute_compound`] callback captures inputs after operand DISTINCT.
/// If local ordering permutes rows, pass their original positions to
/// [`WindowInputs::ordered`]. After applying the local page, call
/// [`WindowInputs::publish`] with that page's offset.
///
/// Pass the direction of the scores carried by the rows. For example, use
/// `false` for raw Euclidean distances and `true` for BM25 relevance or RRF
/// scores. A descending window gives the best score rank one.
///
/// # Examples
///
/// Each operand supplies one row. Its rank shadows the root of the named
/// vector used to order the combined rows.
///
/// ```
/// use velesdb_core::{DistanceMetric, Error, Point, Result, SearchResult};
/// use velesdb_core::velesql::{
///     compound_rank_inputs, execute_compound, payload_vector, OrderByExpr, Parser,
///     window_evaluator::{evaluate_projection_windows, WindowInputs},
/// };
///
/// # fn main() -> Result<()> {
/// let query = Parser::parse(
///     "SELECT id, RANK() OVER (ORDER BY id) AS meta FROM a UNION ALL
///      SELECT id, RANK() OVER (ORDER BY id) AS meta FROM b
///      ORDER BY similarity(meta.v, [1, 0]) DESC",
/// )?;
/// let rows = execute_compound::<Error>(&query, true, 2, |operand| {
///     let (id, v) = if operand.select.from == "a" { (1, [0, 1]) } else { (9, [1, 0]) };
///     let payload = serde_json::json!({ "meta": { "v": v } });
///     let mut rows = vec![SearchResult::new(Point::new(id, vec![], Some(payload)), 0.0)];
///     let window_functions = operand.select.columns.window_functions();
///     if !window_functions.is_empty() {
///         let names = compound_rank_inputs(&query, &operand.select.columns);
///         let mut inputs = WindowInputs::capture(&operand.select, &rows);
///         evaluate_projection_windows(
///             &mut rows,
///             window_functions,
///             &mut inputs,
///             &names,
///             DistanceMetric::Cosine.higher_is_better(),
///         )?;
///         inputs.publish(&mut rows, &operand.select.columns, 0);
///     }
///     Ok(rows)
/// }, |rows, order| {
///     let OrderByExpr::Similarity(sim) = &order[0].expr else {
///         return Err(Error::Query("expected a vector order".into()));
///     };
///     let score = |row: &SearchResult| -> Result<f32> {
///         let payload = row.point.payload.as_ref().ok_or_else(|| Error::Query("missing payload".into()))?;
///         let vector = payload_vector(payload, &sim.field)?
///             .ok_or_else(|| Error::Query(format!("missing {}", sim.field)))?;
///         Ok(DistanceMetric::Cosine.calculate(&vector, &[1.0, 0.0]))
///     };
///     if score(&rows[0])? < score(&rows[1])? { rows.swap(0, 1); }
///     Ok(())
/// })?;
/// assert_eq!([rows[0].point.id, rows[1].point.id], [9, 1]);
/// for row in rows {
///     assert_eq!(row.point.payload.as_ref().and_then(|p| p["meta"].as_u64()), Some(1));
/// }
/// # Ok(()) }
/// ```
pub fn evaluate_projection_windows(
    results: &mut [SearchResult],
    window_functions: WindowFunctions<'_>,
    inputs: &mut WindowInputs,
    rank_inputs: &[String],
    higher_is_better: bool,
) -> crate::Result<()> {
    evaluate_search_rows(
        results,
        window_functions,
        inputs,
        rank_inputs,
        higher_is_better,
        column_value,
    );
    Ok(())
}

/// Evaluates the SELECT's windows over the rows surviving DISTINCT, before statement
/// ordering and pagination. Vector groups read already-published GROUP BY fields.
/// `higher_is_better` describes the primary score produced by this search.
pub fn evaluate_statement_windows(
    stmt: &super::SelectStatement,
    results: &mut [SearchResult],
    inputs: &mut WindowInputs,
    rank_inputs: &[String],
    higher_is_better: bool,
) {
    let field: FieldReader<SearchResult> = if stmt.is_vector_group_by() {
        rows::grouped_search_field
    } else {
        column_value
    };
    evaluate_search_rows(
        results,
        stmt.columns.window_functions(),
        inputs,
        rank_inputs,
        higher_is_better,
        field,
    );
}

fn evaluate_search_rows(
    results: &mut [SearchResult],
    windows: WindowFunctions<'_>,
    inputs: &mut WindowInputs,
    rank_inputs: &[String],
    higher_is_better: bool,
    field: FieldReader<SearchResult>,
) {
    apply_windows(results, windows, Some(higher_is_better), field, |rows| {
        inputs.take_rank_inputs(rank_inputs, rows);
    });
}

pub(super) fn evaluate_group_windows(
    groups: &mut [super::GroupOutput],
    windows: WindowFunctions<'_>,
    higher_is_better: bool,
    vector_group: bool,
) {
    let field: FieldReader<super::GroupOutput> = if vector_group {
        rows::vector_group_field
    } else {
        rows::group_field
    };
    // A SQL group has no search score. Its similarity key is equal for all
    // groups even when a WHERE predicate scored individual source rows.
    apply_windows(
        groups,
        windows,
        vector_group.then_some(higher_is_better),
        field,
        |_| {},
    );
}

fn apply_windows<R: WindowRow>(
    rows: &mut [R],
    windows: WindowFunctions<'_>,
    score_higher_first: Option<bool>,
    field: FieldReader<R>,
    before_writing: impl FnOnce(&mut [R]),
) {
    // All keys must still hold their source values when another window uses
    // a source field name as its output alias.
    let snapshots: Vec<_> = windows
        .iter()
        .map(|wf| WindowSnapshot::capture(rows, wf, score_higher_first, field))
        .collect();
    before_writing(rows);
    for (wf, snapshot) in windows.iter().zip(&snapshots) {
        apply_single_window(rows, wf, snapshot);
    }
}

/// Applies a single window function across all partitions, using a
/// pre-captured snapshot of its inputs.
///
/// Uses a three-phase approach to prevent payload corruption:
/// 1. **Snapshot** captured up-front by [`evaluate`] (read-only from here).
/// 2. **Compute** rankings from the snapshot.
/// 3. **Inject** ranking values into payloads (write-only).
fn apply_single_window<R: WindowRow>(
    results: &mut [R],
    wf: WindowFunctionRef<'_>,
    snapshot: &WindowSnapshot,
) {
    let alias = wf.output_name();

    // Warn when ORDER BY is empty — ranking is non-deterministic without it.
    if wf.order_by.is_empty() {
        tracing::warn!(
            function = alias,
            "Window function OVER clause has no ORDER BY; ranking order is non-deterministic"
        );
    }

    for (idx, value) in rank_partitions(snapshot, wf.function_type) {
        results[idx].set_rank(alias, value);
    }
}

/// Ranking depends only on the captured keys. Share the stable sort between
/// search rows and aggregate rows, preserving encounter order for equal keys.
fn rank_partitions(snapshot: &WindowSnapshot, function: WindowFunctionType) -> Vec<(usize, u64)> {
    let mut rankings = Vec::with_capacity(snapshot.partition_keys.len());
    for mut indices in build_partitions_from_snapshot(&snapshot.partition_keys).into_values() {
        indices.sort_by(|&a, &b| snapshot.compare(a, b));
        rankings.extend(compute_rankings(&indices, snapshot, function));
    }
    rankings
}

/// Groups row indices by their pre-computed `PARTITION BY` key.
///
/// Uses `BTreeMap` for deterministic partition ordering in tests.
/// An empty `PARTITION BY` clause maps every row to the same key (`""`),
/// producing a single partition that covers the whole result set.
fn build_partitions_from_snapshot(partition_keys: &[String]) -> BTreeMap<String, Vec<usize>> {
    let mut partitions: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, key) in partition_keys.iter().enumerate() {
        partitions.entry(key.clone()).or_default().push(i);
    }
    partitions
}

/// Computes a partition key from the result's payload fields.
///
/// Empty `columns` → single partition key (`""`).
/// Multiple columns are joined with `\x1F` (ASCII Unit Separator) to avoid
/// collisions when values contain common delimiters.
fn partition_key<R>(result: &R, columns: &[String], field: FieldReader<R>) -> String {
    if columns.is_empty() {
        return String::new();
    }
    columns
        .iter()
        .map(|col| normalise(Cow::Owned(field(result, col))).to_string())
        .collect::<Vec<_>>()
        .join("\x1F")
}

/// Computes ranking values from pre-snapshotted sort values.
///
/// Dispatches to a variant-specific helper so each helper only maintains
/// the state its ranking function actually uses (no dead `rank` / `dense_rank`
/// initialisation when the other variant is selected).
///
/// Returns a list of `(result_index, ranking_value)` pairs.
fn compute_rankings(
    sorted_indices: &[usize],
    snapshot: &WindowSnapshot,
    fn_type: WindowFunctionType,
) -> Vec<(usize, u64)> {
    match fn_type {
        WindowFunctionType::RowNumber => compute_row_numbers(sorted_indices),
        WindowFunctionType::Rank => compute_rank(sorted_indices, snapshot),
        WindowFunctionType::DenseRank => compute_dense_rank(sorted_indices, snapshot),
    }
}

/// `ROW_NUMBER()`: assign `1..=n` by sort position, ignoring ties.
fn compute_row_numbers(sorted_indices: &[usize]) -> Vec<(usize, u64)> {
    sorted_indices
        .iter()
        .enumerate()
        .map(|(position, &idx)| (idx, (position as u64) + 1))
        .collect()
}

/// `RANK()`: gaps after ties (1, 2, 2, 4).
///
/// When the current row's snapshot ties with the previous row's, the rank
/// is carried forward; otherwise it jumps to `position + 1`.
fn compute_rank(sorted_indices: &[usize], snapshot: &WindowSnapshot) -> Vec<(usize, u64)> {
    let mut rankings = Vec::with_capacity(sorted_indices.len());
    let mut rank: u64 = 1;
    for (position, &idx) in sorted_indices.iter().enumerate() {
        if is_new_group(position, sorted_indices, snapshot, idx) {
            rank = (position as u64) + 1;
        }
        rankings.push((idx, rank));
    }
    rankings
}

/// `DENSE_RANK()`: no gaps after ties (1, 2, 2, 3).
fn compute_dense_rank(sorted_indices: &[usize], snapshot: &WindowSnapshot) -> Vec<(usize, u64)> {
    let mut rankings = Vec::with_capacity(sorted_indices.len());
    let mut dense_rank: u64 = 1;
    for (position, &idx) in sorted_indices.iter().enumerate() {
        if is_new_group(position, sorted_indices, snapshot, idx) {
            dense_rank += 1;
        }
        rankings.push((idx, dense_rank));
    }
    rankings
}

/// Returns `true` if the row at `position` starts a new tie group, i.e.
/// its ORDER BY snapshot differs from the previous row's. The first row
/// (`position == 0`) is never "new" — it anchors the initial group.
fn is_new_group(
    position: usize,
    sorted_indices: &[usize],
    snapshot: &WindowSnapshot,
    idx: usize,
) -> bool {
    if position == 0 {
        return false;
    }
    let prev_idx = sorted_indices[position - 1];
    !snapshot.compare(idx, prev_idx).is_eq()
}
