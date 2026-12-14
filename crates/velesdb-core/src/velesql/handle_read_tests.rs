use super::{ensure_read_only, read_on_collection};
use crate::velesql::{base_side, DmlStatement, IntrospectionStatement, Parser, Query, Value};
use std::borrow::Cow;

fn parse(statement: &str) -> Query {
    Parser::parse(statement).unwrap_or_else(|err| panic!("test: `{statement}` parses: {err:?}"))
}

fn on_docs(statement: &str) -> Query {
    read_on_collection(&parse(statement), "docs")
        .unwrap_or_else(|err| panic!("test: `{statement}` is a read: {err}"))
        .into_owned()
}

#[test]
fn test_a_statement_that_writes_is_refused() {
    for statement in [
        "DROP COLLECTION other",
        "DELETE FROM docs WHERE id = 1",
        "INSERT INTO docs (id, vector) VALUES (1, $v)",
        "UPDATE docs SET a = 1 WHERE id = 1",
        "FLUSH",
        "EXPLAIN DROP COLLECTION other",
    ] {
        let Ok(query) = Parser::parse(statement) else {
            continue;
        };
        let err = ensure_read_only(&query).expect_err(statement);
        assert_eq!(err.code(), "VELES-010", "{statement}");
        assert!(err.to_string().contains("read-only VelesQL only"), "{err}");
        assert!(read_on_collection(&query, "docs").is_err(), "{statement}");
    }
}

#[test]
fn test_a_read_already_on_the_collection_is_borrowed() {
    let query = parse("SELECT * FROM docs WHERE price > 0 LIMIT 3");
    let scoped = read_on_collection(&query, "docs").expect("test: a read");
    assert!(matches!(scoped, Cow::Borrowed(_)));
}

#[test]
fn test_the_from_is_retargeted_and_its_written_name_stays_an_alias() {
    let scoped = on_docs("SELECT * FROM other WHERE other.price > 0");
    assert_eq!(scoped.select.from, "docs");
    assert_eq!(
        base_side(&scoped.select),
        "other",
        "`other.price` must still name the FROM side"
    );

    let aliased = on_docs("SELECT * FROM other o WHERE o.price > 0");
    assert_eq!(aliased.select.from, "docs");
    assert_eq!(base_side(&aliased.select), "o");
}

#[test]
fn test_every_compound_operand_is_retargeted() {
    let scoped = on_docs("SELECT * FROM a UNION SELECT * FROM b WHERE b.x = 1");
    let compound = scoped.compound.expect("test: a compound");
    assert_eq!(scoped.select.from, "docs");
    assert_eq!(compound.operations[0].1.from, "docs");
    assert_eq!(base_side(&compound.operations[0].1), "b");
}

#[test]
fn test_a_self_join_is_retargeted_and_another_collection_is_read_as_written() {
    let scoped = on_docs(
        "SELECT * FROM vectors v JOIN vectors w ON v.id = w.id JOIN prices p ON v.id = p.id",
    );
    assert_eq!(scoped.select.from, "docs");
    assert_eq!(scoped.select.joins[0].table, "docs");
    assert_eq!(scoped.select.joins[0].alias.as_deref(), Some("w"));
    assert_eq!(scoped.select.joins[1].table, "prices");
}

fn subquery_from(value: &Value) -> &str {
    match value {
        Value::Subquery(subquery) => &subquery.select.from,
        other => panic!("test: expected a subquery, got {other:?}"),
    }
}

#[test]
fn test_a_subquery_on_the_written_collection_is_retargeted() {
    let scoped = on_docs(
        "SELECT * FROM other WHERE price > (SELECT AVG(price) FROM other) \
         AND stock < (SELECT MAX(stock) FROM depot)",
    );
    let Some(crate::velesql::Condition::And(left, right)) = scoped.select.where_clause else {
        panic!("test: an AND of two comparisons");
    };
    let value = |condition: &crate::velesql::Condition| match condition {
        crate::velesql::Condition::Comparison(leaf) => leaf.value.clone(),
        other => panic!("test: expected a comparison, got {other:?}"),
    };
    assert_eq!(subquery_from(&value(&left)), "docs");
    assert_eq!(
        subquery_from(&value(&right)),
        "depot",
        "a subquery on another collection is read as written"
    );
}

#[test]
fn test_select_edges_is_retargeted() {
    let scoped = on_docs("SELECT EDGES FROM kg2 WHERE label = 'KNOWS'");
    let Some(DmlStatement::SelectEdges(edges)) = scoped.dml else {
        panic!("test: a SELECT EDGES statement");
    };
    assert_eq!(edges.collection, "docs");
}

#[test]
fn test_the_statement_an_explain_carries_is_retargeted() {
    let scoped = on_docs("EXPLAIN SELECT * FROM other WHERE other.price > 0");
    let Some(IntrospectionStatement::Explain(inner)) = scoped.introspection else {
        panic!("test: an EXPLAIN");
    };
    assert_eq!(inner.select.from, "docs");
    assert_eq!(base_side(&inner.select), "other");
}

#[test]
fn test_show_and_describe_are_read_as_written() {
    for statement in ["SHOW COLLECTIONS", "DESCRIBE COLLECTION other"] {
        let query = parse(statement);
        let scoped = read_on_collection(&query, "docs").expect("test: a read");
        assert!(matches!(scoped, Cow::Borrowed(_)), "{statement}");
    }
}

/// A MATCH walks the handle's collection — the engine reads a statement's
/// own target before a `_collection` parameter — while a node's
/// `@collection` annotation still names where its properties are read.
#[test]
fn test_a_match_walks_the_handle_s_collection_and_keeps_its_annotations() {
    let scoped = on_docs("MATCH (a:Person)-[:KNOWS]->(b:Person@people) RETURN b");

    assert_eq!(scoped.select.from, "docs");
    let clause = scoped.match_clause.as_ref().expect("test: a MATCH");
    assert_eq!(
        clause.patterns[0].nodes[1].collection.as_deref(),
        Some("people")
    );
}
