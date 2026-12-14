//! Tests for component scores in SearchResult (VelesQL v1.10 Phase 2).
//!
//! Validates that individual search component scores (vector, BM25, graph, fused)
//! are tracked independently so ORDER BY arithmetic expressions like
//! `0.7 * vector_score + 0.3 * bm25_score` produce meaningful differentiation.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::float_cmp
)]

use crate::point::{Point, SearchResult};
use crate::velesql::{evaluate_arithmetic, ScoreContext};
use crate::velesql::{ArithmeticExpr, ArithmeticOp};

// ============================================================================
// Helper: build SearchResult with optional component scores
// ============================================================================

fn make_result(id: u64, score: f32) -> SearchResult {
    SearchResult::new(Point::without_payload(id, vec![0.0; 4]), score)
}

fn make_result_with_components(
    id: u64,
    score: f32,
    components: Vec<(&'static str, f32)>,
) -> SearchResult {
    let mut result = SearchResult::new(Point::without_payload(id, vec![0.0; 4]), score);
    result.component_scores = Some(components.into());
    result
}

// ============================================================================
// A. ScoreContext resolve_variable with component scores
// ============================================================================

/// Nominal: component score takes priority over fallback search_score.
#[test]
fn test_resolve_variable_prefers_component_over_search_score() {
    let components: smallvec::SmallVec<[(&'static str, f32); 4]> =
        smallvec::smallvec![("vector_score", 0.9_f32), ("bm25_score", 0.4_f32),];
    let ctx = ScoreContext::with_components(0.65, None, Some(&components));

    let expr_vec = ArithmeticExpr::Variable("vector_score".to_string());
    let expr_bm25 = ArithmeticExpr::Variable("bm25_score".to_string());

    let vec_val = evaluate_arithmetic(&expr_vec, &ctx);
    let bm25_val = evaluate_arithmetic(&expr_bm25, &ctx);

    assert!(
        (vec_val - 0.9).abs() < 1e-5,
        "vector_score should resolve to component (0.9), got {vec_val}"
    );
    assert!(
        (bm25_val - 0.4).abs() < 1e-5,
        "bm25_score should resolve to component (0.4), got {bm25_val}"
    );
}

/// Nominal: when no component scores, falls back to search_score.
#[test]
fn test_resolve_variable_falls_back_to_search_score() {
    let ctx = ScoreContext::with_components(0.75, None, None);

    let expr = ArithmeticExpr::Variable("vector_score".to_string());
    let val = evaluate_arithmetic(&expr, &ctx);

    assert!(
        (val - 0.75).abs() < 1e-5,
        "Without components, vector_score should fall back to search_score (0.75), got {val}"
    );
}

/// Edge: component scores present but variable not in the list -> defaults to 0.
/// Bug #7: on a TAGGED result an absent built-in component defaults to 0.0 (per
/// VELESQL_SPEC), NOT the primary search_score — otherwise `bm25_score` on a
/// NEAR-only query would leak the vector score into hybrid formulas.
#[test]
fn test_resolve_variable_missing_component_defaults_to_zero() {
    let components: smallvec::SmallVec<[(&'static str, f32); 4]> =
        smallvec::smallvec![("vector_score", 0.9_f32),];
    let ctx = ScoreContext::with_components(0.65, None, Some(&components));

    // bm25_score not in a tagged component set -> defaults to 0.0
    let expr = ArithmeticExpr::Variable("bm25_score".to_string());
    let val = evaluate_arithmetic(&expr, &ctx);

    assert!(
        val.abs() < 1e-6,
        "Missing component on a tagged result must default to 0.0, got {val}"
    );
}

/// Edge: empty (but `Some`) component_scores still counts as tagged, so an
/// absent built-in defaults to 0.0 rather than the primary search_score.
#[test]
fn test_resolve_variable_empty_components_default_to_zero() {
    let components: smallvec::SmallVec<[(&'static str, f32); 4]> = smallvec::smallvec![];
    let ctx = ScoreContext::with_components(0.80, None, Some(&components));

    let expr = ArithmeticExpr::Variable("vector_score".to_string());
    let val = evaluate_arithmetic(&expr, &ctx);

    assert!(
        val.abs() < 1e-6,
        "Absent component on a tagged (empty) result must default to 0.0, got {val}"
    );
}

/// Bug #7 regression: when component_scores is Some (result was tagged), an
/// absent built-in component must resolve to 0.0, NOT the primary search_score.
/// `0.7 * vector_score + 0.3 * bm25_score` on a NEAR-only result (no bm25
/// component) must equal `0.7 * vector_score`, per VELESQL_SPEC (defaults to 0).
#[test]
fn test_absent_builtin_component_resolves_to_zero_when_tagged() {
    let components: smallvec::SmallVec<[(&'static str, f32); 4]> =
        smallvec::smallvec![("vector_score", 0.9_f32),];
    let ctx = ScoreContext::with_components(0.9, None, Some(&components));

    // bm25_score absent from a tagged result => 0.0.
    let expr = ArithmeticExpr::Variable("bm25_score".to_string());
    let val = evaluate_arithmetic(&expr, &ctx);
    assert!(
        val.abs() < 1e-6,
        "absent bm25_score on a tagged result must be 0.0, got {val}"
    );

    // 0.7 * vector_score + 0.3 * bm25_score == 0.7 * 0.9 == 0.63 (NOT 0.9).
    let weighted = ArithmeticExpr::BinaryOp {
        left: Box::new(ArithmeticExpr::BinaryOp {
            left: Box::new(ArithmeticExpr::Literal(0.7)),
            op: ArithmeticOp::Mul,
            right: Box::new(ArithmeticExpr::Variable("vector_score".to_string())),
        }),
        op: ArithmeticOp::Add,
        right: Box::new(ArithmeticExpr::BinaryOp {
            left: Box::new(ArithmeticExpr::Literal(0.3)),
            op: ArithmeticOp::Mul,
            right: Box::new(ArithmeticExpr::Variable("bm25_score".to_string())),
        }),
    };
    let w = evaluate_arithmetic(&weighted, &ctx);
    assert!(
        (w - 0.63).abs() < 1e-5,
        "0.7*vector_score + 0.3*bm25_score must be 0.63 (bm25 defaults to 0), got {w}"
    );
}

/// Edge: similarity() in arithmetic still resolves to search_score (fused),
/// NOT to a component score. This preserves backward compat.
#[test]
fn test_similarity_still_resolves_to_search_score() {
    let components: smallvec::SmallVec<[(&'static str, f32); 4]> =
        smallvec::smallvec![("vector_score", 0.9_f32),];
    let ctx = ScoreContext::with_components(0.65, None, Some(&components));

    let expr = ArithmeticExpr::Similarity(Box::new(crate::velesql::OrderByExpr::SimilarityBare));
    let val = evaluate_arithmetic(&expr, &ctx);

    assert!(
        (val - 0.65).abs() < 1e-5,
        "similarity() should always resolve to search_score (0.65), got {val}"
    );
}

/// Edge: fused_score resolves to search_score even when components exist.
#[test]
fn test_fused_score_resolves_to_search_score() {
    let components: smallvec::SmallVec<[(&'static str, f32); 4]> =
        smallvec::smallvec![("vector_score", 0.9_f32), ("bm25_score", 0.4_f32),];
    let ctx = ScoreContext::with_components(0.65, None, Some(&components));

    let expr = ArithmeticExpr::Variable("fused_score".to_string());
    let val = evaluate_arithmetic(&expr, &ctx);

    assert!(
        (val - 0.65).abs() < 1e-5,
        "fused_score should resolve to search_score (0.65), got {val}"
    );
}

// ============================================================================
// B. Weighted ordering produces different results with real component scores
// ============================================================================

/// Nominal: `0.7 * vector_score + 0.3 * bm25_score` differs from plain similarity().
#[test]
fn test_weighted_components_differ_from_similarity() {
    // Result A: high vector, low BM25 => fused = 0.7
    // Result B: low vector, high BM25 => fused = 0.7
    // Without component scores, ORDER BY any weighted expression is identical.
    // WITH component scores, the ordering changes.

    let components_a: smallvec::SmallVec<[(&'static str, f32); 4]> =
        smallvec::smallvec![("vector_score", 0.95_f32), ("bm25_score", 0.10_f32),];
    let components_b: smallvec::SmallVec<[(&'static str, f32); 4]> =
        smallvec::smallvec![("vector_score", 0.30_f32), ("bm25_score", 0.90_f32),];

    // Both have the same fused score.
    let ctx_a = ScoreContext::with_components(0.70, None, Some(&components_a));
    let ctx_b = ScoreContext::with_components(0.70, None, Some(&components_b));

    // Expression: 0.7 * vector_score + 0.3 * bm25_score
    let expr = ArithmeticExpr::BinaryOp {
        left: Box::new(ArithmeticExpr::BinaryOp {
            left: Box::new(ArithmeticExpr::Literal(0.7)),
            op: ArithmeticOp::Mul,
            right: Box::new(ArithmeticExpr::Variable("vector_score".to_string())),
        }),
        op: ArithmeticOp::Add,
        right: Box::new(ArithmeticExpr::BinaryOp {
            left: Box::new(ArithmeticExpr::Literal(0.3)),
            op: ArithmeticOp::Mul,
            right: Box::new(ArithmeticExpr::Variable("bm25_score".to_string())),
        }),
    };

    let val_a = evaluate_arithmetic(&expr, &ctx_a);
    let val_b = evaluate_arithmetic(&expr, &ctx_b);

    // A: 0.7 * 0.95 + 0.3 * 0.10 = 0.665 + 0.030 = 0.695
    // B: 0.7 * 0.30 + 0.3 * 0.90 = 0.210 + 0.270 = 0.480
    assert!((val_a - 0.695).abs() < 1e-4, "Expected 0.695, got {val_a}");
    assert!((val_b - 0.480).abs() < 1e-4, "Expected 0.480, got {val_b}");
    assert!(
        (val_a - val_b).abs() > 0.1,
        "Weighted expression should produce DIFFERENT values for A and B, \
         but got A={val_a}, B={val_b}"
    );
}

/// Nominal: ORDER BY single component equals ORDER BY similarity() for pure vector.
#[test]
fn test_single_component_matches_similarity_for_pure_vector() {
    let components: smallvec::SmallVec<[(&'static str, f32); 4]> =
        smallvec::smallvec![("vector_score", 0.85_f32),];
    // For pure vector search, fused score == vector_score.
    let ctx = ScoreContext::with_components(0.85, None, Some(&components));

    let expr_vec = ArithmeticExpr::Variable("vector_score".to_string());
    let expr_sim =
        ArithmeticExpr::Similarity(Box::new(crate::velesql::OrderByExpr::SimilarityBare));

    let vec_val = evaluate_arithmetic(&expr_vec, &ctx);
    let sim_val = evaluate_arithmetic(&expr_sim, &ctx);

    assert!(
        (vec_val - sim_val).abs() < 1e-5,
        "For pure vector, vector_score ({vec_val}) should equal similarity() ({sim_val})"
    );
}

// ============================================================================
// C. SearchResult component_scores field
// ============================================================================

/// Edge: serialization backward compat — component_scores None should not
/// appear in JSON output.
#[test]
fn test_component_scores_none_not_serialized() {
    let result = make_result(1, 0.5);
    let json = serde_json::to_string(&result).expect("serialize");
    assert!(
        !json.contains("component_scores"),
        "None component_scores should not appear in JSON: {json}"
    );
}

/// Edge: deserialization backward compat — old JSON without component_scores
/// should parse successfully.
#[test]
fn test_backward_compat_deserialization() {
    let json = r#"{"point":{"id":1,"vector":[0.1,0.2,0.3,0.4]},"score":0.85}"#;
    let result: SearchResult = serde_json::from_str(json).expect("deserialize");
    assert_eq!(result.point.id, 1);
    assert!((result.score - 0.85).abs() < 1e-5);
    assert!(
        result.component_scores.is_none(),
        "Legacy JSON should deserialize with None component_scores"
    );
}

// ============================================================================
// D. ScoreContext integration with compare_by_order_columns
// ============================================================================

/// Nominal: ScoreContext::new (old API) creates context without components.
#[test]
fn test_score_context_new_has_no_components() {
    let ctx = ScoreContext::new(0.5, None);
    let expr = ArithmeticExpr::Variable("vector_score".to_string());
    let val = evaluate_arithmetic(&expr, &ctx);

    // Should fall back to search_score since no components.
    assert!(
        (val - 0.5).abs() < 1e-5,
        "ScoreContext::new should have no components, falling back to 0.5, got {val}"
    );
}

/// Edge: payload variable still resolves from payload, not component_scores.
#[test]
fn test_payload_variable_not_affected_by_components() {
    let payload = serde_json::json!({"price": 42.0});
    let components: smallvec::SmallVec<[(&'static str, f32); 4]> =
        smallvec::smallvec![("vector_score", 0.9_f32),];
    let ctx = ScoreContext::with_components(0.5, Some(&payload), Some(&components));

    let expr = ArithmeticExpr::Variable("price".to_string());
    let val = evaluate_arithmetic(&expr, &ctx);

    assert!(
        (val - 42.0).abs() < 1e-3,
        "Payload variable 'price' should resolve from payload (42.0), got {val}"
    );
}

// ============================================================================
// E. Integration: ordering.rs compare_by_order_columns uses component scores
// ============================================================================

/// Integration: Arithmetic ORDER BY with component_scores produces correct
/// differentiation between results that share the same fused score.
#[cfg(feature = "persistence")]
#[test]
fn test_order_by_arithmetic_uses_component_scores() {
    use crate::collection::types::Collection;
    use crate::distance::DistanceMetric;

    let dir = tempfile::tempdir().expect("temp dir");
    let col = Collection::create(
        std::path::PathBuf::from(dir.path()),
        4,
        DistanceMetric::Cosine,
    )
    .expect("create");

    let points = vec![
        Point {
            id: 1,
            vector: vec![1.0, 0.0, 0.0, 0.0],
            payload: Some(serde_json::json!({"category": "a"})),
            sparse_vectors: None,
        },
        Point {
            id: 2,
            vector: vec![0.9, 0.1, 0.0, 0.0],
            payload: Some(serde_json::json!({"category": "b"})),
            sparse_vectors: None,
        },
    ];
    col.upsert(points).expect("upsert");

    // Manually build results with component_scores to verify ordering uses them.
    let mut results = vec![
        make_result_with_components(1, 0.70, vec![("vector_score", 0.95), ("bm25_score", 0.10)]),
        make_result_with_components(2, 0.70, vec![("vector_score", 0.30), ("bm25_score", 0.90)]),
    ];

    // ORDER BY 0.7 * vector_score + 0.3 * bm25_score DESC
    let order_by = vec![crate::velesql::SelectOrderBy {
        expr: crate::velesql::OrderByExpr::Arithmetic(ArithmeticExpr::BinaryOp {
            left: Box::new(ArithmeticExpr::BinaryOp {
                left: Box::new(ArithmeticExpr::Literal(0.7)),
                op: ArithmeticOp::Mul,
                right: Box::new(ArithmeticExpr::Variable("vector_score".to_string())),
            }),
            op: ArithmeticOp::Add,
            right: Box::new(ArithmeticExpr::BinaryOp {
                left: Box::new(ArithmeticExpr::Literal(0.3)),
                op: ArithmeticOp::Mul,
                right: Box::new(ArithmeticExpr::Variable("bm25_score".to_string())),
            }),
        }),
        descending: true,
    }];

    let params = std::collections::HashMap::new();
    col.apply_order_by(&mut results, &order_by, &params)
        .expect("order_by");

    // Result 1 (vector-heavy): 0.7*0.95 + 0.3*0.10 = 0.695
    // Result 2 (bm25-heavy):   0.7*0.30 + 0.3*0.90 = 0.480
    // DESC -> result 1 should come first.
    assert_eq!(
        results[0].point.id, 1,
        "High-vector result should sort first in DESC with vector-weighted formula"
    );
    assert_eq!(results[1].point.id, 2);
}

// ============================================================================
// F. Every vector-scored VelesQL path tags `vector_score`
// ============================================================================

/// Builds a 4-dim cosine collection whose points split across two categories.
#[cfg(feature = "persistence")]
fn scored_collection(dir: &tempfile::TempDir) -> crate::collection::types::Collection {
    use crate::collection::types::Collection;
    use crate::distance::DistanceMetric;

    let col = Collection::create(
        std::path::PathBuf::from(dir.path()),
        4,
        DistanceMetric::Cosine,
    )
    .expect("create");
    let points: Vec<Point> = (0..8_u64)
        .map(|i| Point {
            id: i + 1,
            vector: vec![1.0, i as f32 * 0.1, 0.0, 0.0],
            payload: Some(serde_json::json!({
                "category": if i % 2 == 0 { "a" } else { "b" }
            })),
            sparse_vectors: None,
        })
        .collect();
    col.upsert(points).expect("upsert");
    col
}

/// Runs `sql` with `$v` bound and asserts every row carries a
/// `vector_score` component equal to the row's similarity.
#[cfg(feature = "persistence")]
fn assert_rows_tag_vector_score(sql: &str) {
    let dir = tempfile::tempdir().expect("temp dir");
    let col = scored_collection(&dir);
    let mut params = std::collections::HashMap::new();
    params.insert("v".to_string(), serde_json::json!([1.0, 0.0, 0.0, 0.0]));

    let rows = col.execute_query_str(sql, &params).expect("query");
    assert!(!rows.is_empty(), "{sql}: the query must return rows");
    for row in &rows {
        let components = row
            .component_scores
            .as_deref()
            .unwrap_or_else(|| panic!("{sql}: row {} carries no component scores", row.point.id));
        let vector_score = components
            .iter()
            .find(|(name, _)| *name == "vector_score")
            .map_or_else(
                || panic!("{sql}: row {} has no vector_score", row.point.id),
                |(_, score)| *score,
            );
        assert!(
            (vector_score - row.score).abs() < 1e-6,
            "{sql}: row {} vector_score {vector_score} != similarity {}",
            row.point.id,
            row.score
        );
    }
}

/// Positive control: the plain `NEAR` path already tags its rows.
#[cfg(feature = "persistence")]
#[test]
fn test_plain_near_rows_tag_vector_score() {
    assert_rows_tag_vector_score("SELECT * FROM c WHERE vector NEAR $v LIMIT 5");
}

/// A `NEAR` combined with a metadata predicate tags its rows like a plain `NEAR`.
#[cfg(feature = "persistence")]
#[test]
fn test_filtered_near_rows_tag_vector_score() {
    assert_rows_tag_vector_score("SELECT * FROM c WHERE vector NEAR $v AND category = 'a' LIMIT 5");
}

/// `ORDER BY similarity(vector, $v)` scores every row against `$v`: the
/// score is the vector component, so the row is tagged with it.
#[cfg(feature = "persistence")]
#[test]
fn test_order_by_similarity_rows_tag_vector_score() {
    assert_rows_tag_vector_score("SELECT * FROM c ORDER BY similarity(vector, $v) DESC LIMIT 5");
}

/// The same with a metadata predicate restricting the scanned rows.
#[cfg(feature = "persistence")]
#[test]
fn test_filtered_order_by_similarity_rows_tag_vector_score() {
    assert_rows_tag_vector_score(
        "SELECT * FROM c WHERE category = 'b' ORDER BY similarity(vector, $v) DESC LIMIT 5",
    );
}

/// A `similarity()` threshold scores each row against `$v` too.
#[cfg(feature = "persistence")]
#[test]
fn test_similarity_threshold_rows_tag_vector_score() {
    assert_rows_tag_vector_score("SELECT * FROM c WHERE similarity(vector, $v) > 0.5 LIMIT 5");
}

/// A `NEAR` ordered by similarity keeps its tag through the re-sort.
#[cfg(feature = "persistence")]
#[test]
fn test_near_order_by_similarity_rows_tag_vector_score() {
    assert_rows_tag_vector_score(
        "SELECT * FROM c WHERE vector NEAR $v AND category = 'a' \
         ORDER BY similarity(vector, $v) DESC LIMIT 5",
    );
}

/// The exact `similarity()` scan (a threshold under `OR`) tags each row its
/// ranking leaf scored.
#[cfg(feature = "persistence")]
#[test]
fn test_similarity_scan_rows_tag_vector_score() {
    assert_rows_tag_vector_score(
        "SELECT * FROM c WHERE similarity(vector, $v) > 0.5 OR category = 'a' LIMIT 5",
    );
}

/// Runs `sql` with `$v` and `$w` bound over [`scored_collection`].
#[cfg(feature = "persistence")]
fn run(sql: &str) -> Vec<SearchResult> {
    let dir = tempfile::tempdir().expect("temp dir");
    let col = scored_collection(&dir);
    let mut params = std::collections::HashMap::new();
    params.insert("v".to_string(), serde_json::json!([1.0, 0.0, 0.0, 0.0]));
    params.insert("w".to_string(), serde_json::json!([0.0, 1.0, 0.0, 0.0]));
    let rows = col.execute_query_str(sql, &params).expect("query");
    assert!(!rows.is_empty(), "{sql}: the query must return rows");
    rows
}

/// Negative control: a row no vector scored carries no breakdown, so a
/// surface reports no `vector_score` for it.
#[cfg(feature = "persistence")]
#[test]
fn test_metadata_rows_carry_no_component_scores() {
    for sql in [
        "SELECT * FROM c WHERE category = 'a' LIMIT 5",
        // The scan's ranking leaf reads a named vector no point has.
        "SELECT * FROM c WHERE similarity(alt, $v) > 0.5 OR category = 'a' LIMIT 5",
        // The ORDER BY reads a named vector no point has: the worst key.
        "SELECT * FROM c WHERE category = 'a' ORDER BY similarity(alt, $v) DESC LIMIT 5",
    ] {
        for row in run(sql) {
            assert!(
                row.component_scores.is_none(),
                "{sql}: row {} must carry no component scores, got {:?}",
                row.point.id,
                row.component_scores
            );
        }
    }
}

/// A `NEAR` row ordered by its similarity to ANOTHER vector keeps the
/// breakdown of the search that found it: `vector_score` stays its `NEAR`
/// score while the row's score becomes the ORDER BY similarity.
#[cfg(feature = "persistence")]
#[test]
fn test_near_rows_ordered_by_another_vector_keep_their_near_breakdown() {
    let near: std::collections::HashMap<u64, f32> =
        run("SELECT * FROM c WHERE vector NEAR $v LIMIT 8")
            .into_iter()
            .map(|r| (r.point.id, r.score))
            .collect();
    let rows =
        run("SELECT * FROM c WHERE vector NEAR $v ORDER BY similarity(vector, $w) DESC LIMIT 8");
    let mut differs = false;
    for row in &rows {
        let components = row
            .component_scores
            .as_deref()
            .expect("a NEAR row is tagged");
        assert_eq!(components.len(), 1, "row {}: {components:?}", row.point.id);
        let (name, vector_score) = components[0];
        assert_eq!(name, "vector_score");
        assert!((vector_score - near[&row.point.id]).abs() < 1e-6);
        differs |= (vector_score - row.score).abs() > 1e-3;
    }
    assert!(differs, "the fixture must tell the two vectors apart");
}

/// The exact graph-anchored `NEAR` scoring (a few anchors) tags its rows.
#[cfg(feature = "persistence")]
#[test]
fn test_anchored_near_rows_tag_vector_score() {
    let dir = tempfile::tempdir().expect("temp dir");
    let col = scored_collection(&dir);
    let anchors: std::collections::HashSet<u64> = [2, 4, 6].into_iter().collect();
    let rows = col
        .search_near_with_anchor_ids(
            &[1.0, 0.0, 0.0, 0.0],
            &anchors,
            None,
            3,
            &crate::collection::search::query::QuerySearchOptions::default(),
        )
        .expect("anchored search");
    assert_eq!(rows.len(), 3);
    for row in &rows {
        assert_eq!(
            row.component_scores.as_deref(),
            Some(&[("vector_score", row.score)][..]),
            "row {}",
            row.point.id
        );
    }
}
