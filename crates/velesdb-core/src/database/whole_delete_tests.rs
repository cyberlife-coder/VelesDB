//! A delete is whole: it is committed in one step — the collection's
//! directory renamed aside, or, where that is refused, its `config.json`
//! renamed to the tombstone — then the name is unregistered, then what is
//! left removed (`dir_moves`). A commit that fails leaves the collection as
//! it was, open and writable (`refused_delete_tests`); a removal that fails
//! leaves no collection, and the next open, or the next create of the name,
//! removes what is left. A crash at any point leaves the whole collection
//! under its name, or none.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use serde_json::json;

use super::open_hooks::{fail_next, run_once_at, At, Step};
use super::Database;
use crate::collection::graph::{GraphEdge, GraphSchema};
use crate::collection::GraphCollection;

/// A graph collection `g` of three nodes and one edge, flushed.
fn graph(db: &Database) -> GraphCollection {
    db.create_graph_collection("g", GraphSchema::schemaless())
        .expect("test: graph");
    let g = db.get_graph_collection("g").expect("test: g");
    for id in 0..3 {
        g.upsert_node_payload(id, &json!({ "n": id }))
            .expect("test: node");
    }
    g.add_edge(edge(1, 1)).expect("test: edge");
    g.flush().expect("test: flush");
    g
}

fn edge(id: u64, target: u64) -> GraphEdge {
    GraphEdge::new(id, 0, target, "R").expect("test: edge")
}

/// The nodes and the edges of `g`.
fn held(g: &GraphCollection) -> (usize, usize) {
    (g.inner.all_ids().len(), g.inner.get_all_edges().len())
}

/// The entries of `dir`, by name.
fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("test: read dir")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// The directories a delete moved aside in `data`.
fn moved_aside(data: &Path) -> Vec<PathBuf> {
    entries(data)
        .into_iter()
        .filter(|name| name.starts_with(".deleting-"))
        .map(|name| data.join(name))
        .collect()
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("test: mkdir");
    for entry in std::fs::read_dir(from).expect("test: read dir").flatten() {
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).expect("test: copy");
        }
    }
}

type Crashed = Rc<RefCell<Option<tempfile::TempDir>>>;

/// Arms a copy of the data directory `data` when a delete reaches `at`:
/// what a crash at that point leaves on disk.
fn crash_copy_at(at: At, data: &Path) -> (crate::hook_guard::Armed, Crashed) {
    let copy = Rc::new(RefCell::new(None));
    let (from, into) = (data.to_path_buf(), Rc::clone(&copy));
    let armed = run_once_at(at, move || {
        let crashed = tempfile::tempdir().expect("test: tempdir");
        copy_dir(&from, crashed.path());
        *into.borrow_mut() = Some(crashed);
    });
    (armed, copy)
}

/// What a database opened on the copy `crashed` finds of `g`.
fn after_crash(copy: &Crashed) -> (Option<(usize, usize)>, Vec<String>) {
    let crashed = copy
        .borrow_mut()
        .take()
        .expect("test: the point was reached");
    let db = Database::open(crashed.path()).expect("an open after the crash");
    let found = db.get_graph_collection("g").map(|g| held(&g));
    drop(db);
    (found, entries(crashed.path()))
}

/// Both renames refused: the delete fails, and the collection stays
/// registered, whole and writable — through a getter and through a
/// handle kept across the delete — in this process and the next.
#[test]
fn a_delete_whose_move_fails_leaves_the_collection_alive_and_writable() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    let kept = graph(&db);
    let before = entries(&dir.path().join("g"));

    fail_next(Step::MoveAside);
    fail_next(Step::Bury);
    let refused = db.delete_collection("g").expect_err("both are refused");

    let said = refused.to_string();
    for step in ["MoveAside", "Bury"] {
        assert!(said.contains(step), "both reasons: {said}");
    }
    assert_eq!(entries(&dir.path().join("g")), before, "nothing removed");
    assert!(moved_aside(dir.path()).is_empty());
    let again = db.get_graph_collection("g").expect("still registered");
    again.add_edge(edge(2, 2)).expect("writable");
    again.upsert_node_payload(9, &json!({})).expect("writable");
    kept.add_edge(edge(3, 2)).expect("the kept handle too");
    again.flush().expect("flushes");
    assert_eq!(held(&again), (4, 3));
    drop((again, kept, db));

    let db = Database::open(dir.path()).expect("test: reopen");
    let g = db.get_graph_collection("g").expect("after a restart");
    assert_eq!(held(&g), (4, 3));
}

/// The removal of the moved directory stops part way — its `config.json`
/// gone, the rest refused, as a file that cannot be removed leaves it:
/// the delete succeeds, the name is free and nothing of the collection is
/// under it; the next open removes what is left, and loads none of it.
#[test]
fn a_delete_whose_removal_stops_part_way_frees_the_name_and_the_open_removes_the_rest() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    let kept = graph(&db);
    let data = dir.path().to_path_buf();
    let _part_way = run_once_at(At::Unregistering, move || {
        let aside = moved_aside(&data);
        std::fs::remove_file(aside[0].join("config.json")).expect("test: part of it removed");
        fail_next(Step::RemoveLeftover);
    });

    db.delete_collection("g").expect("the delete");

    assert!(db.get_graph_collection("g").is_none());
    assert!(!dir.path().join("g").exists(), "nothing under the name");
    assert_eq!(moved_aside(dir.path()).len(), 1, "the rest, aside");
    let refused = kept
        .add_edge(edge(2, 2))
        .expect_err("a kept handle writes nothing");
    assert!(
        matches!(refused, crate::Error::CollectionDropped(_)),
        "{refused}"
    );
    db.create_graph_collection("g", GraphSchema::schemaless())
        .expect("the name is free");
    drop((kept, db));

    let db = Database::open(dir.path()).expect("test: reopen");
    assert!(moved_aside(dir.path()).is_empty(), "removed by the open");
    let g = db.get_graph_collection("g").expect("the new collection");
    assert_eq!(held(&g), (0, 0), "nothing of the old one");
}

/// A crash before the commit leaves the whole collection; a crash after it
/// none, and the open removes what is left — whichever way the delete was
/// committed.
#[test]
fn a_crash_at_any_point_of_a_delete_leaves_the_collection_whole_or_nothing() {
    let points = [
        (At::Deleting, Some((3, 1))),
        (At::Unregistering, None),
        (At::LettingGo, None),
    ];
    for in_place in [false, true] {
        for (at, expected) in points {
            let dir = tempfile::tempdir().expect("test: tempdir");
            let db = Database::open(dir.path()).expect("test: database");
            drop(graph(&db));
            let (_armed, copy) = crash_copy_at(at, dir.path());
            if in_place {
                fail_next(Step::MoveAside);
            }

            db.delete_collection("g").expect("the delete");

            let (found, left) = after_crash(&copy);
            assert_eq!(found, expected, "a crash at {at:?}, in place {in_place}");
            let there: &[&str] = match expected {
                Some(_) => &["g", "velesdb.lock"],
                None => &["velesdb.lock"],
            };
            assert_eq!(left, there, "after a crash at {at:?} and an open");
        }
    }
}

/// A delete that returned leaves nothing in the data directory, committed
/// in place too: with the files closed the directory moves, or, where a
/// handle has some of them open, once they are removed.
#[test]
fn a_delete_leaves_nothing_behind() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = Database::open(dir.path()).expect("test: database");
    for refused in 0..3 {
        drop(graph(&db));
        for _ in 0..refused {
            fail_next(Step::MoveAside);
        }

        db.delete_collection("g").expect("the delete");

        assert_eq!(entries(dir.path()), ["velesdb.lock"], "{refused} refused");
    }
}

/// A moved directory that is a link — a collection whose directory was
/// put elsewhere — loses what it leads to, then itself, at the open.
#[cfg(unix)]
#[test]
fn an_open_removes_a_moved_link_and_the_directory_behind_it() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let elsewhere = tempfile::tempdir().expect("test: tempdir");
    let target = elsewhere.path().join("g");
    std::fs::create_dir(&target).expect("test: mkdir");
    std::fs::write(target.join("config.json"), b"{}").expect("test: write");
    let link = dir.path().join(".deleting-1-0-g");
    std::os::unix::fs::symlink(&target, &link).expect("test: link");

    let db = Database::open(dir.path()).expect("test: open");

    assert!(db.list_collections().is_empty());
    assert!(
        std::fs::symlink_metadata(&link).is_err(),
        "the link is removed"
    );
    assert!(!target.exists(), "and what it led to");
}

/// The files in `dir` this process has open or mapped.
#[cfg(target_os = "linux")]
pub(super) fn in_use(dir: &Path) -> Vec<String> {
    let dir = dir.canonicalize().expect("test: the directory");
    let inside = |path: &str| path.contains(dir.to_str().expect("test: UTF-8"));
    let maps = std::fs::read_to_string("/proc/self/maps").expect("test: maps");
    let mapped = maps.lines().map(ToString::to_string);
    let open = std::fs::read_dir("/proc/self/fd")
        .expect("test: descriptors")
        .flatten()
        .filter_map(|fd| std::fs::read_link(fd.path()).ok())
        .map(|file| file.to_string_lossy().into_owned());
    mapped.chain(open).filter(|path| inside(path)).collect()
}

/// Windows renames no directory while a file in it is open or mapped. A
/// create renames the collection it built with its files closed, and a
/// delete removes what it left with the registered handle closed.
#[cfg(target_os = "linux")]
#[test]
fn a_create_and_a_delete_close_the_files_before_they_move_and_remove_them() {
    type Create = fn(&Database);
    let kinds: [(&str, Create); 3] = [
        ("vector", |db| {
            db.create_vector_collection("c", 4, crate::DistanceMetric::Cosine)
                .expect("test: vector");
            let c = db.get_vector_collection("c").expect("test: c");
            c.upsert(vec![crate::Point::without_payload(1, vec![1.0; 4])])
                .expect("test: row");
        }),
        ("graph", |db| {
            db.create_graph_collection("c", GraphSchema::schemaless())
                .expect("test: graph");
            let c = db.get_graph_collection("c").expect("test: c");
            c.upsert_node_payload(1, &json!({})).expect("test: node");
        }),
        ("metadata", |db| {
            db.create_metadata_collection("c").expect("test: metadata");
        }),
    ];
    for (kind, create) in kinds {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let db = Database::open(dir.path()).expect("test: database");
        let found = Rc::new(RefCell::new(None));
        for (at, act) in [
            (At::Built, Box::new(|| create(&db)) as Box<dyn Fn()>),
            (
                At::LettingGo,
                Box::new(|| db.delete_collection("c").expect("the delete")),
            ),
        ] {
            let (data, into) = (dir.path().to_path_buf(), Rc::clone(&found));
            let _armed = run_once_at(at, move || {
                let used: Vec<String> = in_use(&data)
                    .into_iter()
                    .filter(|file| !file.ends_with("velesdb.lock"))
                    .collect();
                *into.borrow_mut() = Some(used);
            });
            act();
            let used = found.borrow_mut().take().expect("test: reached");
            assert!(used.is_empty(), "{kind} at {at:?}: {used:?}");
        }
    }
}
