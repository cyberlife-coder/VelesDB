use super::*;
use crate::velesql::Parser;

fn refusal(sql: &str) -> Option<String> {
    let query = Parser::parse(sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
    let refused = ensure_runnable(&query).err()?;
    assert_eq!(refused.code(), "VELES-010", "{sql}");
    Some(refused.to_string())
}

/// One statement per rule, and words of its refusal.
const REFUSED: &[(&str, &str)] = &[
    // The validator's own rules, the one a scalar subquery breaks included.
    ("SELECT x FROM d HAVING COUNT(*) > 1", "[V018]"),
    (
        "SELECT * FROM d WHERE x = (SELECT x FROM o WHERE vector NEAR $v AND vector NEAR $w)",
        "[V023]",
    ),
    // The vector predicates no search runs together.
    (
        "SELECT * FROM d WHERE vector NEAR_FUSED [$v, $w] AND vector NEAR $v",
        "NEAR_FUSED must be the only vector predicate",
    ),
    (
        "SELECT * FROM d WHERE x = 1 OR vector NEAR_FUSED [$v, $w]",
        "NEAR_FUSED must be the only vector predicate",
    ),
    (
        "SELECT * FROM d WHERE NOT (vector SPARSE_NEAR $s)",
        "a SPARSE_NEAR cannot appear under NOT",
    ),
    (
        "SELECT COUNT(*) FROM d WHERE vector SPARSE_NEAR $s OR vector SPARSE_NEAR $s",
        "2 SPARSE_NEAR clauses",
    ),
    (
        "SELECT * FROM d WHERE vector SPARSE_NEAR $s AND t MATCH 'a'",
        "a text MATCH AND-ed with the WHERE",
    ),
    (
        "SELECT * FROM d WHERE t MATCH 'a' AND t MATCH 'b'",
        "ANDs 2 text MATCH clauses",
    ),
    // LET beside a search that evaluates no binding, or on a MATCH.
    (
        "LET s = 1.0 SELECT * FROM d WHERE vector SPARSE_NEAR $s",
        "not supported with SPARSE_NEAR queries",
    ),
    (
        "LET s = 1.0 SELECT * FROM d WHERE vector NEAR_FUSED [$v, $w]",
        "not supported with NEAR_FUSED queries",
    ),
    (
        "LET s = 1.0 SELECT * FROM d WHERE NOT (similarity(vector, $v) > 0.5)",
        "not supported with exhaustive similarity() scan queries",
    ),
    (
        "LET s = 1.0 MATCH (a)-[:R]->(b) RETURN a",
        "not supported with MATCH queries",
    ),
    // A JOIN without one equality, and a MATCH naming none of its sides.
    (
        "SELECT * FROM d JOIN o USING (id, x)",
        "must use ON condition or USING(single_column)",
    ),
    (
        "SELECT * FROM d JOIN o ON d.id = o.id JOIN p USING (id, x)",
        "must use ON condition or USING(single_column)",
    ),
    (
        "SELECT * FROM d UNION SELECT * FROM o JOIN d USING (id, x)",
        "must use ON condition or USING(single_column)",
    ),
    (
        "SELECT * FROM d AS a JOIN o AS b ON a.id = b.id WHERE d.t MATCH 'a'",
        "'d' names no side (the sides are: a, b)",
    ),
    // A scalar subquery is one column of one row.
    (
        "SELECT * FROM d WHERE x = (SELECT * FROM o)",
        "must select exactly one column",
    ),
    (
        "SELECT * FROM d WHERE x = (SELECT x, y FROM o)",
        "must select exactly one column",
    ),
    (
        "SELECT * FROM d WHERE x = (SELECT COUNT(*), MAX(x) FROM o)",
        "must return exactly one column",
    ),
    (
        "SELECT * FROM d WHERE x = (SELECT MAX(x) FROM o GROUP BY c)",
        "did not return an object",
    ),
    (
        "SELECT * FROM d UNION SELECT * FROM o WHERE x = (SELECT * FROM o)",
        "must select exactly one column",
    ),
    (
        "UPDATE d SET x = (SELECT * FROM o)",
        "must select exactly one column",
    ),
    // The WHERE of a DML statement, and of a SELECT EDGES.
    ("DELETE FROM d WHERE t MATCH 'a'", "DELETE WHERE supports"),
    (
        "UPDATE d SET x = 1 WHERE vector NEAR $v",
        "UPDATE WHERE supports",
    ),
    (
        "SELECT EDGES FROM d WHERE source > 1",
        "only supports '=' operator",
    ),
    // A MATCH statement's text MATCH reads an indexed text.
    (
        "MATCH (a)-[r:R]->(b) WHERE r.t MATCH 'a' RETURN a",
        "'r' is a relationship",
    ),
    (
        "MATCH (a)-[r:R]->(b@o) WHERE b.t MATCH 'a' RETURN a",
        "'b' reads @o",
    ),
];

#[test]
fn a_statement_no_engine_runs_is_refused_for_its_shape() {
    for (sql, words) in REFUSED {
        let text = refusal(sql).unwrap_or_else(|| panic!("{sql}: not refused"));
        assert!(text.contains(words), "{sql}: {text}");
    }
}

/// An `EXPLAIN` answers the refusal of the read it carries.
#[test]
fn an_explain_is_refused_as_its_read_is() {
    let reads = REFUSED
        .iter()
        .filter(|(sql, _)| ["SELECT", "MATCH"].iter().any(|kind| sql.starts_with(kind)));
    for (sql, _) in reads {
        assert_eq!(refusal(&format!("EXPLAIN {sql}")), refusal(sql), "{sql}");
    }
}

/// The controls: near each refused shape, one that runs — and what only a
/// run can refuse, a parameter or an index included.
#[test]
fn a_statement_some_execution_runs_is_not_refused() {
    for sql in [
        "SELECT * FROM d WHERE vector NEAR_FUSED [$v, $w] AND x = 1",
        "SELECT * FROM d WHERE vector NEAR $v AND vector SPARSE_NEAR $unbound",
        "SELECT * FROM d WHERE vector NEAR $v AND t MATCH 'a'",
        "SELECT * FROM d WHERE t MATCH 'a' OR t MATCH 'b'",
        "LET s = 1.0 SELECT * FROM d WHERE similarity(vector, $v) > 0.5 AND vector NEAR $v",
        // The first SELECT evaluates the LET; an operand's search does not.
        "LET s = 1.0 SELECT * FROM d UNION SELECT * FROM d WHERE vector SPARSE_NEAR $s",
        "SELECT c, COUNT(*) FROM d GROUP BY c",
        "SELECT c FROM d WHERE vector NEAR $v GROUP BY c",
        // Groups without an aggregate function, over a table and over a JOIN.
        "SELECT c FROM d GROUP BY c",
        "SELECT c, ROW_NUMBER() OVER (ORDER BY c) AS r FROM d GROUP BY c",
        "SELECT d.c FROM d JOIN o ON d.id = o.id GROUP BY d.c HAVING COUNT(*) > 1",
        "SELECT * FROM d JOIN o USING (id) WHERE o.t MATCH 'a' AND d.t MATCH 'b'",
        // The base read of a RIGHT JOIN searches nothing.
        "LET s = 1.0 SELECT * FROM d RIGHT JOIN o ON d.id = o.id WHERE vector SPARSE_NEAR $s",
        "SELECT * FROM d WHERE x = (SELECT x FROM o)",
        "SELECT * FROM d WHERE x = (SELECT c, MAX(x) FROM o)",
        "UPDATE d SET x = (SELECT MAX(x) FROM o) WHERE x = 1",
        "SELECT EDGES FROM d WHERE source = 1 AND label = 'R'",
        "MATCH (a)-[r:R]->(b@o) WHERE a.t MATCH 'a' AND t MATCH 'b' RETURN a",
        "DROP COLLECTION d",
        "SHOW COLLECTIONS",
    ] {
        assert_eq!(refusal(sql), None, "{sql}");
    }
}

/// Eight levels resolve, a ninth does not, whatever the subqueries read.
#[test]
fn subqueries_nest_eight_deep() {
    let nested = |levels: usize| {
        (0..levels).fold("SELECT * FROM d WHERE x = 1".to_string(), |inner, level| {
            let select = if level + 1 == levels { "*" } else { "MAX(x)" };
            let inner = inner.replace("SELECT * FROM", "SELECT MAX(x) FROM");
            format!("SELECT {select} FROM d WHERE x = ({inner})")
        })
    };
    assert_eq!(refusal(&nested(8)), None);
    let text = refusal(&nested(9)).expect("test: nine levels");
    assert!(
        text.contains("nesting exceeds the maximum depth of 8"),
        "{text}"
    );
}

#[cfg(feature = "persistence")]
#[test]
fn a_bare_match_clause_is_refused_as_its_statement_is() {
    for (sql, words) in REFUSED {
        let query = Parser::parse(sql).expect("test: parse");
        let Some(clause) = query.match_clause.filter(|_| query.let_bindings.is_empty()) else {
            continue;
        };
        let text = ensure_match_runnable(&clause)
            .expect_err("test: refused")
            .to_string();
        assert!(text.contains(words), "{sql}: {text}");
    }
}
