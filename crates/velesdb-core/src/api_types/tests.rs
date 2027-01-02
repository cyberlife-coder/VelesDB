//! Tests for the `api_types` module: serialization, defaults, edge cases, and utilities.

use serde_json::json;

use super::*;

// ============================================================================
// A. Serialization round-trip / deserialization tests (~15)
// ============================================================================

#[test]
fn deserialize_create_collection_request_full() {
    let input = json!({
        "name": "documents",
        "dimension": 768,
        "metric": "euclidean",
        "storage_mode": "sq8",
        "collection_type": "vector",
        "hnsw_m": 32,
        "hnsw_ef_construction": 400
    });
    let req: CreateCollectionRequest = serde_json::from_value(input).unwrap();
    assert_eq!(req.name, "documents");
    assert_eq!(req.dimension, Some(768));
    assert_eq!(req.metric, "euclidean");
    assert_eq!(req.storage_mode, "sq8");
    assert_eq!(req.collection_type, "vector");
    assert_eq!(req.hnsw_m, Some(32));
    assert_eq!(req.hnsw_ef_construction, Some(400));
}

#[test]
fn deserialize_create_collection_request_defaults() {
    let input = json!({ "name": "minimal" });
    let req: CreateCollectionRequest = serde_json::from_value(input).unwrap();
    assert_eq!(req.name, "minimal");
    assert_eq!(req.dimension, None);
    assert_eq!(req.metric, "cosine");
    assert_eq!(req.storage_mode, "full");
    assert_eq!(req.collection_type, "vector");
    assert_eq!(req.hnsw_m, None);
    assert_eq!(req.hnsw_ef_construction, None);
}

#[test]
fn deserialize_search_request_full() {
    let input = json!({
        "vector": [0.1, 0.2, 0.3],
        "top_k": 20,
        "mode": "accurate",
        "ef_search": 256,
        "timeout_ms": 5000,
        "filter": {"category": "tech"},
        "sparse_index": "title_sparse"
    });
    let req: SearchRequest = serde_json::from_value(input).unwrap();
    assert_eq!(req.vector, vec![0.1, 0.2, 0.3]);
    assert_eq!(req.top_k, 20);
    assert_eq!(req.mode.as_deref(), Some("accurate"));
    assert_eq!(req.ef_search, Some(256));
    assert_eq!(req.timeout_ms, Some(5000));
    assert!(req.filter.is_some());
    assert_eq!(req.sparse_index.as_deref(), Some("title_sparse"));
}

#[test]
fn deserialize_search_request_defaults() {
    let input = json!({});
    let req: SearchRequest = serde_json::from_value(input).unwrap();
    assert!(req.vector.is_empty());
    assert_eq!(req.top_k, 10);
    assert_eq!(req.mode, None);
    assert_eq!(req.ef_search, None);
    assert_eq!(req.timeout_ms, None);
    assert_eq!(req.filter, None);
    assert!(req.sparse_vector.is_none());
    assert!(req.sparse_vectors.is_none());
    assert_eq!(req.sparse_index, None);
    assert!(req.fusion.is_none());
}

#[test]
fn deserialize_batch_search_request() {
    let input = json!({
        "searches": [
            {"vector": [1.0, 2.0], "top_k": 5},
            {"vector": [3.0, 4.0]}
        ]
    });
    let req: BatchSearchRequest = serde_json::from_value(input).unwrap();
    assert_eq!(req.searches.len(), 2);
    assert_eq!(req.searches[0].top_k, 5);
    assert_eq!(req.searches[1].top_k, 10); // default
}

#[test]
fn deserialize_text_search_request() {
    let input = json!({
        "query": "rust programming",
        "top_k": 15,
        "filter": {"lang": "en"}
    });
    let req: TextSearchRequest = serde_json::from_value(input).unwrap();
    assert_eq!(req.query, "rust programming");
    assert_eq!(req.top_k, 15);
    assert!(req.filter.is_some());
}

#[test]
fn deserialize_hybrid_search_request() {
    let input = json!({
        "vector": [0.5, 0.6],
        "query": "vector database",
        "top_k": 25,
        "vector_weight": 0.7
    });
    let req: HybridSearchRequest = serde_json::from_value(input).unwrap();
    assert_eq!(req.vector, vec![0.5, 0.6]);
    assert_eq!(req.query, "vector database");
    assert_eq!(req.top_k, 25);
    assert!((req.vector_weight - 0.7).abs() < f32::EPSILON);
}

#[test]
fn deserialize_hybrid_search_request_defaults() {
    let input = json!({
        "vector": [1.0],
        "query": "test"
    });
    let req: HybridSearchRequest = serde_json::from_value(input).unwrap();
    assert_eq!(req.top_k, 10);
    assert!((req.vector_weight - 0.5).abs() < f32::EPSILON);
    assert_eq!(req.filter, None);
}

#[test]
fn deserialize_multi_query_search_request() {
    let input = json!({
        "vectors": [[1.0, 2.0], [3.0, 4.0]],
        "top_k": 5,
        "strategy": "weighted",
        "rrf_k": 30,
        "avg_weight": 0.4,
        "max_weight": 0.4,
        "hit_weight": 0.2,
        "filter": null
    });
    let req: MultiQuerySearchRequest = serde_json::from_value(input).unwrap();
    assert_eq!(req.vectors.len(), 2);
    assert_eq!(req.top_k, 5);
    assert_eq!(req.strategy, "weighted");
    assert_eq!(req.rrf_k, 30);
    assert!((req.avg_weight - 0.4).abs() < f32::EPSILON);
    assert!((req.max_weight - 0.4).abs() < f32::EPSILON);
    assert!((req.hit_weight - 0.2).abs() < f32::EPSILON);
}

#[test]
fn deserialize_multi_query_search_request_defaults() {
    let input = json!({ "vectors": [[1.0]] });
    let req: MultiQuerySearchRequest = serde_json::from_value(input).unwrap();
    assert_eq!(req.top_k, 10);
    assert_eq!(req.strategy, "rrf");
    assert_eq!(req.rrf_k, 60);
    // Canonical #1545 defaults — this surface shipped the pre-#1545 fork
    // (0.5/0.3/0.2) until the serde defaults were re-derived from
    // crate::fusion's constants.
    assert!((req.avg_weight - 0.6).abs() < f32::EPSILON);
    assert!((req.max_weight - 0.3).abs() < f32::EPSILON);
    assert!((req.hit_weight - 0.1).abs() < f32::EPSILON);
}

#[test]
fn deserialize_upsert_points_request() {
    let input = json!({
        "points": [{
            "id": 42,
            "vector": [0.1, 0.2],
            "payload": {"title": "hello"}
        }]
    });
    let req: UpsertPointsRequest = serde_json::from_value(input).unwrap();
    assert_eq!(req.points.len(), 1);
    assert_eq!(req.points[0].id, 42);
    assert_eq!(req.points[0].vector, vec![0.1, 0.2]);
    assert!(req.points[0].payload.is_some());
}

#[test]
fn deserialize_create_index_request() {
    let input = json!({
        "label": "Person",
        "property": "email",
        "index_type": "range"
    });
    let req: CreateIndexRequest = serde_json::from_value(input).unwrap();
    assert_eq!(req.label, "Person");
    assert_eq!(req.property, "email");
    assert_eq!(req.index_type, "range");
}

#[test]
fn deserialize_create_index_request_default_type() {
    let input = json!({ "label": "Doc", "property": "tag" });
    let req: CreateIndexRequest = serde_json::from_value(input).unwrap();
    assert_eq!(req.index_type, "hash");
}

#[test]
fn round_trip_collection_config_response() {
    let resp = CollectionConfigResponse {
        name: "docs".to_string(),
        dimension: 128,
        metric: "cosine".to_string(),
        storage_mode: "full".to_string(),
        point_count: 1000,
        metadata_only: false,
        graph_schema: Some(json!({"labels": ["Person"]})),
        embedding_dimension: Some(128),
        schema_version: 1,
        pq_rescore_oversampling: Some(4),
        hnsw_params: None,
        deferred_indexing: None,
        async_index_builder: None,
    };
    let serialized = serde_json::to_value(&resp).unwrap();
    let deserialized: CollectionConfigResponse = serde_json::from_value(serialized).unwrap();
    assert_eq!(deserialized.name, "docs");
    assert_eq!(deserialized.dimension, 128);
    assert_eq!(deserialized.metric, "cosine");
    assert_eq!(deserialized.storage_mode, "full");
    assert_eq!(deserialized.point_count, 1000);
    assert_eq!(deserialized.schema_version, 1);
    assert_eq!(deserialized.pq_rescore_oversampling, Some(4));
    assert!(!deserialized.metadata_only);
    assert!(deserialized.graph_schema.is_some());
    assert_eq!(deserialized.embedding_dimension, Some(128));
}

#[test]
fn round_trip_search_ids_response() {
    let resp = SearchIdsResponse {
        results: vec![
            IdScoreResult { id: 1, score: 0.95 },
            IdScoreResult { id: 2, score: 0.80 },
        ],
    };
    let serialized = serde_json::to_value(&resp).unwrap();
    let deserialized: SearchIdsResponse = serde_json::from_value(serialized).unwrap();
    assert_eq!(deserialized.results.len(), 2);
    assert_eq!(deserialized.results[0].id, 1);
    assert!((deserialized.results[0].score - 0.95).abs() < f32::EPSILON);
}

#[test]
fn round_trip_query_type_enum() {
    // All variants serialize to lowercase strings.
    let cases = [
        (QueryType::Search, "\"search\""),
        (QueryType::Aggregation, "\"aggregation\""),
        (QueryType::Rows, "\"rows\""),
        (QueryType::Graph, "\"graph\""),
        (QueryType::Ddl, "\"ddl\""),
        (QueryType::Dml, "\"dml\""),
    ];
    for (variant, expected_json) in &cases {
        let serialized = serde_json::to_string(variant).unwrap();
        assert_eq!(&serialized, expected_json);
        let deserialized: QueryType = serde_json::from_str(&serialized).unwrap();
        assert_eq!(&deserialized, variant);
    }
}

// ============================================================================
// B. Default value function tests (~8)
// ============================================================================

#[test]
fn test_default_metric() {
    assert_eq!(default_metric(), "cosine");
}

#[test]
fn test_default_storage_mode() {
    assert_eq!(default_storage_mode(), "full");
}

#[test]
fn test_default_top_k() {
    assert_eq!(default_top_k(), 10);
}

#[test]
fn test_default_vector_weight() {
    assert!((default_vector_weight() - 0.5).abs() < f32::EPSILON);
}

#[test]
fn test_default_collection_type() {
    assert_eq!(default_collection_type(), "vector");
}

#[test]
fn test_default_fusion_strategy() {
    assert_eq!(default_fusion_strategy(), "rrf");
}

#[test]
fn test_default_rrf_k() {
    assert_eq!(default_rrf_k(), 60);
}

// ============================================================================
// C. Edge case tests (~10)
// ============================================================================

#[test]
fn search_request_empty_vector() {
    let input = json!({ "vector": [] });
    let req: SearchRequest = serde_json::from_value(input).unwrap();
    assert!(req.vector.is_empty());
    assert_eq!(req.top_k, 10);
}

#[test]
fn upsert_request_null_payload() {
    let input = json!({
        "points": [{
            "id": 1,
            "vector": [0.5],
            "payload": null
        }]
    });
    let req: UpsertPointsRequest = serde_json::from_value(input).unwrap();
    assert_eq!(req.points[0].payload, None);
}

#[test]
fn missing_optional_fields_deserialize_to_none() {
    let input = json!({
        "points": [{
            "id": 99,
            "vector": [1.0, 2.0]
        }]
    });
    let req: UpsertPointsRequest = serde_json::from_value(input).unwrap();
    assert_eq!(req.points[0].payload, None);
    assert!(req.points[0].sparse_vector.is_none());
    assert!(req.points[0].sparse_vectors.is_none());
}

#[test]
fn serialize_search_response_empty_results() {
    let resp = SearchResponse { results: vec![] };
    let json = serde_json::to_value(&resp).unwrap();
    assert_eq!(json["results"], json!([]));
}

#[test]
fn create_collection_zero_dimension() {
    let input = json!({
        "name": "zero_dim",
        "dimension": 0
    });
    let req: CreateCollectionRequest = serde_json::from_value(input).unwrap();
    assert_eq!(req.dimension, Some(0));
}

#[test]
fn search_request_large_top_k() {
    let input = json!({
        "vector": [1.0],
        "top_k": 1_000_000
    });
    let req: SearchRequest = serde_json::from_value(input).unwrap();
    assert_eq!(req.top_k, 1_000_000);
}

#[test]
fn create_collection_special_characters_in_name() {
    let input = json!({
        "name": "my-collection_v2.1 (test)",
        "dimension": 3
    });
    let req: CreateCollectionRequest = serde_json::from_value(input).unwrap();
    assert_eq!(req.name, "my-collection_v2.1 (test)");
}

#[test]
fn sparse_vector_parallel_format() {
    let input = json!({
        "indices": [42, 1337],
        "values": [0.5, 1.2]
    });
    let sparse: SparseVectorInput = serde_json::from_value(input).unwrap();
    match sparse {
        SparseVectorInput::Parallel { indices, values } => {
            assert_eq!(indices, vec![42, 1337]);
            assert_eq!(values, vec![0.5, 1.2]);
        }
        SparseVectorInput::Dict(_) => panic!("Expected Parallel variant"),
    }
}

#[test]
fn sparse_vector_dict_format() {
    let input = json!({
        "42": 0.5,
        "1337": 1.2
    });
    let sparse: SparseVectorInput = serde_json::from_value(input).unwrap();
    match sparse {
        SparseVectorInput::Dict(map) => {
            assert_eq!(map.len(), 2);
            assert!((map["42"] - 0.5).abs() < f32::EPSILON);
            assert!((map["1337"] - 1.2).abs() < f32::EPSILON);
        }
        SparseVectorInput::Parallel { .. } => panic!("Expected Dict variant"),
    }
}

#[test]
fn empty_batch_search_request() {
    let input = json!({ "searches": [] });
    let req: BatchSearchRequest = serde_json::from_value(input).unwrap();
    assert!(req.searches.is_empty());
}

#[test]
fn filter_with_nested_conditions() {
    let input = json!({
        "vector": [1.0],
        "filter": {
            "$and": [
                {"category": {"$eq": "tech"}},
                {"$or": [
                    {"year": {"$gte": 2020}},
                    {"featured": true}
                ]}
            ]
        }
    });
    let req: SearchRequest = serde_json::from_value(input).unwrap();
    let filter = req.filter.unwrap();
    assert!(filter["$and"].is_array());
    assert_eq!(filter["$and"].as_array().unwrap().len(), 2);
}

// ============================================================================
// D. Utility function / constant tests (~3+)
// ============================================================================

#[test]
fn test_default_index_type() {
    assert_eq!(default_index_type(), "hash");
}

#[test]
fn test_velesql_contract_version() {
    assert_eq!(VELESQL_CONTRACT_VERSION, "3.0.0");
}

#[test]
fn test_default_fusion_weights() {
    // Values pinned to the #1545 canon; the derivation itself is pinned by
    // weighted_fusion_defaults_are_the_canonical_constants below.
    assert!((default_avg_weight() - 0.6).abs() < f32::EPSILON);
    assert!((default_max_weight() - 0.3).abs() < f32::EPSILON);
    assert!((default_hit_weight() - 0.1).abs() < f32::EPSILON);
}

// ============================================================================
// E. mode_to_search_quality advanced modes (Custom, Adaptive)
// ============================================================================

#[test]
fn test_mode_to_search_quality_named_modes() {
    use super::mode_to_search_quality;
    assert!(matches!(
        mode_to_search_quality("fast"),
        Some(crate::SearchQuality::Fast)
    ));
    assert!(matches!(
        mode_to_search_quality("balanced"),
        Some(crate::SearchQuality::Balanced)
    ));
    assert!(matches!(
        mode_to_search_quality("accurate"),
        Some(crate::SearchQuality::Accurate)
    ));
    assert!(matches!(
        mode_to_search_quality("perfect"),
        Some(crate::SearchQuality::Perfect)
    ));
    assert!(matches!(
        mode_to_search_quality("autotune"),
        Some(crate::SearchQuality::AutoTune)
    ));
    assert!(matches!(
        mode_to_search_quality("auto"),
        Some(crate::SearchQuality::AutoTune)
    ));
}

#[test]
fn test_mode_to_search_quality_custom() {
    use super::mode_to_search_quality;
    let q = mode_to_search_quality("custom:256");
    assert!(matches!(q, Some(crate::SearchQuality::Custom(256))));
}

#[test]
fn test_mode_to_search_quality_adaptive() {
    use super::mode_to_search_quality;
    let q = mode_to_search_quality("adaptive:32:512");
    assert!(matches!(
        q,
        Some(crate::SearchQuality::Adaptive {
            min_ef: 32,
            max_ef: 512
        })
    ));
}

#[test]
fn test_mode_to_search_quality_invalid_custom() {
    use super::mode_to_search_quality;
    assert!(mode_to_search_quality("custom:abc").is_none());
    assert!(mode_to_search_quality("custom:").is_none());
}

#[test]
fn test_mode_to_search_quality_invalid_adaptive() {
    use super::mode_to_search_quality;
    assert!(mode_to_search_quality("adaptive:32").is_none());
    assert!(mode_to_search_quality("adaptive:a:b").is_none());
    // Inverted range (min > max) is rejected
    assert!(mode_to_search_quality("adaptive:512:32").is_none());
}

// `custom:<ef>` and `adaptive:<min_ef>:<max_ef>` reach the same ef_search
// bound the dedicated `ef_search` `WITH` option enforces (#2275): an ef
// outside `[MIN_EF_SEARCH, MAX_EF_SEARCH]` must not silently pass through
// this alternate spelling of the option.
#[test]
fn test_mode_to_search_quality_custom_out_of_range_is_rejected() {
    use super::mode_to_search_quality;
    assert!(mode_to_search_quality("custom:0").is_none());
    assert!(mode_to_search_quality(&format!("custom:{}", MAX_EF_SEARCH + 1)).is_none());
    assert!(mode_to_search_quality("custom:18446744073709551615").is_none());
}

#[test]
fn test_mode_to_search_quality_custom_in_range_boundaries() {
    use super::mode_to_search_quality;
    assert!(matches!(
        mode_to_search_quality(&format!("custom:{MIN_EF_SEARCH}")),
        Some(crate::SearchQuality::Custom(ef)) if ef == MIN_EF_SEARCH
    ));
    assert!(matches!(
        mode_to_search_quality(&format!("custom:{MAX_EF_SEARCH}")),
        Some(crate::SearchQuality::Custom(ef)) if ef == MAX_EF_SEARCH
    ));
}

#[test]
fn test_mode_to_search_quality_adaptive_out_of_range_is_rejected() {
    use super::mode_to_search_quality;
    // min_ef below the accepted range.
    assert!(mode_to_search_quality(&format!("adaptive:0:{MAX_EF_SEARCH}")).is_none());
    // max_ef above the accepted range, even though min_ef <= max_ef holds.
    assert!(
        mode_to_search_quality(&format!("adaptive:{MIN_EF_SEARCH}:{}", MAX_EF_SEARCH + 1))
            .is_none()
    );
    // The unbounded shape #2275 was filed for.
    assert!(mode_to_search_quality("adaptive:32:18446744073709551615").is_none());
}

#[test]
fn test_mode_to_search_quality_unknown() {
    use super::mode_to_search_quality;
    assert!(mode_to_search_quality("nonexistent").is_none());
    assert!(mode_to_search_quality("").is_none());
}

// ============================================================================
// E2. parse_search_mode: same parsing, but an unparseable mode is an Err (#2267)
// ============================================================================

#[test]
fn test_parse_search_mode_accepts_every_documented_form() {
    use super::parse_search_mode;
    use crate::SearchQuality;
    assert!(matches!(parse_search_mode("fast"), Ok(SearchQuality::Fast)));
    assert!(matches!(
        parse_search_mode("balanced"),
        Ok(SearchQuality::Balanced)
    ));
    assert!(matches!(
        parse_search_mode("BALANCED"),
        Ok(SearchQuality::Balanced)
    ));
    assert!(matches!(
        parse_search_mode("accurate"),
        Ok(SearchQuality::Accurate)
    ));
    assert!(matches!(
        parse_search_mode("perfect"),
        Ok(SearchQuality::Perfect)
    ));
    assert!(matches!(
        parse_search_mode("autotune"),
        Ok(SearchQuality::AutoTune)
    ));
    assert!(matches!(
        parse_search_mode("auto_tune"),
        Ok(SearchQuality::AutoTune)
    ));
    assert!(matches!(
        parse_search_mode("auto"),
        Ok(SearchQuality::AutoTune)
    ));
    assert!(matches!(
        parse_search_mode("custom:256"),
        Ok(SearchQuality::Custom(256))
    ));
    assert!(matches!(
        parse_search_mode("adaptive:32:512"),
        Ok(SearchQuality::Adaptive {
            min_ef: 32,
            max_ef: 512
        })
    ));
    assert!(matches!(
        parse_search_mode("adaptive:64:64"),
        Ok(SearchQuality::Adaptive {
            min_ef: 64,
            max_ef: 64
        })
    ));
}

#[test]
fn test_parse_search_mode_rejects_unknown_mode() {
    use super::parse_search_mode;
    let err = parse_search_mode("acurate").expect_err("typo should be rejected");
    assert!(err.contains("acurate"));
    assert!(err.contains("balanced"), "error should name valid values");
}

#[test]
fn test_parse_search_mode_rejects_bare_adaptive() {
    use super::parse_search_mode;
    // `adaptive` without its `<min_ef>:<max_ef>` bounds is unparseable, same
    // as any other unknown mode — it does not fall back to a default range.
    assert!(parse_search_mode("adaptive").is_err());
}

/// A well-formed `custom:`/`adaptive:` mode whose ef falls outside the
/// `ef_search` range is not an unknown mode: the error names the value, as
/// `ef_search`'s own does, instead of listing `custom:<ef>` among the valid
/// forms the caller just used (#2275).
#[test]
fn test_parse_search_mode_names_the_out_of_range_ef() {
    use super::{ef_search_out_of_range, parse_search_mode};
    let too_big = (MAX_EF_SEARCH + 1).to_string();
    // One more than `u64::MAX`: still an integer, so still out of range
    // rather than malformed, as #2304 reads such an `ef_search` literal.
    let past_u64 = "18446744073709551616".to_string();
    for (mode, shown) in [
        (format!("custom:{too_big}"), too_big.clone()),
        (format!("CUSTOM:{past_u64}"), past_u64),
        (format!("adaptive:0:{MAX_EF_SEARCH}"), "0".to_string()),
        (
            format!("adaptive:{MIN_EF_SEARCH}:{too_big}"),
            too_big.clone(),
        ),
        // Negative: an integer, so out of range, as `ef_search = -5` is.
        ("custom:-5".to_string(), "-5".to_string()),
        // Out of order too, but no order makes 4097 a valid bound.
        (format!("adaptive:{too_big}:32"), too_big),
    ] {
        let err = parse_search_mode(&mode).expect_err(&mode);
        let expected = format!("Search mode '{mode}': {}", ef_search_out_of_range(shown));
        assert_eq!(err, expected);
    }
}

/// A malformed `adaptive:` mode stays an unknown one whatever its other
/// bound holds, and so does an out-of-order one whose bounds are both in
/// range (#2275).
#[test]
fn test_parse_search_mode_malformed_adaptive_stays_unknown() {
    use super::parse_search_mode;
    for mode in [
        "adaptive:0:x",
        "adaptive:x:0",
        "adaptive:0",
        "adaptive:4096:16",
    ] {
        let err = parse_search_mode(mode).expect_err(mode);
        assert!(err.starts_with("Unknown search mode"), "{mode}: {err}");
    }
}

// ============================================================================
// F. validate_ef_search / parse_with_ef_search (#2274)
// ============================================================================

#[test]
fn test_validate_ef_search_accepts_the_documented_range() {
    use super::validate_ef_search;
    assert!(validate_ef_search(16).is_ok());
    assert!(validate_ef_search(4096).is_ok());
    assert!(validate_ef_search(160).is_ok());
}

#[test]
fn test_validate_ef_search_rejects_outside_the_range() {
    use super::validate_ef_search;
    let err = validate_ef_search(0).expect_err("below range");
    assert!(err.contains('0'));
    let err = validate_ef_search(4097).expect_err("above range");
    assert!(err.contains("4097"));
}

#[test]
fn test_parse_with_ef_search_accepts_the_documented_range() {
    use super::parse_with_ef_search;
    assert_eq!(parse_with_ef_search(16), Ok(16));
    assert_eq!(parse_with_ef_search(4096), Ok(4096));
}

/// The VelesQL grammar accepts a leading `-` on any integer literal, so
/// `ef_search = -1` must be rejected here rather than cast to
/// `usize::MAX` — an uncapped graph traversal (#2274).
#[test]
fn test_parse_with_ef_search_rejects_negative() {
    use super::parse_with_ef_search;
    let err = parse_with_ef_search(-1).expect_err("negative ef_search should be rejected");
    assert!(err.contains("-1"));
}

#[test]
fn test_parse_with_ef_search_rejects_outside_the_range() {
    use super::parse_with_ef_search;
    assert!(parse_with_ef_search(0).is_err());
    assert!(parse_with_ef_search(4097).is_err());
    assert!(parse_with_ef_search(i64::MAX).is_err());
}

// ============================================================================
// Additional edge-case tests for response serialization
// ============================================================================

#[test]
fn serialize_error_response() {
    let resp = ErrorResponse {
        error: "collection not found".to_string(),
        code: None,
    };
    let json = serde_json::to_value(&resp).unwrap();
    assert_eq!(json["error"], "collection not found");
    // code: None is skipped by serde
    assert!(!json.as_object().unwrap().contains_key("code"));
}

#[test]
fn serialize_error_response_with_code() {
    let resp = ErrorResponse {
        error: "Dimension mismatch".to_string(),
        code: Some("VELES-004".to_string()),
    };
    let json = serde_json::to_value(&resp).unwrap();
    assert_eq!(json["error"], "Dimension mismatch");
    assert_eq!(json["code"], "VELES-004");
}

#[test]
fn serialize_collection_config_skips_none_graph_schema() {
    let resp = CollectionConfigResponse {
        name: "simple".to_string(),
        dimension: 64,
        metric: "cosine".to_string(),
        storage_mode: "full".to_string(),
        point_count: 0,
        metadata_only: true,
        graph_schema: None,
        embedding_dimension: None,
        schema_version: 1,
        pq_rescore_oversampling: None,
        hnsw_params: None,
        deferred_indexing: None,
        async_index_builder: None,
    };
    let json = serde_json::to_value(&resp).unwrap();
    // `skip_serializing_if = "Option::is_none"` omits the key entirely
    let obj = json.as_object().unwrap();
    assert!(!obj.contains_key("graph_schema"));
    assert!(!obj.contains_key("embedding_dimension"));
    assert!(!obj.contains_key("pq_rescore_oversampling"));
    assert!(!obj.contains_key("hnsw_params"));
    assert!(!obj.contains_key("deferred_indexing"));
    assert!(!obj.contains_key("async_index_builder"));
    // `schema_version` is not an Option — always serialised.
    assert_eq!(obj["schema_version"], 1);
}

#[test]
fn serialize_unified_query_response_skips_empty_warnings() {
    let resp = UnifiedQueryResponse {
        query_type: QueryType::Search,
        count: 0,
        timing_ms: 1.5,
        results: json!([]),
        warnings: vec![],
    };
    let json = serde_json::to_value(&resp).unwrap();
    // `skip_serializing_if = "Vec::is_empty"` omits warnings key
    assert!(!json.as_object().unwrap().contains_key("warnings"));
    // `type` field should be the serde-renamed key
    assert_eq!(json["type"], "search");
}

#[test]
fn deserialize_query_request_with_params() {
    let input = json!({
        "query": "SELECT * FROM docs WHERE vector NEAR $v LIMIT 10",
        "params": {"v": [0.1, 0.2, 0.3]},
        "collection": "docs"
    });
    let req: QueryRequest = serde_json::from_value(input).unwrap();
    assert!(req.query.contains("NEAR"));
    assert!(req.params.contains_key("v"));
    assert_eq!(req.collection.as_deref(), Some("docs"));
}

#[test]
fn deserialize_guardrails_config_request_partial() {
    let input = json!({
        "max_depth": 5,
        "timeout_ms": 10000
    });
    let req: GuardRailsConfigRequest = serde_json::from_value(input).unwrap();
    assert_eq!(req.max_depth, Some(5));
    assert_eq!(req.timeout_ms, Some(10000));
    assert_eq!(req.max_cardinality, None);
    assert_eq!(req.rate_limit_qps, None);
    assert_eq!(req.circuit_failure_threshold, None);
    assert_eq!(req.circuit_recovery_seconds, None);
}

/// `memory_limit_bytes` was accepted up to 8.2.0, and never applied.
#[test]
fn a_guard_rail_that_does_not_exist_is_refused() {
    for unknown in ["memory_limit_bytes", "max_dept"] {
        let refused = serde_json::from_value::<GuardRailsConfigRequest>(json!({unknown: 5}));
        let refused = refused
            .expect_err("test: an unknown guard-rail")
            .to_string();
        assert!(refused.contains(unknown), "{refused}");
    }
}

#[test]
fn deserialize_stream_insert_request() {
    let input = json!({
        "id": 7,
        "vector": [0.1, 0.2, 0.3],
        "payload": {"source": "api"}
    });
    let req: PointRequest = serde_json::from_value(input).unwrap();
    assert_eq!(req.id, 7);
    assert_eq!(req.vector, vec![0.1, 0.2, 0.3]);
    assert!(req.payload.is_some());
}

#[test]
fn deserialize_fusion_request() {
    let input = json!({
        "strategy": "rsf",
        "dense_w": 0.7,
        "sparse_w": 0.3
    });
    let req: FusionRequest = serde_json::from_value(input).unwrap();
    assert_eq!(req.strategy, "rsf");
    assert_eq!(req.k, None);
    assert!((req.dense_w.unwrap() - 0.7).abs() < f32::EPSILON);
    assert!((req.sparse_w.unwrap() - 0.3).abs() < f32::EPSILON);
}

// ============================================================================
// F. u64 ID serialization as JSON string [WP-0D]
// ============================================================================

/// IDs above `Number.MAX_SAFE_INTEGER` (2^53 - 1) must serialize as strings.
#[test]
fn id_serialization_above_max_safe_integer() {
    let above_safe = (1_u64 << 53) + 1; // 9_007_199_254_740_993
    let result = SearchResultResponse {
        id: above_safe,
        score: 0.99,
        payload: None,
    };
    let json = serde_json::to_value(&result).unwrap();
    assert_eq!(json["id"], json!("9007199254740993"));
}

/// Small IDs also serialize as strings for consistency.
#[test]
fn id_serialization_small_id() {
    let result = SearchResultResponse {
        id: 42,
        score: 0.5,
        payload: None,
    };
    let json = serde_json::to_value(&result).unwrap();
    assert_eq!(json["id"], json!("42"));
}

/// Zero ID serializes correctly.
#[test]
fn id_serialization_zero() {
    let result = SearchResultResponse {
        id: 0,
        score: 0.0,
        payload: None,
    };
    let json = serde_json::to_value(&result).unwrap();
    assert_eq!(json["id"], json!("0"));
}

/// `u64::MAX` serializes as a string.
#[test]
fn id_serialization_u64_max() {
    let result = SearchResultResponse {
        id: u64::MAX,
        score: 1.0,
        payload: None,
    };
    let json = serde_json::to_value(&result).unwrap();
    assert_eq!(json["id"], json!("18446744073709551615"));
}

/// Deserialization from a JSON string: `"9007199254740993"` -> u64.
#[test]
fn id_deserialization_from_string() {
    let input = json!({ "id": "9007199254740993", "score": 0.9 });
    let result: IdScoreResult = serde_json::from_value(input).unwrap();
    assert_eq!(result.id, 9_007_199_254_740_993);
}

/// Deserialization from a JSON number (backward compat): `12345` -> u64.
#[test]
fn id_deserialization_from_number() {
    let input = json!({ "id": 12345, "score": 0.8 });
    let result: IdScoreResult = serde_json::from_value(input).unwrap();
    assert_eq!(result.id, 12345);
}

/// Round-trip: serialize then deserialize preserves the exact u64 value.
#[test]
fn id_serialization_round_trip() {
    let above_safe = (1_u64 << 53) + 1;
    let original = IdScoreResult {
        id: above_safe,
        score: 0.75,
    };
    let serialized = serde_json::to_value(&original).unwrap();
    assert_eq!(serialized["id"], json!("9007199254740993"));
    let deserialized: IdScoreResult = serde_json::from_value(serialized).unwrap();
    assert_eq!(deserialized.id, above_safe);
}

/// Request types accept string IDs (forward-compat for JS clients).
#[test]
fn id_deserialization_point_request_from_string() {
    let input = json!({
        "id": "9007199254740993",
        "vector": [0.1, 0.2],
        "payload": null
    });
    let req: PointRequest = serde_json::from_value(input).unwrap();
    assert_eq!(req.id, 9_007_199_254_740_993);
}

/// Request types still accept numeric IDs (backward compat).
#[test]
fn id_deserialization_point_request_from_number() {
    let input = json!({
        "id": 42,
        "vector": [0.1, 0.2]
    });
    let req: PointRequest = serde_json::from_value(input).unwrap();
    assert_eq!(req.id, 42);
}

/// `PointRequest` accepts string IDs.
#[test]
fn id_deserialization_stream_insert_from_string() {
    let input = json!({
        "id": "18446744073709551615",
        "vector": [1.0, 2.0, 3.0]
    });
    let req: PointRequest = serde_json::from_value(input).unwrap();
    assert_eq!(req.id, u64::MAX);
}

/// Invalid string ID is rejected.
#[test]
fn id_deserialization_invalid_string_rejected() {
    let input = json!({ "id": "not_a_number", "score": 0.5 });
    let result = serde_json::from_value::<IdScoreResult>(input);
    assert!(result.is_err());
}

/// Negative number ID is rejected.
#[test]
fn id_deserialization_negative_rejected() {
    let input = json!({ "id": -1, "score": 0.5 });
    let result = serde_json::from_value::<IdScoreResult>(input);
    assert!(result.is_err());
}

/// BUG-3 regression: `ScrollPoint::id` must serialize as a string, consistent
/// with all other response types (`SearchResultResponse`, `IdScoreResult`).
#[test]
fn scroll_point_id_serialized_as_string() {
    let above_safe = (1_u64 << 53) + 1;
    let point = ScrollPoint {
        id: above_safe,
        vector: vec![0.1, 0.2],
        payload: None,
        sparse_vectors: None,
    };
    let json = serde_json::to_value(&point).unwrap();
    assert_eq!(
        json["id"],
        json!("9007199254740993"),
        "ScrollPoint::id must serialize as a JSON string"
    );
}

/// `ScrollPoint` small ID also serializes as a string.
#[test]
fn scroll_point_small_id_serialized_as_string() {
    let point = ScrollPoint {
        id: 42,
        vector: vec![1.0],
        payload: Some(json!({"key": "value"})),
        sparse_vectors: None,
    };
    let json = serde_json::to_value(&point).unwrap();
    assert_eq!(json["id"], json!("42"));
}

// ============================================================================
// G. ScrollResponse::next_cursor serialization as string [BUG PR #554]
// ============================================================================

/// `next_cursor` above 2^53 must serialize as a JSON string, not a number.
#[test]
fn scroll_response_next_cursor_serialized_as_string() {
    let above_safe = (1_u64 << 53) + 1; // 9_007_199_254_740_993
    let resp = ScrollResponse {
        points: vec![],
        next_cursor: Some(above_safe),
    };
    let json = serde_json::to_value(&resp).unwrap();
    assert_eq!(
        json["next_cursor"],
        json!("9007199254740993"),
        "next_cursor must serialize as a JSON string for JS precision safety"
    );
}

/// `next_cursor: None` serializes as JSON null.
#[test]
fn scroll_response_next_cursor_none_serialized_as_null() {
    let resp = ScrollResponse {
        points: vec![],
        next_cursor: None,
    };
    let json = serde_json::to_value(&resp).unwrap();
    assert!(json["next_cursor"].is_null());
}

/// Round-trip: `ScrollResponse` with cursor = 2^53 + 1 preserves exact value.
#[test]
fn scroll_response_cursor_round_trip_above_max_safe_integer() {
    let above_safe = (1_u64 << 53) + 1;
    let original = ScrollResponse {
        points: vec![ScrollPoint {
            id: 1,
            vector: vec![0.1],
            payload: None,
            sparse_vectors: None,
        }],
        next_cursor: Some(above_safe),
    };
    let serialized = serde_json::to_value(&original).unwrap();
    assert_eq!(serialized["next_cursor"], json!("9007199254740993"));

    let deserialized: ScrollResponse = serde_json::from_value(serialized).unwrap();
    assert_eq!(deserialized.next_cursor, Some(above_safe));
    assert_eq!(deserialized.points.len(), 1);
    assert_eq!(deserialized.points[0].id, 1);
}

/// `ScrollRequest::cursor` accepts a string ID from JS clients.
#[test]
fn scroll_request_cursor_accepts_string_id() {
    let input = json!({
        "cursor": "9007199254740993",
        "batch_size": 50
    });
    let req: ScrollRequest = serde_json::from_value(input).unwrap();
    assert_eq!(req.cursor, Some((1_u64 << 53) + 1));
    assert_eq!(req.batch_size, 50);
}

/// `ScrollRequest::cursor` accepts a numeric ID (backward compat).
#[test]
fn scroll_request_cursor_accepts_number_id() {
    let input = json!({
        "cursor": 42
    });
    let req: ScrollRequest = serde_json::from_value(input).unwrap();
    assert_eq!(req.cursor, Some(42));
}

/// A scroll body that names no page asks for none; one that names a page,
/// however large, asks for it, so core can refuse it.
#[test]
fn scroll_request_tells_an_omitted_page_from_a_written_one() {
    for (body, asked) in [
        (json!({}), None),
        (json!({ "batch_size": null }), None),
        (json!({ "batch_size": 0 }), Some(0)),
        (json!({ "batch_size": 50 }), Some(50)),
        (json!({ "batch_size": u32::MAX }), Some(4_294_967_294)),
    ] {
        let req: ScrollRequest = serde_json::from_value(body.clone()).unwrap();
        assert_eq!(req.page_size(), asked, "{body}");
    }
}

/// `ScrollRequest::cursor` accepts null / absent (start from beginning).
#[test]
fn scroll_request_cursor_accepts_null() {
    let input = json!({});
    let req: ScrollRequest = serde_json::from_value(input).unwrap();
    assert_eq!(req.cursor, None);
}

/// The REST weighted-fusion serde defaults must be the fusion module's
/// canonical constants (#1545) — this surface previously froze the
/// pre-#1545 literals 0.5/0.3/0.2, forking the default behavior of a
/// weightless `weighted` request from every other surface. Double pin:
/// the derivation AND the canonical values.
#[test]
fn weighted_fusion_defaults_are_the_canonical_constants() {
    assert!(
        (default_avg_weight() - crate::fusion::DEFAULT_WEIGHTED_AVG_WEIGHT).abs() < f32::EPSILON
    );
    assert!(
        (default_max_weight() - crate::fusion::DEFAULT_WEIGHTED_MAX_WEIGHT).abs() < f32::EPSILON
    );
    assert!(
        (default_hit_weight() - crate::fusion::DEFAULT_WEIGHTED_HIT_WEIGHT).abs() < f32::EPSILON
    );
    assert!((default_avg_weight() - 0.6).abs() < f32::EPSILON);
    assert!((default_max_weight() - 0.3).abs() < f32::EPSILON);
    assert!((default_hit_weight() - 0.1).abs() < f32::EPSILON);
}

#[test]
fn validate_search_quality_accepts_a_typed_quality_exactly_when_its_string_form_parses() {
    use super::{parse_search_mode, validate_search_quality};
    use crate::SearchQuality;
    let cases = [
        (SearchQuality::Custom(64), "custom:64"),
        (SearchQuality::Custom(0), "custom:0"),
        (
            SearchQuality::Adaptive {
                min_ef: 32,
                max_ef: 512,
            },
            "adaptive:32:512",
        ),
        (
            SearchQuality::Adaptive {
                min_ef: 64,
                max_ef: 64,
            },
            "adaptive:64:64",
        ),
        (
            SearchQuality::Adaptive {
                min_ef: 512,
                max_ef: 32,
            },
            "adaptive:512:32",
        ),
        (
            SearchQuality::Adaptive {
                min_ef: 32,
                max_ef: MAX_EF_SEARCH + 1,
            },
            &format!("adaptive:32:{}", MAX_EF_SEARCH + 1),
        ),
        (SearchQuality::Balanced, "balanced"),
    ];
    for (quality, mode) in cases {
        assert_eq!(
            validate_search_quality(&quality).is_ok(),
            parse_search_mode(mode).is_ok(),
            "{mode}"
        );
    }
}

#[test]
fn validate_search_quality_names_out_of_order_adaptive_bounds() {
    let err = super::validate_search_quality(&crate::SearchQuality::Adaptive {
        min_ef: 512,
        max_ef: 32,
    })
    .unwrap_err();
    assert!(err.contains("512") && err.contains("32"), "{err}");
}

// ============================================================================
// ExplainFeatures / ExplainCost ::from_plan — plan-single-sourced derivation
// (#2678: the server must read what executes, not re-derive from the AST)
// ============================================================================

#[cfg(test)]
fn plan_for(sql: &str) -> crate::velesql::QueryPlan {
    let query = crate::velesql::Parser::parse(sql).expect("test query parses");
    crate::velesql::QueryPlan::from_query(&query)
}

#[test]
fn explain_features_from_plan_plain_select_reports_only_the_limit() {
    let f = super::ExplainFeatures::from_plan(&plan_for("SELECT * FROM docs LIMIT 10"));
    assert!(!f.has_vector_search && !f.has_filter && !f.has_order_by);
    assert!(!f.has_group_by && !f.has_aggregation && !f.has_join && !f.has_fusion);
    assert_eq!(f.limit, Some(10));
    assert_eq!(f.offset, None);
}

#[test]
fn explain_features_from_plan_hides_the_implicit_default_limit() {
    // No explicit LIMIT: the plan carries the engine default as `is_default`,
    // which must stay invisible just as `select.limit == None` was.
    let f = super::ExplainFeatures::from_plan(&plan_for("SELECT * FROM docs"));
    assert_eq!(f.limit, None);
}

#[test]
fn explain_cost_and_features_from_plan_vector_search() {
    let plan = plan_for("SELECT * FROM docs WHERE vector NEAR $v LIMIT 10");
    let f = super::ExplainFeatures::from_plan(&plan);
    let c = super::ExplainCost::from_plan(&plan);
    assert!(f.has_vector_search);
    assert!(!f.has_filter);
    assert!(c.uses_index);
    assert_eq!(c.index_name.as_deref(), Some("HNSW"));
    assert!((c.selectivity - 0.01).abs() < f64::EPSILON);
    assert_eq!(c.complexity, "O(log n)");
}

#[test]
fn explain_features_from_plan_vector_plus_predicates_reports_filter() {
    // The parity fix: `NEAR $v AND <predicates>` executes a Filter step, so
    // `has_filter` is true — the old AST-side copy said false here.
    let plan = plan_for("SELECT * FROM docs WHERE vector NEAR $v AND category = 'a' LIMIT 5");
    let f = super::ExplainFeatures::from_plan(&plan);
    let c = super::ExplainCost::from_plan(&plan);
    assert!(f.has_vector_search && f.has_filter);
    assert_eq!(f.limit, Some(5));
    // The Filter node's own estimate surfaces, not a stand-in constant.
    assert!((c.selectivity - 0.5).abs() < f64::EPSILON);
    assert!(c.uses_index);
}

#[test]
fn explain_cost_from_plan_filtered_select_surfaces_filter_selectivity() {
    let plan = plan_for("SELECT * FROM docs WHERE category = 'a' ORDER BY x LIMIT 3 OFFSET 2");
    let f = super::ExplainFeatures::from_plan(&plan);
    let c = super::ExplainCost::from_plan(&plan);
    assert!(!f.has_vector_search && f.has_filter && f.has_order_by);
    assert_eq!(f.limit, Some(3));
    assert_eq!(f.offset, Some(2));
    assert!((c.selectivity - 0.5).abs() < f64::EPSILON);
    assert!(!c.uses_index);
    assert_eq!(c.index_name, None);
    assert_eq!(c.complexity, "O(n)");
}

#[test]
fn explain_cost_from_plan_names_the_index_the_plan_uses() {
    // A point-id lookup is invisible to a where-clause scan but the plan
    // knows it answers without a scan.
    let plan = plan_for("SELECT * FROM docs WHERE id = 42");
    let c = super::ExplainCost::from_plan(&plan);
    assert!(c.uses_index);
    assert_eq!(c.index_name.as_deref(), Some("PointIdLookup"));
}
