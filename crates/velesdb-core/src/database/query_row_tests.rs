//! What a row of a statement carries.

use std::collections::{BTreeMap, HashMap};

use serde_json::json;

use super::Database;
use crate::collection::graph::GraphEdge;
use crate::sparse_index::SparseVector;
use crate::velesql::Parser;
use crate::{DistanceMetric, Point};

/// Rows 1 to 3 of `docs`, each with a sparse vector, `keep` indexed and 1
/// linked to 2.
fn database(dir: &std::path::Path) -> Database {
    let db = Database::open(dir).expect("test: database");
    db.create_vector_collection("docs", 2, DistanceMetric::Cosine)
        .expect("test: docs");
    let docs = db.resolve_collection("docs").expect("test: registered");
    let sparse = BTreeMap::from([(String::new(), SparseVector::new(vec![(7, 1.0)]))]);
    let row = |id| {
        let payload = json!({ "keep": id, "tag": "t" });
        Point::with_sparse(id, vec![1.0, 0.0], Some(payload), Some(sparse.clone()))
    };
    docs.upsert((1..=3).map(row)).expect("test: rows");
    docs.create_index("keep").expect("test: index");
    let edge = GraphEdge::new(1, 1, 2, "LINK").expect("test: edge");
    docs.add_edge(edge).expect("test: linked");
    db
}

/// A read of a stored point returns its sparse vectors; a row of a statement
/// does not, whichever way the statement reads it. A caller that writes rows
/// back can then tell the two apart (`Collection::write_back`).
#[test]
fn a_row_of_a_statement_carries_no_sparse_vector() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = database(dir.path());
    let params = HashMap::from([("v".to_string(), json!([1.0, 0.0]))]);
    for sql in [
        "SELECT * FROM docs",
        "SELECT * FROM docs WHERE keep = 2",
        "SELECT * FROM docs WHERE id IN (1, 2)",
        "SELECT * FROM docs WHERE keep > 1 ORDER BY keep DESC",
        "SELECT * FROM docs ORDER BY keep, tag",
        "SELECT * FROM docs WHERE vector NEAR [1.0, 0.0]",
        "SELECT * FROM docs WHERE vector NEAR [1.0, 0.0] AND keep = 2",
        "SELECT * FROM docs WHERE similarity(vector, [1.0, 0.0]) > 0.5",
        "SELECT * FROM docs WHERE vector SPARSE_NEAR {7: 1.0}",
        "SELECT * FROM docs AS d WHERE MATCH (d)-[:LINK]->(x)",
        "SELECT * FROM docs AS d WHERE vector NEAR [1.0, 0.0] AND MATCH (d)-[:LINK]->(x)",
        "SELECT * FROM docs AS d JOIN docs AS e ON d.keep = e.id",
        "UPSERT INTO docs (id, vector, keep) VALUES (4, $v, 4)",
        "UPDATE docs SET tag = 'u' WHERE id = 1",
    ] {
        let query = Parser::parse(sql).unwrap_or_else(|error| panic!("{sql}: {error}"));
        let rows = db.execute_query(&query, &params);
        let rows = rows.unwrap_or_else(|error| panic!("{sql}: {error}"));
        assert!(!rows.is_empty(), "{sql}: no row");
        for row in rows {
            assert_eq!(row.point.sparse_vectors, None, "{sql}: {}", row.point.id);
        }
    }

    let docs = db.resolve_collection("docs").expect("test: registered");
    let read = docs
        .get(&[1])
        .expect("test: read")
        .remove(0)
        .expect("test: row 1");
    assert!(read.sparse_vectors.is_some(), "an UPDATE keeps them");
}
