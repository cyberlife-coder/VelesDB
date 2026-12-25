//! The plan of a read whose shape is no single SELECT: a compound, whose
//! every operand is planned, and `SELECT EDGES`, planned as an edge scan.

use super::explain::QueryPlan;

/// Each compound operand is planned as the SELECT it is: the tree and the
/// step list show what every operand reads, not the first one alone.
#[test]
fn test_every_compound_operand_is_planned() {
    let query = crate::velesql::Parser::parse(
        "SELECT * FROM a WHERE x = 1 UNION ALL SELECT * FROM b WHERE y > 2 EXCEPT SELECT * FROM c",
    )
    .expect("parse compound query");
    let plan = QueryPlan::from_query(&query);
    let tree = plan.to_tree();
    for expected in [
        "TableScan: a",
        "UNION ALL",
        "TableScan: b",
        "EXCEPT",
        "TableScan: c",
    ] {
        assert!(tree.contains(expected), "{expected}: {tree}");
    }
    let operands: Vec<String> = plan
        .to_plan_steps()
        .iter()
        .filter(|s| s.rest_operation() == "SetOperation")
        .map(|s| s.description.clone())
        .collect();
    assert_eq!(
        operands,
        [
            "UNION ALL the rows of a SELECT on 'b'",
            "EXCEPT the rows of a SELECT on 'c'"
        ]
    );
    let first_only = QueryPlan::from_select(&query.select).estimated_cost_ms;
    assert!(
        plan.estimated_cost_ms > first_only,
        "the operands' cost counts: {} vs {first_only}",
        plan.estimated_cost_ms
    );
}

/// `SELECT EDGES` is planned as the read it is: a scan of the collection's
/// edges, its WHERE, its LIMIT — not as an empty SELECT.
#[test]
fn test_select_edges_is_planned_as_an_edge_scan() {
    let query = crate::velesql::Parser::parse("SELECT EDGES FROM kg WHERE source = 1 LIMIT 2")
        .expect("parse SELECT EDGES");
    let tree = QueryPlan::from_query(&query).to_tree();
    for expected in ["TableScan: kg", "Filter", "Limit: 2"] {
        assert!(tree.contains(expected), "{expected}: {tree}");
    }
}
