//! The names of a statement, read once for all of it.
//!
//! What a column name means depends on the FROM alone, never on the clause
//! or the engine that reads it: [`resolve_names`] writes each name as the
//! rows carry it, before anything is checked, planned or run, and no reader
//! after it looks at an alias again. The rule (`VELESQL_SPEC`, Column names):
//!
//! - **On one table**, a name the FROM side's name qualifies is the row's
//!   own column: `d.cat` in `FROM docs d` is `cat`, in every clause.
//! - **In a JOIN**, a name one side qualifies is that side's column wherever
//!   it is read. A name no side qualifies is the FROM side's own in the
//!   WHERE, under every type of join, and the joined row's flat field in
//!   every clause after it.
//! - A qualifier that names no side is no qualifier: the name is the payload
//!   path it spells.
//!
//! The WHERE of an `UPDATE` or a `DELETE` is that of a SELECT of its table, so
//! it is read by the first rule.
//!
//! An output column keeps the name the statement gives it: a resolved column
//! or aggregate takes the name it was written with as its alias, and a
//! `GROUP BY` column, whose name is the key of the group's row, stays as
//! written ([`group_sources`] is what it reads).
//!
//! Every entry point resolves the statement it is given: `Database`'s run
//! and `EXPLAIN`, a collection's, the projection of a query's rows, the
//! validator, and the WASM executor.

use std::borrow::Cow;

use super::ast::{AggregateArg, AggregateFunction, WindowOrderKey, LEGACY_WINDOW_SCORE};
use super::condition_tree::map_leaf_columns;
use super::join_where::JoinSides;
use super::side_qualifier::{base_column, resolve_base_qualifiers};
use super::{
    base_side, Column, Condition, DmlStatement, OrderByExpr, Query, SelectColumns, SelectOrderBy,
    SelectStatement, PRIMARY_VECTOR_FIELD,
};

/// `query` with every name of its SELECT, of each operand of its compound,
/// and of the WHERE an `UPDATE` or a `DELETE` selects rows by, written as the
/// rows carry it (module docs). Any other statement comes back as it is, and
/// so does a scalar subquery: it is a statement of its own, resolved when it
/// runs.
///
/// Resolving is for the statement as it is written: a name it resolved is
/// the row's own, and is not to be read against an alias a second time.
#[must_use]
pub fn resolve_names(query: &Query) -> Cow<'_, Query> {
    if !query.is_select_query() {
        return resolve_written_rows(query);
    }
    let mut resolved = query.clone();
    let Some(compound) = &mut resolved.compound else {
        resolve_select(&mut resolved.select);
        return Cow::Owned(resolved);
    };
    // The ORDER BY after the last operand sorts the combined rows, which
    // carry the first operand's columns.
    let window = compound
        .operations
        .last_mut()
        .and_then(|(_, last)| last.order_by.take());
    resolve_select(&mut resolved.select);
    for (_, select) in &mut compound.operations {
        resolve_select(select);
    }
    if let Some((_, last)) = compound.operations.last_mut() {
        last.order_by = window;
        for item in last.order_by.iter_mut().flatten() {
            resolve_combined_order(item, &resolved.select);
        }
    }
    Cow::Owned(resolved)
}

/// Resolves `item` of the ORDER BY that sorts a compound's rows, which carry
/// the columns of `first`, its resolved first operand, as its own ORDER BY
/// would read them: a JOIN's by their sides, a table's at their root.
fn resolve_combined_order(item: &mut SelectOrderBy, first: &SelectStatement) {
    let base = base_side(first);
    if !first.joins.is_empty() {
        resolve_joined_order(item, base);
        return;
    }
    resolve_order(item, &own_of(base));
    if let OrderByExpr::Field(name) = &mut item.expr {
        *name = output_of(first, std::mem::take(name));
    }
}

/// `query`, no SELECT, with the WHERE its `UPDATE` or `DELETE` selects rows
/// by read on its table.
fn resolve_written_rows(query: &Query) -> Cow<'_, Query> {
    let mut dml = match &query.dml {
        Some(dml @ (DmlStatement::Update(_) | DmlStatement::Delete(_))) => dml.clone(),
        _ => return Cow::Borrowed(query),
    };
    match &mut dml {
        DmlStatement::Update(update) => {
            let condition = update.where_clause.take();
            update.where_clause = condition.map(|c| resolve_base_qualifiers(&c, &update.table));
        }
        DmlStatement::Delete(delete) => {
            delete.where_clause = resolve_base_qualifiers(&delete.where_clause, &delete.table);
        }
        _ => {}
    }
    let mut resolved = query.clone();
    resolved.dml = Some(dml);
    Cow::Owned(resolved)
}

/// A name without the qualifier `side`, `None` for one it does not qualify.
fn own_of(side: &str) -> impl Fn(&str) -> Option<String> + '_ {
    move |name| base_column(name, side).map(str::to_string)
}

/// Each listed column of `select` whose output is its own name as the
/// statement qualified it: the column a row holds, then that output. None of a
/// JOIN: its rows hold a qualified column under that name.
fn qualified_outputs(select: &SelectStatement) -> impl Iterator<Item = (&str, &str)> {
    let side = base_side(select);
    let (columns, _) = super::set_operation::select_fields(&select.columns);
    let columns = if select.joins.is_empty() {
        columns
    } else {
        &[]
    };
    columns.iter().filter_map(move |column| {
        let output = column.alias.as_ref().unwrap_or(&column.name);
        let source = base_column(output, side)?;
        let reads_it = column.name == source || column.name == *output;
        reads_it.then_some((source, output.as_str()))
    })
}

/// `name`, the row's own name of a column, as `select` outputs that column.
fn output_of(select: &SelectStatement, name: String) -> String {
    let mut outputs = qualified_outputs(select);
    let output = outputs.find(|(source, _)| *source == name);
    output.map_or(name, |(_, output)| output.to_string())
}

/// The `order_by` of a compound whose rows carry the columns of `first`, its
/// resolved first operand, at their root: a column the statement outputs
/// under its qualified name is read by its own.
pub(super) fn order_by_sources(
    first: &SelectStatement,
    order_by: &[SelectOrderBy],
) -> Vec<SelectOrderBy> {
    let source = |name: &str| {
        let mut outputs = qualified_outputs(first);
        let found = outputs.find(|(_, output)| *output == name);
        found.map(|(source, _)| source.to_string())
    };
    let mut order_by = order_by.to_vec();
    for item in &mut order_by {
        if let OrderByExpr::Field(name) = &mut item.expr {
            rename(name, &source);
        }
    }
    order_by
}

fn resolve_select(select: &mut SelectStatement) {
    if select.joins.is_empty() {
        resolve_table(select);
    } else {
        resolve_join(select);
    }
}

/// A JOIN's rows carry every side under its name, so a qualified name reads
/// as written. What does not is a bare name of the WHERE, the FROM side's
/// own, and the vector a joined row carries, its FROM point's.
fn resolve_join(select: &mut SelectStatement) {
    if let Some(condition) = select.where_clause.take() {
        let sides = JoinSides::of(select);
        let base = sides.name(JoinSides::BASE);
        let condition = map_leaf_columns(&condition, &|leaf, column| {
            // A text `MATCH` qualified by no side stays as written: it is
            // refused by that name (`JoinSides::side_of`).
            let refused = matches!(leaf, Condition::Match(_)) && column.contains('.');
            (!refused && !sides.qualify(column)).then(|| format!("{base}.{column}"))
        });
        select.where_clause = Some(condition);
    }
    let base = base_side(select).to_string();
    for item in select.order_by.iter_mut().flatten() {
        resolve_joined_order(item, &base);
    }
}

/// The one name of a JOIN's ORDER BY that does not read as written: the vector
/// of `base`, its FROM side, which a joined row carries as its own.
fn resolve_joined_order(item: &mut SelectOrderBy, base: &str) {
    if let OrderByExpr::Similarity(similarity) = &mut item.expr {
        if base_column(&similarity.field, base) == Some(PRIMARY_VECTOR_FIELD) {
            similarity.field = PRIMARY_VECTOR_FIELD.to_string();
        }
    }
}

/// A single table's rows carry their columns at their root.
fn resolve_table(select: &mut SelectStatement) {
    let side = base_side(select).to_string();
    let own = own_of(&side);
    if let Some(condition) = select.where_clause.take() {
        select.where_clause = Some(map_leaf_columns(&condition, &|_, column| own(column)));
    }
    for condition in select.having.iter_mut().flat_map(|h| &mut h.conditions) {
        resolve_argument(&mut condition.aggregate, &own);
    }
    if select.group_by.is_none() && !select.is_aggregation_query() {
        resolve_rows(select, &own);
    } else {
        resolve_groups(select, &side);
    }
}

/// The clauses that read a row's columns.
fn resolve_rows(select: &mut SelectStatement, own: &dyn Fn(&str) -> Option<String>) {
    rename_columns(&mut select.columns, own);
    map_window_names(&mut select.columns, own);
    for item in select.order_by.iter_mut().flatten() {
        resolve_order(item, own);
    }
}

/// The clauses that read a group's: its aggregates read rows, and every other
/// name is one of its fields, a `GROUP BY` column being the same field
/// however either clause qualifies it. A name that is none stays as written,
/// for its refusal to show.
fn resolve_groups(select: &mut SelectStatement, side: &str) {
    let groups = select.group_by.clone().unwrap_or_default().columns;
    let field = |name: &str| {
        let source = |name| base_column(name, side).unwrap_or(name);
        let group = groups.iter().find(|group| source(group) == source(name));
        group.filter(|group| *group != name).cloned()
    };
    rename_columns(&mut select.columns, &field);
    map_window_names(&mut select.columns, &field);
    let own = own_of(side);
    for aggregate in listed_aggregates(&mut select.columns) {
        let written = aggregate.result_key();
        if resolve_argument(aggregate, &own) {
            aggregate.alias = Some(written);
        }
    }
    let results: Vec<_> = listed_aggregates(&mut select.columns)
        .iter()
        .map(AggregateFunction::result_key)
        .collect();
    for item in select.order_by.iter_mut().flatten() {
        match &mut item.expr {
            OrderByExpr::Field(name) if results.contains(name) => {}
            OrderByExpr::Field(name) => rename(name, &field),
            _ => resolve_order(item, &own),
        }
    }
}

/// What each `GROUP BY` column of the resolved `select` reads in a row: the
/// column itself, without the FROM side's qualifier it may be written with.
pub(super) fn group_sources(select: &SelectStatement) -> Vec<&str> {
    let side = base_side(select);
    let columns = select.group_by.iter().flat_map(|g| &g.columns);
    let source = |name| match base_column(name, side) {
        Some(own) if select.joins.is_empty() => own,
        _ => name,
    };
    columns.map(|name| source(name.as_str())).collect()
}

fn rename(name: &mut String, map: &dyn Fn(&str) -> Option<String>) {
    if let Some(mapped) = map(name) {
        *name = mapped;
    }
}

/// Resolves the column `aggregate` reads; whether it was qualified.
fn resolve_argument(
    aggregate: &mut AggregateFunction,
    own: &dyn Fn(&str) -> Option<String>,
) -> bool {
    let AggregateArg::Column(column) = &mut aggregate.argument else {
        return false;
    };
    let resolved = own(column);
    let qualified = resolved.is_some();
    *column = resolved.unwrap_or_else(|| std::mem::take(column));
    qualified
}

fn resolve_order(item: &mut SelectOrderBy, own: &dyn Fn(&str) -> Option<String>) {
    match &mut item.expr {
        OrderByExpr::Field(name) => rename(name, own),
        OrderByExpr::Similarity(similarity) => rename(&mut similarity.field, own),
        OrderByExpr::Aggregate(aggregate) => {
            resolve_argument(aggregate, own);
        }
        _ => {}
    }
}

/// Each listed column `map` answers for reads what it answers, and is output
/// under the name it was written with.
fn rename_columns(columns: &mut SelectColumns, map: &dyn Fn(&str) -> Option<String>) {
    for column in listed_columns(columns) {
        if let Some(name) = map(&column.name) {
            let written = std::mem::replace(&mut column.name, name);
            column.alias.get_or_insert(written);
        }
    }
}

fn listed_columns(columns: &mut SelectColumns) -> &mut [Column] {
    match columns {
        SelectColumns::Columns(columns)
        | SelectColumns::Mixed { columns, .. }
        | SelectColumns::MixedWithTypedWindows { columns, .. } => columns,
        _ => &mut [],
    }
}

fn listed_aggregates(columns: &mut SelectColumns) -> &mut [AggregateFunction] {
    match columns {
        SelectColumns::Aggregations(aggregations)
        | SelectColumns::Mixed { aggregations, .. }
        | SelectColumns::MixedWithTypedWindows { aggregations, .. } => aggregations,
        _ => &mut [],
    }
}

/// Every name the windows of `columns` partition or order by, replaced by
/// what `map` answers for it.
fn map_window_names(columns: &mut SelectColumns, map: &dyn Fn(&str) -> Option<String>) {
    match columns {
        SelectColumns::Mixed {
            window_functions, ..
        } => {
            for over in window_functions.iter_mut().map(|w| &mut w.over_clause) {
                over.partition_by.iter_mut().for_each(|n| rename(n, map));
                // `similarity` is the search score in this form, never a
                // column: one named so keeps its qualifier.
                let field =
                    |name: &str| map(name).filter(|own| own.as_str() != LEGACY_WINDOW_SCORE);
                let orders = over.order_by.iter_mut();
                orders.for_each(|order| rename(&mut order.column, &field));
            }
        }
        SelectColumns::MixedWithTypedWindows {
            window_functions, ..
        } => {
            for window in window_functions {
                window.partition_by.iter_mut().for_each(|n| rename(n, map));
                for order in &mut window.order_by {
                    if let WindowOrderKey::Field(name) = &mut order.key {
                        rename(name, map);
                    }
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
#[path = "statement_names_tests.rs"]
mod tests;
