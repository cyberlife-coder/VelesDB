//! `Query::read_collections`: every collection a statement reads rows from,
//! walked on what the parser built.
//!
//! The shapes are the ones a text scan misreads: keywords glued to the word
//! after them (`SELECTid`, `UNIONSELECT`, `JOINother`), arrows (`<--`) that
//! a comment rule swallows, and the sources a first `FROM` hides — a
//! subquery in `WHERE` or `HAVING`, a compound operand, a `MATCH` node's
//! `@collection`.

use velesdb_core::velesql::Parser;

fn reads(statement: &str) -> Vec<String> {
    Parser::parse(statement)
        .unwrap_or_else(|e| panic!("{statement}: {e}"))
        .read_collections()
}

/// Every source a `SELECT` reads, once each, in order of appearance.
const SELECT_SHAPES: [(&str, &[&str]); 15] = [
    ("SELECT * FROM own LIMIT 5", &["own"]),
    (
        "SELECT * FROM own WHERE x = (SELECTid FROM other)",
        &["own", "other"],
    ),
    (
        "SELECT * FROM own WHERE x = 1 UNIONSELECT * FROM other",
        &["own", "other"],
    ),
    (
        "SELECT * FROM own WHERE x = 1 EXCEPTSELECT * FROM other",
        &["own", "other"],
    ),
    (
        "SELECT * FROM own WHERE x = 1 UNIONALL SELECT * FROM other",
        &["own", "other"],
    ),
    (
        "SELECT * FROM own WHERE x = 1 UNION ALLSELECT * FROM other",
        &["own", "other"],
    ),
    (
        "SELECT * FROM own LIMIT 5UNION SELECT * FROM other",
        &["own", "other"],
    ),
    (
        "SELECT * FROM own AS o JOINother ON o.id = other.id",
        &["own", "other"],
    ),
    (
        "SELECT * FROM own WHERE n <= (SELECTCOUNT(*) FROM other WHERE pin > 3) LIMIT 10",
        &["own", "other"],
    ),
    (
        "SELECT cat, COUNT(*) FROM own GROUP BY cat \
         HAVING COUNT(*) > (SELECT COUNT(*) FROM other)",
        &["own", "other"],
    ),
    (
        "SELECT * FROM own WHERE x = (SELECT MAX(id) FROM a WHERE y = \
         (SELECT MIN(id) FROM b)) AND z IN ((SELECT MAX(id) FROM own))",
        &["own", "a", "b"],
    ),
    (
        "SELECT * FROM own WHERE x BETWEEN (SELECT MIN(id) FROM a) AND \
         (SELECT MAX(id) FROM b)",
        &["own", "a", "b"],
    ),
    (
        "SELECT * FROM own WHERE vector NEAR $v AND MATCH (d)-[:R]->(x@other) LIMIT 5",
        &["own", "other"],
    ),
    (
        "SELECT * FROM own UNION SELECT * FROM own INTERSECT SELECT * FROM third",
        &["own", "third"],
    ),
    (
        "EXPLAIN SELECT * FROM own JOIN other ON own.id = other.id",
        &["own", "other"],
    ),
];

#[test]
fn every_source_a_select_reads_is_listed_once_in_order() {
    for (statement, expected) in SELECT_SHAPES {
        assert_eq!(reads(statement), expected, "{statement}");
    }
}

/// A `MATCH` statement names no collection of its own: it walks the one it
/// runs on. What it lists is every `@collection` and subquery it reads.
#[test]
fn a_match_lists_its_annotations_and_subqueries() {
    for (statement, expected) in [
        ("MATCH (a)<--(b) RETURN a LIMIT 5", &[][..]),
        ("MATCH (a)-[:R]->(b) RETURN a", &[]),
        ("MATCH (a@other) RETURN a", &["other"]),
        ("MATCH (a@own)-[r]->(b@other) RETURN a", &["own", "other"]),
        ("MATCH (a)<--(b@other) RETURN b LIMIT 10", &["other"]),
        (
            "MATCH (a) WHERE a.x = (SELECTid FROM other) RETURN a",
            &["other"],
        ),
        (
            "MATCH (b)<--(a) WHERE b.n <= (SELECT COUNT(*) FROM other WHERE pin > 0) RETURN a, b",
            &["other"],
        ),
    ] {
        assert_eq!(reads(statement), expected, "{statement}");
    }
}

/// `SELECT EDGES` reads its collection's edges, however it is written, and
/// a `DESCRIBE` the collection it describes. A write that selects what it
/// writes reads its target; one that states it reads only what its
/// subqueries do.
#[test]
fn edges_are_read_and_a_write_lists_what_it_selects() {
    for (statement, expected) in [
        ("SELECTEDGES FROM own", &["own"][..]),
        ("SELECT EDGES FROM own WHERE label = 'L'", &["own"]),
        ("LET a = 1 SELECT EDGES FROM own", &["own"]),
        (
            "DELETE FROM own WHERE x = (SELECT MAX(id) FROM other)",
            &["own", "other"],
        ),
        (
            "UPDATE own SET x = (SELECT MAX(id) FROM other) WHERE y = 1",
            &["own", "other"],
        ),
        ("UPDATE own SET x = 1", &["own"]),
        ("DELETE EDGE 7 FROM own", &["own"]),
        (
            "INSERT INTO own (id, x) VALUES (1, (SELECT MAX(id) FROM other))",
            &["other"],
        ),
        (
            "INSERT EDGE INTO own (source = 1, target = 2, label = 'L')",
            &[],
        ),
        ("INSERT NODE INTO own (id = 1, payload = '{}')", &[]),
        ("TRUNCATE own", &[]),
        ("SHOW COLLECTIONS", &[]),
        ("DESCRIBE COLLECTION other", &["other"]),
    ] {
        assert_eq!(reads(statement), expected, "{statement}");
    }
}

/// `SELECT EDGES` reads: it is no DML write, whatever its spelling.
#[test]
fn select_edges_is_no_dml_write() {
    for statement in ["SELECTEDGES FROM own", "LET a = 1 SELECT EDGES FROM own"] {
        let query = Parser::parse(statement).expect(statement);
        assert!(!query.is_dml_write(), "{statement}");
        assert!(query.is_read_only(), "{statement}");
    }
    for statement in [
        "DELETE FROM own WHERE id = 1",
        "INSERT INTO own (id) VALUES (1)",
        "INSERT EDGE INTO own (id = 1, source = 1, target = 2, label = 'L')",
    ] {
        let query = Parser::parse(statement).expect(statement);
        assert!(query.is_dml_write(), "{statement}");
    }
}
