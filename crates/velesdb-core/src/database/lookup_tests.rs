//! A collection asked for while the process that has it lets it go, and the
//! names of those a database has and has not.

use std::collections::HashMap;
use std::sync::Barrier;

use crate::collection::one_open_tests::{held_by_another_process, made};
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

/// A dashboard asks for the names again and again, and a collection may be on
/// its way to the data directory, copied file by file: opened then, it would be
/// written to under the copy. `free` was put there after the database opened.
#[test]
fn every_collection_of_the_directory_is_named_once_and_none_is_opened() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let at = |name: &str| dir.path().join(name);
    for name in ["damaged", "held", "open"] {
        drop(made(&at(name)));
    }
    let _theirs = held_by_another_process(&at("held"));
    std::fs::write(at("damaged").join("config.json"), b"{").expect("test: damage");
    let db = database(dir.path());
    for name in ["free", "not a name"] {
        drop(made(&at(name)));
    }
    std::fs::create_dir(at("foreign")).expect("test: no collection");
    reset_counts();

    let looks = [names(&db), names(&db)];

    for named in looks {
        assert_eq!(named.open, ["open"]);
        assert_eq!(named.not_open, ["damaged", "free", "held"]);
    }
    assert_eq!(counted(Counted::ConfigReads), 0);
    assert!(!db.is_collection_open("free"));
}

#[test]
fn a_collection_asked_for_goes_from_the_names_not_open_to_the_open_ones() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let v = dir.path().join("v");
    drop(made(&v));
    let theirs = held_by_another_process(&v);
    let db = database(dir.path());
    drop(theirs);
    let v = || vec!["v".to_string()];

    let before = names(&db);
    db.find_collection("v").expect("test: let go");
    let after = names(&db);

    assert_eq!((before.open, before.not_open), (vec![], v()));
    assert_eq!((after.open, after.not_open), (v(), vec![]));
}

/// What a caller that must not wait asks: a collection that is on disk only is
/// not opened for it.
#[test]
fn a_collection_is_not_opened_to_tell_if_it_is_open() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db = database(dir.path());
    drop(made(&dir.path().join("v")));

    assert!(!db.is_collection_open("v"));
    assert!(db.find_collection("v").is_ok());
    assert!(db.is_collection_open("v"));
}

/// What cannot be looked at may hold a collection: it is named, and the log says
/// at the start that it is not opened.
#[cfg(unix)]
#[test]
fn a_directory_that_cannot_be_looked_at_is_named_and_said_not_to_be_opened() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let loops = |path: std::path::PathBuf| {
        std::os::unix::fs::symlink(&path, &path).expect("test: a link to itself");
    };
    loops(dir.path().join("around"));
    std::fs::create_dir(dir.path().join("within")).expect("test: directory");
    loops(dir.path().join("within/config.json"));
    reset_counts();

    let db = database(dir.path());

    assert_eq!(names(&db).not_open, ["around", "within"]);
    let logged = (
        counted(Counted::RefusalsLogged),
        counted(Counted::FailuresLogged),
    );
    assert_eq!(logged, (1, 1), "the directory, then the config.json");
}

/// A name no collection can have is said to be skipped; what a delete moved
/// aside is not worth a line.
#[test]
fn a_directory_whose_name_is_no_collection_s_is_said_to_be_skipped() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    for name in ["not a name", "v.unreadable-1700000000000"] {
        std::fs::create_dir(dir.path().join(name)).expect("test: directory");
        std::fs::write(dir.path().join(name).join("config.json"), "{}").expect("test: write");
    }
    reset_counts();

    let db = database(dir.path());

    assert_eq!(counted(Counted::NamesSkipped), 1);
    assert_eq!(names(&db), CollectionNames::default());
}
