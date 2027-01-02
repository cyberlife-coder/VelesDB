use super::*;

#[test]
fn test_normalise_qdrant_metric_maps_euclid_to_euclidean() {
    // Qdrant reports `Euclid` for L2 distance; VelesDB core uses
    // `euclidean`. The mapping is what allows check_metric_fidelity
    // to honestly compare a Qdrant source against a core collection
    // created with metric: "euclidean".
    assert_eq!(
        QdrantConnector::normalise_qdrant_metric("Euclid"),
        "euclidean"
    );
    assert_eq!(
        QdrantConnector::normalise_qdrant_metric("EUCLID"),
        "euclidean"
    );
}

#[test]
fn test_normalise_qdrant_metric_lowercases_known_values() {
    assert_eq!(QdrantConnector::normalise_qdrant_metric("Cosine"), "cosine");
    assert_eq!(QdrantConnector::normalise_qdrant_metric("Dot"), "dot");
}

#[test]
fn test_normalise_qdrant_metric_preserves_unknown_values() {
    // Manhattan is a valid Qdrant metric (1.8+) but not supported
    // by VelesDB core — preserved verbatim so mismatch errors are
    // actionable rather than masked.
    assert_eq!(
        QdrantConnector::normalise_qdrant_metric("Manhattan"),
        "manhattan"
    );
}

#[test]
fn test_qdrant_point_id_display() {
    let num_id = QdrantPointId::Num(12345);
    assert_eq!(num_id.to_string(), "12345");

    let uuid_id = QdrantPointId::Uuid("abc-123".to_string());
    assert_eq!(uuid_id.to_string(), "abc-123");
}

#[test]
fn test_scroll_request_serialization() {
    let req = ScrollRequest {
        limit: 100,
        with_payload: true,
        with_vector: true,
        offset: None,
    };

    let json = serde_json::to_string(&req).unwrap();
    assert!(json.contains("\"limit\":100"));
    assert!(!json.contains("offset")); // Skip serializing None
}

/// A point's vectors, as Qdrant sends them, and what they split into, the one
/// named `text` being the embedding.
fn split(json: serde_json::Value) -> (Vec<f32>, BTreeMap<String, SourceSparseVector>) {
    let vector: QdrantVector = serde_json::from_value(json).expect("test: a vector");
    vector.split("text")
}

#[test]
fn an_unnamed_vector_is_the_embedding() {
    let (dense, sparse) = split(serde_json::json!([0.1, 0.2]));
    assert_eq!(dense, vec![0.1, 0.2]);
    assert!(sparse.is_empty());
}

#[test]
fn every_named_sparse_vector_keeps_its_name() {
    let (dense, sparse) = split(serde_json::json!({
        "text": [0.1, 0.2],
        "body": {"indices": [45, 10], "values": [0.5, 0.25]},
        "title": {"indices": [3], "values": [1.0]},
        "unused": {"indices": [], "values": []},
    }));
    assert_eq!(dense, vec![0.1, 0.2]);
    let names: Vec<&str> = sparse.keys().map(String::as_str).collect();
    assert_eq!(names, ["body", "title"]);
    assert_eq!(sparse["body"].indices, vec![45, 10]);
    assert_eq!(sparse["body"].values, vec![0.5, 0.25]);
}

/// Arrays that do not pair reach the preparation of the point, which refuses
/// it by its id.
#[test]
fn an_unpaired_sparse_vector_is_not_dropped() {
    let unpaired = serde_json::json!({"indices": [1, 2, 3], "values": [0.5]});
    let (_, sparse) = split(serde_json::json!({"text": [0.1], "bad": unpaired}));
    assert_eq!(sparse["bad"].indices.len(), 3);
    assert_eq!(sparse["bad"].values.len(), 1);
}

/// A point that lacks the embedding has none: it does not take another of
/// its dense vectors for it.
#[test]
fn a_point_without_the_embedding_has_none() {
    let (dense, _) = split(serde_json::json!({"a": [1.0], "text": [2.0]}));
    assert_eq!(dense, vec![2.0]);
    assert!(split(serde_json::json!({"a": [1.0]})).0.is_empty());
    let sparse_only = serde_json::json!({"s": {"indices": [1], "values": [0.5]}});
    assert!(split(sparse_only).0.is_empty());
}

/// `default`, else the first by name, whatever the order of the answer.
#[test]
fn the_embedding_is_the_vector_the_schema_describes() {
    let embedding = |vectors: serde_json::Value| {
        let config: QdrantVectorConfig = serde_json::from_value(vectors).expect("test: vectors");
        let Embedding { name, size, .. } = config.embedding();
        (name, size)
    };
    for _ in 0..8 {
        let vectors = serde_json::json!({"b": {"size": 2}, "a": {"size": 3}, "c": {"size": 4}});
        assert_eq!(embedding(vectors), ("a".to_string(), 3));
    }
    let vectors = serde_json::json!({"a": {"size": 3}, "default": {"size": 2}});
    assert_eq!(embedding(vectors), ("default".to_string(), 2));
    assert_eq!(
        embedding(serde_json::json!({"size": 5})),
        (String::new(), 5)
    );
}

#[test]
fn test_connect_rejects_file_url() {
    let config = QdrantConfig {
        url: "file:///etc/passwd".to_string(),
        collection: "test".to_string(),
        api_key: None,
        payload_fields: vec![],
    };
    let connector = QdrantConnector::new(config).expect("a connector");
    // validate_url rejects file:// synchronously at connect time
    assert!(crate::connectors::common::validate_url(&connector.config.url).is_err());
}
