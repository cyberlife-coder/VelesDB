//! The files a collection replaces whole (`storage::temporary_files`): a
//! replaced one keeps its mode, a new one gets what the process gives a
//! file it creates, and what a crash left of a replacement goes with the
//! next open.

use std::path::{Path, PathBuf};

use crate::index::sparse::SparseVector;
use crate::{Database, DistanceMetric, GraphEdge, Point, VectorCollection};

/// A collection with every index that is written to a file, flushed.
fn collection(data: &Path) -> (Database, VectorCollection, PathBuf) {
    let db = Database::open(data).expect("test: database");
    db.create_vector_collection("v", 4, DistanceMetric::Euclidean)
        .expect("test: collection");
    let v = db.get_vector_collection("v").expect("test: v");
    write(&v, 1);
    v.create_property_index("P", "n").expect("test: index");
    v.create_range_index("P", "n").expect("test: index");
    v.flush_full().expect("test: flush");
    v.analyze().expect("test: statistics");
    (db, v, data.join("v"))
}

/// A row with a text and a sparse vector, a second one and an edge.
fn write(v: &VectorCollection, id: u64) {
    let row = |id: u64, sparse: bool| {
        let mut point = Point::new(
            id,
            vec![1.0, 0.0, 0.0, 0.5],
            Some(serde_json::json!({ "text": "alpha", "n": id })),
        );
        if sparse {
            let vector = SparseVector::new(vec![(1, 1.0)]);
            point.sparse_vectors =
                Some([(String::new(), vector.clone()), ("s".into(), vector)].into());
        }
        point
    };
    v.upsert([row(id, true), row(id + 1, false)])
        .expect("test: rows");
    v.add_edge(GraphEdge::new(id, id, id + 1, "R").expect("test: edge"))
        .expect("test: edge");
}

#[cfg(unix)]
mod modes {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// The mode of every file of `dir`, by name; arenas aside, which only
    /// the process that made them reads.
    fn modes(dir: &Path) -> Vec<(String, u32)> {
        let mut modes: Vec<_> = std::fs::read_dir(dir)
            .expect("test: read dir")
            .flatten()
            .map(|entry| (entry.file_name().to_string_lossy().into_owned(), entry))
            .filter(|(name, _)| !name.starts_with("hnsw-"))
            .map(|(name, entry)| {
                let mode = entry
                    .metadata()
                    .expect("test: metadata")
                    .permissions()
                    .mode();
                (name, mode & 0o777)
            })
            .collect();
        modes.sort();
        modes
    }

    #[test]
    fn a_new_file_gets_the_mode_the_process_gives() {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let probe = dir.path().join("probe");
        std::fs::write(&probe, b"").expect("test: probe");
        let given = std::fs::metadata(&probe)
            .expect("test: probe")
            .permissions()
            .mode()
            & 0o777;
        let (_db, _v, path) = collection(dir.path());

        let found = modes(&path);

        assert!(found.len() > 12, "test: every kind of file: {found:?}");
        for (name, mode) in found {
            assert_eq!(mode, given, "{name}: {mode:o}, not {given:o}");
        }
    }

    #[test]
    fn a_replaced_file_keeps_its_mode() {
        for kept in [0o640, 0o600] {
            let dir = tempfile::tempdir().expect("test: tempdir");
            let (db, v, path) = collection(dir.path());
            for (name, _) in modes(&path) {
                let mode = std::fs::Permissions::from_mode(kept);
                std::fs::set_permissions(path.join(&name), mode).expect("test: chmod");
            }
            let before: Vec<_> = modes(&path);

            write(&v, 10);
            v.flush_full().expect("test: flush");
            v.analyze().expect("test: statistics");

            for (name, _) in before {
                let found = modes(&path).into_iter().find(|(now, _)| *now == name);
                if let Some((_, mode)) = found {
                    assert_eq!(mode, kept, "{name}: {mode:o}, not {kept:o}");
                }
            }
            drop((v, db));
            Database::open(dir.path()).expect("test: reopen");
        }
    }
}

/// What a crash left beside each file is removed by the next open, and
/// nothing else is.
#[test]
fn an_open_removes_what_a_crash_left_of_a_replacement() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let (db, v, path) = collection(dir.path());
    drop((v, db));
    let ours = [
        "config.json.tmp.a1B2c3",
        "vectors.idx.tmp.a1B2c3",
        "payloads.snapshot.tmp.a1B2c3",
        "native_hnsw.vectors.tmp.a1B2c3",
        "sparse.idx.tmp.a1B2c3",
        ".sparse-s.next.meta.tmp.a1B2c3",
        "sparse-s.snapshot.tmp.a1B2c3",
    ];
    let not_ours = [
        "config.json.tmp",
        "notes.txt.tmp.a1B2c3",
        "sparse-s.txt.tmp.a1B2c3",
        "config.json.tmp.a1B2c3d",
        "config.json.tmp.a1B2-3",
        "config.json.bak",
        "tmp.a1B2c3",
    ];
    for name in ours.iter().chain(&not_ours) {
        std::fs::write(path.join(name), b"torn").expect("test: write");
    }
    let named_as_ours = path.join("bm25.wal.tmp.a1B2c3");
    std::fs::create_dir(&named_as_ours).expect("test: a directory");

    let db = Database::open(dir.path()).expect("test: reopen");

    assert!(db.get_vector_collection("v").is_some());
    for name in ours {
        assert!(!path.join(name).exists(), "{name} is left");
    }
    for name in not_ours {
        assert!(path.join(name).exists(), "{name} is not the database's");
    }
    assert!(named_as_ours.exists(), "nor is a directory");
}

/// An open by path holds the collection's directory, as a database does the
/// ones it opens: what is there under a temporary name is left by a crash.
#[test]
fn an_open_by_path_removes_the_temporary_files_a_crash_left() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let (db, v, path) = collection(dir.path());
    drop((v, db));
    let written = path.join("vectors.idx.tmp.a1B2c3");
    std::fs::write(&written, b"torn").expect("test: write");

    drop(crate::collection::Collection::open(path).expect("an open by path"));

    assert!(!written.exists(), "left");
}
