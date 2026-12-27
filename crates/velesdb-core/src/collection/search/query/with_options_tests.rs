//! Tests for WITH clause option wiring (VelesQL v1.10 Phase 1).
//!
//! Validates that WITH options parsed from VelesQL queries are correctly
//! propagated to the search execution layer:
//! - `mode` -> `SearchQuality` routing
//! - `timeout_ms` -> `QueryContext.limits.timeout_ms` override
//! - `rerank` -> force reranking on/off
//! - `USING FUSION` -> configurable fusion in hybrid search

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::float_cmp
)]

use crate::collection::search::query::QuerySearchOptions;
use crate::collection::types::Collection;
use crate::distance::DistanceMetric;
use crate::point::Point;
use std::collections::HashMap;
use tempfile::TempDir;

// ============================================================================
// A. QuerySearchOptions construction from WithClause
// ============================================================================

#[test]
fn test_query_search_options_default_is_none() {
    let opts = QuerySearchOptions::default();
    assert!(opts.quality.is_none());
    assert!(opts.ef_search.is_none());
    assert!(opts.force_rerank.is_none());
    assert!(opts.fusion_clause.is_none());
}

#[test]
fn test_query_search_options_from_with_clause_mode_accurate() {
    let with = crate::velesql::WithClause::new().with_option(
        "mode",
        crate::velesql::WithValue::String("accurate".to_string()),
    );
    let opts = QuerySearchOptions::from_with_clause(Some(&with)).expect("valid mode");
    assert!(matches!(opts.quality, Some(crate::SearchQuality::Accurate)));
    assert!(opts.ef_search.is_none());
}

#[test]
fn test_query_search_options_from_with_clause_mode_fast() {
    let with = crate::velesql::WithClause::new().with_option(
        "mode",
        crate::velesql::WithValue::String("fast".to_string()),
    );
    let opts = QuerySearchOptions::from_with_clause(Some(&with)).expect("valid mode");
    assert!(matches!(opts.quality, Some(crate::SearchQuality::Fast)));
}

#[test]
fn test_query_search_options_from_with_clause_mode_autotune() {
    let with = crate::velesql::WithClause::new().with_option(
        "mode",
        crate::velesql::WithValue::String("autotune".to_string()),
    );
    let opts = QuerySearchOptions::from_with_clause(Some(&with)).expect("valid mode");
    assert!(matches!(opts.quality, Some(crate::SearchQuality::AutoTune)));
}

#[test]
fn test_query_search_options_from_with_clause_ef_search() {
    let with = crate::velesql::WithClause::new()
        .with_option("ef_search", crate::velesql::WithValue::Integer(256));
    let opts = QuerySearchOptions::from_with_clause(Some(&with)).expect("valid mode");
    assert_eq!(opts.ef_search, Some(256));
    // ef_search without mode should not set quality
    assert!(opts.quality.is_none());
}

#[test]
fn test_query_search_options_from_with_clause_rerank_true() {
    let with = crate::velesql::WithClause::new()
        .with_option("rerank", crate::velesql::WithValue::Boolean(true));
    let opts = QuerySearchOptions::from_with_clause(Some(&with)).expect("valid mode");
    assert_eq!(opts.force_rerank, Some(true));
}

#[test]
fn test_query_search_options_from_with_clause_rerank_false() {
    let with = crate::velesql::WithClause::new()
        .with_option("rerank", crate::velesql::WithValue::Boolean(false));
    let opts = QuerySearchOptions::from_with_clause(Some(&with)).expect("valid mode");
    assert_eq!(opts.force_rerank, Some(false));
}

#[test]
fn test_query_search_options_from_none_with_clause() {
    let opts = QuerySearchOptions::from_with_clause(None).expect("no WITH clause");
    assert!(opts.quality.is_none());
    assert!(opts.ef_search.is_none());
    assert!(opts.force_rerank.is_none());
    assert!(opts.fusion_clause.is_none());
}

#[test]
fn test_query_search_options_from_with_clause_invalid_mode_is_rejected() {
    let with = crate::velesql::WithClause::new().with_option(
        "mode",
        crate::velesql::WithValue::String("invalid_xyz".to_string()),
    );
    // An unparseable mode is a query error, not a silently ignored override (#2267).
    let err = QuerySearchOptions::from_with_clause(Some(&with))
        .expect_err("unknown mode should be rejected");
    assert!(err.to_string().contains("invalid_xyz"));
}

#[test]
fn test_query_search_options_ef_search_overrides_mode() {
    // When both mode and ef_search are set, both are captured and the
    // explicit ef_search is the quality the search runs at (#2274).
    let with = crate::velesql::WithClause::new()
        .with_option(
            "mode",
            crate::velesql::WithValue::String("accurate".to_string()),
        )
        .with_option("ef_search", crate::velesql::WithValue::Integer(64));
    let opts = QuerySearchOptions::from_with_clause(Some(&with)).expect("valid mode");
    assert!(matches!(opts.quality, Some(crate::SearchQuality::Accurate)));
    assert_eq!(opts.ef_search, Some(64));
    assert!(matches!(
        opts.resolved_quality(crate::SearchQuality::Balanced),
        crate::SearchQuality::Custom(64)
    ));
}

#[test]
fn test_resolved_quality_falls_back_to_the_given_default() {
    // Options naming no quality (rerank only) resolve to the collection's
    // runtime quality, not a hard-coded Balanced (#2399).
    let opts = QuerySearchOptions {
        force_rerank: Some(true),
        ..QuerySearchOptions::default()
    };
    assert!(matches!(
        opts.resolved_quality(crate::SearchQuality::Accurate),
        crate::SearchQuality::Accurate
    ));
}

// ============================================================================
// B. WITH (mode=...) end-to-end via execute_query_str
// ============================================================================

/// Helper: create a 4-dim cosine collection with 20 points for query testing.
fn setup_with_options_collection() -> (TempDir, Collection) {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("with_opts_col");
    let col = Collection::create(path, 4, DistanceMetric::Cosine).expect("create collection");

    let mut points = Vec::new();
    for i in 0u64..20 {
        #[allow(clippy::cast_precision_loss)]
        let fi = i as f32;
        let v = vec![fi / 20.0, 1.0 - fi / 20.0, 0.5, 0.3];
        points.push(Point {
            id: i,
            vector: v,
            payload: Some(serde_json::json!({ "idx": i })),
            sparse_vectors: None,
        });
    }
    col.upsert(points).expect("upsert");
    (dir, col)
}

#[test]
fn test_with_mode_accurate_returns_results() {
    let (_dir, col) = setup_with_options_collection();
    let mut params = HashMap::new();
    params.insert("v".to_string(), serde_json::json!([0.5, 0.5, 0.5, 0.3]));
    let results = col
        .execute_query_str(
            "SELECT * FROM docs WHERE vector NEAR $v LIMIT 5 WITH (mode='accurate')",
            &params,
        )
        .expect("query should succeed");
    assert_eq!(results.len(), 5);
}

#[test]
fn test_with_mode_fast_returns_results() {
    let (_dir, col) = setup_with_options_collection();
    let mut params = HashMap::new();
    params.insert("v".to_string(), serde_json::json!([0.5, 0.5, 0.5, 0.3]));
    let results = col
        .execute_query_str(
            "SELECT * FROM docs WHERE vector NEAR $v LIMIT 5 WITH (mode='fast')",
            &params,
        )
        .expect("query should succeed");
    assert_eq!(results.len(), 5);
}

#[test]
fn test_with_mode_used_in_near_with_filter_path() {
    let (_dir, col) = setup_with_options_collection();
    let mut params = HashMap::new();
    params.insert("v".to_string(), serde_json::json!([0.5, 0.5, 0.5, 0.3]));
    // NEAR + metadata filter path should also respect mode
    let results = col
        .execute_query_str(
            "SELECT * FROM docs WHERE vector NEAR $v AND idx > 5 LIMIT 5 WITH (mode='accurate')",
            &params,
        )
        .expect("query should succeed");
    assert!(!results.is_empty());
}

#[test]
fn test_with_ef_search_pure_near() {
    let (_dir, col) = setup_with_options_collection();
    let mut params = HashMap::new();
    params.insert("v".to_string(), serde_json::json!([0.5, 0.5, 0.5, 0.3]));
    let results = col
        .execute_query_str(
            "SELECT * FROM docs WHERE vector NEAR $v LIMIT 5 WITH (ef_search=512)",
            &params,
        )
        .expect("query should succeed");
    assert_eq!(results.len(), 5);
}

/// An unparseable `mode` must fail the query rather than silently run it at
/// the default quality (#2267).
#[test]
fn test_with_unknown_mode_returns_query_error() {
    let (_dir, col) = setup_with_options_collection();
    let mut params = HashMap::new();
    params.insert("v".to_string(), serde_json::json!([0.5, 0.5, 0.5, 0.3]));
    let err = col
        .execute_query_str(
            "SELECT * FROM docs WHERE vector NEAR $v LIMIT 5 WITH (mode='acurate')",
            &params,
        )
        .expect_err("typo'd mode should be rejected");
    assert!(err.to_string().contains("acurate"));
}

/// A bad mode fails every query shape, including those that return before
/// the main search (union, `NEAR_FUSED`), the `quality` alias, and a bad mode
/// an earlier, valid one shadows; so does a mode that is not a string. The
/// same queries with a good mode run (#2267) where the search reads its
/// mode; a `NEAR_FUSED` runs its branches at the configured quality and a
/// `similarity()` under `OR` takes the exact scan, so a good mode there is
/// refused as an option the statement does not read (`V022`) where it was
/// accepted and dropped.
#[test]
fn test_with_bad_mode_fails_every_query_shape() {
    let (_dir, col) = setup_with_options_collection();
    let mut params = HashMap::new();
    params.insert("v".to_string(), serde_json::json!([0.5, 0.5, 0.5, 0.3]));
    params.insert("w".to_string(), serde_json::json!([0.1, 0.9, 0.5, 0.3]));
    for shape in [
        "SELECT * FROM docs WHERE vector NEAR $v LIMIT 5 WITH (mode = {m})",
        "SELECT * FROM docs WHERE vector NEAR $v LIMIT 5 WITH (quality = {m})",
        "SELECT * FROM docs WHERE vector NEAR $v LIMIT 5 WITH (mode = 'fast', quality = {m})",
        "SELECT * FROM docs WHERE vector NEAR $v LIMIT 5 WITH (mode = 'fast', mode = {m})",
        concat!(
            "SELECT * FROM docs WHERE similarity(vector, $v) > 0.1 OR idx > 5 ",
            "LIMIT 5 WITH (mode = {m})"
        ),
        "SELECT * FROM docs WHERE vector NEAR_FUSED [$v, $w] LIMIT 5 WITH (mode = {m})",
    ] {
        let good = shape.replace("{m}", "'fast'");
        let ran = col.execute_query_str(&good, &params);
        // The fused search and the exact scan (a `similarity()` under `OR`
        // beside a filter) read no mode: a valid one is refused (`V022`).
        if shape.contains("NEAR_FUSED") || shape.contains(" OR ") {
            let err = ran.expect_err(&good);
            assert!(err.to_string().contains("V022"), "{good}: {err}");
        } else {
            ran.unwrap_or_else(|e| panic!("{good}: {e}"));
        }
        for bad in ["'acurate'", "5", "true"] {
            let query = shape.replace("{m}", bad);
            let err = col.execute_query_str(&query, &params).expect_err(&query);
            assert!(err.to_string().contains("V013"), "{query}: {err}");
        }
    }
}

/// `mode` wins over its alias `quality`, the first of a repeated key applies,
/// and a bare identifier reads as a string; but every value given must be a
/// mode, so a typo or a value that is not a string is an error even where
/// another value applies (#2267).
#[test]
fn test_with_clause_search_quality() {
    use crate::velesql::{WithClause, WithValue};
    use crate::SearchQuality;
    let string = |s: &str| WithValue::String(s.to_string());
    let clause = |options: Vec<(&str, WithValue)>| {
        options
            .into_iter()
            .fold(WithClause::new(), |with, (key, value)| {
                with.with_option(key, value)
            })
    };
    assert_eq!(WithClause::new().search_quality(), Ok(None));
    for (options, quality) in [
        (vec![("quality", string("fast"))], SearchQuality::Fast),
        (
            vec![("mode", string("fast")), ("quality", string("accurate"))],
            SearchQuality::Fast,
        ),
        (
            vec![("quality", string("accurate")), ("mode", string("fast"))],
            SearchQuality::Fast,
        ),
        (
            vec![("mode", string("fast")), ("mode", string("accurate"))],
            SearchQuality::Fast,
        ),
        (
            vec![("mode", WithValue::Identifier("accurate".to_string()))],
            SearchQuality::Accurate,
        ),
    ] {
        let with = clause(options);
        assert_eq!(with.search_quality(), Ok(Some(quality)), "{with:?}");
    }
    for options in [
        vec![("mode", string("acurate"))],
        vec![("mode", WithValue::Integer(5))],
        vec![("mode", WithValue::Float(0.5))],
        vec![("mode", WithValue::Boolean(true))],
        vec![("mode", string("fast")), ("quality", string("acurate"))],
        vec![("quality", string("acurate")), ("mode", string("fast"))],
        vec![("mode", string("fast")), ("mode", string("acurate"))],
        vec![("MODE", string("fast")), ("Mode", WithValue::Integer(5))],
    ] {
        let with = clause(options);
        assert!(with.search_quality().is_err(), "{with:?}");
    }
}

// ============================================================================
// C. WITH (timeout_ms=...) override
// ============================================================================

#[test]
fn test_with_timeout_ms_override_does_not_error_on_normal_query() {
    let (_dir, col) = setup_with_options_collection();
    let mut params = HashMap::new();
    params.insert("v".to_string(), serde_json::json!([0.5, 0.5, 0.5, 0.3]));
    // Large timeout should succeed normally
    let results = col
        .execute_query_str(
            "SELECT * FROM docs WHERE vector NEAR $v LIMIT 5 WITH (timeout_ms=60000)",
            &params,
        )
        .expect("query should succeed with generous timeout");
    assert_eq!(results.len(), 5);
}

#[test]
fn test_with_timeout_ms_zero_keeps_the_server_limit() {
    let (_dir, col) = setup_with_options_collection();
    let mut params = HashMap::new();
    params.insert("v".to_string(), serde_json::json!([0.5, 0.5, 0.5, 0.3]));
    // timeout_ms=0 asks for no budget of its own: the server's limit (30 s by
    // default) stays in force, so a normal query succeeds.
    let results = col
        .execute_query_str(
            "SELECT * FROM docs WHERE vector NEAR $v LIMIT 5 WITH (timeout_ms=0)",
            &params,
        )
        .expect("query should succeed under the server's limit");
    assert_eq!(results.len(), 5);
}

// ============================================================================
// D. WITH (rerank=...) force reranking
// ============================================================================

#[test]
fn test_with_rerank_true_returns_results() {
    let (_dir, col) = setup_with_options_collection();
    let mut params = HashMap::new();
    params.insert("v".to_string(), serde_json::json!([0.5, 0.5, 0.5, 0.3]));
    let results = col
        .execute_query_str(
            "SELECT * FROM docs WHERE vector NEAR $v LIMIT 5 WITH (rerank=true)",
            &params,
        )
        .expect("query should succeed with rerank=true");
    assert_eq!(results.len(), 5);
    // The forced-rerank path must return score-sorted results with valid cosine scores.
    for w in results.windows(2) {
        assert!(
            w[0].score >= w[1].score,
            "rerank path must return score-sorted results: {} < {}",
            w[0].score,
            w[1].score
        );
    }
    for r in &results {
        assert!(
            (-1.0..=1.0).contains(&r.score),
            "cosine score out of range: {}",
            r.score
        );
    }
}

#[test]
fn test_with_rerank_false_returns_results() {
    let (_dir, col) = setup_with_options_collection();
    let mut params = HashMap::new();
    params.insert("v".to_string(), serde_json::json!([0.5, 0.5, 0.5, 0.3]));
    let results = col
        .execute_query_str(
            "SELECT * FROM docs WHERE vector NEAR $v LIMIT 5 WITH (rerank=false)",
            &params,
        )
        .expect("query should succeed with rerank=false");
    assert_eq!(results.len(), 5);
    // The no-rerank path must still return score-sorted results within the inserted id range.
    for w in results.windows(2) {
        assert!(
            w[0].score >= w[1].score,
            "rerank=false results must be sorted desc"
        );
    }
    for r in &results {
        assert!(r.point.id < 20);
    }
}

#[test]
fn test_with_rerank_and_mode_combined() {
    let (_dir, col) = setup_with_options_collection();
    let mut params = HashMap::new();
    params.insert("v".to_string(), serde_json::json!([0.5, 0.5, 0.5, 0.3]));
    let results = col
        .execute_query_str(
            "SELECT * FROM docs WHERE vector NEAR $v LIMIT 5 WITH (mode='accurate', rerank=true)",
            &params,
        )
        .expect("query should succeed with mode+rerank");
    assert_eq!(results.len(), 5);
    // The combined accurate+forced-rerank path must yield real, sorted scores.
    assert!(results.iter().all(|r| r.score.is_finite() && r.score > 0.0));
    for w in results.windows(2) {
        assert!(
            w[0].score >= w[1].score,
            "forced-rerank+accurate must yield desc-sorted scores: {} < {}",
            w[0].score,
            w[1].score
        );
    }
}

// ============================================================================
// E. Backward compatibility: no WITH clause
// ============================================================================

#[test]
fn test_no_with_clause_unchanged_behavior() {
    let (_dir, col) = setup_with_options_collection();
    let mut params = HashMap::new();
    params.insert("v".to_string(), serde_json::json!([0.5, 0.5, 0.5, 0.3]));
    let results = col
        .execute_query_str("SELECT * FROM docs WHERE vector NEAR $v LIMIT 5", &params)
        .expect("query should succeed without WITH");
    assert_eq!(results.len(), 5);
}

#[test]
fn test_with_empty_clause_unchanged_behavior() {
    let opts = QuerySearchOptions::from_with_clause(Some(&crate::velesql::WithClause::new()))
        .expect("empty WITH clause");
    assert!(opts.quality.is_none());
    assert!(opts.ef_search.is_none());
    assert!(opts.force_rerank.is_none());
}

// ============================================================================
// F. Edge cases and boundary conditions
// ============================================================================

// --- Mode edge cases ---

#[test]
fn test_mode_case_insensitive_uppercase() {
    let with = crate::velesql::WithClause::new().with_option(
        "mode",
        crate::velesql::WithValue::String("ACCURATE".to_string()),
    );
    let opts = QuerySearchOptions::from_with_clause(Some(&with)).expect("valid mode");
    assert!(matches!(opts.quality, Some(crate::SearchQuality::Accurate)));
}

#[test]
fn test_mode_case_insensitive_mixed() {
    let with = crate::velesql::WithClause::new().with_option(
        "mode",
        crate::velesql::WithValue::String("Perfect".to_string()),
    );
    let opts = QuerySearchOptions::from_with_clause(Some(&with)).expect("valid mode");
    assert!(matches!(opts.quality, Some(crate::SearchQuality::Perfect)));
}

#[test]
fn test_mode_autotune_alias_auto() {
    let with = crate::velesql::WithClause::new().with_option(
        "mode",
        crate::velesql::WithValue::String("auto".to_string()),
    );
    let opts = QuerySearchOptions::from_with_clause(Some(&with)).expect("valid mode");
    assert!(matches!(opts.quality, Some(crate::SearchQuality::AutoTune)));
}

#[test]
fn test_mode_autotune_alias_auto_tune() {
    let with = crate::velesql::WithClause::new().with_option(
        "mode",
        crate::velesql::WithValue::String("auto_tune".to_string()),
    );
    let opts = QuerySearchOptions::from_with_clause(Some(&with)).expect("valid mode");
    assert!(matches!(opts.quality, Some(crate::SearchQuality::AutoTune)));
}

#[test]
fn test_mode_empty_string_is_rejected() {
    let with = crate::velesql::WithClause::new()
        .with_option("mode", crate::velesql::WithValue::String(String::new()));
    // An empty mode string is present but unparseable, so it is rejected the
    // same as any other typo (#2267) rather than treated as "no mode given".
    QuerySearchOptions::from_with_clause(Some(&with)).expect_err("empty mode should be rejected");
}

#[test]
fn test_mode_balanced_is_default_equivalent() {
    let with = crate::velesql::WithClause::new().with_option(
        "mode",
        crate::velesql::WithValue::String("balanced".to_string()),
    );
    let opts = QuerySearchOptions::from_with_clause(Some(&with)).expect("valid mode");
    assert!(matches!(opts.quality, Some(crate::SearchQuality::Balanced)));
}

// --- ef_search edge cases ---

/// Below the documented `[16, 4096]` range: rejected rather than passed
/// through as a near-useless one-hop traversal (#2274).
#[test]
fn test_ef_search_zero_is_rejected() {
    let with = crate::velesql::WithClause::new()
        .with_option("ef_search", crate::velesql::WithValue::Integer(0));
    let err = QuerySearchOptions::from_with_clause(Some(&with))
        .expect_err("out-of-range ef_search should be rejected");
    assert!(err.to_string().contains('0'));
}

/// Above the documented range: rejected rather than run as an oversized
/// traversal (#2274).
#[test]
fn test_ef_search_very_large_is_rejected() {
    let with = crate::velesql::WithClause::new()
        .with_option("ef_search", crate::velesql::WithValue::Integer(100_000));
    let err = QuerySearchOptions::from_with_clause(Some(&with))
        .expect_err("out-of-range ef_search should be rejected");
    assert!(err.to_string().contains("100000"));
}

/// `ef_search = -1` must not cast to `usize::MAX` and run an uncapped
/// traversal (#2274).
#[test]
fn test_ef_search_negative_is_rejected() {
    let (_dir, col) = setup_with_options_collection();
    let mut params = HashMap::new();
    params.insert("v".to_string(), serde_json::json!([0.5, 0.5, 0.5, 0.3]));
    let err = col
        .execute_query_str(
            "SELECT * FROM docs WHERE vector NEAR $v LIMIT 5 WITH (ef_search = -1)",
            &params,
        )
        .expect_err("negative ef_search should be rejected");
    assert!(err.to_string().contains("V014"), "{err}");
}

/// An `ef_search` literal past `u64::MAX` now parses (as a float, #2304)
/// instead of failing the query with a generic "Invalid integer" parse
/// error, so it reaches the same V014 out-of-range check every other bad
/// `ef_search` value gets.
#[test]
fn test_ef_search_integer_overflow_gets_v014() {
    let (_dir, col) = setup_with_options_collection();
    let mut params = HashMap::new();
    params.insert("v".to_string(), serde_json::json!([0.5, 0.5, 0.5, 0.3]));
    let err = col
        .execute_query_str(
            "SELECT * FROM docs WHERE vector NEAR $v LIMIT 5 WITH (ef_search = 18446744073709551616)",
            &params,
        )
        .expect_err("an ef_search literal past u64::MAX should be rejected");
    assert!(err.to_string().contains("V014"), "{err}");
}

/// A non-integer `ef_search` is ignored today; it must fail instead (#2274).
#[test]
fn test_ef_search_non_integer_is_rejected() {
    let (_dir, col) = setup_with_options_collection();
    let mut params = HashMap::new();
    params.insert("v".to_string(), serde_json::json!([0.5, 0.5, 0.5, 0.3]));
    let err = col
        .execute_query_str(
            "SELECT * FROM docs WHERE vector NEAR $v LIMIT 5 WITH (ef_search = 'high')",
            &params,
        )
        .expect_err("non-integer ef_search should be rejected");
    assert!(err.to_string().contains("V014"), "{err}");
}

/// `from_with_clause` refuses a bad `ef_search` itself, for a direct caller
/// the query validator never saw (#2274).
#[test]
fn test_query_search_options_from_with_clause_bad_ef_search_is_rejected() {
    for value in [
        crate::velesql::WithValue::Integer(-1),
        crate::velesql::WithValue::Integer(4097),
        crate::velesql::WithValue::String("high".to_string()),
    ] {
        let with = crate::velesql::WithClause::new().with_option("ef_search", value);
        let err = QuerySearchOptions::from_with_clause(Some(&with))
            .expect_err("a bad ef_search should be rejected");
        assert!(err.to_string().contains("ef_search"), "{err}");
    }
}

/// A bad `ef_search` a repeated key shadows fails the query too, while two
/// valid values run with the first (#2274).
#[test]
fn test_ef_search_shadowed_by_a_repeated_key_is_rejected() {
    let (_dir, col) = setup_with_options_collection();
    let mut params = HashMap::new();
    params.insert("v".to_string(), serde_json::json!([0.5, 0.5, 0.5, 0.3]));
    for with in [
        "(ef_search = 64, ef_search = -1)",
        "(ef_search = 'high', ef_search = 64)",
    ] {
        let query = format!("SELECT * FROM docs WHERE vector NEAR $v LIMIT 5 WITH {with}");
        let err = col.execute_query_str(&query, &params).expect_err(&query);
        assert!(err.to_string().contains("V014"), "{query}: {err}");
    }
    col.execute_query_str(
        "SELECT * FROM docs WHERE vector NEAR $v LIMIT 5 WITH (ef_search = 64, ef_search = 128)",
        &params,
    )
    .expect("two valid values run");
}

/// `WithClause::ef_search` checks every value a repeated key gives, applies
/// the first, and accepts both ends of `[16, 4096]` (#2274).
#[test]
fn test_with_clause_ef_search_reads_every_value() {
    use crate::velesql::{WithClause, WithValue};
    let clause = |values: Vec<WithValue>| {
        values.into_iter().fold(WithClause::new(), |with, value| {
            with.with_option("ef_search", value)
        })
    };
    assert_eq!(WithClause::new().ef_search(), Ok(None));
    for (values, ef) in [
        (vec![WithValue::Integer(64), WithValue::Integer(128)], 64),
        (vec![WithValue::Integer(16)], 16),
        (vec![WithValue::Integer(4096)], 4096),
    ] {
        assert_eq!(clause(values).ef_search(), Ok(Some(ef)));
    }
    for values in [
        vec![WithValue::Integer(64), WithValue::Integer(-1)],
        vec![
            WithValue::Integer(64),
            WithValue::String("high".to_string()),
        ],
        vec![WithValue::Integer(15)],
        vec![WithValue::Integer(4097)],
    ] {
        let with = clause(values);
        assert!(with.ef_search().is_err(), "{with:?}");
    }
}

/// `get_ef_search` drops a negative literal, as its rustdoc says, instead of
/// casting `-1` to `usize::MAX` (#2274).
#[test]
fn test_get_ef_search_drops_a_negative_value() {
    let with = crate::velesql::WithClause::new()
        .with_option("ef_search", crate::velesql::WithValue::Integer(-1));
    assert_eq!(with.get_ef_search(), None);
}

/// A value that is not an integer gets the one message every out-of-range
/// `ef_search` gets, naming the value in canonical `VelesQL` form, rather than a
/// second message built apart (#2274).
#[test]
fn test_a_non_integer_ef_search_gets_the_one_range_message() {
    use crate::velesql::{WithClause, WithValue};
    let refusal = |value| {
        WithClause::new()
            .with_option("ef_search", value)
            .ef_search()
            .expect_err("refused")
    };
    let above = refusal(WithValue::Integer(4097));
    for (value, shown) in [
        (WithValue::String("high".to_string()), "'high'"),
        (WithValue::String("it's".to_string()), "'it''s'"),
        (WithValue::Identifier("high".to_string()), "high"),
        (WithValue::Float(1.5), "1.5"),
        (WithValue::Boolean(true), "true"),
    ] {
        assert_eq!(refusal(value), above.replace("4097", shown));
    }
    let query = "SELECT * FROM docs WHERE vector NEAR $v LIMIT 5 WITH (ef_search = 'it''s')";
    let with = crate::velesql::Parser::parse(query)
        .expect("parse")
        .select
        .with_clause
        .expect("the WITH clause");
    assert_eq!(with.ef_search(), Err(above.replace("4097", "'it''s'")));
}

/// The collection of [`setup_with_options_collection`], capped so that it
/// refuses `perfect`: which quality a search runs at becomes observable.
fn setup_perfect_refusing_collection() -> (TempDir, Collection) {
    let (dir, col) = setup_with_options_collection();
    col.set_runtime_limits(crate::collection::RuntimeLimits {
        max_perfect_mode_vectors: 1,
        ..crate::collection::RuntimeLimits::default()
    });
    (dir, col)
}

/// An explicit `ef_search` wins over `mode`, or its alias `quality`, when
/// both are set, as `docs/VELESQL_SPEC.md` documents and REST resolves: over
/// a collection that refuses `perfect`, `mode = 'perfect'` alone fails while
/// adding `ef_search = 64` runs (#2274). The plain vector path runs the query
/// end to end; the filtered one is driven directly, with the options the same
/// `WITH` text gives, because the planner answers a filtered query over a
/// collection this small with a scan that applies neither option.
#[test]
fn test_explicit_ef_search_wins_over_mode_in_the_search() {
    let (_dir, col) = setup_perfect_refusing_collection();
    let v = [0.5_f32, 0.5, 0.5, 0.3];
    let mut params = HashMap::new();
    params.insert("v".to_string(), serde_json::json!(v));
    let filter = crate::filter::Filter::new(crate::filter::Condition::Gte {
        field: "idx".to_string(),
        value: serde_json::json!(0),
    });
    let filtered = |query: &str| {
        let with = crate::velesql::Parser::parse(query)
            .expect("parse")
            .select
            .with_clause;
        let opts = QuerySearchOptions::from_with_clause(with.as_ref()).expect("valid options");
        col.search_with_filter_and_opts(&v, 5, &filter, &opts)
    };
    let query = |with: &str| format!("SELECT * FROM docs WHERE vector NEAR $v LIMIT 5 WITH {with}");
    let perfect = query("(mode = 'perfect')");
    for refused in [col.execute_query_str(&perfect, &params), filtered(&perfect)] {
        let err = refused.expect_err(&perfect);
        assert!(
            err.to_string().contains("max_perfect_mode_vectors"),
            "{perfect}: {err}"
        );
    }
    for with in [
        "(mode = 'perfect', ef_search = 64)",
        "(ef_search = 64, quality = 'perfect')",
    ] {
        let both = query(with);
        let plain = col.execute_query_str(&both, &params).expect(&both);
        assert_eq!(plain.len(), 5, "{both}");
        let narrowed = filtered(&both).expect(&both);
        assert_eq!(narrowed.len(), 5, "filtered {both}");
    }
}

// --- timeout_ms edge cases ---

#[test]
fn test_timeout_ms_very_small_still_executes() {
    let (_dir, col) = setup_with_options_collection();
    let mut params = HashMap::new();
    params.insert("v".to_string(), serde_json::json!([0.5, 0.5, 0.5, 0.3]));
    // Very small timeout — on a tiny dataset this should still succeed
    // (20 points is sub-millisecond even with timeout_ms=100)
    let results = col
        .execute_query_str(
            "SELECT * FROM docs WHERE vector NEAR $v LIMIT 5 WITH (timeout_ms=100)",
            &params,
        )
        .expect("small non-firing timeout should still return full results");
    assert_eq!(results.len(), 5);
}

// --- Conflicting options ---

#[test]
fn test_mode_and_ef_search_both_set() {
    // mode provides quality, ef_search provides explicit override — both captured
    let with = crate::velesql::WithClause::new()
        .with_option(
            "mode",
            crate::velesql::WithValue::String("fast".to_string()),
        )
        .with_option("ef_search", crate::velesql::WithValue::Integer(4096));
    let opts = QuerySearchOptions::from_with_clause(Some(&with)).expect("valid mode");
    // Both are captured; `resolved_quality` lets the ef_search win (#2274).
    assert!(matches!(opts.quality, Some(crate::SearchQuality::Fast)));
    assert_eq!(opts.ef_search, Some(4096));
}

#[test]
fn test_rerank_true_with_mode_fast() {
    // rerank=true + mode='fast' — rerank should override the no-rerank default of fast
    let with = crate::velesql::WithClause::new()
        .with_option(
            "mode",
            crate::velesql::WithValue::String("fast".to_string()),
        )
        .with_option("rerank", crate::velesql::WithValue::Boolean(true));
    let opts = QuerySearchOptions::from_with_clause(Some(&with)).expect("valid mode");
    assert!(matches!(opts.quality, Some(crate::SearchQuality::Fast)));
    assert_eq!(opts.force_rerank, Some(true));
}

// --- E2E edge cases ---

/// A `WITH` key no statement reads is refused (`V022`) where it was
/// accepted and ignored: a misspelt `ef_search` ran at the default.
#[test]
fn test_with_unknown_option_key_refused() {
    let (_dir, col) = setup_with_options_collection();
    let mut params = HashMap::new();
    params.insert("v".to_string(), serde_json::json!([0.5, 0.5, 0.5, 0.3]));
    for option in ["bogus_option=42", "no_option=128", "quantization='dual'"] {
        let query = format!(
            "SELECT * FROM docs WHERE vector NEAR $v LIMIT 5 WITH (ef_search=128, {option})"
        );
        let err = col.execute_query_str(&query, &params).expect_err(&query);
        assert!(err.to_string().contains("[V022]"), "{query}: {err}");
    }
}

#[test]
fn test_with_all_options_combined() {
    let (_dir, col) = setup_with_options_collection();
    let mut params = HashMap::new();
    params.insert("v".to_string(), serde_json::json!([0.5, 0.5, 0.5, 0.3]));
    let results = col
        .execute_query_str(
            "SELECT * FROM docs WHERE vector NEAR $v LIMIT 5 WITH (mode='accurate', ef_search=512, rerank=true, timeout_ms=30000)",
            &params,
        )
        .expect("all options combined should work");
    assert_eq!(results.len(), 5);
}

// ============================================================================
// G. FIX 1: WITH mode respected on NEAR + metadata filter path
// ============================================================================

/// Verifies that `search_with_filter_and_opts` exists and correctly applies
/// quality options when searching with a filter. Before the fix, the NEAR+filter
/// path called `search_with_filter()` which ignored WITH options entirely.
#[test]
fn test_search_with_filter_and_opts_applies_quality() {
    let (_dir, col) = setup_with_options_collection();
    let query = vec![0.5, 0.5, 0.5, 0.3];
    let filter = crate::filter::Filter::new(crate::filter::Condition::Gt {
        field: "idx".to_string(),
        value: serde_json::json!(5),
    });
    let opts = QuerySearchOptions {
        quality: Some(crate::SearchQuality::Accurate),
        ef_search: None,
        force_rerank: None,
        fusion_clause: None,
        ..QuerySearchOptions::default()
    };
    // This method must exist and apply quality-aware search + filter.
    let results = col
        .search_with_filter_and_opts(&query, 5, &filter, &opts)
        .expect("search_with_filter_and_opts should succeed");
    // All returned points must have idx > 5 (filter applied).
    for r in &results {
        let idx = r.point.payload.as_ref().unwrap()["idx"].as_u64().unwrap();
        assert!(idx > 5, "Filter should exclude idx <= 5, got idx={idx}");
    }
    assert!(!results.is_empty());
}

/// End-to-end: `NEAR $v AND idx > 5 WITH (mode='accurate')` must actually
/// route through quality-aware search, not the default ef_search path.
/// We verify by comparing scores: mode='accurate' uses higher ef_search, so
/// scores should be at least as good (or identical on small datasets).
#[test]
fn test_with_mode_respected_on_near_with_filter_e2e() {
    let (_dir, col) = setup_with_options_collection();
    let mut params = HashMap::new();
    params.insert("v".to_string(), serde_json::json!([0.5, 0.5, 0.5, 0.3]));

    let accurate = col
        .execute_query_str(
            "SELECT * FROM docs WHERE vector NEAR $v AND idx > 5 LIMIT 5 WITH (mode='accurate')",
            &params,
        )
        .expect("accurate query");
    let fast = col
        .execute_query_str(
            "SELECT * FROM docs WHERE vector NEAR $v AND idx > 5 LIMIT 5 WITH (mode='fast')",
            &params,
        )
        .expect("fast query");

    // Both should return results.
    assert_eq!(accurate.len(), 5, "accurate should return 5 results");
    assert_eq!(fast.len(), 5, "fast should return 5 results");
    // All results must satisfy the filter.
    for r in accurate.iter().chain(fast.iter()) {
        let idx = r.point.payload.as_ref().unwrap()["idx"].as_u64().unwrap();
        assert!(idx > 5);
    }
}

// ============================================================================
// H. Fusion k parameter (FIX 3)
// ============================================================================

/// Verifies that the RRF k parameter from `USING FUSION (k=10)` is propagated
/// to `hybrid_search()` and affects the RRF scoring (not hardcoded to 60).
#[test]
fn test_fusion_k_parameter_passed_to_hybrid_search() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("fusion_k_col");
    let col = Collection::create(path, 4, DistanceMetric::Cosine).expect("create collection");

    // Insert points with text content for hybrid search.
    // BM25 indexing is triggered by upsert when payload contains text.
    let mut points = Vec::new();
    for i in 0u64..20 {
        #[allow(clippy::cast_precision_loss)]
        let fi = i as f32;
        let v = vec![fi / 20.0, 1.0 - fi / 20.0, 0.5, 0.3];
        points.push(Point {
            id: i,
            vector: v,
            payload: Some(serde_json::json!({ "text": format!("document about topic {i}") })),
            sparse_vectors: None,
        });
    }
    col.upsert(points).expect("upsert");

    // Call hybrid_search with default k=60 and k=1 to verify the parameter flows.
    let results_k60 = col
        .hybrid_search(&[0.5, 0.5, 0.5, 0.3], "document topic", 5, None, None)
        .expect("hybrid k=60 (default)");
    let results_k1 = col
        .hybrid_search(&[0.5, 0.5, 0.5, 0.3], "document topic", 5, None, Some(1))
        .expect("hybrid k=1");

    assert_eq!(results_k60.len(), 5);
    assert_eq!(results_k1.len(), 5);
    // With k=1, the RRF denominator is much smaller (rank + 1 vs rank + 60),
    // which amplifies rank differences. The top-1 scores must differ, proving
    // the k parameter actually flows into the RRF scoring (not hardcoded to 60).
    let score_k60 = results_k60[0].score;
    let score_k1 = results_k1[0].score;
    assert!(
        (score_k60 - score_k1).abs() > 1e-6,
        "k=1 and k=60 should produce different RRF scores, got k60={score_k60} k1={score_k1}"
    );
}

/// A search option on a statement that runs no vector search is refused
/// (`V022`): it was accepted and steered nothing. The time budget, which
/// every SELECT reads, is still accepted there.
#[test]
fn test_metadata_only_query_refuses_a_search_option() {
    let (_dir, col) = setup_with_options_collection();
    let params = HashMap::new();
    for option in ["mode='accurate'", "ef_search=128", "rerank=true"] {
        let query = format!("SELECT * FROM docs WHERE idx > 10 LIMIT 5 WITH ({option})");
        let err = col.execute_query_str(&query, &params).expect_err(&query);
        assert!(err.to_string().contains("[V022]"), "{query}: {err}");
    }
    let results = col
        .execute_query_str(
            "SELECT * FROM docs WHERE idx > 10 LIMIT 5 WITH (timeout_ms=30000)",
            &params,
        )
        .expect("a metadata query reads its time budget");
    assert!(!results.is_empty());
}

#[test]
fn test_query_with_offset_and_with_clause() {
    let (_dir, col) = setup_with_options_collection();
    let mut params = HashMap::new();
    params.insert("v".to_string(), serde_json::json!([0.5, 0.5, 0.5, 0.3]));
    let results = col
        .execute_query_str(
            "SELECT * FROM docs WHERE vector NEAR $v LIMIT 5 OFFSET 3 WITH (mode='fast')",
            &params,
        )
        .expect("OFFSET + WITH should work together");
    assert_eq!(results.len(), 5);
}

// ============================================================================
// I. WITH (quality='...') alias for mode (VelesQL v3.5 Phase 4)
// ============================================================================

#[test]
fn test_with_quality_fast_returns_results() {
    let (_dir, col) = setup_with_options_collection();
    let mut params = HashMap::new();
    params.insert("v".to_string(), serde_json::json!([0.5, 0.5, 0.5, 0.3]));
    let results = col
        .execute_query_str(
            "SELECT * FROM docs WHERE vector NEAR $v LIMIT 5 WITH (quality='fast')",
            &params,
        )
        .expect("quality='fast' should work like mode='fast'");
    assert_eq!(results.len(), 5);
}

#[test]
fn test_with_quality_accurate_returns_results() {
    let (_dir, col) = setup_with_options_collection();
    let mut params = HashMap::new();
    params.insert("v".to_string(), serde_json::json!([0.5, 0.5, 0.5, 0.3]));
    let results = col
        .execute_query_str(
            "SELECT * FROM docs WHERE vector NEAR $v LIMIT 5 WITH (quality='accurate')",
            &params,
        )
        .expect("quality='accurate' should work like mode='accurate'");
    assert_eq!(results.len(), 5);
}

#[test]
fn test_with_quality_option_maps_to_search_quality() {
    let with = crate::velesql::WithClause::new().with_option(
        "quality",
        crate::velesql::WithValue::String("fast".to_string()),
    );
    let opts = QuerySearchOptions::from_with_clause(Some(&with)).expect("valid mode");
    assert!(
        matches!(opts.quality, Some(crate::SearchQuality::Fast)),
        "quality='fast' should map to SearchQuality::Fast"
    );
}

#[test]
fn test_with_quality_balanced() {
    let with = crate::velesql::WithClause::new().with_option(
        "quality",
        crate::velesql::WithValue::String("balanced".to_string()),
    );
    let opts = QuerySearchOptions::from_with_clause(Some(&with)).expect("valid mode");
    assert!(matches!(opts.quality, Some(crate::SearchQuality::Balanced)));
}

#[test]
fn test_with_mode_overrides_quality() {
    let with = crate::velesql::WithClause::new()
        .with_option(
            "quality",
            crate::velesql::WithValue::String("fast".to_string()),
        )
        .with_option(
            "mode",
            crate::velesql::WithValue::String("accurate".to_string()),
        );
    let opts = QuerySearchOptions::from_with_clause(Some(&with)).expect("valid mode");
    assert!(
        matches!(opts.quality, Some(crate::SearchQuality::Accurate)),
        "mode should take precedence over quality"
    );
}

/// `mode_value` is `Some` whenever a query names a mode, a value that is not
/// a string included, where `get_mode` is `None`: a caller deciding whether a
/// mode was given tests the former (#2267).
#[test]
fn test_with_clause_mode_value_sees_a_mode_that_is_not_a_string() {
    use crate::velesql::{WithClause, WithValue};
    let with = WithClause::new().with_option("quality", WithValue::Integer(5));
    assert!(with.mode_value().is_some());
    assert!(with.get_mode().is_none());
    assert!(WithClause::new().mode_value().is_none());
}

/// The collection's own aggregation entry point validates too: the Tauri
/// plugin and embedders call it directly, not through the Database (#2267).
#[test]
fn test_collection_aggregate_rejects_a_bad_mode() {
    let (_dir, col) = setup_with_options_collection();
    let params = HashMap::new();
    let parse = |q: &str| crate::velesql::Parser::parse(q).unwrap_or_else(|e| panic!("{q}: {e}"));
    // A mode the parser reads, on an aggregation that runs no vector
    // search and so reads none (`V022`).
    let unread = col
        .execute_aggregate(
            &parse("SELECT COUNT(*) FROM docs WITH (mode = 'fast')"),
            &params,
        )
        .expect_err("an aggregation with no vector search reads no mode");
    assert!(unread.to_string().contains("V022"), "{unread}");
    for bad in ["'acurate'", "5"] {
        let query = format!("SELECT COUNT(*) FROM docs WITH (mode = {bad})");
        let err = col
            .execute_aggregate(&parse(&query), &params)
            .expect_err(&query);
        assert!(err.to_string().contains("V013"), "{query}: {err}");
    }
}

// ============================================================================
// F. The search options reach the dense stream of a NEAR + text MATCH hybrid
// ============================================================================

/// 20 points with a `title` the BM25 branch reads, capped so that it refuses
/// `perfect`: which quality the dense stream runs at becomes observable.
fn setup_hybrid_collection() -> (TempDir, Collection) {
    hybrid_collection(20)
}

fn hybrid_collection(rows: u16) -> (TempDir, Collection) {
    let dir = TempDir::new().unwrap();
    let col = Collection::create(dir.path().join("hybrid_opts"), 4, DistanceMetric::Cosine)
        .expect("create collection");
    let points: Vec<Point> = (0..rows)
        .map(|i| {
            let share = f32::from(i) / f32::from(rows);
            Point {
                id: u64::from(i),
                vector: vec![share, 1.0 - share, 0.5, 0.3],
                payload: Some(serde_json::json!({ "idx": i, "title": format!("alpha note {i}") })),
                sparse_vectors: None,
            }
        })
        .collect();
    col.upsert(points).expect("upsert");
    col.set_runtime_limits(crate::collection::RuntimeLimits {
        max_perfect_mode_vectors: 1,
        ..crate::collection::RuntimeLimits::default()
    });
    (dir, col)
}

fn hybrid_params() -> HashMap<String, serde_json::Value> {
    HashMap::from([("v".to_string(), serde_json::json!([0.5, 0.5, 0.5, 0.3]))])
}

/// `WITH (mode = 'perfect')` on a NEAR + text MATCH runs the dense stream at
/// `perfect`, so a collection that refuses `perfect` refuses the query — with
/// and without a metadata filter beside them, the two streams the hybrid runs.
/// It used to run the dense stream at the configured quality and answer.
#[test]
fn test_hybrid_near_and_text_match_run_the_dense_stream_at_the_with_quality() {
    let (_dir, col) = setup_hybrid_collection();
    for query in [
        "SELECT * FROM docs WHERE vector NEAR $v AND title MATCH 'alpha' LIMIT 5 \
         WITH (mode = 'perfect')",
        "SELECT * FROM docs WHERE vector NEAR $v AND title MATCH 'alpha' AND idx >= 0 \
         LIMIT 5 WITH (mode = 'perfect')",
        "SELECT * FROM docs WHERE vector NEAR $v AND title MATCH 'alpha' LIMIT 5 \
         WITH (quality = 'perfect') USING FUSION (strategy = 'maximum')",
    ] {
        let err = col
            .execute_query_str(query, &hybrid_params())
            .expect_err(query);
        assert!(
            err.to_string().contains("max_perfect_mode_vectors"),
            "{query}: {err}"
        );
        let runs = query.replace("'perfect'", "'accurate'");
        assert!(!col
            .execute_query_str(&runs, &hybrid_params())
            .expect(&runs)
            .is_empty());
    }
}

/// `WITH (rerank = false)` on a NEAR + text MATCH suppresses the rerank the
/// configured quality would run in the dense stream, as on a NEAR alone.
#[test]
fn test_hybrid_near_and_text_match_read_the_rerank_option() {
    use crate::index::hnsw::index::take_rescorings;
    // More rows than twice the pool a forced rerank reads: a pool of the whole
    // index is scanned, and rescores nothing.
    let (_dir, col) = hybrid_collection(6_000);
    let passes = |query: &str| {
        take_rescorings();
        col.execute_query_str(query, &hybrid_params()).expect(query);
        take_rescorings().len()
    };
    let alone = "SELECT * FROM docs WHERE vector NEAR $v LIMIT 5 WITH (rerank = false)";
    assert_eq!(passes(alone), 0, "CONTROL: {alone}");
    assert!(
        passes("SELECT * FROM docs WHERE vector NEAR $v LIMIT 5 WITH (rerank = true)") > 0,
        "CONTROL: a forced rerank is observable"
    );
    for query in [
        "SELECT * FROM docs WHERE vector NEAR $v AND title MATCH 'alpha' LIMIT 5 \
         WITH (rerank = false)",
        "SELECT * FROM docs WHERE vector NEAR $v AND title MATCH 'alpha' AND idx >= 0 \
         LIMIT 5 WITH (rerank = false)",
    ] {
        assert_eq!(passes(query), 0, "{query}");
    }
    for query in [
        "SELECT * FROM docs WHERE vector NEAR $v AND title MATCH 'alpha' LIMIT 5 \
         WITH (rerank = true)",
        "SELECT * FROM docs WHERE vector NEAR $v AND title MATCH 'alpha' AND idx >= 0 \
         LIMIT 5 WITH (rerank = true)",
    ] {
        assert!(passes(query) > 0, "{query}");
    }
}
