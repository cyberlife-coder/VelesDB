use super::match_near;
use crate::velesql::{Parser, QueryValidator, ValidationErrorKind, VectorExpr};

fn clause(statement: &str) -> crate::velesql::MatchClause {
    Parser::parse(statement)
        .unwrap_or_else(|err| panic!("test: `{statement}` parses: {err:?}"))
        .match_clause
        .unwrap_or_else(|| panic!("test: `{statement}` is a MATCH"))
}

#[test]
fn test_an_and_required_near_over_one_node_is_the_ranking_vector() {
    for statement in [
        "MATCH (d:Doc) WHERE vector NEAR $q RETURN d LIMIT 5",
        "MATCH (d:Doc) WHERE d.category = 'tech' AND vector NEAR $q RETURN d",
        "MATCH (d) WHERE (vector NEAR $q) AND d.title MATCH 'alpha' RETURN d",
        "MATCH (:Doc) WHERE vector NEAR $q RETURN * LIMIT 2",
    ] {
        let clause = clause(statement);
        assert_eq!(
            match_near(&clause),
            Ok(Some(&VectorExpr::Parameter("q".to_string()))),
            "{statement}"
        );
        assert_eq!(QueryValidator::validate_match_clause(&clause), Ok(()));
    }
}

#[test]
fn test_a_match_without_a_vector_predicate_ranks_by_none() {
    for statement in [
        "MATCH (d:Doc) RETURN d",
        "MATCH (d:Doc) WHERE d.year > 2020 RETURN d",
        "MATCH (a)-[:KNOWS]->(b) WHERE similarity(b.embedding, $q) > 0.5 RETURN b",
        "MATCH (d) WHERE d.title MATCH 'alpha' RETURN d",
    ] {
        assert_eq!(match_near(&clause(statement)), Ok(None), "{statement}");
    }
}

#[test]
fn test_every_other_vector_or_graph_predicate_is_v021() {
    let refused = [
        (
            "MATCH (d:Doc) WHERE vector NEAR $q OR d.year > 2020 RETURN d",
            "under OR / NOT",
        ),
        (
            "MATCH (d:Doc) WHERE NOT (vector NEAR $q) RETURN d",
            "under OR / NOT",
        ),
        (
            "MATCH (d:Doc) WHERE vector NEAR $a AND vector NEAR $b RETURN d",
            "2 vector NEAR",
        ),
        (
            "MATCH (a)-[:KNOWS]->(b) WHERE vector NEAR $q RETURN b",
            "relationship",
        ),
        (
            "MATCH (d:Doc) WHERE vector NEAR $q AND similarity(d.embedding, $q) > 0.5 RETURN d",
            "beside similarity()",
        ),
        (
            "MATCH (d:Doc) WHERE vector NEAR_FUSED [$a, $b] USING FUSION 'rrf' RETURN d",
            "NEAR_FUSED",
        ),
        (
            "MATCH (d:Doc) WHERE vector SPARSE_NEAR $s RETURN d",
            "SPARSE_NEAR",
        ),
        (
            "MATCH (d:Doc) WHERE MATCH (d)-[:CITES]->(e) RETURN d",
            "MATCH (...) predicate",
        ),
    ];
    for (statement, fragment) in refused {
        let clause = clause(statement);
        let err = match match_near(&clause) {
            Err(err) => err,
            Ok(near) => panic!("`{statement}` must be refused, ranks by {near:?}"),
        };
        assert_eq!(err.kind, ValidationErrorKind::UnsupportedMatchPredicate);
        assert_eq!(err.kind.code(), "V021");
        assert!(err.fragment.contains(fragment), "{statement}: {err}");
        assert!(
            err.suggestion.contains("similarity(alias.field, $q)"),
            "{statement}: {err}"
        );
        assert_eq!(
            QueryValidator::validate_match_clause(&clause),
            Err(err),
            "{statement}: the validator applies the same rule"
        );
    }
}
