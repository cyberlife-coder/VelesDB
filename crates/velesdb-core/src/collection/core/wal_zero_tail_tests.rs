//! A last entry of a collection's length-framed WAL — `edges.wal`,
//! `bm25.wal`, a sparse index's WAL — whole by its length, its bytes zeros
//! from some offset to the end of the file, is what a crash leaves of an
//! append whose length reached the disk before its last bytes did: a torn
//! tail (`index::wal_framing::replay_frames`). The open replays every entry
//! before it, keeps it beside the file and cuts it off. It used to fail the
//! open (`edges.wal`, `bm25.wal`) or move a sparse index aside, as a whole
//! entry that is no entry.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

use crate::collection::graph::{GraphEdge, GraphSchema};
use crate::collection::types::Collection;
use crate::index::sparse::SparseVector;
use crate::point::Point;
use crate::DistanceMetric;

/// A last frame whose length and first `written` body bytes reached the
/// disk: `body` with zeros from `written` on.
fn torn(body: &[u8], written: usize) -> Vec<u8> {
    let declared = u32::try_from(body.len()).expect("test: small");
    let mut frame = declared.to_le_bytes().to_vec();
    frame.extend_from_slice(&body[..written]);
    frame.resize(4 + body.len(), 0);
    frame
}

/// An add entry of `edges.wal` (PROBE_B's).
fn edge_add_body() -> Vec<u8> {
    let mut body = vec![0x01];
    body.extend_from_slice(br#"{"id":2,"source":2,"target":3,"label":"KNOWS","properties":{}}"#);
    body
}

/// A body of some entry: an opcode, then non-zero bytes.
fn some_body() -> Vec<u8> {
    let mut body = vec![0x01];
    body.extend(std::iter::repeat_n(0xAB, 40));
    body
}

fn append(file: &Path, bytes: &[u8]) {
    std::fs::OpenOptions::new()
        .append(true)
        .open(file)
        .expect("test: the WAL is there")
        .write_all(bytes)
        .expect("test: append");
}

fn len(file: &Path) -> u64 {
    std::fs::metadata(file).map_or(0, |m| m.len())
}

/// The files beside `wal` holding what an open cut off it.
fn kept_beside(wal: &Path) -> Vec<std::path::PathBuf> {
    let start = format!(
        "{}.unreadable-",
        wal.file_name().expect("test: name").to_string_lossy()
    );
    std::fs::read_dir(wal.parent().expect("test: dir"))
        .expect("test: dir")
        .filter_map(std::result::Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with(&start))
        .map(|e| e.path())
        .collect()
}

/// Appends `frame` to `wal`, opens `dir`, and asserts the open cut the
/// frame off, keeping it beside the WAL; returns the opened collection.
fn open_cuts(dir: &Path, wal: &Path, frame: &[u8]) -> Collection {
    let before = len(wal);
    append(wal, frame);
    let opened = Collection::open(dir.to_path_buf())
        .unwrap_or_else(|e| panic!("a torn tail fails no open: {e}"));
    assert_eq!(len(wal), before, "the torn entry is cut off");
    let kept = kept_beside(wal);
    assert_eq!(kept.len(), 1, "and kept beside the WAL");
    assert_eq!(std::fs::read(&kept[0]).expect("test: kept"), frame);
    opened
}

fn graph(dir: &Path) {
    let graph = Collection::create_graph_collection(
        dir.to_path_buf(),
        "kg",
        GraphSchema::schemaless(),
        None,
        DistanceMetric::Cosine,
    )
    .expect("test: graph");
    for id in 1..=3 {
        graph
            .store_node_payload(id, &serde_json::json!({}))
            .expect("test: node");
    }
    graph
        .add_edge(GraphEdge::new(1, 1, 2, "KNOWS").expect("test: edge"))
        .expect("test: edge 1");
}

/// Every boundary of the zeros: from the body's first byte, from its
/// middle (PROBE_B), at its last byte alone.
#[test]
fn an_edge_wal_whose_last_entry_ends_in_zeros_opens_without_it() {
    let body = edge_add_body();
    for written in [0, 11, body.len() - 1] {
        let dir = tempfile::tempdir().expect("test: tempdir");
        graph(dir.path());
        let wal = dir.path().join("edges.wal");
        let opened = open_cuts(dir.path(), &wal, &torn(&body, written));
        assert_eq!(
            opened.get_all_edges().len(),
            1,
            "the edge before it is read"
        );
        opened
            .add_edge(GraphEdge::new(3, 2, 3, "KNOWS").expect("test: edge"))
            .expect("test: edge 3");
        drop(opened);
        let reopened = Collection::open(dir.path().to_path_buf()).expect("test: reopen");
        assert_eq!(
            reopened.get_all_edges().len(),
            2,
            "the next append is read back"
        );
    }
}

#[test]
fn a_bm25_wal_whose_last_entry_ends_in_zeros_opens_without_it() {
    let body = some_body();
    for written in [0, 11, body.len() - 1] {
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
        collection.flush_full().expect("test: BM25 snapshot");
        collection
            .upsert([document(2, "beta")])
            .expect("test: upsert");
        drop(collection);
        let wal = dir.path().join("bm25.wal");
        let opened = open_cuts(dir.path(), &wal, &torn(&body, written));
        let found = opened.text_search("beta", 5).expect("test: search");
        assert_eq!(
            found.first().map(|r| r.point.id),
            Some(2),
            "the entry before it is read"
        );
    }
}

#[test]
fn a_sparse_wal_whose_last_entry_ends_in_zeros_opens_without_it() {
    let body = some_body();
    for written in [0, 11, body.len() - 1] {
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
        let opened = open_cuts(dir.path(), &wal, &torn(&body, written));
        let doc_count = opened
            .sparse_indexes()
            .read()
            .get("")
            .expect("the index is not moved aside")
            .doc_count();
        assert_eq!(doc_count, 1, "the entry before it is read");
    }
}

/// A whole last frame with its CRC that is no entry and does not end in
/// zeros stays corruption: the edge WAL's open is refused, nothing cut.
#[test]
fn an_edge_wal_whose_last_entry_is_whole_and_not_zero_ended_refuses_the_open() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    graph(dir.path());
    let wal = dir.path().join("edges.wal");
    let frame = crate::index::wal_framing::frame(&some_body()).expect("test: a frame");
    let before = len(&wal);
    append(&wal, &frame);
    let Err(refused) = Collection::open(dir.path().to_path_buf()) else {
        panic!("corruption");
    };
    assert!(
        refused.to_string().contains(&format!("offset {before}")),
        "names the entry: {refused}"
    );
    assert_eq!(len(&wal), before + frame.len() as u64, "nothing is cut");
    assert!(kept_beside(&wal).is_empty(), "or kept");
}
