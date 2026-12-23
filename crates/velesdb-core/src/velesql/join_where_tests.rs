use super::*;
use crate::velesql::Parser;

/// The WHERE the base read of `FROM docs AS d JOIN o` answers, under `kind`.
fn base_read(kind: &str, condition: &str) -> Option<Condition> {
    let sql = format!("SELECT * FROM docs AS d {kind} JOIN o ON d.id = o.id WHERE {condition}");
    let select = Parser::parse(&sql).expect("test: parse").select;
    let condition = resolve_join_text_matches(&select).expect("test: sides");
    let analysis = analyze_join_where(&select, condition.as_ref());
    base_where(&select, condition.as_ref(), &analysis)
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
