//! The one replay rule of a collection's WALs — `edges.wal`, `bm25.wal`, a
//! sparse index's WAL (`index::wal_framing::replay_frames`): of the frames
//! that carry a CRC, only a last one cut short, ending the file in zero
//! bytes or failing its CRC is a torn tail, cut off once kept
//! (`wal_zero_tail_tests`). Any other whole frame that is no entry is
//! corruption, and an acknowledged entry may follow it: no open cuts or
//! skips it. The edge and BM25 WALs fail the open, naming the file and the
//! offset, with nothing changed; a sparse index is moved aside whole, as any
//! of its files that does not decode.
//!
//! Each test writes a whole frame that is no entry — an unknown opcode,
//! with an id's body — and a valid frame behind it.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

use crate::collection::graph::{GraphEdge, GraphSchema};
use crate::collection::types::Collection;
use crate::index::sparse::SparseVector;
use crate::index::wal_framing::frame;
use crate::point::Point;
use crate::DistanceMetric;

/// The body of a whole frame — opcode 0x7f, 8 bytes — that no WAL of a
/// collection writes.
const NOT_AN_ENTRY: [u8; 9] = [0x7f, 1, 0, 0, 0, 0, 0, 0, 0];

/// A whole, valid frame of the three WALs: opcode 0x02 — an edge's, a
/// document's, a sparse vector's removal — of id 1.
const REMOVE_1: [u8; 13] = [9, 0, 0, 0, 0x02, 1, 0, 0, 0, 0, 0, 0, 0];

fn append(file: &Path, bytes: &[u8]) {
    let mut wal = std::fs::OpenOptions::new()
        .append(true)
        .open(file)
        .expect("test: the WAL is there");
    wal.write_all(bytes).expect("test: append");
}

fn len(file: &Path) -> u64 {
    std::fs::metadata(file).map_or(0, |m| m.len())
}

/// The names in `dir` starting with `start`.
fn named(dir: &Path, start: &str) -> usize {
    std::fs::read_dir(dir)
        .expect("test: dir")
        .filter(|entry| {
            entry
                .as_ref()
                .is_ok_and(|e| e.file_name().to_string_lossy().starts_with(start))
        })
        .count()
}

/// Writes the frame that is no entry, then `REMOVE_1`, at the end of
/// `wal`, and returns the offset of the first.
fn corrupt(wal: &Path) -> u64 {
    let offset = len(wal);
    append(wal, &frame(&NOT_AN_ENTRY).expect("test: a frame"));
    append(wal, &REMOVE_1);
    offset
}

/// Asserts an open of `dir` is refused, naming `file` and `offset`, and
/// that `wal` is as it was, nothing of it kept beside it.
fn assert_open_refused(dir: &Path, wal: &Path, offset: u64) {
    let before = len(wal);
    let Err(refused) = Collection::open(dir.to_path_buf()) else {
        panic!("the open read past a whole frame that is no entry");
    };
    let message = refused.to_string();
    let file = wal.file_name().expect("test: name").to_string_lossy();
    assert!(message.contains(file.as_ref()), "names the file: {message}");
    assert!(
        message.contains(&format!("offset {offset}")),
        "names the offset: {message}"
    );
    assert_eq!(len(wal), before, "nothing is cut");
    assert_eq!(named(dir, &format!("{file}.unreadable-")), 0, "or moved");
}

#[test]
fn an_edge_wal_with_a_whole_frame_that_is_no_entry_refuses_the_open() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let graph = Collection::create_graph_collection(
        dir.path().to_path_buf(),
        "kg",
        GraphSchema::schemaless(),
        None,
        DistanceMetric::Cosine,
    )
    .expect("test: graph");
    for id in 1..=2 {
        graph
            .store_node_payload(id, &serde_json::json!({}))
            .expect("test: node");
    }
    graph
        .add_edge(GraphEdge::new(1, 1, 2, "KNOWS").expect("test: edge"))
        .expect("test: edge 1");
    drop(graph);
    let wal = dir.path().join("edges.wal");
    let offset = corrupt(&wal);

    assert_open_refused(dir.path(), &wal, offset);
}

#[test]
fn a_bm25_wal_with_a_whole_frame_that_is_no_entry_refuses_the_open() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = Collection::create(dir.path().to_path_buf(), 4, DistanceMetric::Cosine)
        .expect("test: create");
    let document = |id: u64, text: &str| {
        Point::new(
            id,
            vec![0.1, 0.2, 0.3, 0.4],
            Some(serde_json::json!({ "content": text })),
        )
    };
    collection
        .upsert([document(1, "alpha")])
        .expect("test: upsert");
    // The WAL is replayed on a BM25 snapshot.
    collection.flush_full().expect("test: BM25 snapshot");
    collection
        .upsert([document(2, "beta")])
        .expect("test: upsert");
    drop(collection);
    let wal = dir.path().join("bm25.wal");
    let offset = corrupt(&wal);

    assert_open_refused(dir.path(), &wal, offset);
}

/// The sparse index is moved aside whole, its WAL with it, every byte
/// kept: the open does not cut the frame and the delete behind it. It used
/// to read the frame as a torn tail and cut both off.
#[test]
fn a_sparse_wal_with_a_whole_frame_that_is_no_entry_moves_the_index_aside() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = Collection::create(dir.path().to_path_buf(), 4, DistanceMetric::Cosine)
        .expect("test: create");
    let sparse: BTreeMap<String, SparseVector> =
        [(String::new(), SparseVector::new(vec![(7, 1.0)]))].into();
    collection
        .upsert([Point::with_sparse(
            1,
            vec![0.1, 0.2, 0.3, 0.4],
            None,
            Some(sparse),
        )])
        .expect("test: upsert");
    drop(collection);
    let wal = dir.path().join("sparse.wal");
    corrupt(&wal);
    let whole = len(&wal);

    let reopened = Collection::open(dir.path().to_path_buf()).expect("test: reopen");
    assert!(
        reopened.sparse_indexes().read().get("").is_none(),
        "the index is not loaded"
    );
    let kept: Vec<_> = std::fs::read_dir(dir.path())
        .expect("test: dir")
        .filter_map(std::result::Result::ok)
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("sparse.wal.unreadable-")
        })
        .collect();
    assert_eq!(kept.len(), 1, "the WAL is moved aside");
    assert_eq!(len(&kept[0].path()), whole, "whole");
}
