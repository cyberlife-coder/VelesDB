//! The plan of a compound query: each `UNION` / `UNION ALL` / `INTERSECT` /
//! `EXCEPT` operand is planned as the SELECT it is (`VELESQL_SPEC`, EXPLAIN),
//! so `EXPLAIN` shows what every operand reads rather than the first
//! operand alone.

use std::collections::HashSet;

use super::types::{PlanNode, QueryPlan, SetOperationPlan};
use crate::collection::stats::CollectionStats as CoreCollectionStats;
use crate::velesql::ast::{Query, SetOperator};

impl QueryPlan {
    /// Appends one [`PlanNode::SetOperation`] per operand of `query`'s
    /// compound, each holding the operand's own plan, and adds its cost to
    /// the plan's. An operand reading the first operand's collection is
    /// planned with that collection's `indexed_fields` and `stats`; another
    /// one with none (its own statistics are not at hand here).
    pub(super) fn append_set_operations(
        &mut self,
        query: &Query,
        indexed_fields: &HashSet<String>,
        stats: Option<&CoreCollectionStats>,
    ) {
        let Some(compound) = &query.compound else {
            return;
        };
        let mut nodes = match std::mem::replace(&mut self.root, PlanNode::Sequence(Vec::new())) {
            PlanNode::Sequence(nodes) => nodes,
            single => vec![single],
        };
        let unknown = HashSet::new();
        for (operator, select) in &compound.operations {
            let own = select.from == query.select.from;
            let operand = Self::build_select_plan(
                select,
                if own { indexed_fields } else { &unknown },
                stats.filter(|_| own),
                false,
            );
            self.estimated_cost_ms += operand.estimated_cost_ms;
            nodes.push(PlanNode::SetOperation(SetOperationPlan {
                operator: operator_name(*operator).to_string(),
                collection: select.from.clone(),
                operand: Box::new(operand.root),
            }));
        }
        self.root = PlanNode::Sequence(nodes);
    }
}

/// The operator as a statement writes it.
fn operator_name(operator: SetOperator) -> &'static str {
    match operator {
        SetOperator::Union => "UNION",
        SetOperator::UnionAll => "UNION ALL",
        SetOperator::Intersect => "INTERSECT",
        SetOperator::Except => "EXCEPT",
    }
}
