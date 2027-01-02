//! A delete that is refused changed nothing: the collection is the one it
//! was — the same handle in its registry, its write generation, the
//! indexes made and dropped since the last flush, its guard-rails — and no
//! reader ever finds it gone.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde_json::json;

use super::open_hooks::{fail_next, fail_no_more, Step};
use super::Database;
use crate::guardrails::{CircuitState, QueryLimits};
use crate::{DistanceMetric, Point, VectorCollection};

/// Refuses both ways a delete has to commit: the rename of the directory
/// aside, and that of its `config.json`.
fn refused_delete(db: &Database, name: &str) {
    fail_next(Step::MoveAside);
    fail_next(Step::Bury);
    db.delete_collection(name).expect_err("both are refused");
    fail_no_more();
}

fn vectors(db: &Database, name: &str) -> VectorCollection {
    db.create_vector_collection(name, 2, DistanceMetric::Euclidean)
        .expect("test: collection");
    db.get_vector_collection(name).expect("test: registered")
}

fn row(id: u64, sku: &str) -> Vec<Point> {
    vec![Point::new(id, vec![1.0, 0.0], Some(json!({ "sku": sku })))]
}

/// The indexes of `v`, by label and property.
fn indexes(v: &VectorCollection) -> Vec<(String, String)> {
    let mut named: Vec<_> = v
        .list_indexes()
        .into_iter()
        .map(|index| (index.label, index.property))
        .collect();
    named.sort();
    named
}

fn registered(db: &Database) -> VectorCollection {
    db.get_vector_collection("v").expect("still registered")
}

/// The write generation a JOIN's points and a compiled plan are cached
/// under goes on: started again from zero, the next write would reach the
/// generation of what is cached, and the cache would answer without it.
#[test]
fn the_caches_never_answer_without_a_write_made_after_a_refused_delete() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    vectors(&db, "v").upsert(row(1, "a")).expect("test: row 1");
    let now = crate::expiry::now_unix_secs();
    let cached = |db: &Database| {
        let side = db
            .cached_join_points("v", &registered(db).inner, now)
            .expect("test: read");
        side.points().len()
    };
    assert_eq!(cached(&db), 1, "test: cached");
    let generation = db.collection_write_generation("v");
    let schema = db.schema_version();

    refused_delete(&db, "v");

    assert_eq!(db.collection_write_generation("v"), generation);
    assert_eq!(db.schema_version(), schema);
    for written in 2..6 {
        registered(&db).upsert(row(written, "b")).expect("a write");
        assert_eq!(cached(&db) as u64, written, "the join reads every row");
    }
}

/// An index made since the last flush is still there, and one dropped
/// since is not back.
#[test]
fn a_refused_delete_keeps_the_indexes_as_they_are() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    let v = vectors(&db, "v");
    v.create_property_index("P", "dropped")
        .expect("test: index");
    v.create_range_index("P", "ranged").expect("test: index");
    v.flush().expect("test: flush");
    v.drop_index("P", "dropped").expect("test: dropped");
    v.create_property_index("P", "made").expect("test: index");
    v.create_index("sku").expect("test: index");
    let before = indexes(&v);
    drop(v);

    refused_delete(&db, "v");

    assert_eq!(indexes(&registered(&db)), before);
}

/// A client the limiter turned away stays so, and a breaker that opened
/// stays open.
#[test]
fn a_refused_delete_keeps_the_guard_rails_as_they_are() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    db.update_guardrails(&QueryLimits {
        circuit_failure_threshold: 1,
        ..QueryLimits::default()
    });
    let v = vectors(&db, "v");
    v.guard_rails().rate_limiter.exhaust("client");
    v.guard_rails().circuit_breaker.record_failure();
    drop(v);

    refused_delete(&db, "v");

    let v = registered(&db);
    assert!(v.guard_rails().rate_limiter.check("client").is_err());
    assert_eq!(v.guard_rails().circuit_breaker.state(), CircuitState::Open);
}

/// Deletes refused one after the other while the database is read, flushed
/// and its limits changed: no reader finds the collection gone, every
/// change reaches it, and no create takes its place under the cap.
#[test]
fn no_reader_sees_a_refused_delete() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let mut config = crate::config::VelesConfig::default();
    config.limits.max_collections = 1;
    let db = Database::open_with_config(dir.path(), config).expect("test: database");
    let db = Arc::new(db);
    vectors(&db, "v").upsert(row(1, "a")).expect("test: row 1");
    let done = Arc::new(AtomicBool::new(false));
    let reader = {
        let (db, done) = (Arc::clone(&db), Arc::clone(&done));
        std::thread::spawn(move || {
            let mut rounds = 0_u32;
            while !done.load(Ordering::Relaxed) || rounds == 0 {
                rounds += 1;
                assert_eq!(db.list_collections(), ["v"], "always listed");
                assert_eq!(registered(&db).len(), 1, "always whole");
                assert_eq!(db.flush_all(), 0, "always flushed");
                let depth = 1 + rounds % 100;
                db.update_guardrails(&QueryLimits::default().with_max_depth(depth));
                let live = registered(&db).guard_rails().limits().max_depth;
                assert_eq!(live, depth, "every change reaches it");
                db.create_metadata_collection("other")
                    .expect_err("the cap counts it");
            }
        })
    };

    for _ in 0..50 {
        refused_delete(&db, "v");
    }

    done.store(true, Ordering::Relaxed);
    reader.join().expect("the reader");
    registered(&db).upsert(row(2, "b")).expect("writable");
}
