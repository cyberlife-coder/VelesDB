use super::*;

#[test]
fn test_transform_point_no_mapping() {
    let transformer = Transformer::default();

    let point = ExtractedPoint {
        id: "1".to_string(),
        vector: vec![0.1, 0.2],
        payload: HashMap::from([("title".to_string(), serde_json::json!("Test"))]),
        sparse_vectors: std::collections::BTreeMap::new(),
    };

    let result = transformer.transform_point(point);
    assert!(result.payload.contains_key("title"));
}

#[test]
fn test_transform_point_with_mapping() {
    let mappings = HashMap::from([("old_name".to_string(), "new_name".to_string())]);
    let transformer = Transformer::new(mappings);

    let point = ExtractedPoint {
        id: "1".to_string(),
        vector: vec![0.1, 0.2],
        payload: HashMap::from([("old_name".to_string(), serde_json::json!("Test"))]),
        sparse_vectors: std::collections::BTreeMap::new(),
    };

    let result = transformer.transform_point(point);
    assert!(result.payload.contains_key("new_name"));
    assert!(!result.payload.contains_key("old_name"));
}

#[test]
fn test_transform_batch() {
    let transformer = Transformer::default();

    let points = vec![
        ExtractedPoint {
            id: "1".to_string(),
            vector: vec![0.1],
            payload: HashMap::new(),
            sparse_vectors: std::collections::BTreeMap::new(),
        },
        ExtractedPoint {
            id: "2".to_string(),
            vector: vec![0.2],
            payload: HashMap::new(),
            sparse_vectors: std::collections::BTreeMap::new(),
        },
    ];

    let result = transformer.transform_batch(points);
    assert_eq!(result.len(), 2);
}
