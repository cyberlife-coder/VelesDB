//! The tests of what the joined rows answer need `persistence`, as the
//! fields of [`JoinWhere`] they read do.

use super::*;
use crate::velesql::Parser;

/// The split of a WHERE of `FROM docs AS d JOIN o`, under `kind`.
fn split(kind: &str, condition: &str) -> JoinWhere {
    let sql = format!("SELECT * FROM docs AS d {kind} JOIN o ON d.id = o.id WHERE {condition}");
    let select = Parser::parse(&sql).expect("test: parse").select;
    let condition = resolve_join_text_matches(&select).expect("test: sides");
    JoinWhere::split(&select, condition.as_ref()).expect("test: split")
}

/// The WHERE its base read answers.
fn base_read(kind: &str, condition: &str) -> Option<Condition> {
    split(kind, condition).base
}

fn where_of(condition: &str) -> Option<Condition> {
    let sql = format!("SELECT * FROM d WHERE {condition}");
    Parser::parse(&sql)
        .expect("test: parse")
        .select
        .where_clause
}

#[test]
fn the_base_read_keeps_the_predicates_on_the_base_alone() {
    for (written, kept) in [
        ("d.x = 1 AND o.y = 2", "x = 1"),
        ("o.y = 2 AND d.x = 1", "x = 1"),
        ("d.x = 1 AND vector NEAR $v", "x = 1 AND vector NEAR $v"),
        ("(d.x = 1 AND o.y = 2) AND d.z = 3", "(x = 1) AND z = 3"),
        ("d.x = 1 AND (d.x = 2 OR o.y = 2)", "x = 1"),
        ("NOT (d.x = 1) AND NOT (o.y = 2)", "NOT (x = 1)"),
        ("d.t MATCH 'a' AND o.t MATCH 'b'", "t MATCH 'a'"),
    ] {
        for kind in ["INNER", "LEFT"] {
            assert_eq!(
                base_read(kind, written),
                where_of(kept),
                "{kind}: {written}"
            );
        }
    }
}

#[test]
fn the_base_read_keeps_nothing_the_joined_rows_answer() {
    assert_eq!(base_read("INNER", "o.y = 2 AND (o.z = 3)"), None);
    // An unmatched joined point exists only once every base row was read.
    for kind in ["RIGHT", "FULL"] {
        assert_eq!(base_read(kind, "d.x = 1"), None, "{kind}");
    }
}

/// A search on the base side and a text `MATCH` on it are the base read's
/// under every join, and need a base row; column predicates beside them keep
/// their own side.
#[cfg(feature = "persistence")]
#[test]
fn a_base_search_is_the_base_reads_under_every_join() {
    for (written, searched, others) in [
        ("vector NEAR $v AND d.x = 1", "vector NEAR $v", "d.x = 1"),
        (
            "o.y = 2 AND (vector SPARSE_NEAR $s)",
            "(vector SPARSE_NEAR $s)",
            "o.y = 2",
        ),
        (
            "similarity(d.emb, $v) > 0.5 AND d.x IS NULL",
            "similarity(emb, $v) > 0.5",
            "d.x IS NULL",
        ),
        ("d.t MATCH 'a' AND d.x = 1", "t MATCH 'a'", "d.x = 1"),
        (
            "(vector NEAR $v OR d.x = 2) AND o.t MATCH 'a'",
            "(vector NEAR $v OR x = 2)",
            "o.t MATCH 'a'",
        ),
    ] {
        for kind in ["RIGHT", "FULL"] {
            let split = split(kind, written);
            assert_eq!(split.base, where_of(searched), "{kind}: {written}");
            assert_eq!(
                split.joined,
                where_of(others).into_iter().collect::<Vec<_>>()
            );
            assert!(split.needs_base_row, "{kind}: {written}");
        }
    }
    // Neither a column predicate nor a `MATCH` under OR searches the base.
    for written in ["d.x = 1", "d.t MATCH 'a' OR d.x = 1", "o.t MATCH 'a'"] {
        let split = split("RIGHT", written);
        assert_eq!(
            (split.base, split.needs_base_row),
            (None, false),
            "{written}"
        );
    }
}

/// A search a missing base row would satisfy, ANDed with one it cannot.
#[cfg(feature = "persistence")]
#[test]
fn one_search_that_rejects_a_missing_base_row_is_enough() {
    for kind in ["RIGHT", "FULL"] {
        let split = split(kind, "(vector NEAR $v OR d.x IS NULL) AND d.t MATCH 'a'");
        assert_eq!(
            split.base,
            where_of("(vector NEAR $v OR x IS NULL) AND t MATCH 'a'")
        );
        assert!(split.needs_base_row, "{kind}");
    }
}

/// A threshold on a joined side's field reads the joined row, and is not
/// pushed below the join, where no evaluator scores it.
#[cfg(feature = "persistence")]
#[test]
fn a_joined_sides_similarity_holds_on_the_joined_row() {
    for kind in ["INNER", "LEFT", "RIGHT", "FULL"] {
        for written in [
            "similarity(o.emb, $v) > 0.5",
            "similarity(o.emb, $v) > 0.5 OR d.x = 1",
        ] {
            let split = split(kind, written);
            assert_eq!(split.base, None, "{kind}: {written}");
            assert_eq!(split.joined.len(), 1, "{kind}: {written}");
            assert!(split.pushed.is_empty(), "{kind}: {written}");
        }
    }
}

/// Without a base row every base column is `null`: only `IS NULL` holds.
#[test]
fn a_missing_base_row_is_judged_three_valued() {
    for (condition, held) in [
        ("x = 1", None),
        ("similarity(vector, $v) > 0.5", None),
        ("x IS NULL", Some(true)),
        ("x IS NOT NULL", Some(false)),
        ("NOT (x IS NULL)", Some(false)),
        ("NOT (x = 1)", None),
        ("x = 1 OR x IS NULL", Some(true)),
        ("x IS NULL OR x = 1", Some(true)),
        ("x = 1 OR x IS NOT NULL", None),
        ("y IS NOT NULL OR x IS NOT NULL", Some(false)),
        ("x = 1 AND x IS NULL", None),
        ("x = 1 AND x IS NOT NULL", Some(false)),
        ("x IS NOT NULL AND x = 1", Some(false)),
        ("y IS NULL AND x IS NULL", Some(true)),
        // A missing row is in no set of rows.
        ("t MATCH 'a'", Some(false)),
        ("NOT (t MATCH 'a')", Some(true)),
        ("MATCH (d)-[:R]->(y)", Some(false)),
        ("x = 1 OR NOT MATCH (d)-[:R]->(y)", Some(true)),
    ] {
        let condition_ast = where_of(condition).expect("test: where");
        assert_eq!(without_base_row(&condition_ast), held, "{condition}");
    }
}

#[test]
fn a_text_match_reads_the_side_its_qualifier_names() {
    let sql = "SELECT * FROM d AS a JOIN o ON a.id = o.id";
    let select = Parser::parse(sql).expect("test: parse").select;
    let sides = JoinSides::of(&select);
    let side = |column: &str| {
        sides.side_of(&MatchCondition {
            column: column.to_string(),
            query: "q".to_string(),
        })
    };
    assert_eq!(side("t").expect("test: base"), JoinSides::BASE);
    assert_eq!(side("a.t").expect("test: alias"), JoinSides::BASE);
    assert_eq!(side("o.t").expect("test: joined"), 1);
    assert_eq!(sides.name(1), "o");
    let refused = side("d.t").expect_err("test: an aliased table's own name");
    assert!(refused
        .to_string()
        .contains("'d' names no side (the sides are: a, o)"));
}
