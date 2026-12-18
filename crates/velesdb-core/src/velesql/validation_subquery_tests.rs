//! V010: the scalar subqueries no engine runs are refused.

use crate::velesql::{Parser, QueryValidator, ValidationErrorKind};

/// Each statement holds a scalar subquery the graph engine would compare
/// with nothing: `=` never held, `!=` always did, and the collection it
/// names was never read.
const IN_A_GRAPH_CLAUSE: [&str; 4] = [
    "MATCH (a) WHERE a.x = (SELECT MAX(x) FROM other) RETURN a LIMIT 5",
    "MATCH (a) WHERE a.x != (SELECTid FROM other) RETURN a",
    "MATCH (b)<--(a) WHERE b.n <= (SELECT COUNT(*) FROM other WHERE pin > 0) RETURN a, b",
    "SELECT EDGES FROM docs WHERE target = (SELECT MAX(id) FROM other)",
];

#[test]
fn test_a_subquery_in_a_graph_clause_is_refused_naming_what_it_reads() {
    for statement in IN_A_GRAPH_CLAUSE {
        let query = Parser::parse(statement).unwrap_or_else(|e| panic!("{statement}: {e}"));
        let refusal = QueryValidator::validate(&query).expect_err(statement);
        assert_eq!(refusal.kind, ValidationErrorKind::SubqueryNotExecutable);
        assert!(
            refusal.to_string().contains("'other'"),
            "{statement}: {refusal}"
        );
    }
}

/// A bare clause run on a collection (REST `/match`, a handle's
/// `match_query`) is held to the same rule.
#[test]
fn test_a_bare_match_clause_is_held_to_the_same_rule() {
    let query = Parser::parse(IN_A_GRAPH_CLAUSE[0]).expect("test: parse");
    let clause = query.match_clause.as_ref().expect("test: a MATCH");
    let refusal = QueryValidator::validate_match_clause(clause).expect_err("refused");
    assert_eq!(refusal.kind, ValidationErrorKind::SubqueryNotExecutable);
}

/// A SELECT's own subqueries still resolve before the statement runs, and
/// a MATCH without one is untouched.
#[test]
fn test_what_the_database_resolves_is_still_accepted() {
    for statement in [
        "SELECT * FROM docs WHERE x = (SELECT MAX(x) FROM other) LIMIT 5",
        "UPDATE docs SET x = (SELECT MAX(x) FROM other) WHERE y = 1",
        "MATCH (a) WHERE a.x = 3 RETURN a LIMIT 5",
    ] {
        let query = Parser::parse(statement).unwrap_or_else(|e| panic!("{statement}: {e}"));
        assert!(QueryValidator::validate(&query).is_ok(), "{statement}");
    }
}
