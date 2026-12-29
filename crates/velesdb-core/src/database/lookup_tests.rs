//! A collection asked for while the process that has it lets it go, and the
//! names of those a database has and has not.

use std::collections::HashMap;
use std::sync::Barrier;

use crate::collection::one_open_tests::{held_by_another_process, made, point};
use crate::database::open_hooks::{counted, reset_counts, Counted};
use crate::database::{CollectionNames, Database};
use crate::velesql::Parser;
use crate::Result;

fn database(dir: &std::path::Path) -> Database {
    Database::open(dir).expect("test: database")
}

fn names(db: &Database) -> CollectionNames {
    db.collection_names().expect("test: names")
}

/// Asks with `ask` until the collection is given: the codes it was refused
/// with.
fn refusals_until_given(ask: impl Fn() -> Result<()>) -> Vec<&'static str> {
    std::iter::from_fn(|| ask().err().map(|error| error.code())).collect()
}

/// Of the requests that ask while it is let go, one opens it. The others were
/// told it was not there: refused as in use, they asked why once it was open.
#[test]
fn a_collection_let_go_while_many_ask_for_it_is_never_said_to_be_missing() {
    const ASKING: usize = 6;
    let read = Parser::parse("SELECT * FROM v LIMIT 1").expect("test: parse");
    let none = HashMap::new();
    for round in 0..30 {
        let dir = tempfile::tempdir().expect("test: tempdir");
        let v = dir.path().join("v");
        drop(made(&v));
        let theirs = held_by_another_process(&v);
        let db = database(dir.path());
        let asked = Barrier::new(ASKING + 1);

        let refusals: Vec<_> = std::thread::scope(|scope| {
            let ask = |i: usize| {
                let first = db.find_vector_collection("v").map(drop);
                first.expect_err("test: held when it is first asked for");
                asked.wait();
                refusals_until_given(|| match i % 3 {
                    0 => db.find_vector_collection("v").map(drop),
                    1 => db.find_collection("v").map(drop),
                    _ => db.execute_query(&read, &none).map(drop),
                })
            };
            let asking: Vec<_> = (0..ASKING).map(|i| scope.spawn(move || ask(i))).collect();
            asked.wait();
            drop(theirs);
            let answers = asking.into_iter().map(std::thread::ScopedJoinHandle::join);
            answers.flat_map(|one| one.expect("test: asks")).collect()
        });

        let missing = refusals.iter().filter(|code| **code != "VELES-041");
        assert_eq!(missing.count(), 0, "round {round}: {refusals:?}");
    }
}

/// A look that opens what is free after the open ones were read would have it
/// in neither list.
#[test]
fn a_collection_let_go_is_listed_as_open_the_first_time() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let v = dir.path().join("v");
    drop(made(&v));
    let theirs = held_by_another_process(&v);
    let db = database(dir.path());
    let v = || vec!["v".to_string()];

    let held = names(&db);
    drop(theirs);
    let free = names(&db);

    assert_eq!((held.open, held.in_use), (vec![], v()));
    assert_eq!((free.open, free.in_use), (v(), vec![]));
}

/// An open one is not looked at on disk: opened again, it would be taken from
/// the handles that have it.
#[test]
fn the_names_are_asked_for_without_touching_the_open_ones() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    drop(made(&dir.path().join("v")));
    let db = database(dir.path());
    let own = db.find_vector_collection("v").expect("test: v");

    assert_eq!(names(&db).open, ["v"]);

    own.upsert([point(1)]).expect("the handle goes on");
}

/// A dashboard asks for the names again and again.
#[test]
fn a_damaged_collection_is_not_read_again_for_each_list() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let v = dir.path().join("v");
    drop(made(&v));
    std::fs::write(v.join("config.json"), b"{").expect("test: damage");
    let db = database(dir.path());
    reset_counts();

    let named = names(&db);

    assert_eq!(named, CollectionNames::default());
    assert_eq!(counted(Counted::ConfigReads), 0);
}

/// What a caller that must not wait asks: a collection that is on disk only is
/// not opened for it.
#[test]
fn a_collection_is_not_opened_to_tell_if_it_is_open() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = database(dir.path());
    drop(made(&dir.path().join("v")));

    assert!(db.collection_if_open("v").is_none());
    assert!(db.find_collection("v").is_ok());
    assert!(db.collection_if_open("v").is_some());
}
