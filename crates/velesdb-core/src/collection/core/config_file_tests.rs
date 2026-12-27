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
