//! A vector GROUP BY produces one literal output field per aggregate. Expose
//! these fields as ordinary positions to the set algebra after grouping has run.
use super::ProjectedField;
use std::borrow::Cow;

use crate::velesql::{Column, Query, SelectColumns, SelectStatement};

fn statements(query: &Query) -> impl Iterator<Item = &SelectStatement> {
    std::iter::once(&query.select).chain(
        query
            .compound
            .iter()
            .flat_map(|c| c.operations.iter().map(|(_, stmt)| stmt)),
    )
}

pub(in crate::velesql) fn has_grouped_operand(query: &Query) -> bool {
    statements(query).any(SelectStatement::is_vector_group_by)
}

pub(super) fn projection_query(query: &Query) -> Cow<'_, Query> {
    let has_group_aggregates = statements(query).any(|stmt| {
        stmt.is_vector_group_by()
            && match &stmt.columns {
                SelectColumns::Aggregations(items) => !items.is_empty(),
                columns => columns
                    .mixed_projection()
                    .is_some_and(|p| !p.aggregations.is_empty()),
            }
    });
    if !has_group_aggregates {
        return Cow::Borrowed(query);
    }
    let mut layout = query.clone();
    publish_aggregate_positions(&mut layout.select);
    for (_, stmt) in layout
        .compound
        .iter_mut()
        .flat_map(|c| c.operations.iter_mut())
    {
        publish_aggregate_positions(stmt);
    }
    Cow::Owned(layout)
}

pub(super) fn publish_aggregate_positions(stmt: &mut SelectStatement) {
    if !stmt.is_vector_group_by() {
        return;
    }
    match &mut stmt.columns {
        SelectColumns::Aggregations(items) => {
            stmt.columns =
                SelectColumns::Columns(items.iter().map(|a| Column::new(a.result_key())).collect());
        }
        SelectColumns::Mixed {
            columns,
            aggregations,
            ..
        }
        | SelectColumns::MixedWithTypedWindows {
            columns,
            aggregations,
            ..
        } => {
            columns.extend(aggregations.drain(..).map(|a| Column::new(a.result_key())));
        }
        _ => {}
    }
}

pub(super) fn operand_column<'a>(
    name: &'a str,
    field: ProjectedField<'a>,
    grouped: bool,
    wildcard: bool,
) -> ProjectedField<'a> {
    if grouped && matches!(field, ProjectedField::Source(_)) {
        ProjectedField::group_input(name)
    } else if wildcard {
        ProjectedField::Source(name)
    } else {
        field
    }
}
