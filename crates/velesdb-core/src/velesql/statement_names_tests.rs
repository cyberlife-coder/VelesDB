//! Tests for `statement_names`: what a resolved statement holds. What it
//! answers is `tests/velesql_statement_names.rs`'s.

use super::resolve_names;
use crate::velesql::{Parser, Query};

/// `sql` resolved, beside `same` as the parser reads it: the two are one
/// statement but for `from_alias`, which resolving leaves as written.
fn resolves_to(sql: &str, same: &str) {
    let written = Parser::parse(sql).expect("test: parse");
    let resolved = resolve_names(&written).into_owned();
    let unaliased = |mut query: Query| {
        query.select.from_alias.clear();
        for (_, operand) in query.compound.iter_mut().flat_map(|c| &mut c.operations) {
            operand.from_alias.clear();
        }
        query
    };
    let same = Parser::parse(same).expect("test: parse");
    assert_eq!(unaliased(resolved), unaliased(same), "{sql}");
}

#[test]
fn a_table_reads_its_own_columns() {
    resolves_to(
        "SELECT d.a, d.b AS c, a FROM t d WHERE d.a = 1 AND NOT (d.b > 2 OR d.c IS NULL) \
         ORDER BY d.a, similarity(d.emb, $v)",
        r#"SELECT a AS "d.a", b AS c, a FROM t WHERE a = 1 AND NOT (b > 2 OR c IS NULL)
           ORDER BY a, similarity(emb, $v)"#,
    );
}

#[test]
fn a_group_keeps_its_written_name() {
    resolves_to(
        "SELECT a, d.b, SUM(d.x), SUM(d.y) AS s, RANK() OVER (ORDER BY a) AS r FROM t d \
         GROUP BY d.a HAVING SUM(d.x) > 1 ORDER BY a, SUM(d.x)",
        r#"SELECT d.a AS a, d.b, SUM(x) AS "sum_d.x", SUM(y) AS s, RANK() OVER (ORDER BY d.a) AS r
           FROM t GROUP BY d.a HAVING SUM(x) > 1 ORDER BY d.a, SUM(x)"#,
    );
}

/// An ORDER BY name that is an aggregate's output is that output, although a
/// `GROUP BY` column has the same bare name.
#[test]
fn an_aggregates_output_name_is_not_a_group() {
    resolves_to(
        "SELECT COUNT(*) AS a FROM t d GROUP BY d.a ORDER BY a",
        "SELECT COUNT(*) AS a FROM t GROUP BY d.a ORDER BY a",
    );
}

/// The name a resolved column has is the row's own, whatever it spells.
#[test]
fn a_nested_field_named_like_the_alias_is_read_once() {
    resolves_to(
        "SELECT d.d.x AS x FROM t d WHERE d.d.x = 1",
        "SELECT d.x AS x FROM t WHERE d.x = 1",
    );
}

/// `similarity` orders a window by the search score: a column of that name
/// is not taken for it.
#[test]
fn a_qualified_similarity_column_is_not_the_score() {
    let sql = "SELECT a, RANK() OVER (ORDER BY d.similarity) AS r FROM t d";
    resolves_to(sql, sql);
}

/// A compound's ORDER BY reads the first operand's columns, under the names
/// it outputs them.
#[test]
fn a_compounds_order_by_reads_the_first_operand() {
    for order in ["d.a", "a"] {
        resolves_to(
            &format!("SELECT d.a FROM t d UNION SELECT e.b FROM u e ORDER BY {order}"),
            r#"SELECT a AS "d.a" FROM t UNION SELECT b AS "e.b" FROM u ORDER BY d.a"#,
        );
    }
}

/// In a JOIN every name but a bare one of the WHERE stays as written, and
/// the FROM point's own vector is the row's.
#[test]
fn a_join_qualifies_the_bare_names_of_its_where() {
    resolves_to(
        "SELECT x, d.x, o.x FROM t d JOIN u o ON d.id = o.id \
         WHERE x = 1 AND o.x = 2 AND meta.x = 3 AND vector NEAR $v \
         ORDER BY x, similarity(d.vector, $v)",
        "SELECT x, d.x, o.x FROM t d JOIN u o ON d.id = o.id \
         WHERE d.x = 1 AND o.x = 2 AND d.meta.x = 3 AND vector NEAR $v \
         ORDER BY x, similarity(vector, $v)",
    );
}
