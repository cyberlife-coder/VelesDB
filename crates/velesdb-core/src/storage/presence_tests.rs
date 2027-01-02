//! A file that is there and cannot be looked at is an error of the open or
//! the flush that looks, which changes nothing: the next open, with the
//! file readable again, holds every row.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::presence::{self, fault};
use super::wal_cursor::{WalCursor, WalPosition};
use super::wal_cursor_reader::LogWalCursor;
use super::{LogPayloadStorage, MmapStorage, PayloadStorage, VectorStorage};
use crate::collection::graph::GraphEdge;
use crate::{Database, DistanceMetric, Point};

const ROWS: u64 = 8;

/// A collection `docs` of [`ROWS`] rows, an edge and an indexed field: the
/// first half in its flushed files, the rest in its logs alone.
fn docs(data: &Path) {
    let db = Database::open(data).expect("test: open");
    db.create_collection("docs", 2, DistanceMetric::Euclidean)
        .expect("test: create");
    let docs = db.get_vector_collection("docs").expect("test: docs");
    let row = |id: u64| {
        let x = u8::try_from(id).map(f32::from).expect("test: a small id");
        Point::new(id, vec![x, 0.0], Some(serde_json::json!({ "n": id })))
    };
    docs.upsert((0..ROWS / 2).map(row)).expect("test: rows");
    docs.add_edge(GraphEdge::new(1, 0, 1, "R").expect("test: edge"))
        .expect("test: edge");
    docs.create_property_index("L", "n").expect("test: index");
    docs.create_range_index("L", "n").expect("test: index");
    docs.flush_full().expect("test: flush");
    docs.upsert((ROWS / 2..ROWS).map(row)).expect("test: rows");
}

/// Every file of `dir` a reader of the rows depends on, with its bytes. The
/// graph's memory-mapped arenas are scratch files of an open.
fn files(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    std::fs::read_dir(dir)
        .expect("test: dir")
        .map(|entry| entry.expect("test: entry").path())
        .filter(|path| path.is_file() && !path.to_string_lossy().contains("arena"))
        .map(|path| (path.clone(), std::fs::read(&path).expect("test: file")))
        .collect()
}

#[test]
fn an_open_that_cannot_look_at_a_file_fails_and_loses_nothing() {
    for file in [
        "vectors.dat.bak",
        "vectors.dat.tmp",
        "vectors.idx",
        "vectors.wal",
        "native_meta.bin",
        "property_index.bin",
        "range_index.bin",
    ] {
        let data = tempfile::tempdir().expect("test: tempdir");
        docs(data.path());
        let dir = data.path().join("docs");
        let before = files(&dir);

        let refused = fault::at_the_next_look(file);
        let db = Database::open(data.path()).expect("test: the database opens without it");
        assert!(db.list_collections().is_empty(), "{file}: opened");
        drop(refused);
        drop(db);
        // The files opened before it may have been written, by their replay.
        let path = dir.join(file);
        assert!(
            files(&dir).get(&path) == before.get(&path),
            "{file}: changed"
        );

        let db = Database::open(data.path()).expect("test: open");
        let docs = db
            .get_vector_collection("docs")
            .expect("test: readable again");
        let ids: Vec<u64> = (0..ROWS).collect();
        assert_eq!(
            docs.get(&ids).expect("test: read").iter().flatten().count(),
            ids.len(),
            "{file}"
        );
        let near = docs.search(&[7.0, 0.0], 1).expect("test: search");
        assert_eq!(near[0].point.id, 7, "{file}");
        assert_eq!(docs.get_outgoing_edges(0).len(), 1, "{file}");
        assert!(docs.has_property_index("L", "n"), "{file}");
        assert!(docs.has_range_index("L", "n"), "{file}");
    }
}

/// The store alone, whose logs a failed look used to empty.
#[test]
fn a_store_that_cannot_look_at_its_log_or_index_does_not_open_without_it() {
    for file in ["vectors.wal", "vectors.idx"] {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let mut store = MmapStorage::new(dir.path(), 2).expect("test: store");
        for id in 0..ROWS {
            store.store(id, &[1.0, 0.0]).expect("test: row");
            if id == ROWS / 2 {
                store.flush_full().expect("test: flush");
            }
        }
        store.flush().expect("test: flush");
        drop(store);
        let before = files(dir.path());

        let refused = fault::at_the_next_look(file);
        assert!(MmapStorage::new(dir.path(), 2).is_err(), "{file}: opened");
        drop(refused);
        assert!(files(dir.path()) == before, "{file}: the failed open wrote");

        let store = MmapStorage::new(dir.path(), 2).expect("test: readable again");
        assert_eq!(store.len(), 8, "{file}");
    }
}

/// A read of a log that fails is not its end: what is behind it was cut off
/// the log for good.
#[test]
fn a_log_that_cannot_be_read_is_not_torn_there() {
    let rows = 0..ROWS;
    let dir = tempfile::tempdir().expect("test: tempdir");
    let mut vectors = MmapStorage::new(dir.path(), 2).expect("test: store");
    let mut payloads = LogPayloadStorage::new(dir.path()).expect("test: store");
    for id in rows.clone() {
        vectors.store(id, &[1.0, 0.0]).expect("test: row");
        payloads
            .store(id, &serde_json::json!({ "n": id }))
            .expect("test: row");
    }
    payloads.delete(0).expect("test: a delete, for its reads");
    vectors.flush().expect("test: flush");
    payloads.flush().expect("test: flush");
    drop((vectors, payloads));
    let before = files(dir.path());

    // Five reads tell the format, then five of each entry of vectors.wal;
    // two of each entry of payloads.log, two of the delete.
    let last = 2 * usize::try_from(ROWS).expect("test: a small count");
    for reads in [0, 4, 5, 6, 12, 18] {
        let refused = fault::after_reads(reads);
        assert!(MmapStorage::new(dir.path(), 2).is_err(), "{reads}: opened");
        drop(refused);
        assert!(files(dir.path()) == before, "{reads}: the open wrote");
    }
    for reads in [0, 3, 6, last, last + 1] {
        let refused = fault::after_reads(reads);
        assert!(LogPayloadStorage::new(dir.path()).is_err(), "{reads}");
        drop(refused);
        assert!(files(dir.path()) == before, "{reads}: the open wrote");
    }
    // Its consumers read the marker of a delete, whose length is known.
    let last = last / 2 * 3;
    for reads in [0, 4, 8, last] {
        let refused = fault::after_reads(reads);
        let mut cursor = LogWalCursor::new(dir.path()).read_from(WalPosition::new(0), 100);
        drop(refused);
        assert!(cursor.is_err(), "{reads}: a consumer was told the log ends");
        cursor = LogWalCursor::new(dir.path()).read_from(WalPosition::new(0), 100);
        assert_eq!(cursor.expect("test: read").len() as u64, ROWS + 1);
    }

    let vectors = MmapStorage::new(dir.path(), 2).expect("test: readable again");
    let payloads = LogPayloadStorage::new(dir.path()).expect("test: readable again");
    assert_eq!(vectors.len() as u64, ROWS);
    assert_eq!(payloads.ids().len() as u64, ROWS - 1);
}

/// An index an open builds from the payloads is not built without one that
/// could not be read: the next flush would save it so.
#[test]
fn an_open_that_cannot_read_a_payload_does_not_index_without_it() {
    let data = tempfile::tempdir().expect("test: tempdir");
    docs(data.path());

    let refused = fault::at_the_next_look("a payload");
    let db = Database::open(data.path()).expect("test: the database opens without it");
    assert!(db.list_collections().is_empty());
    drop(refused);
    drop(db);

    let db = Database::open(data.path()).expect("test: open");
    assert_eq!(db.list_collections(), ["docs"]);
}

/// A name that cannot be looked at may be taken.
#[test]
fn a_directory_is_not_moved_to_a_name_that_cannot_be_looked_at() {
    let data = tempfile::tempdir().expect("test: tempdir");
    let dir = data.path().join("docs");
    std::fs::create_dir(&dir).expect("test: dir");

    let refused = fault::at_the_next_look("docs.unreadable-7");
    super::quarantine::move_directory_aside_at(&dir, 7).expect_err("not looked at");
    drop(refused);

    assert!(dir.is_dir());
}

/// A flush that cannot look at the edge snapshot says so, and keeps the
/// edges in their log.
#[test]
fn a_flush_that_cannot_look_at_the_edge_snapshot_fails() {
    let data = tempfile::tempdir().expect("test: tempdir");
    docs(data.path());
    let db = Database::open(data.path()).expect("test: open");
    let docs = db.get_vector_collection("docs").expect("test: docs");
    docs.add_edge(GraphEdge::new(2, 1, 0, "R").expect("test: edge"))
        .expect("test: edge");

    let refused = fault::at_the_next_look("edge_store.bin");
    docs.flush_full()
        .expect_err("the snapshot is not looked at");
    drop(refused);
    drop((docs, db));

    let db = Database::open(data.path()).expect("test: open");
    let docs = db.get_vector_collection("docs").expect("test: docs");
    assert_eq!(docs.get_outgoing_edges(0).len(), 1);
    assert_eq!(docs.get_outgoing_edges(1).len(), 1);
}

/// The errors of the system, wrapped or not, against those of the content.
#[test]
fn a_system_failure_is_told_from_what_the_bytes_say() {
    use std::io::{Error, ErrorKind};
    let system = || Error::from_raw_os_error(5);
    assert!(presence::is_system_failure(&system()));
    assert!(presence::is_system_failure(&Error::other(
        crate::Error::Io(system())
    )));
    for content in [
        Error::from(ErrorKind::NotFound),
        Error::from(ErrorKind::UnexpectedEof),
        Error::new(ErrorKind::InvalidData, "decoded"),
        Error::other(crate::Error::IndexCorrupted("size".to_owned())),
    ] {
        assert!(!presence::is_system_failure(&content), "{content}");
    }
    let absent = std::fs::metadata("/no/such/file").expect_err("test: absent");
    assert!(!presence::is_system_failure(&absent));
}

/// Nothing in the crate asks `Path::exists`, whose `false` hides an error.
#[test]
fn no_source_asks_whether_a_path_exists() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut pending = vec![root];
    let mut asking = Vec::new();
    while let Some(path) = pending.pop() {
        if path.is_dir() {
            let entries = std::fs::read_dir(path).expect("test: a source directory");
            pending.extend(entries.map(|entry| entry.expect("test: entry").path()));
            continue;
        }
        let name = path.to_string_lossy();
        if name.ends_with("tests.rs") || name.contains("/tests/") || !name.ends_with(".rs") {
            continue;
        }
        let source = std::fs::read_to_string(&path).expect("test: a source file");
        let asks = |line: &&str| {
            let code = line.split("//").next().unwrap_or_default();
            code.contains(".exists()") || code.contains(".try_exists()")
        };
        asking.extend(source.lines().filter(asks).map(|l| format!("{name}: {l}")));
    }
    assert!(asking.is_empty(), "ask `storage::presence`: {asking:#?}");
}
