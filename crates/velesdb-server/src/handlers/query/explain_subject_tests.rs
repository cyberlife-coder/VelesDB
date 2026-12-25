//! The collection an EXPLAIN response names is core's answer, its error
//! included: a `_collection` that is no collection name is refused, never
//! answered as a plan of no collection.

use std::collections::HashMap;

use axum::http::StatusCode;
use serde_json::json;

use super::plan_subject;

#[test]
fn a_collection_param_that_is_no_name_is_refused() {
    let query =
        velesdb_core::velesql::Parser::parse("MATCH (a)-[:R]->(b) RETURN a").expect("test: parse");
    let subject = |name: serde_json::Value| {
        plan_subject(&query, &HashMap::from([("_collection".to_string(), name)]))
    };
    let named = subject(json!("docs")).expect("test: a name");
    assert_eq!(named, ("MATCH", "docs".to_string()));
    for no_name in [json!(7), json!("")] {
        let refused = subject(no_name).expect_err("test: refused");
        assert_eq!(refused.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
}
