//! Tests for `TRAIN QUANTIZER` parameter handling (`training.rs`).

use super::*;
use crate::point::Point;
use crate::velesql::Parser;
use crate::{DistanceMetric, SearchResult, StorageMode};
use std::collections::HashMap;
use tempfile::tempdir;

fn seeded_db(name: &str) -> (tempfile::TempDir, Database) {
    let dir = tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    db.create_collection(name, 16, DistanceMetric::Euclidean)
        .unwrap();
    let points: Vec<Point> = (0..300_u64)
        .map(|i| {
            #[allow(clippy::cast_precision_loss)]
            let v: Vec<f32> = (0..16_u64)
                .map(|d| ((i * 31 + d * 17 + 11) % 1000) as f32 / 1000.0)
                .collect();
            Point::new(i, v, None)
        })
        .collect();
    db.get_vector_collection(name)
        .unwrap()
        .upsert(points)
        .unwrap();
    (dir, db)
}

fn train(db: &Database, sql: &str) -> Result<Vec<SearchResult>> {
    db.execute_query(&Parser::parse(sql).unwrap(), &HashMap::new())
}

/// `opq=true` is not a TRAIN parameter — the spelling is `type=opq`. It used
/// to be ignored, so the statement trained plain PQ and reported success.
#[test]
fn an_unknown_with_key_is_refused_instead_of_ignored() {
    let (_dir, db) = seeded_db("docs");

    let err = train(&db, "TRAIN QUANTIZER ON docs WITH (m=4, k=16, opq=true)")
        .expect_err("an unknown TRAIN parameter must be refused");

    assert!(matches!(err, Error::InvalidQuantizerConfig(_)), "{err:?}");
    let message = err.to_string();
    assert!(message.contains("'opq'"), "must name the key: {message}");
    assert!(
        message.contains("m, k, type, oversampling, sample, force"),
        "must list the supported keys: {message}"
    );
    assert!(
        db.get_vector_collection("docs")
            .unwrap()
            .config()
            .storage_mode
            != StorageMode::ProductQuantization,
        "a refused statement must not train anything"
    );
}

/// A near-miss of a real key fails loudly instead of leaving that parameter
/// at its default: `samples=200` is not `sample=200`.
#[test]
fn a_near_miss_of_a_documented_with_key_is_refused() {
    let (_dir, db) = seeded_db("docs");

    let err = train(&db, "TRAIN QUANTIZER ON docs WITH (m=4, k=16, samples=200)")
        .expect_err("a near-miss TRAIN parameter must be refused");

    assert!(err.to_string().contains("'samples'"), "{err}");
}

/// Positive control: every documented parameter is still accepted together.
#[test]
fn every_documented_with_key_is_accepted() {
    let (_dir, db) = seeded_db("docs");

    let results = train(
        &db,
        "TRAIN QUANTIZER ON docs WITH (m=4, k=16, type=opq, oversampling=4, sample=200, force=true)",
    )
    .expect("every documented TRAIN parameter must be accepted");

    let payload = results[0].point.payload.as_ref().unwrap();
    assert_eq!(payload["type"], serde_json::json!("opq"));
    assert_eq!(
        db.get_vector_collection("docs")
            .unwrap()
            .config()
            .storage_mode,
        StorageMode::ProductQuantization
    );
}

/// Flushes `db`, reopens it from `dir`, and returns the reopened database
/// with the ids its `docs` collection answers for a fixed query.
fn reopened_hits(dir: &tempfile::TempDir, db: Database) -> (Database, Vec<u64>) {
    assert_eq!(db.flush_all(), 0, "flush before reopen must succeed");
    drop(db);
    let db = Database::open(dir.path()).unwrap();
    let query: Vec<f32> = (0..16_u8).map(|d| f32::from(d) / 16.0).collect();
    let hits = db
        .resolve_writable_collection("docs")
        .unwrap()
        .search(&query, 10)
        .unwrap();
    let ids = hits.iter().map(|hit| hit.point.id).collect();
    (db, ids)
}

/// `codebook.pq` carries the whole quantizer, rotation included, so it is
/// the only PQ artifact. A `rotation.opq` an earlier version wrote beside
/// it is gone once the codebook is written again, and a reopen answers as a
/// collection that only ever trained the plain codebook does.
#[test]
fn retraining_plain_pq_leaves_no_rotation_file_behind() {
    let (dir, db) = seeded_db("docs");
    train(&db, "TRAIN QUANTIZER ON docs WITH (m=4, k=16, type=opq)").unwrap();
    let coll = db.resolve_writable_collection("docs").unwrap();
    let rotation_file = coll.data_path().join("rotation.opq");
    // The file an earlier version wrote beside the codebook of an OPQ run.
    coll.pq_quantizer_read()
        .as_ref()
        .expect("test: OPQ is trained")
        .save_rotation(coll.data_path())
        .unwrap();
    assert!(
        rotation_file.exists(),
        "test setup: a rotation file to retire"
    );
    drop(coll);

    let plain = "TRAIN QUANTIZER ON docs WITH (m=4, k=16, type=pq, force=true)";
    train(&db, plain).unwrap();
    assert!(
        !rotation_file.exists(),
        "writing the plain codebook must retire the rotation file"
    );
    let (db, hits) = reopened_hits(&dir, db);
    assert!(!rotation_file.exists(), "nothing writes it back");
    let rotated = db
        .resolve_writable_collection("docs")
        .unwrap()
        .pq_quantizer_read()
        .as_ref()
        .map(|pq| pq.rotation.is_some());
    assert_eq!(rotated, Some(false), "the plain codebook is restored");

    // Control: the same rows, trained with the plain codebook only.
    let (control_dir, control) = seeded_db("docs");
    train(&control, plain).unwrap();
    let (_control, control_hits) = reopened_hits(&control_dir, control);
    assert_eq!(hits, control_hits, "search answers from the plain codebook");
}
