//! Tests for VelesQL HAVING clause (EPIC-017 US-006).
#![cfg(all(test, feature = "persistence"))]

use crate::collection::Collection;
use crate::distance::DistanceMetric;
use crate::point::Point;
use crate::velesql::{AggregateArg, AggregateType, CompareOp, LogicalOp, Parser, Value};
use std::collections::HashMap;
use std::path::PathBuf;

fn create_test_collection() -> (Collection, tempfile::TempDir) {
    let temp_dir = tempfile::tempdir().unwrap();
    let path = PathBuf::from(temp_dir.path());
    let collection = Collection::create(path, 4, DistanceMetric::Cosine).unwrap();
    (collection, temp_dir)
}

// ========== Parser Tests ==========

#[test]
fn test_parser_having_simple() {
    let query =
        Parser::parse("SELECT category, COUNT(*) FROM items GROUP BY category HAVING COUNT(*) > 5")
            .unwrap();

    assert!(query.select.group_by.is_some());
    assert!(query.select.having.is_some());

    let having = query.select.having.as_ref().unwrap();
    // Verify HAVING condition is parsed
    assert!(!having.conditions.is_empty());
}

#[test]
fn test_parser_having_with_avg() {
    let query = Parser::parse(
        "SELECT category, AVG(price) FROM items GROUP BY category HAVING AVG(price) > 100",
    )
    .unwrap();

    let having = query.select.having.as_ref().unwrap();
    assert_eq!(having.conditions.len(), 1);
    let cond = &having.conditions[0];
    assert_eq!(cond.aggregate.function_type, AggregateType::Avg);
    assert_eq!(
        cond.aggregate.argument,
        AggregateArg::Column("price".to_string())
    );
    assert_eq!(cond.operator, CompareOp::Gt);
    assert_eq!(cond.value, Value::Integer(100));
}

#[test]
fn test_parser_having_multiple_conditions() {
    let query = Parser::parse(
        "SELECT category, COUNT(*), SUM(price) FROM items GROUP BY category HAVING COUNT(*) > 2 AND SUM(price) > 500"
    ).unwrap();

    assert!(query.select.having.is_some());
    let having = query.select.having.as_ref().unwrap();
    assert_eq!(having.conditions.len(), 2);
    assert_eq!(having.operators, vec![LogicalOp::And]);
    // First condition: COUNT(*) > 2
    assert_eq!(
        having.conditions[0].aggregate.function_type,
        AggregateType::Count
    );
    assert_eq!(having.conditions[0].operator, CompareOp::Gt);
    assert_eq!(having.conditions[0].value, Value::Integer(2));
    // Second condition: SUM(price) > 500
    assert_eq!(
        having.conditions[1].aggregate.function_type,
        AggregateType::Sum
    );
    assert_eq!(having.conditions[1].operator, CompareOp::Gt);
    assert_eq!(having.conditions[1].value, Value::Integer(500));
}

// ========== Executor Tests ==========

#[test]
fn test_executor_having_count_filter() {
    let (collection, _tmp) = create_test_collection();

    // Insert: 3 tech, 2 science, 1 history
    let points = vec![
        Point {
            id: 1,
            vector: vec![0.1; 4],
            payload: Some(serde_json::json!({"category": "tech"})),
            sparse_vectors: None,
        },
        Point {
            id: 2,
            vector: vec![0.1; 4],
            payload: Some(serde_json::json!({"category": "tech"})),
            sparse_vectors: None,
        },
        Point {
            id: 3,
            vector: vec![0.1; 4],
            payload: Some(serde_json::json!({"category": "tech"})),
            sparse_vectors: None,
        },
        Point {
            id: 4,
            vector: vec![0.1; 4],
            payload: Some(serde_json::json!({"category": "science"})),
            sparse_vectors: None,
        },
        Point {
            id: 5,
            vector: vec![0.1; 4],
            payload: Some(serde_json::json!({"category": "science"})),
            sparse_vectors: None,
        },
        Point {
            id: 6,
            vector: vec![0.1; 4],
            payload: Some(serde_json::json!({"category": "history"})),
            sparse_vectors: None,
        },
    ];
    collection.upsert(points).unwrap();

    // HAVING COUNT(*) > 1 should filter out history (count=1)
    let query =
        Parser::parse("SELECT category, COUNT(*) FROM items GROUP BY category HAVING COUNT(*) > 1")
            .unwrap();
    let params = HashMap::new();
    let result = collection.execute_aggregate(&query, &params).unwrap();

    let groups = result.as_array().expect("Result should be array");
    assert_eq!(groups.len(), 2); // tech (3) and science (2), not history (1)

    // Verify history is filtered out
    let has_history = groups
        .iter()
        .any(|g| g.get("category") == Some(&serde_json::json!("history")));
    assert!(!has_history, "history should be filtered by HAVING");
}

#[test]
fn test_executor_having_avg_filter() {
    let (collection, _tmp) = create_test_collection();

    let points = vec![
        Point {
            id: 1,
            vector: vec![0.1; 4],
            payload: Some(serde_json::json!({"category": "A", "price": 200})),
            sparse_vectors: None,
        },
        Point {
            id: 2,
            vector: vec![0.1; 4],
            payload: Some(serde_json::json!({"category": "A", "price": 300})),
            sparse_vectors: None,
        },
        Point {
            id: 3,
            vector: vec![0.1; 4],
            payload: Some(serde_json::json!({"category": "B", "price": 50})),
            sparse_vectors: None,
        },
        Point {
            id: 4,
            vector: vec![0.1; 4],
            payload: Some(serde_json::json!({"category": "B", "price": 50})),
            sparse_vectors: None,
        },
    ];
    collection.upsert(points).unwrap();

    // HAVING AVG(price) > 100 should keep A (avg=250), filter B (avg=50)
    let query = Parser::parse(
        "SELECT category, AVG(price) FROM items GROUP BY category HAVING AVG(price) > 100",
    )
    .unwrap();
    let params = HashMap::new();
    let result = collection.execute_aggregate(&query, &params).unwrap();

    let groups = result.as_array().expect("Result should be array");
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].get("category"), Some(&serde_json::json!("A")));
}

#[test]
fn test_executor_having_sum_filter() {
    let (collection, _tmp) = create_test_collection();

    let points = vec![
        Point {
            id: 1,
            vector: vec![0.1; 4],
            payload: Some(serde_json::json!({"category": "X", "amount": 100})),
            sparse_vectors: None,
        },
        Point {
            id: 2,
            vector: vec![0.1; 4],
            payload: Some(serde_json::json!({"category": "X", "amount": 200})),
            sparse_vectors: None,
        },
        Point {
            id: 3,
            vector: vec![0.1; 4],
            payload: Some(serde_json::json!({"category": "Y", "amount": 50})),
            sparse_vectors: None,
        },
    ];
    collection.upsert(points).unwrap();

    // HAVING SUM(amount) >= 300 should keep X (sum=300), filter Y (sum=50)
    let query = Parser::parse(
        "SELECT category, SUM(amount) FROM items GROUP BY category HAVING SUM(amount) >= 300",
    )
    .unwrap();
    let params = HashMap::new();
    let result = collection.execute_aggregate(&query, &params).unwrap();

    let groups = result.as_array().expect("Result should be array");
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].get("category"), Some(&serde_json::json!("X")));
}

// ========== Semantic Validation Tests ==========

#[test]
fn test_executor_having_without_groupby_returns_error() {
    let (collection, _tmp) = create_test_collection();

    // Insert some data
    let points = vec![Point {
        id: 1,
        vector: vec![0.1; 4],
        payload: Some(serde_json::json!({"value": 10})),
        sparse_vectors: None,
    }];
    collection.upsert(points).unwrap();

    // HAVING without GROUP BY should return an error at execution time
    let query = Parser::parse("SELECT COUNT(*) FROM items HAVING COUNT(*) > 10").unwrap();
    let params = HashMap::new();
    let result = collection.execute_aggregate(&query, &params);

    // Should return error, not silently ignore HAVING
    assert!(result.is_err());
    let err_msg = result.unwrap_err().to_string();
    assert!(
        err_msg.contains("HAVING") && err_msg.contains("GROUP BY"),
        "Error should mention HAVING requires GROUP BY, got: {err_msg}"
    );
}

// ========== HAVING over FIRST ==========

/// Group A's first row (smallest id) has price 10, group B's has price 5.
fn first_price_fixture() -> (Collection, tempfile::TempDir) {
    let (collection, tmp) = create_test_collection();
    let rows = [(1, "A", 10.0), (2, "A", 1.0), (3, "B", 5.0), (4, "B", 50.0)];
    let points: Vec<Point> = rows
        .iter()
        .map(|&(id, category, price)| Point {
            id,
            vector: vec![0.1; 4],
            payload: Some(serde_json::json!({"category": category, "price": price})),
            sparse_vectors: None,
        })
        .collect();
    collection.upsert(points).unwrap();
    (collection, tmp)
}

fn grouped_categories(collection: &Collection, sql: &str) -> Vec<serde_json::Value> {
    let query = Parser::parse(sql).unwrap();
    let result = collection
        .execute_aggregate(&query, &HashMap::new())
        .unwrap();
    result
        .as_array()
        .expect("Result should be array")
        .iter()
        .map(|group| group["category"].clone())
        .collect()
}

#[test]
fn test_executor_having_first_reads_the_group_first_row() {
    let (collection, _tmp) = first_price_fixture();
    let kept = grouped_categories(
        &collection,
        "SELECT category, FIRST(price) FROM items GROUP BY category HAVING FIRST(price) > 6",
    );
    assert_eq!(kept, vec![serde_json::json!("A")]);
}

#[test]
fn test_executor_having_first_not_in_select() {
    let (collection, _tmp) = first_price_fixture();
    let kept = grouped_categories(
        &collection,
        "SELECT category, COUNT(*) FROM items GROUP BY category HAVING FIRST(price) < 6",
    );
    assert_eq!(kept, vec![serde_json::json!("B")]);
}

#[test]
fn test_executor_having_first_combined_with_running_aggregate() {
    let (collection, _tmp) = first_price_fixture();
    // A: MAX 10, FIRST 10; B: MAX 50, FIRST 5.
    let kept = grouped_categories(
        &collection,
        "SELECT category, MAX(price), FIRST(price) FROM items GROUP BY category \
         HAVING MAX(price) > 20 AND FIRST(price) > 0",
    );
    assert_eq!(kept, vec![serde_json::json!("B")]);
}
