//! V022: a `WITH` option is read by the statement, or refused.

use super::validation_with::reads_with_option;
use crate::velesql::{Parser, Query, QueryValidator, ValidationError, ValidationErrorKind};

fn parse(statement: &str) -> Query {
    Parser::parse(statement).unwrap_or_else(|e| panic!("{statement}: {e}"))
}

fn refusal(statement: &str) -> ValidationError {
    QueryValidator::validate(&parse(statement)).expect_err(statement)
}

const NEAR: &str = "SELECT * FROM docs WHERE vector NEAR $v LIMIT 5";
const SCAN: &str = "SELECT * FROM docs WHERE category = 'x' LIMIT 5";
const GROUPED: &str = "SELECT category, COUNT(*) FROM docs GROUP BY category";
const FUSED: &str = "SELECT * FROM docs WHERE vector NEAR_FUSED [$v, $w] LIMIT 5";
const HYBRID: &str = "SELECT * FROM docs WHERE vector NEAR $v AND vector SPARSE_NEAR $s LIMIT 5";
const SPARSE: &str = "SELECT * FROM docs WHERE vector SPARSE_NEAR $s LIMIT 5";
const COUNTED: &str = "SELECT COUNT(*) FROM docs WHERE similarity(vector, $v) > 0.5";

#[test]
fn test_an_option_no_statement_reads_is_refused() {
    for option in [
        "quantization = 'dual'",
        "oversampling = 4",
        "not_an_option = 64",
    ] {
        let statement = format!("{NEAR} WITH ({option})");
        let err = refusal(&statement);
        assert_eq!(err.kind, ValidationErrorKind::InvalidWithOption, "{option}");
        assert_eq!(err.kind.code(), "V022");
        assert!(err.to_string().contains("no statement reads"), "{err}");
    }
}

#[test]
fn test_an_option_of_another_statement_shape_is_refused() {
    for (statement, needs) in [
        (format!("{SCAN} WITH (ef_search = 64)"), "an HNSW search"),
        (format!("{SCAN} WITH (mode = 'fast')"), "an HNSW search"),
        (format!("{SCAN} WITH (rerank = true)"), "an HNSW search"),
        // The fused searches run their dense branches at the configured
        // quality: a recall hint there was dropped.
        (format!("{FUSED} WITH (mode = 'fast')"), "NEAR_FUSED"),
        (format!("{FUSED} WITH (ef_search = 64)"), "NEAR_FUSED"),
        (format!("{HYBRID} WITH (rerank = false)"), "SPARSE_NEAR"),
        // The sparse search reads no search option (`sparse_dispatch.rs`).
        (format!("{SPARSE} WITH (mode = 'accurate')"), "SPARSE_NEAR"),
        // An aggregation over one collection runs no search and no clock.
        (format!("{COUNTED} WITH (ef_search = 64)"), "an aggregation"),
        (format!("{COUNTED} WITH (timeout_ms = 500)"), "time budget"),
        (format!("{GROUPED} WITH (timeout_ms = 500)"), "time budget"),
        (format!("{NEAR} WITH (max_groups = 10)"), "a GROUP BY"),
        (format!("{SCAN} WITH (group_limit = 10)"), "a GROUP BY"),
        (
            format!("{NEAR} UNION {SCAN} WITH (ef_search = 64)"),
            "an HNSW search",
        ),
    ] {
        let err = refusal(&statement);
        assert_eq!(
            err.kind,
            ValidationErrorKind::InvalidWithOption,
            "{statement}"
        );
        assert!(err.to_string().contains(needs), "{statement}: {err}");
    }
}

#[test]
fn test_an_option_the_statement_reads_is_accepted_in_any_letter_case() {
    for statement in [
        format!("{NEAR} WITH (ef_search = 64, mode = 'fast', rerank = false, timeout_ms = 500)"),
        format!("{NEAR} WITH (EF_SEARCH = 64, Quality = 'fast')"),
        format!("{SCAN} WITH (timeout_ms = 500)"),
        format!("{GROUPED} WITH (max_groups = 10)"),
        format!("{GROUPED} WITH (GROUP_LIMIT = 10)"),
        format!("{SPARSE} WITH (timeout_ms = 0)"),
        format!("{FUSED} WITH (timeout_ms = 500)"),
        "SELECT c.name, COUNT(*) FROM orders AS o JOIN customers AS c ON o.cid = c.id \
         GROUP BY c.name WITH (timeout_ms = 500, max_groups = 10)"
            .to_string(),
        "SELECT category, COUNT(*) FROM docs WHERE vector NEAR $v GROUP BY category \
         WITH (max_groups = 3, ef_search = 64)"
            .to_string(),
        "SELECT * FROM docs WHERE similarity(vector, $v) > 0.5 WITH (ef_search = 64)".to_string(),
    ] {
        QueryValidator::validate(&parse(&statement)).unwrap_or_else(|e| panic!("{statement}: {e}"));
    }
}

#[test]
fn test_a_value_the_option_cannot_take_is_refused() {
    for (option, expected) in [
        ("timeout_ms = 'soon'", "milliseconds"),
        ("timeout_ms = -5", "milliseconds"),
        ("rerank = 1", "true or false"),
    ] {
        let err = refusal(&format!("{NEAR} WITH ({option})"));
        assert_eq!(err.kind, ValidationErrorKind::InvalidWithOption, "{option}");
        assert!(err.to_string().contains(expected), "{option}: {err}");
    }
    for option in ["max_groups = 0", "max_groups = -1", "group_limit = 'many'"] {
        let err = refusal(&format!("{GROUPED} WITH ({option})"));
        assert_eq!(err.kind, ValidationErrorKind::InvalidWithOption, "{option}");
        assert!(err.to_string().contains("at least 1"), "{option}: {err}");
    }
}

/// The search-option values keep their own codes, on every build: the two
/// rules were compiled only with `persistence`, so the browser build
/// accepted `WITH (mode = 'warp')`.
#[test]
fn test_mode_and_ef_search_values_keep_their_codes() {
    let mode = refusal(&format!("{NEAR} WITH (mode = 'warp')"));
    assert_eq!(mode.kind.code(), "V013");
    let ef_search = refusal(&format!("{NEAR} WITH (ef_search = -1)"));
    assert_eq!(ef_search.kind.code(), "V014");
}

#[test]
fn test_reads_with_option_is_the_validator_s_answer() {
    let near = parse(NEAR);
    let scan = parse(SCAN);
    let grouped = parse(GROUPED);
    for (statement, key, reads) in [
        (&near, "ef_search", true),
        (&near, "RERANK", true),
        (&near, "max_groups", false),
        (&scan, "ef_search", false),
        (&scan, "timeout_ms", true),
        (&grouped, "max_groups", true),
        (&grouped, "mode", false),
        (&grouped, "timeout_ms", false),
        (&parse(FUSED), "ef_search", false),
        (&parse(FUSED), "timeout_ms", true),
        (&parse(HYBRID), "mode", false),
        (&parse(SPARSE), "mode", false),
        (&parse(SPARSE), "timeout_ms", true),
        (&parse(COUNTED), "rerank", false),
        (&near, "quantization", false),
    ] {
        assert_eq!(reads_with_option(&statement.select, key), reads, "{key}");
    }
}

/// The NEAR shapes whose dense stream the executor runs with the options:
/// beside a text `MATCH` (the hybrid's dense branch) and beside a graph
/// `MATCH` (the anchored search) as alone (`index_read.rs`).
#[test]
fn test_a_near_beside_a_text_or_graph_match_reads_the_search_options() {
    for statement in [
        "SELECT * FROM docs WHERE vector NEAR $v AND title MATCH 'alpha' LIMIT 5 \
         WITH (mode = 'fast', ef_search = 64, rerank = true)",
        "SELECT * FROM docs WHERE vector NEAR $v AND title MATCH 'alpha' LIMIT 5 \
         WITH (quality = 'accurate') USING FUSION (strategy = 'rrf')",
        "SELECT * FROM docs WHERE vector NEAR $v AND MATCH (d:Doc) LIMIT 5 \
         WITH (ef_search = 64, rerank = false)",
    ] {
        QueryValidator::validate(&parse(statement)).unwrap_or_else(|e| panic!("{statement}: {e}"));
    }
}

/// One rule for `similarity()`, the executor's
/// (`similarity_route::needs_exact_similarity_scan`): a threshold the index
/// bounds runs an HNSW search and reads the options; the shapes the exact
/// scan runs read none, in `WHERE` as in `ORDER BY`.
#[test]
fn test_a_similarity_reads_the_search_options_only_where_the_index_bounds_it() {
    let read = [
        "SELECT * FROM docs WHERE similarity(vector, $v) > 0.5 LIMIT 5",
        "SELECT * FROM docs WHERE similarity(vector, $v) >= 0.5 AND category = 'x' LIMIT 5",
        "SELECT * FROM docs WHERE similarity(vector, $v) > 0.5 \
         ORDER BY similarity(vector, $v) DESC LIMIT 5",
        "SELECT * FROM docs WHERE vector NEAR $v AND similarity(embedding, $v) < 0.9 LIMIT 5",
    ];
    let exact = [
        "SELECT * FROM docs WHERE similarity(vector, $v) < 0.5 LIMIT 5",
        "SELECT * FROM docs WHERE similarity(embedding, $v) > 0.5 LIMIT 5",
        "SELECT * FROM docs WHERE NOT similarity(vector, $v) > 0.9 LIMIT 5",
        "SELECT * FROM docs WHERE similarity(vector, $v) > 0.5 OR category = 'x' LIMIT 5",
        "SELECT * FROM docs WHERE vector NEAR $v AND NOT similarity(vector, $v) > 0.99 LIMIT 5",
        "SELECT * FROM docs ORDER BY similarity(vector, $v) DESC LIMIT 5",
        "SELECT * FROM docs WHERE category = 'x' ORDER BY similarity(vector, $v) DESC LIMIT 5",
    ];
    for (statements, reads) in [(&read[..], true), (&exact[..], false)] {
        for statement in statements {
            let query = parse(statement);
            assert_eq!(
                reads_with_option(&query.select, "ef_search"),
                reads,
                "{statement}"
            );
            let with = format!("{statement} WITH (ef_search = 64)");
            let verdict = QueryValidator::validate(&parse(&with));
            if reads {
                verdict.unwrap_or_else(|e| panic!("{with}: {e}"));
            } else {
                let err = verdict.expect_err(&with);
                assert_eq!(err.kind.code(), "V022", "{with}");
                assert!(err.to_string().contains("exact scan"), "{with}: {err}");
            }
        }
    }
}

/// `mode = 'perfect'` scores every vector exactly; a `rerank` beside it has
/// nothing to change, yet `true` and `false` both turned the exhaustive scan
/// into an HNSW walk on some paths. It is refused there, in either order, by
/// the one reader the CLI REPL asks too.
#[test]
fn test_a_rerank_beside_a_perfect_mode_is_refused() {
    for option in [
        "mode = 'perfect', rerank = true",
        "rerank = false, mode = 'perfect'",
        "quality = 'PERFECT', rerank = true",
        "rerank = true, quality = 'perfect'",
    ] {
        let statement = format!("{NEAR} WITH ({option})");
        let err = refusal(&statement);
        assert_eq!(
            err.kind,
            ValidationErrorKind::InvalidWithOption,
            "{statement}"
        );
        assert!(err.to_string().contains("rerank has nothing"), "{err}");
        assert!(err.to_string().contains("perfect"), "{err}");
        assert!(
            !reads_with_option(&parse(&statement).select, "rerank"),
            "{statement}"
        );
        assert!(
            reads_with_option(&parse(&statement).select, "mode"),
            "{statement}"
        );
    }
    for read in [
        format!("{NEAR} WITH (mode = 'perfect')"),
        format!("{NEAR} WITH (mode = 'accurate', rerank = true)"),
        format!("{NEAR} WITH (ef_search = 64, rerank = false)"),
    ] {
        QueryValidator::validate(&parse(&read)).unwrap_or_else(|e| panic!("{read}: {e}"));
    }
}

/// An explicit `ef_search` wins over `mode`: `mode = 'perfect', ef_search =
/// 64` runs an HNSW walk at ef 64, not the exhaustive scan, so its `rerank`
/// has work to do and is read, as the executor reads it. One function
/// answers "which quality runs" for both (`quality_that_runs`).
#[test]
fn test_an_ef_search_beside_a_perfect_mode_keeps_rerank_read() {
    for option in [
        "mode = 'perfect', ef_search = 64, rerank = true",
        "rerank = false, ef_search = 64, quality = 'perfect'",
    ] {
        let statement = format!("{NEAR} WITH ({option})");
        let query = parse(&statement);
        QueryValidator::validate(&query).unwrap_or_else(|e| panic!("{statement}: {e}"));
        assert!(reads_with_option(&query.select, "rerank"), "{statement}");
    }
}
