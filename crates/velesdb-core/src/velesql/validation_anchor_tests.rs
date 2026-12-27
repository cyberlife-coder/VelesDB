//! Tests for the V011 MATCH anchor rule — explicit and implicit binding
//! with guards G1 (declared alias in non-anchor position), G2 (alias shared
//! across graph predicates), and G3 (@collection override on the anchor).

use crate::velesql::{Parser, QueryValidator, ValidationError};

fn validate(sql: &str) -> Result<(), ValidationError> {
    let query = Parser::parse(sql).unwrap_or_else(|e| panic!("{sql} must parse: {e}"));
    QueryValidator::validate(&query)
}

// =============================================================================
// Explicit anchor and bare-FROM precedent (unchanged behavior)
// =============================================================================

#[test]
fn test_explicit_anchor_on_from_alias_accepted() {
    validate("SELECT * FROM docs AS d WHERE MATCH (d)-[:REL]->(x) LIMIT 10")
        .expect("explicit anchor on the FROM alias must validate");
}

#[test]
fn test_bare_from_accepts_any_anchor() {
    validate("SELECT * FROM docs WHERE MATCH (anything)-[:REL]->(x) LIMIT 10")
        .expect("a bare FROM declares no alias and accepts any anchor");
}

#[test]
fn test_missing_anchor_alias_still_rejected() {
    let err = validate("SELECT * FROM docs AS d WHERE MATCH (:Doc)-[:REL]->(x) LIMIT 10")
        .expect_err("an unaliased first node must stay rejected");
    assert!(
        err.to_string().contains("alias on the first node"),
        "error must explain the missing anchor alias, got: {err}"
    );
}

// =============================================================================
// Implicit anchor: no pattern alias matches a declared alias
// =============================================================================

#[test]
fn test_implicit_anchor_accepted_when_no_alias_matches() {
    validate("SELECT * FROM docs AS d WHERE MATCH (z)-[:REL]->(autre) LIMIT 10")
        .expect("implicit anchor must validate when no pattern alias matches FROM");
}

#[test]
fn test_flagship_agent_memory_query_validates() {
    // Q1, verbatim: 'ctx' binds implicitly to the agent_memory rows.
    validate(
        "SELECT memory.*, similarity() FROM agent_memory AS memory \
         WHERE vector NEAR $embedding AND MATCH (ctx)-[:RELATES_TO]->(fact) \
         AND session_id = $current_session ORDER BY similarity() DESC LIMIT 10",
    )
    .expect("flagship agent-memory query must validate verbatim");
}

#[test]
fn test_not_match_implicit_anchor_accepted() {
    // NOT MATCH is the exact dual of the positive case.
    validate("SELECT * FROM docs AS d WHERE NOT MATCH (z)-[:REL]->(x) LIMIT 10")
        .expect("implicit anchor under NOT must validate");
}

// =============================================================================
// G1: a declared alias in a non-anchor position forces that anchor
// =============================================================================

#[test]
fn test_g1_from_alias_in_non_anchor_position_rejected() {
    let err = validate("SELECT * FROM a AS x WHERE MATCH (w)-[:R]->(x) LIMIT 10")
        .expect_err("FROM alias 'x' in non-anchor position must be rejected");
    let msg = err.to_string();
    assert!(msg.contains("V011"), "expected V011, got: {msg}");
    assert!(
        msg.contains("MATCH (x)-[:R]->(w)"),
        "suggestion must rewrite the user's pattern re-anchored on 'x', got: {msg}"
    );
}

#[test]
fn test_g1_rejected_under_not() {
    let err = validate("SELECT * FROM a AS x WHERE NOT MATCH (w)-[:R]->(x) LIMIT 10")
        .expect_err("G1 must apply uniformly under NOT");
    assert!(err.to_string().contains("V011"), "expected V011: {err}");
}

// =============================================================================
// A joined side anchors nothing: a predicate walks the FROM collection's graph
// =============================================================================

/// A side is named by its alias, or by its table when it has none; the FROM
/// side's own name and one that names no side anchor the FROM rows.
#[test]
fn test_an_anchor_on_a_joined_side_is_rejected() {
    for (join, anchor) in [
        ("docs AS d JOIN other AS o ON d.k = o.id", "o"),
        ("docs JOIN other AS o ON docs.k = o.id", "o"),
        ("docs AS d LEFT JOIN other ON d.k = other.id", "other"),
        ("docs AS d FULL JOIN docs AS m ON d.k = m.id", "m"),
        ("docs AS d RIGHT JOIN docs ON d.k = docs.id", "docs"),
        (
            "docs AS d JOIN other AS o ON d.k = o.id JOIN third AS t ON o.k = t.id",
            "t",
        ),
    ] {
        let base = if join.starts_with("docs AS d") {
            "d"
        } else {
            "docs"
        };
        for wrap in ["{}", "NOT ({})", "d.x = 1 OR {}", "d.x = 1 AND ({})"] {
            let sql = |anchor: &str| {
                let pattern = format!("MATCH ({anchor})-[:R]->(z)");
                format!(
                    "SELECT * FROM {join} WHERE {}",
                    wrap.replace("{}", &pattern)
                )
            };
            let msg = validate(&sql(anchor)).expect_err(&sql(anchor)).to_string();
            assert!(msg.contains("V011"), "{msg}");
            assert!(
                msg.contains(&format!(
                    "'{anchor}' names a joined side, and a MATCH predicate in SELECT WHERE is \
                     anchored on the FROM collection"
                )),
                "{msg}"
            );
            assert!(msg.contains(&format!("MATCH ({base})-[:R]->(z)")), "{msg}");
            for held in [base, "free"] {
                validate(&sql(held)).unwrap_or_else(|e| panic!("{}: {e}", sql(held)));
            }
        }
    }
}

/// The FROM side's name binds explicitly whether it is an alias or a table:
/// no guard of an implicit anchor applies to it, and a joined table that goes
/// by an alias takes no name from it.
#[test]
fn test_the_from_side_named_by_its_table_is_an_explicit_anchor() {
    for sql in [
        "SELECT * FROM c JOIN d AS o ON c.k = o.id WHERE MATCH (c)-[:R]->(o)",
        "SELECT * FROM c JOIN d AS o ON c.k = o.id \
         WHERE MATCH (c)-[:R]->(x) AND MATCH (c)-[:S]->(y)",
        "SELECT * FROM c JOIN c AS m ON c.k = m.id WHERE MATCH (c)-[:R]->(x)",
    ] {
        validate(sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
}

/// Two sides under one name: the refusal says to alias one, not to anchor the
/// pattern on the name it is anchored on.
#[test]
fn test_two_sides_under_the_anchor_s_name_are_refused_for_their_name() {
    for sql in [
        "SELECT * FROM c JOIN c ON c.k = c.id WHERE MATCH (c)-[:R]->(x)",
        "SELECT * FROM c AS d JOIN d ON d.k = d.id WHERE MATCH (d)-[:R]->(x)",
    ] {
        let query = Parser::parse(sql).expect("test: parses");
        let msg = crate::velesql::ensure_runnable(&query)
            .expect_err(sql)
            .to_string();
        assert!(
            msg.contains("two sides of a JOIN are named"),
            "{sql}: {msg}"
        );
    }
}

/// A joined alias elsewhere in the pattern: accepted after the FROM alias,
/// where it names a node of the pattern, and refused by G1 otherwise, without
/// the advice to anchor on it.
#[test]
fn test_a_joined_alias_past_the_anchor() {
    let from = "SELECT * FROM docs AS d JOIN other AS o ON d.k = o.id WHERE";
    validate(&format!("{from} MATCH (d)-[:R]->(o)")).expect("anchored on the FROM alias");
    let msg = validate(&format!("{from} MATCH (z)-[:R]->(o)"))
        .expect_err("G1")
        .to_string();
    assert!(
        msg.contains("V011") && msg.contains("MATCH (d)-[:R]->(o)"),
        "{msg}"
    );
}

// =============================================================================
// G2: implicit anchor shared with another graph predicate is ambiguous
// =============================================================================

#[test]
fn test_g2_shared_alias_across_predicates_rejected_with_chain_hint() {
    let err = validate(
        "SELECT * FROM a AS x \
         WHERE MATCH (m)-[:R]->(f) AND MATCH (f)-[:S]->(g) LIMIT 10",
    )
    .expect_err("implicit anchor 'f' shared across MATCH predicates must be rejected");
    let msg = err.to_string();
    assert!(msg.contains("V011"), "expected V011, got: {msg}");
    assert!(
        msg.contains("chain into a single pattern"),
        "error must hint at chaining the patterns, got: {msg}"
    );
}

#[test]
fn test_g2_disjoint_aliases_across_predicates_accepted() {
    validate(
        "SELECT * FROM a AS x \
         WHERE MATCH (m)-[:R]->(f) AND MATCH (p)-[:S]->(q) LIMIT 10",
    )
    .expect("disjoint implicit anchors must validate");
}

// =============================================================================
// G3: a @collection override on the anchor cannot bind to the FROM rows
// =============================================================================

/// A predicate tests the FROM collection's own graph, so an annotation on any
/// of its nodes — explicit anchor or not — is refused instead of ignored.
#[test]
fn test_an_annotation_anywhere_in_a_predicate_is_rejected() {
    for sql in [
        "SELECT * FROM a AS x WHERE MATCH (x)-[:R]->(y@other) LIMIT 10",
        "SELECT * FROM a AS x WHERE MATCH (x@other)-[:R]->(y) LIMIT 10",
        "SELECT * FROM a WHERE MATCH (p)-[:R]->(:Q@other) LIMIT 10",
    ] {
        let err = validate(sql).expect_err("annotated predicate must be rejected");
        let msg = err.to_string();
        assert!(
            msg.contains("V011") && msg.contains("@other"),
            "{sql}: {msg}"
        );
    }
}

#[test]
fn test_g3_collection_override_on_anchor_rejected() {
    let err = validate("SELECT * FROM a AS x WHERE MATCH (p@other)-[:R]->(y) LIMIT 10")
        .expect_err("@collection anchor outside FROM aliases must be rejected");
    let msg = err.to_string();
    assert!(msg.contains("V011"), "expected V011, got: {msg}");
    assert!(
        msg.contains("@collection"),
        "error must name the @collection override, got: {msg}"
    );
}
