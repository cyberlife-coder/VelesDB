//! Every log a collection appends to, by the same scenario: a write is
//! refused with the fault inside one log's append, later writes are
//! acknowledged, the process stops with no shutdown, and the next open
//! holds every acknowledged row, with its vector, its payload, its text,
//! its sparse vector and its edge. A refused row is nowhere
//! (`row_undo_tests.rs`), and the BM25 WAL refuses none.

use std::collections::BTreeMap;
use std::path::Path;

use crate::collection::graph::GraphEdge;
use crate::collection::types::Collection;
use crate::hook_guard::Armed;
use crate::index::sparse::SparseVector;
use crate::index::wal_framing::fault;
use crate::point::Point;
use crate::DistanceMetric;

/// The logs of a collection, by the name a fault is armed for, and whether
/// a store's writer puts a batch in it (`storage::append_log`).
const LOGS: [(&str, bool); 5] = [
    ("vector WAL", true),
    ("payload WAL", true),
    ("Edge WAL", false),
    ("BM25 WAL", false),
    ("sparse WAL", false),
];

fn row(id: u64) -> Point {
    let sparse: BTreeMap<String, SparseVector> =
        [(String::new(), SparseVector::new(vec![(7, 1.0)]))].into();
    let payload = serde_json::json!({ "title": "alpha", "n": id });
    let last = u16::try_from(id).map(f32::from).expect("test: a small id");
    let vector = vec![1.0, 0.0, 0.0, last];
    Point::with_sparse(id, vector, Some(payload), Some(sparse))
}

/// Writes row `id` and its edge to row 1, stopping at the first refusal.
fn write(collection: &Collection, id: u64) -> crate::error::Result<()> {
    collection.upsert([row(id)])?;
    collection.add_edge(GraphEdge::new(id, id, 1, "KNOWS")?)
}

/// Writes row 2 with a fault armed for `log`: refused, by all but the BM25
/// WAL, whose index follows the payloads.
fn write_the_faulty_row(log: &str, collection: &Collection) {
    let written = write(collection, 2);
    assert_eq!(written.is_ok(), log == "BM25 WAL", "{log}: {written:?}");
}

/// The rows acknowledged around the refused one, 2.
const ACKNOWLEDGED: [u64; 4] = [1, 3, 4, 5];

/// What the collection answers about the acknowledged rows, a line for each.
fn answers(collection: &Collection) -> Vec<String> {
    let texts = collection.text_search("alpha", 100).expect("test: text");
    let sparse = collection
        .sparse_indexes()
        .read()
        .get("")
        .map(|index| index.get_all_postings(7))
        .unwrap_or_default();
    let edges = collection.get_all_edges();
    ACKNOWLEDGED
        .into_iter()
        .map(|id| {
            let row = collection.get(&[id]).expect("test: read").pop().flatten();
            let row = row.map(|point| (point.vector, point.payload));
            let edge = edges.iter().any(|edge| edge.id() == id);
            let text = texts.iter().any(|hit| hit.point.id == id);
            let sparse = sparse.iter().any(|posting| posting.doc_id == id);
            format!("{id}: {row:?}, text {text}, sparse {sparse}, edge {edge}")
        })
        .collect()
}

fn crashed(dir: &Path) -> tempfile::TempDir {
    let copy = tempfile::tempdir().expect("test: tempdir");
    for entry in std::fs::read_dir(dir).expect("test: read dir") {
        let entry = entry.expect("test: entry");
        if entry.file_type().expect("test: type").is_file() {
            std::fs::copy(entry.path(), copy.path().join(entry.file_name())).expect("test: copy");
        }
    }
    copy
}

fn assert_later_rows_survive(log: &str, fault: impl FnOnce() -> Armed) {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection =
        Collection::create(dir.path().to_path_buf(), 4, DistanceMetric::Euclidean).expect("test");
    write(&collection, 1).expect("test: row 1");
    let armed = fault();
    write_the_faulty_row(log, &collection);
    drop(armed);
    for id in 3..=5 {
        write(&collection, id).expect("test: a later row");
    }

    let whole: Vec<String> = ACKNOWLEDGED
        .into_iter()
        .map(|id| {
            let held = Some((row(id).vector, row(id).payload));
            format!("{id}: {held:?}, text true, sparse true, edge true")
        })
        .collect();
    assert_eq!(answers(&collection), whole, "{log}: live");
    let copy = crashed(dir.path());
    let reopened = Collection::open(copy.path().to_path_buf()).expect("test: reopen");
    assert_eq!(answers(&reopened), whole, "{log}: reopened");
}

#[test]
fn a_write_one_log_refuses_hides_no_later_row_from_the_next_open() {
    for (log, batched) in LOGS {
        if batched {
            assert_later_rows_survive(log, || fault::fail_next_write(log));
        }
        assert_later_rows_survive(log, || fault::fail_next_flush_after(log, 9));
        assert_later_rows_survive(log, || fault::fail_next_fsync(log));
    }
}

/// The same with the power cut instead of the process stopped: what a
/// refused write's failed sync kept off the disk is no hole before the rows
/// acknowledged after it, and the refused row is on no disk either.
#[cfg(unix)]
#[test]
fn a_write_refused_at_its_sync_costs_no_later_row_at_a_power_cut() {
    for (log, _) in LOGS {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let path = dir.path().to_path_buf();
        let collection = Collection::create(path, 4, DistanceMetric::Euclidean).expect("test");
        write(&collection, 1).expect("test: row 1");
        let disk = crate::storage::power_cut_hooks::watch(dir.path());
        let armed = fault::fail_next_fsync(log);
        write_the_faulty_row(log, &collection);
        drop(armed);
        for id in 3..=5 {
            write(&collection, id).expect("test: a later row");
        }
        let live = answers(&collection);
        assert!(
            live.iter().all(|row| !row.contains("None")),
            "{log}: {live:?}"
        );
        let cut = disk.now();
        let reopened = Collection::open(cut.path().to_path_buf()).expect("test: reopen");
        assert_eq!(answers(&reopened), live, "{log}: after the cut");
    }
}
