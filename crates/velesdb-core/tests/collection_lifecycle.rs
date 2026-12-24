//! Create, write, flush, delete and create again, for each kind of
//! collection, on every platform: the Windows job of
//! `.github/workflows/compat-matrix.yml` runs this file. Windows renames no
//! directory while a file in it is open or mapped, and a create and a
//! delete both rename one.

#![cfg(feature = "persistence")]

use std::path::Path;

use serde_json::json;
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

/// A handle kept over the delete has the files open. Unix deletes the
/// collection, and the handle is refused; Windows may refuse the delete,
/// and the collection is then as it was until the handle is dropped.
#[test]
fn a_kept_handle_never_leaves_half_a_collection() {
    for kind in KINDS {
        let dir = tempfile::tempdir().expect("a directory");
        let db = Database::open(dir.path()).expect("the database");
        create(&db, kind);
        let kept = collection(&db);
        write(&kept, 1).expect("a write");
        assert_eq!(db.flush_all(), 0, "{kind}: a flush failed");

        match db.delete_collection("c") {
            Ok(()) => {
                let refused = write(&kept, 2).expect_err("the collection is gone");
                assert!(matches!(refused, Error::CollectionDropped(_)), "{refused}");
            }
            Err(error) => {
                assert!(cfg!(windows), "{kind}: {error}");
                write(&kept, 2).expect("writable through the handle");
                write(&collection(&db), 3).expect("and through the database");
                assert_eq!(rows(&collection(&db)), 3, "{kind}: whole");
                drop(kept);
                db.delete_collection("c")
                    .expect("once the handle is dropped");
            }
        }
        create(&db, kind);
        assert_eq!(rows(&collection(&db)), 0, "{kind}: a new collection");
    }
}
