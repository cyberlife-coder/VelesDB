//! What tells a row that changed since it was read from one that did not,
//! where a statement cannot show it: a place of the log used twice, and a
//! payload refused once it is computed again.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use serde_json::{json, Map, Value};

use super::{RowSelection, READ_AT_ONCE};
use crate::collection::core::row_reads::UnreadRow;
use crate::collection::core::write_hooks::{pause_after_row_stores, pause_before_text_wal};
use crate::collection::types::Collection;
use crate::error::Error;
use crate::index::sparse::SparseVector;
use crate::index::wal_framing::fault;
use crate::storage::{LogPayloadStorage, PayloadStorage};
use crate::{DistanceMetric, Point};

fn collection() -> (tempfile::TempDir, Arc<Collection>) {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let path = dir.path().join("docs");
    let docs = Collection::create(path, 2, DistanceMetric::Euclidean).expect("test: create");
    (dir, Arc::new(docs))
}

fn payload(collection: &Collection, id: u64) -> Option<Value> {
    collection.get(&[id]).pop().flatten()?.payload
}

/// Runs `other` on a thread of its own, to its end.
fn elsewhere<T: Send + 'static>(
    collection: &Arc<Collection>,
    other: impl FnOnce(&Collection) -> T + Send + 'static,
) -> T {
    let collection = Arc::clone(collection);
    let other = std::thread::spawn(move || other(&collection));
    other.join().expect("test: the other thread")
}

#[test]
fn a_version_changes_with_each_write_and_when_one_is_taken_back() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let mut payloads = LogPayloadStorage::new(dir.path()).expect("test: storage");
    let none = payloads.version_of(1);
    assert!(!none.is_stored());
    let (before, start) = (payloads.positions(&[1]), payloads.log_place());
    payloads.store(1, &json!({ "v": 1 })).expect("test: first");
    let (first, place) = (payloads.version_of(1), payloads.positions(&[1]));
    assert!(first.is_stored());
    assert_eq!(first, payloads.version_of(1), "nothing was written");
    let appended = [start..payloads.log_place()];
    payloads.put_back(&before, &appended).expect("test: back");
    payloads.store(1, &json!({ "v": 2 })).expect("test: second");

    assert_eq!(payloads.positions(&[1]), place, "the place is used again");
    assert_ne!(payloads.version_of(1), first);
    assert_ne!(payloads.version_of(1), none);
}

/// A sparse log refuses a write once its row can be read; the next write
/// lands where the refused one was.
#[test]
fn a_row_read_from_a_refused_write_is_not_taken_for_the_next_one() {
    let (_dir, docs) = collection();
    let seen = Arc::new(Mutex::new(None));
    let reading = pause_after_row_stores({
        let (docs, seen) = (Arc::clone(&docs), Arc::clone(&seen));
        move || {
            let read = elsewhere(&docs, |docs| docs.see_row(1).expect("test: read"));
            *seen.lock().expect("test: lock") = read;
        }
    });
    let refusal = fault::fail_next_fsync("sparse WAL");
    let sparse = BTreeMap::from([(String::new(), SparseVector::new(vec![(7, 1.0)]))]);
    let refused = Point::with_sparse(1, vec![1.0, 0.0], Some(json!({ "v": 1 })), Some(sparse));
    assert!(docs.upsert([refused]).is_err());
    drop((reading, refusal));
    let next = Point::new(1, vec![1.0, 0.0], Some(json!({ "v": 2 })));
    docs.upsert([next]).expect("test: the next write");

    let seen = seen.lock().expect("test: lock").take();
    let seen = seen.expect("test: the row was readable");
    assert_eq!(seen.payload(), Some(&json!({ "v": 1 })));
    let replaced = docs.replace_seen(seen, json!({ "v": 1, "late": true }));
    assert!(!replaced.expect("test: nothing to refuse"));
    assert_eq!(payload(&docs, 1), Some(json!({ "v": 2 })));
}

/// A payload is checked each time it is computed: what two writes add up to
/// may be over the limit neither of them was.
#[test]
fn a_change_over_the_limit_once_computed_again_writes_nothing() {
    let (_dir, docs) = collection();
    let mut limits = docs.runtime_limits();
    limits.max_payload_size = 60;
    docs.set_runtime_limits(limits);
    docs.upsert([Point::new(1, vec![1.0, 0.0], Some(json!({ "n": 1 })))])
        .expect("test: row 1");
    let words = |field: &str| Map::from_iter([(field.to_owned(), json!("x".repeat(25)))]);
    let other = words("other");
    let crossing = pause_before_text_wal({
        let docs = Arc::clone(&docs);
        move || {
            let written = elsewhere(&docs, move |docs| {
                docs.set_row_fields(&RowSelection::one(1), &other)
            });
            assert!(written.expect("test: the other write"));
        }
    });

    let refused = docs.set_row_fields(&RowSelection::one(1), &words("mine"));

    drop(crossing);
    assert!(
        matches!(refused, Err(Error::GuardRail { .. })),
        "{refused:?}"
    );
    let other = json!({ "n": 1, "other": "x".repeat(25) });
    assert_eq!(payload(&docs, 1), Some(other));
}

/// The rows `0..count`, each `{"n": 0}`.
fn rows(count: u64) -> (tempfile::TempDir, Arc<Collection>) {
    let (dir, docs) = collection();
    let row = |id| Point::new(id, vec![1.0, 0.0], Some(json!({ "n": 0 })));
    docs.upsert((0..count).map(row)).expect("test: rows");
    (dir, docs)
}

/// Stores `changed` with a thread of its own; whether it was done in time.
fn stored_beside(docs: &Arc<Collection>, changed: Vec<Point>) -> bool {
    let (done, stored) = std::sync::mpsc::channel();
    let docs = Arc::clone(docs);
    std::thread::spawn(move || done.send(docs.upsert(changed).is_ok()));
    let in_time = std::time::Duration::from_secs(20);
    stored.recv_timeout(in_time).unwrap_or(false)
}

/// A write waits for a part of a selection, not for all of it: none of it is judged
/// while the store is held.
#[test]
fn a_selection_judges_its_rows_with_the_store_released() {
    let (_dir, docs) = rows(3);
    let judged = std::cell::Cell::new(0);
    let keeps = |_, _: Option<&Value>| {
        if judged.replace(judged.get() + 1) == 0 {
            let other = Point::new(9, vec![1.0, 0.0], None);
            assert!(stored_beside(&docs, vec![other]), "the store is held");
        }
        false
    };
    let selection = RowSelection::among(vec![0, 1, 2], keeps, UnreadRow::Fails);
    let deleted = docs.delete_selected(&selection).expect("test: none");
    assert!(deleted.is_empty());
    assert_eq!(judged.get(), 3);
}

/// Two rows, far apart, are changed by one write once the selection began. It reads both
/// as they were, though one of them had not been read yet.
#[test]
fn a_selection_reads_its_rows_as_they_were_when_it_began() {
    let far = 2 * READ_AT_ONCE as u64;
    let (_dir, docs) = rows(far + 1);
    let began = std::cell::Cell::new(false);
    let keeps = |_, payload: Option<&Value>| {
        if !began.replace(true) {
            let changed = |id| Point::new(id, vec![1.0, 0.0], Some(json!({ "n": 1 })));
            assert!(stored_beside(&docs, vec![changed(0), changed(far)]));
        }
        payload == Some(&json!({ "n": 1 }))
    };
    let selection = RowSelection::among((0..=far).collect(), keeps, UnreadRow::Fails);
    let deleted = docs.delete_selected(&selection).expect("test: none");
    assert_eq!(deleted, Vec::<u64>::new());
    assert_eq!(docs.len() as u64, far + 1);
}

/// The place of a payload taken back holds another: the version names what the id holds
/// now.
#[test]
fn a_version_taken_back_reads_what_its_id_holds_now() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let mut payloads = LogPayloadStorage::new(dir.path()).expect("test: storage");
    payloads.store(1, &json!({ "v": 0 })).expect("test: kept");
    let (kept, before) = (payloads.version_of(1), payloads.positions(&[1]));
    let start = payloads.log_place();
    payloads.store(1, &json!({ "v": 1 })).expect("test: first");
    let read = |payloads: &LogPayloadStorage, version| {
        let stored = payloads.stored_version(1, version).expect("test: read");
        stored.expect("test: stored").decoded().expect("test: JSON")
    };
    assert_eq!(read(&payloads, kept), json!({ "v": 0 }));

    let refused = payloads.version_of(1);
    let appended = [start..payloads.log_place()];
    payloads.put_back(&before, &appended).expect("test: back");
    payloads.store(2, &json!({ "v": 2 })).expect("test: other");
    assert_eq!(read(&payloads, refused), json!({ "v": 0 }));
}
