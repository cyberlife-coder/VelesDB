//! Tests for `SparseVectorExpr::resolve`.

use std::collections::HashMap;

use crate::error::Error;
use crate::velesql::ast::condition::SparseVectorExpr;

fn resolve(value: serde_json::Value) -> crate::error::Result<crate::sparse_index::SparseVector> {
    let params = HashMap::from([("sv".to_string(), value)]);
    SparseVectorExpr::Parameter("sv".to_string()).resolve(&params)
}

#[test]
fn unpaired_structured_parameter_is_refused_with_the_core_error() {
    let err = resolve(serde_json::json!({"indices": [1, 2, 3], "values": [0.5]}))
        .expect_err("three indices, one value");
    assert!(
        matches!(&err, Error::InvalidVector(m) if m == "sparse vector has 3 indices but 1 values"),
        "{err:?}"
    );
}

#[test]
fn paired_structured_parameter_is_normalized() {
    let sv = resolve(serde_json::json!({"indices": [9, 3, 3], "values": [1.0, 0.5, 0.5]}))
        .expect("paired arrays");
    assert_eq!(sv.indices, vec![3, 9]);
    assert_eq!(sv.values, vec![1.0, 1.0]);
}
