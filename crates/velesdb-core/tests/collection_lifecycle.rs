//! Create, write, flush, delete and create again, for each kind of
//! collection, on every platform: the Windows job of
//! `.github/workflows/compat-matrix.yml` runs this file. Windows renames no
//! directory while a file in it is open or mapped: every delete is
//! committed inside the directory there, and what is left removed once the
//! files are closed.

#![cfg(feature = "persistence")]

use std::path::Path;

use serde_json::json;
use velesdb_core::collection::streaming::StreamingConfig;
use velesdb_core::{AnyCollection, Database, DistanceMetric, Error, GraphSchema, Point};

const KINDS: [&str; 3] = ["vector", "graph", "metadata"];

fn create(db: &Database, kind: &str) {
    match kind {
        "vector" => db.create_vector_collection("c", 4, DistanceMetric::Cosine),
        "graph" => db.create_graph_collection("c", GraphSchema::schemaless()),
        _ => db.create_metadata_collection("c"),
    }
    .expect("the create");
}

fn write(collection: &AnyCollection, id: u64) -> velesdb_core::Result<()> {
    match collection {
        AnyCollection::Vector(c) => {
            c.upsert([Point::new(id, vec![1.0; 4], Some(json!({ "n": id })))])
        }
        AnyCollection::Graph(c) => c.upsert_node_payload(id, &json!({ "n": id })),
        AnyCollection::Metadata(c) => c.upsert([Point::metadata_only(id, json!({ "n": id }))]),
        _ => unreachable!("three kinds"),
    }
}

fn rows(collection: &AnyCollection) -> usize {
    match collection {
        AnyCollection::Vector(c) => c.len(),
        AnyCollection::Graph(c) => c.all_node_ids().len(),
        AnyCollection::Metadata(c) => c.len(),
        _ => unreachable!("three kinds"),
    }
}

fn collection(db: &Database) -> AnyCollection {
    db.get_any_collection("c").expect("registered")
}

/// What the data directory holds beside the database's own lock file.
fn left_in(data: &Path) -> Vec<String> {
    std::fs::read_dir(data)
        .expect("the data directory")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name != "velesdb.lock")
        .collect()
}

#[test]
fn a_collection_is_created_deleted_and_created_again() {
    for kind in KINDS {
        let dir = tempfile::tempdir().expect("a directory");
        let db = Database::open(dir.path()).expect("the database");
        for round in 0..2 {
            create(&db, kind);
            assert_eq!(rows(&collection(&db)), 0, "{kind}, round {round}: empty");
            write(&collection(&db), 1).expect("a write");
            assert_eq!(db.flush_all(), 0, "{kind}: a flush failed");
            write(&collection(&db), 2).expect("a write not flushed");
            db.delete_collection("c").expect("the delete");
            assert_eq!(left_in(dir.path()), [""; 0], "{kind}, round {round}");
        }
        create(&db, kind);
        write(&collection(&db), 3).expect("a write");
        drop(db);
        let db = Database::open(dir.path()).expect("the next open");
        assert_eq!(rows(&collection(&db)), 1, "{kind}: the last one's row");
    }
}

/// No collection is under the name, to anyone.
fn assert_deleted(db: &Database, kind: &str) {
    assert!(db.list_collections().is_empty(), "{kind}");
    assert!(db.get_any_collection("c").is_none(), "{kind}");
    let again = db.delete_collection("c").expect_err("deleted already");
    assert!(matches!(again, Error::CollectionNotFound(_)), "{again}");
}

/// Something keeps the files of the deleted `c` open. Unix removes them
/// all the same, and the name is free. Windows keeps them, and a create is
/// refused, saying so, until `let_go` closes them.
fn assert_created_again(db: &Database, kind: &str, let_go: impl FnOnce()) {
    if cfg!(windows) {
        let refused = db
            .create_metadata_collection("c")
            .expect_err("the files are held");
        assert_eq!(refused.code(), "VELES-039", "{refused}");
        assert_deleted(db, kind);
        let_go();
    }
    create(db, kind);
    assert_eq!(rows(&collection(db)), 0, "{kind}: a new collection");
    write(&collection(db), 1).expect("a write");
}

/// A handle kept over the delete has the files open: the collection is
/// deleted all the same, and the handle is refused.
#[test]
fn a_collection_is_deleted_whatever_handle_keeps_it() {
    for kind in KINDS {
        let dir = tempfile::tempdir().expect("a directory");
        let db = Database::open(dir.path()).expect("the database");
        create(&db, kind);
        let kept = collection(&db);
        write(&kept, 1).expect("a write");
        assert_eq!(db.flush_all(), 0, "{kind}: a flush failed");

        db.delete_collection("c").expect("the delete");

        let refused = write(&kept, 2).expect_err("the collection is gone");
        assert!(matches!(refused, Error::CollectionDropped(_)), "{refused}");
        assert_deleted(&db, kind);
        assert_created_again(&db, kind, || drop(kept));
    }
}

/// The next open removes what a handle kept from being removed.
#[test]
fn an_open_removes_what_a_handle_kept() {
    for kind in KINDS {
        let dir = tempfile::tempdir().expect("a directory");
        let db = Database::open(dir.path()).expect("the database");
        create(&db, kind);
        let kept = collection(&db);
        write(&kept, 1).expect("a write");
        db.delete_collection("c").expect("the delete");
        drop((kept, db));

        let db = Database::open(dir.path()).expect("the next open");
        assert_deleted(&db, kind);
        assert_eq!(left_in(dir.path()), [""; 0], "{kind}");
    }
}

/// A stream enabled on the collection does not keep it: the delete stops
/// the stream and closes the files, whatever its task did meanwhile, and
/// the name is free at once.
#[test]
fn a_collection_with_a_stream_is_deleted_and_created_again() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    let _entered = runtime.enter();
    let dir = tempfile::tempdir().expect("a directory");
    let db = Database::open(dir.path()).expect("the database");
    for round in 0..2 {
        create(&db, "vector");
        let streamed = db.get_vector_collection("c").expect("registered");
        write(&collection(&db), 1).expect("a write");
        streamed
            .enable_streaming(StreamingConfig::default())
            .expect("a stream");
        for id in 2..5 {
            let point = Point::new(id, vec![1.0; 4], None);
            streamed.stream_insert(point).expect("queued");
        }
        drop(streamed);

        db.delete_collection("c").expect("the delete");
        assert_deleted(&db, "vector");
        assert_eq!(left_in(dir.path()), [""; 0], "round {round}");
    }
}
