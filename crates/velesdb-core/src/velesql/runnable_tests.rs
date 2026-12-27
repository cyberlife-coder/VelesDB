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
    // LET beside an aggregate over a search, or on a MATCH.
    (
        "LET s = 1.0 SELECT COUNT(*) FROM d WHERE vector SPARSE_NEAR $s",
        "beside an aggregate over a SPARSE_NEAR",
    ),
    (
        "LET s = 1.0 SELECT MAX(x) FROM d WHERE vector NEAR_FUSED [$v, $w]",
        "beside an aggregate over a NEAR_FUSED",
    ),
    (
        "LET s = 1.0 SELECT c, COUNT(*) FROM d WHERE NOT (similarity(vector, $v) > 0.5) GROUP BY c",
        "beside an aggregate over an exhaustive similarity() scan",
    ),
    (
        "LET s = 1.0 MATCH (a)-[:R]->(b) RETURN a",
        "not supported with MATCH queries",
    ),
    // The search of a JOIN's base read, whatever the type of the JOIN.
    (
        "LET s = 1.0 SELECT COUNT(*) FROM d RIGHT JOIN o ON d.id = o.id WHERE vector SPARSE_NEAR $s",
        "beside an aggregate over a SPARSE_NEAR",
    ),
    (
        "SELECT * FROM d FULL JOIN o ON d.id = o.id \
         WHERE vector SPARSE_NEAR $s AND o.x = 1 AND vector SPARSE_NEAR $s",
        "2 SPARSE_NEAR clauses",
    ),
    // A joined side's own vector, in a filter, a sort, an aggregate, and the
    // sort of a compound.
    (
        "SELECT * FROM d JOIN o ON d.id = o.id WHERE NOT (similarity(o.vector, $v) > 0.5) OR d.x = 1",
        "similarity(o.vector, ...) compares the own vector of a point of 'o'",
    ),
    (
        "SELECT COUNT(*) FROM d JOIN o AS s ON d.id = s.id WHERE similarity(s.vector, $v) > 0.5",
        "the own vector of a point of 's'",
    ),
    (
        "SELECT * FROM d FULL JOIN o ON d.id = o.id ORDER BY d.x, similarity(o.vector, $v) DESC",
        "the own vector of a point of 'o'",
    ),
    (
        "SELECT * FROM d JOIN o ON d.id = o.id UNION SELECT * FROM d ORDER BY similarity(o.vector, $v)",
        "the own vector of a point of 'o'",
    ),
    // A score nothing computes: a joined side's threshold ranks no base row.
    (
        "SELECT similarity() FROM d JOIN o ON d.id = o.id WHERE similarity(o.emb, $v) > 0.5",
        "[V006]",
    ),
    (
        "SELECT * FROM d RIGHT JOIN o ON d.id = o.id \
         WHERE similarity(o.emb, $v) > 0.5 ORDER BY similarity() DESC",
        "[V006]",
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
    // Two sides of the JOINs under one name, their collections' or not.
    (
        "SELECT * FROM d JOIN d ON d.boss = d.id",
        "two sides of a JOIN are named 'd'",
    ),
    (
        "SELECT * FROM d x LEFT JOIN o x ON x.id = x.id",
        "two sides of a JOIN are named 'x'",
    ),
    (
        "SELECT * FROM d AS o RIGHT JOIN o ON o.id = o.k",
        "give 'o' an alias of its own (JOIN o AS other)",
    ),
    (
        "SELECT * FROM d JOIN o ON d.id = o.id FULL JOIN p AS o ON d.id = o.id",
        "give 'p' an alias of its own (JOIN p AS other)",
    ),
    (
        "SELECT * FROM d x JOIN o ON x.id = o.id JOIN o ON o.k = o.id",
        "two sides of a JOIN are named 'o'",
    ),
    (
        "SELECT x FROM d UNION SELECT x FROM d JOIN d USING (id)",
        "two sides of a JOIN are named 'd'",
    ),
    // An ON that names an earlier side where it means the joined one.
    (
        "SELECT * FROM d JOIN d AS m ON d.boss = d.id",
        "the ON of 'd AS m' names 'd', an earlier side, and no column of 'm'",
    ),
    (
        "SELECT * FROM o AS d JOIN o ON d.k = o.id LEFT JOIN d AS m ON d.k = o.id",
        "the ON of 'd AS m' names 'd', an earlier side, and no column of 'm'",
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
    // What a node holds outside its payload is read through its alias.
    (
        "MATCH (a:P) WHERE a.x = 1 OR NOT (zz.t MATCH 'a') RETURN a",
        "'zz' names no node of the pattern (the nodes are: a)",
    ),
    (
        "MATCH (a)-[:R]->(b)-[:R*1..2]->(c) WHERE zz.t MATCH 'a' RETURN a",
        "'zz' names no node of the pattern (the nodes are: a, b, c)",
    ),
    (
        "MATCH (:P) WHERE zz.t MATCH 'a' RETURN *",
        "'zz' names no node of the pattern (no node has an alias)",
    ),
    (
        "MATCH (a)-[:R]->(b) WHERE similarity(zz.emb, $v) > 0.5 RETURN a",
        "'zz' names no node of the pattern (the nodes are: a, b)",
    ),
    (
        "MATCH (a)-[r:R]->(b) WHERE similarity(r.emb, $v) > 0.5 RETURN a",
        "'r' names no node of the pattern (the nodes are: a, b)",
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
        "LET s = 1.0 SELECT * FROM d WHERE vector SPARSE_NEAR $s",
        "LET s = 1.0 SELECT c, COUNT(*) FROM d WHERE vector NEAR_FUSED [$v, $w] GROUP BY c",
        "LET s = 1.0 SELECT * FROM d RIGHT JOIN o ON d.id = o.id WHERE NOT (similarity(vector, $v) > 0.5)",
        // The first SELECT evaluates the LET; an operand's search does not.
        "LET s = 1.0 SELECT * FROM d UNION SELECT * FROM d WHERE vector SPARSE_NEAR $s",
        "SELECT c, COUNT(*) FROM d GROUP BY c",
        "SELECT c FROM d WHERE vector NEAR $v GROUP BY c",
        // Groups without an aggregate function, over a table and over a JOIN.
        "SELECT c FROM d GROUP BY c",
        "SELECT c, ROW_NUMBER() OVER (ORDER BY c) AS r FROM d GROUP BY c",
        "SELECT d.c FROM d JOIN o ON d.id = o.id GROUP BY d.c HAVING COUNT(*) > 1",
        "SELECT * FROM d JOIN o USING (id) WHERE o.t MATCH 'a' AND d.t MATCH 'b'",
        // Each side under a name of its own, one collection read twice.
        "SELECT * FROM d JOIN d AS m ON d.boss = m.id JOIN d AS n ON m.boss = n.id",
        // The joined table by its own name, which no earlier side has.
        "SELECT * FROM d AS a JOIN d AS m ON d.boss = a.id",
        "SELECT * FROM d AS o JOIN o AS d ON d.id = o.id UNION SELECT * FROM o JOIN d USING (id)",
        "SELECT similarity() FROM d RIGHT JOIN o ON d.id = o.id WHERE vector NEAR $v",
        "LET s = 1.0 SELECT * FROM d LEFT JOIN o ON d.id = o.id WHERE similarity(o.emb, $v) < 0.5",
        "SELECT * FROM d JOIN o ON d.id = o.id WHERE similarity(d.vector, $v) > 0.5 ORDER BY similarity(o.meta.vector, $v)",
        // On a table `o` qualifies nothing: a payload path.
        "SELECT * FROM d ORDER BY similarity(o.vector, $v)",
        "SELECT * FROM d WHERE x = (SELECT x FROM o)",
        "SELECT * FROM d WHERE x = (SELECT c, MAX(x) FROM o)",
        "UPDATE d SET x = (SELECT MAX(x) FROM o) WHERE x = 1",
        "SELECT EDGES FROM d WHERE source = 1 AND label = 'R'",
        "MATCH (a)-[r:R]->(b@o) WHERE a.t MATCH 'a' AND t MATCH 'b' RETURN a",
        "MATCH (a)-[:R]->(c) WHERE c.t MATCH 'a' AND similarity(c.emb, $v) > 0.5 RETURN a",
        // A payload path: `meta` is a field, as `zz` may be.
        "MATCH (a) WHERE meta.t = 'a' AND zz.t IS NULL RETURN a",
        "DROP COLLECTION d",
        "SHOW COLLECTIONS",
    ] {
        assert_eq!(refusal(sql), None, "{sql}");
    }
}

const JOIN_TYPES: [&str; 4] = ["INNER", "LEFT", "RIGHT", "FULL"];

fn joined(kind: &str, condition: &str) -> String {
    format!("SELECT * FROM d {kind} JOIN o ON d.id = o.id WHERE {condition}")
}

/// A vector predicate is decided on the base rows: one that a predicate of
/// another side could make true, or a missing base row, is refused under
/// every JOIN that can.
#[test]
fn a_vector_predicate_the_base_side_cannot_decide_is_refused() {
    let words = "a vector predicate of a JOIN is decided on the FROM side";
    for condition in [
        "vector NEAR $v OR o.x = 1",
        "vector SPARSE_NEAR $s OR o.x = 1",
        "vector NEAR_FUSED [$v, $w] OR o.x = 1",
        "similarity(vector, $v) > 0.5 OR o.x = 1",
        "similarity(emb, $v) > 0.5 OR o.t MATCH 'a'",
        "NOT (similarity(vector, $v) > 0.5 AND o.x = 1)",
        "d.x = 1 AND (vector NEAR $v OR (o.x = 1 AND d.x = 2))",
    ] {
        for kind in JOIN_TYPES {
            let sql = joined(kind, condition);
            let text = refusal(&sql).unwrap_or_else(|| panic!("{sql}: not refused"));
            assert!(text.contains(words), "{sql}: {text}");
        }
    }
    for condition in [
        "vector NEAR $v OR d.x IS NULL",
        "similarity(vector, $v) > 0.5 OR x IS NULL",
        "NOT (similarity(vector, $v) > 0.5 AND d.x IS NOT NULL)",
        "similarity(vector, $v) > 0.5 OR NOT (d.t MATCH 'a')",
        "similarity(vector, $v) > 0.5 OR NOT MATCH (d)-[:R]->(n)",
    ] {
        for kind in ["RIGHT", "FULL"] {
            let text = refusal(&joined(kind, condition)).expect(condition);
            assert!(text.contains(words), "{kind}: {condition}: {text}");
            assert!(
                text.contains("an IS NULL or a negated MATCH (text or graph) that a missing"),
                "{kind}: {condition}: {text}"
            );
        }
        for kind in ["INNER", "LEFT"] {
            assert_eq!(
                refusal(&joined(kind, condition)),
                None,
                "{kind}: {condition}"
            );
        }
    }
}

#[test]
fn a_vector_predicate_the_base_side_decides_runs_under_every_join() {
    for condition in [
        "vector NEAR $v AND (o.x = 1 OR d.x = 1)",
        "(vector NEAR $v AND o.x IS NULL)",
        "vector NEAR $v OR d.x = 1",
        "similarity(vector, $v) > 0.5 OR d.x IS NOT NULL",
        "NOT (similarity(vector, $v) > 0.5 OR d.x IS NULL)",
        "vector NEAR $v AND (similarity(vector, $v) > 0.5 OR d.x IS NULL)",
        "similarity(o.emb, $v) > 0.5 OR o.x = 1 OR d.x IS NULL",
        "d.t MATCH 'a' OR o.x = 1",
    ] {
        for kind in JOIN_TYPES {
            assert_eq!(
                refusal(&joined(kind, condition)),
                None,
                "{kind}: {condition}"
            );
        }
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

/// The FROM side's qualifier changes no decision on a statement without a
/// JOIN: `d.vector` is the point's own vector, `d.emb` the field `emb`.
#[test]
fn a_from_side_qualifier_decides_nothing() {
    for sql in [
        "LET q = 1.0 SELECT COUNT(*) FROM docs d WHERE similarity(d.vector, $v) > 0.5",
        "LET q = 1.0 SELECT COUNT(*) FROM docs d WHERE similarity(d.emb, $v) > 0.5",
        "LET q = 1.0 SELECT COUNT(*) FROM docs d WHERE NOT (similarity(d.vector, $v) > 0.5)",
        "SELECT * FROM docs d WHERE d.t MATCH 'a' AND d.t MATCH 'b'",
        "SELECT * FROM docs d WHERE similarity(d.emb, $v) > 0.5 ORDER BY similarity(d.emb, $v)",
    ] {
        let bare = sql.replace("d.", "");
        assert_eq!(refusal(sql), refusal(&bare), "{sql}");
    }
    let refused = "LET q = 1.0 SELECT COUNT(*) FROM docs d WHERE similarity(d.emb, $v) > 0.5";
    assert!(refusal(refused).is_some_and(|text| text.contains("exhaustive")));
    assert_eq!(refusal(&refused.replace("d.emb", "d.vector")), None);
}

/// An AST built by hand may hold a SELECT beside a statement of another kind.
/// Each is checked, and run, as the kind it is, so the pair is refused: the
/// SELECT would run unchecked.
#[test]
fn a_select_beside_a_statement_of_another_kind_is_refused() {
    for other in [
        "DELETE FROM docs WHERE id = 1",
        "SELECT EDGES FROM docs",
        "DESCRIBE COLLECTION docs",
        "DROP COLLECTION docs",
        "FLUSH",
    ] {
        let mut query = Parser::parse(other).expect("test: parses");
        assert!(ensure_runnable(&query).is_ok(), "{other}");
        let select = "SELECT * FROM docs AS d WHERE MATCH (z)-[:R]->(d)";
        query.select = Parser::parse(select).expect("test: parses").select;
        let refusal = ensure_runnable(&query).expect_err(other).to_string();
        assert!(refusal.contains("one statement"), "{other}: {refusal}");
        // What a caller sets on the SELECT beside, with no FROM, is no SELECT.
        query.select = SelectStatement::empty();
        query.select.limit = Some(5);
        assert!(ensure_runnable(&query).is_ok(), "{other}");
    }
}
