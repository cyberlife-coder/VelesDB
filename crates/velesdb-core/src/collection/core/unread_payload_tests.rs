//! A payload that is there and cannot be read is not an absent one: what
//! would have been written or built without it fails, and leaves things as
//! they were (`row_reads.rs`).

use std::path::Path;

use serde_json::{json, Value};

use super::write_hooks::pause_between_row_stores;
use crate::collection::graph::GraphSchema;
use crate::collection::types::Collection;
use crate::error::{Error, Result};
use crate::hook_guard::Armed;
use crate::index::wal_framing;
use crate::index::JsonValue;
use crate::point::Point;
use crate::storage::presence::fault;
use crate::storage::VECTOR_LOG;
use crate::DistanceMetric;

/// The next payload this thread reads for a write or an index fails.
fn unread() -> Armed {
    fault::at_the_next_look("a payload")
}

fn refused<T>(answer: Result<T>) {
    match answer {
        Err(Error::Io(_)) => {}
        Err(other) => panic!("test: not the I/O error: {other}"),
        Ok(_) => panic!("test: went on without the payload"),
    }
}

fn payload(tag: &str) -> Value {
    json!({ "tag": tag, "text": tag, "_labels": [tag] })
}

fn row(id: u64, tag: &str) -> Point {
    Point::new(id, vec![1.0, 0.0], Some(payload(tag)))
}

/// Rows 1 to 3, tagged "old".
fn vectors(path: &Path) -> Collection {
    let docs = Collection::create(path.to_path_buf(), 2, DistanceMetric::Cosine)
        .expect("test: collection");
    docs.upsert((1..=3).map(|id| row(id, "old")))
        .expect("test: rows");
    docs
}

/// The ids the index of `tag` holds under `tag`, sorted.
fn tagged(docs: &Collection, tag: &str) -> Vec<u64> {
    let key = JsonValue::String(tag.to_owned());
    let mut ids = docs
        .secondary_index_lookup("tag", &key)
        .expect("test: the index is there");
    ids.sort_unstable();
    ids
}

fn labelled(docs: &Collection, label: &str) -> usize {
    let labels = docs.graph.label_index.read();
    labels
        .lookup(label)
        .map_or(0, |ids| usize::try_from(ids.len()).expect("test: few"))
}

fn found(docs: &Collection, word: &str) -> usize {
    docs.text_search(word, 10).expect("test: text search").len()
}

#[test]
fn a_create_index_that_cannot_read_a_payload_creates_none() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let docs = vectors(dir.path());

    let fault = unread();
    refused(docs.create_index("tag"));
    drop(fault);

    assert!(!docs.has_secondary_index("tag"));
    assert!(docs.config().indexed_fields.is_empty());
    docs.create_index("tag").expect("test: the payloads read");
    assert_eq!(tagged(&docs, "old"), [1, 2, 3]);
}

#[test]
fn a_create_index_again_that_cannot_read_a_payload_keeps_the_index() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let docs = vectors(dir.path());
    docs.create_index("tag").expect("test: index");

    let fault = unread();
    refused(docs.create_index("tag"));
    drop(fault);

    assert_eq!(tagged(&docs, "old"), [1, 2, 3]);
    assert!(docs.config().indexed_fields.contains("tag"));
}

/// An open builds the label index, the text index and each secondary index
/// from the payloads: none is built without one of them.
#[test]
fn an_open_that_cannot_read_a_payload_is_refused_at_every_index() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let docs = vectors(dir.path());
    docs.create_index("tag").expect("test: index");
    docs.flush_full().expect("test: flush");
    drop(docs);

    let reads = 3 * 3;
    for after in 0..reads {
        // Without its marker the text index is built from the payloads too.
        let _ = std::fs::remove_file(dir.path().join("bm25.coverage"));
        let fault = fault::at_a_look_after("a payload", after);
        assert!(
            Collection::open(dir.path().to_path_buf()).is_err(),
            "opened without the payload of read {after}"
        );
        drop(fault);
    }
    let docs = Collection::open(dir.path().to_path_buf()).expect("test: open");
    assert_eq!(tagged(&docs, "old"), [1, 2, 3]);
}

/// Every write that replaces a payload reads the one before it, whose
/// labels, properties and text the indexes hold.
#[test]
fn a_write_that_cannot_read_what_it_replaces_changes_nothing() {
    type Write = fn(&Collection) -> Result<()>;
    let writes: [(&str, Write); 5] = [
        ("upsert", |docs| docs.upsert([row(1, "new")])),
        ("upsert_bulk", |docs| {
            docs.upsert_bulk(&[row(1, "new")]).map(drop)
        }),
        ("upsert_metadata", |docs| {
            docs.upsert_metadata([Point::metadata_only(1, payload("new"))])
        }),
        ("store_node_payload", |docs| {
            docs.store_node_payload(1, &payload("new"))
        }),
        ("delete", |docs| docs.delete(&[1])),
    ];
    for (name, write) in writes {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let docs = vectors(dir.path());
        docs.create_index("tag").expect("test: index");

        let fault = unread();
        refused(write(&docs));
        drop(fault);

        let rows = docs.get(&[1]);
        let kept = rows[0].as_ref().and_then(|row| row.payload.clone());
        assert_eq!(kept, Some(payload("old")), "{name}: the row");
        assert_eq!(tagged(&docs, "old"), [1, 2, 3], "{name}: secondary");
        assert_eq!(labelled(&docs, "old"), 3, "{name}: labels");
        assert_eq!(found(&docs, "old"), 3, "{name}: text");

        write(&docs).unwrap_or_else(|error| panic!("test: {name} again: {error}"));
        assert_eq!(tagged(&docs, "old"), [2, 3], "{name}: secondary after");
        assert_eq!(labelled(&docs, "old"), 2, "{name}: labels after");
        assert_eq!(found(&docs, "old"), 2, "{name}: text after");
    }
}

/// A delete reads the payloads twice: for the histograms, then under its
/// guards for the indexes.
#[test]
fn a_delete_that_cannot_read_a_payload_removes_nothing() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let graph = Collection::create_graph_collection(
        dir.path().join("kg"),
        "kg",
        GraphSchema::schemaless(),
        None,
        DistanceMetric::Cosine,
    )
    .expect("test: graph");
    let rows =
        Collection::create_metadata_only(dir.path().join("rows"), "rows").expect("test: metadata");
    for id in 1..=2 {
        graph
            .store_node_payload(id, &payload("old"))
            .expect("test: node");
    }
    rows.upsert_metadata((1..=2).map(|id| Point::metadata_only(id, payload("old"))))
        .expect("test: rows");

    for collection in [&graph, &rows] {
        for after in 0..4 {
            let fault = fault::at_a_look_after("a payload", after);
            refused(collection.delete(&[1, 2]));
            drop(fault);
            assert_eq!(collection.len(), 2, "at read {after}");
            assert_eq!(labelled(collection, "old"), 2, "at read {after}");
        }
        collection.delete(&[1, 2]).expect("test: delete");
        assert_eq!(labelled(collection, "old"), 0);
    }
}

/// A refused write is taken back from the payload store whatever a read of
/// what it had stored answers.
#[test]
fn a_refused_write_is_taken_back_though_its_payload_cannot_be_read() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let docs = vectors(dir.path());
    let armed = std::rc::Rc::new(std::cell::RefCell::new(None));
    let in_hook = std::rc::Rc::clone(&armed);

    let hook = pause_between_row_stores(move || *in_hook.borrow_mut() = Some(unread()));
    let log = wal_framing::fault::fail_next_fsync(VECTOR_LOG);
    docs.upsert([row(1, "new"), row(2, "new")])
        .expect_err("test: the vector log refuses");
    drop((hook, log));
    drop(armed.borrow_mut().take().expect("test: the hook ran"));

    let stored = docs.get(&[1, 2]);
    for row in stored.iter().flatten() {
        assert_eq!(row.payload, Some(payload("old")), "row {}", row.id);
    }
    assert_eq!(labelled(&docs, "new"), 1, "only the one that was not read");
    assert_eq!(labelled(&docs, "old"), 3);
}

#[test]
fn an_analyze_that_cannot_read_a_payload_fails() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let docs = vectors(dir.path());

    for after in [0, 3] {
        let fault = fault::at_a_look_after("a payload", after);
        refused(docs.analyze());
        drop(fault);
    }
}

/// `get` answers a reader; `try_get` answers a caller that writes the row
/// back, whole or not at all.
#[test]
fn try_get_returns_the_error_of_a_payload() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let docs = vectors(dir.path());

    let fault = unread();
    refused(docs.try_get(&[1]));
    drop(fault);

    let rows = docs.try_get(&[1, 9]).expect("test: read");
    let read = rows[0].as_ref().expect("test: row 1");
    assert_eq!(read.payload, Some(payload("old")));
    assert!(rows[1].is_none());
}

/// A payload whose bytes do not decode is not one the system cannot read:
/// the row can still be written over and deleted.
#[test]
fn a_payload_that_does_not_decode_can_be_replaced() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let docs = vectors(dir.path());
    let log = dir.path().join("payloads.log");
    let mut bytes = std::fs::read(&log).expect("test: log");
    let at = bytes
        .windows(3)
        .position(|w| w == b"old")
        .expect("test: the first payload");
    bytes[at] = b'\x01';
    std::fs::write(&log, bytes).expect("test: damage");

    docs.create_index("tag").expect("test: index without it");
    assert_eq!(tagged(&docs, "old"), [2, 3]);
    docs.try_get(&[1])
        .expect_err("test: nothing to write back is returned");
    docs.upsert([row(1, "new")]).expect("test: replaced");
    assert_eq!(tagged(&docs, "new"), [1]);
}
