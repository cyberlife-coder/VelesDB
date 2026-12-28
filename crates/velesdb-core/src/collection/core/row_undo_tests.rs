//! A row write is whole or not there at all: refused by any of its logs, it
//! leaves no trace, live or at the next open; accepted by them, it is stored
//! and found by every search, whatever the BM25 WAL answers.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::Path;
use std::rc::Rc;

use serde_json::json;

use crate::collection::core::write_hooks::pause_after_row_stores;
use crate::collection::graph::GraphSchema;
use crate::collection::types::Collection;
use crate::error::Result;
use crate::index::sparse::SparseVector;
use crate::index::wal_framing::fault;
use crate::point::Point;
use crate::storage::VectorStorage;
use crate::DistanceMetric;

const VECTOR_WAL: &str = "vector WAL";
const PAYLOAD_WAL: &str = "payload WAL";
const SPARSE_WAL: &str = "sparse WAL";
const BM25_WAL: &str = "BM25 WAL";

/// The ids any batch of these tests writes, and one none does.
const IDS: [u64; 5] = [1, 2, 3, 4, 9];
/// Words of the payloads before and after the write under test.
const WORDS: [&str; 3] = ["before", "after", "aside"];

struct Kind {
    name: &'static str,
    create: fn(&Path) -> Collection,
    /// Whether it stores rows with a vector, and rows without one.
    embedded: bool,
    bare: bool,
}

fn graph(path: &Path, dimension: Option<usize>) -> Collection {
    let schema = GraphSchema::schemaless();
    let metric = DistanceMetric::Euclidean;
    Collection::create_graph_collection(path.to_path_buf(), "g", schema, dimension, metric)
        .expect("test: create")
}

const KINDS: [Kind; 4] = [
    Kind {
        name: "vector",
        create: |path| {
            Collection::create(path.to_path_buf(), 2, DistanceMetric::Euclidean).expect("test")
        },
        embedded: true,
        bare: false,
    },
    Kind {
        name: "graph",
        create: |path| graph(path, Some(2)),
        embedded: true,
        bare: true,
    },
    Kind {
        name: "graph without embeddings",
        create: |path| graph(path, None),
        embedded: false,
        bare: true,
    },
    Kind {
        name: "metadata",
        create: |path| Collection::create_metadata_only(path.to_path_buf(), "m").expect("test"),
        embedded: false,
        bare: true,
    },
];

fn row(id: u64, embedded: bool, word: &str) -> Point {
    let weight = if word == "after" { 2.0 } else { 1.0 };
    let sparse = SparseVector::new(vec![(7, weight)]);
    let vector = if embedded { vec![weight, 0.0] } else { vec![] };
    let payload = json!({ "text": word, "_labels": [word], "n": weight });
    let sparse = BTreeMap::from([(String::new(), sparse)]);
    Point::with_sparse(id, vector, Some(payload), Some(sparse))
}

/// The rows of `ids` a collection of `kind` stores: with a vector where it
/// takes one, and the odd ids without where it takes both.
fn rows(kind: &Kind, ids: &[u64], word: &str) -> Vec<Point> {
    let embedded = |id: u64| kind.embedded && (!kind.bare || id.is_multiple_of(2));
    ids.iter().map(|&id| row(id, embedded(id), word)).collect()
}

/// Everything a caller can read about [`IDS`], a line for each question.
fn answers(collection: &Collection) -> Vec<String> {
    let mut lines = vec![format!("{} rows", collection.len())];
    for (id, row) in IDS.iter().zip(collection.get(&IDS)) {
        let row = row.map(|row| (row.vector, row.payload));
        let vector = collection.storage.vector_storage.read().retrieve(*id);
        lines.push(format!("{id}: {row:?}, {:?}", vector.expect("test")));
    }
    for word in WORDS {
        let texts = collection.text_search(word, 10).expect("test: text");
        let mut texts: Vec<u64> = texts.iter().map(|hit| hit.point.id).collect();
        texts.sort_unstable();
        let labelled = collection.graph.label_index.read().lookup(word).cloned();
        let labelled: Vec<u32> = labelled.into_iter().flatten().collect();
        lines.push(format!("{word}: text {texts:?}, label {labelled:?}"));
    }
    let postings = collection
        .sparse_indexes()
        .read()
        .get("")
        .map(|index| index.get_all_postings(7))
        .unwrap_or_default();
    let mut postings: Vec<_> = postings.iter().map(|p| (p.doc_id, p.weight)).collect();
    postings.sort_by_key(|&(id, _)| id);
    lines.push(format!("sparse {postings:?}"));
    lines
}

fn reopened(collection: &Collection) -> (tempfile::TempDir, Collection) {
    opened_copy(&collection.storage.path)
}

/// A copy of the collection in `dir`, open: what a process started after a
/// crash of the one that holds `dir` finds.
fn opened_copy(dir: &Path) -> (tempfile::TempDir, Collection) {
    let copy = tempfile::tempdir().expect("test: tempdir");
    for entry in std::fs::read_dir(dir).expect("test: read dir") {
        let entry = entry.expect("test: entry");
        if entry.file_type().expect("test: type").is_file() {
            std::fs::copy(entry.path(), copy.path().join(entry.file_name())).expect("test: copy");
        }
    }
    let opened = Collection::open(copy.path().to_path_buf()).expect("test: reopen");
    (copy, opened)
}

type Write = fn(&Collection, &[Point]) -> Result<()>;

const WRITES: [(&str, Write); 2] = [
    ("upsert", |collection, rows| {
        collection.upsert(rows.to_vec())
    }),
    ("upsert_bulk", |collection, rows| {
        collection.upsert_bulk(rows).map(drop)
    }),
];

/// Runs `check` for each kind of collection and each write, on a collection
/// holding rows 1 and 2, with the batch of rows 1 to 4 to write.
fn for_each_write(check: impl Fn(&str, &Kind, &Collection, &dyn Fn() -> Result<()>)) {
    for kind in &KINDS {
        for (write_name, write) in WRITES {
            let dir = tempfile::tempdir().expect("test: tempdir");
            let collection = (kind.create)(dir.path());
            collection
                .upsert(rows(kind, &[1, 2], "before"))
                .expect("test: the rows before");
            let batch = rows(kind, &[1, 2, 3, 4], "after");
            let what = format!("{write_name} on {}", kind.name);
            check(&what, kind, &collection, &|| write(&collection, &batch));
        }
    }
}

/// The caller is told the write failed: no read finds any of it, neither
/// the rows it would have created nor what it would have replaced, and no
/// open does.
#[test]
fn a_write_one_log_refuses_is_nowhere() {
    for_each_write(|what, kind, collection, write| {
        let before = answers(collection);
        for log in [PAYLOAD_WAL, VECTOR_WAL, SPARSE_WAL] {
            if log == VECTOR_WAL && !kind.embedded {
                continue;
            }
            for sync in [true, false] {
                let generation = collection.write_generation();
                let fault = if sync {
                    fault::fail_next_fsync(log)
                } else {
                    fault::fail_next_flush_after(log, 9)
                };
                write().expect_err("test: refused");
                drop(fault);
                let when = format!("{what} refused by the {log}");
                assert_eq!(answers(collection), before, "{when}");
                // A store's refusal is undone before a read can see it; what a
                // read saw before a sparse log's is no longer what is stored.
                if log == SPARSE_WAL {
                    assert!(collection.write_generation() > generation, "{when}");
                }
                let (_copy, opened) = reopened(collection);
                assert_eq!(answers(&opened), before, "{when}, reopened");
            }
        }
        write().expect("test: the logs accept it again");
        let after = answers(collection);
        assert_ne!(after, before, "{what}");
        let (_copy, opened) = reopened(collection);
        assert_eq!(answers(&opened), after, "{what}, reopened");
    });
}

/// The BM25 WAL refuses no write: the rows are stored, found by their text
/// at once, and at the next open, which reads them from the payloads.
#[test]
fn a_write_the_bm25_wal_refuses_is_stored_and_found() {
    for_each_write(|what, _, collection, write| {
        let fault = fault::fail_next_fsync(BM25_WAL);
        write().expect("test: the rows are stored");
        drop(fault);
        let found = collection.text_search("after", 10).expect("test: text");
        assert_eq!(found.len(), 4, "{what}");
        assert!(collection
            .text_search("before", 10)
            .expect("test")
            .is_empty());
        let (_copy, opened) = reopened(collection);
        assert_eq!(answers(&opened), answers(collection), "{what}, reopened");
    });
}

/// Another row was written to the payload log behind the refused write's:
/// the refused write cannot be cut off it, and is undone behind the other
/// row, which stays.
#[test]
fn a_refused_write_with_another_behind_it_is_undone_and_the_other_kept() {
    let kind = &KINDS[0];
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = (kind.create)(dir.path());
    collection
        .upsert(rows(kind, &[1, 2], "before"))
        .expect("test: the rows before");
    let expected = {
        let (_copy, twin) = reopened(&collection);
        twin.upsert(rows(kind, &[9], "aside")).expect("test: aside");
        answers(&twin)
    };

    let other = collection.clone();
    let fault = fault::fail_next_fsync(SPARSE_WAL);
    let aside = super::write_hooks::pause_after_row_stores(move || {
        std::thread::spawn(move || other.upsert(rows(&KINDS[0], &[9], "aside")))
            .join()
            .expect("test: join")
            .expect("test: the other row");
    });
    collection
        .upsert(rows(kind, &[1, 2, 3], "after"))
        .expect_err("test: refused");
    drop((aside, fault));

    assert_eq!(answers(&collection), expected);
    let (_copy, opened) = reopened(&collection);
    assert_eq!(answers(&opened), expected, "reopened");
}

/// A bulk write of raw rows, which carries no sparse vectors, by the same
/// rule.
#[test]
fn a_raw_bulk_write_one_log_refuses_is_nowhere() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = (KINDS[0].create)(dir.path());
    collection
        .upsert(rows(&KINDS[0], &[1, 2], "before"))
        .expect("test: the rows before");
    let before = answers(&collection);
    let payloads = [Some(json!({"text": "after"})), None, None];
    for log in [PAYLOAD_WAL, VECTOR_WAL] {
        let fault = fault::fail_next_fsync(log);
        collection
            .upsert_bulk_from_raw(&[5.0; 6], &[1, 2, 3], 2, Some(&payloads))
            .expect_err("test: refused");
        drop(fault);
        assert_eq!(answers(&collection), before, "{log}");
        let (_copy, opened) = reopened(&collection);
        assert_eq!(answers(&opened), before, "{log}, reopened");
    }
}

/// The logs a row write reaches before the sparse one.
const STORES: &[&str] = &[VECTOR_WAL, PAYLOAD_WAL];

/// Writes `batch`, which the sparse WAL refuses: `meanwhile` runs once the
/// vectors and payloads are stored, and from then on every append of their
/// logs is refused, for as long as what this returns lives.
fn refused_and_then_full(
    collection: &Collection,
    batch: Vec<Point>,
    meanwhile: impl FnOnce(&Collection) + 'static,
) -> impl Sized {
    let full = Rc::new(RefCell::new(None));
    let (to_fill, other) = (Rc::clone(&full), collection.clone());
    let stored = fault::run_once_at(SPARSE_WAL, fault::At::LengthRead, move || {
        meanwhile(&other);
        *to_fill.borrow_mut() = Some(fault::refuse_appends(STORES));
    });
    let fault = fault::fail_next_fsync(SPARSE_WAL);
    collection.upsert(batch).expect_err("test: refused");
    drop((stored, fault));
    full
}

/// A collection holding rows 1 and 2, and what a caller reads of it.
fn two_rows(dir: &Path) -> (Collection, Vec<String>) {
    let collection = (KINDS[0].create)(dir);
    collection
        .upsert(rows(&KINDS[0], &[1, 2], "before"))
        .expect("test: the rows before");
    let before = answers(&collection);
    (collection, before)
}

/// An insert, an update, and both in one batch.
const BATCHES: [&[u64]; 3] = [&[3], &[2], &[1, 2, 3, 4]];

/// The disk that refused the write stays full: nothing can be appended to
/// say what was there before. Killed there, once there is room again, and
/// closed, the write is nowhere.
#[test]
fn a_write_refused_on_a_disk_that_stays_full_is_nowhere() {
    for ids in BATCHES {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let (collection, before) = two_rows(dir.path());
        let batch = rows(&KINDS[0], ids, "after");
        let full = refused_and_then_full(&collection, batch, |_| {});
        assert_eq!(answers(&collection), before, "{ids:?}: live");
        let (_copy, killed) = reopened(&collection);
        assert_eq!(answers(&killed), before, "{ids:?}: killed");
        drop(full);
        collection
            .upsert(rows(&KINDS[0], &[9], "aside"))
            .expect("test: room again");
        let after = answers(&collection);
        let (_copy, killed) = reopened(&collection);
        assert_eq!(answers(&killed), after, "{ids:?}: killed later");
        drop(collection);
        let closed = Collection::open(dir.path().to_path_buf()).expect("test: reopen");
        assert_eq!(answers(&closed), after, "{ids:?}: closed");
    }
}

/// What a row of a refused write shows of itself.
const AFTER: &str = "String(\"after\")";

/// Stores the vector of row 9 — no row counts it — as another write does behind one that is
/// going to be refused.
fn store_aside(collection: &Collection) {
    let mut store = collection.storage.vector_storage.write();
    store.store(9, &[9.0, 9.0]).expect("test: aside");
}

/// Another write is behind the refused one, so nothing can be cut, and the
/// disk is full, so nothing can be written behind it: what is owed is
/// written before anything else, by whatever comes first — a write, one that
/// is refused in its turn, a flush, the close.
#[test]
fn what_a_full_disk_leaves_of_a_refused_write_is_undone_once_there_is_room() {
    type Then = fn(Collection);
    let write: Then = |collection| {
        let mut store = collection.storage.vector_storage.write();
        store.store(9, &[9.0, 9.0]).expect("test: room again");
        drop(store);
        std::mem::forget(collection);
    };
    let flush: Then = |collection| {
        collection.flush().expect("test: room again");
        std::mem::forget(collection);
    };
    // Taken back in its turn, and with it nothing that was owed.
    let refused: Then = |collection| {
        let fault = fault::fail_next_fsync(SPARSE_WAL);
        let batch = rows(&KINDS[0], &[1, 4], "after");
        collection.upsert(batch).expect_err("test: refused");
        drop(fault);
        std::mem::forget(collection);
    };
    let ways = [
        ("write", write),
        ("flush", flush),
        ("refused", refused),
        ("close", drop),
    ];
    for (what, then) in ways {
        for ids in BATCHES {
            let dir = tempfile::tempdir().expect("test: tempdir");
            let (collection, _) = two_rows(dir.path());
            let batch = rows(&KINDS[0], ids, "after");
            let full = refused_and_then_full(&collection, batch, store_aside);
            let live = answers(&collection);
            assert!(!live.concat().contains(AFTER), "{what}, {ids:?}: {live:?}");
            collection
                .upsert(rows(&KINDS[0], &[4], "after"))
                .expect_err("test: still full");
            drop(full);
            then(collection);
            let (_copy, opened) = opened_copy(dir.path());
            assert_eq!(answers(&opened)[1..], live[1..], "{what}, {ids:?}");
        }
    }
}

/// `vectors.idx`, written while the write was stored, names the vector it
/// inserted; a compaction meanwhile empties the log, and what is written
/// since can end where the refused write did. Neither is taken for a log
/// whose last record is the refused write's.
#[test]
fn a_refused_write_is_not_cut_off_a_log_something_else_counts_on() {
    let index: fn(&Collection) = |collection| {
        let store = collection.storage.vector_storage.read();
        store.flush_index().expect("test: vectors.idx");
    };
    let compact: fn(&Collection) = |collection| {
        let mut store = collection.storage.vector_storage.write();
        store.store(9, &[1.0, 0.0]).expect("test: a gap");
        store.delete(9).expect("test: a gap");
        assert!(store.compact().expect("test: compacted") > 0);
        for id in [1, 2, 9] {
            store.store(id, &[1.0, 0.0]).expect("test: behind it");
        }
    };
    for (what, meanwhile) in [("index", index), ("compaction", compact)] {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let (collection, _) = two_rows(dir.path());
        let batch = rows(&KINDS[0], &[3], "after");
        let full = refused_and_then_full(&collection, batch, meanwhile);
        drop(full);
        collection.flush().expect("test: room again");
        let live = answers(&collection);
        assert!(!live.concat().contains(AFTER), "{what}: {live:?}");
        let (_copy, opened) = reopened(&collection);
        assert_eq!(answers(&opened)[1..], live[1..], "{what}: reopened");
    }
}

/// The first sparse vector of the collection is written while a second write
/// of the same row, without one, waits for it: the second drops it, and a
/// sparse log may refuse it as any other.
#[test]
fn a_write_that_waited_for_the_first_sparse_vector_is_undone_whole() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let collection = Collection::create(dir.path().join("c"), 2, DistanceMetric::Euclidean)
        .expect("test: create");
    let point = |n: f32| Point::new(1, vec![n, 1.0], Some(json!({ "n": n })));
    collection.upsert([point(0.0)]).expect("test: row");

    let waiting = Rc::new(RefCell::new(None));
    let (started, second) = (Rc::clone(&waiting), collection.clone());
    let pause = pause_after_row_stores(move || {
        let write = std::thread::spawn(move || {
            let _refusal = fault::fail_next_fsync(SPARSE_WAL);
            second.upsert([point(7.0)])
        });
        // Long enough for a write that waits for nothing to reach the locks.
        std::thread::sleep(std::time::Duration::from_millis(100));
        *started.borrow_mut() = Some(write);
    });
    let sparse = BTreeMap::from([(String::new(), SparseVector::new(vec![(7, 1.0)]))]);
    let first = Point::with_sparse(1, vec![5.0, 1.0], Some(json!({ "n": 5.0 })), Some(sparse));
    collection.upsert([first]).expect("test: first write");
    drop(pause);
    let second = waiting.borrow_mut().take().expect("test: paused");
    second.join().expect("test: joined").expect_err("refused");

    let row = |collection: &Collection| {
        let row = collection.get(&[1]).remove(0).expect("test: row 1");
        (row.vector, row.payload)
    };
    let stored = (vec![5.0, 1.0], Some(json!({ "n": 5.0 })));
    assert_eq!(row(&collection), stored);
    let (_copy, opened) = reopened(&collection);
    assert_eq!(row(&opened), stored, "reopened");
}
