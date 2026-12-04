//! Public Rust literals and wire fixtures emitted by the 8.2 window AST.

use serde_json::json;
use velesdb_core::velesql::{
    OverClause, Parser, SelectColumns, SimilarityScoreExpr, WindowFunction, WindowFunctionType,
    WindowOrderBy, WindowOrderKey,
};

fn legacy_projection() -> SelectColumns {
    SelectColumns::Mixed {
        columns: vec![],
        aggregations: vec![],
        similarity_scores: vec![SimilarityScoreExpr { alias: None }],
        qualified_wildcards: vec!["t".to_owned()],
        window_functions: vec![WindowFunction {
            function_type: WindowFunctionType::Rank,
            over_clause: OverClause {
                partition_by: vec![],
                order_by: vec![WindowOrderBy {
                    column: "similarity".to_owned(),
                    descending: true,
                }],
            },
            alias: None,
        }],
    }
}

#[test]
fn legacy_rust_literals_and_persisted_window_projection_remain_compatible() {
    let projection = legacy_projection();
    let json = json!({"Mixed": {
        "columns": [], "aggregations": [], "similarity_scores": [{"alias":null}],
        "qualified_wildcards": ["t"], "window_functions": [{
            "function_type":"Rank", "over_clause": {
                "partition_by": [], "order_by": [{"column":"similarity","descending":true}]
            }, "alias":null
        }]
    }});
    let bytes = b"\x03\x00\x00\x01\x00\x01\x01t\x01\x01\x00\x01\x0asimilarity\x01\x00";
    assert_eq!(serde_json::to_value(&projection).unwrap(), json);
    assert_eq!(
        serde_json::from_value::<SelectColumns>(json).unwrap(),
        projection
    );
    assert_eq!(postcard::to_allocvec(&projection).unwrap(), bytes);
    assert_eq!(
        postcard::from_bytes::<SelectColumns>(bytes).unwrap(),
        projection
    );
    let orders = projection
        .window_functions()
        .iter()
        .next()
        .unwrap()
        .order_by;
    assert_eq!(
        orders.iter().next().unwrap().key,
        WindowOrderKey::Similarity
    );
}

#[test]
fn typed_order_preserves_literal_field_and_score_through_both_wire_formats() {
    let query =
        Parser::parse("SELECT RANK() OVER (ORDER BY similarity ASC, similarity() DESC) FROM docs")
            .unwrap();
    let columns = query.select.columns;
    assert!(matches!(
        columns,
        SelectColumns::MixedWithTypedWindows { .. }
    ));
    let json = serde_json::to_value(&columns).unwrap();
    let bytes = postcard::to_allocvec(&columns).unwrap();
    for decoded in [
        serde_json::from_value::<SelectColumns>(json).unwrap(),
        postcard::from_bytes::<SelectColumns>(&bytes).unwrap(),
    ] {
        assert_eq!(decoded, columns);
        let window = decoded.window_functions().iter().next().unwrap();
        let keys: Vec<_> = window
            .order_by
            .iter()
            .map(|order| (order.key, order.descending))
            .collect();
        assert_eq!(
            keys,
            [
                (WindowOrderKey::Field("similarity"), false),
                (WindowOrderKey::Similarity, true)
            ]
        );
    }
}

#[test]
fn typed_projections_validate_their_aggregates_scores_and_qualified_wildcards() {
    use velesdb_core::velesql::{PlanNode, QueryPlan, QueryValidator, ValidationErrorKind};
    let typed = |fields: &str, suffix: &str| {
        Parser::parse(&format!(
            "SELECT {fields}, RANK() OVER (ORDER BY similarity) FROM docs {suffix}"
        ))
        .unwrap()
    };
    for (fields, error) in [
        ("FIRST(value)", ValidationErrorKind::InvalidLetBinding),
        (
            "similarity()",
            ValidationErrorKind::SimilarityWithoutContext,
        ),
        ("missing.*", ValidationErrorKind::UndeclaredAlias),
    ] {
        let query = typed(fields, "");
        assert_eq!(QueryValidator::validate(&query).unwrap_err().kind, error);
    }
    let valid = typed("kind, COUNT(*) AS n", "GROUP BY kind ORDER BY n");
    QueryValidator::validate(&valid).unwrap();
    let PlanNode::Sequence(nodes) = QueryPlan::from_query(&valid).root else {
        panic!("grouped query should plan a sequence");
    };
    assert!(nodes
        .iter()
        .any(|node| matches!(node, PlanNode::Aggregate(a) if a.functions == ["Count"])));
}
