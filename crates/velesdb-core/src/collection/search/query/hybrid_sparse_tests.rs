//! Integration tests for hybrid dense+sparse search execution.

use crate::collection::types::Collection;
use crate::fusion::FusionStrategy;
use crate::index::sparse::SparseVector;
use crate::point::Point;
use std::collections::{BTreeMap, HashMap};
use tempfile::TempDir;

/// Helper: create a collection and insert points with both dense and sparse vectors.
fn setup_hybrid_collection() -> (TempDir, Collection) {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("hybrid_col");
    let col = Collection::create(path, 4, crate::distance::DistanceMetric::Cosine)
        .expect("Failed to create collection");

    // Insert 12 points with varying dense + sparse profiles.
    // Points 0-5: have both dense and sparse vectors (term 1, 2).
    // Points 6-9: dense only.
    // Points 10-11: have sparse only (dense vector still required by collection schema).
    let mut points = Vec::new();
    for i in 0u64..12 {
        #[allow(clippy::cast_precision_loss)]
        let fi = i as f32;
        let dense = vec![fi / 12.0, 0.5, 0.3, 0.1];
        let sparse = if (6..10).contains(&i) {
            None
        } else {
            let mut map = BTreeMap::new();
            // Different weights per point so sparse search produces ranking.
            #[allow(clippy::cast_precision_loss)]
            let w = 1.0 + i as f32;
            map.insert(
                String::new(), // default sparse index name
                SparseVector::new(vec![(1, w), (2, 0.5)]),
            );
            Some(map)
        };
        points.push(Point {
            id: i,
            vector: dense,
            payload: Some(serde_json::json!({ "idx": i })),
            sparse_vectors: sparse,
        });
    }
    col.upsert(points).expect("upsert failed");
    (dir, col)
}

// -----------------------------------------------------------------------
// Sparse-only tests
// -----------------------------------------------------------------------

#[test]
fn test_sparse_only_search() {
    let (_dir, col) = setup_hybrid_collection();

    let sparse_query = SparseVector::new(vec![(1, 1.0), (2, 1.0)]);
    let svs = crate::velesql::SparseVectorSearch {
        vector: crate::velesql::SparseVectorExpr::Literal(sparse_query),
        index_name: None,
    };

    let results = col
        .execute_sparse_search(&svs, &HashMap::new(), None, 5)
        .expect("sparse search failed");

    assert!(!results.is_empty(), "Should find sparse results");
    assert!(results.len() <= 5, "Should respect limit");

    // Results should be ordered by score descending.
    for i in 1..results.len() {
        assert!(
            results[i - 1].score >= results[i].score,
            "Results must be sorted by score descending: {} < {}",
            results[i - 1].score,
            results[i].score
        );
    }
}

// -----------------------------------------------------------------------
// Hybrid dense+sparse with RRF
// -----------------------------------------------------------------------

#[test]
fn test_hybrid_dense_sparse_rrf() {
    let (_dir, col) = setup_hybrid_collection();

    // Dense query: close to point 11 (0.917, 0.5, 0.3, 0.1)
    let dense_query = vec![0.9, 0.5, 0.3, 0.1];

    // Sparse query: strong match for term 1 (points with high term-1 weight win)
    let sparse_query = SparseVector::new(vec![(1, 1.0), (2, 1.0)]);
    let svs = crate::velesql::SparseVectorSearch {
        vector: crate::velesql::SparseVectorExpr::Literal(sparse_query),
        index_name: None,
    };

    let results = col
        .execute_hybrid_search_with_strategy(
            &dense_query,
            &svs,
            &HashMap::new(),
            None,
            10,
            &FusionStrategy::rrf_default(),
        )
        .expect("hybrid search failed");

    assert!(!results.is_empty(), "Hybrid search should return results");

    // Verify fused results contain docs from both dense and sparse hits.
    let result_ids: Vec<u64> = results.iter().map(|r| r.point.id).collect();
    // Point 11 should be present (has both dense proximity and sparse vector).
    assert!(
        result_ids.contains(&11),
        "Point 11 should appear in hybrid results (dense-close + sparse-hit)"
    );
}

// -----------------------------------------------------------------------
// Hybrid with RSF strategy
// -----------------------------------------------------------------------

#[test]
fn test_hybrid_dense_sparse_rsf() {
    let (_dir, col) = setup_hybrid_collection();

    let dense_query = vec![0.9, 0.5, 0.3, 0.1];
    let sparse_query = SparseVector::new(vec![(1, 1.0), (2, 1.0)]);
    let svs = crate::velesql::SparseVectorSearch {
        vector: crate::velesql::SparseVectorExpr::Literal(sparse_query),
        index_name: None,
    };

    let rsf_strategy = crate::fusion::FusionStrategy::relative_score(0.6, 0.4).unwrap();

    let results = col
        .execute_hybrid_search_with_strategy(
            &dense_query,
            &svs,
            &HashMap::new(),
            None,
            10,
            &rsf_strategy,
        )
        .expect("hybrid RSF search failed");

    assert!(
        !results.is_empty(),
        "RSF hybrid search should return results"
    );

    // Results should be scored and ordered
    for i in 1..results.len() {
        assert!(
            results[i - 1].score >= results[i].score,
            "RSF results should be sorted descending"
        );
    }
}

// -----------------------------------------------------------------------
// Graceful degradation: one branch empty
// -----------------------------------------------------------------------

#[test]
fn test_hybrid_empty_sparse_branch() {
    let (_dir, col) = setup_hybrid_collection();

    let dense_query = vec![0.9, 0.5, 0.3, 0.1];
    // Query on a term that no document has -> empty sparse branch
    let sparse_query = SparseVector::new(vec![(99999, 1.0)]);
    let svs = crate::velesql::SparseVectorSearch {
        vector: crate::velesql::SparseVectorExpr::Literal(sparse_query),
        index_name: None,
    };

    let results = col
        .execute_hybrid_search_with_strategy(
            &dense_query,
            &svs,
            &HashMap::new(),
            None,
            5,
            &FusionStrategy::rrf_default(),
        )
        .expect("hybrid search with empty sparse should succeed");

    // Should gracefully fall back to dense-only results.
    assert!(
        !results.is_empty(),
        "Should return dense results when sparse is empty"
    );
    let ids: Vec<u64> = results.iter().map(|r| r.point.id).collect();
    assert!(
        ids.iter().any(|&id| (6..10).contains(&id)),
        "Dense-fallback must surface dense-only points (ids 6-9), got {ids:?}"
    );
}

/// `NEAR $dense AND SPARSE_NEAR $sparse` with a dense vector of the wrong
/// dimension fails the query: the dense branch's error used to be dropped,
/// and the query answered with the sparse hits alone.
#[test]
fn test_hybrid_dense_dimension_mismatch_fails_the_query() {
    let (_dir, col) = setup_hybrid_collection();
    let svs = crate::velesql::SparseVectorSearch {
        vector: crate::velesql::SparseVectorExpr::Literal(SparseVector::new(vec![(1, 1.0)])),
        index_name: None,
    };

    let err = col
        .execute_hybrid_search_with_strategy(
            &[0.9, 0.5],
            &svs,
            &HashMap::new(),
            None,
            5,
            &FusionStrategy::rrf_default(),
        )
        .expect_err("a 2-dim dense vector on a 4-dim collection must fail");

    assert!(
        matches!(
            err,
            crate::error::Error::DimensionMismatch {
                expected: 4,
                actual: 2
            }
        ),
        "got {err:?}"
    );
}

/// `SPARSE_NEAR ... USING 'missing'` names no sparse index: the hybrid query
/// fails exactly like the sparse-only one, instead of fusing an empty branch.
#[test]
fn test_hybrid_unknown_sparse_index_fails_like_sparse_only() {
    let (_dir, col) = setup_hybrid_collection();
    let svs = crate::velesql::SparseVectorSearch {
        vector: crate::velesql::SparseVectorExpr::Literal(SparseVector::new(vec![(1, 1.0)])),
        index_name: Some("missing".to_string()),
    };

    let hybrid = col
        .execute_hybrid_search_with_strategy(
            &[0.9, 0.5, 0.3, 0.1],
            &svs,
            &HashMap::new(),
            None,
            5,
            &FusionStrategy::rrf_default(),
        )
        .expect_err("an unknown sparse index must fail the hybrid query");
    let sparse_only = col
        .execute_sparse_search(&svs, &HashMap::new(), None, 5)
        .expect_err("precondition: the sparse-only query fails");

    assert_eq!(hybrid.to_string(), sparse_only.to_string());
}

/// Both leaves rank and both are TRUE as booleans, so `NEAR OR SPARSE_NEAR`
/// is the same hybrid fusion as `NEAR AND SPARSE_NEAR`. The dense vector under
/// the `OR` used to go unseen, leaving a sparse-only search.
#[test]
fn test_near_or_sparse_near_is_the_hybrid_fusion() {
    let (_dir, col) = setup_hybrid_collection();
    // Dense ranks the low ids first, sparse the high ids: the fusion differs
    // from either ranking alone.
    let params = HashMap::from([("d".to_string(), serde_json::json!([0.0, 0.5, 0.3, 0.1]))]);
    let ids = |sql: &str| -> Vec<u64> {
        let query = crate::velesql::Parser::parse(sql).expect("parse");
        col.execute_query(&query, &params)
            .expect("execute")
            .iter()
            .map(|r| r.point.id)
            .collect()
    };

    let conjunction =
        ids("SELECT * FROM docs WHERE vector NEAR $d AND vector SPARSE_NEAR {1: 1.0} LIMIT 6");
    let disjunction =
        ids("SELECT * FROM docs WHERE vector NEAR $d OR vector SPARSE_NEAR {1: 1.0} LIMIT 6");
    let sparse_only = ids("SELECT * FROM docs WHERE vector SPARSE_NEAR {1: 1.0} LIMIT 6");

    assert_ne!(
        conjunction, sparse_only,
        "precondition: fusion is observable"
    );
    assert_eq!(disjunction, conjunction);
}

// -----------------------------------------------------------------------
// ORDER BY sparse_score on a SPARSE_NEAR query (backlog #20)
// -----------------------------------------------------------------------

/// On a plain `SPARSE_NEAR` query, ranking by the built-in `sparse_score`
/// variable requires the **arithmetic** form (`sparse_score * 1.0`), which
/// resolves the component variable. The setup gives each sparse-bearing point a
/// term-1 weight of `1.0 + id`, so higher ids score strictly higher and the
/// query must come back in descending-score order (id 11 first). This locks the
/// SPEC's documented arithmetic-form behavior.
#[test]
fn test_sparse_near_order_by_sparse_score_arithmetic_desc() {
    let (_dir, col) = setup_hybrid_collection();

    let results = col
        .execute_query_str(
            "SELECT * FROM docs WHERE vector SPARSE_NEAR {1: 1.0} ORDER BY sparse_score * 1.0 DESC LIMIT 6",
            &HashMap::new(),
        )
        .expect("SPARSE_NEAR ORDER BY sparse_score * 1.0 DESC must execute");

    assert!(
        !results.is_empty(),
        "SPARSE_NEAR ORDER BY sparse_score must return sparse-bearing rows"
    );
    // sparse_score DESC => non-increasing scores.
    for w in results.windows(2) {
        assert!(
            w[0].score >= w[1].score - 1e-6,
            "ORDER BY sparse_score * 1.0 DESC must yield non-increasing scores: {} then {}",
            w[0].score,
            w[1].score
        );
    }
    // Highest term-1 weight (id 11, weight 12.0) must rank first.
    assert_eq!(
        results[0].point.id, 11,
        "highest term-1 weight (id 11) must be first under sparse_score * 1.0 DESC"
    );
}

/// A **bare** `ORDER BY sparse_score DESC` ranks by the sparse component score,
/// resolved from the component breakdown exactly like the arithmetic form — it is
/// no longer a silent payload-field no-op.
#[test]
fn test_sparse_near_order_by_bare_sparse_score_sorts_desc() {
    let (_dir, col) = setup_hybrid_collection();

    let results = col
        .execute_query_str(
            "SELECT * FROM docs WHERE vector SPARSE_NEAR {1: 1.0} ORDER BY sparse_score DESC LIMIT 6",
            &HashMap::new(),
        )
        .expect("bare SPARSE_NEAR ORDER BY sparse_score must execute");

    // Sparse-bearing points are ids 0-5 and 10-11; only ids >= 2 carry a term-1
    // hit in the candidate window. The bare ordering now resolves the built-in
    // sparse_score, so rows come back in DESCENDING sparse-score order — identical
    // to the arithmetic form `ORDER BY sparse_score * 1.0 DESC`.
    let ids: Vec<u64> = results.iter().map(|r| r.point.id).collect();
    assert_eq!(
        ids,
        vec![11, 10, 5, 4, 3, 2],
        "bare ORDER BY sparse_score DESC ranks by the sparse component score"
    );
}

/// A `SPARSE_NEAR` row carries no component breakdown, so every component
/// variable reads its primary score: `ORDER BY vector_score DESC` sorts as
/// `ORDER BY sparse_score DESC` does. The specification's score-variable
/// table says so; it used to promise `0` for the three other components.
#[test]
fn test_sparse_near_rows_read_their_sparse_score_for_every_component() {
    let (_dir, col) = setup_hybrid_collection();
    let ranked_by = |variable: &str| {
        let query = format!(
            "SELECT * FROM docs WHERE vector SPARSE_NEAR {{1: 1.0}} ORDER BY {variable} DESC LIMIT 6"
        );
        col.execute_query_str(&query, &HashMap::new())
            .expect("test: a SPARSE_NEAR query ordered by a score variable runs")
    };

    let by_sparse = ranked_by("sparse_score");
    assert!(by_sparse.iter().all(|r| r.component_scores.is_none()));
    let ids =
        |rows: &[crate::point::SearchResult]| rows.iter().map(|r| r.point.id).collect::<Vec<u64>>();
    assert_eq!(ids(&by_sparse), vec![11, 10, 5, 4, 3, 2]);
    for variable in ["vector_score", "bm25_score", "graph_score"] {
        assert_eq!(ids(&ranked_by(variable)), ids(&by_sparse), "{variable}");
    }
}

/// A `LET` binding of the sparse score ranks a SPARSE_NEAR's rows as the
/// variable itself does, and shows its value.
#[test]
fn test_sparse_near_let_binding_reads_the_sparse_score() {
    let (_dir, col) = setup_hybrid_collection();
    let run = |sql: &str| {
        col.execute_query_str(sql, &HashMap::new())
            .expect("test: SPARSE_NEAR")
    };

    let search = "SELECT * FROM docs WHERE vector SPARSE_NEAR {1: 1.0} ORDER BY";
    let bound = run(&format!("LET s = sparse_score * 2 {search} s DESC LIMIT 5"));
    let plain = run(&format!("{search} sparse_score DESC LIMIT 5"));
    assert_eq!(bound.len(), 5);
    for (bound, plain) in bound.iter().zip(&plain) {
        assert_eq!(bound.point.id, plain.point.id);
        let payload = bound.point.payload.as_ref().expect("test: payload");
        let s = payload["s"].as_f64().expect("test: binding");
        assert!((s - f64::from(plain.score) * 2.0).abs() < 1e-5, "{payload}");
    }
}

// -----------------------------------------------------------------------
// Sparse vector parameter resolution
// -----------------------------------------------------------------------

#[test]
fn test_resolve_sparse_vector_structured() {
    let mut params = HashMap::new();
    params.insert(
        "sv".to_string(),
        serde_json::json!({ "indices": [1, 2, 3], "values": [0.5, 0.3, 0.1] }),
    );

    let expr = crate::velesql::SparseVectorExpr::Parameter("sv".to_string());
    let sv = expr.resolve(&params).expect("resolve failed");
    assert_eq!(sv.indices, vec![1, 2, 3]);
    assert_eq!(sv.values, vec![0.5, 0.3, 0.1]);
}

#[test]
fn test_resolve_sparse_vector_shorthand() {
    let mut params = HashMap::new();
    params.insert(
        "sv".to_string(),
        serde_json::json!({ "10": 0.8, "20": 0.3 }),
    );

    let expr = crate::velesql::SparseVectorExpr::Parameter("sv".to_string());
    let sv = expr.resolve(&params).expect("resolve failed");
    assert_eq!(sv.nnz(), 2);
    // Values should be present (order from BTreeMap is sorted by string key)
    assert!(sv.indices.contains(&10));
    assert!(sv.indices.contains(&20));
    assert!(
        sv.values.iter().any(|&v| (v - 0.8_f32).abs() < 1e-5),
        "weight 0.8 for index 10 must survive shorthand parse"
    );
    assert!(
        sv.values.iter().any(|&v| (v - 0.3_f32).abs() < 1e-5),
        "weight 0.3 for index 20 must survive shorthand parse"
    );
}

#[test]
fn test_resolve_sparse_vector_missing_param() {
    let params = HashMap::new();
    let expr = crate::velesql::SparseVectorExpr::Parameter("missing".to_string());
    let err = expr
        .resolve(&params)
        .expect_err("test: $missing is not bound");
    assert!(
        matches!(&err, crate::error::Error::QueryParameter { name, .. } if name == "missing"),
        "{err}"
    );
}

/// A sparse-vector parameter of the wrong shape — not an object, mismatched
/// `indices`/`values`, a key that is no index, a weight that is no number —
/// is a parameter error (`VELES-038`) naming it, not a generic query error.
#[test]
fn test_resolve_sparse_vector_refuses_a_parameter_of_the_wrong_type() {
    let expr = crate::velesql::SparseVectorExpr::Parameter("sv".to_string());
    for bound in [
        serde_json::json!([1, 2]),
        serde_json::json!({ "indices": ["a"], "values": [0.5] }),
        serde_json::json!({ "indices": [1], "values": ["a"] }),
        serde_json::json!({ "x": 0.5 }),
        serde_json::json!({ "1": "heavy" }),
    ] {
        let params = HashMap::from([("sv".to_string(), bound.clone())]);
        let err = expr.resolve(&params).expect_err("test: wrong shape");
        assert!(
            matches!(&err, crate::error::Error::QueryParameter { name, .. } if name == "sv"),
            "{bound}: {err}"
        );
    }
}

/// A JSON weight past `f32::MAX` narrows to infinity: VelesQL refuses it as
/// every typed sparse search does, in both parameter shapes.
#[test]
fn test_resolve_sparse_vector_refuses_a_weight_past_f32() {
    let expr = crate::velesql::SparseVectorExpr::Parameter("sv".to_string());
    for shape in [
        serde_json::json!({ "10": 1e300 }),
        serde_json::json!({ "indices": [10], "values": [1e300] }),
    ] {
        let params = HashMap::from([("sv".to_string(), shape.clone())]);
        let err = expr
            .resolve(&params)
            .expect_err("an infinite weight is refused");
        assert_eq!(err.code(), "VELES-005", "{shape}: {err}");
    }
}

/// A scalar `ORDER BY` on a `SPARSE_NEAR` query ranks the whole match set, not
/// the `LIMIT` best-scoring rows: the setup scores higher ids higher, so a
/// fetch capped at `LIMIT 2` returned ids 10 and 11, sorted, instead of 0 and 1.
#[test]
fn test_sparse_near_scalar_order_by_ranks_every_match() {
    let (_dir, col) = setup_hybrid_collection();

    let results = col
        .execute_query_str(
            "SELECT * FROM docs WHERE vector SPARSE_NEAR {1: 1.0} ORDER BY idx ASC LIMIT 2",
            &HashMap::new(),
        )
        .expect("SPARSE_NEAR ORDER BY idx must execute");

    let ids: Vec<u64> = results.iter().map(|r| r.point.id).collect();
    assert_eq!(ids, [0, 1]);
}

// -----------------------------------------------------------------------
// SPARSE_NEAR under a selective payload filter
// -----------------------------------------------------------------------

/// `SPARSE_NEAR ... AND <payload filter>` returns the best points the filter
/// accepts, however far down the sparse ranking they sit. The three accepted
/// points here are the three *lowest*-scored of 200; an oversampling window
/// (`8 * LIMIT` candidates) never reached them and the query answered nothing.
#[test]
fn test_sparse_near_with_a_selective_payload_filter_is_exact() {
    let dir = TempDir::new().unwrap();
    let col = Collection::create(
        dir.path().join("selective"),
        4,
        crate::distance::DistanceMetric::Cosine,
    )
    .expect("create collection");
    let points: Vec<Point> = (0u64..200)
        .map(|i| {
            #[allow(clippy::cast_precision_loss)]
            let weight = 1.0 + i as f32;
            Point {
                id: i,
                vector: vec![0.5, 0.5, 0.3, 0.1],
                payload: Some(serde_json::json!({ "idx": i })),
                sparse_vectors: Some(BTreeMap::from([(
                    String::new(),
                    SparseVector::new(vec![(1, weight)]),
                )])),
            }
        })
        .collect();
    col.upsert(points).expect("upsert");

    let query = crate::velesql::Parser::parse(
        "SELECT * FROM docs WHERE vector SPARSE_NEAR {1: 1.0} AND idx < 3 LIMIT 2",
    )
    .expect("parse");
    let ids: Vec<u64> = col
        .execute_query(&query, &HashMap::new())
        .expect("execute")
        .iter()
        .map(|r| r.point.id)
        .collect();

    assert_eq!(ids, vec![2, 1]);
}
