//! Tests for `point` module

use std::collections::BTreeMap;

use super::point::*;
use crate::sparse_index::SparseVector;
use serde_json::json;

#[test]
fn test_point_creation() {
    let point = Point::new(1, vec![0.1, 0.2, 0.3], Some(json!({"title": "Test"})));

    assert_eq!(point.id, 1);
    assert_eq!(point.dimension(), 3);
    assert!(point.payload.is_some());
}

#[test]
fn test_point_without_payload() {
    let point = Point::without_payload(1, vec![0.1, 0.2, 0.3]);

    assert_eq!(point.id, 1);
    assert!(point.payload.is_none());
    assert_eq!(point.dimension(), 3);
    assert!(!point.has_sparse_vectors());
    assert!(!point.is_metadata_only());
}

#[test]
fn test_point_serialization() {
    let point = Point::new(1, vec![0.1, 0.2], Some(json!({"key": "value"})));
    let json = serde_json::to_string(&point).unwrap();
    let deserialized: Point = serde_json::from_str(&json).unwrap();

    assert_eq!(point.id, deserialized.id);
    assert_eq!(point.vector, deserialized.vector);
}

#[test]
fn test_point_metadata_only() {
    let point = Point::metadata_only(42, json!({"category": "test"}));

    assert_eq!(point.id, 42);
    assert!(point.is_metadata_only());
    assert_eq!(point.dimension(), 0);
    assert!(point.payload.is_some());
}

#[test]
fn test_search_result_serialization() {
    let point = Point::new(1, vec![0.1, 0.2], None);
    let result = SearchResult::new(point, 0.85);

    let json = serde_json::to_string(&result).unwrap();
    let deserialized: SearchResult = serde_json::from_str(&json).unwrap();

    assert_eq!(result.point.id, deserialized.point.id);
    assert!((result.score - deserialized.score).abs() < 1e-5);
}

#[test]
fn test_point_backward_compat_no_sparse_vector() {
    // Deserialize JSON without sparse_vectors field -> None
    let json_str = r#"{"id": 1, "vector": [0.1, 0.2], "payload": null}"#;
    let point: Point = serde_json::from_str(json_str).unwrap();
    assert_eq!(point.id, 1);
    assert!(!point.has_sparse_vectors());
    assert!(point.sparse_vectors.is_none());
}

#[test]
fn test_point_sparse_vectors_round_trip() {
    let sv = SparseVector::new(vec![(1, 0.5), (3, 1.5)]);
    let mut map = BTreeMap::new();
    map.insert(String::new(), sv);
    let point = Point::with_sparse(42, vec![0.1], Some(json!({"k": "v"})), Some(map));
    assert!(point.has_sparse_vectors());

    let json = serde_json::to_string(&point).unwrap();
    let deserialized: Point = serde_json::from_str(&json).unwrap();
    assert_eq!(deserialized.sparse_vectors, point.sparse_vectors);
    assert_eq!(deserialized.id, 42);
}

#[test]
fn test_point_sparse_only() {
    let sv = SparseVector::new(vec![(1, 1.0), (2, 2.0)]);
    let point = Point::sparse_only(10, sv.clone(), None);
    assert!(point.is_metadata_only()); // No dense vector
    assert!(point.has_sparse_vectors());
    assert_eq!(
        point
            .sparse_vectors
            .as_ref()
            .unwrap()
            .get("")
            .unwrap()
            .nnz(),
        2
    );
}

#[test]
fn test_point_new_has_no_sparse_vectors() {
    let point = Point::new(1, vec![0.1], None);
    assert!(!point.has_sparse_vectors());
}

#[test]
fn test_point_sparse_vectors_not_serialized_when_none() {
    let point = Point::new(1, vec![0.1], None);
    let json = serde_json::to_string(&point).unwrap();
    assert!(!json.contains("sparse_vector"));
}

#[test]
fn test_point_backward_compat_old_sparse_vector_format() {
    // Old format: single sparse_vector field (not named map)
    let json_str = r#"{
        "id": 99,
        "vector": [0.5],
        "sparse_vector": {"indices": [1, 3], "values": [0.5, 1.5]}
    }"#;
    let point: Point = serde_json::from_str(json_str).unwrap();
    assert_eq!(point.id, 99);
    assert!(point.has_sparse_vectors());
    let map = point.sparse_vectors.as_ref().unwrap();
    // Old format wraps in default-named entry ""
    assert!(map.contains_key(""));
    let sv = map.get("").unwrap();
    assert_eq!(sv.indices, vec![1, 3]);
    assert_eq!(sv.values, vec![0.5, 1.5]);
}

#[test]
fn test_point_named_sparse_vectors_multiple() {
    let sv_title = SparseVector::new(vec![(1, 1.0), (2, 2.0)]);
    let sv_body = SparseVector::new(vec![(3, 0.5), (4, 1.5)]);
    let mut map = BTreeMap::new();
    map.insert("title".to_string(), sv_title);
    map.insert("body".to_string(), sv_body);
    let point = Point::with_sparse(1, vec![0.1], None, Some(map));

    let json = serde_json::to_string(&point).unwrap();
    let deserialized: Point = serde_json::from_str(&json).unwrap();
    let sv_map = deserialized.sparse_vectors.as_ref().unwrap();
    assert_eq!(sv_map.len(), 2);
    assert!(sv_map.contains_key("title"));
    assert!(sv_map.contains_key("body"));
    assert_eq!(sv_map.get("title").unwrap().nnz(), 2);
    assert_eq!(sv_map.get("body").unwrap().nnz(), 2);
}

#[test]
fn test_search_result_component_score_reads_a_tagged_component_only() {
    let point = Point::new(1, vec![1.0], None);
    let tagged = SearchResult::with_component_scores(
        point.clone(),
        0.9,
        ComponentScores::from_slice(&[("vector_score", 0.8), ("bm25_score", 0.4)]),
    );
    assert_eq!(tagged.component_score("vector_score"), Some(0.8));
    assert_eq!(tagged.component_score("bm25_score"), Some(0.4));
    assert_eq!(tagged.component_score("graph_score"), None);
    // An untagged result has no component, whatever its score.
    assert_eq!(
        SearchResult::new(point, 0.9).component_score("vector_score"),
        None
    );
}

/// Every form a write request takes, whatever reads the JSON: an export, an
/// import, a stream.
#[test]
fn a_point_is_read_in_every_form_a_request_takes() {
    let arrays = json!({"indices": [3, 7], "values": [0.5, 1.5]});
    let weights = json!({"3": 0.5, "7": 1.5});
    let read = |point: serde_json::Value| serde_json::from_value::<Point>(point);
    let stored = |point| read(point).unwrap().sparse_vectors;

    let one = SparseVector::new(vec![(3, 0.5), (7, 1.5)]);
    let named = |name: &str| (name.to_string(), one.clone());
    for form in [&arrays, &weights] {
        let point = json!({"id": "9", "vector": [0.1], "sparse_vector": form});
        assert_eq!(stored(point), Some(BTreeMap::from([named("")])));
        let point = json!({"id": 9, "vector": [0.1], "sparse_vectors": {"title": form}});
        assert_eq!(stored(point), Some(BTreeMap::from([named("title")])));
    }

    // Both fields at once: neither is lost, and the map wins on the default.
    let point = json!({"id": 9, "vector": [0.1],
        "sparse_vector": {"1": 1.0}, "sparse_vectors": {"title": arrays}});
    let both = stored(point).unwrap();
    assert_eq!(both.keys().collect::<Vec<_>>(), ["", "title"]);
    let point = json!({"id": 9, "vector": [0.1],
        "sparse_vector": {"1": 1.0}, "sparse_vectors": {"": weights}});
    assert_eq!(stored(point), Some(BTreeMap::from([named("")])));

    let refused = read(json!({"id": 9, "vector": [0.1], "sparse_vectors": {"title": {"x": 1.0}}}));
    let refused = refused.unwrap_err().to_string();
    assert!(
        refused.contains("title") && refused.contains("'x'"),
        "{refused}"
    );
}

/// A point is stored whatever its size: a file it was exported to is read
/// back, where a request would be refused.
#[test]
fn a_sparse_vector_larger_than_a_request_takes_is_read_back() {
    let terms = u32::try_from(crate::api_types::MAX_SPARSE_NNZ).unwrap() + 1;
    let wide = SparseVector::new((0..terms).map(|term| (term, 1.0)).collect());
    let named = Some(BTreeMap::from([(String::new(), wide)]));
    let point = Point::with_sparse(1, vec![0.1], None, named);
    let text = serde_json::to_string(&point).unwrap();
    let read: Point = serde_json::from_str(&text).unwrap();
    assert_eq!(read.sparse_vectors, point.sparse_vectors);

    let request: crate::api_types::PointRequest = serde_json::from_str(&text).unwrap();
    let refused = Point::try_from(request).unwrap_err();
    assert!(refused.contains("too large"), "{refused}");
}
