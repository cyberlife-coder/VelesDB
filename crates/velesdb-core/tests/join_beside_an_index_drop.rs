//! An INNER JOIN returns every matching row while the joined column's index
//! is dropped and created again beside it.
#![cfg(feature = "persistence")]

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::json;
use velesdb_core::velesql::Parser;
use velesdb_core::{Database, DistanceMetric, Point};

const ROWS: u64 = 400;
const JOINS: usize = 200;

#[test]
fn a_join_loses_no_row_to_an_index_dropped_beside_it() {
    let dir = tempfile::tempdir().expect("test: directory");
    let db = Database::open(dir.path()).expect("test: open");
    for (name, field) in [("orders", "customer"), ("customers", "code")] {
        db.create_vector_collection(name, 2, DistanceMetric::Cosine)
            .expect("test: collection");
        let rows = (0..ROWS).map(|id| Point::new(id, vec![1.0, 0.0], Some(json!({ field: id }))));
        let collection = db.get_vector_collection(name).expect("test: get");
        collection
            .upsert(rows.collect::<Vec<_>>())
            .expect("test: rows");
    }
    let customers = db.get_vector_collection("customers").expect("test: get");
    let sql = format!(
        "SELECT * FROM orders JOIN customers ON customers.code = orders.customer LIMIT {ROWS}"
    );
    let query = Parser::parse(&sql).expect("test: parse");
    let done = AtomicBool::new(false);
    let counts: Vec<usize> = std::thread::scope(|scope| {
        scope.spawn(|| {
            while !done.load(Ordering::Relaxed) {
                customers.create_index("code").expect("test: create");
                assert!(customers.drop_secondary_index("code"));
            }
        });
        let counts = (0..JOINS)
            .map(|_| {
                db.execute_query(&query, &HashMap::new())
                    .map_or(0, |rows| rows.len())
            })
            .collect();
        done.store(true, Ordering::Relaxed);
        counts
    });
    let whole = usize::try_from(ROWS).expect("test: small");
    assert!(counts.iter().all(|&rows| rows == whole), "{counts:?}");
}
