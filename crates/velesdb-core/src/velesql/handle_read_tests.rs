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

/// The refusal a handle of `docs` gives `statement`, which reads `other`.
fn refused_for_reading(statement: &str, other: &str) {
    let err = read_on_collection(&parse(statement), "docs")
        .expect_err(statement)
        .to_string();
    assert!(err.contains(&format!("'{other}'")), "{statement}: {err}");
    assert!(err.contains("own rows only"), "{statement}: {err}");
}

#[test]
fn test_every_compound_operand_on_the_written_name_is_retargeted() {
    let scoped = on_docs("SELECT * FROM a UNION SELECT * FROM a WHERE a.x = 1");
    let compound = scoped.compound.expect("test: a compound");
    assert_eq!(scoped.select.from, "docs");
    assert_eq!(compound.operations[0].1.from, "docs");
    assert_eq!(base_side(&compound.operations[0].1), "a");
}

/// An operand on another collection is refused: reading the handle's own
/// rows in its place answered for `b` with `docs`' rows.
#[test]
fn test_an_operand_on_another_collection_is_refused() {
    for statement in [
        "SELECT * FROM a UNION SELECT * FROM b WHERE b.x = 1",
        "SELECT * FROM a WHERE x = 1 UNIONSELECT * FROM b",
        "SELECT * FROM a LIMIT 5UNION SELECT * FROM b",
        "SELECT * FROM a EXCEPT SELECT * FROM docs INTERSECT SELECT * FROM b",
    ] {
        refused_for_reading(statement, "b");
    }
}

#[test]
fn test_a_self_join_is_retargeted_and_a_join_on_another_collection_is_refused() {
    let scoped = on_docs("SELECT * FROM vectors v JOIN vectors w ON v.id = w.id");
    assert_eq!(scoped.select.from, "docs");
    assert_eq!(scoped.select.joins[0].table, "docs");
    assert_eq!(scoped.select.joins[0].alias.as_deref(), Some("w"));
    for statement in [
        "SELECT * FROM vectors v JOIN vectors w ON v.id = w.id JOIN prices p ON v.id = p.id",
        "SELECT * FROM vectors AS v JOINprices ON v.id = prices.id",
    ] {
        refused_for_reading(statement, "prices");
    }
}

/// GIVEN a join on the written name with no alias of its own
/// WHEN the handle retargets it
/// THEN the side keeps the written name, in every column it qualifies, and
/// two sides that share one are refused as the statement itself is.
#[test]
fn test_a_self_join_keeps_the_name_it_is_written_with() {
    let scoped = on_docs(
        "SELECT * FROM vectors v JOIN vectors ON v.boss = vectors.id JOIN vectors w ON w.id = v.id",
    );
    assert_eq!(scoped.select.from_alias, ["v", "vectors", "w"]);
    let sides: Vec<_> = scoped.select.joins.iter().map(|j| &j.alias).collect();
    assert_eq!(
        sides,
        [&Some("vectors".to_string()), &Some("w".to_string())]
    );
    assert!(crate::velesql::ensure_runnable(&scoped).is_ok());

    let shared = "SELECT * FROM vectors JOIN vectors ON vectors.boss = vectors.id";
    let refused = crate::velesql::ensure_runnable(&on_docs(shared)).expect_err("test: one name");
    assert!(
        refused.to_string().contains("are named 'vectors'"),
        "{refused}"
    );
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
         AND stock < (SELECT MAX(stock) FROM docs)",
    );
    let Some(crate::velesql::Condition::And(left, right)) = scoped.select.where_clause else {
        panic!("test: an AND of two comparisons");
    };
    let value = |condition: &crate::velesql::Condition| match condition {
        crate::velesql::Condition::Comparison(leaf) => leaf.value.clone(),
        other => panic!("test: expected a comparison, got {other:?}"),
    };
    assert_eq!(subquery_from(&value(&left)), "docs");
    assert_eq!(subquery_from(&value(&right)), "docs");
}

/// A subquery on another collection, in any clause and however glued to
/// its keyword, is refused: it read that collection through the handle.
#[test]
fn test_a_subquery_on_another_collection_is_refused() {
    for statement in [
        "SELECT * FROM own WHERE stock < (SELECT MAX(stock) FROM depot)",
        "SELECT * FROM own WHERE x = (SELECTid FROM depot)",
        "SELECT * FROM own WHERE n <= (SELECTCOUNT(*) FROM depot WHERE pin > 3) LIMIT 10",
        "SELECT cat, COUNT(*) FROM own GROUP BY cat HAVING COUNT(*) > (SELECT COUNT(*) FROM depot)",
        "SELECT * FROM own WHERE x = (SELECT MAX(id) FROM own WHERE y = (SELECT MIN(id) FROM depot))",
        "EXPLAIN SELECT * FROM own WHERE x = (SELECT MAX(id) FROM depot)",
        "MATCH (a) WHERE a.x = (SELECTid FROM depot) RETURN a",
        "SELECT EDGES FROM own WHERE target = (SELECT MAX(id) FROM depot)",
    ] {
        refused_for_reading(statement, "depot");
    }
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

/// A handle describes its own collection as written; describing another
/// reads that collection, and listing every collection is no handle's.
#[test]
fn test_describe_reads_its_own_collection_and_show_is_refused() {
    let query = parse("DESCRIBE COLLECTION docs");
    let scoped = read_on_collection(&query, "docs").expect("test: a read");
    assert!(matches!(scoped, Cow::Borrowed(_)));

    refused_for_reading("DESCRIBE COLLECTION other", "other");
    let err = read_on_collection(&parse("SHOW COLLECTIONS"), "docs").expect_err("refused");
    assert!(err.to_string().contains("SHOW COLLECTIONS"), "{err}");
}

/// A MATCH walks the handle's collection — the engine reads a statement's
/// own target before a `_collection` parameter — and a node's
/// `@collection` naming that collection is kept; one naming another is
/// refused, as the graph `MATCH` predicate of a `WHERE` is.
#[test]
fn test_a_match_walks_the_handle_s_collection_and_refuses_another_annotation() {
    let scoped = on_docs("MATCH (a:Person)<--(b:Person@docs) RETURN b");

    assert_eq!(scoped.select.from, "docs");
    let clause = scoped.match_clause.as_ref().expect("test: a MATCH");
    assert_eq!(
        clause.patterns[0].nodes[1].collection.as_deref(),
        Some("docs")
    );
    for statement in [
        "MATCH (a:Person)-[:KNOWS]->(b:Person@people) RETURN b",
        "MATCH (a@people) RETURN a",
        "MATCH (a)<--(b@people) RETURN b LIMIT 10",
        "SELECT * FROM own WHERE vector NEAR $v AND MATCH (d)-[:R]->(x@people) LIMIT 5",
    ] {
        refused_for_reading(statement, "people");
    }
}

/// A statement that holds no SELECT is given none by a handle: a `DELETE`
/// got a FROM, and was then two statements in one query.
#[test]
fn test_a_statement_without_a_select_is_given_none() {
    for statement in [
        "DELETE FROM docs WHERE id = 1",
        "UPDATE docs SET a = 1 WHERE id = 1",
        "DROP COLLECTION docs",
        "FLUSH",
        "DESCRIBE COLLECTION docs",
        "SELECT EDGES FROM docs",
    ] {
        let query = parse(statement);
        let scoped = super::scope_to_collection(&query, "docs").expect(statement);
        assert_eq!(*scoped, query, "{statement}");
    }
}
