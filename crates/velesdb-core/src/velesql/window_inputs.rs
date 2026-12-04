use crate::velesql::json_path::{column_value, ProjectedField};
use crate::velesql::{
    compare_json_values, row_field, Column, OrderByExpr, SelectColumns, SelectStatement,
    WindowFunction, WindowFunctions,
};
use crate::SearchResult;
use serde_json::Value;
use std::cmp::Ordering;

/// The source columns a query must still read after a window output takes
/// their qualifier's name. ORDER BY compares its input values; SELECT publishes its
/// explicitly named outputs after sorting, pagination and LET evaluation.
#[derive(Default)]
pub struct WindowInputs {
    ordering: Vec<(usize, Vec<Value>)>,
    projection: Vec<(usize, Vec<Value>)>,
    positions: Vec<usize>,
    vector_group: bool,
    rank_inputs: Vec<(String, Vec<Option<Value>>)>,
}

/// Captures are appended in the statement's column order.
fn captured_column(columns: &[(usize, Vec<Value>)], index: usize) -> Option<usize> {
    columns.binary_search_by_key(&index, |(at, _)| *at).ok()
}

impl WindowInputs {
    /// Capture the input paths a window output will overwrite.
    #[must_use]
    pub fn capture(stmt: &SelectStatement, rows: &[SearchResult]) -> Self {
        let Some(mixed) = stmt.columns.mixed_projection() else {
            return Self::default();
        };
        let columns = mixed.columns;
        let window_functions = mixed.window_functions;
        if window_functions.is_empty() {
            return Self::default();
        }
        let mut inputs = Self {
            vector_group: stmt.is_vector_group_by(),
            ..Self::default()
        };
        let read = inputs.field_reader();
        for (index, name) in stmt
            .order_by
            .iter()
            .flatten()
            .enumerate()
            .filter_map(|(i, item)| {
                let OrderByExpr::Field(name) = &item.expr else {
                    return None;
                };
                shadowed_path(window_functions, name).then_some((i, name))
            })
        {
            inputs.ordering.push((
                index,
                rows.iter().map(|row| scalar_key(row, name)).collect(),
            ));
        }
        for (index, col) in columns
            .iter()
            .enumerate()
            .filter(|(_, col)| shadowed_path(window_functions, &col.name))
        {
            inputs
                .projection
                .push((index, rows.iter().map(|row| read(row, &col.name)).collect()));
        }
        inputs
    }

    fn field_reader(&self) -> super::rows::FieldReader<SearchResult> {
        if self.vector_group {
            super::rows::grouped_search_field
        } else {
            column_value
        }
    }

    /// Move the values a compound still needs out of the input rows, after
    /// all window functions have taken their partition and ordering snapshots.
    pub(super) fn take_rank_inputs(&mut self, names: &[String], rows: &mut [SearchResult]) {
        for name in names {
            let values = rows
                .iter_mut()
                .map(|row| row.point.payload.as_mut()?.get_mut(name).map(Value::take))
                .collect();
            self.rank_inputs.push((name.clone(), values));
        }
    }

    fn carry_rank_inputs(&mut self, rows: &mut [SearchResult], offset: usize) {
        for (name, values) in &mut self.rank_inputs {
            for (i, row) in rows.iter_mut().enumerate() {
                let pos = offset.saturating_add(i);
                let at = self.positions.get(pos).copied().unwrap_or(pos);
                let Some(rank) = row
                    .point
                    .payload
                    .as_mut()
                    .and_then(|p| p.get_mut(name.as_str()))
                else {
                    continue;
                };
                let mut pair = vec![std::mem::take(rank)];
                pair.extend(values.get_mut(at).and_then(Option::take));
                *rank = Value::Array(pair);
            }
        }
    }

    /// Whether sorting needs the original positions to compare keys or to
    /// carry selected source columns through the permutation.
    #[must_use]
    pub fn needs_positions(&self) -> bool {
        !self.ordering.is_empty() || !self.projection.is_empty() || !self.rank_inputs.is_empty()
    }

    /// The ascending comparison of an input ORDER BY column, when captured.
    #[must_use]
    pub fn compare(&self, column: usize, left: usize, right: usize) -> Option<Ordering> {
        let (_, values) = &self.ordering[captured_column(&self.ordering, column)?];
        Some(compare_json_values(values.get(left), values.get(right)))
    }

    /// The original positions of the ordered output rows, before OFFSET.
    pub fn ordered(&mut self, positions: &[usize]) {
        if !self.projection.is_empty() || !self.rank_inputs.is_empty() {
            self.positions = positions.to_vec();
        }
    }

    /// Publish selected column names on the surviving rows. Read all named
    /// expressions for a row before writing any output alias over an input.
    #[inline(never)]
    pub fn publish(mut self, rows: &mut [SearchResult], columns: &SelectColumns, offset: usize) {
        if self.rank_inputs.is_empty()
            || !crate::velesql::compound_projection::qualified_wildcard(columns)
        {
            self.publish_columns(rows, columns, offset);
        }
        self.carry_rank_inputs(rows, offset);
    }

    fn publish_columns(
        &mut self,
        rows: &mut [SearchResult],
        columns: &SelectColumns,
        offset: usize,
    ) {
        if self.projection.is_empty() {
            return;
        }
        let Some(mixed) = columns.mixed_projection() else {
            return;
        };
        let columns = mixed.columns;
        let window_functions = mixed.window_functions;
        let read = self.field_reader();
        let outputs = columns
            .iter()
            .enumerate()
            .filter(|(_, col)| {
                !(names_window(window_functions, col.alias.as_deref().unwrap_or(&col.name))
                    || col.alias.is_none()
                        && col.name.split_once('.').is_some_and(|(root, _)| {
                            self.rank_inputs.iter().any(|(name, _)| name == root)
                        }))
            })
            .collect::<Vec<_>>();
        for (at, row) in rows.iter_mut().enumerate() {
            let at = offset.saturating_add(at);
            let index = self.positions.get(at).copied().unwrap_or(at);
            let values = outputs
                .iter()
                .map(|(index_col, col)| {
                    let key = col.alias.as_deref().unwrap_or(&col.name);
                    let value = captured_column(&self.projection, *index_col)
                        .and_then(|i| self.projection[i].1.get_mut(index))
                        .map_or_else(|| read(row, &col.name), std::mem::take);
                    (key.to_owned(), value)
                })
                .collect::<Vec<_>>();
            if let Some(payload) = row.point.payload.as_mut().and_then(Value::as_object_mut) {
                payload.extend(values);
            }
        }
    }

    /// Resolve a complete SELECT projection. When a window shadows an input
    /// qualifier, `publish` has materialized all explicit output names.
    pub fn selected_columns<'a>(
        row: &'a SearchResult,
        columns: &'a [Column],
        windows: &'a [WindowFunction],
    ) -> impl Iterator<Item = (&'a Column, Value)> {
        Self::selected_projection_columns(row, columns, WindowFunctions::Legacy(windows))
    }

    /// Resolve explicit output columns for either window representation.
    pub fn selected_projection_columns<'a>(
        row: &'a SearchResult,
        columns: &'a [Column],
        windows: WindowFunctions<'a>,
    ) -> impl Iterator<Item = (&'a Column, Value)> {
        Self::projection_fields(columns, windows)
            .map(move |(col, field)| (col, field.read(row).into_owned()))
    }

    pub(crate) fn selected_group_columns<'a>(
        row: &'a SearchResult,
        columns: &'a [Column],
        windows: WindowFunctions<'a>,
    ) -> impl Iterator<Item = (&'a Column, Value)> {
        Self::projection_fields(columns, windows).map(move |(col, field)| {
            let value = match field {
                ProjectedField::Source(name) => super::rows::grouped_search_field(row, name),
                ProjectedField::Group(_) | ProjectedField::Published(_) => {
                    field.read(row).into_owned()
                }
            };
            (col, value)
        })
    }

    pub(in crate::velesql) fn projection_fields<'a>(
        columns: &'a [Column],
        windows: WindowFunctions<'_>,
    ) -> impl Iterator<Item = (&'a Column, ProjectedField<'a>)> + 'a {
        let published =
            !windows.is_empty() && columns.iter().any(|col| shadowed_path(windows, &col.name));
        columns.iter().map(move |col| {
            let field = if published && col.name != "id" {
                ProjectedField::Published(col.alias.as_deref().unwrap_or(&col.name))
            } else {
                ProjectedField::Source(&col.name)
            };
            (col, field)
        })
    }
}

fn shadowed_path(windows: WindowFunctions<'_>, field: &str) -> bool {
    field
        .split_once('.')
        .is_some_and(|(side, _)| names_window(windows, side))
}

fn names_window(windows: WindowFunctions<'_>, name: &str) -> bool {
    windows.iter().any(|wf| wf.output_name() == name)
}

/// ORDER BY resolves a literal dotted key before traversing a nested path.
/// Arrays and objects compare solely by type, so their contents need no copy.
fn scalar_key(row: &SearchResult, field: &str) -> Value {
    match row.point.payload.as_ref().and_then(|p| row_field(p, field)) {
        Some(Value::Array(_)) => Value::Array(Vec::new()),
        Some(Value::Object(_)) => Value::Object(serde_json::Map::new()),
        value => value.cloned().unwrap_or(Value::Null),
    }
}
