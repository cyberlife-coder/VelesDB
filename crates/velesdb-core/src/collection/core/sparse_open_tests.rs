//! What an open does with a sparse index that is on disk and does not
//! load — through `Collection::open`, on the files as they are on disk.
//!
//! An index is never skipped: a collection opened without an index whose
//! files are still in place writes a new one over them at its next upsert
//! and flush. The open keeps the bytes it cannot decode under another
//! name, and fails when it cannot tell that the index is beyond reading.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::collection::types::Collection;
use crate::index::sparse::SparseVector;
use crate::point::Point;
use crate::DistanceMetric;

fn sparse_point(id: u64, term: u32) -> Point {
    let mut sparse = BTreeMap::new();
    sparse.insert(String::new(), SparseVector::new(vec![(term, 1.0)]));
    Point::with_sparse(id, vec![0.1, 0.2, 0.3, 0.4], None, Some(sparse))
}

fn sparse_docs(collection: &Collection) -> Option<u64> {
    collection
        .sparse_indexes()
        .read()
        .get("")
        .map(crate::index::sparse::SparseInvertedIndex::doc_count)
}

/// A collection directory whose default sparse index has a published
/// snapshot (the manifest `sparse.snapshot` and the three files of slot 1,
/// `.sparse.next.{meta,terms,idx}`) and a WAL.
fn collection_with_a_sparse_snapshot(dir: &Path) -> PathBuf {
    let path = dir.to_path_buf();
    let collection =
        Collection::create(path.clone(), 4, DistanceMetric::Cosine).expect("test: create");
    collection
        .upsert([sparse_point(1, 7)])
        .expect("test: upsert");
    collection.flush_full().expect("test: snapshot");
    path
}

/// Every file of the directory whose name holds `part`, sorted.
fn names_holding(dir: &Path, part: &str) -> Vec<String> {
    let mut found: Vec<_> = std::fs::read_dir(dir)
        .expect("test: dir")
        .map(|entry| entry.expect("test: entry").file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| name.contains(part))
        .collect();
    found.sort();
    found
}

/// The sparse files of the directory that are an index's own: not the
/// quarantine copies a move aside or a cut tail leaves.
fn index_files(dir: &Path) -> Vec<String> {
    names_holding(dir, "sparse")
        .into_iter()
        .filter(|name| !name.contains(".unreadable-"))
        .collect()
}

/// An index whose bytes do not decode is not left where the collection's
/// next flush would write over it: every file of it is moved aside, and the
/// collection opens without the index.
#[test]
fn a_sparse_index_that_does_not_decode_is_moved_aside_whole_and_kept() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let path = collection_with_a_sparse_snapshot(dir.path());
    let garbage = [0xFF_u8; 40];
    std::fs::write(dir.path().join(".sparse.next.terms"), garbage).expect("test: damage");
    let before = index_files(dir.path());

    let reopened = Collection::open(path.clone()).expect("test: the collection opens");

    assert_eq!(sparse_docs(&reopened), None, "opened without the index");
    assert_eq!(
        index_files(dir.path()),
        Vec::<String>::new(),
        "no file of the index is left under its name"
    );
    let kept = names_holding(dir.path(), ".unreadable-");
    assert_eq!(kept.len(), before.len(), "every file is kept: {kept:?}");
    let terms = kept
        .iter()
        .find(|name| name.starts_with(".sparse.next.terms.unreadable-"))
        .expect("test: the damaged file is kept under its quarantine name");
    assert_eq!(
        std::fs::read(dir.path().join(terms)).expect("test: kept"),
        garbage,
        "byte for byte"
    );

    // The name is free: an index written now is a new one, and the files
    // moved aside are not touched by its flush.
    reopened.upsert([sparse_point(2, 8)]).expect("test: upsert");
    reopened.flush_full().expect("test: flush");
    drop(reopened);
    assert_eq!(names_holding(dir.path(), ".unreadable-"), kept);
    let again = Collection::open(path).expect("test: reopen");
    assert_eq!(sparse_docs(&again), Some(1));
}

/// A file the manifest names is not there. The files that are may be a
/// whole index whose missing file a restore has yet to bring back: the open
/// fails, and leaves them as they are.
#[test]
fn an_open_fails_when_a_file_of_a_sparse_index_is_missing_and_moves_nothing() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let path = collection_with_a_sparse_snapshot(dir.path());
    std::fs::remove_file(dir.path().join(".sparse.next.terms")).expect("test: lose a file");
    let before = names_holding(dir.path(), "sparse");

    let opened = Collection::open(path);

    let error = opened.err().expect("test: the open fails");
    assert!(
        matches!(&error, crate::Error::SparseIndexError(why) if why.contains(".sparse.next.terms")),
        "the error names the missing file: {error:?}"
    );
    assert_eq!(names_holding(dir.path(), "sparse"), before);
}

/// The same when quarantine files of an older, finished move aside lie
/// beside the index: they say nothing of the files that are there now.
#[test]
fn a_missing_file_beside_the_quarantine_of_an_older_move_fails_the_open() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let path = collection_with_a_sparse_snapshot(dir.path());
    for file in ["sparse.snapshot", ".sparse.next.meta", ".sparse.next.terms"] {
        std::fs::write(
            dir.path().join(format!("{file}.unreadable-1700000000000")),
            b"old",
        )
        .expect("test: an older quarantine");
    }
    std::fs::remove_file(dir.path().join(".sparse.next.terms")).expect("test: lose a file");
    let before = names_holding(dir.path(), "sparse");

    let opened = Collection::open(path);

    assert!(
        matches!(opened, Err(crate::Error::SparseIndexError(_))),
        "the open fails"
    );
    assert_eq!(names_holding(dir.path(), "sparse"), before, "nothing moved");
}

/// And when the quarantine beside it is the tail an earlier open cut off
/// the index's WAL — a quarantine name on a file of this very index.
#[test]
fn a_missing_file_beside_a_cut_wal_tail_fails_the_open() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let path = collection_with_a_sparse_snapshot(dir.path());
    let now = crate::storage::quarantine::unix_millis();
    std::fs::write(
        dir.path().join(format!("sparse.wal.unreadable-{now}")),
        [200, 0, 0, 0, 1],
    )
    .expect("test: a cut tail");
    std::fs::remove_file(dir.path().join(".sparse.next.idx")).expect("test: lose a file");
    let before = names_holding(dir.path(), "sparse");

    let opened = Collection::open(path);

    assert!(
        matches!(opened, Err(crate::Error::SparseIndexError(_))),
        "the open fails"
    );
    assert_eq!(names_holding(dir.path(), "sparse"), before, "nothing moved");
}

/// A file that is there and cannot be read says nothing of its bytes: the
/// open fails and leaves every file.
#[test]
fn an_open_fails_when_a_file_of_a_sparse_index_cannot_be_read_and_moves_nothing() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let path = collection_with_a_sparse_snapshot(dir.path());
    let meta = dir.path().join(".sparse.next.meta");
    std::fs::remove_file(&meta).expect("test: remove");
    std::fs::create_dir(&meta).expect("test: a directory reads as an I/O error");
    let before = names_holding(dir.path(), "sparse");

    let opened = Collection::open(path);

    assert!(
        matches!(opened, Err(crate::Error::SparseIndexError(_))),
        "the open fails"
    );
    assert_eq!(names_holding(dir.path(), "sparse"), before);
}

/// A format version this build does not read is a whole index to the build
/// that wrote it: the open fails, and the files stay.
#[test]
fn an_open_fails_on_a_sparse_wal_of_a_version_it_does_not_read_and_moves_nothing() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let path = collection_with_a_sparse_snapshot(dir.path());
    let wal = dir.path().join("sparse.wal");
    let mut bytes = std::fs::read(&wal).expect("test: the WAL has its header");
    assert_eq!(&bytes[..4], b"VSWL", "test: the header is there");
    bytes[4] = 99;
    std::fs::write(&wal, &bytes).expect("test: a later version");
    let before = names_holding(dir.path(), "sparse");

    let opened = Collection::open(path);

    let error = opened.err().expect("test: the open fails");
    assert!(
        matches!(&error, crate::Error::SparseIndexError(why) if why.contains("unsupported")),
        "{error:?}"
    );
    assert_eq!(names_holding(dir.path(), "sparse"), before);
}

/// A move aside that stopped part-way is finished by the next open, under
/// the time it began at: the files it had not reached are found under
/// their quarantine names, and the marker is gone.
#[test]
fn an_open_finishes_a_move_aside_that_was_interrupted() {
    use crate::index::sparse::{load_hooks, persistence};

    let dir = tempfile::tempdir().expect("test: tempdir");
    let path = collection_with_a_sparse_snapshot(dir.path());
    let stopped = load_hooks::fail_the_move_at(".sparse.next.terms");
    persistence::move_index_aside(dir.path(), "").expect_err("test: the move stops");
    drop(stopped);
    assert_eq!(
        index_files(dir.path()),
        [
            ".sparse.next.idx",
            ".sparse.next.terms",
            "sparse.moving-aside",
            "sparse.wal"
        ],
        "test: the manifest and the metadata went, the marker stays"
    );
    let begun = std::fs::read_to_string(dir.path().join("sparse.moving-aside"))
        .expect("test: the marker holds the time");

    let reopened = Collection::open(path).expect("test: the collection opens");

    assert_eq!(sparse_docs(&reopened), None);
    assert_eq!(index_files(dir.path()), Vec::<String>::new());
    for file in [
        "sparse.snapshot",
        ".sparse.next.meta",
        ".sparse.next.terms",
        ".sparse.next.idx",
        "sparse.wal",
    ] {
        let kept = dir.path().join(format!("{file}.unreadable-{begun}"));
        assert!(kept.is_file(), "{} is kept", kept.display());
    }
}

/// The entry 8.2.0 wrote for a point whose sparse vector had three indices
/// and one value: three pairs declared, one there. It wrote its entries
/// without a CRC; the point's own row is in the vector store.
fn unpaired_entry(id: u64) -> Vec<u8> {
    let mut entry = 37_u32.to_le_bytes().to_vec();
    entry.push(1);
    entry.extend_from_slice(&id.to_le_bytes());
    entry.extend_from_slice(&3_u32.to_le_bytes());
    entry.extend_from_slice(&7_u32.to_le_bytes());
    entry.extend_from_slice(&1.0_f32.to_le_bytes());
    entry
}

/// The ids the default sparse index posts under term 7.
fn posted(collection: &Collection) -> Vec<u64> {
    let postings = collection
        .sparse_indexes()
        .read()
        .get("")
        .map(|index| index.get_all_postings(7))
        .unwrap_or_default();
    let mut ids: Vec<u64> = postings.iter().map(|posting| posting.doc_id).collect();
    ids.sort_unstable();
    ids
}

/// A database of 8.2.0 whose sparse WAL holds an entry that declares more
/// pairs than it holds opens with every other row, moves nothing aside, and
/// keeps the rows written since — with a snapshot under the WAL or not.
#[test]
fn a_sparse_wal_with_an_unpaired_entry_of_8_2_0_loses_no_other_row() {
    for flushed in [false, true] {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let path = dir.path().to_path_buf();
        let collection = Collection::create(path.clone(), 4, DistanceMetric::Cosine).expect("test");
        collection.upsert([sparse_point(1, 7)]).expect("test: row");
        if flushed {
            collection.flush_full().expect("test: snapshot");
        }
        drop(collection);
        let wal = dir.path().join("sparse.wal");
        let mut bytes = std::fs::read(&wal).expect("test: the WAL");
        bytes.extend_from_slice(&unpaired_entry(2));
        std::fs::write(&wal, bytes).expect("test: written by 8.2.0");
        crate::index::sparse::persistence::wal_append_upsert(
            &wal,
            3,
            &SparseVector::new(vec![(7, 1.0)]),
        )
        .expect("test: the row behind it");

        let opened = Collection::open(path.clone()).expect("test: open");
        assert_eq!(posted(&opened), vec![1, 2, 3], "flushed {flushed}");
        opened
            .upsert([sparse_point(4, 7)])
            .expect("test: a row since");
        drop(opened);
        let reopened = Collection::open(path).expect("test: reopen");
        assert_eq!(posted(&reopened), vec![1, 2, 3, 4], "flushed {flushed}");
        let aside = names_holding(dir.path(), ".unreadable-");
        assert_eq!(aside, Vec::<String>::new(), "nothing was moved or cut");
    }
}
