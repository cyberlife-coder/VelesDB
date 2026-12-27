use super::Database;
use crate::velesql::{Condition, Parser, Value};
use std::collections::HashMap;

#[test]
fn joined_time_filters_share_one_bound_before_pushdown() {
    let sql = "SELECT * FROM products p JOIN inventory i ON p.id = i.id \
               WHERE p.ts >= NOW() AND i.ts >= NOW() AND (p.ts < NOW() OR i.ts < NOW())";
    let parse = |sql: &str| Parser::parse(sql).expect("test: joined predicates");
    let mut query = parse(sql);
    let split = Database::prepare_join_pushdown(&mut query, &HashMap::new()).unwrap();
    let Some(Condition::Comparison(base)) = &query.select.where_clause else {
        panic!("expected one predicate on the base");
    };
    let Value::Integer(bound) = base.value else {
        panic!("the base time bound was not frozen");
    };
    let mut control = parse(&sql.replace("NOW()", &bound.to_string()));
    let expected = Database::prepare_join_pushdown(&mut control, &HashMap::new()).unwrap();
    assert!(!expected.pushed.is_empty());
    assert_eq!(expected.joined.len(), 2);
    assert_eq!(query.select.where_clause, control.select.where_clause);
    assert_eq!(split.pushed, expected.pushed);
    assert_eq!(split.joined, expected.joined);
}

/// A stage of a chain that reaches the row ceiling says so: the rows past it
/// never reach the next join, so the answer may miss some.
#[test]
fn a_join_stage_at_the_row_ceiling_is_logged() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: open");
    for name in ["docs", "other", "third"] {
        db.create_metadata_collection(name).expect("test: create");
        let collection = db.get_metadata_collection(name).expect("test: registered");
        // 320 * 320 pairs of one key are more than the ceiling.
        let rows = if name == "third" { 1 } else { 320 };
        let points = (1..=rows).map(|id| {
            let payload = serde_json::json!({ "k": 1, "t": id });
            crate::Point::metadata_only(id, payload)
        });
        collection.upsert(points).expect("test: rows");
    }
    let warned = |on: &str| {
        let sql = format!(
            "SELECT * FROM docs d JOIN other o ON d.{on} = o.{on} JOIN third t ON o.t = t.t \
             ORDER BY d.t LIMIT 1"
        );
        let query = Parser::parse(&sql).expect("test: parse");
        let run = || db.execute_query(&query, &HashMap::new());
        let (rows, warns) = crate::test_fixtures::fixtures::capture_warns(run);
        assert_eq!(rows.expect("test: rows").len(), 1);
        warns.iter().any(|warn| warn.contains("JOIN stage reached"))
    };
    assert!(warned("k"));
    assert!(!warned("t"));
}
