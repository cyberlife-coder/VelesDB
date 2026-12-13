//! MATCH WHERE comparisons decide a pair of values as the SELECT filter does.

use crate::collection::types::Collection;
use crate::point::Point;
use crate::velesql::{CompareOp, Parser, Value};
use serde_json::json;
use std::collections::HashMap;

/// Booleans order `false < true`, the rule the filter engine's
/// `compare_values` holds.
#[test]
fn a_bool_property_orders_against_a_bool_literal() {
    let cases = [
        (CompareOp::Gt, true, false, true),
        (CompareOp::Gt, true, true, false),
        (CompareOp::Gte, true, true, true),
        (CompareOp::Gte, false, true, false),
        (CompareOp::Lt, false, true, true),
        (CompareOp::Lt, false, false, false),
        (CompareOp::Lte, false, false, true),
        (CompareOp::Lte, true, false, false),
        (CompareOp::Eq, true, true, true),
        (CompareOp::NotEq, true, true, false),
    ];
    for (operator, actual, literal, expected) in cases {
        let truth =
            Collection::evaluate_comparison(operator, &json!(actual), &Value::Boolean(literal))
                .expect("test: comparison");
        assert_eq!(truth, Some(expected), "{actual} {operator:?} {literal}");
    }
}

/// People 1-4 with `active` true, false, absent and the number 1.
fn people(dir: &tempfile::TempDir) -> Collection {
    let col = Collection::create(
        dir.path().join("people"),
        2,
        crate::distance::DistanceMetric::Cosine,
    )
    .expect("test: create collection");
    let person = |id: u64, active: Option<serde_json::Value>| {
        let mut payload = json!({ "_labels": ["Person"] });
        if let Some(active) = active {
            payload["active"] = active;
        }
        Point::new(id, vec![1.0, 0.0], Some(payload))
    };
    col.upsert([
        person(1, Some(json!(true))),
        person(2, Some(json!(false))),
        person(3, None),
        person(4, Some(json!(1))),
    ])
    .expect("test: upsert");
    col
}

fn ids(col: &Collection, sql: &str) -> Vec<u64> {
    let query = Parser::parse(sql).expect("test: parse");
    let mut ids: Vec<u64> = col
        .execute_query(&query, &HashMap::new())
        .expect("test: query runs")
        .iter()
        .map(|row| row.point.id)
        .collect();
    ids.sort_unstable();
    ids
}

/// A MATCH WHERE and a SELECT WHERE answer a bool ordering with the same
/// rows, negated or not: a row whose `active` is absent or a number is
/// never admitted by an ordering against a bool, nor is one by its `NOT`
/// when the property is absent.
#[test]
fn a_match_orders_a_bool_property_as_a_select_does() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let col = people(&dir);
    let cases = [
        ("{}active > false", vec![1]),
        ("{}active >= true", vec![1]),
        ("{}active >= false", vec![1, 2]),
        ("{}active <= false", vec![2]),
        ("{}active < true", vec![2]),
        ("NOT ({}active > false)", vec![2, 4]),
    ];
    for (predicate, expected) in cases {
        let select = format!(
            "SELECT * FROM people WHERE {} LIMIT 10",
            predicate.replace("{}", "")
        );
        let matched = format!(
            "MATCH (p:Person) WHERE {} RETURN p",
            predicate.replace("{}", "p.")
        );
        assert_eq!(ids(&col, &select), expected, "{select}");
        assert_eq!(ids(&col, &matched), expected, "{matched}");
    }
}
