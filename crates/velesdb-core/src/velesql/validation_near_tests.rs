//! V023: a second `vector NEAR`, or one under `NOT`, in a SELECT `WHERE`.

use crate::velesql::{Parser, QueryValidator, ValidationError, ValidationErrorKind};

fn validate(statement: &str) -> Result<(), ValidationError> {
    let query = Parser::parse(statement).unwrap_or_else(|e| panic!("{statement}: {e}"));
    QueryValidator::validate(&query)
}

fn refusal(statement: &str) -> ValidationError {
    validate(statement).expect_err(statement)
}

#[test]
fn test_two_near_are_refused_wherever_they_sit() {
    for statement in [
        "SELECT * FROM docs WHERE vector NEAR $a AND vector NEAR $b LIMIT 5",
        "SELECT * FROM docs WHERE vector NEAR $a AND (category = 'x' OR vector NEAR $b) LIMIT 5",
        "SELECT * FROM docs WHERE vector NEAR $a AND vector NEAR $b LIMIT 5 USING FUSION (strategy = 'rrf')",
        "SELECT category, COUNT(*) FROM docs WHERE vector NEAR $a AND vector NEAR $b GROUP BY category",
        "SELECT * FROM docs UNION SELECT * FROM docs WHERE vector NEAR $a AND vector NEAR $b",
    ] {
        let err = refusal(statement);
        assert_eq!(err.kind, ValidationErrorKind::UnrankableNear, "{statement}");
        assert_eq!(err.kind.code(), "V023");
        assert!(err.suggestion.contains("NEAR_FUSED"), "{statement}: {err}");
    }
}

/// Two `NEAR` joined by `OR` keep the code they always had; its hint used to
/// say "use AND", which is the statement `V023` refuses.
#[test]
fn test_two_near_joined_by_or_keep_v001_and_name_the_fused_form() {
    for statement in [
        "SELECT * FROM docs WHERE vector NEAR $a OR vector NEAR $b LIMIT 5",
        "SELECT * FROM docs WHERE category = 'x' AND (vector NEAR $a OR vector NEAR $b) LIMIT 5",
    ] {
        let err = refusal(statement);
        assert_eq!(
            err.kind,
            ValidationErrorKind::MultipleSimilarity,
            "{statement}"
        );
        assert!(err.suggestion.contains("NEAR_FUSED"), "{statement}: {err}");
        assert!(
            !err.suggestion.contains("AND instead"),
            "{statement}: {err}"
        );
    }
    let similarity = refusal(
        "SELECT * FROM docs WHERE similarity(vector, $a) > 0.5 OR similarity(vector, $b) > 0.5",
    );
    assert_eq!(similarity.kind, ValidationErrorKind::MultipleSimilarity);
    assert!(similarity.suggestion.contains("similarity()"));
}

#[test]
fn test_a_near_under_not_is_refused() {
    for statement in [
        "SELECT * FROM docs WHERE NOT (vector NEAR $a) LIMIT 5",
        "SELECT * FROM docs WHERE NOT (vector NEAR $a AND category = 'x') LIMIT 5",
        "SELECT * FROM docs WHERE category = 'x' AND NOT (vector NEAR $a OR year > 2020) LIMIT 5",
    ] {
        let err = refusal(statement);
        assert_eq!(err.kind, ValidationErrorKind::UnrankableNear, "{statement}");
        assert!(
            err.fragment.contains("NOT (vector NEAR"),
            "{statement}: {err}"
        );
    }
}

#[test]
fn test_the_statement_an_explain_carries_is_validated() {
    let err = refusal("EXPLAIN SELECT * FROM docs WHERE vector NEAR $a AND vector NEAR $b LIMIT 5");
    assert_eq!(err.kind, ValidationErrorKind::UnrankableNear);

    let nested = refusal("EXPLAIN SELECT * FROM docs WHERE NOT (vector NEAR $a) LIMIT 5");
    assert_eq!(nested.kind, ValidationErrorKind::UnrankableNear);

    validate("EXPLAIN SELECT * FROM docs WHERE vector NEAR $a LIMIT 5")
        .expect("a statement that validates still explains");
}

#[test]
fn test_one_near_keeps_every_shape_it_ran_in() {
    for statement in [
        "SELECT * FROM docs WHERE vector NEAR $a LIMIT 5",
        "SELECT * FROM docs WHERE vector NEAR $a AND category = 'x' LIMIT 5",
        "SELECT * FROM docs WHERE vector NEAR $a OR category = 'x' LIMIT 5",
        "SELECT * FROM docs WHERE vector NEAR $a AND NOT (category = 'x') LIMIT 5",
        "SELECT * FROM docs WHERE vector NEAR $a AND similarity(vector, $b) > 0.5 LIMIT 5",
        "SELECT * FROM docs WHERE vector NEAR_FUSED [$a, $b] USING FUSION 'rrf' LIMIT 5",
    ] {
        validate(statement).unwrap_or_else(|e| panic!("{statement}: {e}"));
    }
}
