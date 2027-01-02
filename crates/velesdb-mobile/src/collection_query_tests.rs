//! `VelesCollection::query`: a handle's read, scoped to its collection.
//!
//! The method parsed the statement and ran it as written: `docs.query("DROP
//! COLLECTION other")` dropped `other`, and `docs.query("SELECT * FROM
//! other")` read `other`. It now runs core's handle read, which refuses
//! both.

use std::sync::Arc;

use tempfile::TempDir;

use super::VelesCollection;
use crate::types::{DistanceMetric, VelesPoint};
use crate::VelesDatabase;

/// `docs` holds ids 1 and 2 (prices 10 and 20); `other` holds id 101.
fn docs_and_other() -> (TempDir, Arc<VelesDatabase>, Arc<VelesCollection>) {
    let tmp = TempDir::new().expect("test: create temp dir");
    let path = tmp.path().to_str().expect("test: path to str").to_string();
    let db = VelesDatabase::open(path).expect("test: open database");
    let seed = |name: &str, points: &[(u64, u32)]| {
        db.create_collection(name.to_string(), 2, DistanceMetric::Cosine)
            .expect("test: create collection");
        let handle = db
            .get_collection(name.to_string())
            .expect("test: get collection")
            .expect("test: collection exists");
        for (id, price) in points {
            handle
                .upsert(VelesPoint {
                    id: *id,
                    vector: vec![1.0, 0.0],
                    payload: Some(format!(r#"{{"price": {price}}}"#)),
                    sparse_vectors: None,
                })
                .expect("test: upsert");
        }
        handle
    };
    seed("other", &[(101, 999)]);
    let docs = seed("docs", &[(1, 10), (2, 20)]);
    (tmp, db, docs)
}

fn sorted_ids(docs: &VelesCollection, statement: &str) -> Vec<u64> {
    let mut ids: Vec<u64> = docs
        .query(statement.to_string(), None)
        .unwrap_or_else(|e| panic!("{statement}: {e}"))
        .into_iter()
        .map(|row| row.id)
        .collect();
    ids.sort_unstable();
    ids
}

#[test]
fn test_collection_query_refuses_a_statement_that_writes() {
    let (_tmp, db, docs) = docs_and_other();

    for statement in [
        "DROP COLLECTION other",
        "DELETE FROM other WHERE id = 101",
        "INSERT INTO other (id, title) VALUES (7, 'x')",
    ] {
        let err = docs
            .query(statement.to_string(), None)
            .expect_err("a write through a collection handle is refused");
        assert!(err.to_string().contains("read-only"), "{statement}: {err}");
    }

    let other = db
        .get_collection("other".to_string())
        .expect("test: get other")
        .expect("other is still there");
    assert_eq!(sorted_ids(&other, "SELECT * FROM other LIMIT 10"), [101]);
}

/// A `FROM` naming no collection of the database is a placeholder for the
/// handle's own; one naming another collection is refused.
#[test]
fn test_collection_query_reads_its_own_collection_under_a_placeholder_from() {
    let (_tmp, _db, docs) = docs_and_other();

    assert_eq!(sorted_ids(&docs, "SELECT * FROM kb LIMIT 10"), [1, 2]);
    assert_eq!(sorted_ids(&docs, "SELECT * FROM vectors LIMIT 10"), [1, 2]);
    // The written name stays an alias: a qualified column still resolves.
    assert_eq!(
        sorted_ids(&docs, "SELECT * FROM kb WHERE kb.price > 15 LIMIT 10"),
        [2]
    );
    // A subquery on the written name reads this collection too.
    assert_eq!(
        sorted_ids(
            &docs,
            "SELECT * FROM kb WHERE price < (SELECT MAX(price) FROM kb) LIMIT 10"
        ),
        [1]
    );
    let err = docs
        .query("SELECT * FROM other LIMIT 10".to_string(), None)
        .expect_err("a FROM naming another collection is refused");
    assert!(err.to_string().contains("'other'"), "{err}");
}

#[test]
fn test_collection_query_returns_an_aggregation_as_one_row() {
    let (_tmp, _db, docs) = docs_and_other();

    let rows = docs
        .query("SELECT COUNT(*) FROM kb".to_string(), None)
        .expect("test: COUNT through a handle");

    assert_eq!(rows.len(), 1, "one row for the aggregate, not the points");
    let payload: serde_json::Value =
        serde_json::from_str(rows[0].payload.as_deref().expect("test: aggregate object"))
            .expect("test: payload is JSON");
    assert_eq!(payload["count"], 2);
}
