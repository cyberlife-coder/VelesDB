//! A row write is whole or not there at all: refused by any of its logs, it
//! leaves no trace, live or at the next open; accepted by them, it is stored
//! and found by every search, whatever the BM25 WAL answers.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::json;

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
    let copy = tempfile::tempdir().expect("test: tempdir");
    for entry in std::fs::read_dir(&collection.storage.path).expect("test: read dir") {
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
                assert!(collection.write_generation() > generation, "{when}");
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
    let aside = super::write_hooks::pause_between_row_stores(move || {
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
