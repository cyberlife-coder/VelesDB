//! Tests for Tauri commands (TDD - written BEFORE implementation verification)

use crate::helpers::{metric_to_string, parse_metric, parse_storage_mode, storage_mode_to_string};
use crate::types::{
    default_metric, default_top_k, default_vector_weight, BatchSearchRequest, CollectionInfo,
    CreateCollectionRequest, DeletePointsRequest, EnableStreamingRequest, GetPointsRequest,
    HybridResult, HybridSearchRequest, PointOutput, QueryRequest, QueryResponse, SearchRequest,
    SearchResponse, SearchResult, TextSearchRequest,
};
use toml;

#[test]
fn test_parse_metric_cosine() {
    let result = parse_metric("cosine");
    assert!(matches!(
        result,
        Ok(velesdb_core::distance::DistanceMetric::Cosine)
    ));
}

#[test]
fn test_parse_metric_euclidean() {
    let result = parse_metric("euclidean");
    assert!(matches!(
        result,
        Ok(velesdb_core::distance::DistanceMetric::Euclidean)
    ));
}

#[test]
fn test_parse_metric_l2_alias() {
    let result = parse_metric("l2");
    assert_eq!(
        result.unwrap(),
        velesdb_core::distance::DistanceMetric::Euclidean
    );
}

#[test]
fn test_parse_metric_dot() {
    let result = parse_metric("dot");
    assert!(matches!(
        result,
        Ok(velesdb_core::distance::DistanceMetric::DotProduct)
    ));
}

#[test]
fn test_parse_metric_hamming() {
    let result = parse_metric("hamming");
    assert_eq!(
        result.unwrap(),
        velesdb_core::distance::DistanceMetric::Hamming
    );
}

#[test]
fn test_parse_metric_jaccard() {
    let result = parse_metric("jaccard");
    assert_eq!(
        result.unwrap(),
        velesdb_core::distance::DistanceMetric::Jaccard
    );
}

#[test]
fn test_parse_metric_invalid() {
    let result = parse_metric("unknown");
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert!(err.to_string().contains("Unknown metric"));
}

#[test]
fn test_parse_metric_case_insensitive() {
    use velesdb_core::distance::DistanceMetric;
    assert_eq!(parse_metric("COSINE").unwrap(), DistanceMetric::Cosine);
    assert_eq!(
        parse_metric("Euclidean").unwrap(),
        DistanceMetric::Euclidean
    );
    assert_eq!(parse_metric("DOT").unwrap(), DistanceMetric::DotProduct);
}

#[test]
fn test_metric_to_string() {
    use velesdb_core::distance::DistanceMetric;

    assert_eq!(metric_to_string(DistanceMetric::Cosine), "cosine");
    assert_eq!(metric_to_string(DistanceMetric::Euclidean), "euclidean");
    assert_eq!(metric_to_string(DistanceMetric::DotProduct), "dot");
    assert_eq!(metric_to_string(DistanceMetric::Hamming), "hamming");
    assert_eq!(metric_to_string(DistanceMetric::Jaccard), "jaccard");
}

#[test]
fn test_default_metric() {
    let metric = default_metric();
    assert_eq!(metric, "cosine");
}

#[test]
fn test_default_top_k() {
    let k = default_top_k();
    assert_eq!(k, 10);
}

#[test]
fn test_default_vector_weight() {
    let weight = default_vector_weight();
    assert!((weight - 0.5).abs() < f32::EPSILON);
}

#[test]
fn test_create_collection_request_deserialize() {
    let json = r#"{"name": "test", "dimension": 768}"#;
    let request: CreateCollectionRequest = serde_json::from_str(json).unwrap();

    assert_eq!(request.name, "test");
    assert_eq!(request.dimension, 768);
    assert_eq!(request.metric, "cosine");
    assert_eq!(request.storage_mode, "full");
    // Advanced params default to None (backward compatibility)
    assert!(request.hnsw_m.is_none());
    assert!(request.hnsw_ef_construction.is_none());
    assert!(request.hnsw_alpha.is_none());
    assert!(request.hnsw_max_elements.is_none());
    assert!(request.pq_rescore_oversampling.is_none());
}

#[test]
fn test_create_collection_request_with_all_hnsw_params() {
    let json = r#"{
        "name": "custom",
        "dimension": 384,
        "metric": "euclidean",
        "storageMode": "sq8",
        "hnswM": 48,
        "hnswEfConstruction": 600,
        "hnswAlpha": 1.5,
        "hnswMaxElements": 500000,
        "pqRescoreOversampling": 8
    }"#;
    let request: CreateCollectionRequest = serde_json::from_str(json).unwrap();

    assert_eq!(request.name, "custom");
    assert_eq!(request.dimension, 384);
    assert_eq!(request.metric, "euclidean");
    assert_eq!(request.storage_mode, "sq8");
    assert_eq!(request.hnsw_m, Some(48));
    assert_eq!(request.hnsw_ef_construction, Some(600));
    assert!((request.hnsw_alpha.unwrap() - 1.5).abs() < f32::EPSILON);
    assert_eq!(request.hnsw_max_elements, Some(500_000));
    assert_eq!(request.pq_rescore_oversampling, Some(8));
}

#[test]
fn test_create_collection_request_with_partial_hnsw_params() {
    let json = r#"{"name": "partial", "dimension": 128, "hnswM": 16}"#;
    let request: CreateCollectionRequest = serde_json::from_str(json).unwrap();

    assert_eq!(request.hnsw_m, Some(16));
    assert!(request.hnsw_ef_construction.is_none());
    assert!(request.hnsw_alpha.is_none());
    assert!(request.hnsw_max_elements.is_none());
    assert!(request.pq_rescore_oversampling.is_none());
}

#[test]
fn test_hnsw_overrides_pins_nothing_by_default() {
    use crate::commands::hnsw_overrides;

    let json = r#"{"name": "test", "dimension": 768}"#;
    let request: CreateCollectionRequest = serde_json::from_str(json).unwrap();
    assert!(hnsw_overrides(&request).is_empty());
}

#[test]
fn test_hnsw_overrides_carries_each_field_it_was_given() {
    use crate::commands::hnsw_overrides;

    let json = r#"{"name": "test", "dimension": 128, "hnswM": 64, "hnswEfConstruction": 300,
        "hnswMaxElements": 5000, "hnswAlpha": 1.0}"#;
    let request: CreateCollectionRequest = serde_json::from_str(json).unwrap();
    assert_eq!(
        hnsw_overrides(&request),
        velesdb_core::HnswOverrides {
            m: Some(64),
            ef_construction: Some(300),
            max_elements: Some(5000),
            alpha: Some(1.0),
        }
    );
}

#[test]
fn test_search_request_deserialize() {
    let json = r#"{"collection": "docs", "vector": [0.1, 0.2, 0.3]}"#;
    let request: SearchRequest = serde_json::from_str(json).unwrap();

    assert_eq!(request.collection, "docs");
    assert_eq!(request.vector, vec![0.1, 0.2, 0.3]);
    assert_eq!(request.top_k, 10);
    assert!(request.quality.is_none(), "quality should default to None");
}

#[test]
fn test_search_request_with_quality() {
    let json = r#"{"collection": "docs", "vector": [0.1, 0.2], "quality": "fast"}"#;
    let request: SearchRequest = serde_json::from_str(json).unwrap();

    assert_eq!(request.quality, Some("fast".to_string()));
}

#[test]
fn test_search_request_with_quality_camel_case() {
    // Verify camelCase deserialization for the quality field
    let json = r#"{"collection": "docs", "vector": [0.1], "topK": 5, "quality": "accurate"}"#;
    let request: SearchRequest = serde_json::from_str(json).unwrap();

    assert_eq!(request.top_k, 5);
    assert_eq!(request.quality, Some("accurate".to_string()));
}

#[test]
fn test_individual_search_request_with_quality() {
    use crate::types::IndividualSearchRequest;

    let json = r#"{"vector": [0.1, 0.2], "quality": "balanced"}"#;
    let request: IndividualSearchRequest = serde_json::from_str(json).unwrap();

    assert_eq!(request.quality, Some("balanced".to_string()));
}

#[test]
fn test_individual_search_request_quality_defaults_none() {
    use crate::types::IndividualSearchRequest;

    let json = r#"{"vector": [0.1, 0.2]}"#;
    let request: IndividualSearchRequest = serde_json::from_str(json).unwrap();

    assert!(request.quality.is_none());
}

#[test]
fn test_collection_info_serialize() {
    let info = CollectionInfo {
        name: "test".to_string(),
        dimension: 768,
        metric: "cosine".to_string(),
        count: 100,
        storage_mode: "full".to_string(),
    };
    let json = serde_json::to_string(&info).unwrap();

    assert!(json.contains("\"name\":\"test\""));
    assert!(json.contains("\"dimension\":768"));
    assert!(json.contains("\"metric\":\"cosine\""));
    assert!(json.contains("\"count\":100"));
    assert!(json.contains("\"storageMode\":\"full\""));
}

#[test]
fn test_search_result_serialize() {
    let result = SearchResult {
        id: 42,
        score: 0.95,
        payload: Some(serde_json::json!({"title": "Test"})),
    };
    let json = serde_json::to_string(&result).unwrap();

    assert!(json.contains("\"id\":\"42\""));
    assert!(json.contains("\"score\":0.95"));
    assert!(json.contains("\"title\":\"Test\""));
}

#[test]
fn test_get_points_request_deserialize() {
    let json = r#"{"collection": "docs", "ids": [1, 2, 3]}"#;
    let request: GetPointsRequest = serde_json::from_str(json).unwrap();

    assert_eq!(request.collection, "docs");
    assert_eq!(request.ids, vec![1, 2, 3]);
}

#[test]
fn test_delete_points_request_deserialize() {
    let json = r#"{"collection": "docs", "ids": [1, 2]}"#;
    let request: DeletePointsRequest = serde_json::from_str(json).unwrap();

    assert_eq!(request.collection, "docs");
    assert_eq!(request.ids, vec![1, 2]);
}

#[test]
fn test_enable_streaming_request_deserialize_camel_case() {
    let json =
        r#"{"collection": "docs", "bufferSize": 2048, "batchSize": 64, "flushIntervalMs": 25}"#;
    let request: EnableStreamingRequest = serde_json::from_str(json).unwrap();

    assert_eq!(request.collection, "docs");
    assert_eq!(request.buffer_size, Some(2048));
    assert_eq!(request.batch_size, Some(64));
    assert_eq!(request.flush_interval_ms, Some(25));
}

#[test]
fn test_enable_streaming_request_defaults_optional() {
    let json = r#"{"collection": "docs"}"#;
    let request: EnableStreamingRequest = serde_json::from_str(json).unwrap();

    assert_eq!(request.collection, "docs");
    assert_eq!(request.buffer_size, None);
    assert_eq!(request.batch_size, None);
    assert_eq!(request.flush_interval_ms, None);
}

#[cfg(feature = "persistence")]
#[test]
fn test_tauri_enable_streaming() {
    // streaming_config_from_request maps overrides and falls back to engine
    // defaults for omitted fields (the wiring exercised by the command).
    let base = velesdb_core::StreamingConfig::default();

    let overridden = crate::commands::streaming_config_from_request(&EnableStreamingRequest {
        collection: "docs".to_string(),
        buffer_size: Some(4096),
        batch_size: Some(256),
        flush_interval_ms: Some(10),
    });
    assert_eq!(overridden.buffer_size, 4096);
    assert_eq!(overridden.batch_size, 256);
    assert_eq!(overridden.flush_interval_ms, 10);

    let defaulted = crate::commands::streaming_config_from_request(&EnableStreamingRequest {
        collection: "docs".to_string(),
        buffer_size: None,
        batch_size: None,
        flush_interval_ms: None,
    });
    assert_eq!(defaulted.buffer_size, base.buffer_size);
    assert_eq!(defaulted.batch_size, base.batch_size);
    assert_eq!(defaulted.flush_interval_ms, base.flush_interval_ms);
}

#[test]
fn test_batch_search_request_deserialize() {
    let json = r#"{"collection": "docs", "searches": [{"vector": [0.1, 0.2]}, {"vector": [0.3, 0.4], "topK": 5}]}"#;
    let request: BatchSearchRequest = serde_json::from_str(json).unwrap();

    assert_eq!(request.collection, "docs");
    assert_eq!(request.searches.len(), 2);
    assert_eq!(request.searches[0].vector, vec![0.1, 0.2]);
    assert_eq!(request.searches[0].top_k, 10);
    assert_eq!(request.searches[1].vector, vec![0.3, 0.4]);
    assert_eq!(request.searches[1].top_k, 5);
}

#[test]
fn test_point_output_serialize() {
    let point = PointOutput {
        id: 1,
        vector: vec![0.1, 0.2, 0.3],
        payload: Some(serde_json::json!({"key": "value"})),
        sparse_vectors: None,
    };
    let json = serde_json::to_string(&point).unwrap();

    assert!(json.contains("\"id\":\"1\""));
    assert!(json.contains("\"vector\":[0.1,0.2,0.3]"));
    assert!(json.contains("\"key\":\"value\""));
}

#[test]
fn test_text_search_request_deserialize() {
    let json = r#"{"collection": "docs", "query": "machine learning"}"#;
    let request: TextSearchRequest = serde_json::from_str(json).unwrap();

    assert_eq!(request.collection, "docs");
    assert_eq!(request.query, "machine learning");
    assert_eq!(request.top_k, 10);
}

#[test]
fn test_hybrid_search_request_deserialize() {
    let json = r#"{"collection": "docs", "vector": [0.1, 0.2], "query": "test"}"#;
    let request: HybridSearchRequest = serde_json::from_str(json).unwrap();

    assert_eq!(request.collection, "docs");
    assert_eq!(request.vector, vec![0.1, 0.2]);
    assert_eq!(request.query, "test");
    assert_eq!(request.top_k, 10);
    assert!((request.vector_weight - 0.5).abs() < f32::EPSILON);
}

#[test]
fn test_parse_storage_mode_full() {
    let result = parse_storage_mode("full");
    assert_eq!(result.unwrap(), velesdb_core::StorageMode::Full);
}

#[test]
fn test_parse_storage_mode_sq8() {
    let result = parse_storage_mode("sq8");
    assert_eq!(result.unwrap(), velesdb_core::StorageMode::SQ8);
}

#[test]
fn test_parse_storage_mode_binary() {
    let result = parse_storage_mode("binary");
    assert_eq!(result.unwrap(), velesdb_core::StorageMode::Binary);
}

#[test]
fn test_parse_storage_mode_invalid() {
    let result = parse_storage_mode("unknown");
    assert!(result.is_err());
}

#[test]
fn test_storage_mode_to_string() {
    use velesdb_core::StorageMode;

    assert_eq!(storage_mode_to_string(StorageMode::Full), "full");
    assert_eq!(storage_mode_to_string(StorageMode::SQ8), "sq8");
    assert_eq!(storage_mode_to_string(StorageMode::Binary), "binary");
    assert_eq!(
        storage_mode_to_string(StorageMode::ProductQuantization),
        "pq"
    );
}

#[test]
fn test_search_response_serialize() {
    let response = SearchResponse {
        results: vec![SearchResult {
            id: 1,
            score: 0.9,
            payload: None,
        }],
        timing_ms: 1.5,
    };
    let json = serde_json::to_string(&response).unwrap();

    assert!(json.contains("\"results\""));
    assert!(json.contains("\"timingMs\":1.5"));
}

// ============================================================================
// VelesQL Query Tests (EPIC-031 US-012)
// ============================================================================

#[test]
fn test_query_request_deserialize_simple() {
    let json = r#"{"query": "MATCH (d:Doc) RETURN d"}"#;
    let request: QueryRequest = serde_json::from_str(json).unwrap();

    assert_eq!(request.query, "MATCH (d:Doc) RETURN d");
    assert!(request.params.is_empty());
}

#[test]
fn test_query_request_deserialize_with_params() {
    let json = r#"{
        "query": "MATCH (d:Doc) WHERE similarity(d.embedding, $q) > 0.7 RETURN d",
        "params": {"q": [0.1, 0.2, 0.3]}
    }"#;
    let request: QueryRequest = serde_json::from_str(json).unwrap();

    assert!(request.query.contains("similarity"));
    assert!(request.params.contains_key("q"));
}

#[test]
fn test_query_request_camel_case() {
    // Ensure camelCase deserialization works
    let json = r#"{"query": "SELECT * FROM docs"}"#;
    let request: QueryRequest = serde_json::from_str(json).unwrap();
    assert_eq!(request.query, "SELECT * FROM docs");
}

#[test]
fn test_hybrid_result_serialize() {
    let result = HybridResult {
        node_id: 42,
        vector_score: Some(0.95),
        graph_score: Some(0.88),
        fused_score: 0.92,
        bindings: Some(serde_json::json!({"title": "Test Document"})),
        column_data: None,
    };
    let json = serde_json::to_string(&result).unwrap();

    assert!(json.contains("\"nodeId\":\"42\""));
    assert!(json.contains("\"vectorScore\":0.95"));
    assert!(json.contains("\"graphScore\":0.88"));
    assert!(json.contains("\"fusedScore\":0.92"));
    assert!(json.contains("\"title\":\"Test Document\""));
}

#[test]
fn test_hybrid_result_serialize_minimal() {
    let result = HybridResult {
        node_id: 1,
        vector_score: None,
        graph_score: None,
        fused_score: 0.5,
        bindings: None,
        column_data: None,
    };
    let json = serde_json::to_string(&result).unwrap();

    assert!(json.contains("\"nodeId\":\"1\""));
    assert!(json.contains("\"fusedScore\":0.5"));
    assert!(json.contains("\"vectorScore\":null"));
}

#[test]
fn test_hybrid_result_with_column_data() {
    let result = HybridResult {
        node_id: 10,
        vector_score: Some(0.9),
        graph_score: None,
        fused_score: 0.9,
        bindings: None,
        column_data: Some(serde_json::json!({"price": 99.99, "currency": "USD"})),
    };
    let json = serde_json::to_string(&result).unwrap();

    assert!(json.contains("\"columnData\""));
    assert!(json.contains("\"price\":99.99"));
    assert!(json.contains("\"currency\":\"USD\""));
}

#[test]
fn test_query_response_serialize() {
    let response = QueryResponse {
        results: vec![
            HybridResult {
                node_id: 1,
                vector_score: Some(0.95),
                graph_score: None,
                fused_score: 0.95,
                bindings: Some(serde_json::json!({"name": "Doc1"})),
                column_data: None,
            },
            HybridResult {
                node_id: 2,
                vector_score: Some(0.85),
                graph_score: None,
                fused_score: 0.85,
                bindings: Some(serde_json::json!({"name": "Doc2"})),
                column_data: None,
            },
        ],
        timing_ms: 2.5,
    };
    let json = serde_json::to_string(&response).unwrap();

    assert!(json.contains("\"results\""));
    assert!(json.contains("\"timingMs\":2.5"));
    assert!(json.contains("\"nodeId\":\"1\""));
    assert!(json.contains("\"nodeId\":\"2\""));
}

#[test]
fn test_query_response_empty_results() {
    let response = QueryResponse {
        results: vec![],
        timing_ms: 0.1,
    };
    let json = serde_json::to_string(&response).unwrap();

    assert!(json.contains("\"results\":[]"));
    assert!(json.contains("\"timingMs\":0.1"));
}

// ============================================================================
// Permission Regression Tests (Issue #169)
// ============================================================================

// `lib.rs`'s `invoke_handler` registration is the single source of truth for
// which commands exist: the tests below parse it (and `build.rs` / the
// permission TOML), so registering a command without declaring its permission
// — or leaving a stale permission behind — fails the suite.
//
// When adding a new command:
// 1. Add the command function to `commands.rs` or a sibling module
// 2. Register it in `lib.rs` `invoke_handler`
// 3. Add it to the build.rs COMMANDS array (generates the permission file)
// 4. Add "allow-{command-name}" to the default.toml [default] section

/// Returns the slice of `source` between `start` and the next `end` marker.
fn extract_block<'a>(source: &'a str, start: &str, end: &str) -> &'a str {
    let from = source.find(start).expect("start marker not found");
    let block = &source[from..];
    let to = block.find(end).expect("end marker not found");
    &block[..to]
}

/// Extracts the command names actually registered in `lib.rs`'s
/// `invoke_handler` block (the `commands*::name` paths inside the
/// `velesdb_invoke_handler!` invocation) — the ground truth that the
/// permission files must cover.
fn commands_registered_in_lib_rs() -> Vec<String> {
    extract_block(include_str!("lib.rs"), "velesdb_invoke_handler!(", "));")
        .lines()
        .map(str::trim)
        .filter(|line| line.contains("::") && !line.starts_with("//"))
        .filter_map(|line| line.rsplit("::").next())
        .map(|cmd| cmd.trim_end_matches(',').to_string())
        .collect()
}

/// Extracts the command names declared in the `build.rs` COMMANDS array
/// (the source of the autogenerated permission files).
fn commands_declared_in_build_rs() -> Vec<String> {
    extract_block(include_str!("../build.rs"), "const COMMANDS", "];")
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with('"'))
        .map(|line| line.trim_matches(|c| c == '"' || c == ',').to_string())
        .collect()
}

/// Drift gate: `build.rs` COMMANDS must mirror the actual `invoke_handler`
/// registration in `lib.rs`, in both directions. A registered command
/// missing from build.rs gets no generated permission file and is
/// unreachable from the webview; a build.rs entry for an unregistered
/// command is a stale permission.
#[test]
fn test_build_rs_commands_match_lib_rs_registration() {
    let registered: std::collections::BTreeSet<String> =
        commands_registered_in_lib_rs().into_iter().collect();
    let declared: std::collections::BTreeSet<String> =
        commands_declared_in_build_rs().into_iter().collect();
    let missing: Vec<&String> = registered.difference(&declared).collect();
    let orphaned: Vec<&String> = declared.difference(&registered).collect();
    assert!(
        missing.is_empty(),
        "Commands registered in lib.rs invoke_handler but missing from build.rs COMMANDS: \
         {missing:?}.\n\
         Without a generated permission, these commands are unreachable from the webview."
    );
    assert!(
        orphaned.is_empty(),
        "Commands in build.rs COMMANDS but not registered in lib.rs invoke_handler: \
         {orphaned:?}.\n\
         Remove the stale entries or register the commands."
    );
}

/// Extracts the command names the guest-js bindings invoke: every
/// `'plugin:velesdb|<name>'` literal in `guest-js/index.ts`.
fn commands_invoked_by_guest_js() -> Vec<String> {
    const PREFIX: &str = "'plugin:velesdb|";
    include_str!("../guest-js/index.ts")
        .split(PREFIX)
        .skip(1)
        .filter_map(|rest| rest.split_once('\''))
        .map(|(cmd, _)| cmd.to_string())
        .collect()
}

/// Drift gate: the guest-js surface must mirror the `invoke_handler`
/// registration in `lib.rs` 1:1. A registered command with no binding is
/// reachable from the webview only through a raw, untyped `invoke`; a
/// binding for an unregistered command fails at runtime on every call.
#[test]
fn test_guest_js_bindings_match_lib_rs_registration() {
    let registered: std::collections::BTreeSet<String> =
        commands_registered_in_lib_rs().into_iter().collect();
    let invoked: std::collections::BTreeSet<String> =
        commands_invoked_by_guest_js().into_iter().collect();
    let missing: Vec<&String> = registered.difference(&invoked).collect();
    let orphaned: Vec<&String> = invoked.difference(&registered).collect();
    assert!(
        missing.is_empty(),
        "Commands registered in lib.rs invoke_handler but with no binding in \
         guest-js/index.ts: {missing:?}.\n\
         Add an exported function invoking 'plugin:velesdb|<name>' for each."
    );
    assert!(
        orphaned.is_empty(),
        "guest-js/index.ts invokes commands not registered in lib.rs invoke_handler: \
         {orphaned:?}.\n\
         Remove the stale bindings or register the commands."
    );
}

/// Parses `permissions/default.toml` and returns the `[default]` permission
/// strings.
fn default_permission_strings() -> Vec<String> {
    let parsed: toml::Value = toml::from_str(include_str!("../permissions/default.toml"))
        .expect("Failed to parse default.toml as valid TOML");
    parsed
        .get("default")
        .expect("Missing [default] section in default.toml")
        .get("permissions")
        .expect("Missing 'permissions' array in [default] section")
        .as_array()
        .expect("'permissions' should be an array")
        .iter()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect()
}

/// Test to ensure all registered commands have corresponding permissions
/// in the [default] section specifically (not just anywhere in the file).
///
/// Uses TOML parsing for robust section-specific validation.
///
/// Regression test for: <https://github.com/cyberlife-coder/VelesDB/issues/169>
#[test]
fn test_all_commands_have_default_permissions_toml_parsed() {
    let permission_strings = default_permission_strings();

    for cmd in commands_registered_in_lib_rs() {
        let expected_permission = format!("allow-{}", cmd.replace('_', "-"));
        assert!(
            permission_strings.contains(&expected_permission),
            "Missing permission '{expected_permission}' in [default] section for command '{cmd}'.\n\
             Add '\"{expected_permission}\"' to the [default] permissions array in default.toml.\n\
             Note: The permission must be in the [default] section, not just anywhere in the file."
        );
    }
}

/// Test that the number of permissions in [default] matches the number of registered commands.
/// This catches cases where permissions exist but commands were removed.
#[test]
fn test_default_permissions_count_matches_commands() {
    let permissions = default_permission_strings();
    let registered = commands_registered_in_lib_rs();
    assert_eq!(
        permissions.len(),
        registered.len(),
        "Mismatch between number of permissions ({}) and registered commands ({}).\n\
         This may indicate orphaned permissions or missing command registrations.",
        permissions.len(),
        registered.len()
    );
}

/// Drift gate: the crate README states the command count, in full and
/// without the `persistence` feature; both numbers must be what `lib.rs`
/// registers. They said 69 and 67 while 70 and 68 were registered.
#[test]
fn test_readme_command_counts_match_lib_rs_registration() {
    let total = commands_registered_in_lib_rs().len();
    let registration = extract_block(include_str!("lib.rs"), "velesdb_invoke_handler!(", "));");
    let persistence_only = extract_block(registration, "persistence_only:", "]")
        .lines()
        .filter(|line| line.contains("::"))
        .count();
    let readme = include_str!("../README.md");
    for claim in [
        format!("exposes {total} typed commands"),
        format!("without it the surface is {}", total - persistence_only),
    ] {
        assert!(
            readme.contains(&claim),
            "README.md must say \"{claim}\" ({total} registered, {persistence_only} \
             persistence-only)"
        );
    }
}

// ============================================================================
// Scroll DTO Tests
// ============================================================================

#[test]
fn test_scroll_request_deserialize() {
    use crate::types::ScrollRequest;
    let json = r#"{"collection": "docs"}"#;
    let req: ScrollRequest = serde_json::from_str(json).unwrap();
    assert_eq!(req.collection, "docs");
    assert!(req.cursor.is_none());
    assert_eq!(req.batch_size, None);
    assert!(req.filter.is_none());
}

#[test]
fn test_scroll_request_with_cursor() {
    use crate::types::ScrollRequest;
    let json = r#"{"collection": "docs", "cursor": 42, "batchSize": 50}"#;
    let req: ScrollRequest = serde_json::from_str(json).unwrap();
    assert_eq!(req.cursor, Some(42));
    assert_eq!(req.batch_size, Some(50));
}

#[test]
fn test_scroll_response_serialize() {
    use crate::types::{PointOutput, ScrollResponse};
    let resp = ScrollResponse {
        points: vec![PointOutput {
            id: 1,
            vector: vec![0.1, 0.2],
            payload: None,
            sparse_vectors: None,
        }],
        next_cursor: Some(2),
    };
    let json = serde_json::to_string(&resp).unwrap();
    assert!(json.contains("\"nextCursor\":\"2\""));
    assert!(json.contains("\"id\":\"1\""));
}

// ============================================================================
// AgentMemory DTO Deserialization Tests (episodic + procedural)
// ============================================================================

#[test]
fn test_episodic_record_request_deserialize() {
    use crate::types::EpisodicRecordRequest;
    let json = r#"{"eventId": 42, "content": "found key", "timestamp": 1700000000, "embedding": [0.1, 0.2]}"#;
    let req: EpisodicRecordRequest = serde_json::from_str(json).unwrap();
    assert_eq!(req.event_id, 42);
    assert_eq!(req.content, "found key");
    assert_eq!(req.timestamp, 1_700_000_000);
    assert_eq!(req.embedding.len(), 2);
}

#[test]
fn test_episodic_recent_request_defaults() {
    use crate::types::EpisodicRecentRequest;
    let json = r"{}";
    let req: EpisodicRecentRequest = serde_json::from_str(json).unwrap();
    assert_eq!(req.limit, 10); // default_top_k
    assert!(req.since_timestamp.is_none());
}

#[test]
fn test_episodic_recent_request_with_since_timestamp() {
    use crate::types::EpisodicRecentRequest;
    let json = r#"{"limit": 5, "sinceTimestamp": 1700000000}"#;
    let req: EpisodicRecentRequest = serde_json::from_str(json).unwrap();
    assert_eq!(req.limit, 5);
    assert_eq!(req.since_timestamp, Some(1_700_000_000));
}

#[test]
fn test_procedural_learn_request_deserialize() {
    use crate::types::ProceduralLearnRequest;
    let json = r#"{"procedureId": 1, "name": "login", "steps": ["open app", "enter creds"], "embedding": [0.5], "confidence": 0.9}"#;
    let req: ProceduralLearnRequest = serde_json::from_str(json).unwrap();
    assert_eq!(req.procedure_id, 1);
    assert_eq!(req.name, "login");
    assert_eq!(req.steps.len(), 2);
    assert!((req.confidence - 0.9).abs() < f32::EPSILON);
}

#[test]
fn test_procedural_learn_request_default_confidence() {
    use crate::types::ProceduralLearnRequest;
    let json = r#"{"procedureId": 1, "name": "test", "steps": [], "embedding": [0.1]}"#;
    let req: ProceduralLearnRequest = serde_json::from_str(json).unwrap();
    assert!((req.confidence - 1.0).abs() < f32::EPSILON);
}

#[test]
fn test_procedural_recall_request_deserialize() {
    use crate::types::ProceduralRecallRequest;
    let json = r#"{"embedding": [0.1, 0.2], "topK": 5, "minConfidence": 0.5}"#;
    let req: ProceduralRecallRequest = serde_json::from_str(json).unwrap();
    assert_eq!(req.top_k, 5);
    assert!((req.min_confidence - 0.5).abs() < f32::EPSILON);
}

#[test]
fn test_procedural_recall_request_defaults() {
    use crate::types::ProceduralRecallRequest;
    let json = r#"{"embedding": [0.1]}"#;
    let req: ProceduralRecallRequest = serde_json::from_str(json).unwrap();
    assert_eq!(req.top_k, 10); // default_top_k
    assert!((req.min_confidence - 0.0).abs() < f32::EPSILON);
}

#[test]
fn test_episodic_result_serialize() {
    use crate::types::EpisodicResult;
    let result = EpisodicResult {
        id: 42,
        content: "found key".to_string(),
        timestamp: 1_700_000_000,
    };
    let json = serde_json::to_string(&result).unwrap();
    assert!(json.contains("\"id\":\"42\""));
    assert!(json.contains("\"content\":\"found key\""));
    assert!(json.contains("\"timestamp\":1700000000"));
}

#[test]
fn test_procedural_match_result_serialize() {
    use crate::types::ProceduralMatchResult;
    let result = ProceduralMatchResult {
        id: 1,
        name: "login".to_string(),
        steps: vec!["open app".to_string(), "enter creds".to_string()],
        confidence: 0.9,
        score: 0.85,
    };
    let json = serde_json::to_string(&result).unwrap();
    assert!(json.contains("\"id\":\"1\""));
    assert!(json.contains("\"name\":\"login\""));
    assert!(json.contains("\"steps\""));
    assert!(json.contains("\"confidence\":0.9"));
    assert!(json.contains("\"score\":0.85"));
}

#[test]
fn test_scroll_response_no_next_cursor() {
    use crate::types::ScrollResponse;
    let resp = ScrollResponse {
        points: vec![],
        next_cursor: None,
    };
    let json = serde_json::to_string(&resp).unwrap();
    // next_cursor should be skipped when None
    assert!(!json.contains("nextCursor"));
}

#[test]
fn test_add_edges_batch_request_deserialize() {
    use crate::types::AddEdgesBatchRequest;
    let req: AddEdgesBatchRequest = serde_json::from_str(
        r#"{
            "collection": "kg",
            "edges": [
                {"id": 1, "source": 10, "target": 20, "label": "KNOWS"},
                {"id": 2, "source": 20, "target": 30, "label": "WROTE",
                 "properties": {"weight": 0.5}}
            ]
        }"#,
    )
    .unwrap();
    assert_eq!(req.collection, "kg");
    assert_eq!(req.edges.len(), 2);
    assert_eq!(req.edges[0].label, "KNOWS");
    assert_eq!(req.edges[1].target, 30);
    assert!(req.edges[1].properties.is_some());
    // Properties default to None when omitted.
    assert!(req.edges[0].properties.is_none());
}

#[test]
fn test_id_score_output_serialize() {
    use crate::types::IdScoreOutput;
    let out = IdScoreOutput { id: 7, score: 0.42 };
    let json = serde_json::to_string(&out).unwrap();
    assert!(json.contains("\"id\":\"7\""));
    assert!(json.contains("\"score\":0.42"));
}

#[test]
fn test_guardrail_limits_roundtrip_conversion() {
    use crate::types::GuardrailLimits;
    let limits = GuardrailLimits {
        max_depth: 9,
        max_cardinality: 2000,
        timeout_ms: 1234,
        rate_limit_qps: 77,
        circuit_failure_threshold: 5,
        circuit_recovery_seconds: 60,
    };
    let core: velesdb_core::guardrails::QueryLimits = limits.into();
    assert_eq!(core.max_depth, 9);
    assert_eq!(core.timeout_ms, 1234);
    assert_eq!(core.max_cardinality, 2000);
    let back: GuardrailLimits = core.into();
    assert_eq!(back.rate_limit_qps, 77);
    assert_eq!(back.circuit_recovery_seconds, 60);
}

#[test]
fn test_guardrail_limits_deserialize_camel_case() {
    use crate::types::GuardrailLimits;
    let json = r#"{"maxDepth":3,"maxCardinality":10,
                   "timeoutMs":5,"rateLimitQps":2,"circuitFailureThreshold":1,
                   "circuitRecoverySeconds":9}"#;
    let g: GuardrailLimits = serde_json::from_str(json).unwrap();
    assert_eq!(g.max_depth, 3);
    assert_eq!(g.timeout_ms, 5);
    assert_eq!(g.circuit_recovery_seconds, 9);

    // Accepted up to 8.2.0, and never applied.
    let removed = json.replace("\"timeoutMs\"", "\"memoryLimitBytes\":100,\"timeoutMs\"");
    let refused = serde_json::from_str::<GuardrailLimits>(&removed).unwrap_err();
    assert!(
        refused.to_string().contains("memoryLimitBytes"),
        "{refused}"
    );
}

/// Text and hybrid searches reach the observer once per completed search,
/// under their own operation kind, and never for a refusal or a failure.
mod filtered_search_telemetry {
    use std::sync::{Arc, Mutex};

    use velesdb_core::observer::QueryOperationKind;
    use velesdb_core::{
        AccessDecision, Database, DatabaseObserver, DistanceMetric, Error, Point,
        QueryAccessContext,
    };

    use super::super::batch::filtered_search;

    #[derive(Default)]
    struct Spy {
        requests: Mutex<Vec<QueryOperationKind>>,
        queries: Mutex<Vec<String>>,
    }

    impl DatabaseObserver for Spy {
        fn on_query_request(
            &self,
            ctx: &QueryAccessContext,
        ) -> velesdb_core::Result<AccessDecision> {
            self.requests.lock().unwrap().push(ctx.operation);
            if ctx.collection == "secret" {
                return Ok(AccessDecision::Deny(Error::Config("denied".into())));
            }
            Ok(AccessDecision::Allow)
        }

        fn on_query(&self, collection: &str, _duration_us: u64) {
            self.queries.lock().unwrap().push(collection.to_string());
        }
    }

    fn seeded() -> (tempfile::TempDir, Database, Arc<Spy>) {
        let spy = Arc::new(Spy::default());
        let dir = tempfile::TempDir::new().expect("test: tempdir");
        let db = Database::open_with_observer(dir.path(), spy.clone() as Arc<dyn DatabaseObserver>)
            .expect("test: open");
        for name in ["docs", "secret"] {
            db.create_vector_collection(name, 2, DistanceMetric::Cosine)
                .expect("test: create");
            db.get_vector_collection(name)
                .expect("test: collection")
                .upsert([Point::new(
                    1,
                    vec![1.0, 0.0],
                    Some(serde_json::json!({"body": "rust database"})),
                )])
                .expect("test: seed");
        }
        (dir, db, spy)
    }

    #[test]
    fn a_completed_text_or_hybrid_search_is_reported_once() {
        let (_dir, db, spy) = seeded();
        let text = filtered_search(&db, "docs", QueryOperationKind::TextSearch, None, |c, _| {
            c.text_search("rust", 5)
                .map_err(crate::error::Error::Database)
        })
        .expect("test: text search");
        assert_eq!(text.len(), 1);
        filtered_search(
            &db,
            "docs",
            QueryOperationKind::HybridSearch,
            None,
            |c, _| {
                c.hybrid_search(&[1.0, 0.0], "rust", 5, Some(0.5))
                    .map_err(crate::error::Error::Database)
            },
        )
        .expect("test: hybrid search");

        assert_eq!(*spy.queries.lock().unwrap(), vec!["docs", "docs"]);
        assert_eq!(
            *spy.requests.lock().unwrap(),
            vec![
                QueryOperationKind::TextSearch,
                QueryOperationKind::HybridSearch
            ]
        );
    }

    #[test]
    fn a_refused_or_failed_search_is_not_reported() {
        let (_dir, db, spy) = seeded();
        let refused = filtered_search(
            &db,
            "secret",
            QueryOperationKind::TextSearch,
            None,
            |_, _| panic!("a refused search never runs"),
        );
        assert!(refused.is_err());
        let failed = filtered_search(&db, "docs", QueryOperationKind::TextSearch, None, |_, _| {
            Err(crate::error::Error::InvalidConfig("boom".into()))
        });
        assert!(failed.is_err());
        assert!(spy.queries.lock().unwrap().is_empty());
    }
}

/// The permissions of a named `[set]` in `permissions/default.toml`.
fn permission_set(name: &str) -> Vec<String> {
    let parsed: toml::Value = toml::from_str(include_str!("../permissions/default.toml"))
        .expect("Failed to parse default.toml as valid TOML");
    parsed[name]["permissions"]
        .as_array()
        .unwrap_or_else(|| panic!("Missing permissions array in [{name}]"))
        .iter()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect()
}

/// A command that changes the database: `query` (every `VelesQL` statement,
/// DDL and DML included) or one named by a write verb.
fn command_writes(command: &str) -> bool {
    const WRITE_VERBS: &[&str] = &[
        "create",
        "delete",
        "drop",
        "truncate",
        "upsert",
        "insert",
        "update",
        "add",
        "stream",
        "enable",
        "compact",
        "flush",
        "rebuild",
        "reorder",
        "store",
        "record",
        "learn",
        "reinforce",
        "deserialize",
        "remember",
        "forget",
        "relate",
        "unrelate",
        "import",
    ];
    command == "query" || command.split('_').any(|word| WRITE_VERBS.contains(&word))
}

/// A webview granted `velesdb:read-only` or `velesdb:search-only` must not be
/// able to change anything — before, `read-only` granted `query`, which runs
/// `DROP COLLECTION` like any other statement.
#[test]
fn test_read_only_and_search_only_sets_grant_no_write() {
    for set in ["read-only", "search-only"] {
        for permission in permission_set(set) {
            let command = permission.trim_start_matches("allow-").replace('-', "_");
            assert!(
                !command_writes(&command),
                "[{set}] grants '{permission}', which can change the database"
            );
        }
    }
    assert!(
        command_writes("query"),
        "the classifier knows `query` writes"
    );
    assert!(command_writes("delete_points") && !command_writes("read_query"));
}

/// `read_query` runs a statement only when it changes nothing.
#[test]
fn test_read_query_refuses_every_statement_that_writes() {
    let parse = |sql: &str| velesdb_core::velesql::Parser::parse(sql).expect("test: parse");
    for read in [
        "SELECT * FROM docs",
        "MATCH (a)-[:R]->(b) RETURN b",
        "SHOW COLLECTIONS",
    ] {
        assert!(
            crate::commands_query::ensure_read_only(&parse(read)).is_ok(),
            "{read}"
        );
    }
    for write in [
        "DROP COLLECTION docs",
        "DELETE FROM docs WHERE id = 1",
        "INSERT INTO docs (id, x) VALUES (1, 2)",
        "FLUSH",
    ] {
        let refused = crate::commands_query::ensure_read_only(&parse(write)).expect_err(write);
        assert!(refused.to_string().contains("read_query"), "{refused}");
    }
}
