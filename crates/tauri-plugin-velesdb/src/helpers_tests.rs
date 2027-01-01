use super::*;
use velesdb_core::distance::DistanceMetric;
use velesdb_core::StorageMode;

#[test]
fn test_parse_metric_valid() {
    assert!(matches!(parse_metric("cosine"), Ok(DistanceMetric::Cosine)));
    assert!(matches!(
        parse_metric("EUCLIDEAN"),
        Ok(DistanceMetric::Euclidean)
    ));
    assert!(matches!(parse_metric("l2"), Ok(DistanceMetric::Euclidean)));
    assert!(matches!(
        parse_metric("dot"),
        Ok(DistanceMetric::DotProduct)
    ));
}

#[test]
fn test_parse_metric_invalid() {
    assert!(parse_metric("unknown").is_err());
}

#[test]
fn test_parse_storage_mode_valid() {
    assert!(matches!(parse_storage_mode("full"), Ok(StorageMode::Full)));
    assert!(matches!(parse_storage_mode("sq8"), Ok(StorageMode::SQ8)));
    assert!(matches!(
        parse_storage_mode("binary"),
        Ok(StorageMode::Binary)
    ));
    assert!(matches!(
        parse_storage_mode("pq"),
        Ok(StorageMode::ProductQuantization)
    ));
    assert!(matches!(
        parse_storage_mode("rabitq"),
        Ok(StorageMode::RaBitQ)
    ));
    // Case-insensitive (delegates to core `StorageMode::from_str`).
    assert!(matches!(
        parse_storage_mode("RaBitQ"),
        Ok(StorageMode::RaBitQ)
    ));
}

#[test]
fn test_metric_roundtrip() {
    for metric in [
        DistanceMetric::Cosine,
        DistanceMetric::Euclidean,
        DistanceMetric::DotProduct,
        DistanceMetric::Hamming,
        DistanceMetric::Jaccard,
    ] {
        let s = metric_to_string(metric);
        assert_eq!(parse_metric(s).unwrap(), metric);
    }
}

#[test]
fn test_storage_mode_roundtrip() {
    for mode in [
        StorageMode::Full,
        StorageMode::SQ8,
        StorageMode::Binary,
        StorageMode::ProductQuantization,
        StorageMode::RaBitQ,
    ] {
        let s = storage_mode_to_string(mode);
        assert_eq!(parse_storage_mode(s).unwrap(), mode);
    }
}

#[cfg(feature = "persistence")]
#[test]
fn test_parse_search_quality_none_returns_none() {
    assert!(parse_search_quality(&None)
        .expect("test: should succeed for None")
        .is_none());
}

#[cfg(feature = "persistence")]
#[test]
fn test_parse_search_quality_named_modes() {
    for mode in ["fast", "balanced", "accurate", "perfect", "auto"] {
        assert!(
            parse_search_quality(&Some(mode.to_string()))
                .expect("test: named mode should succeed")
                .is_some(),
            "mode '{mode}' should parse successfully"
        );
    }
}

#[cfg(feature = "persistence")]
#[test]
fn test_parse_search_quality_custom_and_adaptive() {
    let custom =
        parse_search_quality(&Some("custom:256".to_string())).expect("test: custom should succeed");
    assert_eq!(custom, Some(velesdb_core::SearchQuality::Custom(256)));

    let adaptive = parse_search_quality(&Some("adaptive:32:512".to_string()))
        .expect("test: adaptive should succeed");
    assert_eq!(
        adaptive,
        Some(velesdb_core::SearchQuality::Adaptive {
            min_ef: 32,
            max_ef: 512,
        })
    );
}

#[cfg(feature = "persistence")]
#[test]
fn test_parse_search_quality_invalid() {
    assert!(parse_search_quality(&Some("nonexistent".to_string())).is_err());
    assert!(parse_search_quality(&Some(String::new())).is_err());
    assert!(parse_search_quality(&Some("custom:abc".to_string())).is_err());
    assert!(parse_search_quality(&Some("adaptive:512:32".to_string())).is_err());
    // An ef outside the ef_search range, as the server refuses it (#2275).
    let err = parse_search_quality(&Some("custom:5000".to_string())).expect_err("out of range");
    assert!(
        err.to_string().contains("got 5000"),
        "names the value: {err}"
    );
    let err = parse_search_quality(&Some("acurate".to_string())).expect_err("typo");
    assert!(
        err.to_string().contains("balanced"),
        "names the accepted forms: {err}"
    );
}

// =====================================================================
// Fusion strategy tests
// =====================================================================

#[test]
fn test_parse_fusion_strategy_valid_strategies() {
    use velesdb_core::fusion::FusionStrategy;

    assert!(matches!(
        parse_fusion_strategy("rrf", None),
        Ok(FusionStrategy::RRF { k: 60 })
    ));
    assert!(matches!(
        parse_fusion_strategy("average", None),
        Ok(FusionStrategy::Average)
    ));
    assert!(matches!(
        parse_fusion_strategy("maximum", None),
        Ok(FusionStrategy::Maximum)
    ));
    assert!(matches!(
        parse_fusion_strategy("weighted", None),
        Ok(FusionStrategy::Weighted { .. })
    ));
    assert!(matches!(
        parse_fusion_strategy("relative_score", None),
        Ok(FusionStrategy::RelativeScore { .. })
    ));
    assert!(matches!(
        parse_fusion_strategy("rsf", None),
        Ok(FusionStrategy::RelativeScore { .. })
    ));
}

#[test]
fn test_parse_fusion_strategy_rrf_custom_k() {
    use velesdb_core::fusion::FusionStrategy;

    let params = serde_json::json!({ "k": 30 });
    let result = parse_fusion_strategy("rrf", Some(&params)).expect("test: valid RRF k");
    assert!(matches!(result, FusionStrategy::RRF { k: 30 }));
}

#[test]
fn test_parse_fusion_strategy_unknown_returns_error() {
    let result = parse_fusion_strategy("nonexistent", None);
    assert!(result.is_err(), "unknown strategy should return error");
}

#[test]
fn test_parse_fusion_strategy_case_insensitive() {
    assert!(parse_fusion_strategy("RRF", None).is_ok());
    assert!(parse_fusion_strategy("Average", None).is_ok());
    assert!(parse_fusion_strategy("MAXIMUM", None).is_ok());
}

/// Tauri refused `avg` and `max`, which every other surface accepts: the
/// name grammar is core's now.
#[test]
fn test_parse_fusion_strategy_accepts_cores_aliases() {
    use velesdb_core::fusion::FusionStrategy;

    assert_eq!(
        parse_fusion_strategy("avg", None).expect("test: avg"),
        FusionStrategy::Average
    );
    assert_eq!(
        parse_fusion_strategy("max", None).expect("test: max"),
        FusionStrategy::Maximum
    );
}

#[test]
fn test_parse_fusion_strategy_defaults_are_cores() {
    use velesdb_core::fusion::FusionStrategy;

    assert_eq!(
        parse_fusion_strategy("weighted", None).expect("test: weighted"),
        FusionStrategy::weighted_default()
    );
    let params = serde_json::json!({ "denseWeight": 0.7 });
    assert_eq!(
        parse_fusion_strategy("rsf", Some(&params)).expect("test: one rsf weight"),
        FusionStrategy::relative_score(0.7, 1.0 - 0.7).expect("test: valid pair")
    );
}

/// Weights were built as enum literals and only refused when the fusion
/// ran; they are refused when the strategy is built now.
#[test]
fn test_parse_fusion_strategy_refuses_invalid_weights() {
    let params = serde_json::json!({ "avgWeight": 0.9, "maxWeight": 0.9, "hitWeight": 0.9 });
    let error = parse_fusion_strategy("weighted", Some(&params))
        .expect_err("test: weights summing to 2.7 must be refused");
    assert!(error.to_string().contains("sum to 1.0"), "{error}");
}

/// `weighted_rrf`'s per-branch weights ride `params` under any of the three
/// key spellings, and `k` reads through the same `rrf_k` path `rrf` uses.
#[test]
fn test_parse_fusion_strategy_weighted_rrf() {
    use velesdb_core::fusion::FusionStrategy;

    for key in ["weights", "branch_weights", "branchWeights"] {
        let params = serde_json::json!({ key: [0.7, 0.3] });
        assert_eq!(
            parse_fusion_strategy("weighted_rrf", Some(&params))
                .unwrap_or_else(|e| panic!("test: '{key}' must parse: {e}")),
            FusionStrategy::weighted_rrf(vec![0.7, 0.3], 60.0).expect("test: valid"),
            "'{key}'"
        );
    }

    let params = serde_json::json!({ "weights": [0.7, 0.3], "k": 10 });
    assert_eq!(
        parse_fusion_strategy("weighted_rrf", Some(&params)).expect("test: weighted_rrf with k"),
        FusionStrategy::weighted_rrf(vec![0.7, 0.3], 10.0).expect("test: valid")
    );
}

#[test]
fn test_parse_fusion_strategy_weighted_rrf_missing_weights() {
    let error = parse_fusion_strategy("weighted_rrf", None)
        .expect_err("test: weighted_rrf without weights must be refused");
    assert!(
        error.to_string().contains("one weight per branch"),
        "{error}"
    );
}

// =====================================================================
// require_collection type-check tests
// =====================================================================

#[cfg(feature = "persistence")]
#[test]
fn test_require_collection_accepts_graph_and_metadata_via_vector_view() {
    let tmp = tempfile::TempDir::new().expect("test: create temp dir");
    let db = velesdb_core::Database::open(tmp.path().to_str().expect("test: path"))
        .expect("test: open db");
    db.create_graph_collection("kg", velesdb_core::GraphSchema::schemaless())
        .expect("test: create graph collection");
    db.create_metadata_collection("meta")
        .expect("test: create metadata collection");

    for name in ["kg", "meta"] {
        assert!(
            require_collection(&db, name).is_ok(),
            "require_collection must accept '{name}' through its vector view"
        );
    }
}

/// A graph's `count` is its node count, as every core surface reports it:
/// it read the vector store, so a graph without embeddings holding nodes
/// answered `count: 0`.
#[cfg(feature = "persistence")]
#[test]
fn test_collection_info_counts_the_nodes_of_a_graph() {
    let tmp = tempfile::TempDir::new().expect("test: create temp dir");
    let db = velesdb_core::Database::open(tmp.path().to_str().expect("test: path"))
        .expect("test: open db");
    db.create_graph_collection("kg", velesdb_core::GraphSchema::schemaless())
        .expect("test: create graph collection");
    let graph = db.get_graph_collection("kg").expect("test: graph");
    graph
        .upsert_node_payload(1, &serde_json::json!({}))
        .expect("test: node 1");
    graph
        .upsert_node_payload(2, &serde_json::json!({}))
        .expect("test: node 2");

    let any = db.get_any_collection("kg").expect("test: any");
    let info = collection_info("kg".to_string(), &any);
    assert_eq!(info.count, 2);
    assert_eq!(info.storage_mode, "graph");
}

#[cfg(feature = "persistence")]
#[test]
fn test_require_collection_still_rejects_missing_collection() {
    let tmp = tempfile::TempDir::new().expect("test: create temp dir");
    let db = velesdb_core::Database::open(tmp.path().to_str().expect("test: path"))
        .expect("test: open db");

    assert!(
        require_collection(&db, "absent").is_err(),
        "require_collection must still fail on a missing collection"
    );
}

/// "Not found" would have the front end create it again.
#[cfg(feature = "persistence")]
#[test]
fn test_every_lookup_says_that_another_process_has_the_collection() {
    let tmp = tempfile::TempDir::new().expect("test: create temp dir");
    let open = || velesdb_core::Database::open(tmp.path()).expect("test: open db");
    let created = open().create_collection("docs", 2, velesdb_core::DistanceMetric::Cosine);
    created.expect("test: create");
    let lock = std::fs::File::create(tmp.path().join("docs").join("collection.lock"));
    let lock = lock.expect("test: lock file");
    lock.lock().expect("test: lock");
    let db = open();

    let refusals = [
        require_collection(&db, "docs").map(drop),
        require_graph_collection(&db, "docs").map(drop),
        collection_info_of(&db, "docs").map(drop),
    ];

    for refusal in refusals {
        let error = refusal.expect_err("test: held");
        assert_eq!(crate::error::CommandError::from(error).code, "VELES-041");
    }
}

#[cfg(not(feature = "persistence"))]
#[test]
fn reject_unsupported_quality_refuses_a_value_and_allows_none() {
    // #2095/A5: under a persistence-less build a provided `quality` must be
    // refused loudly, never dropped; absent is the only acceptable shape.
    assert!(crate::helpers::reject_unsupported_quality(Some(&"fast".to_string())).is_err());
    assert!(crate::helpers::reject_unsupported_quality(None).is_ok());
}
