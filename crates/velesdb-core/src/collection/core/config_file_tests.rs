//! `config.json`, `vectors.idx` and the payload snapshot are replaced while
//! other threads replace them: every write succeeds, a reader never finds
//! an empty or partial file, and the last one written is the newest state.

use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::Value;

use crate::collection::types::Collection;
use crate::point::Point;
use crate::storage::VectorStorage;
use crate::DistanceMetric;

const WRITERS: usize = 4;
const ROUNDS: usize = 40;

fn field(writer: usize, round: usize) -> String {
    format!("f{writer}_{round}")
}

/// The fields `config.json` lists as indexed, whole at any moment.
fn indexed_on_disk(dir: &std::path::Path) -> Vec<String> {
    let text = std::fs::read_to_string(dir.join("config.json")).expect("test: always there");
    let config: Value = serde_json::from_str(&text).expect("test: always whole");
    let fields = config["indexed_fields"].as_array().expect("test: a list");
    let name = |field: &Value| field.as_str().expect("test: a name").to_owned();
    fields.iter().map(name).collect()
}

#[test]
fn concurrent_index_changes_and_flushes_replace_whole_files_newest_last() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let path = dir.path().join("docs");
    let coll = Collection::create(path.clone(), 2, DistanceMetric::Euclidean).expect("test: docs");
    coll.upsert([Point::without_payload(1, vec![1.0, 0.0])])
        .expect("test: a row");
    coll.create_index("base").expect("test: an index");
    let done = AtomicBool::new(false);

    std::thread::scope(|scope| {
        let reader = scope.spawn(|| {
            while !done.load(Ordering::Relaxed) {
                assert!(indexed_on_disk(&path).contains(&"base".to_owned()));
            }
        });
        let writers: Vec<_> = (0..WRITERS)
            .map(|writer| {
                let (coll, path) = (&coll, &path);
                scope.spawn(move || {
                    for round in 0..ROUNDS {
                        let name = field(writer, round);
                        coll.create_index(&name).expect("the config is saved");
                        // Saved states follow each other: this one, or a
                        // newer one, is on the disk from here on.
                        assert!(indexed_on_disk(path).contains(&name), "{name} is lost");
                        coll.flush_full().expect("a flush beside others");
                    }
                })
            })
            .collect();
        let written: Vec<_> = writers
            .into_iter()
            .map(std::thread::ScopedJoinHandle::join)
            .collect();
        done.store(true, Ordering::Relaxed);
        reader.join().expect("no reader finds a partial file");
        for writer in written {
            writer.expect("no writer fails, or loses its state");
        }
    });

    drop(coll);
    let reopened = Collection::open(path).expect("test: reopened");
    assert_eq!(reopened.config().indexed_fields.len(), WRITERS * ROUNDS + 1);
    assert_eq!(reopened.storage.vector_storage.read().len(), 1);
}

/// `config.json` made one no save can replace: a directory with a file in it.
fn refuse_saves(dir: &std::path::Path) {
    let config = dir.join("config.json");
    std::fs::remove_file(&config).expect("test: config.json");
    std::fs::create_dir(&config).expect("test: in its place");
    std::fs::write(config.join("held"), b"").expect("test: not empty");
}

/// The creations of one field at once, none of which can be recorded: one
/// answered success for the index another was about to take back.
#[test]
fn no_creation_of_an_index_succeeds_when_none_can_be_recorded() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let path = dir.path().join("docs");
    let coll = Collection::create(path.clone(), 2, DistanceMetric::Euclidean).expect("test: docs");
    refuse_saves(&path);

    for round in 0..ROUNDS {
        let name = field(0, round);
        let start = std::sync::Barrier::new(WRITERS);
        let create = || {
            start.wait();
            coll.create_index(&name).is_err()
        };
        let refused: Vec<bool> = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..WRITERS).map(|_| scope.spawn(create)).collect();
            let refused = threads.into_iter().map(std::thread::ScopedJoinHandle::join);
            refused.map(|one| one.expect("test: no panic")).collect()
        });
        assert_eq!(refused, [true; WRITERS], "{name}");
        assert!(!coll.has_secondary_index(&name), "{name}");
    }
}

/// A change that cannot be saved is not made: what is in force is what the
/// next open reads.
#[test]
fn a_setting_that_cannot_be_saved_is_not_in_force() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let path = dir.path().join("docs");
    let coll = Collection::create(path.clone(), 2, DistanceMetric::Euclidean).expect("test: docs");
    let before = coll.config();
    refuse_saves(&path);

    coll.apply_advanced_config(Some(Some(7)), Some(None), Some(None))
        .expect_err("test: not saved");

    let after = coll.config();
    assert_eq!(
        after.pq_rescore_oversampling,
        before.pq_rescore_oversampling
    );
}
