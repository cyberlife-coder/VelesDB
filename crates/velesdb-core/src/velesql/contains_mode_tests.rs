//! `CONTAINS` takes its mode from the quantifier the grammar matched — never
//! from a search of the expression's text, which also covers the column name
//! and the string literals.

use crate::velesql::{Condition, ContainsMode, Parser, Value};

fn parse_contains(predicate: &str) -> (ContainsMode, Vec<Value>) {
    let sql = format!("SELECT * FROM docs WHERE {predicate} LIMIT 10");
    let query = Parser::parse(&sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
    match query.select.where_clause {
        Some(Condition::Contains(c)) => (c.mode, c.values),
        other => panic!("{sql}: expected a CONTAINS condition, got {other:?}"),
    }
}

#[test]
fn any_whose_literal_reads_contains_all_stays_any() {
    let (mode, values) = parse_contains("tags CONTAINS ANY ('contains all', 'x')");
    assert_eq!(mode, ContainsMode::Any);
    assert_eq!(values.len(), 2);
}

#[test]
fn single_value_whose_literal_reads_contains_any_stays_single() {
    let (mode, values) = parse_contains("tags CONTAINS 'contains any'");
    assert_eq!(mode, ContainsMode::Single);
    assert_eq!(values, vec![Value::String("contains any".to_string())]);
}

#[test]
fn quantifier_after_any_whitespace_is_read() {
    assert_eq!(
        parse_contains("tags CONTAINS  ANY ('a', 'b')").0,
        ContainsMode::Any
    );
    assert_eq!(
        parse_contains("tags CONTAINS\tALL ('a')").0,
        ContainsMode::All
    );
    assert_eq!(
        parse_contains("tags CONTAINS\nany ('a')").0,
        ContainsMode::Any
    );
}

#[test]
fn each_form_keeps_its_mode() {
    assert_eq!(
        parse_contains("tags CONTAINS ALL ('a', 'b')").0,
        ContainsMode::All
    );
    assert_eq!(
        parse_contains("tags contains any ('a')").0,
        ContainsMode::Any
    );
    assert_eq!(parse_contains("tags CONTAINS 'a'").0, ContainsMode::Single);
}
