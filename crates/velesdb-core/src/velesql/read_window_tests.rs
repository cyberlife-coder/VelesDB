use crate::velesql::{Parser, Query, QueryValidator};

fn parse(sql: &str) -> Query {
    Parser::parse(sql).unwrap_or_else(|e| panic!("{sql}: {e}"))
}

#[test]
fn a_read_states_its_limit_and_any_other_statement_none() {
    for (sql, stated) in [
        ("SELECT * FROM t", Some(None)),
        ("SELECT * FROM t LIMIT 5", Some(Some(5))),
        (
            "SELECT * FROM a LIMIT 2 UNION SELECT * FROM b LIMIT 7",
            Some(Some(7)),
        ),
        ("MATCH (n) RETURN n.name LIMIT 4", Some(Some(4))),
        ("SELECT EDGES FROM g", Some(None)),
        ("EXPLAIN SELECT * FROM t", None),
        ("SHOW COLLECTIONS", None),
        ("DELETE FROM t WHERE id = 1", None),
    ] {
        assert_eq!(parse(sql).read_limit(), stated, "{sql}");
    }
}

#[test]
fn a_default_limit_never_turns_an_accepted_read_into_a_refusal() {
    for (sql, default) in [
        ("SELECT * FROM t", Some(100)),
        ("SELECT * FROM t OFFSET 200000", Some(100)),
        ("SELECT * FROM t ORDER BY price OFFSET 99950", Some(50)),
        ("SELECT * FROM t ORDER BY price OFFSET 99995", None),
        ("SELECT k, COUNT(*) FROM t GROUP BY k", Some(100)),
        ("SELECT COUNT(*) FROM t", None),
        ("SELECT * FROM t LIMIT 3", None),
        (
            "SELECT * FROM a UNION SELECT * FROM b ORDER BY year OFFSET 99990",
            Some(10),
        ),
        ("MATCH (n) RETURN n.name", Some(100)),
        ("SELECT EDGES FROM g", Some(100)),
        ("EXPLAIN SELECT * FROM t", None),
    ] {
        let mut query = parse(sql);
        let accepted = QueryValidator::validate(&query).is_ok();
        assert_eq!(query.default_read_limit(100), default, "{sql}");
        if let Some(limit) = default {
            query.set_read_limit(limit);
            assert_eq!(query.read_limit(), Some(Some(limit)), "{sql}");
            assert_eq!(QueryValidator::validate(&query).is_ok(), accepted, "{sql}");
        }
    }
}
